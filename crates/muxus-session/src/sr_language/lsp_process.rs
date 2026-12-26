//! A language server on stdin/stdout: JSON-RPC with Content-Length framing
//! (`server/src/sr-language/lsp-process.ts`). Requests the server sends itself (a refresh, a
//! configuration question) are answered with null; they and its notifications go to the
//! notification handler.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::sync::{Notify, mpsc, oneshot, watch};

use super::SrError;

/// How a language server program is started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspCommand {
    pub command: PathBuf,
    pub args: Vec<String>,
    /// The program's whole environment; this process's when `None`.
    pub env: Option<Vec<(OsString, OsString)>>,
}

/// How long a request may take.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// The last of what the program wrote to stderr that is kept, in characters.
const STDERR_TAIL: usize = 4000;
/// After the program ended, how long what it still had in its pipes is waited for.
const DRAIN: Duration = Duration::from_secs(1);

/// Receives a notification, or a request of the server's own: its method and parameters.
pub type OnNotification = Box<dyn Fn(&str, Value) + Send + Sync>;
/// Receives the end of the program: its exit code, or the signal that ended it, and the last
/// of what it wrote to stderr. A program that could not be started ends with neither and the
/// reason.
pub type OnExit = Box<dyn FnOnce(Option<i32>, Option<String>, String) + Send>;

type Answer = Result<Value, SrError>;

struct Inner {
    pid: Option<u32>,
    exited: AtomicBool,
    next_id: AtomicU64,
    pending: Mutex<HashMap<u64, oneshot::Sender<Answer>>>,
    outgoing: mpsc::UnboundedSender<Vec<u8>>,
    kill: Notify,
    /// True once the exit handler has run.
    finished: watch::Sender<bool>,
}

/// A running language server. Clones are the same program.
#[derive(Clone)]
pub struct LspProcess {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for LspProcess {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LspProcess")
            .field("pid", &self.inner.pid)
            .field("alive", &self.alive())
            .finish()
    }
}

impl Inner {
    fn pending(&self) -> std::sync::MutexGuard<'_, HashMap<u64, oneshot::Sender<Answer>>> {
        self.pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn finish(&self, code: Option<i32>, signal: Option<String>, stderr: String, on_exit: OnExit) {
        if self.exited.swap(true, Ordering::SeqCst) {
            return;
        }
        let pending = std::mem::take(&mut *self.pending());
        // The exit is known before the requests it broke off fail, as the TypeScript's
        // rejections reach their awaits only after its exit handler has run.
        on_exit(code, signal, stderr);
        for (_, answer) in pending {
            let _ = answer.send(Err(SrError::new("The language server stopped.")));
        }
        self.finished.send_replace(true);
    }

    fn write(&self, message: Value) {
        if self.exited.load(Ordering::SeqCst) {
            return;
        }
        let Ok(body) = serde_json::to_vec(&message) else {
            return;
        };
        let mut frame = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
        frame.extend_from_slice(&body);
        // A write after the program died is reported by the exit, not here.
        let _ = self.outgoing.send(frame);
    }

    fn dispatch(&self, message: Value, on_notification: &OnNotification) {
        if let Some(method) = message.get("method").and_then(Value::as_str)
            && !method.is_empty()
        {
            if let Some(id) = message.get("id") {
                self.write(json!({ "jsonrpc": "2.0", "id": id, "result": null }));
            }
            let params = message.get("params").cloned().unwrap_or(Value::Null);
            on_notification(method, params);
            return;
        }
        let Some(id) = message.get("id").and_then(request_id) else {
            return;
        };
        let Some(answer) = self.pending().remove(&id) else {
            return;
        };
        let result = match message.get("error").filter(|error| !error.is_null()) {
            Some(error) => Err(SrError::new(
                error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("The language server refused the request."),
            )),
            None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
        };
        let _ = answer.send(result);
    }
}

