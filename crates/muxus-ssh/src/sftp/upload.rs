//! Files and folders dropped or picked for upload, and the upload itself (port of
//! `client/src/sftp-upload.ts`). The file browser and a drop onto an SSH terminal both go through
//! here, so both create folders, report progress and ask before replacing a file alike.

use std::collections::HashSet;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::progress::{CancelSignal, UploadStep};
use super::service::{
    SFTP_DESTINATION_EXISTS, SFTP_UPLOAD_MISMATCH, SftpService, UploadOptions, UploadSource,
};
use super::transfer_queue::{
    Job, JobError, MeterProgress, TRANSFER_CANCELLED, TransferMeter, all_beside, each_in_turn,
    goes_beside_others, no_answer, paths_like_earlier_ones,
};
use crate::Problem;
use crate::connection::io::BoxFuture;

/// One local file of a drop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DroppedFile {
    pub source: PathBuf,
    /// Path below the upload directory, with `/` separators.
    pub relative_path: String,
    pub size: u64,
}

impl DroppedFile {
    fn file_name(&self) -> String {
        self.source
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
}

/// What a drop holds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DropPayload {
    pub files: Vec<DroppedFile>,
    /// Folders to create, even when empty.
    pub directories: Vec<String>,
}

impl DropPayload {
    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.directories.is_empty()
    }
}

/// Phases of a transfer as the progress bar shows them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TransferPhase {
    Preparing,
    Transferring,
    Finalizing,
    Cancelling,
    Complete,
}

/// An upload's progress (`UploadProgress`: `TransferProgressState` with `direction: 'upload'`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadProgress {
    pub name: String,
    pub loaded: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
    pub bytes_per_second: f64,
    pub phase: TransferPhase,
    pub file_index: usize,
    pub file_count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct UploadResult {
    pub uploaded: usize,
    pub directories: usize,
}

/// The question asked before replacing a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmRequest {
    pub title: String,
    pub description: String,
    pub confirm_label: String,
    pub destructive: bool,
}

/// Why an upload stopped.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UploadError {
    /// The user cancelled (`AbortError`).
    #[error("Upload cancelled")]
    Cancelled,
    #[error(transparent)]
    Failed(#[from] Problem),
}

/// What an upload needs from the outside: the remote side and the user.
pub trait UploadDeps: Send + Sync {
    /// Creates `path` and its missing parents.
    fn mkdir<'a>(
        &'a self,
        conn_id: &'a str,
        path: &'a str,
    ) -> BoxFuture<'a, Result<(), UploadError>>;

    /// What identifies a local file to the server, so that it can continue an upload of it that
    /// a lost connection cut short. `None` for a file that is sent whole every time.
    fn source<'a>(
        &'a self,
        file: &'a DroppedFile,
    ) -> BoxFuture<'a, Result<Option<UploadSource>, UploadError>> {
        Box::pin(async move { Ok(upload_source(file).await.map_err(Problem::from)?) })
    }

    /// Uploads one file. Without `overwrite`, an existing destination fails with a 409
    /// `SFTP_DESTINATION_EXISTS` problem. With a `source`, an interrupted upload of the same file
    /// is continued, or refused with a 409 `SFTP_UPLOAD_MISMATCH` problem when what the server
    /// kept is not this file's.
    #[allow(clippy::too_many_arguments)]
    fn upload<'a>(
        &'a self,
        conn_id: &'a str,
        path: &'a str,
        overwrite: bool,
        source: Option<&'a UploadSource>,
        file: &'a DroppedFile,
        cancel: &'a CancelSignal,
        on_step: &'a mut (dyn FnMut(UploadStep) + Send),
    ) -> BoxFuture<'a, Result<(), UploadError>>;

    /// Asks the user; `true` replaces the file.
    fn confirm(&self, request: ConfirmRequest) -> BoxFuture<'_, bool>;
}

/// `dir/name` without doubling the root's slash.
pub fn join_remote_path(dir: &str, name: &str) -> String {
    if dir == "/" {
        format!("/{name}")
    } else {
        format!("{dir}/{name}")
    }
}

