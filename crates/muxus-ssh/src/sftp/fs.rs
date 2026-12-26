//! Typed requests on a connection's shared SFTP session, with pipelined reads and writes, and
//! the same requests on this computer's own files.

use std::collections::VecDeque;
use std::future::Future;
use std::sync::{Arc, Mutex};

use russh_sftp::client::error::Error as ClientError;
use russh_sftp::protocol::{FileAttributes, OpenFlags, Packet, SftpHandle, StatusCode};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use super::local::LocalFiles;
use crate::connection::BoxFuture;
use crate::connection::manager::{ManagedConnection, SftpChannel};

/// Where a file operation's SFTP session comes from: a built-in connection, or the login a
/// system OpenSSH terminal shares.
pub trait SftpSource: Send + Sync {
    /// The source's one SFTP session, opened on first use.
    fn sftp(&self) -> BoxFuture<'_, Result<Arc<SftpChannel>, String>>;
    /// Drops the session (after it failed), so the next call opens a fresh one.
    fn reset_sftp(&self) -> BoxFuture<'_, ()>;
}

impl SftpSource for ManagedConnection {
    fn sftp(&self) -> BoxFuture<'_, Result<Arc<SftpChannel>, String>> {
        Box::pin(ManagedConnection::sftp(self))
    }

    fn reset_sftp(&self) -> BoxFuture<'_, ()> {
        Box::pin(ManagedConnection::reset_sftp(self))
    }
}

/// OpenSSH's atomic, replacing rename.
pub(crate) const POSIX_RENAME: &str = "posix-rename@openssh.com";
/// Read and write request size. Every SFTP server must accept 32 KiB data packets.
pub(crate) const CHUNK: usize = 32 * 1024;
/// What only OpenSSH's own server announces, since version 8.7.
const EXPAND_PATH: &str = "expand-path@openssh.com";
/// Requests for the names of one folder kept out at once, where the server is known to take
/// them in turn.
const MAX_LISTINGS: usize = 8;
/// How much of a file of this computer is read or written at once.
const LOCAL_CHUNK: usize = 256 * 1024;
/// Read requests kept in flight once a transfer is under way.
const READ_WINDOW: usize = 16;
/// Write requests kept in flight.
const WRITE_WINDOW: usize = 8;

/// `ssh2`'s fallback texts for status codes the server sent without a message.
fn status_text(code: StatusCode) -> &'static str {
    match code {
        StatusCode::Ok => "No error",
        StatusCode::Eof => "End of file",
        StatusCode::NoSuchFile => "No such file or directory",
        StatusCode::PermissionDenied => "Permission denied",
        StatusCode::Failure => "Failure",
        StatusCode::BadMessage => "Bad message",
        StatusCode::NoConnection => "No connection",
        StatusCode::ConnectionLost => "Connection lost",
        StatusCode::OpUnsupported => "Operation unsupported",
    }
}

/// A failed SFTP request.
#[derive(Debug, Clone, PartialEq)]
pub enum SftpError {
    /// The server answered with an error status.
    Status { code: StatusCode, message: String },
    /// The session had already ended; the request never left the client.
    Closed,
    /// The session ended while the request was outstanding.
    Lost(String),
    /// Anything else, e.g. a request that timed out.
    Other(String),
}

impl SftpError {
    pub fn code(&self) -> Option<StatusCode> {
        match self {
            Self::Status { code, .. } => Some(*code),
            _ => None,
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::Status { message, .. } => message.clone(),
            Self::Closed => "SFTP session closed".into(),
            Self::Lost(message) | Self::Other(message) => message.clone(),
        }
    }

    fn is_eof(&self) -> bool {
        self.code() == Some(StatusCode::Eof)
    }

    /// The server does not implement an extension (also what `ssh2` reported locally for an
    /// extension the server never advertised).
    pub fn is_unsupported(&self) -> bool {
        self.code() == Some(StatusCode::OpUnsupported)
    }
}

impl std::fmt::Display for SftpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for SftpError {}