/// The id of an answer: a number, as the requests here are numbered.
fn request_id(id: &Value) -> Option<u64> {
    id.as_u64().or_else(|| {
        let number = id.as_f64()?;
        (number >= 0.0 && number.fract() == 0.0).then_some(number as u64)
    })
}

static CONTENT_LENGTH: LazyLock<regex::bytes::Regex> = LazyLock::new(|| {
    regex::bytes::Regex::new(r"(?i)content-length:\s*([0-9]+)").expect("a valid pattern")
});

/// The messages whole in `input`, taken from its front. What is not a frame is dropped up to
/// the next header end; a body that is not JSON is skipped.
pub(crate) fn take_messages(input: &mut Vec<u8>) -> Vec<Value> {
    let mut messages = Vec::new();
    let mut start = 0;
    loop {
        let rest = &input[start..];
        let Some(header_end) = rest.windows(4).position(|window| window == b"\r\n\r\n") else {
            break;
        };
        let length = CONTENT_LENGTH
            .captures(&rest[..header_end])
            .and_then(|found| std::str::from_utf8(&found[1]).ok()?.parse::<usize>().ok());
        let Some(length) = length else {
            // Not a frame: drop the header and look for the next one.
            start += header_end + 4;
            continue;
        };
        let body_start = header_end + 4;
        let Some(body_end) = body_start
            .checked_add(length)
            .filter(|end| *end <= rest.len())
        else {
            break;
        };
        if let Ok(message) = serde_json::from_slice(&rest[body_start..body_end]) {
            messages.push(message);
        }
        start += body_end;
    }
    input.drain(..start);
    messages
}

/// The last `STDERR_TAIL` characters of what was written to stderr.
fn stderr_tail(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let skip = text.chars().count().saturating_sub(STDERR_TAIL);
    text.chars().skip(skip).collect()
}

/// How a program ended: its exit code, or the name of the signal that killed it.
fn ending(status: std::process::ExitStatus) -> (Option<i32>, Option<String>) {
    if let Some(code) = status.code() {
        return (Some(code), None);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt as _;
        if let Some(signal) = status.signal() {
            return (None, Some(signal_name(signal)));
        }
    }
    (None, None)
}

/// A signal as Node names it (`SIGKILL`).
#[cfg(unix)]
fn signal_name(signal: i32) -> String {
    let name = match signal {
        libc::SIGHUP => "SIGHUP",
        libc::SIGINT => "SIGINT",
        libc::SIGQUIT => "SIGQUIT",
        libc::SIGILL => "SIGILL",
        libc::SIGTRAP => "SIGTRAP",
        libc::SIGABRT => "SIGABRT",
        libc::SIGBUS => "SIGBUS",
        libc::SIGFPE => "SIGFPE",
        libc::SIGKILL => "SIGKILL",
        libc::SIGUSR1 => "SIGUSR1",
        libc::SIGSEGV => "SIGSEGV",
        libc::SIGUSR2 => "SIGUSR2",
        libc::SIGPIPE => "SIGPIPE",
        libc::SIGALRM => "SIGALRM",
        libc::SIGTERM => "SIGTERM",
        libc::SIGXCPU => "SIGXCPU",
        libc::SIGXFSZ => "SIGXFSZ",
        libc::SIGSYS => "SIGSYS",
        other => return format!("signal {other}"),
    };
    name.to_string()
}

