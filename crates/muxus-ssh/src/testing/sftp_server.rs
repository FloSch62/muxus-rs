//! An SFTP subsystem for the test server, backed by a local directory.
//!
//! Remote paths resolve below `root` (`/srv/a` is `<root>/srv/a`; relative paths start at the
//! configured home). Plain `rename` refuses an existing destination the way OpenSSH's SFTP v3
//! rename does, and `posix-rename@openssh.com` replaces atomically when it is enabled. Every
//! request except reads, writes and closes lands in a per-root log the tests assert on; writes
//! and the closes of files are kept apart, for the tests of continued uploads.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, UNIX_EPOCH};

use russh_sftp::protocol::{
    Attrs, Data, File, FileAttributes, Handle, Name, OpenFlags, Packet, SftpHandle, Status,
    StatusCode, Version,
};
use russh_sftp::server::StatusReply;

const POSIX_RENAME: &str = "posix-rename@openssh.com";
const EXPAND_PATH: &str = "expand-path@openssh.com";

/// How a served root behaves. Register it with [`register`] before the client opens SFTP.
#[derive(Clone, Debug)]
pub struct SftpServerOptions {
    /// Advertise and implement `posix-rename@openssh.com`, as OpenSSH does.
    pub posix_rename: bool,
    /// What `realpath(".")` answers; relative paths start here.
    pub home: String,
    /// Owner and group names shown in directory long names.
    pub owner: String,
    pub group: String,
    /// Empty a file that is opened for writing, as some servers do whatever the flags say.
    pub truncate_on_open: bool,
    /// Remote paths that belong to someone else, who neither lets them be opened nor removed.
    pub stuck: Vec<String>,
    /// Answer every write with a failure.
    pub fail_writes: bool,
    /// `(path, target)`: when `path` is opened without being created, it is first replaced by
    /// a symbolic link to `target`, as by someone racing the open.
    pub link_before_open: Option<(String, String)>,
    /// Reads at this offset or past it never answer, as on a link that went quiet.
    pub stall_reads_from: Option<u64>,
    /// How long a request and its answer take together on the way, as over a distant link.
    /// Requests sent ahead of their answers travel side by side: only what waits for an
    /// answer pays for it.
    pub round_trip: Option<Duration>,
    /// How many names one answer to a listing holds at most; OpenSSH's server sends 100.
    pub readdir_batch: Option<usize>,
    /// Announce `expand-path@openssh.com`, which only OpenSSH's own server has (since 8.7).
    pub expand_path: bool,
    /// Refuse a request for a file or folder while another one is open, as some devices do.
    pub one_handle: bool,
}

impl Default for SftpServerOptions {
    fn default() -> Self {
        Self {
            posix_rename: true,
            home: "/".into(),
            owner: "tester".into(),
            group: "staff".into(),
            truncate_on_open: false,
            stuck: Vec::new(),
            fail_writes: false,
            link_before_open: None,
            stall_reads_from: None,
            round_trip: None,
            readdir_batch: None,
            expand_path: false,
            one_handle: false,
        }
    }
}

/// One write request: the file's remote path, the offset and the byte count.
pub type WriteRecord = (String, u64, usize);

/// A served root's options and request log.
#[derive(Default)]
pub struct SftpServerState {
    pub options: Mutex<SftpServerOptions>,
    pub log: Mutex<Vec<String>>,
    writes: Mutex<Vec<WriteRecord>>,
    reads: Mutex<Vec<WriteRecord>>,
    closes: Mutex<Vec<String>>,
    open: std::sync::atomic::AtomicIsize,
}

impl SftpServerState {
    /// Requests seen so far, e.g. `open /a.txt wctx 644` or `posix-rename /a.tmp /a`.
    pub fn ops(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }

    /// Every write request that succeeded, in order.
    pub fn writes(&self) -> Vec<WriteRecord> {
        self.writes.lock().unwrap().clone()
    }

    /// Every read request that was answered with data: the path, the offset and the bytes.
    pub fn reads(&self) -> Vec<WriteRecord> {
        self.reads.lock().unwrap().clone()
    }

