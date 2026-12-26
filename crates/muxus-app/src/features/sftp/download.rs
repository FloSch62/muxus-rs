//! Saving downloaded files, several at once, and folders with everything in them (port of
//! `client/src/sftp-download.ts` and the download half of `client/src/api/transfers.ts`). One
//! file asks where to save it before its first byte is asked for; several files, or any
//! folder, ask for a folder once and everything is written into it, without replacing anything
//! there: a name already taken gets a number, as browsers number repeated downloads.
//!
//! The bytes go to disk as they arrive. A download that stops early keeps what it received,
//! up to a limit, so that downloading the file again asks only for the rest.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::fs::OpenOptions;
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use muxus_core::api::{SftpEntry, SftpEntryType, SftpListResponse};
use muxus_session::routes::sftp::SftpDownloadStream;
use muxus_session::{ApiError, ApiResult};
use muxus_ssh::sftp::transfer_queue::{
    Job, MeterProgress, Places, ReadAhead, TransferMeter, each_in_turn, goes_beside_others,
    no_answer,
};
use muxus_ssh::sftp::upload::{TransferPhase, join_remote_path};
use muxus_ssh::sftp::{ByteProgress, DownloadRange, ProgressMeter};

use super::format::format_size;
use super::transfer::{StopReason, TransferDirection, TransferProgressState, TransferStop};

/// Characters Windows refuses in a file name, path separators included.
const UNSAFE_NAME_CHARACTERS: &str = "\\/:*?\"<>|";

/// A remote name that every local file system accepts; browsers clean download names the same
/// way.
pub fn local_file_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|character| {
            if UNSAFE_NAME_CHARACTERS.contains(character) || (character as u32) < 32 {
                '_'
            } else {
                character
            }
        })
        .collect();
    // Windows cannot keep trailing dots and spaces on a name.
    let cleaned = cleaned.trim_end_matches(['.', ' ']);
    if cleaned.is_empty() {
        "download".into()
    } else {
        cleaned.into()
    }
}

/// "report.txt", then "report (1).txt", "report (2).txt" …; a dotfile keeps its leading dot.
pub fn numbered_file_name(name: &str, copy: usize) -> String {
    if copy == 0 {
        return name.into();
    }
    match name.rfind('.') {
        Some(dot) if dot > 0 => format!("{} ({copy}){}", &name[..dot], &name[dot..]),
        _ => format!("{name} ({copy})"),
    }
}

/// Create an empty file in `folder` without replacing anything there: a taken name (a file or
/// a folder) gets a number, as browsers number repeated downloads (`newFileIn`). Returns the
/// file created.
pub fn new_file_in(folder: &Path, name: &str) -> io::Result<PathBuf> {
    let base = local_file_name(name);
    refuse_reserved_name(&base)?;
    for copy in 0.. {
        let path = folder.join(numbered_file_name(&base, copy));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(_) => return Ok(path),
            // Windows answers "access denied", not "already exists", for a name a folder holds.
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists || path.exists() => continue,
            Err(error) => return Err(error),
        }
    }
    unreachable!("a free name is always found")
}

/// Removes the empty file that was created for a download that then failed. One that holds
/// data is another's by now, and stays.
pub fn remove_if_empty(file: &Path) {
    if std::fs::metadata(file).is_ok_and(|placeholder| placeholder.len() == 0) {
        let _ = std::fs::remove_file(file);
    }
}

/// What a skipped item's reason says of a name the local folder does not take.
const REFUSED_NAME: &str = "name not allowed locally";

/// Whether Windows keeps `name` for a device, whatever follows its first dot: `aux.c` and
/// `con` are the console and the auxiliary port there, not files. Opening one would write to
/// the device, or wait on it.
pub fn reserved_on_windows(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name);
    let stem = stem.trim_end_matches(' ').to_ascii_lowercase();
    if matches!(stem.as_str(), "con" | "prn" | "aux" | "nul" | "clock$") {
        return true;
    }
    ["com", "lpt"].iter().any(|port| {
        stem.strip_prefix(port).is_some_and(|digit| {
            matches!(digit, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9")
        })
    })
}

