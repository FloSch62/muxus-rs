//! SFTP file operations on a live SSH connection (port of `server/src/routes/sftp.ts` and
//! `sftp-upload.ts`).
//!
//! The connection id comes from the terminal's `ready` message, so the file panel shares the
//! session's single SSH connection (MobaXterm-style) instead of dialing a second one. Each
//! operation holds an SFTP lease on that connection while it runs, and every operation shares the
//! connection's one SFTP session. The HTTP routes became methods; their failures are [`Problem`]s
//! carrying the status the route answered with.
//!
//! The connection [`LOCAL_FILES_CONNECTION`] is this computer's own files, served by the same
//! operations: a local session's browser, and the local side of a transfer.
//!
//! On a slow link every answer waited for is a round trip, so requests that do not need each
//! other's answers are sent together.

use std::collections::{HashMap, HashSet};
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, ready};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use russh_sftp::protocol::{FileAttributes, OpenFlags, SftpHandle, StatusCode};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use super::delete::delete_tree;
use super::fs::{CHUNK, RemoteFs, SftpError, SftpResult, WriteError, sent};
use super::lease::{SftpLease, SftpWindowLease};
use super::local::{LOCAL_FILES_CONNECTION, LocalFiles};
use super::paths;
use super::progress::{ByteProgress, ProgressMeter, UploadStep};
use super::types::{
    SftpClipboardImageResponse, SftpCopyRequest, SftpEntry, SftpEntryType, SftpFileResponse,
    SftpFileSaveRequest, SftpFileSaveResponse, SftpHomeResponse, SftpListResponse, SftpOkResponse,
    SftpUploadResponse,
};
use crate::Problem;
use crate::connection::leases::ConnectionLeaseOwner;
use crate::connection::manager::SshConnectionManager;

/// Directory-tree deletes stop after this many entries — runaway guard.
pub const MAX_RECURSIVE_DELETE: usize = 10_000;
/// The editor is a text editor, not a way to accidentally buffer huge remote artifacts.
pub const MAX_EDITOR_BYTES: u64 = 8 * 1024 * 1024;
/// A new file's mode, less the server's umask: what `sftp put` gives a typical file.
pub const NEW_FILE_MODE: u32 = 0o644;
/// Pasted clipboard images are readable by their owner only.
pub const CLIPBOARD_IMAGE_MODE: u32 = 0o600;
pub const CLIPBOARD_IMAGE_TEMP_DIR: &str = "/tmp";
/// How many bytes just before where an upload continues must match the staged file.
pub const RESUME_CHECK_BYTES: u64 = 64 * 1024;
/// How many links of a listing are followed at once to see what they lead to.
const LINK_TARGET_CONCURRENCY: usize = 16;

/// Problem codes the client acts on.
pub const SFTP_DESTINATION_EXISTS: &str = "SFTP_DESTINATION_EXISTS";
pub const SFTP_DESTINATION_IS_DIRECTORY: &str = "SFTP_DESTINATION_IS_DIRECTORY";
pub const SFTP_DESTINATION_IS_SYMLINK: &str = "SFTP_DESTINATION_IS_SYMLINK";
pub const SFTP_EDITOR_SYMLINK: &str = "SFTP_EDITOR_SYMLINK";
pub const SFTP_FILE_CHANGED: &str = "SFTP_FILE_CHANGED";
/// What the server kept of an interrupted upload is not this file's: send it again, whole.
pub const SFTP_UPLOAD_MISMATCH: &str = "SFTP_UPLOAD_MISMATCH";
/// A copy takes one file; a folder is walked by who asks for it.
pub const SFTP_NOT_A_FILE: &str = "SFTP_NOT_A_FILE";
pub const SFTP_SAME_FILE: &str = "SFTP_SAME_FILE";
/// Why a file is not one for the editor: the client offers its other ways to open it.
pub const EDITOR_FILE_TOO_LARGE: &str = "EDITOR_FILE_TOO_LARGE";
pub const EDITOR_BINARY_FILE: &str = "EDITOR_BINARY_FILE";
pub const EDITOR_NOT_UTF8: &str = "EDITOR_NOT_UTF8";

const S_IFMT: u32 = 0o170000;
const S_IFDIR: u32 = 0o040000;
const S_IFREG: u32 = 0o100000;
const S_IFLNK: u32 = 0o120000;

impl From<SftpError> for Problem {
    fn from(err: SftpError) -> Self {
        Problem::internal(err.message())
    }
}

impl From<WriteError> for Problem {
    fn from(err: WriteError) -> Self {
        Problem::internal(err.message())
    }
}

/// The local file an upload sends (the `size`, `lastModified` and `fingerprint` query
/// parameters): an interrupted upload of the same file continues.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UploadSource {
    pub size: u64,
    /// The local modification time (ms).
    pub last_modified: i64,
    /// SHA-256 of samples spread over the file ([`upload_fingerprint`](super::upload::upload_fingerprint)).
    pub fingerprint: [u8; 32],
}

/// `Number.MAX_SAFE_INTEGER`.
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

/// `Number(value)` of a query value, when it is a safe integer.
fn safe_integer(value: Option<&str>) -> Option<f64> {
    let text = value?.trim();
    let number = if text.is_empty() {
        0.0
    } else {
        text.parse::<f64>().ok()?
    };
    (number.is_finite() && number.fract() == 0.0 && number.abs() <= MAX_SAFE_INTEGER)
        .then_some(number)
}

impl UploadSource {
    /// Parses the query values the TypeScript route accepted; none of them is no source.
    pub fn from_query(
        size: Option<&str>,
        last_modified: Option<&str>,
        fingerprint: Option<&str>,
    ) -> Result<Option<Self>, Problem> {
        if size.is_none() && last_modified.is_none() && fingerprint.is_none() {
            return Ok(None);
        }
        let invalid = || {
            Problem::bad_request("size, lastModified and fingerprint must describe the local file")
        };
        let size = safe_integer(size)
            .filter(|size| *size >= 0.0)
            .ok_or_else(invalid)?;
        let last_modified = safe_integer(last_modified).ok_or_else(invalid)?;
        let digits = fingerprint
            .filter(|text| {
                text.len() == 64
                    && text
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            })
            .ok_or_else(invalid)?;
        let mut fingerprint = [0u8; 32];
        hex::decode_to_slice(digits, &mut fingerprint).map_err(|_| invalid())?;
        Ok(Some(Self {
            size: size as u64,
            last_modified: last_modified as i64,
            fingerprint,
        }))
    }

    /// Names the staged file of this local file's uploads.
    fn key(&self) -> String {
        let described = format!(
            "{}:{}:{}",
            self.size,
            self.last_modified,
            hex::encode(self.fingerprint)
        );
        hex::encode(Sha256::digest(described.as_bytes()))[..12].to_string()
    }
}

/// Upload request options (the `overwrite` and `expectedMtimeMs` query parameters).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct UploadOptions {
    /// Replace an existing regular file; the user agreed to it.
    pub overwrite: bool,
    /// Upload only if the remote file still has this modification time (ms).
    pub expected_mtime_ms: Option<f64>,
    /// Size of the body, for progress only.
    pub size: Option<u64>,
    /// The local file being sent, when an interrupted upload of it may be continued.
    pub source: Option<UploadSource>,
}