impl LspProcess {
    /// Start `command` with its tasks on `runtime`. A program that cannot be started is reported
    /// to `on_exit` like one that ended, a moment later, as Node reports it.
    pub fn spawn(
        runtime: &tokio::runtime::Handle,
        command: &LspCommand,
        on_notification: OnNotification,
        on_exit: OnExit,
    ) -> Self {
        let mut program = tokio::process::Command::new(&command.command);
        program
            .args(&command.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // The program never outlives the backend's runtime.
            .kill_on_drop(true);
        if let Some(env) = &command.env {
            program
                .env_clear()
                .envs(env.iter().map(|(key, value)| (key, value)));
        }
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            program.creation_flags(CREATE_NO_WINDOW);
        }
        // Starting a child needs the runtime's reactor, also from a thread outside it.
        let _context = runtime.enter();
        let spawned = program.spawn();
        let (outgoing, mut to_write) = mpsc::unbounded_channel::<Vec<u8>>();
        let inner = Arc::new(Inner {
            pid: spawned.as_ref().ok().and_then(|child| child.id()),
            exited: AtomicBool::new(false),
            next_id: AtomicU64::new(1),
            pending: Mutex::new(HashMap::new()),
            outgoing,
            kill: Notify::new(),
            finished: watch::channel(false).0,
        });
        let mut child = match spawned {
            Ok(child) => child,
            Err(error) => {
                let failed = inner.clone();
                runtime.spawn(async move {
                    failed.finish(None, None, error.to_string(), on_exit);
                });
                return Self { inner };
            }
        };

        if let Some(mut stdin) = child.stdin.take() {
            runtime.spawn(async move {
                while let Some(frame) = to_write.recv().await {
                    if stdin.write_all(&frame).await.is_err() {
                        break;
                    }
                }
            });
        }
        let reading = child.stdout.take().map(|mut stdout| {
            let inner = inner.clone();
            runtime.spawn(async move {
                let mut input = Vec::new();
                let mut chunk = vec![0u8; 64 * 1024];
                loop {
                    match stdout.read(&mut chunk).await {
                        Ok(0) | Err(_) => break,
                        Ok(read) => {
                            input.extend_from_slice(&chunk[..read]);
                            for message in take_messages(&mut input) {
                                inner.dispatch(message, &on_notification);
                            }
                        }
                    }
                }
            })
        });
        let complaining = child.stderr.take().map(|mut stderr| {
            runtime.spawn(async move {
                let mut tail = Vec::new();
                let mut chunk = vec![0u8; 8 * 1024];
                loop {
                    match stderr.read(&mut chunk).await {
                        Ok(0) | Err(_) => break,
                        Ok(read) => {
                            tail.extend_from_slice(&chunk[..read]);
                            // A character is at most four bytes.
                            if tail.len() > STDERR_TAIL * 8 {
                                tail.drain(..tail.len() - STDERR_TAIL * 4);
                            }
                        }
                    }
                }
                tail
            })
        });
        let waiting = inner.clone();
        runtime.spawn(async move {
            let ended = tokio::select! {
                status = child.wait() => Some(status),
                () = waiting.kill.notified() => None,
            };
            let status = match ended {
                Some(status) => status,
                None => {
                    let _ = child.start_kill();
                    child.wait().await
                }
            };
            // What the program wrote before it ended is read first: its last notifications
            // come before its exit, and the reason it gives on stderr is whole.
            if let Some(reading) = reading {
                let _ = tokio::time::timeout(DRAIN, reading).await;
            }
            let stderr = match complaining {
                Some(complaining) => match tokio::time::timeout(DRAIN, complaining).await {
                    Ok(Ok(tail)) => stderr_tail(&tail),
                    _ => String::new(),
                },
                None => String::new(),
            };
            match status {
                Ok(status) => {
                    let (code, signal) = ending(status);
                    waiting.finish(code, signal, stderr, on_exit);
                }
                Err(error) => waiting.finish(None, None, error.to_string(), on_exit),
            }
        });
        Self { inner }
    }

    pub fn pid(&self) -> Option<u32> {
        self.inner.pid
    }

    pub fn alive(&self) -> bool {
        !self.inner.exited.load(Ordering::SeqCst)
    }