/// Turns down a name this system keeps for a device, as the local folder would.
fn refuse_reserved_name(name: &str) -> io::Result<()> {
    if cfg!(windows) && reserved_on_windows(name) {
        return Err(io::Error::new(io::ErrorKind::InvalidFilename, REFUSED_NAME));
    }
    Ok(())
}

/// Whether `error` turns the name down rather than the write: such an item is skipped, not
/// renamed, and the download goes on.
pub fn is_refused_name(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::InvalidFilename
}

/// Create a folder in `parent` without merging into anything there: a taken name (a file or a
/// folder) gets a number. Returns the folder created.
pub fn create_folder_in(parent: &Path, name: &str) -> io::Result<PathBuf> {
    let base = local_file_name(name);
    refuse_reserved_name(&base)?;
    for copy in 0.. {
        // A folder name has no extension to keep after the number.
        let candidate = if copy == 0 {
            base.clone()
        } else {
            format!("{base} ({copy})")
        };
        let path = parent.join(candidate);
        if std::fs::symlink_metadata(&path).is_ok() {
            continue;
        }
        match std::fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    unreachable!("a free name is always found")
}

// --- continuing interrupted downloads ----------------------------------------------------

/// What downloads that stopped early may keep in memory, in all; a download written to disk
/// keeps nothing of itself once it is past this.
pub const MAX_INTERRUPTED_DOWNLOAD_BYTES: usize = 256 * 1024 * 1024;

/// What a download that stopped early received, and the version of the file it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartialDownload {
    pub bytes: Vec<u8>,
    pub etag: String,
}

/// What downloads that stopped early received, by remote path, so that downloading the file
/// again continues them. They are held in memory, so only the newest are kept, up to
/// [`MAX_INTERRUPTED_DOWNLOAD_BYTES`] in all.
#[derive(Debug)]
pub struct InterruptedDownloads {
    /// Oldest first.
    parts: Vec<(String, PartialDownload)>,
    limit: usize,
}

impl Default for InterruptedDownloads {
    fn default() -> Self {
        Self::with_limit(MAX_INTERRUPTED_DOWNLOAD_BYTES)
    }
}

impl InterruptedDownloads {
    pub fn with_limit(limit: usize) -> Self {
        Self {
            parts: Vec::new(),
            limit,
        }
    }

    /// How much of the remote `file` an interrupted download left.
    pub fn kept(&self, file: &str) -> Option<&PartialDownload> {
        self.parts
            .iter()
            .find(|(kept, _)| kept == file)
            .map(|(_, partial)| partial)
    }

    fn take(&mut self, file: &str) -> Option<PartialDownload> {
        let index = self.parts.iter().position(|(kept, _)| kept == file)?;
        Some(self.parts.remove(index).1)
    }

    /// `keepInterruptedDownload`: the newest stay, the oldest go once the limit is passed, and
    /// a part larger than the limit is not kept at all.
    pub fn keep(&mut self, file: &str, partial: PartialDownload) {
        self.forget(file);
        if partial.bytes.len() > self.limit {
            return;
        }
        self.parts.push((file.to_string(), partial));
        let mut kept: usize = self.parts.iter().map(|(_, part)| part.bytes.len()).sum();
        while kept > self.limit && !self.parts.is_empty() {
            kept -= self.parts.remove(0).1.bytes.len();
        }
    }

    /// A download of the remote `file` finished; nothing of it is left to continue.
    pub fn forget(&mut self, file: &str) {
        self.parts.retain(|(kept, _)| kept != file);
    }
}

/// The window's interrupted downloads, shared by its file browsers.
pub type SharedInterruptedDownloads = Rc<RefCell<InterruptedDownloads>>;

/// One download's hold on what is kept of its remote file (`downloadResume`). It takes what an
/// interrupted download received, so the server is asked only for the rest, and when it goes
/// without [`forget`](Self::forget) it leaves what it has for the next download: unless Cancel
/// stopped it, which also drops what an earlier attempt received, even before an answer
/// arrives.
pub struct DownloadResume {
    file: String,
    store: SharedInterruptedDownloads,
    stop: TransferStop,
    etag: Option<String>,
    received: Vec<u8>,
}

impl DownloadResume {
    pub fn new(file: &str, store: &SharedInterruptedDownloads, stop: &TransferStop) -> Self {
        let partial = store.borrow_mut().take(file);
        let (etag, received) = match partial {
            Some(partial) => (Some(partial.etag), partial.bytes),
            None => (None, Vec::new()),
        };
        Self {
            file: file.to_string(),
            store: store.clone(),
            stop: stop.clone(),
            etag,
            received,
        }
    }