impl UploadOptions {
    /// Parses the query values the TypeScript route accepted.
    pub fn from_query(
        overwrite: Option<&str>,
        expected_mtime_ms: Option<&str>,
    ) -> Result<Self, Problem> {
        let overwrite = match overwrite {
            None | Some("false") => false,
            Some("true") => true,
            Some(_) => return Err(Problem::bad_request("overwrite must be true or false")),
        };
        let expected_mtime_ms = match expected_mtime_ms {
            None => None,
            // `Number(value)`: blank text is 0, anything unparsable is NaN and rejected below.
            Some(text) if text.trim().is_empty() => Some(0.0),
            Some(text) => Some(text.trim().parse::<f64>().unwrap_or(f64::NAN)),
        };
        let options = Self {
            overwrite,
            expected_mtime_ms,
            size: None,
            source: None,
        };
        options.validate()?;
        Ok(options)
    }

    fn validate(&self) -> Result<(), Problem> {
        match self.expected_mtime_ms {
            Some(value) if !value.is_finite() || value < 0.0 => {
                Err(Problem::bad_request("expectedMtimeMs must be a timestamp"))
            }
            _ => Ok(()),
        }
    }
}

struct DownloadTicket {
    conn_id: String,
    path: String,
}

/// Drag-out download tickets. A listing can stay on screen long before a file is dragged out of
/// it, and a drag whose download fails leaves the file manager with an empty file. So a ticket
/// lasts as long as its connection: each remote file keeps one ticket across listings, and all
/// of them go when the connection closes.
#[derive(Default)]
struct DownloadTickets {
    by_ticket: HashMap<String, DownloadTicket>,
    /// Connection id → remote path → ticket.
    by_connection: HashMap<String, HashMap<String, String>>,
}

/// Where a download continues: `Range: bytes=<start>-` under an `If-Range` with the validator
/// the interrupted attempt was answered with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadRange {
    pub start: u64,
    pub etag: String,
}

/// Staged uploads in progress, by connection: the same file sent twice at once goes under a
/// random name the second time instead of into the same file.
type StagedUploads = Arc<Mutex<HashSet<String>>>;

/// One staged upload's entry; it goes when the upload ends or is dropped.
struct StagedUpload {
    uploads: StagedUploads,
    key: String,
}

impl StagedUpload {
    /// `None` while another upload of the same file is staged under that name.
    fn claim(uploads: &StagedUploads, key: String) -> Option<Self> {
        let claimed = uploads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone());
        claimed.then(|| Self {
            uploads: uploads.clone(),
            key,
        })
    }
}

impl Drop for StagedUpload {
    fn drop(&mut self) {
        self.uploads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.key);
    }
}

/// The SFTP operations of the file browser and the remote editor.
#[derive(Clone)]
pub struct SftpService {
    manager: SshConnectionManager,
    local: Arc<LocalFiles>,
    tickets: Arc<Mutex<DownloadTickets>>,
    staged_uploads: StagedUploads,
}

impl SftpService {
    pub fn new(manager: SshConnectionManager) -> Self {
        let home = crate::local_env::LocalEnv::current().home;
        Self::with_local_files(manager, LocalFiles::new(home))
    }

    /// The service with `local` as this computer's files (the connection `local`).
    pub fn with_local_files(manager: SshConnectionManager, local: LocalFiles) -> Self {
        Self {
            manager,
            local: Arc::new(local),
            tickets: Arc::new(Mutex::new(DownloadTickets::default())),
            staged_uploads: StagedUploads::default(),
        }
    }

    /// This computer's files as the connection `local` serves them.
    pub fn local_files(&self) -> &Arc<LocalFiles> {
        &self.local
    }

    pub fn manager(&self) -> &SshConnectionManager {
        &self.manager
    }

    /// Holds the connection open while a file browser window shows it (`/ws/sftp/:connId/lease`).
    pub fn hold_window(&self, conn_id: &str) -> Result<SftpWindowLease, Problem> {
        SftpWindowLease::acquire(&self.manager, conn_id)
    }

    /// A further lease on the connection, for work that outlives the operation's own.
    fn lease(&self, conn_id: &str) -> Option<SftpLease> {
        if conn_id == LOCAL_FILES_CONNECTION {
            return Some(SftpLease::Local);
        }
        SftpLease::acquire(&self.manager, conn_id, ConnectionLeaseOwner::Sftp)
    }

    /// An SFTP lease for one operation, plus the connection's shared session. A system OpenSSH
    /// session's connId reaches the login its terminal shares.
    async fn acquire(&self, conn_id: &str) -> Result<(SftpLease, RemoteFs), Problem> {
        let lease = self
            .lease(conn_id)
            .ok_or_else(|| Problem::not_found("connection not found"))?;
        let Some(source) = lease.source() else {
            return Ok((lease, RemoteFs::local(self.local.clone())));
        };
        // A failed session open drops (releases) the lease again.
        let fs = RemoteFs::open_on(source).await.map_err(Problem::internal)?;
        Ok((lease, fs))
    }

    fn issue_download_ticket(&self, connection: &SftpLease, file: String) -> String {
        let conn_id = connection.connection_id().to_string();
        let mut tickets = self.tickets.lock().unwrap_or_else(|e| e.into_inner());
        if !tickets.by_connection.contains_key(&conn_id) {
            tickets
                .by_connection
                .insert(conn_id.clone(), HashMap::new());
            // Every ticket of the connection goes when it closes.
            let all = self.tickets.clone();
            let closed = connection.connection_closed();
            let closing = conn_id.clone();
            tokio::spawn(async move {
                closed.await;
                let mut tickets = all.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(issued) = tickets.by_connection.remove(&closing) {
                    for ticket in issued.values() {
                        tickets.by_ticket.remove(ticket);
                    }
                }
            });
        }
        if let Some(existing) = tickets
            .by_connection
            .get(&conn_id)
            .and_then(|issued| issued.get(&file))
        {
            return existing.clone();
        }
        let ticket =
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(rand::random::<[u8; 18]>());
        tickets
            .by_connection
            .entry(conn_id.clone())
            .or_default()
            .insert(file.clone(), ticket.clone());
        tickets.by_ticket.insert(
            ticket.clone(),
            DownloadTicket {
                conn_id,
                path: file,
            },
        );
        ticket
    }

    /// The remote user's home directory. Kept for API compatibility; the client resolves `.`
    /// through [`list`](Self::list) so its initial directory load needs one round trip.
    pub async fn home(&self, conn_id: &str) -> Result<SftpHomeResponse, Problem> {
        let (_lease, fs) = self.acquire(conn_id).await?;
        Ok(SftpHomeResponse {
            path: fs.realpath(".").await?,
        })
    }

    /// A directory listing; `path` may be relative (`.` is the home directory). Regular files
    /// carry a drag-out download ticket, valid while the connection lasts.
    pub async fn list(&self, conn_id: &str, path: &str) -> Result<SftpListResponse, Problem> {
        let (lease, fs) = self.acquire(conn_id).await?;
        let dir = require_path(path)?;
        let (resolved, listing) = list_resolved(&fs, dir).await?;
        // A file of this computer is not dragged out of the window to download it.
        let tickets = !fs.is_local();
        let mut entries: Vec<SftpEntry> = listing
            .into_iter()
            .filter(|item| item.filename != "." && item.filename != "..")
            .map(|item| {
                let mode = item.attrs.permissions.unwrap_or(0);
                let kind = entry_type(mode);
                let (owner, group) = owner_from_longname(&item.longname);
                let download_ticket = (tickets && kind == SftpEntryType::File).then(|| {
                    self.issue_download_ticket(&lease, paths::join(&resolved, &item.filename))
                });
                SftpEntry {
                    name: item.filename,
                    kind,
                    size: item.attrs.size,
                    mtime_ms: mtime_ms(item.attrs.mtime),
                    mode: Some(mode & 0o7777),
                    owner,
                    group,
                    target: None,
                    download_ticket,
                    target: None,
                }
            })
            .collect();
        resolve_link_targets(&fs, &resolved, &mut entries).await;
        Ok(SftpListResponse {
            path: resolved,
            entries,
        })
    }