impl From<ClientError> for SftpError {
    fn from(err: ClientError) -> Self {
        match err {
            ClientError::Status(status) => {
                let message = if status.error_message.is_empty() {
                    status_text(status.status_code).to_string()
                } else {
                    status.error_message
                };
                Self::Status {
                    code: status.status_code,
                    message,
                }
            }
            ClientError::UnexpectedBehavior(message) if message == "session closed" => Self::Closed,
            ClientError::UnexpectedBehavior(message)
                if message.starts_with("sender dropped")
                    || message.starts_with("RecvError")
                    || message.starts_with("SendError") =>
            {
                Self::Lost(message)
            }
            ClientError::IO(message) => Self::Lost(message),
            other => Self::Other(other.to_string()),
        }
    }
}

pub(crate) type SftpResult<T> = Result<T, SftpError>;

/// One outstanding read request: the data at its offset.
type ReadTask = JoinHandle<Result<Vec<u8>, ClientError>>;

/// Puts `request` on its way: its first poll hands it to the session, so what is started
/// after this reaches the server after it. The answer follows from the task.
pub(crate) async fn sent<T, F>(request: F) -> JoinHandle<T>
where
    T: Send + 'static,
    F: Future<Output = T> + Send + 'static,
{
    let mut request = Box::pin(request);
    let first = std::future::poll_fn(|cx| std::task::Poll::Ready(request.as_mut().poll(cx))).await;
    match first {
        std::task::Poll::Ready(answer) => tokio::spawn(async move { answer }),
        std::task::Poll::Pending => tokio::spawn(request),
    }
}

/// Status-only results (rename, remove, ...) from a raw request.
fn status_only<T>(result: Result<T, ClientError>) -> Result<(), ClientError> {
    result.map(|_| ())
}

/// The connection's SFTP session as one file operation uses it.
///
/// A session whose channel ended (the server's sftp-server exited) is dropped from the
/// connection, so the next operation opens a fresh one, as the TypeScript manager did on the
/// channel's `close`. When an operation's very first request finds the session already ended,
/// nothing reached the server yet and the request is repeated on a fresh session.
///
/// The same requests reach this computer's own files (`RemoteFs::local`), which is how a
/// local session's browser and the local side of a copy are served.
#[derive(Clone)]
pub(crate) struct RemoteFs {
    inner: Arc<Inner>,
}

enum Inner {
    Sftp(Session),
    Local(Arc<LocalFiles>),
}

struct Session {
    connection: Arc<dyn SftpSource>,
    current: Mutex<Current>,
    /// Held by whoever replaces a session that had ended.
    reopening: tokio::sync::Mutex<()>,
}

struct Current {
    channel: Arc<SftpChannel>,
    /// Whether it has answered anything since it was taken from the connection.
    answered: bool,
}

/// Runs a request on this computer's files off the async threads.
async fn on_disk<T, F>(files: &Arc<LocalFiles>, work: F) -> SftpResult<T>
where
    T: Send + 'static,
    F: FnOnce(&LocalFiles) -> SftpResult<T> + Send + 'static,
{
    let files = files.clone();
    tokio::task::spawn_blocking(move || work(&files))
        .await
        .unwrap_or_else(|join| Err(SftpError::Other(join.to_string())))
}

impl RemoteFs {
    pub(crate) async fn open_on(connection: Arc<dyn SftpSource>) -> Result<Self, String> {
        let channel = connection.sftp().await?;
        Ok(Self {
            inner: Arc::new(Inner::Sftp(Session {
                connection,
                current: Mutex::new(Current {
                    channel,
                    answered: false,
                }),
                reopening: tokio::sync::Mutex::new(()),
            })),
        })
    }

    /// This computer's files.
    pub(crate) fn local(files: Arc<LocalFiles>) -> Self {
        Self {
            inner: Arc::new(Inner::Local(files)),
        }
    }

    /// Whether these are this computer's files.
    pub(crate) fn is_local(&self) -> bool {
        matches!(*self.inner, Inner::Local(_))
    }

    /// The session, or this computer's files to answer from instead.
    fn session(&self) -> Result<&Session, &Arc<LocalFiles>> {
        match &*self.inner {
            Inner::Sftp(session) => Ok(session),
            Inner::Local(files) => Err(files),
        }
    }
}