    /// The bytes an earlier attempt received: only the rest is asked for, unless the file
    /// changed.
    pub fn range(&self) -> Option<DownloadRange> {
        let etag = self.etag.clone()?;
        (!self.received.is_empty()).then_some(DownloadRange {
            start: self.received.len() as u64,
            etag,
        })
    }

    /// How much of a download is worth keeping in memory for its next attempt.
    fn limit(&self) -> u64 {
        self.store.borrow().limit as u64
    }

    /// Everything an attempt has when it stops early (`onInterrupted`).
    pub fn interrupted(&mut self, partial: PartialDownload) {
        self.etag = Some(partial.etag);
        self.received = partial.bytes;
    }

    /// The server sends the whole file: what was kept came from another version of it.
    fn start_over(&mut self, etag: Option<String>) {
        self.received.clear();
        self.etag = etag;
    }

    /// The whole file arrived.
    fn complete(&mut self) -> Vec<u8> {
        self.etag = None;
        std::mem::take(&mut self.received)
    }

    /// The download finished; nothing of the file is left to continue.
    pub fn forget(&mut self) {
        self.etag = None;
        self.received.clear();
    }
}

impl Drop for DownloadResume {
    fn drop(&mut self) {
        let Some(etag) = self.etag.take() else {
            return;
        };
        if self.received.is_empty() || self.stop.reason() == Some(StopReason::Cancelled) {
            return;
        }
        let bytes = std::mem::take(&mut self.received);
        self.store
            .borrow_mut()
            .keep(&self.file, PartialDownload { bytes, etag });
    }
}

/// A remote file as the server streams it (the response of `/download`).
pub trait DownloadStream {
    /// The byte the stream starts at: past 0 only where the asked range was honoured (206).
    fn start(&self) -> u64;
    /// The whole file's size, when the server reported one.
    fn size(&self) -> Option<u64>;
    fn etag(&self) -> Option<String>;
    fn mtime_ms(&self) -> Option<i64>;
    /// The next piece of the file; `None` at its end.
    fn next_chunk(&mut self) -> impl Future<Output = Option<ApiResult<Vec<u8>>>>;
}

impl DownloadStream for SftpDownloadStream {
    fn start(&self) -> u64 {
        self.start
    }

    fn size(&self) -> Option<u64> {
        self.size
    }

    fn etag(&self) -> Option<String> {
        self.etag.clone()
    }

    fn mtime_ms(&self) -> Option<i64> {
        self.mtime_ms
    }

    fn next_chunk(&mut self) -> impl Future<Output = Option<ApiResult<Vec<u8>>>> {
        SftpDownloadStream::next_chunk(self)
    }
}

/// Where the bytes of a download go as they arrive (the `WritableStream` of the TypeScript
/// client). The download waits for each write, so a slow disk slows the reading down.
pub trait DownloadSink {
    fn write(&mut self, bytes: Vec<u8>) -> impl Future<Output = ApiResult<()>>;

    /// Every byte has arrived: closes the destination, which can still take time.
    fn finish(&mut self) -> impl Future<Output = ApiResult<()>>;
}

/// The destination of a download that stays in memory.
enum Memory {}

impl DownloadSink for Memory {
    async fn write(&mut self, _bytes: Vec<u8>) -> ApiResult<()> {
        match *self {}
    }

    async fn finish(&mut self) -> ApiResult<()> {
        match *self {}
    }
}

enum Step {
    Chunk(Option<ApiResult<Vec<u8>>>),
    Stopped,
}

/// What a download tells while it runs.
pub struct DownloadEvents<'e, S> {
    /// Sees the answer before its first byte.
    pub on_head: &'e mut dyn FnMut(&S),
    pub on_progress: &'e mut dyn FnMut(ByteProgress),
    /// All bytes have arrived. Closing the destination can still take time.
    pub on_finalizing: &'e mut dyn FnMut(),
}

