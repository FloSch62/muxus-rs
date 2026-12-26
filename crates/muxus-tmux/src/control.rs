//! One tmux control client (port of `server/src/tmux/control.ts`).
//!
//! tmux keeps shells running on a host, grouped into sessions of windows and panes. Muxus
//! talks to it the way iTerm2 does: through a client in control mode (`tmux -C`), which
//! takes tmux commands as lines of text and answers in lines of text. Such a client is a
//! process on the host, started over an SSH exec channel or on this computer, and its
//! standard input and output are the connection.
//!
//! Every command is answered by one block, `%begin … %end` or `%begin … %error`. Between
//! blocks the server sends notifications, each one line starting with `%`: what a pane
//! printed (`%output`), and what changed.

use std::any::Any;
use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use muxus_core::js;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot, watch};

/// A future that owns everything it needs, as the callbacks of this crate return them.
pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// The two ends of a control client: what is written is its input, what is read is its
/// output.
pub struct TmuxStream {
    pub reader: Box<dyn AsyncRead + Send + Unpin>,
    pub writer: Box<dyn AsyncWrite + Send + Unpin>,
    /// Whatever has to live as long as the client does, such as the process it is or the
    /// hold on the connection that carries it. Let go of after both ends.
    pub keep: Option<Box<dyn Any + Send>>,
}

impl TmuxStream {
    pub fn new(
        reader: impl AsyncRead + Send + Unpin + 'static,
        writer: impl AsyncWrite + Send + Unpin + 'static,
    ) -> Self {
        Self {
            reader: Box::new(reader),
            writer: Box::new(writer),
            keep: None,
        }
    }

    pub fn keeping(mut self, keep: impl Any + Send) -> Self {
        self.keep = Some(Box::new(keep));
        self
    }
}

/// Why a control client could not be started: in tmux's terms already, or in the words of
/// whatever was to carry it, which the link turns into what to do about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenFailure {
    Tmux(TmuxError),
    Other(String),
}

impl From<String> for OpenFailure {
    fn from(message: String) -> Self {
        OpenFailure::Other(message)
    }
}

impl From<TmuxError> for OpenFailure {
    fn from(error: TmuxError) -> Self {
        OpenFailure::Tmux(error)
    }
}

/// Opens a control client for the given command.
pub type TmuxOpen =
    Arc<dyn Fn(Vec<String>) -> BoxFuture<Result<TmuxStream, OpenFailure>> + Send + Sync>;

/// `Command`: tmux refused a command. `Connection`: the client or the link to it failed.
/// `NotFound`: what was asked for is not there. `NotSupported`: this host's tmux cannot be
/// used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TmuxErrorCode {
    Command,
    Connection,
    NotFound,
    NotSupported,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct TmuxError {
    pub message: String,
    pub code: TmuxErrorCode,
}

impl TmuxError {
    pub fn new(message: impl Into<String>, code: TmuxErrorCode) -> Self {
        Self {
            message: message.into(),
            code,
        }
    }

    /// Whether the error is one of the given kinds (`isTmuxError`).
    pub fn is(&self, codes: &[TmuxErrorCode]) -> bool {
        codes.contains(&self.code)
    }
}

/// One argument in the words of tmux's own command parser. Inside single quotes nothing is
/// special to it: no `$VAR`, no `#` comment, no `;`. A line is one command, so a line break
/// has no place in one.
pub fn tmux_quote(value: &str) -> Result<String, TmuxError> {
    if value.contains(['\r', '\n']) {
        return Err(TmuxError::new(
            "A tmux argument cannot hold a line break.",
            TmuxErrorCode::Command,
        ));
    }
    let plain = !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_+=:,./-".contains(&byte));
    if plain {
        return Ok(value.to_owned());
    }
    Ok(format!("'{}'", value.replace('\'', r"'\''")))
}

/// A command as one line: its words, each quoted where it needs to be.
pub fn tmux_command<S: AsRef<str>>(words: &[S]) -> Result<String, TmuxError> {
    let quoted: Result<Vec<String>, TmuxError> =
        words.iter().map(|word| tmux_quote(word.as_ref())).collect();
    Ok(quoted?.join(" "))
}

const BACKSLASH: u8 = 0x5c;

fn octal(byte: Option<&u8>) -> Option<u8> {
    byte.copied()
        .filter(|byte| (0x30..=0x37).contains(byte))
        .map(|byte| byte - 0x30)
}