    /// Streams a remote file. The download keeps its SFTP lease until it is read through or
    /// dropped, so closing the terminal tab cannot tear the shared transport out from under it.
    pub async fn download(&self, conn_id: &str, path: &str) -> Result<SftpDownload, Problem> {
        self.download_from(conn_id, path, None).await
    }

    /// [`download`](Self::download), continuing at `range` while the file is still the one the
    /// interrupted attempt read: its validator (host, path, size and modification time) must
    /// match, or the whole file is sent. [`SftpDownload::start`] says which it is.
    pub async fn download_from(
        &self,
        conn_id: &str,
        path: &str,
        range: Option<&DownloadRange>,
    ) -> Result<SftpDownload, Problem> {
        let (lease, fs) = self.acquire(conn_id).await?;
        let file = require_path(path)?;
        // Opened before anything is answered, so a file the user may not read fails with that
        // error instead of a download that never delivers a byte.
        let (stated, opened) = tokio::join!(fs.stat(file), fs.open(file, OpenFlags::READ, None));
        let (stat, handle) = match (stated, opened) {
            (Ok(stat), Ok(handle)) => (stat, handle),
            (stated, opened) => {
                let asked = stated.err();
                return Err(match opened {
                    Ok(handle) => {
                        // The session is kept until the file is closed again.
                        close_unread(&fs, handle, Some(lease));
                        asked.map_or_else(|| Problem::internal("Failure"), Problem::from)
                    }
                    Err(err) => asked.unwrap_or(err).into(),
                });
            }
        };
        let etag = download_etag(lease.mux_key(), file, &stat);
        let start = match (&etag, stat.size) {
            (Some(etag), Some(size)) => range_start(range, etag, size),
            _ => 0,
        };
        Ok(SftpDownload::begin(
            lease,
            &fs,
            handle,
            DownloadHead {
                name: paths::basename(file),
                size: stat.size,
                mtime_ms: mtime_ms(stat.mtime),
                etag,
                start,
            },
        ))
    }

    /// Streams the file a listing's download ticket names (native drag-out downloads).
    pub async fn drag_download(
        &self,
        conn_id: &str,
        ticket: &str,
    ) -> Result<SftpDownload, Problem> {
        let file = {
            let tickets = self.tickets.lock().unwrap_or_else(|e| e.into_inner());
            match tickets.by_ticket.get(ticket) {
                Some(value) if value.conn_id == conn_id => value.path.clone(),
                _ => return Err(Problem::new(401, "download ticket is missing or expired")),
            }
        };
        let (lease, fs) = self.acquire(conn_id).await?;
        let stat = fs.stat(&file).await?;
        let handle = fs.open(&file, OpenFlags::READ, None).await?;
        Ok(SftpDownload::begin(
            lease,
            &fs,
            handle,
            DownloadHead {
                name: paths::basename(&file),
                size: stat.size,
                mtime_ms: None,
                etag: None,
                start: 0,
            },
        ))
    }

    /// Opens a UTF-8 text file for the editor, with the metadata a later save checks against.
    pub async fn read_file(&self, conn_id: &str, path: &str) -> Result<SftpFileResponse, Problem> {
        let (lease, fs) = self.acquire(conn_id).await?;
        let file = require_path(path)?;
        let (stated, opened) = tokio::join!(fs.lstat(file), fs.open(file, OpenFlags::READ, None));
        // The editor has its answer before the file is closed again: that is a round trip it
        // does not wait for, and the session is kept until it is done.
        let mut handle = opened.as_ref().ok().cloned();
        let unread = |handle: &mut Option<SftpHandle>, lease: SftpLease| {
            if let Some(handle) = handle.take() {
                close_unread(&fs, handle, Some(lease));
            }
        };
        // What the file is decides first, as it did when it was asked about before it was opened.
        let attrs = match stated {
            Ok(attrs) => attrs,
            Err(err) => {
                unread(&mut handle, lease);
                return Err(err.into());
            }
        };
        let refusal = if is_dir(&attrs) {
            Some(Problem::bad_request("cannot edit a directory"))
        } else if is_symlink(&attrs) {
            Some(Problem::with_code(
                409,
                "open the symbolic link target explicitly",
                SFTP_EDITOR_SYMLINK,
            ))
        } else if attrs.size.unwrap_or(0) > MAX_EDITOR_BYTES {
            Some(too_large_to_open())
        } else {
            opened.err().map(Problem::from)
        };
        if let Some(refusal) = refusal {
            unread(&mut handle, lease);
            return Err(refusal);
        }
        let Some(handle) = handle else {
            return Err(Problem::internal("Failure"));
        };
        let bytes = read_bounded(&fs, handle, MAX_EDITOR_BYTES, lease).await?;
        if bytes.contains(&0) {
            return Err(Problem::with_code(
                415,
                "this appears to be a binary file and cannot be opened as text",
                EDITOR_BINARY_FILE,
            ));
        }
        let size = bytes.len() as u64;
        let mut content = String::from_utf8(bytes).map_err(|_| {
            Problem::with_code(
                415,
                "the remote editor currently supports UTF-8 text files",
                EDITOR_NOT_UTF8,
            )
        })?;
        // TextDecoder drops a leading byte order mark.
        if content.starts_with('\u{feff}') {
            content.drain(..'\u{feff}'.len_utf8());
        }
        Ok(SftpFileResponse {
            path: file.to_string(),
            content,
            size,
            mtime_ms: mtime_ms(attrs.mtime),
            mode: attrs.permissions.map(|mode| mode & 0o7777),
        })
    }

    /// Saves editor text over an existing file, atomically, unless the file changed since it was
    /// opened (`expectedMtimeMs`) and the user did not force it.
    pub async fn save_file(
        &self,
        conn_id: &str,
        path: &str,
        request: &SftpFileSaveRequest,
    ) -> Result<SftpFileSaveResponse, Problem> {
        let (_lease, fs) = self.acquire(conn_id).await?;
        let file = require_path(path)?;
        let bytes = request.content.as_bytes();
        if bytes.len() as u64 > MAX_EDITOR_BYTES {
            return Err(Problem::new(
                413,
                format!(
                    "files larger than {} cannot be saved from the editor",
                    format_bytes(MAX_EDITOR_BYTES)
                ),
            ));
        }
        let attrs = fs.lstat(file).await?;
        if is_dir(&attrs) {
            return Err(Problem::bad_request("cannot overwrite a directory"));
        }
        if is_symlink(&attrs) {
            return Err(Problem::with_code(
                409,
                "refusing to overwrite a symbolic link",
                SFTP_DESTINATION_IS_SYMLINK,
            ));
        }
        let current = mtime_ms(attrs.mtime);
        if request.force != Some(true)
            && let Some(expected) = request.expected_mtime_ms
            && current != Some(expected)
        {
            return Err(Problem::with_code(
                409,
                "the remote file changed since it was opened",
                SFTP_FILE_CHANGED,
            ));
        }
        atomic_text_save(&fs, file, bytes, attrs.permissions).await?;
        let saved = fs.stat(file).await?;
        Ok(SftpFileSaveResponse {
            ok: true,
            size: saved.size.unwrap_or(bytes.len() as u64),
            mtime_ms: mtime_ms(saved.mtime),
        })
    }