    /// How many files and folders are open now, over every session.
    pub fn open_handles(&self) -> isize {
        self.open.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The remote path of every file handle closed so far, in order.
    pub fn closes(&self) -> Vec<String> {
        self.closes.lock().unwrap().clone()
    }

    fn record(&self, entry: String) {
        self.log.lock().unwrap().push(entry);
    }
}

fn registry() -> &'static Mutex<HashMap<PathBuf, Arc<SftpServerState>>> {
    static REGISTRY: OnceLock<Mutex<HashMap<PathBuf, Arc<SftpServerState>>>> = OnceLock::new();
    REGISTRY.get_or_init(Default::default)
}

/// Sets how `root` is served and returns its state (log included).
pub fn register(root: &Path, options: SftpServerOptions) -> Arc<SftpServerState> {
    let state = Arc::new(SftpServerState {
        options: Mutex::new(options),
        ..SftpServerState::default()
    });
    registry()
        .lock()
        .unwrap()
        .insert(root.to_path_buf(), state.clone());
    state
}

/// The state of `root`; default options when nothing was registered.
pub fn state(root: &Path) -> Arc<SftpServerState> {
    registry()
        .lock()
        .unwrap()
        .entry(root.to_path_buf())
        .or_default()
        .clone()
}

/// Serves SFTP on `stream` with `root` as the file system root.
pub async fn serve<S>(stream: S, root: PathBuf)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let state = state(&root);
    let round_trip = state.options.lock().unwrap().round_trip;
    let handler = LocalFs {
        root,
        state,
        handles: HashMap::new(),
        next_handle: 0,
    };
    match round_trip {
        Some(round_trip) => {
            russh_sftp::server::run(distant(stream, round_trip / 2), handler).await;
        }
        None => russh_sftp::server::run(stream, handler).await,
    }
}

/// `stream` as it is at the end of a link that takes `one_way` in each direction. Bytes are
/// delayed, never held back behind others: what was sent together arrives together.
fn distant<S>(stream: S, one_way: Duration) -> tokio::io::DuplexStream
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (near, far) = tokio::io::duplex(1024 * 1024);
    let (stream_read, stream_write) = tokio::io::split(stream);
    let (far_read, far_write) = tokio::io::split(far);
    carry(stream_read, far_write, one_way);
    carry(far_read, stream_write, one_way);
    near
}

/// Moves what `from` sends to `to`, each piece `delay` after it was read.
fn carry<R, W>(mut from: R, mut to: W, delay: Duration)
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
    W: tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (under_way, mut arriving) =
        tokio::sync::mpsc::unbounded_channel::<(tokio::time::Instant, Vec<u8>)>();
    tokio::spawn(async move {
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            match from.read(&mut buffer).await {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    let due = tokio::time::Instant::now() + delay;
                    if under_way.send((due, buffer[..read].to_vec())).is_err() {
                        break;
                    }
                }
            }
        }
    });
    tokio::spawn(async move {
        while let Some((due, bytes)) = arriving.recv().await {
            tokio::time::sleep_until(due).await;
            if to.write_all(&bytes).await.is_err() || to.flush().await.is_err() {
                return;
            }
        }
        let _ = to.shutdown().await;
    });
}

enum OpenHandle {
    File {
        file: std::fs::File,
        path: String,
    },
    Dir {
        entries: std::collections::VecDeque<File>,
    },
}

struct LocalFs {
    root: PathBuf,
    state: Arc<SftpServerState>,
    handles: HashMap<SftpHandle, OpenHandle>,
    next_handle: u64,
}

fn status_message(code: StatusCode) -> &'static str {
    match code {
        StatusCode::Ok => "Success",
        StatusCode::Eof => "End of file",
        StatusCode::NoSuchFile => "No such file",
        StatusCode::PermissionDenied => "Permission denied",
        StatusCode::BadMessage => "Bad message",
        StatusCode::OpUnsupported => "Operation unsupported",
        _ => "Failure",
    }
}

fn reply(code: StatusCode) -> StatusReply {
    code.with_message(status_message(code))
}

