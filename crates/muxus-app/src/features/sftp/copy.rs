//! Copying from one side of the file browser to the other (port of `client/src/sftp-copy.ts`):
//! from this computer to a host, back, between two hosts, or between two folders of one. The
//! backend moves the bytes from one connection to the other; this walks the folders, creates
//! them on the other side and asks before a file is replaced.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::future::Future;

use muxus_core::api::{SftpEntryType, SftpListResponse};
use muxus_session::{ApiError, ApiResult};
use muxus_ssh::sftp::transfer_queue::{
    Job, MeterProgress, Places, ReadAhead, TransferMeter, all_beside, each_in_turn,
    goes_beside_others, no_answer, paths_like_earlier_ones,
};
use muxus_ssh::sftp::upload::{TransferPhase, join_remote_path};
use muxus_ssh::sftp::{ByteProgress, LOCAL_FILES_CONNECTION, SftpCopyRequest, SftpCopySource};

use super::dialogs::{ConfirmAnswer, ConfirmOptions};
use super::download::DownloadTarget;
use super::placement::{is_file_entry, is_folder_entry};
use super::transfer::{StopReason, TransferDirection, TransferProgressState, TransferStop};

/// One side of a copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CopySide {
    pub conn_id: String,
    /// How its files are told apart from the other side's: a host's name, or "this computer".
    pub label: String,
}

/// Listing stops here: a selection this large is more likely a mistake than a wish.
pub const MAX_COPY_ENTRIES: usize = 100_000;

/// The code a copy onto a file that exists is refused with.
const DESTINATION_EXISTS: &str = "SFTP_DESTINATION_EXISTS";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CopyResult {
    /// Files copied, out of `file_count`.
    pub copied: usize,
    pub file_count: usize,
    /// Folders created or found on the other side.
    pub folders: usize,
    /// What was left out, by path below the destination, each with the reason.
    pub skipped: Vec<String>,
    /// Cancel stopped the copy; what arrived until then stays.
    pub cancelled: bool,
}

/// What a copy needs from the outside: both sides and the user.
pub trait CopyDeps {
    fn list(&self, conn_id: &str, path: &str) -> impl Future<Output = ApiResult<SftpListResponse>>;

    /// Creates the folder with the ones above it; one that is there already is no failure.
    fn mkdir(&self, conn_id: &str, path: &str) -> impl Future<Output = ApiResult<()>>;

    /// Has the backend copy one file to the connection `conn_id` from another.
    fn copy(
        &self,
        conn_id: &str,
        request: SftpCopyRequest,
        on_progress: &mut dyn FnMut(ByteProgress),
    ) -> impl Future<Output = ApiResult<()>>;

    /// Asks the user.
    fn confirm(&self, question: ConfirmOptions) -> impl Future<Output = ConfirmAnswer>;
}

/// Whether the files of a side are this computer's.
pub fn is_local_side(conn_id: &str) -> bool {
    conn_id == LOCAL_FILES_CONNECTION
}

/// What the progress bar calls a copy between these sides.
pub fn copy_direction(from: &str, to: &str) -> TransferDirection {
    match (is_local_side(from), is_local_side(to)) {
        (true, false) => TransferDirection::Upload,
        (false, true) => TransferDirection::Download,
        _ => TransferDirection::Copy,
    }
}

#[derive(Clone)]
struct CopyItem {
    path: String,
    /// Path below the destination, with `/` separators.
    relative_path: String,
    /// Unknown for what a link leads to.
    size: Option<u64>,
}

fn plural(count: usize, one: &str) -> String {
    format!("{count} {one}{}", if count == 1 { "" } else { "s" })
}

fn parent_of(path: &str) -> &str {
    match path.rfind('/') {
        Some(index) if index > 0 => &path[..index],
        _ => "/",
    }
}

/// A single path element; any other name in a listing could reach outside the folder it is
/// copied to.
fn is_entry_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains('/') && !name.contains('\0')
}