    /// Ask the server and wait for its answer, `timeout` at most.
    pub async fn request(&self, method: &str, params: Value, timeout: Duration) -> Answer {
        let id = self.inner.next_id.fetch_add(1, Ordering::SeqCst);
        let (answer, answered) = oneshot::channel();
        {
            let mut pending = self.inner.pending();
            if !self.alive() {
                return Err(SrError::new("The language server is not running."));
            }
            pending.insert(id, answer);
        }
        self.inner
            .write(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        match tokio::time::timeout(timeout, answered).await {
            Ok(Ok(answer)) => answer,
            Ok(Err(_)) => Err(SrError::new("The language server stopped.")),
            Err(_) => {
                self.inner.pending().remove(&id);
                Err(SrError::new(format!(
                    "The language server did not answer {method}."
                )))
            }
        }
    }

    pub fn notify(&self, method: &str, params: Value) {
        self.inner
            .write(json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    /// Ask it to stop, then make sure it does. Returns once its exit has been reported.
    pub async fn stop(&self, grace: Duration) {
        if !self.alive() {
            return;
        }
        let mut finished = self.inner.finished.subscribe();
        if self.request("shutdown", Value::Null, grace).await.is_ok() {
            self.notify("exit", Value::Null);
        }
        // Killed when it does not go by itself.
        if tokio::time::timeout(grace, finished.wait_for(|done| *done))
            .await
            .is_err()
        {
            self.kill();
            let _ = finished.wait_for(|done| *done).await;
        }
    }

    pub fn kill(&self) {
        if self.alive() {
            self.inner.kill.notify_one();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(body: &str) -> Vec<u8> {
        format!("Content-Length: {}\r\n\r\n{body}", body.len()).into_bytes()
    }

    #[test]
    fn reads_frames_that_arrive_in_any_pieces() {
        let mut stream = frame(r#"{"id":1,"result":null}"#);
        stream.extend(frame(r#"{"method":"a","params":{"uri":"é"}}"#));
        let mut input = Vec::new();
        let mut messages = Vec::new();
        for piece in stream.chunks(5) {
            input.extend_from_slice(piece);
            messages.extend(take_messages(&mut input));
        }
        assert_eq!(
            messages,
            [
                json!({ "id": 1, "result": null }),
                json!({ "method": "a", "params": { "uri": "é" } })
            ]
        );
        assert!(input.is_empty());
    }

    #[test]
    fn skips_what_is_not_a_frame_and_bodies_that_are_not_json() {
        // What a program prints before it speaks the protocol, a header of any case with
        // others beside it, and a body that is not JSON.
        let mut input = b"\nrunning 1 test\n".to_vec();
        input.extend(b"content-type: x\r\nCONTENT-LENGTH:   8\r\n\r\n{\"id\":2}");
        input.extend(b"Hello: world\r\n\r\n");
        input.extend(frame("not json"));
        input.extend(frame(r#"{"id":3}"#));
        input.extend(b"Content-Length: 50\r\n\r\n{\"id\":");
        assert_eq!(
            take_messages(&mut input),
            [json!({ "id": 2 }), json!({ "id": 3 })]
        );
        // The frame that is not whole yet stays.
        assert_eq!(input, b"Content-Length: 50\r\n\r\n{\"id\":");
    }

    #[test]
    fn keeps_the_end_of_stderr() {
        let long = "é".repeat(STDERR_TAIL + 10);
        assert_eq!(stderr_tail(long.as_bytes()).chars().count(), STDERR_TAIL);
        assert_eq!(stderr_tail(b"panic: boom\n"), "panic: boom\n");
    }

    #[cfg(unix)]
    #[test]
    fn names_signals_as_node_does() {
        assert_eq!(signal_name(libc::SIGKILL), "SIGKILL");
        assert_eq!(signal_name(libc::SIGSEGV), "SIGSEGV");
    }

    #[test]
    fn numbers_answers_as_requests_are_numbered() {
        assert_eq!(request_id(&json!(7)), Some(7));
        assert_eq!(request_id(&json!(7.0)), Some(7));
        assert_eq!(request_id(&json!("7")), None);
        assert_eq!(request_id(&json!(-1)), None);
    }
}