/// A relative path that cannot climb out of the upload directory.
pub fn clean_relative_path(value: &str) -> String {
    value
        .replace('\\', "/")
        .split('/')
        .filter(|part| !part.is_empty() && *part != "." && *part != "..")
        .collect::<Vec<_>>()
        .join("/")
}

/// Reads the local files and folders of a drop: folders are walked (empty ones kept), files keep
/// their path below the dropped item. Symbolic links are followed, each folder once.
pub fn collect_drop(paths: &[PathBuf]) -> std::io::Result<DropPayload> {
    let mut payload = DropPayload::default();
    let mut seen = HashSet::new();
    for path in paths {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        visit(path, &name, &mut payload, &mut seen)?;
    }
    Ok(payload)
}

fn visit(
    path: &Path,
    relative: &str,
    payload: &mut DropPayload,
    seen: &mut HashSet<PathBuf>,
) -> std::io::Result<()> {
    let relative_path = clean_relative_path(relative);
    let meta = std::fs::metadata(path)?;
    if meta.is_file() {
        payload.files.push(DroppedFile {
            source: path.to_path_buf(),
            relative_path,
            size: meta.len(),
        });
        return Ok(());
    }
    if !meta.is_dir() || !seen.insert(std::fs::canonicalize(path)?) {
        return Ok(());
    }
    payload.directories.push(relative_path.clone());
    let mut children: Vec<_> = std::fs::read_dir(path)?.collect::<Result<_, _>>()?;
    children.sort_by_key(|entry| entry.file_name());
    for child in children {
        let name = child.file_name().to_string_lossy().into_owned();
        visit(
            &child.path(),
            &format!("{relative_path}/{name}"),
            payload,
            seen,
        )?;
    }
    Ok(())
}

/// Smaller files are sent whole again: continuing them would save less than the checks cost.
pub const MIN_RESUMABLE_UPLOAD_BYTES: u64 = 1024 * 1024;
const FINGERPRINT_WINDOW_BYTES: u64 = 64 * 1024;
const FINGERPRINT_SPACING_BYTES: u64 = 1024 * 1024;
/// Bounds what is read to 16 MiB; larger files get their windows further apart.
const MAX_FINGERPRINT_WINDOWS: u64 = 256;

/// Where the fingerprint's windows start in a file of `size` bytes: spread evenly from its first
/// to its last bytes, at most 1 MiB apart.
pub fn fingerprint_windows(size: u64) -> Vec<u64> {
    let span = size.saturating_sub(FINGERPRINT_WINDOW_BYTES);
    let gaps = (MAX_FINGERPRINT_WINDOWS - 1).min(span.div_ceil(FINGERPRINT_SPACING_BYTES));
    (0..=gaps)
        .map(|index| {
            if gaps == 0 {
                return 0;
            }
            // `Math.round(index * span / gaps)`.
            let (numerator, gaps) = (u128::from(index) * u128::from(span), u128::from(gaps));
            ((2 * numerator + gaps) / (2 * gaps)) as u64
        })
        .collect()
}

/// SHA-256 of 64 KiB windows spread evenly over a file of `size` bytes. With its size and time,
/// it tells the server which interrupted upload is this file's, without reading the whole file
/// first.
pub fn upload_fingerprint<R: Read + Seek>(file: &mut R, size: u64) -> std::io::Result<[u8; 32]> {
    let mut hasher = Sha256::new();
    let mut window = vec![0u8; FINGERPRINT_WINDOW_BYTES as usize];
    for start in fingerprint_windows(size) {
        file.seek(SeekFrom::Start(start))?;
        let mut filled = 0;
        while filled < window.len() {
            match file.read(&mut window[filled..])? {
                0 => break,
                read => filled += read,
            }
        }
        hasher.update(&window[..filled]);
    }
    Ok(hasher.finalize().into())
}