impl Session {
    fn current(&self) -> std::sync::MutexGuard<'_, Current> {
        self.current.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn channel(&self) -> Arc<SftpChannel> {
        self.current().channel.clone()
    }

    /// Whether a request asked of `asked` that ended in `result` is asked again of a fresh
    /// session. A session that ended while nobody used it shows on what is asked of it first,
    /// which can be several requests sent together.
    fn asks_again<T>(&self, asked: &Arc<SftpChannel>, result: &SftpResult<T>) -> bool {
        let mut current = self.current();
        let same = Arc::ptr_eq(asked, &current.channel);
        if matches!(result, Err(SftpError::Closed)) {
            return !same || !current.answered;
        }
        if same {
            current.answered = true;
        }
        false
    }

    fn supports(&self, extension: &str) -> bool {
        self.channel().extensions.contains_key(extension)
    }

    /// Runs one request, dropping a dead session from the connection.
    async fn call<T, F, Fut>(&self, request: F) -> SftpResult<T>
    where
        F: Fn(Arc<SftpChannel>) -> Fut,
        Fut: Future<Output = Result<T, ClientError>>,
    {
        let asked = self.channel();
        let result = request(asked.clone()).await.map_err(SftpError::from);
        if self.asks_again(&asked, &result) {
            let fresh = self.reopened(&asked).await?;
            let again = request(fresh.clone()).await.map_err(SftpError::from);
            if self.asks_again(&fresh, &again) || matches!(again, Err(SftpError::Lost(_))) {
                self.connection.reset_sftp().await;
            }
            return again;
        }
        if matches!(result, Err(SftpError::Closed | SftpError::Lost(_))) {
            self.connection.reset_sftp().await;
        }
        result
    }

    /// The session that replaces `ended`: opened now, or by a request that noticed sooner.
    async fn reopened(&self, ended: &Arc<SftpChannel>) -> SftpResult<Arc<SftpChannel>> {
        let _one = self.reopening.lock().await;
        let current = self.channel();
        if !Arc::ptr_eq(&current, ended) {
            return Ok(current);
        }
        self.connection.reset_sftp().await;
        let fresh = self.connection.sftp().await.map_err(SftpError::Other)?;
        *self.current() = Current {
            channel: fresh.clone(),
            answered: false,
        };
        Ok(fresh)
    }
}

impl RemoteFs {
    pub(crate) async fn realpath(&self, path: &str) -> SftpResult<String> {
        let session = match self.session() {
            Ok(session) => session,
            Err(files) => {
                let path = path.to_string();
                return on_disk(files, move |files| files.realpath(&path)).await;
            }
        };
        let name = session
            .call(|c| {
                let path = path.to_string();
                async move { c.session.realpath(path).await }
            })
            .await?;
        name.files
            .into_iter()
            .next()
            .map(|file| file.filename)
            .ok_or_else(|| SftpError::Other("no file".into()))
    }

    /// Every entry of a directory, `.` and `..` included, with the server's long names.
    pub(crate) async fn read_dir(&self, path: &str) -> SftpResult<Vec<russh_sftp::protocol::File>> {
        let session = match self.session() {
            Ok(session) => session,
            Err(files) => {
                let path = path.to_string();
                return on_disk(files, move |files| files.read_dir(&path)).await;
            }
        };
        let handle = session
            .call(|c| {
                let path = path.to_string();
                async move { c.session.opendir(path).await }
            })
            .await?
            .handle;
        // OpenSSH takes its requests one after the other, so the next names can be asked for
        // ahead of the last ones. Another server may handle two at once, and list the same
        // names twice.
        let ahead = session.supports(EXPAND_PATH);
        let channel = session.channel();
        let mut entries = Vec::new();
        let mut waiting: VecDeque<JoinHandle<Result<russh_sftp::protocol::Name, ClientError>>> =
            VecDeque::new();
        // Most folders fit one reply, and the second says so; a long one is worth more.
        let mut depth = if ahead { 2 } else { 1 };
        let result = loop {
            while waiting.len() < depth {
                let (channel, handle) = (channel.clone(), handle.clone());
                waiting.push_back(sent(async move { channel.session.readdir(handle).await }).await);
            }
            let Some(reply) = waiting.pop_front() else {
                break Err(SftpError::Other("Unexpected packet".into()));
            };
            match reply.await {
                Ok(Ok(name)) => entries.extend(name.files),
                Ok(Err(err)) => {
                    let err = SftpError::from(err);
                    break if err.is_eof() { Ok(()) } else { Err(err) };
                }
                Err(join) => break Err(SftpError::Other(join.to_string())),
            }
            if ahead {
                depth = (depth * 2).min(MAX_LISTINGS);
            }
        };
        if ahead {
            // Whatever is asked for next comes after this anyway.
            drop(sent(async move { channel.session.close(handle).await }).await);
        } else {
            // Next the folder may be deleted, which another server could refuse while it is
            // open.
            let _ = channel.session.close(handle).await;
        }
        result.map(|()| entries)
    }