    /// Uploads `body` to `path` through a sibling temporary file, so an existing destination is
    /// never left truncated. Without `overwrite` an existing file is a 409
    /// `SFTP_DESTINATION_EXISTS` the client turns into a "replace?" question.
    pub async fn upload<R>(
        &self,
        conn_id: &str,
        path: &str,
        options: &UploadOptions,
        mut body: R,
        on_progress: &mut (dyn FnMut(UploadStep) + Send),
    ) -> Result<SftpUploadResponse, Problem>
    where
        R: AsyncRead + Unpin + Send,
    {
        let (lease, fs) = self.acquire(conn_id).await?;
        let file = require_path(path)?;
        options.validate()?;
        let overwrite = options.overwrite;

        // What an earlier attempt left does not depend on what is at the destination.
        let left_over = match &options.source {
            Some(source) => {
                let (fs, staged) = (fs.clone(), staged_path(file, source));
                Some(sent(async move { fs.lstat_if_present(&staged).await }).await)
            }
            None => None,
        };
        let existing = fs.lstat_if_present(file).await?;
        if let Some(expected) = options.expected_mtime_ms {
            let current = existing
                .as_ref()
                .and_then(|attrs| attrs.mtime)
                .map(|mtime| f64::from(mtime) * 1000.0);
            if current != Some(expected) {
                return Err(Problem::with_code(
                    409,
                    "the remote file changed since it was downloaded",
                    SFTP_FILE_CHANGED,
                ));
            }
        }
        if existing.as_ref().is_some_and(is_dir) {
            return Err(Problem::with_code(
                409,
                "a directory already exists at the upload destination",
                SFTP_DESTINATION_IS_DIRECTORY,
            ));
        }
        if existing.as_ref().is_some_and(is_symlink) {
            return Err(Problem::with_code(
                409,
                "refusing to overwrite a symbolic link",
                SFTP_DESTINATION_IS_SYMLINK,
            ));
        }
        if existing.is_some() && !overwrite {
            return Err(destination_exists());
        }

        let mode = existing.and_then(|attrs| attrs.permissions);
        // The staged file is named after the local file, unless an upload of the same file is
        // already going into it.
        let staging = options.source.and_then(|source| {
            let key = format!("{}\0{file}\0{}", lease.connection_id(), source.key());
            StagedUpload::claim(&self.staged_uploads, key).map(|claim| (source, claim))
        });
        let upload = StreamUpload {
            fs: &fs,
            lease: self.lease(conn_id),
            file,
            overwrite,
            mode,
            exact_mode: true,
            size: options.size,
            source: staging.as_ref().map(|(source, _)| *source),
            left_over: left_over.filter(|_| staging.is_some()),
        };
        let uploaded = upload.run(&mut body, on_progress).await;
        drop(staging);
        if let Err(err) = uploaded {
            // A different client may have created the destination while this upload streamed
            // into its temporary file: answer with the same actionable conflict instead of a
            // generic rename error.
            if !overwrite && matches!(fs.lstat_if_present(file).await, Ok(Some(_))) {
                return Err(destination_exists());
            }
            return Err(err);
        }
        // Only who replaces a file goes on comparing its time; a new file is not worth the
        // question.
        let mtime_ms = if overwrite {
            fs.stat(file)
                .await
                .ok()
                .and_then(|saved| mtime_ms(saved.mtime))
        } else {
            None
        };
        Ok(SftpUploadResponse { ok: true, mtime_ms })
    }

    /// Stores a pasted clipboard image as a fresh owner-only file in `/tmp` and answers its path,
    /// which the terminal then types.
    pub async fn clipboard_image<R>(
        &self,
        conn_id: &str,
        mut body: R,
    ) -> Result<SftpClipboardImageResponse, Problem>
    where
        R: AsyncRead + Unpin + Send,
    {
        let (_lease, fs) = self.acquire(conn_id).await?;
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_millis());
        let file = format!(
            "{CLIPBOARD_IMAGE_TEMP_DIR}/muxus-paste-{now_ms}-{}.png",
            random_hex::<16>()
        );
        let upload = StreamUpload {
            fs: &fs,
            lease: self.lease(conn_id),
            file: &file,
            overwrite: false,
            mode: Some(CLIPBOARD_IMAGE_MODE),
            exact_mode: true,
            size: None,
            source: None,
            left_over: None,
        };
        upload.run(&mut body, &mut |_| {}).await?;
        Ok(SftpClipboardImageResponse { path: file })
    }

    /// Creates a directory; `recursive` creates missing parents and accepts existing ones.
    pub async fn mkdir(
        &self,
        conn_id: &str,
        path: &str,
        recursive: bool,
    ) -> Result<SftpOkResponse, Problem> {
        let (_lease, fs) = self.acquire(conn_id).await?;
        let target = require_path(path)?;
        if recursive {
            mkdir_recursive(&fs, target).await?;
        } else {
            fs.mkdir(target).await?;
        }
        Ok(SftpOkResponse::OK)
    }

    pub async fn rename(
        &self,
        conn_id: &str,
        from: &str,
        to: &str,
    ) -> Result<SftpOkResponse, Problem> {
        let (_lease, fs) = self.acquire(conn_id).await?;
        if from.is_empty() || to.is_empty() {
            return Err(Problem::bad_request("from and to are required"));
        }
        fs.rename(from, to).await?;
        Ok(SftpOkResponse::OK)
    }

    /// Deletes a file or link, or a directory with everything below it (symbolic links inside
    /// are removed, never followed).
    pub async fn delete(&self, conn_id: &str, path: &str) -> Result<SftpOkResponse, Problem> {
        let (_lease, fs) = self.acquire(conn_id).await?;
        let target = require_path(path)?;
        let attrs = fs.lstat(target).await?;
        if is_dir(&attrs) {
            delete_tree(&fs, target, MAX_RECURSIVE_DELETE).await?;
        } else {
            fs.remove(target).await?;
        }
        Ok(SftpOkResponse::OK)
    }

    /// Brings one file to `conn_id` from another connection, or from another folder of this
    /// one: from this computer to a host, back, or from host to host (`POST
    /// /api/sftp/:connId/copy`). The bytes go from one to the other here. What can be refused
    /// up front is, as any other operation refuses. Dropping the copy stops it and removes its
    /// temporary file.
    pub async fn copy(
        &self,
        conn_id: &str,
        request: &SftpCopyRequest,
        on_progress: &mut (dyn FnMut(ByteProgress) + Send),
    ) -> Result<(), Problem> {
        let (from, file) = (&request.from, request.path.as_str());
        if from.path.is_empty() || file.is_empty() {
            return Err(Problem::bad_request("from and path are required"));
        }
        let overwrite = request.overwrite == Some(true);
        let (_target_lease, target) = self.acquire(conn_id).await?;
        let (source_lease, source) = self.acquire(&from.conn_id).await?;

        // Neither side's answer depends on the other's; the source's is the one that counts
        // first.
        let (destination, found) =
            tokio::join!(target.lstat_if_present(file), source.stat(&from.path));
        let found = found?;
        if !is_regular(&found) {
            return Err(Problem::with_code(
                400,
                "only files can be copied",
                SFTP_NOT_A_FILE,
            ));
        }
        let existing = destination?;
        if existing.as_ref().is_some_and(is_dir) {
            return Err(Problem::with_code(
                409,
                "a directory already exists at the destination",
                SFTP_DESTINATION_IS_DIRECTORY,
            ));
        }
        if existing.as_ref().is_some_and(is_symlink) {
            return Err(Problem::with_code(
                409,
                "refusing to overwrite a symbolic link",
                SFTP_DESTINATION_IS_SYMLINK,
            ));
        }
        if existing.is_some() && !overwrite {
            return Err(Problem::with_code(
                409,
                "a file already exists at the destination",
                SFTP_DESTINATION_EXISTS,
            ));
        }
        if existing.is_some()
            && from.conn_id == conn_id
            && source.realpath(&from.path).await? == target.realpath(file).await?
        {
            return Err(Problem::with_code(
                409,
                "a file cannot be copied onto itself",
                SFTP_SAME_FILE,
            ));
        }

        let handle = source.open(&from.path, OpenFlags::READ, None).await?;
        // The source's session is held until its file is read through or the copy is dropped.
        let mut body = SftpDownload::begin(
            source_lease,
            &source,
            handle,
            DownloadHead {
                name: paths::basename(&from.path),
                size: found.size,
                mtime_ms: None,
                etag: None,
                start: 0,
            },
        );
        // An existing file keeps its permissions. A new one asks for the source's, which the
        // receiving side's umask may narrow, as `sftp put` does.
        let source_bits = found.permissions.map(|mode| mode & 0o777);
        let portable_bits = if source.is_local() && cfg!(windows) {
            None
        } else {
            source_bits
        };
        let existing_mode = existing.as_ref().and_then(|attrs| attrs.permissions);
        let upload = StreamUpload {
            fs: &target,
            lease: self.lease(conn_id),
            file,
            overwrite,
            mode: existing_mode.or(portable_bits),
            exact_mode: existing.is_some(),
            size: found.size,
            source: None,
            left_over: None,
        };
        upload
            .run(&mut body, &mut |step| {
                if let UploadStep::Progress(progress) = step {
                    on_progress(progress);
                }
            })
            .await
    }
}