/// `error`, its message led by what failed and where; a stop stays as is.
fn could_not(action: &str, relative_path: &str, error: ApiError, stop: &TransferStop) -> ApiError {
    if stop.is_stopped() {
        return error;
    }
    ApiError {
        message: format!("Could not {action} {relative_path}: {}", error.message),
        ..error
    }
}

/// Why `targets` cannot be copied into `directory`, when both sides are the same file system:
/// they are in it already, or it is inside one of them.
pub fn copy_refusal(
    from: &CopySide,
    targets: &[DownloadTarget],
    to: &CopySide,
    directory: &str,
) -> Option<String> {
    if from.conn_id != to.conn_id {
        return None;
    }
    for target in targets {
        if parent_of(&target.path) == directory {
            return Some("Both sides show the same folder.".into());
        }
        if is_folder_entry(&target.entry)
            && (directory == target.path || directory.starts_with(&format!("{}/", target.path)))
        {
            return Some(format!(
                "{} cannot be copied into itself.",
                target.entry.name
            ));
        }
    }
    None
}

/// What a copy reads and reports with.
pub struct CopyOptions<'a, D: CopyDeps> {
    pub stop: &'a TransferStop,
    /// The places its requests share with the other transfers: [`Places::shared`] in the app.
    pub places: Places,
    pub on_progress: &'a mut dyn FnMut(&TransferProgressState),
    pub deps: &'a D,
}

struct Shown<'p> {
    last: TransferProgressState,
    on_progress: &'p mut dyn FnMut(&TransferProgressState),
}

struct Copy<'a, D: CopyDeps> {
    from: &'a CopySide,
    to: &'a CopySide,
    directory: &'a str,
    stop: &'a TransferStop,
    job: Job,
    deps: &'a D,
    shown: RefCell<Shown<'a>>,
    result: RefCell<CopyResult>,
}

/// Copy files, and folders with everything below them, from one side into `directory` on the
/// other. Folders are listed in full first, then created where they are missing; a folder
/// already there takes what it lacks. A file that already exists is replaced only once the
/// user agrees, for that file or for all that follow. Symbolic links and special files inside
/// a folder are skipped. Resolves with what arrived, after Cancel too; stopped otherwise, it
/// fails, a failure naming the item it stopped at.
pub async fn copy_between<D: CopyDeps>(
    from: &CopySide,
    targets: &[DownloadTarget],
    to: &CopySide,
    directory: &str,
    options: CopyOptions<'_, D>,
) -> ApiResult<CopyResult> {
    let stop = options.stop;
    let copy = Copy {
        from,
        to,
        directory,
        stop,
        job: Job {
            cancel: Some(stop.signal().clone()),
            places: options.places,
        },
        deps: options.deps,
        shown: RefCell::new(Shown {
            last: TransferProgressState {
                direction: copy_direction(&from.conn_id, &to.conn_id),
                name: targets
                    .first()
                    .map_or_else(|| "Copy".to_string(), |target| target.entry.name.clone()),
                loaded: 0,
                total: None,
                bytes_per_second: 0.,
                phase: TransferPhase::Preparing,
                file_index: Some(0),
                file_count: Some(0),
            },
            on_progress: options.on_progress,
        }),
        result: RefCell::new(CopyResult::default()),
    };
    let outcome = copy.run(targets).await;
    let result = copy.result.into_inner();
    match outcome {
        Ok(()) => Ok(result),
        // Any other stop fails, so the caller can tell a closed browser from a lost connection.
        Err(_) if stop.reason() == Some(StopReason::Cancelled) => Ok(CopyResult {
            cancelled: true,
            ..result
        }),
        // What a stopped request failed with says less than the stop itself.
        Err(error) => Err(stop.check().err().unwrap_or(error)),
    }
}