/// `downloadWithProgress`: what `resume` holds of an interrupted download is asked to be
/// continued; the server sends the rest, or the whole file once it changed. Without a `sink`
/// the bytes stay with `resume` and are the download; with one, they go there as they arrive,
/// what was kept first, and `resume` holds them only as long as they are worth keeping.
/// Resolves to the size of the whole file.
async fn receive<S: DownloadStream, K: DownloadSink>(
    open: impl AsyncFnOnce(Option<DownloadRange>) -> ApiResult<S>,
    resume: &mut DownloadResume,
    stop: &TransferStop,
    events: DownloadEvents<'_, S>,
    mut sink: Option<&mut K>,
) -> ApiResult<u64> {
    stop.check()?;
    let range = resume.range();
    let mut stream = open(range.clone()).await?;
    (events.on_head)(&stream);
    let continued = range.is_some_and(|range| stream.start() > 0 && stream.start() == range.start);
    if continued {
        resume.etag = stream.etag();
    } else if stream.start() > 0 {
        return Err(ApiError::internal(
            "the download does not start where it was asked to",
        ));
    } else {
        resume.start_over(stream.etag());
    }
    let offset = resume.received.len() as u64;
    let total = stream.size();
    let mut meter = ProgressMeter::starting_at(offset);
    if let Some(progress) = meter.report(offset, total, true) {
        (events.on_progress)(progress);
    }
    stop.check()?;
    // Only a prefix that can be continued needs to survive a failed read.
    let mut kept = sink.is_none() || resume.etag.is_some();
    if let Some(sink) = sink.as_deref_mut()
        && offset > 0
    {
        sink.write(resume.received.clone()).await?;
    }
    let mut loaded = offset;
    loop {
        let step =
            futures_lite::future::or(async { Step::Chunk(stream.next_chunk().await) }, async {
                stop.stopped().await;
                Step::Stopped
            })
            .await;
        let chunk = match step {
            Step::Chunk(Some(Ok(chunk))) => chunk,
            Step::Chunk(Some(Err(error))) => return Err(error),
            Step::Chunk(None) => break,
            Step::Stopped => return stop.check().map(|()| loaded),
        };
        loaded += chunk.len() as u64;
        match sink.as_deref_mut() {
            None => {
                resume.received.extend_from_slice(&chunk);
                if let Some(progress) = meter.report(loaded, total, false) {
                    (events.on_progress)(progress);
                }
            }
            Some(sink) => {
                // Dropped as soon as it would be too big to keep.
                if kept && loaded > resume.limit() {
                    kept = false;
                    resume.forget();
                }
                if kept {
                    resume.received.extend_from_slice(&chunk);
                }
                if let Some(progress) = meter.report(loaded, total, false) {
                    (events.on_progress)(progress);
                }
                sink.write(chunk).await?;
            }
        }
    }
    if total.is_some_and(|total| loaded != total) {
        return Err(ApiError::internal(
            "The download stopped before it finished",
        ));
    }
    let Some(sink) = sink else {
        if let Some(progress) = meter.report(loaded, total.or(Some(loaded)), true) {
            (events.on_progress)(progress);
        }
        return Ok(loaded);
    };
    // Nothing of a file that arrived in full is left to continue, whatever closing it does.
    resume.forget();
    if let Some(progress) = meter.report(loaded, total.or(Some(loaded)), true) {
        (events.on_progress)(progress);
    }
    (events.on_finalizing)();
    stop.check()?;
    sink.finish().await?;
    Ok(loaded)
}

/// Stream a download into memory while retaining byte-level progress
/// (`downloadBlobWithProgress`): what previews and the editor need. `on_head` sees the answer
/// before its first byte. Stopped early, the bytes received stay with `resume`.
pub async fn download_with_progress<S: DownloadStream>(
    open: impl AsyncFnOnce(Option<DownloadRange>) -> ApiResult<S>,
    resume: &mut DownloadResume,
    stop: &TransferStop,
    mut on_head: impl FnMut(&S),
    on_progress: &mut dyn FnMut(ByteProgress),
) -> ApiResult<Vec<u8>> {
    let events = DownloadEvents {
        on_head: &mut on_head,
        on_progress,
        on_finalizing: &mut || {},
    };
    receive(open, resume, stop, events, None::<&mut Memory>).await?;
    Ok(resume.complete())
}