/// A remote file being streamed. Read it through [`AsyncRead`], [`next_chunk`](Self::next_chunk)
/// or [`copy_to`](Self::copy_to).
pub struct SftpDownload {
    /// File name for the save dialog (`content-disposition`).
    pub name: String,
    /// Size from `stat` when the server reported one (`content-length`).
    pub size: Option<u64>,
    /// Modification time (`last-modified`): a client that opens the file locally can upload it
    /// back with a check that nobody changed the remote file in between.
    pub mtime_ms: Option<i64>,
    /// The file's validator (`etag`); a download that stops early can continue under it.
    pub etag: Option<String>,
    /// The byte the stream starts at: past 0 only where the request's range was honoured
    /// (the route's 206).
    pub start: u64,
    chunks: mpsc::Receiver<SftpResult<Vec<u8>>>,
    buffer: Vec<u8>,
    position: usize,
    lease: Arc<SftpLease>,
}

impl std::fmt::Debug for SftpDownload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SftpDownload")
            .field("name", &self.name)
            .field("size", &self.size)
            .field("mtime_ms", &self.mtime_ms)
            .field("etag", &self.etag)
            .field("start", &self.start)
            .finish()
    }
}

/// What a download answers with before its first byte (the route's response headers).
struct DownloadHead {
    name: String,
    size: Option<u64>,
    mtime_ms: Option<i64>,
    etag: Option<String>,
    start: u64,
}

impl SftpDownload {
    fn begin(lease: SftpLease, fs: &RemoteFs, handle: SftpHandle, head: DownloadHead) -> Self {
        let lease = Arc::new(lease);
        // The lease outlives this call: it goes when the remote stream ends or the download is
        // dropped, whichever comes first.
        let release = lease.clone();
        let chunks = fs.stream_reader_from(handle, head.start, Box::new(move || release.release()));
        Self {
            name: head.name,
            size: head.size,
            mtime_ms: head.mtime_ms,
            etag: head.etag,
            start: head.start,
            chunks,
            buffer: Vec::new(),
            position: 0,
            lease,
        }
    }

    /// The next piece of the file; `None` at its end.
    pub async fn next_chunk(&mut self) -> Result<Option<Vec<u8>>, Problem> {
        if self.position < self.buffer.len() {
            let rest = self.buffer.split_off(self.position);
            self.buffer.clear();
            self.position = 0;
            return Ok(Some(rest));
        }
        match self.chunks.recv().await {
            Some(Ok(chunk)) => Ok(Some(chunk)),
            Some(Err(err)) => Err(err.into()),
            None => Ok(None),
        }
    }

    /// Writes the whole file into `writer`, reporting progress like the client's download did
    /// (forced first and last updates, throttled in between). Answers the byte count.
    pub async fn copy_to<W>(
        mut self,
        writer: &mut W,
        on_progress: &mut (dyn FnMut(ByteProgress) + Send),
    ) -> Result<u64, Problem>
    where
        W: AsyncWrite + Unpin + ?Sized,
    {
        let start = self.start;
        let mut meter = ProgressMeter::starting_at(start);
        if let Some(progress) = meter.report(start, self.size, true) {
            on_progress(progress);
        }
        let mut loaded = start;
        while let Some(chunk) = self.next_chunk().await? {
            writer.write_all(&chunk).await?;
            loaded += chunk.len() as u64;
            if let Some(progress) = meter.report(loaded, self.size, false) {
                on_progress(progress);
            }
        }
        writer.flush().await?;
        if let Some(progress) = meter.report(loaded, self.size.or(Some(loaded)), true) {
            on_progress(progress);
        }
        Ok(loaded - start)
    }

    /// The whole file in memory.
    pub async fn read_all(mut self) -> Result<Vec<u8>, Problem> {
        let mut out = Vec::new();
        while let Some(chunk) = self.next_chunk().await? {
            out.extend_from_slice(&chunk);
        }
        Ok(out)
    }
}

impl AsyncRead for SftpDownload {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let this = self.get_mut();
        loop {
            if this.position < this.buffer.len() {
                let len = buf.remaining().min(this.buffer.len() - this.position);
                buf.put_slice(&this.buffer[this.position..this.position + len]);
                this.position += len;
                return Poll::Ready(Ok(()));
            }
            match ready!(this.chunks.poll_recv(cx)) {
                Some(Ok(chunk)) => {
                    this.buffer = chunk;
                    this.position = 0;
                }
                Some(Err(err)) => return Poll::Ready(Err(std::io::Error::other(err))),
                None => return Poll::Ready(Ok(())),
            }
        }
    }
}

impl Drop for SftpDownload {
    fn drop(&mut self) {
        self.lease.release();
    }
}

fn require_path(path: &str) -> Result<&str, Problem> {
    if path.is_empty() {
        Err(Problem::bad_request("path is required"))
    } else {
        Ok(path)
    }
}