/// The size, modification time and fingerprint of a local file of 1 MiB or more.
pub async fn upload_source(file: &DroppedFile) -> std::io::Result<Option<UploadSource>> {
    if file.size < MIN_RESUMABLE_UPLOAD_BYTES {
        return Ok(None);
    }
    let (path, size) = (file.source.clone(), file.size);
    tokio::task::spawn_blocking(move || {
        let mut local = std::fs::File::open(&path)?;
        let modified = local.metadata()?.modified()?;
        let last_modified = match modified.duration_since(UNIX_EPOCH) {
            Ok(since) => since.as_millis() as i64,
            Err(before) => -(before.duration().as_millis() as i64),
        };
        Ok(Some(UploadSource {
            size,
            last_modified,
            fingerprint: upload_fingerprint(&mut local, size)?,
        }))
    })
    .await
    .map_err(std::io::Error::other)?
}

fn is_conflict(error: &UploadError, code: &str) -> bool {
    matches!(error, UploadError::Failed(problem)
        if problem.status == 409 && problem.code.as_deref() == Some(code))
}

fn check(cancel: &CancelSignal) -> Result<(), UploadError> {
    if cancel.is_cancelled() {
        Err(UploadError::Cancelled)
    } else {
        Ok(())
    }
}

/// Uploads a drop into `directory` on the connection: folders first, shallowest first, then the
/// files, small ones a few at a time. A file that already exists is replaced only once the user
/// confirms; a declined one is skipped. Progress ends in a `complete` state.
///
/// `place` says where the files arrive, for the question before one is replaced; without it
/// that is "the remote host".
pub async fn upload_to_remote(
    conn_id: &str,
    directory: &str,
    payload: &DropPayload,
    job: &Job,
    place: Option<&str>,
    on_progress: &mut (dyn FnMut(&UploadProgress) + Send),
    deps: &dyn UploadDeps,
) -> Result<UploadResult, UploadError> {
    let file_count = payload.files.len();
    let parent_directories = payload.files.iter().filter_map(|file| {
        let cleaned = clean_relative_path(&file.relative_path);
        let parts: Vec<&str> = cleaned.split('/').collect();
        let parent = parts[..parts.len() - 1].join("/");
        (!parent.is_empty()).then_some(parent)
    });
    let mut unique = HashSet::new();
    let mut directories: Vec<String> = payload
        .directories
        .iter()
        .cloned()
        .chain(parent_directories)
        .filter(|dir| !dir.is_empty() && unique.insert(dir.clone()))
        .collect();
    directories.sort_by_key(|dir| dir.split('/').count());
    let total_bytes: u64 = payload.files.iter().map(|file| file.size).sum();
    let total_or_none = (total_bytes > 0).then_some(total_bytes);
    let reporter = Reporter {
        shown: Mutex::new((
            UploadProgress {
                name: directories
                    .first()
                    .cloned()
                    .or_else(|| payload.files.first().map(|file| file.relative_path.clone()))
                    .unwrap_or_else(|| "Preparing upload".into()),
                loaded: 0,
                total: total_or_none,
                bytes_per_second: 0.0,
                phase: TransferPhase::Preparing,
                file_index: 0,
                file_count,
            },
            on_progress,
        )),
    };
    reporter.report(|_| {});
    let cancel = job.cancel.clone().unwrap_or_default();
    let (cancel, reporter) = (&cancel, &reporter);

    each_in_turn(
        &directories,
        |relative, _| async move {
            reporter.report(|last| {
                last.name = relative.clone();
                last.loaded = 0;
                last.bytes_per_second = 0.0;
                last.phase = TransferPhase::Preparing;
            });
            let path = join_remote_path(directory, relative);
            tokio::select! {
                made = deps.mkdir(conn_id, &path) => made,
                () = cancel.cancelled() => Err(UploadError::Cancelled),
            }
        },
        job,
        all_beside,
        no_answer,
    )
    .await?;

    let meter = TransferMeter::new(total_bytes, |progress: MeterProgress| {
        reporter.report(|last| {
            last.name = progress.name;
            last.loaded = progress.loaded;
            last.total = progress.total;
            last.bytes_per_second = progress.bytes_per_second;
            last.phase = progress.phase;
            last.file_index = progress.file_index;
        });
    });
    let alike = paths_like_earlier_ones(
        payload
            .files
            .iter()
            .map(relative_path)
            .collect::<Vec<_>>()
            .iter()
            .map(String::as_str),
    );
    let uploaded = AtomicUsize::new(0);
    let sender = FileSender {
        deps,
        conn_id,
        directory,
        cancel,
        meter: &meter,
        uploaded: &uploaded,
    };
    let sender = &sender;
    each_in_turn(
        &payload.files,
        |item, index| sender.send(item, index, false),
        job,
        |item| goes_beside_others(Some(item.size)) && !alike.contains(&relative_path(item)),
        |item, index, error| {
            let taken = is_conflict(error, SFTP_DESTINATION_EXISTS);
            async move {
                if !taken {
                    return Ok(false);
                }
                let replace = deps
                    .confirm(ConfirmRequest {
                        title: "Replace the existing file?".into(),
                        description: format!(
                            "{} already exists on {}.",
                            relative_path(item),
                            place.unwrap_or("the remote host")
                        ),
                        confirm_label: "Replace".into(),
                        destructive: true,
                    })
                    .await;
                if replace {
                    // A cancel while the question was open must stop the next request too.
                    check(cancel)?;
                    sender.send(item, index, true).await?;
                } else {
                    sender.meter.add_completed(item.size);
                }
                Ok(true)
            }
        },
    )
    .await?;
    drop(meter);

    reporter.report(|last| {
        last.name = payload
            .files
            .last()
            .map(|file| file.relative_path.clone())
            .or_else(|| directories.last().cloned())
            .unwrap_or_else(|| "Upload".into());
        last.loaded = total_bytes;
        last.total = total_or_none;
        last.bytes_per_second = 0.0;
        last.phase = TransferPhase::Complete;
        last.file_index = file_count;
    });
    Ok(UploadResult {
        uploaded: uploaded.load(Ordering::SeqCst),
        directories: directories.len(),
    })
}