/// errno → status, as OpenSSH's `errno_to_portable` does.
fn io_reply(err: std::io::Error) -> StatusReply {
    reply(match err.kind() {
        std::io::ErrorKind::NotFound => StatusCode::NoSuchFile,
        std::io::ErrorKind::PermissionDenied => StatusCode::PermissionDenied,
        _ => StatusCode::Failure,
    })
}

fn ok(id: u32) -> Status {
    Status {
        id,
        status_code: StatusCode::Ok,
        error_message: "Success".into(),
        language_tag: "en-US".into(),
    }
}

fn seconds(time: std::io::Result<std::time::SystemTime>) -> u32 {
    time.ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |since| since.as_secs() as u32)
}

fn attrs_of(meta: &std::fs::Metadata) -> FileAttributes {
    FileAttributes {
        size: Some(meta.len()),
        uid: Some(platform::uid(meta)),
        user: None,
        gid: Some(platform::gid(meta)),
        group: None,
        permissions: Some(platform::mode(meta)),
        atime: Some(seconds(meta.accessed())),
        mtime: Some(seconds(meta.modified())),
    }
}

/// `r`, `w`, `a`, `c`, `t`, `x` for READ, WRITE, APPEND, CREATE, TRUNCATE, EXCLUDE.
fn flag_letters(flags: OpenFlags) -> String {
    [
        (OpenFlags::READ, 'r'),
        (OpenFlags::WRITE, 'w'),
        (OpenFlags::APPEND, 'a'),
        (OpenFlags::CREATE, 'c'),
        (OpenFlags::TRUNCATE, 't'),
        (OpenFlags::EXCLUDE, 'x'),
    ]
    .iter()
    .filter(|(flag, _)| flags.contains(*flag))
    .map(|(_, letter)| *letter)
    .collect()
}

/// Lexically normalized absolute remote path.
fn normalize(path: &str, home: &str) -> String {
    let joined = if path.starts_with('/') {
        path.to_string()
    } else {
        format!("{home}/{path}")
    };
    let mut parts: Vec<&str> = Vec::new();
    for part in joined.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    format!("/{}", parts.join("/"))
}

fn read_string(data: &[u8], offset: &mut usize) -> Option<String> {
    let len_bytes = data.get(*offset..*offset + 4)?;
    let len = u32::from_be_bytes(len_bytes.try_into().ok()?) as usize;
    let start = *offset + 4;
    let bytes = data.get(start..start + len)?;
    *offset = start + len;
    String::from_utf8(bytes.to_vec()).ok()
}

impl LocalFs {
    fn remote(&self, path: &str) -> String {
        let home = self.state.options.lock().unwrap().home.clone();
        normalize(path, &home)
    }

    fn local(&self, path: &str) -> PathBuf {
        let remote = self.remote(path);
        self.root.join(remote.trim_start_matches('/'))
    }

    fn record(&self, entry: String) {
        self.state.record(entry);
    }

    /// Handles are opaque bytes to a client. These start with a byte that is not UTF-8, as the
    /// handles of some servers do, so a client that took them for text would lose them.
    fn add_handle(&mut self, handle: OpenHandle) -> SftpHandle {
        self.next_handle += 1;
        let mut bytes = vec![0xff];
        bytes.extend_from_slice(&self.next_handle.to_be_bytes());
        let id = SftpHandle::from(bytes);
        self.handles.insert(id.clone(), handle);
        self.state
            .open
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        id
    }

    fn file(&self, handle: &SftpHandle) -> Result<&std::fs::File, StatusReply> {
        match self.handles.get(handle) {
            Some(OpenHandle::File { file, .. }) => Ok(file),
            _ => Err(reply(StatusCode::Failure)),
        }
    }

    /// A server that manages one open file or folder refuses the next one meanwhile.
    fn one_at_a_time(&self) -> Result<(), StatusReply> {
        if self.state.options.lock().unwrap().one_handle && !self.handles.is_empty() {
            return Err(reply(StatusCode::Failure));
        }
        Ok(())
    }

    fn is_stuck(&self, remote: &str) -> bool {
        self.state
            .options
            .lock()
            .unwrap()
            .stuck
            .iter()
            .any(|stuck| stuck == remote)
    }