/// A download's validator: the host, path, size and modification time. A download continues
/// from a byte only while all of them still match.
fn download_etag(mux_key: &str, file: &str, stat: &FileAttributes) -> Option<String> {
    let (size, mtime) = (stat.size?, stat.mtime?);
    let described = serde_json::to_string(&(mux_key, file, size, mtime)).ok()?;
    let digest = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(Sha256::digest(described.as_bytes()));
    Some(format!("\"{}\"", &digest[..27]))
}

/// Where a download starts: a range counts only under the file's current validator, and
/// inside the file.
fn range_start(range: Option<&DownloadRange>, etag: &str, size: u64) -> u64 {
    match range {
        Some(range) if range.etag == etag && range.start < size => range.start,
        _ => 0,
    }
}

fn upload_mismatch() -> Problem {
    Problem::with_code(
        409,
        "the upload kept on the server does not match this file",
        SFTP_UPLOAD_MISMATCH,
    )
}

fn destination_exists() -> Problem {
    Problem::with_code(
        409,
        "a file already exists at the upload destination",
        SFTP_DESTINATION_EXISTS,
    )
}

fn too_large_to_open() -> Problem {
    Problem::with_code(
        413,
        format!(
            "files larger than {} cannot be opened in the editor",
            format_bytes(MAX_EDITOR_BYTES)
        ),
        EDITOR_FILE_TOO_LARGE,
    )
}

fn format_bytes(bytes: u64) -> String {
    format!("{} MiB", (bytes as f64 / (1024.0 * 1024.0)).round())
}

fn random_hex<const N: usize>() -> String {
    let mut bytes = [0u8; N];
    rand::Rng::fill_bytes(&mut rand::rng(), &mut bytes);
    hex::encode(bytes)
}

/// Unix mtime in ms; a zero or missing mtime is unknown.
fn mtime_ms(mtime: Option<u32>) -> Option<i64> {
    mtime
        .filter(|mtime| *mtime != 0)
        .map(|mtime| i64::from(mtime) * 1000)
}

fn file_format(attrs: &FileAttributes) -> Option<u32> {
    attrs.permissions.map(|mode| mode & S_IFMT)
}

fn is_dir(attrs: &FileAttributes) -> bool {
    file_format(attrs) == Some(S_IFDIR)
}

fn is_symlink(attrs: &FileAttributes) -> bool {
    file_format(attrs) == Some(S_IFLNK)
}

fn is_regular(attrs: &FileAttributes) -> bool {
    file_format(attrs) == Some(S_IFREG)
}

pub(super) fn entry_type(mode: u32) -> SftpEntryType {
    match mode & S_IFMT {
        S_IFDIR => SftpEntryType::Dir,
        S_IFREG => SftpEntryType::File,
        S_IFLNK => SftpEntryType::Link,
        _ => SftpEntryType::Other,
    }
}

/// "drwxr-xr-x  2 alice staff 4096 …" → owner/group display hints.
fn owner_from_longname(longname: &str) -> (Option<String>, Option<String>) {
    let fields: Vec<&str> = longname.split_whitespace().collect();
    if fields.len() >= 4 {
        (Some(fields[2].to_string()), Some(fields[3].to_string()))
    } else {
        (None, None)
    }
}

/// Closes an open file without anybody waiting for it; `lease` is kept until that is settled.
fn close_unread(fs: &RemoteFs, handle: SftpHandle, lease: Option<SftpLease>) {
    let fs = fs.clone();
    tokio::spawn(async move {
        let _ = fs.close(&handle).await;
        drop(lease);
    });
}

/// The real path of a folder, and what is in it.
async fn list_resolved(
    fs: &RemoteFs,
    dir: &str,
) -> Result<(String, Vec<russh_sftp::protocol::File>), Problem> {
    // Both are asked at once: a server reads the folder under either name.
    let listing = {
        let (fs, dir) = (fs.clone(), dir.to_string());
        sent(async move { fs.read_dir(&dir).await }).await
    };
    let resolved = fs.realpath(dir).await?;
    match listing.await {
        Ok(Ok(listing)) => Ok((resolved, listing)),
        // One that wants the real path gets it, and the error is the one it answers to that.
        Ok(Err(err)) if resolved == dir => Err(err.into()),
        Ok(Err(_)) => {
            let listing = fs.read_dir(&resolved).await?;
            Ok((resolved, listing))
        }
        Err(join) => Err(Problem::internal(join.to_string())),
    }
}

/// Says what each symbolic link of a listing leads to, so a link to a folder opens like one.
async fn resolve_link_targets(fs: &RemoteFs, directory: &str, entries: &mut [SftpEntry]) {
    let links: Vec<(usize, String)> = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.kind == SftpEntryType::Link)
        .map(|(index, entry)| (index, paths::join(directory, &entry.name)))
        .collect();
    if links.is_empty() {
        return;
    }
    let links = Arc::new(links);
    let next = Arc::new(AtomicUsize::new(0));
    let followers: Vec<_> = (0..LINK_TARGET_CONCURRENCY.min(links.len()))
        .map(|_| {
            let (fs, links, next) = (fs.clone(), links.clone(), next.clone());
            tokio::spawn(async move {
                let mut found = Vec::new();
                while let Some((index, path)) = links.get(next.fetch_add(1, Ordering::SeqCst)) {
                    // A failure: it leads nowhere, or somewhere this user may not look.
                    if let Ok(attrs) = fs.stat(path).await {
                        found.push((*index, entry_type(attrs.permissions.unwrap_or(0))));
                    }
                }
                found
            })
        })
        .collect();
    for follower in followers {
        for (index, target) in follower.await.unwrap_or_default() {
            entries[index].target = Some(target);
        }
    }
}

/// Reads an open file whole, up to `max_bytes`. The file is closed, and `lease` released,
/// once it is read through; nobody waits for that.
async fn read_bounded(
    fs: &RemoteFs,
    handle: SftpHandle,
    max_bytes: u64,
    lease: SftpLease,
) -> Result<Vec<u8>, Problem> {
    let mut chunks = fs.stream_reader(handle, Box::new(move || lease.release()));
    let mut bytes = Vec::new();
    while let Some(chunk) = chunks.recv().await {
        bytes.extend_from_slice(&chunk?);
        if bytes.len() as u64 > max_bytes {
            // Dropping the receiver stops the reads and closes the handle.
            return Err(too_large_to_open());
        }
    }
    Ok(bytes)
}

/// Writes a complete temporary file before replacing the destination. The shared commit path
/// prefers OpenSSH's atomic POSIX rename extension.
async fn atomic_text_save(
    fs: &RemoteFs,
    file: &str,
    bytes: &[u8],
    mode: Option<u32>,
) -> Result<(), Problem> {
    let temp = format!("{file}.muxus-{}.tmp", random_hex::<6>());
    let result: Result<(), Problem> = async {
        let handle = fs
            .open(&temp, write_exclusive(), Some(temp_file_mode(mode)))
            .await?;
        let moded = restore_mode(fs, &handle, &temp, mode).await;
        let written = fs.write_from(&handle, &mut &bytes[..], &mut |_| {}).await;
        let closed = fs.close(&handle).await;
        if let Some(moded) = moded {
            let _ = moded.await;
        }
        written?;
        closed?;
        commit_temp_file(fs, &temp, file, true, None).await
    }
    .await;
    if result.is_err() {
        let _ = fs.remove(&temp).await;
    }
    result
}