    pub(crate) async fn stat(&self, path: &str) -> SftpResult<FileAttributes> {
        let session = match self.session() {
            Ok(session) => session,
            Err(files) => {
                let path = path.to_string();
                return on_disk(files, move |files| files.stat(&path)).await;
            }
        };
        session
            .call(|c| {
                let path = path.to_string();
                async move { c.session.stat(path).await }
            })
            .await
            .map(|attrs| attrs.attrs)
    }

    pub(crate) async fn lstat(&self, path: &str) -> SftpResult<FileAttributes> {
        let session = match self.session() {
            Ok(session) => session,
            Err(files) => {
                let path = path.to_string();
                return on_disk(files, move |files| files.lstat(&path)).await;
            }
        };
        session
            .call(|c| {
                let path = path.to_string();
                async move { c.session.lstat(path).await }
            })
            .await
            .map(|attrs| attrs.attrs)
    }

    /// `lstat`, with a missing file as `None`.
    pub(crate) async fn lstat_if_present(&self, path: &str) -> SftpResult<Option<FileAttributes>> {
        match self.lstat(path).await {
            Ok(attrs) => Ok(Some(attrs)),
            Err(err) if err.code() == Some(StatusCode::NoSuchFile) => Ok(None),
            Err(err) => Err(err),
        }
    }

    pub(crate) async fn mkdir(&self, path: &str) -> SftpResult<()> {
        let session = match self.session() {
            Ok(session) => session,
            Err(files) => {
                let path = path.to_string();
                return on_disk(files, move |files| files.mkdir(&path)).await;
            }
        };
        session
            .call(|c| {
                let path = path.to_string();
                async move { status_only(c.session.mkdir(path, FileAttributes::empty()).await) }
            })
            .await
    }

    pub(crate) async fn rmdir(&self, path: &str) -> SftpResult<()> {
        let session = match self.session() {
            Ok(session) => session,
            Err(files) => {
                let path = path.to_string();
                return on_disk(files, move |files| files.rmdir(&path)).await;
            }
        };
        session
            .call(|c| {
                let path = path.to_string();
                async move { status_only(c.session.rmdir(path).await) }
            })
            .await
    }

    pub(crate) async fn remove(&self, path: &str) -> SftpResult<()> {
        let session = match self.session() {
            Ok(session) => session,
            Err(files) => {
                let path = path.to_string();
                return on_disk(files, move |files| files.remove(&path)).await;
            }
        };
        session
            .call(|c| {
                let path = path.to_string();
                async move { status_only(c.session.remove(path).await) }
            })
            .await
    }

    pub(crate) async fn rename(&self, from: &str, to: &str) -> SftpResult<()> {
        let session = match self.session() {
            Ok(session) => session,
            Err(files) => {
                let (from, to) = (from.to_string(), to.to_string());
                return on_disk(files, move |files| files.rename(&from, &to)).await;
            }
        };
        session
            .call(|c| {
                let (from, to) = (from.to_string(), to.to_string());
                async move { status_only(c.session.rename(from, to).await) }
            })
            .await
    }