/// What a pane printed, from how a notification carries it: bytes below a space and the
/// backslash travel as `\ooo`, everything else as it is.
pub fn unescape_output(data: &[u8]) -> Vec<u8> {
    let Some(first) = data.iter().position(|byte| *byte == BACKSLASH) else {
        return data.to_vec();
    };
    let mut out = Vec::with_capacity(data.len());
    out.extend_from_slice(&data[..first]);
    let mut index = first;
    while index < data.len() {
        let digits = (
            octal(data.get(index + 1)),
            octal(data.get(index + 2)),
            octal(data.get(index + 3)),
        );
        match digits {
            (Some(one), Some(two), Some(three)) if data[index] == BACKSLASH => {
                // Three octal digits hold nine bits; the byte is the low eight.
                let value = (u16::from(one) << 6) | (u16::from(two) << 3) | u16::from(three);
                out.push((value & 0xff) as u8);
                index += 4;
            }
            _ => {
                out.push(data[index]);
                index += 1;
            }
        }
    }
    out
}

/// Who hears what a control client reads. Called from the task that reads the client, one
/// line after another, so what is told arrives in the order tmux sent it.
pub trait TmuxControlHandlers: Send + Sync + 'static {
    /// A pane of the attached session printed something. `pane` is tmux's id, such as `%7`.
    fn output(&self, pane: &str, data: Vec<u8>);
    /// Any other notification: its name without the `%`, and the rest of its line.
    fn notification(&self, name: &str, rest: &str);
    /// The client is gone. `exited`: tmux ended it and said so, with `reason` where it gave
    /// one; otherwise the stream to it broke off.
    fn closed(&self, exited: bool, reason: Option<&str>);
}

/// No line of a client comes near this; a longer one is a stream that is not tmux's.
const MAX_LINE_BYTES: usize = 64 * 1024 * 1024;
const NEWLINE: u8 = 0x0a;
const PERCENT: u8 = 0x25;
const SPACE: u8 = 0x20;
/// How long a client that was let go of has to exit before its stream is dropped.
const RELEASE: Duration = Duration::from_secs(1);

/// The answers to the commands of one line: the lines each printed.
pub type Blocks = Vec<Vec<String>>;
/// Runs the moment the last answer of a line has been read, before any line after it.
pub type Answered = Box<dyn FnOnce(&[Vec<String>]) + Send>;

struct Waiting {
    blocks: usize,
    got: Blocks,
    answered: Option<Answered>,
    reply: oneshot::Sender<Result<Blocks, TmuxError>>,
}

enum Write {
    Line(Vec<u8>),
    /// The last thing written, then the end of the client's input.
    End(Option<Vec<u8>>),
}

/// The block being read: the words of its `%begin`, which its end repeats.
struct Block {
    guard: Vec<u8>,
    lines: Vec<String>,
    own: bool,
}

#[derive(Default)]
struct Reading {
    /// Bytes of a line whose end has not arrived.
    partial: Vec<u8>,
    block: Option<Block>,
}

struct State {
    greeted: bool,
    ended: bool,
    released: bool,
    waiting: VecDeque<Waiting>,
    writer: mpsc::UnboundedSender<Write>,
    paused: u32,
}

struct Shared {
    state: Mutex<State>,
    handlers: Arc<dyn TmuxControlHandlers>,
    /// Settles when the client has attached, or says why it could not.
    ready: watch::Sender<Option<Result<(), TmuxError>>>,
    /// How many asked the reading to stop.
    pausing: watch::Sender<u32>,
    /// Set when the client has ended: the reading stops, whatever it waits for.
    ending: watch::Sender<bool>,
}

/// One control client. Commands go out as they are asked for and are answered in the order
/// they were sent, so nothing waits for the answer before it.
#[derive(Clone)]
pub struct TmuxControl {
    shared: Arc<Shared>,
}

impl TmuxControl {
    /// Takes over a client that was just started. Reads it on the runtime this is called on.
    pub fn new(stream: TmuxStream, handlers: Arc<dyn TmuxControlHandlers>) -> Self {
        Self::on(&Handle::current(), stream, handlers)
    }