/// The mode a new temporary file is opened with: that of the file it replaces, else
/// [`NEW_FILE_MODE`], which the server's umask may narrow.
fn temp_file_mode(mode: Option<u32>) -> u32 {
    mode.unwrap_or(NEW_FILE_MODE) & 0o7777
}

/// Gives a temporary file the exact mode of the file it replaces. The mode passed to `open` goes
/// through the server's umask, which would turn a 0664 file into 0644 on save. A server that
/// refuses keeps the umask result, as `sftp put -p` does after its warning. A new file keeps
/// what the umask left of [`NEW_FILE_MODE`].
///
/// The request is on its way when this returns. The bytes need not wait for the answer: it is
/// due before the rename.
async fn restore_mode(
    fs: &RemoteFs,
    handle: &SftpHandle,
    temp: &str,
    mode: Option<u32>,
) -> Option<JoinHandle<()>> {
    let mode = mode.map(|mode| mode & 0o7777)?;
    let (fs, handle, temp) = (fs.clone(), handle.clone(), temp.to_string());
    let asked = async move {
        if let Err(err) = fs.set_mode(&handle, mode).await {
            tracing::warn!(path = temp, mode = %format!("{mode:o}"), %err, "could not set the mode of a saved file");
        }
    };
    Some(sent(asked).await)
}

/// Where an upload of `source` to `file` is staged.
fn staged_path(file: &str, source: &UploadSource) -> String {
    format!("{file}.muxus-{}.upload", source.key())
}

/// The answer to a question asked ahead.
type Asked<T> = JoinHandle<SftpResult<T>>;

/// `wx`: create a new file for writing, failing if it exists.
fn write_exclusive() -> OpenFlags {
    OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::EXCLUDE
}

/// Uploads into a sibling temporary file. If the body fails, the SFTP stream fails, or the
/// upload is dropped half way, only that temporary file is removed; an existing destination is
/// never left truncated.
///
/// With a `source`, the temporary file is named after the local file, so that the next upload
/// of it continues one a lost connection cut short (the removal never reached the server). A
/// staged file that does not match the body is never written to: the upload fails with
/// `SFTP_UPLOAD_MISMATCH` and the client sends the file again as a new upload. Anything else
/// under that name is removed, or left alone when it cannot be, and the upload goes under a
/// random name.
struct StreamUpload<'a> {
    fs: &'a RemoteFs,
    /// Keeps the transport up for the clean-up of a dropped upload.
    lease: Option<SftpLease>,
    file: &'a str,
    overwrite: bool,
    mode: Option<u32>,
    /// Whether the new file gets `mode` exactly, or what the server's umask leaves of it.
    exact_mode: bool,
    size: Option<u64>,
    source: Option<UploadSource>,
    /// What holds the staged file's name so far, asked ahead.
    left_over: Option<Asked<Option<FileAttributes>>>,
}

/// What an interrupted attempt left in a staged file: open where it ends, with its last bytes.
struct StagedPart {
    handle: SftpHandle,
    offset: u64,
    tail: Vec<u8>,
}

impl StreamUpload<'_> {
    async fn run<R>(
        mut self,
        body: &mut R,
        on_progress: &mut (dyn FnMut(UploadStep) + Send),
    ) -> Result<(), Problem>
    where
        R: AsyncRead + Unpin + Send + ?Sized,
    {
        let left_over = self.left_over.take();
        let (temp, part) = match self.source {
            Some(source) => self.staged_file(&source, left_over).await?,
            None => (self.random_temp(), None),
        };
        let mut guard = TempFileGuard {
            fs: Some(self.fs.clone()),
            path: temp.clone(),
            lease: self.lease.take(),
        };
        let result: Result<(), Problem> = async {
            let total = self.size;
            let (handle, offset, tail, moded) = match part {
                // A continued upload keeps the mode its staged file was created with.
                Some(part) => (part.handle, part.offset, part.tail, None),
                None => {
                    let handle = self
                        .fs
                        .open(&temp, write_exclusive(), Some(temp_file_mode(self.mode)))
                        .await?;
                    let mode = self.mode.filter(|_| self.exact_mode);
                    let moded = restore_mode(self.fs, &handle, &temp, mode).await;
                    (handle, 0, Vec::new(), moded)
                }
            };
            let continued = offset > 0;
            let mut meter = ProgressMeter::starting_at(offset);
            if let Some(progress) = meter.report(offset, total, true) {
                on_progress(UploadStep::Progress(progress));
            }
            let written = async {
                if continued {
                    skip_staged_bytes(body, offset, &tail).await?;
                }
                let written = self
                    .fs
                    .write_from_at(&handle, offset, body, &mut |acknowledged| {
                        let done = total.is_some_and(|total| acknowledged >= total);
                        if let Some(progress) = meter.report(acknowledged, total, done) {
                            on_progress(UploadStep::Progress(progress));
                        }
                    })
                    .await?;
                if let Some(source) = self.source.filter(|_| continued) {
                    // A server that wrote anywhere but where it was asked shows in the size.
                    if self.fs.fstat(&handle).await?.size != Some(source.size) {
                        return Err(upload_mismatch());
                    }
                }
                Ok(written)
            }
            .await;
            // Whether something took the destination meanwhile. It is asked while the temporary
            // file is being closed, which its answer has nothing to do with.
            let taken = if written.is_ok() && !continued && !self.overwrite {
                let (fs, file) = (self.fs.clone(), self.file.to_string());
                Some(sent(async move { fs.lstat_if_present(&file).await }).await)
            } else {
                None
            };
            let closed = self.fs.close(&handle).await;
            if let Some(moded) = moded {
                let _ = moded.await;
            }
            let written = written?;
            closed?;
            on_progress(UploadStep::Finalizing);
            if let Some(progress) = meter.report(written, total.or(Some(written)), true) {
                on_progress(UploadStep::Progress(progress));
            }
            commit_temp_file(self.fs, &temp, self.file, self.overwrite, taken).await
        }
        .await;
        match result {
            Ok(()) => guard.disarm(),
            Err(_) => guard.remove().await,
        }
        result
    }

    fn random_temp(&self) -> String {
        format!("{}.muxus-{}.upload", self.file, random_hex::<6>())
    }

    /// The temporary file of an upload that can be continued, and what an interrupted attempt
    /// left in it. `left_over` is what holds that name so far.
    async fn staged_file(
        &self,
        source: &UploadSource,
        left_over: Option<Asked<Option<FileAttributes>>>,
    ) -> Result<(String, Option<StagedPart>), Problem> {
        let staged = staged_path(self.file, source);
        let found = match left_over {
            Some(asked) => asked
                .await
                .map_err(|join| Problem::internal(join.to_string()))??,
            None => self.fs.lstat_if_present(&staged).await?,
        };
        // Only a regular file is opened: opening a FIFO or a device can block, or act on it.
        let part = match &found {
            Some(attrs) if is_regular(attrs) => open_staged(self.fs, &staged, source.size).await,
            _ => None,
        };
        let temp = if found.is_none() || part.is_some() || removed(self.fs, &staged).await {
            staged
        } else {
            self.random_temp()
        };
        Ok((temp, part))
    }
}