/// The path of a dropped file below the upload directory.
fn relative_path(item: &DroppedFile) -> String {
    if item.relative_path.is_empty() {
        clean_relative_path(&item.file_name())
    } else {
        clean_relative_path(&item.relative_path)
    }
}

type OnProgress<'p> = &'p mut (dyn FnMut(&UploadProgress) + Send);

/// The drop's one progress state, which the files going at once all report into.
struct Reporter<'p> {
    shown: Mutex<(UploadProgress, OnProgress<'p>)>,
}

impl Reporter<'_> {
    fn report(&self, patch: impl FnOnce(&mut UploadProgress)) {
        let mut shown = self.shown.lock().unwrap_or_else(|e| e.into_inner());
        let (last, on_progress) = &mut *shown;
        patch(last);
        on_progress(last);
    }
}

/// Sends the files of a drop, each reporting into the drop's progress.
struct FileSender<'a, R> {
    deps: &'a dyn UploadDeps,
    conn_id: &'a str,
    directory: &'a str,
    cancel: &'a CancelSignal,
    meter: &'a TransferMeter<R>,
    uploaded: &'a AtomicUsize,
}

impl<R: FnMut(MeterProgress) + Send> FileSender<'_, R> {
    async fn send(
        &self,
        item: &DroppedFile,
        index: usize,
        overwrite: bool,
    ) -> Result<(), UploadError> {
        let relative = relative_path(item);
        let destination = join_remote_path(self.directory, &relative);
        // What identifies the file lets the server continue an upload of it that a lost
        // connection cut short.
        let source = tokio::select! {
            source = self.deps.source(item) => source?,
            () = self.cancel.cancelled() => return Err(UploadError::Cancelled),
        };
        // A cancel while the file was read for its fingerprint must stop the request too.
        check(self.cancel)?;
        let progress = self.meter.start(&relative, index + 1, Some(item.size));
        let request = async |source: Option<&UploadSource>| {
            let mut on_step = |step: UploadStep| match step {
                UploadStep::Progress(bytes) => progress.progress(bytes),
                UploadStep::Finalizing => progress.finalizing(item.size),
            };
            self.deps
                .upload(
                    self.conn_id,
                    &destination,
                    overwrite,
                    source,
                    item,
                    self.cancel,
                    &mut on_step,
                )
                .await
        };
        // What the server kept of an interrupted upload may not be this file's; then it goes
        // whole, as a new upload.
        let sent = match request(source.as_ref()).await {
            Err(error) if is_conflict(&error, SFTP_UPLOAD_MISMATCH) => match check(self.cancel) {
                Ok(()) => request(None).await,
                Err(cancelled) => Err(cancelled),
            },
            sent => sent,
        };
        match sent {
            Ok(()) => {
                progress.end(item.size);
                self.uploaded.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
            Err(error) => {
                progress.end(0);
                Err(error)
            }
        }
    }
}