impl<D: CopyDeps> Copy<'_, D> {
    fn report(&self, patch: impl FnOnce(&mut TransferProgressState)) {
        let mut shown = self.shown.borrow_mut();
        let Shown { last, on_progress } = &mut *shown;
        patch(last);
        on_progress(last);
    }

    fn skip(&self, what: String) {
        self.result.borrow_mut().skipped.push(what);
    }

    async fn run(&self, targets: &[DownloadTarget]) -> ApiResult<()> {
        let mut files: Vec<CopyItem> = Vec::new();
        // Folders found while listing are appended, so parents come before their children.
        let mut folders: Vec<CopyItem> = Vec::new();
        let mut directories: Vec<String> = Vec::new();
        let mut total_bytes = 0u64;
        for target in targets {
            let entry = &target.entry;
            let item = |size| CopyItem {
                path: target.path.clone(),
                relative_path: entry.name.clone(),
                size,
            };
            if !is_entry_name(&entry.name) {
                self.skip(format!("{} (invalid name)", entry.name));
            } else if is_folder_entry(entry) {
                folders.push(item(None));
            } else if is_file_entry(entry) {
                let size = entry.size.filter(|_| entry.kind == SftpEntryType::File);
                total_bytes += size.unwrap_or(0);
                files.push(item(size));
            } else if entry.kind == SftpEntryType::Link {
                self.skip(format!("{} (link)", entry.name));
            } else {
                self.skip(format!("{} (special file)", entry.name));
            }
        }
        self.report(|_| {});
        let mut entries = targets.len();
        let mut listed: HashSet<String> = HashSet::new();
        let mut listings = ReadAhead::new(
            folders.clone(),
            async |folder: CopyItem| {
                self.deps
                    .list(&self.from.conn_id, &folder.path)
                    .await
                    .map_err(|error| could_not("list", &folder.relative_path, error, self.stop))
            },
            &self.job,
        );
        let mut index = 0;
        while index < folders.len() {
            let folder_relative = folders[index].relative_path.clone();
            index += 1;
            self.report(|last| last.name = folder_relative.clone());
            let Some(listing) = listings.next().await else {
                break;
            };
            let listing = listing?;
            // A link listed as the folder it leads to must not lead back into the copy.
            if !listed.insert(listing.path.clone()) {
                self.skip(format!("{folder_relative} (link)"));
                continue;
            }
            directories.push(folder_relative.clone());
            for entry in &listing.entries {
                let relative_path = format!("{folder_relative}/{}", entry.name);
                let child = |size| CopyItem {
                    path: join_remote_path(&listing.path, &entry.name),
                    relative_path: relative_path.clone(),
                    size,
                };
                if !is_entry_name(&entry.name) {
                    self.skip(format!("{relative_path} (invalid name)"));
                    continue;
                }
                match entry.kind {
                    SftpEntryType::Dir => {
                        listings.push(child(None));
                        folders.push(child(None));
                    }
                    SftpEntryType::File => {
                        total_bytes += entry.size.unwrap_or(0);
                        files.push(child(entry.size));
                    }
                    SftpEntryType::Link => self.skip(format!("{relative_path} (link)")),
                    SftpEntryType::Other => self.skip(format!("{relative_path} (special file)")),
                }
            }
            entries += listing.entries.len();
            if entries > MAX_COPY_ENTRIES {
                return Err(ApiError::internal(
                    "More than 100,000 files and folders to copy. Copy fewer or smaller folders.",
                ));
            }
        }
        drop(listings);

        each_in_turn(
            &directories,
            |relative_path: &String, _| async move {
                self.report(|last| {
                    last.name = relative_path.clone();
                    last.phase = TransferPhase::Preparing;
                });
                self.deps
                    .mkdir(
                        &self.to.conn_id,
                        &join_remote_path(self.directory, relative_path),
                    )
                    .await
                    .map_err(|error| could_not("create", relative_path, error, self.stop))?;
                self.result.borrow_mut().folders += 1;
                Ok::<(), ApiError>(())
            },
            &self.job,
            all_beside,
            no_answer,
        )
        .await?;
        self.result.borrow_mut().file_count = files.len();
        self.report(|last| last.file_count = Some(files.len()));

        let replace_all = Cell::new(false);
        let alike = paths_like_earlier_ones(files.iter().map(|file| file.relative_path.as_str()));
        let meter = TransferMeter::new(total_bytes, |progress: MeterProgress| {
            self.report(|last| {
                last.name = progress.name;
                last.file_index = Some(progress.file_index);
                last.loaded = progress.loaded;
                last.total = progress.total;
                last.bytes_per_second = progress.bytes_per_second;
                last.phase = progress.phase;
            });
        });
        let (meter, replace_all, alike, count) = (&meter, &replace_all, &alike, files.len());
        let send = async |file: &CopyItem, index: usize, overwrite: bool| -> ApiResult<()> {
            let progress = meter.start(&file.relative_path, index + 1, file.size);
            progress.preparing();
            let request = SftpCopyRequest {
                from: SftpCopySource {
                    conn_id: self.from.conn_id.clone(),
                    path: file.path.clone(),
                },
                path: join_remote_path(self.directory, &file.relative_path),
                overwrite: overwrite.then_some(true),
            };
            let copied = self
                .deps
                .copy(&self.to.conn_id, request, &mut |bytes| {
                    progress.progress(bytes)
                })
                .await;
            if let Err(error) = copied {
                progress.end(0);
                return Err(could_not("copy", &file.relative_path, error, self.stop));
            }
            progress.end(file.size.unwrap_or(0));
            self.result.borrow_mut().copied += 1;
            Ok(())
        };
        let send = &send;
        each_in_turn(
            &files,
            |file: &CopyItem, index| send(file, index, replace_all.get()),
            &self.job,
            |file| goes_beside_others(file.size) && !alike.contains(&file.relative_path),
            |file: &CopyItem, index, error: &ApiError| {
                let exists = error.code.as_deref() == Some(DESTINATION_EXISTS);
                async move {
                    if !exists {
                        return Ok(false);
                    }
                    // A file already under way when the user agreed to replace them all is
                    // not asked about.
                    let replace = replace_all.get() || {
                        let answer = self
                            .deps
                            .confirm(ConfirmOptions {
                                title: "Replace the existing file?".into(),
                                description: Some(format!(
                                    "{} already exists on {}.",
                                    file.relative_path, self.to.label
                                )),
                                confirm_label: "Replace".into(),
                                destructive: true,
                                checkbox: (count - index > 1)
                                    .then(|| "Replace every file that already exists".to_string()),
                                ..ConfirmOptions::default()
                            })
                            .await;
                        if answer.confirmed && answer.checked {
                            replace_all.set(true);
                        }
                        answer.confirmed
                    };
                    if replace {
                        // A cancel while the question was open must stop the next request too.
                        self.stop.check()?;
                        send(file, index, true).await?;
                    } else {
                        self.skip(format!("{} (already exists)", file.relative_path));
                        meter.add_completed(file.size.unwrap_or(0));
                    }
                    Ok(true)
                }
            },
        )
        .await?;

        let (copied, created) = {
            let result = self.result.borrow();
            (result.copied, result.folders)
        };
        let completed = meter.completed();
        self.report(|last| {
            last.name = if copied > 0 || created == 0 {
                plural(copied, "file")
            } else {
                plural(created, "folder")
            };
            last.loaded = completed;
            last.total = Some(completed);
            last.bytes_per_second = 0.;
            last.phase = TransferPhase::Complete;
            last.file_index = Some(count);
            last.file_count = Some(count);
        });
        Ok(())
    }
}

/// The toast after a copy, e.g. "Copied 3 files to web-01".
pub fn copy_summary(result: &CopyResult, to: &str) -> String {
    let CopyResult {
        copied,
        file_count,
        folders,
        skipped,
        cancelled,
    } = result;
    if *cancelled {
        return if *copied > 0 {
            format!(
                "Copy cancelled: {copied} of {} arrived on {to}",
                plural(*file_count, "file")
            )
        } else {
            "Copy cancelled".into()
        };
    }
    let done = if *copied > 0 {
        format!("Copied {} to {to}", plural(*copied, "file"))
    } else if *folders > 0 {
        format!("Created {} on {to}", plural(*folders, "folder"))
    } else {
        "Nothing was copied".into()
    };
    if skipped.is_empty() {
        done
    } else {
        format!("{done}; {} skipped", plural(skipped.len(), "item"))
    }
}

#[cfg(test)]
mod tests;