/// Opens the staged file of an interrupted attempt, if it is a regular file no larger than the
/// upload. Its type, size and last bytes are read again through the handle that is written to,
/// whatever the name pointed to by then.
async fn open_staged(fs: &RemoteFs, staged: &str, size: u64) -> Option<StagedPart> {
    let handle = fs
        .open(staged, OpenFlags::READ | OpenFlags::WRITE, None)
        .await
        .ok()?;
    let part = async {
        let attrs = fs.fstat(&handle).await.ok()?;
        let offset = attrs.size.unwrap_or(0);
        if !is_regular(&attrs) || offset == 0 || offset > size {
            return None;
        }
        let tail_start = offset.saturating_sub(RESUME_CHECK_BYTES);
        // Unreadable: it starts over, like anything else that cannot be continued.
        let tail = fs.read_range(&handle, tail_start, offset).await.ok()??;
        Some((offset, tail))
    }
    .await;
    match part {
        Some((offset, tail)) => Some(StagedPart {
            handle,
            offset,
            tail,
        }),
        None => {
            let _ = fs.close(&handle).await;
            None
        }
    }
}

/// Reads past the bytes of `body` the staged file already holds. The last of them must equal
/// the file's `tail`: if they differ, or the body ends before them, what the server kept is not
/// this file's and nothing is written to it.
async fn skip_staged_bytes<R>(body: &mut R, offset: u64, tail: &[u8]) -> Result<(), Problem>
where
    R: AsyncRead + Unpin + ?Sized,
{
    let tail_start = offset - tail.len() as u64;
    let mut buffer = vec![0u8; CHUNK];
    let mut position = 0u64;
    while position < offset {
        let want = (offset - position).min(CHUNK as u64) as usize;
        let read = body.read(&mut buffer[..want]).await?;
        if read == 0 {
            return Err(upload_mismatch());
        }
        let start = position;
        position += read as u64;
        let from = start.max(tail_start);
        if from < position {
            let bytes = &buffer[(from - start) as usize..read];
            let kept = &tail[(from - tail_start) as usize..(position - tail_start) as usize];
            if bytes != kept {
                return Err(upload_mismatch());
            }
        }
    }
    Ok(())
}

/// Whether nothing is left at `file`: removed now, or never there.
async fn removed(fs: &RemoteFs, file: &str) -> bool {
    match fs.remove(file).await {
        Ok(()) => true,
        Err(err) => err.code() == Some(StatusCode::NoSuchFile),
    }
}

/// Removes a staged temporary file unless disarmed, also when its upload is dropped.
struct TempFileGuard {
    fs: Option<RemoteFs>,
    path: String,
    lease: Option<SftpLease>,
}

impl TempFileGuard {
    fn disarm(&mut self) {
        self.fs = None;
    }

    async fn remove(&mut self) {
        if let Some(fs) = self.fs.take() {
            let _ = fs.remove(&self.path).await;
        }
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let Some(fs) = self.fs.take() else { return };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let path = std::mem::take(&mut self.path);
        let lease = self.lease.take();
        runtime.spawn(async move {
            let _ = fs.remove(&path).await;
            drop(lease);
        });
    }
}

/// Moves a finished temporary file to its destination. `taken` is whether something is at
/// the destination by now, where that was asked ahead.
async fn commit_temp_file(
    fs: &RemoteFs,
    temp: &str,
    destination: &str,
    overwrite: bool,
    taken: Option<Asked<Option<FileAttributes>>>,
) -> Result<(), Problem> {
    if !overwrite {
        let taken = match taken {
            Some(asked) => asked
                .await
                .map_err(|join| Problem::internal(join.to_string()))??,
            None => fs.lstat_if_present(destination).await?,
        };
        if taken.is_some() {
            return Err(destination_exists());
        }
        fs.rename(temp, destination).await?;
        return Ok(());
    }

    match fs.posix_rename(temp, destination).await {
        Ok(()) => return Ok(()),
        Err(err) if !err.is_unsupported() => return Err(err.into()),
        Err(_) => {}
    }

    // Base SFTP v3 rename commonly refuses an existing destination. Try it first for servers
    // that replace, then use a short unlink/rename fallback.
    if fs.rename(temp, destination).await.is_err() {
        fs.remove(destination).await?;
        fs.rename(temp, destination).await?;
    }
    Ok(())
}

async fn mkdir_recursive(fs: &RemoteFs, target: &str) -> Result<(), Problem> {
    let normalized = paths::normalize(target);
    let mut folders = Vec::new();
    let mut current = if normalized.starts_with('/') {
        "/".to_string()
    } else {
        ".".to_string()
    };
    for part in normalized.split('/').filter(|part| !part.is_empty()) {
        current = paths::join(&current, part);
        folders.push(current.clone());
    }
    // Most of the path is there already, which one round trip tells for all of it.
    let mut asked = Vec::with_capacity(folders.len());
    for folder in &folders {
        let (fs, folder) = (fs.clone(), folder.clone());
        asked.push(sent(async move { fs.lstat(&folder).await.ok() }).await);
    }
    let mut missing = None;
    for (index, answer) in asked.into_iter().enumerate() {
        let existing = answer.await.ok().flatten();
        // A link is not followed into: `lstat` calls it a link, not a folder.
        if missing.is_none() && !existing.as_ref().is_some_and(is_dir) {
            missing = Some(index);
        }
    }
    for current in missing.map_or(&[][..], |from| &folders[from..]) {
        if let Err(err) = fs.mkdir(current).await {
            let existing = fs.lstat_if_present(current).await?;
            if !existing.as_ref().is_some_and(is_dir) {
                return Err(err.into());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) async fn delete_tree_with_budget(
    service: &SftpService,
    conn_id: &str,
    dir: &str,
    limit: usize,
) -> Result<(), Problem> {
    let (_lease, fs) = service.acquire(conn_id).await?;
    delete_tree(&fs, dir, limit).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_upload_query_values_like_the_route() {
        assert_eq!(
            UploadOptions::from_query(None, None).unwrap(),
            UploadOptions::default()
        );
        let options = UploadOptions::from_query(Some("true"), Some("1700000000000")).unwrap();
        assert!(options.overwrite);
        assert_eq!(options.expected_mtime_ms, Some(1_700_000_000_000.0));
        assert_eq!(
            UploadOptions::from_query(Some("yes"), None).unwrap_err(),
            Problem::bad_request("overwrite must be true or false")
        );
        for bad in ["soon", "-1", "inf"] {
            assert_eq!(
                UploadOptions::from_query(None, Some(bad)).unwrap_err(),
                Problem::bad_request("expectedMtimeMs must be a timestamp"),
                "{bad}"
            );
        }
    }

    #[test]
    fn reads_owner_and_group_from_long_names_and_types_from_modes() {
        assert_eq!(
            owner_from_longname("drwxr-xr-x  2 alice staff 4096 Jan 1 00:00 src"),
            (Some("alice".into()), Some("staff".into()))
        );
        assert_eq!(owner_from_longname(""), (None, None));
        assert_eq!(entry_type(0o040755), SftpEntryType::Dir);
        assert_eq!(entry_type(0o100644), SftpEntryType::File);
        assert_eq!(entry_type(0o120777), SftpEntryType::Link);
        assert_eq!(entry_type(0o140755), SftpEntryType::Other);
        assert_eq!(entry_type(0), SftpEntryType::Other);
        assert_eq!(mtime_ms(Some(0)), None);
        assert_eq!(mtime_ms(Some(123)), Some(123_000));
        assert_eq!(format_bytes(MAX_EDITOR_BYTES), "8 MiB");
    }
}