    pub fn on(
        runtime: &Handle,
        stream: TmuxStream,
        handlers: Arc<dyn TmuxControlHandlers>,
    ) -> Self {
        let (writer, written) = mpsc::unbounded_channel();
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                greeted: false,
                ended: false,
                released: false,
                waiting: VecDeque::new(),
                writer,
                paused: 0,
            }),
            handlers,
            ready: watch::Sender::new(None),
            pausing: watch::Sender::new(0),
            ending: watch::Sender::new(false),
        });
        let TmuxStream {
            reader,
            writer,
            keep,
        } = stream;
        // The reading ends first and takes the writing with it: both ends of the stream
        // are dropped together, as a stream that is destroyed is.
        let (dropped, drop_writer) = oneshot::channel::<()>();
        runtime.spawn(write_loop(
            Arc::clone(&shared),
            writer,
            written,
            drop_writer,
        ));
        runtime.spawn(read_loop(Arc::clone(&shared), reader, keep, dropped));
        Self { shared }
    }

    /// Settles when the client has attached, or says why it could not.
    pub async fn ready(&self) -> Result<(), TmuxError> {
        let mut ready = self.shared.ready.subscribe();
        let settled = ready.wait_for(|settled| settled.is_some()).await;
        match settled {
            Ok(settled) => (*settled).clone().unwrap_or(Ok(())),
            Err(_) => Err(ended(None)),
        }
    }

    pub fn is_closed(&self) -> bool {
        self.shared.state().ended
    }

    /// Run one command; its answer is the lines it printed.
    pub fn command(&self, line: String) -> BoxFuture<Result<Vec<String>, TmuxError>> {
        let answer = self.commands(vec![line], None);
        Box::pin(async move { Ok(answer.await?.into_iter().next().unwrap_or_default()) })
    }

    /// Run several commands as one line, so that tmux runs them without anything happening
    /// in between: a pane printing, or another client's command. Each is answered by a
    /// block of its own. When one fails the ones after it are not run, and none of the
    /// answers is returned.
    ///
    /// `answered` runs the moment the last answer has been read, before any line after it:
    /// what a pane prints from there on came after the commands.
    ///
    /// The line is written when this is called, not when the answer is first waited for.
    pub fn commands(
        &self,
        lines: Vec<String>,
        answered: Option<Answered>,
    ) -> BoxFuture<Result<Blocks, TmuxError>> {
        if lines.is_empty() {
            return Box::pin(async { Ok(Vec::new()) });
        }
        let (reply, answer) = oneshot::channel();
        {
            let mut state = self.shared.state();
            if state.ended {
                return Box::pin(async {
                    Err(TmuxError::new(
                        "The tmux client is not connected.",
                        TmuxErrorCode::Connection,
                    ))
                });
            }
            // Queued and written under one lock: the answers come in the order of the lines.
            state.waiting.push_back(Waiting {
                blocks: lines.len(),
                got: Vec::new(),
                answered,
                reply,
            });
            let line = format!("{}\n", lines.join(" ; "));
            // A writer that is gone has said so by ending the client.
            let _ = state.writer.send(Write::Line(line.into_bytes()));
        }
        Box::pin(async move { answer.await.unwrap_or_else(|_| Err(ended(None))) })
    }

    /// Stop reading, so the client holds back what the panes print. Nested: one `resume`
    /// per `pause`.
    pub fn pause(&self) {
        let mut state = self.shared.state();
        state.paused += 1;
        self.shared.pausing.send_replace(state.paused);
    }

    pub fn resume(&self) {
        let mut state = self.shared.state();
        if state.paused == 0 {
            return;
        }
        state.paused -= 1;
        self.shared.pausing.send_replace(state.paused);
    }

    /// Detach. The session and everything in it keep running.
    pub fn close(&self) {
        {
            let mut state = self.shared.state();
            if state.ended {
                return;
            }
            // An empty line is how a control client is told to detach.
            release(&mut state, Some(b"\n".to_vec()));
        }
        self.shared.finish(None, false);
    }
}

/// Let go of the stream, so that the client at its other end exits and a channel that
/// carried it is the host's to give out again.
fn release(state: &mut State, last: Option<Vec<u8>>) {
    if state.released {
        return;
    }
    state.released = true;
    let _ = state.writer.send(Write::End(last));
}

fn ended(reason: Option<&str>) -> TmuxError {
    TmuxError::new(
        match reason {
            Some(reason) => format!("The tmux client ended: {reason}."),
            None => "The tmux client ended.".to_owned(),
        },
        TmuxErrorCode::Connection,
    )
}