    /// `posix-rename@openssh.com`: replaces the destination atomically. A server that never
    /// advertised it gets no request; that answers "unsupported", as `ssh2` did.
    pub(crate) async fn posix_rename(&self, from: &str, to: &str) -> SftpResult<()> {
        let session = match self.session() {
            Ok(session) => session,
            Err(files) => {
                let (from, to) = (from.to_string(), to.to_string());
                return on_disk(files, move |files| files.posix_rename(&from, &to)).await;
            }
        };
        if !session.supports(POSIX_RENAME) {
            return Err(SftpError::Status {
                code: StatusCode::OpUnsupported,
                message: "Server does not support this extended request".into(),
            });
        }
        let mut data = Vec::with_capacity(8 + from.len() + to.len());
        for part in [from, to] {
            data.extend_from_slice(&(part.len() as u32).to_be_bytes());
            data.extend_from_slice(part.as_bytes());
        }
        let reply = session
            .call(|c| {
                let data = data.clone();
                async move { c.session.extended(POSIX_RENAME, data).await }
            })
            .await?;
        match reply {
            Packet::Status(status) if status.status_code == StatusCode::Ok => Ok(()),
            Packet::Status(status) => Err(ClientError::Status(status).into()),
            _ => Err(SftpError::Other("Unexpected packet".into())),
        }
    }

    /// Opens a file; `mode` (permission bits) applies when the open creates it.
    pub(crate) async fn open(
        &self,
        path: &str,
        flags: OpenFlags,
        mode: Option<u32>,
    ) -> SftpResult<SftpHandle> {
        let session = match self.session() {
            Ok(session) => session,
            Err(files) => {
                let path = path.to_string();
                return on_disk(files, move |files| files.open(&path, flags, mode)).await;
            }
        };
        let attrs = FileAttributes {
            permissions: mode,
            ..FileAttributes::empty()
        };
        session
            .call(|c| {
                let (path, attrs) = (path.to_string(), attrs.clone());
                async move { c.session.open(path, flags, attrs).await }
            })
            .await
            .map(|handle| handle.handle)
    }

    /// Sets an open file's permission bits. Unlike the mode given to `open`, the server's umask
    /// does not apply.
    pub(crate) async fn set_mode(&self, handle: &SftpHandle, mode: u32) -> SftpResult<()> {
        let session = match self.session() {
            Ok(session) => session,
            Err(files) => {
                let handle = handle.clone();
                return on_disk(files, move |files| files.set_mode(&handle, mode)).await;
            }
        };
        let attrs = FileAttributes {
            permissions: Some(mode),
            ..FileAttributes::empty()
        };
        session
            .call(|c| {
                let (handle, attrs) = (handle.clone(), attrs.clone());
                async move { status_only(c.session.fsetstat(handle, attrs).await) }
            })
            .await
    }

    pub(crate) async fn close(&self, handle: &SftpHandle) -> SftpResult<()> {
        let session = match self.session() {
            Ok(session) => session,
            Err(files) => return files.close(handle),
        };
        session
            .call(|c| {
                let handle = handle.clone();
                async move { status_only(c.session.close(handle).await) }
            })
            .await
    }

    /// The attributes of an open file, whatever its name points to by now.
    pub(crate) async fn fstat(&self, handle: &SftpHandle) -> SftpResult<FileAttributes> {
        let session = match self.session() {
            Ok(session) => session,
            Err(files) => {
                let handle = handle.clone();
                return on_disk(files, move |files| files.fstat(&handle)).await;
            }
        };
        session
            .call(|c| {
                let handle = handle.clone();
                async move { c.session.fstat(handle).await }
            })
            .await
            .map(|attrs| attrs.attrs)
    }

    /// Bytes `start` to `end` of an open file, or `None` when the file ends sooner.
    pub(crate) async fn read_range(
        &self,
        handle: &SftpHandle,
        start: u64,
        end: u64,
    ) -> SftpResult<Option<Vec<u8>>> {
        let session = match self.session() {
            Ok(session) => session,
            Err(files) => {
                let handle = handle.clone();
                let length = (end - start) as usize;
                let bytes = on_disk(files, move |files| files.read(&handle, start, length)).await?;
                return Ok((bytes.len() == length).then_some(bytes));
            }
        };
        let mut bytes = Vec::with_capacity((end - start) as usize);
        while (bytes.len() as u64) < end - start {
            let at = start + bytes.len() as u64;
            let want = (end - at).min(CHUNK as u64) as u32;
            let read = session
                .call(|c| {
                    let handle = handle.clone();
                    async move { c.session.read(handle, at, want).await }
                })
                .await;
            match read {
                Ok(data) if data.data.is_empty() => return Ok(None),
                Ok(data) => bytes.extend_from_slice(&data.data),
                Err(err) if err.is_eof() => return Ok(None),
                Err(err) => return Err(err),
            }
        }
        Ok(Some(bytes))
    }