    fn set_attrs(&self, path: &Path, attrs: &FileAttributes) -> Result<(), StatusReply> {
        if let Some(mode) = attrs.permissions {
            let current = std::fs::metadata(path).map_err(io_reply)?.permissions();
            std::fs::set_permissions(path, platform::permissions(current, mode & 0o7777))
                .map_err(io_reply)?;
        }
        if let Some(mtime) = attrs.mtime {
            let file = std::fs::File::open(path).map_err(io_reply)?;
            file.set_modified(UNIX_EPOCH + Duration::from_secs(u64::from(mtime)))
                .map_err(io_reply)?;
        }
        Ok(())
    }

    fn long_entry(&self, name: &str, meta: &std::fs::Metadata) -> File {
        let options = self.state.options.lock().unwrap().clone();
        let mut attrs = attrs_of(meta);
        attrs.user = Some(options.owner);
        attrs.group = Some(options.group);
        let mut entry = File::new(name, attrs);
        entry.attrs.user = None;
        entry.attrs.group = None;
        entry
    }
}

impl russh_sftp::server::Handler for LocalFs {
    type Error = StatusReply;

    fn unimplemented(&self) -> Self::Error {
        reply(StatusCode::OpUnsupported)
    }

    async fn init(
        &mut self,
        _version: u32,
        _extensions: HashMap<String, String>,
    ) -> Result<Version, Self::Error> {
        let mut version = Version::new();
        let options = self.state.options.lock().unwrap();
        if options.posix_rename {
            version.extensions.insert(POSIX_RENAME.into(), "1".into());
        }
        if options.expand_path {
            version.extensions.insert(EXPAND_PATH.into(), "1".into());
        }
        Ok(version)
    }

    async fn open(
        &mut self,
        id: u32,
        filename: String,
        pflags: OpenFlags,
        attrs: FileAttributes,
    ) -> Result<Handle, Self::Error> {
        let mode = attrs
            .permissions
            .map_or("-".to_string(), |mode| format!("{:o}", mode & 0o7777));
        let remote = self.remote(&filename);
        self.record(format!("open {remote} {} {mode}", flag_letters(pflags)));
        if self.is_stuck(&remote) {
            return Err(reply(StatusCode::PermissionDenied));
        }
        self.one_at_a_time()?;
        let (truncate, link) = {
            let options = self.state.options.lock().unwrap();
            (options.truncate_on_open, options.link_before_open.clone())
        };
        let local = self.local(&filename);
        if let Some((path, target)) = link
            && path == remote
            && !pflags.contains(OpenFlags::CREATE)
        {
            std::fs::remove_file(&local).map_err(io_reply)?;
            let target = self.local(&target);
            platform::symlink(&target.to_string_lossy(), &local).map_err(io_reply)?;
        }
        let mut options: std::fs::OpenOptions = pflags.into();
        if let Some(mode) = attrs.permissions {
            platform::open_mode(&mut options, mode & 0o7777);
        }
        let file = options.open(&local).map_err(|err| {
            if err.kind() == std::io::ErrorKind::AlreadyExists {
                reply(StatusCode::Failure)
            } else {
                io_reply(err)
            }
        })?;
        if truncate && pflags.contains(OpenFlags::WRITE) {
            file.set_len(0).map_err(io_reply)?;
        }
        let handle = self.add_handle(OpenHandle::File { file, path: remote });
        Ok(Handle { id, handle })
    }

    async fn close(&mut self, id: u32, handle: SftpHandle) -> Result<Status, Self::Error> {
        let closed = self.handles.remove(&handle);
        if closed.is_some() {
            self.state
                .open
                .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        }
        match closed {
            Some(OpenHandle::File { path, .. }) => {
                self.state.closes.lock().unwrap().push(path);
                Ok(ok(id))
            }
            Some(OpenHandle::Dir { .. }) => Ok(ok(id)),
            None => Err(reply(StatusCode::Failure)),
        }
    }