fn latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| char::from(*byte)).collect()
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn is_ended(&self) -> bool {
        self.state().ended
    }

    /// What arrived, line by line. Returns false when a line too long to be tmux's ended
    /// the client.
    fn read(&self, reading: &mut Reading, chunk: &[u8]) -> bool {
        let mut start = 0;
        loop {
            if self.is_ended() {
                return true;
            }
            let Some(end) = chunk[start..].iter().position(|byte| *byte == NEWLINE) else {
                break;
            };
            let end = start + end;
            if reading.partial.is_empty() {
                self.line(reading, &chunk[start..end]);
            } else {
                let mut line = std::mem::take(&mut reading.partial);
                line.extend_from_slice(&chunk[start..end]);
                self.line(reading, &line);
            }
            start = end + 1;
        }
        if start >= chunk.len() {
            return true;
        }
        reading.partial.extend_from_slice(&chunk[start..]);
        if reading.partial.len() > MAX_LINE_BYTES {
            self.finish(Some("tmux sent something Muxus cannot read."), false);
            return false;
        }
        true
    }

    fn line(&self, reading: &mut Reading, line: &[u8]) {
        if let Some(block) = &mut reading.block {
            // A block ends with the very words it began with. What a pane shows may hold a
            // line that looks like an end; it would have to guess those words.
            let ends = if line.starts_with(b"%end ") {
                5
            } else if line.starts_with(b"%error ") {
                7
            } else {
                0
            };
            if ends > 0 && line[ends..] == block.guard[..] {
                if let Some(block) = reading.block.take() {
                    self.answered(block, ends == 7);
                }
                return;
            }
            block.lines.push(String::from_utf8_lossy(line).into_owned());
            return;
        }
        if line.first() != Some(&PERCENT) {
            return;
        }
        let space = line.iter().position(|byte| *byte == SPACE);
        let name = &line[1..space.unwrap_or(line.len())];
        let rest = space.map_or(&[][..], |space| &line[space + 1..]);
        match name {
            b"begin" => {
                reading.block = Some(Block {
                    guard: rest.to_vec(),
                    lines: Vec::new(),
                    // The last word says whether the command came from this client.
                    own: rest.ends_with(b" 1"),
                });
            }
            b"output" => {
                let Some(cut) = rest.iter().position(|byte| *byte == SPACE) else {
                    return;
                };
                self.handlers
                    .output(&latin1(&rest[..cut]), unescape_output(&rest[cut + 1..]));
            }
            b"extended-output" => {
                // `%7 1234 … : data`: the pane, how long the data was held back, and room
                // for more.
                let cut = rest.iter().position(|byte| *byte == SPACE);
                let colon = find(rest, b" : ");
                let (Some(cut), Some(colon)) = (cut, colon) else {
                    return;
                };
                self.handlers
                    .output(&latin1(&rest[..cut]), unescape_output(&rest[colon + 3..]));
            }
            b"exit" => {
                let said = String::from_utf8_lossy(rest);
                let reason = js::js_trim(&said);
                self.finish((!reason.is_empty()).then_some(reason), true);
            }
            _ => self
                .handlers
                .notification(&latin1(name), &String::from_utf8_lossy(rest)),
        }
    }

    fn answered(&self, block: Block, failed: bool) {
        let done = {
            let mut state = self.state();
            if !state.greeted {
                // The first block answers the command the client was started with.
                state.greeted = true;
                let attached = if failed {
                    let said = block.lines.join(" ");
                    let said = js::js_trim(&said);
                    let lower = said.to_lowercase();
                    let missing = ["no sessions", "can't find session", "no server"]
                        .iter()
                        .any(|what| lower.contains(what));
                    Err(TmuxError::new(
                        if said.is_empty() {
                            "tmux refused to attach."
                        } else {
                            said
                        },
                        if missing {
                            TmuxErrorCode::NotFound
                        } else {
                            TmuxErrorCode::Command
                        },
                    ))
                } else {
                    Ok(())
                };
                self.ready.send_replace(Some(attached));
                return;
            }
            if !block.own {
                return;
            }
            let Some(waiting) = state.waiting.front_mut() else {
                return;
            };
            if failed {
                let said = block.lines.join("\n");
                let said = js::js_trim(&said);
                let lower = said.to_lowercase();
                let missing = ["can't find pane", "can't find window", "can't find session"]
                    .iter()
                    .any(|what| lower.contains(what));
                let error = TmuxError::new(
                    if said.is_empty() {
                        "tmux refused."
                    } else {
                        said
                    },
                    if missing {
                        TmuxErrorCode::NotFound
                    } else {
                        TmuxErrorCode::Command
                    },
                );
                state
                    .waiting
                    .pop_front()
                    .map(|waiting| (waiting, Err(error)))
            } else {
                waiting.got.push(block.lines);
                if waiting.got.len() < waiting.blocks {
                    return;
                }
                state.waiting.pop_front().map(|mut waiting| {
                    let got = std::mem::take(&mut waiting.got);
                    (waiting, Ok(got))
                })
            }
        };
        // Told without the lock held: what hears the answer may send the next command.
        let Some((waiting, answer)) = done else {
            return;
        };
        if let (Some(answered), Ok(got)) = (waiting.answered, &answer) {
            answered(got);
        }
        let _ = waiting.reply.send(answer);
    }

    fn finish(&self, reason: Option<&str>, exited: bool) {
        let waiting = {
            let mut state = self.state();
            if state.ended {
                return;
            }
            state.ended = true;
            if !state.greeted {
                state.greeted = true;
                self.ready.send_replace(Some(Err(ended(reason))));
            }
            release(&mut state, None);
            std::mem::take(&mut state.waiting)
        };
        let error = ended(reason);
        for waiting in waiting {
            let _ = waiting.reply.send(Err(error.clone()));
        }
        self.ending.send_replace(true);
        self.handlers.closed(exited, reason);
    }
}