    /// Streams an open file from its start: chunks in order on the returned channel, ending with
    /// the channel closing at EOF or after an error. The handle is closed and `on_end` runs once
    /// the file is read through or the receiver is dropped; the channel closes before that.
    pub(crate) fn stream_reader(
        &self,
        handle: SftpHandle,
        on_end: Box<dyn FnOnce() + Send>,
    ) -> mpsc::Receiver<SftpResult<Vec<u8>>> {
        self.stream_reader_from(handle, 0, on_end)
    }

    /// [`stream_reader`](Self::stream_reader) from the byte `start` on.
    pub(crate) fn stream_reader_from(
        &self,
        handle: SftpHandle,
        start: u64,
        on_end: Box<dyn FnOnce() + Send>,
    ) -> mpsc::Receiver<SftpResult<Vec<u8>>> {
        let (tx, rx) = mpsc::channel(2);
        let fs = self.clone();
        tokio::spawn(async move {
            fs.pump_reads(&handle, start, &tx).await;
            // The reader has the whole file: closing it is a round trip nobody waits for.
            drop(tx);
            let _ = fs.close(&handle).await;
            on_end();
        });
        rx
    }

    async fn pump_reads(
        &self,
        handle: &SftpHandle,
        start: u64,
        tx: &mpsc::Sender<SftpResult<Vec<u8>>>,
    ) {
        let session = match self.session() {
            Ok(session) => session.channel(),
            Err(files) => {
                // A disk answers at once: one read after the other, in larger pieces.
                let mut at = start;
                loop {
                    let handle = handle.clone();
                    let read = tokio::select! {
                        read = on_disk(files, move |files| files.read(&handle, at, LOCAL_CHUNK)) => read,
                        () = tx.closed() => return,
                    };
                    match read {
                        Ok(bytes) if bytes.is_empty() => return,
                        Ok(bytes) => {
                            at += bytes.len() as u64;
                            if tx.send(Ok(bytes)).await.is_err() {
                                return;
                            }
                        }
                        Err(err) => {
                            let _ = tx.send(Err(err)).await;
                            return;
                        }
                    }
                }
            }
        };
        let mut in_flight: VecDeque<(u64, ReadTask)> = VecDeque::new();
        let mut next = start;
        // Ramp up like a slow start, so small files cost one request plus the EOF probe.
        let mut window = 1usize;
        let abort_all = |in_flight: &mut VecDeque<(u64, ReadTask)>| {
            for (_, task) in in_flight.drain(..) {
                task.abort();
            }
        };
        loop {
            while in_flight.len() < window {
                let (session, handle) = (session.clone(), handle.clone());
                let offset = next;
                in_flight.push_back((
                    offset,
                    tokio::spawn(async move {
                        session
                            .session
                            .read(handle, offset, CHUNK as u32)
                            .await
                            .map(|data| data.data)
                    }),
                ));
                next += CHUNK as u64;
            }
            let Some((offset, task)) = in_flight.pop_front() else {
                break;
            };
            let result = tokio::select! {
                result = task => result,
                () = tx.closed() => break,
            };
            match result {
                Ok(Ok(data)) if !data.is_empty() => {
                    let len = data.len();
                    if tx.send(Ok(data)).await.is_err() {
                        break;
                    }
                    if len < CHUNK {
                        // A short read: drop the requests beyond it and go on from the gap.
                        abort_all(&mut in_flight);
                        next = offset + len as u64;
                        window = 1;
                    } else {
                        window = (window * 2).min(READ_WINDOW);
                    }
                }
                Ok(Ok(_)) => break,
                Ok(Err(err)) => {
                    let err = SftpError::from(err);
                    if !err.is_eof() {
                        let _ = tx.send(Err(err)).await;
                    }
                    break;
                }
                Err(join) => {
                    let _ = tx.send(Err(SftpError::Other(join.to_string()))).await;
                    break;
                }
            }
        }
        abort_all(&mut in_flight);
    }