impl JobError for UploadError {
    fn cancelled() -> Self {
        Self::Cancelled
    }

    fn worth_another_try(&self) -> bool {
        match self {
            Self::Cancelled => false,
            Self::Failed(problem) => problem.worth_another_try(),
        }
    }
}

impl JobError for Problem {
    fn cancelled() -> Self {
        Problem::with_code(499, "Transfer cancelled", TRANSFER_CANCELLED)
    }

    fn worth_another_try(&self) -> bool {
        self.status != 0 && self.status != 400
    }
}

/// The toast after an upload, e.g. "Uploaded 3 files" or "Uploaded 1 file to /srv/app".
pub fn upload_summary(result: UploadResult, directory: Option<&str>) -> String {
    let place =
        |preposition: &str| directory.map_or(String::new(), |dir| format!(" {preposition} {dir}"));
    if result.uploaded > 0 {
        let files = if result.uploaded == 1 {
            "1 file".to_string()
        } else {
            format!("{} files", result.uploaded)
        };
        return format!("Uploaded {files}{}", place("to"));
    }
    if result.directories > 0 {
        let folders = if result.directories == 1 {
            "1 folder".to_string()
        } else {
            format!("{} folders", result.directories)
        };
        return format!("Created {folders}{}", place("in"));
    }
    "Nothing was uploaded".into()
}

/// [`UploadDeps`] over a live connection: folders through [`SftpService::mkdir`], files through
/// [`SftpService::upload`], and the replace question through `confirm`.
pub struct SftpUploadDeps<C> {
    pub service: SftpService,
    pub confirm: C,
}

impl<C> UploadDeps for SftpUploadDeps<C>
where
    C: Fn(ConfirmRequest) -> BoxFuture<'static, bool> + Send + Sync,
{
    fn mkdir<'a>(
        &'a self,
        conn_id: &'a str,
        path: &'a str,
    ) -> BoxFuture<'a, Result<(), UploadError>> {
        Box::pin(async move {
            self.service.mkdir(conn_id, path, true).await?;
            Ok(())
        })
    }

    fn upload<'a>(
        &'a self,
        conn_id: &'a str,
        path: &'a str,
        overwrite: bool,
        source: Option<&'a UploadSource>,
        file: &'a DroppedFile,
        cancel: &'a CancelSignal,
        on_step: &'a mut (dyn FnMut(UploadStep) + Send),
    ) -> BoxFuture<'a, Result<(), UploadError>> {
        Box::pin(async move {
            let body = tokio::fs::File::open(&file.source)
                .await
                .map_err(Problem::from)?;
            let options = UploadOptions {
                overwrite,
                expected_mtime_ms: None,
                size: Some(file.size),
                source: source.copied(),
            };
            // Dropping the upload on cancel removes its staged temporary file.
            tokio::select! {
                result = self.service.upload(conn_id, path, &options, body, on_step) => {
                    result.map(|_| ()).map_err(UploadError::from)
                }
                () = cancel.cancelled() => Err(UploadError::Cancelled),
            }
        })
    }

    fn confirm(&self, request: ConfirmRequest) -> BoxFuture<'_, bool> {
        (self.confirm)(request)
    }
}