/// Stream a download to `sink` (`downloadToStreamWithProgress`), which is asked to finish only
/// once every byte has arrived. Resolves to the size of the file. Stopped early, what was
/// received stays with `resume` while it is within [`MAX_INTERRUPTED_DOWNLOAD_BYTES`].
pub async fn download_to_sink_with_progress<S: DownloadStream, K: DownloadSink>(
    open: impl AsyncFnOnce(Option<DownloadRange>) -> ApiResult<S>,
    sink: &mut K,
    resume: &mut DownloadResume,
    stop: &TransferStop,
    events: DownloadEvents<'_, S>,
) -> ApiResult<u64> {
    receive(open, resume, stop, events, Some(sink)).await
}

// --- folders -----------------------------------------------------------------------------

// A download with folders is listed in full before anything is saved, and refused past these.
pub const MAX_FOLDER_DOWNLOAD_ENTRIES: usize = 10_000;
pub const MAX_FOLDER_DOWNLOAD_BYTES: u64 = 10 * 1024 * 1024 * 1024;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DownloadResult {
    /// Files saved, out of `file_count`.
    pub downloaded: usize,
    pub file_count: usize,
    /// Folders created, the selected ones included.
    pub folders: usize,
    /// What was left out, by path below the destination, each with the reason.
    pub skipped: Vec<String>,
    /// Cancel stopped the download; what was saved until then stays.
    pub cancelled: bool,
}

/// The question asked before a download with folders starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadQuestion {
    pub title: String,
    pub description: String,
    pub confirm_label: String,
}

/// A row of the listing, as selected in the file browser, with its remote path.
#[derive(Debug, Clone, PartialEq)]
pub struct DownloadTarget {
    pub entry: SftpEntry,
    pub path: String,
}

/// What a download needs from the outside: the remote side, the user and the local folder.
pub trait DownloadDeps {
    fn list(&self, conn_id: &str, path: &str) -> impl Future<Output = ApiResult<SftpListResponse>>;

    /// One whole file, streamed into `output`, which exists and is empty: the bytes reach it
    /// only once all of them have arrived (`saveRemoteFile`). What `resume` holds of an
    /// interrupted download of the file is continued, and what this one receives stays with
    /// `resume` if it stops early. Resolves to the size of the file.
    fn download(
        &self,
        conn_id: &str,
        path: &str,
        output: &Path,
        resume: &mut DownloadResume,
        progress: FileProgress<'_>,
    ) -> impl Future<Output = ApiResult<u64>>;

    /// Asks the user; `true` starts the download.
    fn confirm(&self, question: DownloadQuestion) -> impl Future<Output = bool>;

    /// [`create_folder_in`].
    fn create_folder(
        &self,
        parent: &Path,
        name: &str,
    ) -> impl Future<Output = io::Result<PathBuf>> {
        std::future::ready(create_folder_in(parent, name))
    }

    /// [`new_file_in`].
    fn new_file(&self, folder: &Path, name: &str) -> impl Future<Output = io::Result<PathBuf>> {
        std::future::ready(new_file_in(folder, name))
    }

    /// [`remove_if_empty`].
    fn remove_if_empty(&self, file: &Path) -> impl Future<Output = ()> {
        remove_if_empty(file);
        std::future::ready(())
    }
}

/// What the download of one file of several tells.
pub struct FileProgress<'p> {
    pub on_progress: &'p mut dyn FnMut(ByteProgress),
    /// All bytes have arrived. Closing the file can still take time.
    pub on_finalizing: &'p mut dyn FnMut(),
}

#[derive(Clone)]
struct RemoteItem {
    path: String,
    /// Path below the destination, with `/` separators.
    relative_path: String,
    /// Absent where the server did not tell.
    size: Option<u64>,
}

fn plural(count: usize, one: &str) -> String {
    format!("{count} {one}{}", if count == 1 { "" } else { "s" })
}

fn parent_of(relative_path: &str) -> &str {
    relative_path
        .rfind('/')
        .map_or("", |slash| &relative_path[..slash])
}

fn name_of(relative_path: &str) -> &str {
    relative_path
        .rfind('/')
        .map_or(relative_path, |slash| &relative_path[slash + 1..])
}

/// A single path element; any other name in a listing could reach outside the folder, here or
/// on the server.
fn is_entry_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains('/') && !name.contains('\0')
}