    async fn read(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        len: u32,
    ) -> Result<Data, Self::Error> {
        let stall = self.state.options.lock().unwrap().stall_reads_from;
        if stall.is_some_and(|from| offset >= from) {
            std::future::pending::<()>().await;
        }
        let Some(OpenHandle::File { file, path }) = self.handles.get(&handle) else {
            return Err(reply(StatusCode::Failure));
        };
        let mut data = vec![0u8; len as usize];
        let mut filled = 0;
        while filled < data.len() {
            match platform::read_at(file, &mut data[filled..], offset + filled as u64) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(err) => return Err(io_reply(err)),
            }
        }
        if filled == 0 && len > 0 {
            return Err(reply(StatusCode::Eof));
        }
        data.truncate(filled);
        self.state
            .reads
            .lock()
            .unwrap()
            .push((path.clone(), offset, filled));
        Ok(Data { id, data })
    }

    async fn write(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Status, Self::Error> {
        if self.state.options.lock().unwrap().fail_writes {
            return Err(reply(StatusCode::Failure));
        }
        let Some(OpenHandle::File { file, path }) = self.handles.get(&handle) else {
            return Err(reply(StatusCode::Failure));
        };
        platform::write_all_at(file, &data, offset).map_err(io_reply)?;
        self.state
            .writes
            .lock()
            .unwrap()
            .push((path.clone(), offset, data.len()));
        Ok(ok(id))
    }

    async fn lstat(&mut self, id: u32, path: String) -> Result<Attrs, Self::Error> {
        self.record(format!("lstat {}", self.remote(&path)));
        let meta = std::fs::symlink_metadata(self.local(&path)).map_err(io_reply)?;
        Ok(Attrs {
            id,
            attrs: attrs_of(&meta),
        })
    }

    async fn stat(&mut self, id: u32, path: String) -> Result<Attrs, Self::Error> {
        self.record(format!("stat {}", self.remote(&path)));
        let meta = std::fs::metadata(self.local(&path)).map_err(io_reply)?;
        Ok(Attrs {
            id,
            attrs: attrs_of(&meta),
        })
    }

    async fn fstat(&mut self, id: u32, handle: SftpHandle) -> Result<Attrs, Self::Error> {
        let meta = self.file(&handle)?.metadata().map_err(io_reply)?;
        Ok(Attrs {
            id,
            attrs: attrs_of(&meta),
        })
    }

    async fn setstat(
        &mut self,
        id: u32,
        path: String,
        attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        self.record(format!("setstat {}", self.remote(&path)));
        self.set_attrs(&self.local(&path), &attrs)?;
        Ok(ok(id))
    }

    async fn fsetstat(
        &mut self,
        id: u32,
        handle: SftpHandle,
        attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        let file = self.file(&handle)?;
        if let Some(mode) = attrs.permissions {
            let current = file.metadata().map_err(io_reply)?.permissions();
            file.set_permissions(platform::permissions(current, mode & 0o7777))
                .map_err(io_reply)?;
        }
        if let Some(mtime) = attrs.mtime {
            file.set_modified(UNIX_EPOCH + Duration::from_secs(u64::from(mtime)))
                .map_err(io_reply)?;
        }
        Ok(ok(id))
    }

    async fn opendir(&mut self, id: u32, path: String) -> Result<Handle, Self::Error> {
        self.record(format!("opendir {}", self.remote(&path)));
        self.one_at_a_time()?;
        let dir = self.local(&path);
        let meta = std::fs::metadata(&dir).map_err(io_reply)?;
        if !meta.is_dir() {
            return Err(reply(StatusCode::Failure));
        }
        let mut entries = vec![self.long_entry(".", &meta), self.long_entry("..", &meta)];
        let mut children: Vec<_> = std::fs::read_dir(&dir)
            .map_err(io_reply)?
            .filter_map(Result::ok)
            .collect();
        children.sort_by_key(|entry| entry.file_name());
        for child in children {
            let Ok(meta) = std::fs::symlink_metadata(child.path()) else {
                continue;
            };
            entries.push(self.long_entry(&child.file_name().to_string_lossy(), &meta));
        }
        let handle = self.add_handle(OpenHandle::Dir {
            entries: entries.into(),
        });
        Ok(Handle { id, handle })
    }

    async fn readdir(&mut self, id: u32, handle: SftpHandle) -> Result<Name, Self::Error> {
        let batch = self.state.options.lock().unwrap().readdir_batch;
        match self.handles.get_mut(&handle) {
            Some(OpenHandle::Dir { entries }) if !entries.is_empty() => {
                let count = batch.unwrap_or(usize::MAX).clamp(1, entries.len());
                Ok(Name {
                    id,
                    files: entries.drain(..count).collect(),
                })
            }
            Some(OpenHandle::Dir { .. }) => Err(reply(StatusCode::Eof)),
            _ => Err(reply(StatusCode::Failure)),
        }
    }

    async fn remove(&mut self, id: u32, filename: String) -> Result<Status, Self::Error> {
        let remote = self.remote(&filename);
        self.record(format!("remove {remote}"));
        if self.is_stuck(&remote) {
            return Err(reply(StatusCode::PermissionDenied));
        }
        let path = self.local(&filename);
        let meta = std::fs::symlink_metadata(&path).map_err(io_reply)?;
        if meta.is_dir() {
            return Err(reply(StatusCode::Failure));
        }
        std::fs::remove_file(path).map_err(io_reply)?;
        Ok(ok(id))
    }

    async fn mkdir(
        &mut self,
        id: u32,
        path: String,
        attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        self.record(format!("mkdir {}", self.remote(&path)));
        let mut builder = std::fs::DirBuilder::new();
        if let Some(mode) = attrs.permissions {
            platform::dir_mode(&mut builder, mode & 0o7777);
        }
        builder.create(self.local(&path)).map_err(|err| {
            if err.kind() == std::io::ErrorKind::AlreadyExists {
                reply(StatusCode::Failure)
            } else {
                io_reply(err)
            }
        })?;
        Ok(ok(id))
    }

    async fn rmdir(&mut self, id: u32, path: String) -> Result<Status, Self::Error> {
        self.record(format!("rmdir {}", self.remote(&path)));
        std::fs::remove_dir(self.local(&path)).map_err(io_reply)?;
        Ok(ok(id))
    }

    async fn realpath(&mut self, id: u32, path: String) -> Result<Name, Self::Error> {
        self.record(format!("realpath {path}"));
        Ok(Name {
            id,
            files: vec![File::dummy(self.remote(&path))],
        })
    }

    async fn rename(
        &mut self,
        id: u32,
        oldpath: String,
        newpath: String,
    ) -> Result<Status, Self::Error> {
        self.record(format!(
            "rename {} {}",
            self.remote(&oldpath),
            self.remote(&newpath)
        ));
        let (from, to) = (self.local(&oldpath), self.local(&newpath));
        std::fs::symlink_metadata(&from).map_err(io_reply)?;
        // SFTP v3 rename never replaces an existing destination.
        if std::fs::symlink_metadata(&to).is_ok() {
            return Err(reply(StatusCode::Failure));
        }
        std::fs::rename(from, to).map_err(io_reply)?;
        Ok(ok(id))
    }

    async fn readlink(&mut self, id: u32, path: String) -> Result<Name, Self::Error> {
        let target = std::fs::read_link(self.local(&path)).map_err(io_reply)?;
        Ok(Name {
            id,
            files: vec![File::dummy(target.to_string_lossy())],
        })
    }

    async fn symlink(
        &mut self,
        id: u32,
        linkpath: String,
        targetpath: String,
    ) -> Result<Status, Self::Error> {
        self.record(format!("symlink {} {targetpath}", self.remote(&linkpath)));
        platform::symlink(&targetpath, &self.local(&linkpath)).map_err(io_reply)?;
        Ok(ok(id))
    }

    async fn extended(
        &mut self,
        id: u32,
        request: String,
        data: Vec<u8>,
    ) -> Result<Packet, Self::Error> {
        if request != POSIX_RENAME || !self.state.options.lock().unwrap().posix_rename {
            self.record(format!("extended {request}"));
            return Err(reply(StatusCode::OpUnsupported));
        }
        let mut offset = 0;
        let (Some(oldpath), Some(newpath)) = (
            read_string(&data, &mut offset),
            read_string(&data, &mut offset),
        ) else {
            return Err(reply(StatusCode::BadMessage));
        };
        self.record(format!(
            "posix-rename {} {}",
            self.remote(&oldpath),
            self.remote(&newpath)
        ));
        std::fs::rename(self.local(&oldpath), self.local(&newpath)).map_err(io_reply)?;
        Ok(Packet::Status(ok(id)))
    }
}