async fn write_loop(
    shared: Arc<Shared>,
    mut writer: Box<dyn AsyncWrite + Send + Unpin>,
    mut written: mpsc::UnboundedReceiver<Write>,
    dropped: oneshot::Receiver<()>,
) {
    while let Some(write) = written.recv().await {
        match write {
            Write::Line(line) => {
                let wrote = async {
                    writer.write_all(&line).await?;
                    writer.flush().await
                };
                if let Err(error) = wrote.await {
                    shared.finish(Some(&error.to_string()), false);
                }
            }
            Write::End(last) => {
                if let Some(last) = last {
                    let _ = writer.write_all(&last).await;
                    let _ = writer.flush().await;
                }
                let _ = writer.shutdown().await;
                break;
            }
        }
    }
    // Held until the reading lets go: the two ends are one stream to whatever carries them.
    let _ = dropped.await;
}

async fn read_loop(
    shared: Arc<Shared>,
    mut reader: Box<dyn AsyncRead + Send + Unpin>,
    keep: Option<Box<dyn Any + Send>>,
    dropped: oneshot::Sender<()>,
) {
    let mut reading = Reading::default();
    let mut buffer = vec![0u8; 64 * 1024];
    let mut pausing = shared.pausing.subscribe();
    let mut ending = shared.ending.subscribe();
    let mut destroy = false;
    loop {
        if *ending.borrow() {
            break;
        }
        if *pausing.borrow_and_update() > 0 {
            tokio::select! {
                _ = pausing.changed() => {}
                _ = ending.changed() => {}
            }
            continue;
        }
        // In this order: what is there to read stays unread once somebody said to hold it
        // back, or the client has ended.
        let read = tokio::select! {
            biased;
            _ = ending.changed() => continue,
            _ = pausing.changed() => continue,
            read = reader.read(&mut buffer) => read,
        };
        match read {
            Ok(0) => {
                shared.finish(None, false);
                destroy = true;
                break;
            }
            Ok(count) => {
                if !shared.read(&mut reading, &buffer[..count]) {
                    destroy = true;
                    break;
                }
            }
            Err(error) => {
                shared.finish(Some(&error.to_string()), false);
                destroy = true;
                break;
            }
        }
    }
    drop(reading);
    if !destroy {
        // The client was told to go. What it still sends is read and dropped, so that it is
        // not left waiting on a full pipe, until it has gone or has had its time.
        let _ = tokio::time::timeout(RELEASE, async {
            loop {
                match reader.read(&mut buffer).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        })
        .await;
    }
    drop(reader);
    drop(dropped);
    drop(keep);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_what_tmux_would_read_as_more_than_a_word() {
        assert_eq!(tmux_quote("%7").expect("quoted"), "'%7'");
        assert_eq!(tmux_quote("deploy").expect("quoted"), "deploy");
        assert_eq!(tmux_quote("").expect("quoted"), "''");
        assert_eq!(tmux_quote("it's").expect("quoted"), r"'it'\''s'");
        assert_eq!(
            tmux_command(&["rename-session", "-t", "$1", "--", "a b; #x $HOME"]).expect("a line"),
            "rename-session -t '$1' -- 'a b; #x $HOME'"
        );
        let refused = tmux_quote("a\nb").expect_err("a line break");
        assert_eq!(refused.code, TmuxErrorCode::Command);
        assert_eq!(refused.message, "A tmux argument cannot hold a line break.");
    }

    #[test]
    fn reads_what_a_pane_printed_from_how_a_notification_carries_it() {
        assert_eq!(unescape_output(b"plain"), b"plain");
        assert_eq!(unescape_output(br"a\033[1mb\015\012"), b"a\x1b[1mb\r\n");
        assert_eq!(unescape_output(br"back\134slash"), br"back\slash");
        // A backslash that starts no octal number is one.
        assert_eq!(unescape_output(br"a\9b\12"), br"a\9b\12");
    }
}