/// The folder's own name, for messages.
pub fn folder_name(folder: &Path) -> Option<String> {
    folder
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
}

/// `error`, its message led by what failed and where; a stop stays as is, so the caller can
/// tell why it stopped.
fn could_not(action: &str, relative_path: &str, error: ApiError, stop: &TransferStop) -> ApiError {
    if stop.is_stopped() {
        return error;
    }
    ApiError {
        message: format!("Could not {action} {relative_path}: {}", error.message),
        ..error
    }
}

fn local_failure(
    action: &str,
    relative_path: &str,
    error: &io::Error,
    stop: &TransferStop,
) -> ApiError {
    could_not(
        action,
        relative_path,
        ApiError::internal(error.to_string()),
        stop,
    )
}

/// What a folder download reads and reports with.
pub struct DownloadOptions<'a, D: DownloadDeps> {
    pub stop: &'a TransferStop,
    pub interrupted: &'a SharedInterruptedDownloads,
    /// The places its requests share with the other transfers: [`Places::shared`] in the app.
    pub places: Places,
    pub on_progress: &'a mut dyn FnMut(&TransferProgressState),
    pub deps: &'a D,
}

/// The one progress state of a download, which the files under way at once all report into.
struct Shown<'p> {
    last: TransferProgressState,
    on_progress: &'p mut dyn FnMut(&TransferProgressState),
}

impl Shown<'_> {
    fn report(&mut self, patch: impl FnOnce(&mut TransferProgressState)) {
        patch(&mut self.last);
        (self.on_progress)(&self.last);
    }
}

/// Download files, and folders with everything below them, into `destination`. Folders are
/// listed in full first, refused past the limits and confirmed with their totals. Links,
/// special files and names that are not a single entry or that the local folder refuses are
/// skipped. A file an earlier download left unfinished continues where it stopped. `None`
/// when the user declines, and what was saved after Cancel; stopped otherwise, it fails, a
/// failure naming the item it stopped at.
pub async fn download_from_remote<D: DownloadDeps>(
    conn_id: &str,
    targets: &[DownloadTarget],
    destination: &Path,
    options: DownloadOptions<'_, D>,
) -> ApiResult<Option<DownloadResult>> {
    let stop = options.stop;
    let run = Download {
        conn_id,
        destination,
        stop,
        interrupted: options.interrupted,
        job: Job {
            cancel: Some(stop.signal().clone()),
            places: options.places,
        },
        deps: options.deps,
        shown: RefCell::new(Shown {
            last: TransferProgressState {
                direction: TransferDirection::Download,
                name: targets.first().map_or_else(
                    || "Download".to_string(),
                    |target| target.entry.name.clone(),
                ),
                loaded: 0,
                total: None,
                bytes_per_second: 0.,
                phase: TransferPhase::Preparing,
                file_index: Some(0),
                file_count: Some(0),
            },
            on_progress: options.on_progress,
        }),
        result: RefCell::new(DownloadResult::default()),
    };
    let outcome = run.run(targets).await;
    let result = run.result.into_inner();
    match outcome {
        Ok(true) => Ok(Some(result)),
        Ok(false) => Ok(None),
        // Any other stop fails, so the caller can tell a closed browser from a lost connection.
        Err(_) if stop.reason() == Some(StopReason::Cancelled) => Ok(Some(DownloadResult {
            cancelled: true,
            ..result
        })),
        // What a stopped request failed with says less than the stop itself.
        Err(error) => Err(stop.check().err().unwrap_or(error)),
    }
}

struct Download<'a, D: DownloadDeps> {
    conn_id: &'a str,
    destination: &'a Path,
    stop: &'a TransferStop,
    interrupted: &'a SharedInterruptedDownloads,
    job: Job,
    deps: &'a D,
    shown: RefCell<Shown<'a>>,
    result: RefCell<DownloadResult>,
}