/// The POSIX file calls the server needs. Windows has no modes or owners: a file reports
/// 0644 (0444 when read-only) and a directory 0755, owned by uid and gid 0, and a mode only
/// sets or clears the read-only bit.
#[cfg(unix)]
mod platform {
    use std::fs::{DirBuilder, File, Metadata, OpenOptions, Permissions};
    use std::os::unix::fs::{DirBuilderExt, FileExt, MetadataExt, OpenOptionsExt, PermissionsExt};
    use std::path::Path;

    pub fn uid(meta: &Metadata) -> u32 {
        meta.uid()
    }

    pub fn gid(meta: &Metadata) -> u32 {
        meta.gid()
    }

    pub fn mode(meta: &Metadata) -> u32 {
        meta.mode()
    }

    pub fn permissions(_current: Permissions, mode: u32) -> Permissions {
        Permissions::from_mode(mode)
    }

    pub fn open_mode(options: &mut OpenOptions, mode: u32) {
        options.mode(mode);
    }

    pub fn dir_mode(builder: &mut DirBuilder, mode: u32) {
        builder.mode(mode);
    }

    pub fn read_at(file: &File, buf: &mut [u8], offset: u64) -> std::io::Result<usize> {
        file.read_at(buf, offset)
    }

    pub fn write_all_at(file: &File, data: &[u8], offset: u64) -> std::io::Result<()> {
        file.write_all_at(data, offset)
    }