    /// Writes `body` into an open file from offset 0, keeping several writes in flight.
    /// `on_written` gets the bytes the server acknowledged so far.
    pub(crate) async fn write_from<R>(
        &self,
        handle: &SftpHandle,
        body: &mut R,
        on_written: &mut (dyn FnMut(u64) + Send),
    ) -> Result<u64, WriteError>
    where
        R: AsyncRead + Unpin + ?Sized,
    {
        self.write_from_at(handle, 0, body, on_written).await
    }

    /// Writes `body` into an open file from the byte `start` on. `on_written` gets the offset
    /// the server acknowledged up to, and the result is the offset after the last byte.
    pub(crate) async fn write_from_at<R>(
        &self,
        handle: &SftpHandle,
        start: u64,
        body: &mut R,
        on_written: &mut (dyn FnMut(u64) + Send),
    ) -> Result<u64, WriteError>
    where
        R: AsyncRead + Unpin + ?Sized,
    {
        let session = match self.session() {
            Ok(session) => session,
            Err(files) => {
                let mut offset = start;
                loop {
                    let mut chunk = vec![0u8; LOCAL_CHUNK];
                    let read = body.read(&mut chunk).await.map_err(WriteError::Body)?;
                    if read == 0 {
                        return Ok(offset);
                    }
                    chunk.truncate(read);
                    let (handle, at) = (handle.clone(), offset);
                    on_disk(files, move |files| files.write(&handle, at, &chunk))
                        .await
                        .map_err(WriteError::Sftp)?;
                    offset += read as u64;
                    on_written(offset);
                }
            }
        };
        let connection = session.connection.clone();
        let session = session.channel();
        let mut in_flight: VecDeque<JoinHandle<Result<usize, ClientError>>> = VecDeque::new();
        let mut offset = start;
        let mut acknowledged = start;
        let result: Result<u64, WriteError> = async {
            loop {
                let mut chunk = vec![0u8; CHUNK];
                let mut filled = 0;
                while filled < CHUNK {
                    let n = body
                        .read(&mut chunk[filled..])
                        .await
                        .map_err(WriteError::Body)?;
                    if n == 0 {
                        break;
                    }
                    filled += n;
                }
                if filled == 0 {
                    break;
                }
                chunk.truncate(filled);
                if in_flight.len() >= WRITE_WINDOW {
                    let task = in_flight.pop_front().expect("window is full");
                    acknowledged += await_write(task).await? as u64;
                    on_written(acknowledged);
                }
                let (session, handle) = (session.clone(), handle.clone());
                let at = offset;
                in_flight.push_back(tokio::spawn(async move {
                    session
                        .session
                        .write(handle, at, chunk)
                        .await
                        .map(|_| filled)
                }));
                offset += filled as u64;
            }
            while let Some(task) = in_flight.pop_front() {
                acknowledged += await_write(task).await? as u64;
                on_written(acknowledged);
            }
            Ok(offset)
        }
        .await;
        for task in in_flight {
            task.abort();
        }
        if let Err(WriteError::Sftp(SftpError::Lost(_))) = &result {
            connection.reset_sftp().await;
        }
        result
    }
}

async fn await_write(task: JoinHandle<Result<usize, ClientError>>) -> Result<usize, WriteError> {
    match task.await {
        Ok(result) => result.map_err(|err| WriteError::Sftp(err.into())),
        Err(join) => Err(WriteError::Sftp(SftpError::Other(join.to_string()))),
    }
}

/// Why streaming a body into a remote file stopped.
#[derive(Debug)]
pub(crate) enum WriteError {
    /// Reading the local body failed (an interrupted upload).
    Body(std::io::Error),
    Sftp(SftpError),
}

impl WriteError {
    pub(crate) fn message(&self) -> String {
        match self {
            Self::Body(err) => err.to_string(),
            Self::Sftp(err) => err.message(),
        }
    }
}