impl<D: DownloadDeps> Download<'_, D> {
    fn report(&self, patch: impl FnOnce(&mut TransferProgressState)) {
        self.shown.borrow_mut().report(patch);
    }

    fn skip(&self, what: String) {
        self.result.borrow_mut().skipped.push(what);
    }

    /// `false` when the user declined.
    async fn run(&self, targets: &[DownloadTarget]) -> ApiResult<bool> {
        let mut files: Vec<RemoteItem> = Vec::new();
        // Folders found while listing are appended, so parents come before their children.
        let mut folders: Vec<RemoteItem> = Vec::new();
        let mut directories: Vec<String> = Vec::new();
        let mut total_bytes = 0u64;
        for target in targets {
            let item = |size| RemoteItem {
                path: target.path.clone(),
                relative_path: target.entry.name.clone(),
                size,
            };
            if !is_entry_name(&target.entry.name) {
                self.skip(format!("{} (invalid name)", target.entry.name));
            } else if target.entry.kind == SftpEntryType::File {
                total_bytes += target.entry.size.unwrap_or(0);
                files.push(item(target.entry.size));
            } else if target.entry.kind == SftpEntryType::Dir {
                folders.push(item(None));
            }
        }
        self.report(|_| {});
        let mut entries = targets.len();
        let mut listed: HashSet<String> = HashSet::new();
        // Folders are listed a few ahead of the one being looked at.
        let mut listings = ReadAhead::new(
            folders.clone(),
            async |folder: RemoteItem| {
                self.deps
                    .list(self.conn_id, &folder.path)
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
            // A server that lists a link as the folder it points to must not lead back into
            // the download.
            if !listed.insert(listing.path.clone()) {
                self.skip(format!("{folder_relative} (link)"));
                continue;
            }
            directories.push(folder_relative.clone());
            for entry in &listing.entries {
                let relative_path = format!("{folder_relative}/{}", entry.name);
                let child = |size| RemoteItem {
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
            if entries > MAX_FOLDER_DOWNLOAD_ENTRIES {
                return Err(ApiError::internal(
                    "More than 10,000 files and folders to download. Download fewer or smaller folders.",
                ));
            }
            if total_bytes > MAX_FOLDER_DOWNLOAD_BYTES {
                return Err(ApiError::internal(format!(
                    "More than {} to download. Download fewer or smaller folders.",
                    format_size(Some(MAX_FOLDER_DOWNLOAD_BYTES))
                )));
            }
        }
        drop(listings);

        if !folders.is_empty() {
            let (created, skipped) = (directories.len(), self.result.borrow().skipped.len());
            let mut description = format!(
                "{} {} created in {}.",
                plural(created, "folder"),
                if created == 1 { "is" } else { "are" },
                folder_name(self.destination)
                    .unwrap_or_else(|| self.destination.display().to_string()),
            );
            if skipped > 0 {
                description.push_str(&format!(
                    " {} {} skipped.",
                    plural(skipped, "item"),
                    if skipped == 1 { "is" } else { "are" }
                ));
            }
            let confirmed = self
                .deps
                .confirm(DownloadQuestion {
                    title: format!(
                        "Download {} ({})?",
                        plural(files.len(), "file"),
                        format_size(Some(total_bytes))
                    ),
                    description,
                    confirm_label: "Download".into(),
                })
                .await;
            if !confirmed {
                return Ok(false);
            }
            // A stop while the question was open must come before anything is saved.
            self.stop.check()?;
        }

        let mut local: HashMap<String, PathBuf> =
            HashMap::from([(String::new(), self.destination.to_path_buf())]);
        for relative_path in &directories {
            self.stop.check()?;
            // Missing: inside a folder whose name was refused.
            let Some(parent) = local.get(parent_of(relative_path)).cloned() else {
                continue;
            };
            match self
                .deps
                .create_folder(&parent, name_of(relative_path))
                .await
            {
                Ok(created) => {
                    local.insert(relative_path.clone(), created);
                    self.result.borrow_mut().folders += 1;
                }
                Err(error) if is_refused_name(&error) => {
                    self.skip(format!("{relative_path} ({REFUSED_NAME})"));
                }
                Err(error) => {
                    return Err(local_failure("create", relative_path, &error, self.stop));
                }
            }
        }
        let transfers: Vec<&RemoteItem> = files
            .iter()
            .filter(|file| local.contains_key(parent_of(&file.relative_path)))
            .collect();
        let transfer_bytes: u64 = transfers.iter().filter_map(|file| file.size).sum();
        self.result.borrow_mut().file_count = transfers.len();

        self.report(|last| last.file_count = Some(transfers.len()));
        let meter = TransferMeter::new(transfer_bytes, |progress: MeterProgress| {
            self.report(|last| {
                last.name = progress.name;
                last.file_index = Some(progress.file_index);
                last.loaded = progress.loaded;
                last.total = progress.total;
                last.bytes_per_second = progress.bytes_per_second;
                last.phase = progress.phase;
            });
        });
        // One name is chosen after the other: two files under way may ask for the same one.
        let naming = tokio::sync::Mutex::new(());
        let (local, meter, naming) = (&local, &meter, &naming);
        each_in_turn(
            &transfers,
            |file: &&RemoteItem, index| async move {
                let progress = meter.start(&file.relative_path, index + 1, file.size);
                progress.preparing();
                let parent = &local[parent_of(&file.relative_path)];
                let created = {
                    let _turn = naming.lock().await;
                    self.deps
                        .new_file(parent, name_of(&file.relative_path))
                        .await
                };
                let output = match created {
                    Ok(output) => output,
                    Err(error) => {
                        progress.end(0);
                        if !is_refused_name(&error) {
                            return Err(local_failure(
                                "save",
                                &file.relative_path,
                                &error,
                                self.stop,
                            ));
                        }
                        self.skip(format!("{} ({REFUSED_NAME})", file.relative_path));
                        return Ok(());
                    }
                };
                // Stopped early, `resume` leaves what the file received for its next download; a
                // Cancel later in the job must leave what another download keeps of this file.
                let mut resume = DownloadResume::new(&file.path, self.interrupted, self.stop);
                let loaded = Cell::new(0u64);
                let downloaded = self
                    .deps
                    .download(
                        self.conn_id,
                        &file.path,
                        &output,
                        &mut resume,
                        FileProgress {
                            on_progress: &mut |bytes: ByteProgress| {
                                loaded.set(bytes.loaded);
                                progress.progress(bytes);
                            },
                            on_finalizing: &mut || progress.finalizing(loaded.get()),
                        },
                    )
                    .await;
                match downloaded {
                    Ok(size) => progress.end(size),
                    Err(error) => {
                        progress.end(0);
                        // The file was created, empty, before anything was asked of the host.
                        self.deps.remove_if_empty(&output).await;
                        return Err(could_not("download", &file.relative_path, error, self.stop));
                    }
                }
                resume.forget();
                drop(resume);
                self.result.borrow_mut().downloaded += 1;
                Ok(())
            },
            &self.job,
            |file| goes_beside_others(file.size),
            no_answer,
        )
        .await?;

        let (downloaded, created) = {
            let result = self.result.borrow();
            (result.downloaded, result.folders)
        };
        let completed = meter.completed();
        self.report(|last| {
            last.name = if downloaded > 0 || created == 0 {
                plural(downloaded, "file")
            } else {
                plural(created, "folder")
            };
            last.loaded = completed;
            last.total = Some(completed);
            last.bytes_per_second = 0.;
            last.phase = TransferPhase::Complete;
            last.file_index = Some(transfers.len());
            last.file_count = Some(transfers.len());
        });
        Ok(true)
    }
}

/// The toast after a download, e.g. "Downloaded 3 files to Downloads".
pub fn download_summary(result: &DownloadResult, folder: Option<&str>) -> String {
    let DownloadResult {
        downloaded,
        file_count,
        folders,
        skipped,
        cancelled,
    } = result;
    let place = |preposition: &str| {
        folder.map_or(String::new(), |folder| format!(" {preposition} {folder}"))
    };
    if *cancelled {
        return if *downloaded > 0 {
            format!(
                "Download cancelled: {downloaded} of {} saved{}",
                plural(*file_count, "file"),
                place("in")
            )
        } else if *folders > 0 {
            format!(
                "Download cancelled: {} created{}",
                plural(*folders, "folder"),
                place("in")
            )
        } else {
            "Download cancelled".into()
        };
    }
    let done = if *downloaded > 0 {
        format!("Downloaded {}{}", plural(*downloaded, "file"), place("to"))
    } else if *folders > 0 {
        format!("Created {}{}", plural(*folders, "folder"), place("in"))
    } else {
        "Nothing was downloaded".into()
    };
    if skipped.is_empty() {
        done
    } else {
        format!("{done}; {} skipped", plural(skipped.len(), "item"))
    }
}

#[cfg(test)]
mod tests;