    pub fn symlink(target: &str, link: &Path) -> std::io::Result<()> {
        std::os::unix::fs::symlink(target, link)
    }
}

#[cfg(windows)]
mod platform {
    use std::fs::{DirBuilder, File, Metadata, OpenOptions, Permissions};
    use std::os::windows::fs::FileExt;
    use std::path::Path;

    const S_IFDIR: u32 = 0o040000;
    const S_IFREG: u32 = 0o100000;
    const S_IFLNK: u32 = 0o120000;

    pub fn uid(_meta: &Metadata) -> u32 {
        0
    }

    pub fn gid(_meta: &Metadata) -> u32 {
        0
    }

    pub fn mode(meta: &Metadata) -> u32 {
        let kind = meta.file_type();
        if kind.is_symlink() {
            S_IFLNK | 0o777
        } else if kind.is_dir() {
            S_IFDIR | 0o755
        } else if meta.permissions().readonly() {
            S_IFREG | 0o444
        } else {
            S_IFREG | 0o644
        }
    }

    pub fn permissions(mut current: Permissions, mode: u32) -> Permissions {
        current.set_readonly(mode & 0o200 == 0);
        current
    }

    pub fn open_mode(_options: &mut OpenOptions, _mode: u32) {}

    pub fn dir_mode(_builder: &mut DirBuilder, _mode: u32) {}

    pub fn read_at(file: &File, buf: &mut [u8], offset: u64) -> std::io::Result<usize> {
        file.seek_read(buf, offset)
    }

    pub fn write_all_at(file: &File, mut data: &[u8], mut offset: u64) -> std::io::Result<()> {
        while !data.is_empty() {
            let written = file.seek_write(data, offset)?;
            if written == 0 {
                return Err(std::io::ErrorKind::WriteZero.into());
            }
            data = &data[written..];
            offset += written as u64;
        }
        Ok(())
    }

    pub fn symlink(target: &str, link: &Path) -> std::io::Result<()> {
        let resolved = link.parent().unwrap_or(link).join(target);
        if resolved.is_dir() {
            std::os::windows::fs::symlink_dir(target, link)
        } else {
            std::os::windows::fs::symlink_file(target, link)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::normalize;

    #[test]
    fn resolves_remote_paths_lexically_below_the_root() {
        assert_eq!(normalize(".", "/home/tester"), "/home/tester");
        assert_eq!(
            normalize("docs/../a.txt", "/home/tester"),
            "/home/tester/a.txt"
        );
        assert_eq!(normalize("/../../etc", "/"), "/etc");
        assert_eq!(normalize("/srv//app/", "/"), "/srv/app");
    }
}
