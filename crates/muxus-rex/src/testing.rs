//! A Rex server in miniature for tests (the fake of upstream's `tests/unit/server/rex-fake.ts`):
//! the control and data protocols as the real server speaks them, over a Unix socket in a
//! temporary directory, with terminals whose screens are whatever a test writes into them.
//!
//! A test starts one with [`FakeRex::start`], arranges sessions with [`FakeRex::add_block`] and
//! [`FakeRex::add_session`], reaches it through [`FakeRex::dial`] (or its
//! [`FakeRex::socket_path`]) and reads back what the server was asked ([`FakeRex::calls`],
//! [`FakeBlock::written`] and the like). [`FakeRex::stop`] closes every connection and
//! removes the directory; a server nobody stops goes away with the runtime it was started on.
//!
//! Sessions and terminals are handles: a clone names the same one, and a terminal the server
//! closed can still be read. The closures given to `read` and `edit` must not call back into
//! the fake.

#![cfg(unix)]

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::future::Future;
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use base64::Engine;
use futures_util::future::BoxFuture;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Map, Value, json};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::{JoinHandle, JoinSet};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::{HeaderValue, StatusCode};
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

use crate::protocol::{
    DATA_HELLO, DATA_REJECT, DATA_TOKEN_BYTES, DATA_WELCOME, DATA_WELCOME_BYTES, REX_API_REVISION,
    REX_CONTROL_PATH, REX_CONTROL_PROTOCOL, REX_DATA_PATH, REX_DATA_PROTOCOL, REX_SHELL_FLAVOR,
    REX_TERMINAL, RexDial,
};
use crate::server::local_rex_dial;
pub use crate::snapshot::snapshot_bytes;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Sixty-four bits nobody can guess, without a generator of random numbers among the
/// crate's dependencies: the standard library keys every new hasher differently.
fn random() -> u64 {
    std::collections::hash_map::RandomState::new()
        .build_hasher()
        .finish()
}

/// An id in the form the server gives them.
fn uuid() -> String {
    let (high, low) = (random(), random());
    format!(
        "{:08x}-{:04x}-4{:03x}-{:04x}-{:012x}",
        high >> 32,
        (high >> 16) & 0xffff,
        high & 0xfff,
        0x8000 | ((low >> 48) & 0x3fff),
        low & 0xffff_ffff_ffff
    )
}

/// The last eight characters of an id, which the server names what nobody named by.
fn id_tail(id: &str) -> &str {
    let start = id.char_indices().rev().nth(7).map_or(0, |(index, _)| index);
    &id[start..]
}

/// What the server calls a window nobody named: `Window` and the end of its id.
fn default_window_label(id: &str) -> String {
    format!("Window {}", id_tail(id))
}

/// The end of a page of at most `end` bytes that, like the server's, never splits a character.
fn whole_characters(all: &[u8], end: usize) -> usize {
    let mut cut = all.len().min(end);
    while cut > 0 && cut < all.len() && (all[cut] & 0xc0) == 0x80 {
        cut -= 1;
    }
    cut
}

/// The blocks of a window in a row: the layout the server gives a window nobody arranged.
fn side_by_side(blocks: &[FakeBlock]) -> Option<Value> {
    let (first, rest) = blocks.split_first()?;
    let Some(after) = side_by_side(rest) else {
        return Some(json!({ "block_id": first.id() }));
    };
    Some(json!({
        "split": {
            "direction": "horizontal",
            "ratio": 0.5,
            "before": { "block_id": first.id() },
            "after": after,
        }
    }))
}

/// One of the server's own messages as it stands in a terminal's stream.
fn marked(nonce: u64, message: &Value) -> Vec<u8> {
    format!("\x1b_rex1;{nonce};{message}\x1b\\").into_bytes()
}

fn close_message(code: u16, reason: &str) -> Message {
    Message::Close(Some(CloseFrame {
        code: CloseCode::from(code),
        reason: reason.into(),
    }))
}

/// A string field of a request, or what JavaScript prints for one that is missing.
fn text<'a>(payload: &'a Value, key: &str) -> &'a str {
    payload
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("undefined")
}

// --- Terminals and sessions -------------------------------------------------

/// What a test arranges of a terminal and reads back from it.
#[derive(Debug, Clone, PartialEq)]
pub struct FakeBlockState {
    pub label: String,
    /// What `format vt` answers with.
    pub screen: String,
    pub title: String,
    /// The process that set the title, as the server tells it: `pid` and `name`.
    pub title_owner: Option<Value>,
    /// The program in the foreground, as the server describes a process: `name`, `cwd`,
    /// and when a test says so `pid`, `argv0`, `invoked_path`, `script`.
    pub process: Value,
    /// How the terminal's program ended, on a terminal the server kept listed after it.
    pub exit: Option<i32>,
    /// What the terminal's programs report: the records of `program_status`.
    pub status: Vec<Value>,
    pub cols: u32,
    pub rows: u32,
    /// The client the terminal follows the size of.
    pub owner: Option<String>,
    /// Every `write`, in the order the server took them.
    pub written: Vec<String>,
    /// The arguments of the last `set_theme`.
    pub theme: Option<Value>,
}

enum StreamOut {
    Data(Vec<u8>),
    Close(u16, String),
}

/// One data connection of a terminal.
struct FakeStream {
    id: u64,
    nonce: u64,
    out: mpsc::UnboundedSender<StreamOut>,
}

struct BlockInner {
    id: String,
    state: Mutex<FakeBlockState>,
    streams: Mutex<Vec<FakeStream>>,
}

/// A terminal of the fake server. A block belongs to no session until a test puts it into
/// one with [`FakeRex::add_session`] or into a [`FakeWindow`].
#[derive(Clone)]
pub struct FakeBlock(Arc<BlockInner>);

impl PartialEq for FakeBlock {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for FakeBlock {}

impl fmt::Debug for FakeBlock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("FakeBlock").field(&self.0.id).finish()
    }
}

impl FakeBlock {
    fn new(label: &str, screen: &str) -> Self {
        FakeBlock(Arc::new(BlockInner {
            id: format!("block:{}", uuid()),
            state: Mutex::new(FakeBlockState {
                label: label.to_string(),
                screen: screen.to_string(),
                title: String::new(),
                title_owner: None,
                process: json!({ "name": "bash", "cwd": "/home/alice" }),
                exit: None,
                status: Vec::new(),
                cols: 80,
                rows: 24,
                owner: None,
                written: Vec::new(),
                theme: None,
            }),
            streams: Mutex::new(Vec::new()),
        }))
    }

    pub fn id(&self) -> &str {
        &self.0.id
    }

    pub fn read<T>(&self, read: impl FnOnce(&FakeBlockState) -> T) -> T {
        read(&lock(&self.0.state))
    }

    pub fn edit<T>(&self, edit: impl FnOnce(&mut FakeBlockState) -> T) -> T {
        edit(&mut lock(&self.0.state))
    }

    pub fn label(&self) -> String {
        self.read(|block| block.label.clone())
    }

    pub fn set_screen(&self, screen: &str) {
        self.edit(|block| block.screen = screen.to_string());
    }

    /// Columns and rows.
    pub fn size(&self) -> (u32, u32) {
        self.read(|block| (block.cols, block.rows))
    }

    /// Every `write`, in the order the server took them.
    pub fn written(&self) -> Vec<String> {
        self.read(|block| block.written.clone())
    }

    pub fn theme(&self) -> Option<Value> {
        self.read(|block| block.theme.clone())
    }

    /// The data connections that carry the terminal's output right now.
    pub fn stream_count(&self) -> usize {
        lock(&self.0.streams).len()
    }
}

/// A window of a session: its terminals, tiled side by side unless `layout` says otherwise.
#[derive(Debug, Clone, PartialEq)]
pub struct FakeWindow {
    pub id: String,
    pub label: String,
    /// The terminal in focus, by its id.
    pub focused: Option<String>,
    pub blocks: Vec<FakeBlock>,
    /// The tiled layout as the server writes it; absent means the blocks side by side in order.
    pub layout: Option<Value>,
}

impl FakeWindow {
    /// A window as the server makes one: called after its id, its first terminal in focus.
    pub fn new(blocks: Vec<FakeBlock>) -> Self {
        let id = format!("window:{}", uuid());
        FakeWindow {
            label: default_window_label(&id),
            id,
            focused: blocks.first().map(|block| block.id().to_string()),
            blocks,
            layout: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FakeSessionState {
    pub label: String,
    pub windows: Vec<FakeWindow>,
}

struct SessionInner {
    id: String,
    state: Mutex<FakeSessionState>,
}

/// A session of the fake server.
#[derive(Clone)]
pub struct FakeSession(Arc<SessionInner>);

impl PartialEq for FakeSession {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for FakeSession {}

impl fmt::Debug for FakeSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("FakeSession").field(&self.0.id).finish()
    }
}

impl FakeSession {
    pub fn id(&self) -> &str {
        &self.0.id
    }

    pub fn read<T>(&self, read: impl FnOnce(&FakeSessionState) -> T) -> T {
        read(&lock(&self.0.state))
    }

    pub fn edit<T>(&self, edit: impl FnOnce(&mut FakeSessionState) -> T) -> T {
        edit(&mut lock(&self.0.state))
    }

    pub fn label(&self) -> String {
        self.read(|session| session.label.clone())
    }

    pub fn windows(&self) -> Vec<FakeWindow> {
        self.read(|session| session.windows.clone())
    }

    /// Every terminal of the session, window by window.
    pub fn blocks(&self) -> Vec<FakeBlock> {
        self.read(|session| {
            session
                .windows
                .iter()
                .flat_map(|window| window.blocks.iter().cloned())
                .collect()
        })
    }

    pub fn block_ids(&self) -> Vec<String> {
        self.blocks()
            .iter()
            .map(|block| block.id().to_string())
            .collect()
    }

    fn block(&self, id: &str) -> Result<FakeBlock, Refusal> {
        self.blocks()
            .into_iter()
            .find(|block| block.id() == id)
            .ok_or_else(|| Refusal::new("not_found", format!("block not found: {id}"), 404))
    }
}

// --- The server -------------------------------------------------------------

/// One request as the server took it.
#[derive(Debug, Clone, PartialEq)]
pub struct FakeCall {
    pub method: String,
    /// `null` for a request without one.
    pub payload: Value,
}

/// The server's refusal of a request.
struct Refusal {
    code: &'static str,
    message: String,
    status: u16,
}

impl Refusal {
    fn new(code: &'static str, message: impl Into<String>, status: u16) -> Self {
        Refusal {
            code,
            message: message.into(),
            status,
        }
    }

    fn unknown_method(method: &str) -> Self {
        Refusal::new("method_not_found", format!("unknown method {method}"), 404)
    }
}

enum ControlOut {
    Text(String),
    Close(u16, String),
    Terminate,
}

/// One control connection that was welcomed.
struct Client {
    id: String,
    out: mpsc::UnboundedSender<ControlOut>,
    attached: HashSet<String>,
    all: bool,
}

type WriteHook = Arc<dyn Fn(&FakeRex, &FakeBlock, &str) + Send + Sync>;
type FormatHook = Arc<dyn Fn(FakeRex, FakeBlock) -> BoxFuture<'static, ()> + Send + Sync>;

#[derive(Default)]
struct State {
    sessions: Vec<FakeSession>,
    calls: Vec<FakeCall>,
    hellos: Vec<Value>,
    on_write: Option<WriteHook>,
    write_delay: Duration,
    on_format: Option<FormatHook>,
    reject_data: Option<u8>,
    snapshot: Option<Vec<u8>>,
    refuse_hello: Option<String>,
    page_bytes: usize,
    /// Requests that get no answer at all, by method: a server that hangs.
    stalled: HashSet<String>,
    /// Terminal methods the server does not know, as an older one would not.
    unknown: HashSet<String>,
    clients: Vec<Client>,
    /// Requests passed on to a client that it has not answered yet.
    passed_on: HashMap<String, oneshot::Sender<Value>>,
    tickets: HashMap<Vec<u8>, FakeBlock>,
    blobs: HashMap<u64, Arc<Vec<u8>>>,
    next_blob: u64,
    /// The sessions `session.create` made, by the key the request named itself with.
    created: HashMap<String, FakeSession>,
}

struct Inner {
    socket_path: String,
    state: Mutex<State>,
    stop: watch::Sender<bool>,
    serving: Mutex<Option<JoinHandle<()>>>,
    writes_in_flight: AtomicUsize,
    max_writes_in_flight: AtomicUsize,
    next_stream: AtomicU64,
}

/// The fake server. A clone is another handle to the same one.
#[derive(Clone)]
pub struct FakeRex {
    inner: Arc<Inner>,
}

impl fmt::Debug for FakeRex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FakeRex")
            .field("socket_path", &self.inner.socket_path)
            .finish_non_exhaustive()
    }
}

/// A directory for the socket. A Unix socket's path has to fit in about a hundred bytes,
/// which a long `TMPDIR` does not leave.
fn socket_directory() -> tempfile::TempDir {
    let named = || {
        let mut builder = tempfile::Builder::new();
        builder.prefix("muxus-rex-");
        builder
    };
    let made = named()
        .tempdir()
        .expect("a temporary directory for the fake Rex server");
    if made.path().as_os_str().len() + "/server.sock".len() < 100 {
        return made;
    }
    named()
        .tempdir_in("/tmp")
        .expect("a temporary directory for the fake Rex server")
}

impl FakeRex {
    /// Start a server on a socket of its own. It serves on the runtime this is called on.
    pub async fn start() -> FakeRex {
        let directory = socket_directory();
        let socket_path = directory.path().join("server.sock");
        let listener =
            UnixListener::bind(&socket_path).expect("a Unix socket for the fake Rex server");
        let (stop, stopped) = watch::channel(false);
        let rex = FakeRex {
            inner: Arc::new(Inner {
                socket_path: socket_path.to_string_lossy().into_owned(),
                state: Mutex::new(State::default()),
                stop,
                serving: Mutex::new(None),
                writes_in_flight: AtomicUsize::new(0),
                max_writes_in_flight: AtomicUsize::new(0),
                next_stream: AtomicU64::new(1),
            }),
        };
        let serving = tokio::spawn(rex.clone().accept(listener, directory, stopped));
        *lock(&rex.inner.serving) = Some(serving);
        rex
    }

    /// Where the server listens.
    pub fn socket_path(&self) -> &str {
        &self.inner.socket_path
    }

    /// How Muxus reaches this server: a new stream to its socket each time.
    pub fn dial(&self) -> RexDial {
        local_rex_dial(&self.inner.socket_path)
    }

    /// Cut every connection, stop listening and remove the socket's directory.
    pub async fn stop(&self) {
        let _ = self.inner.stop.send(true);
        let serving = lock(&self.inner.serving).take();
        if let Some(serving) = serving {
            let _ = serving.await;
        }
        let mut state = self.state();
        state.clients.clear();
        state.passed_on.clear();
        state.on_write = None;
        state.on_format = None;
    }

    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.inner.state)
    }

    // --- What a test arranges -----------------------------------------------

    /// A terminal that is in no session yet: 80 by 24, running `bash` in `/home/alice`.
    pub fn add_block(&self, label: &str, screen: &str) -> FakeBlock {
        FakeBlock::new(label, screen)
    }

    /// A session with one window for each list of terminals.
    pub fn add_session(&self, label: &str, windows: Vec<Vec<FakeBlock>>) -> FakeSession {
        Self::new_session(&mut self.state(), label, windows)
    }

    fn new_session(state: &mut State, label: &str, windows: Vec<Vec<FakeBlock>>) -> FakeSession {
        let session = FakeSession(Arc::new(SessionInner {
            id: format!("session:{}", uuid()),
            state: Mutex::new(FakeSessionState {
                label: label.to_string(),
                windows: windows.into_iter().map(FakeWindow::new).collect(),
            }),
        }));
        state.sessions.push(session.clone());
        session
    }

    /// The server's sessions in the order it lists them.
    pub fn sessions(&self) -> Vec<FakeSession> {
        self.state().sessions.clone()
    }

    /// Take every session away without a word to anybody.
    pub fn clear_sessions(&self) {
        self.state().sessions.clear();
    }

    /// Every request in the order it arrived.
    pub fn calls(&self) -> Vec<FakeCall> {
        self.state().calls.clone()
    }

    pub fn clear_calls(&self) {
        self.state().calls.clear();
    }

    /// The payloads of the requests of one method; a terminal's method goes by its short name.
    pub fn calls_of(&self, method: &str) -> Vec<Value> {
        let terminal = format!("{REX_TERMINAL}.{method}");
        self.state()
            .calls
            .iter()
            .filter(|call| call.method == method || call.method == terminal)
            .map(|call| call.payload.clone())
            .collect()
    }

    /// The hello of every control connection.
    pub fn hellos(&self) -> Vec<Value> {
        self.state().hellos.clone()
    }

    /// The control connections that are open.
    pub fn control_count(&self) -> usize {
        self.state().clients.len()
    }

    /// The ids the server gave the open control connections, oldest first.
    pub fn client_ids(&self) -> Vec<String> {
        self.state()
            .clients
            .iter()
            .map(|client| client.id.clone())
            .collect()
    }

    /// Runs when a terminal is written to; without one nothing is echoed.
    pub fn on_write(&self, hook: impl Fn(&FakeRex, &FakeBlock, &str) + Send + Sync + 'static) {
        self.state().on_write = Some(Arc::new(hook));
    }

    /// Hold every `write` this long before answering, to show that they are not sent side by side.
    pub fn set_write_delay(&self, delay: Duration) {
        self.state().write_delay = delay;
    }

    /// Runs before a `format` is answered, for output that arrives around a reading.
    pub fn on_format<F, Fut>(&self, hook: F)
    where
        F: Fn(FakeRex, FakeBlock) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let hook: FormatHook = Arc::new(move |rex, block| Box::pin(hook(rex, block)));
        self.state().on_format = Some(hook);
    }

    /// Refuse the next data connections with this REJECT code.
    pub fn set_reject_data(&self, code: Option<u8>) {
        self.state().reject_data = code;
    }

    /// Open streams with these bytes in place of a well-formed snapshot.
    pub fn set_snapshot(&self, snapshot: Option<Vec<u8>>) {
        self.state().snapshot = snapshot;
    }

    /// Answer a hello with a close that gives this reason, in place of a welcome.
    pub fn set_refuse_hello(&self, reason: Option<&str>) {
        self.state().refuse_hello = reason.map(str::to_string);
    }

    /// Screens longer than this many bytes are answered in pages, as the server does past
    /// its own limit. Zero: never.
    pub fn set_page_bytes(&self, bytes: usize) {
        self.state().page_bytes = bytes;
    }

    /// Leave every request of this method without an answer.
    pub fn stall(&self, method: &str) {
        self.state().stalled.insert(method.to_string());
    }

    /// Answer this terminal method the way a server that does not have it would.
    pub fn refuse(&self, method: &str) {
        self.state().unknown.insert(method.to_string());
    }

    /// The `write` requests the server holds right now.
    pub fn writes_in_flight(&self) -> usize {
        self.inner.writes_in_flight.load(Ordering::SeqCst)
    }

    pub fn max_writes_in_flight(&self) -> usize {
        self.inner.max_writes_in_flight.load(Ordering::SeqCst)
    }

    // --- What happens on the server -----------------------------------------

    /// Rename a session the way a program in it does with `rex session rename`.
    pub fn rename(&self, session: &FakeSession, label: &str) {
        Self::renamed(&self.state(), session, label);
    }

    fn renamed(state: &State, session: &FakeSession, label: &str) {
        session.edit(|session| session.label = label.to_string());
        Self::event(
            state,
            session.id(),
            "session_label_changed",
            json!({ "label": label }),
            false,
        );
        Self::event(
            state,
            session.id(),
            "session_view_changed",
            json!({ "revision": 1 }),
            false,
        );
    }

    /// A terminal says something of itself: its title, its program, what the program reports.
    pub fn block_event(&self, block: &FakeBlock, name: &str, payload: Value) {
        let state = self.state();
        let Some(session) = Self::session_of(&state, block) else {
            return;
        };
        // Only the clients attached to the session hear of its terminals; one that watches
        // all sessions does not.
        Self::event(
            &state,
            session.id(),
            "block_event",
            json!({ "block_id": block.id(), "creator_name": REX_TERMINAL, "name": name, "payload": payload }),
            true,
        );
    }

    /// Pass a request on to the client that owns a terminal, as `rex open` does for a link.
    /// The request leaves at once; the future settles with what the client answers, an
    /// object with a `result` or an `error` of `code` and `message`.
    ///
    /// Panics when no client owns the terminal.
    pub fn perform(
        &self,
        block: &FakeBlock,
        action: &str,
        args: Value,
    ) -> BoxFuture<'static, Value> {
        self.perform_as(block, action, args, "client_perform_requested")
    }

    /// [`FakeRex::perform`] as another kind of request: `client_call_requested` or
    /// `client_prompt_requested`.
    pub fn perform_as(
        &self,
        block: &FakeBlock,
        action: &str,
        args: Value,
        event_type: &str,
    ) -> BoxFuture<'static, Value> {
        let (answer, answered) = oneshot::channel();
        {
            let mut state = self.state();
            let owner = block.read(|block| block.owner.clone());
            let session = Self::session_of(&state, block);
            let client = state
                .clients
                .iter()
                .find(|client| Some(&client.id) == owner.as_ref());
            let (Some(session), Some(client)) = (session, client) else {
                panic!("no client owns the terminal");
            };
            let call_id = format!("call:{}", uuid());
            let _ = client.out.send(ControlOut::Text(
                json!({
                    "type": "event",
                    "payload": {
                        "type": event_type,
                        "payload": {
                            "call_id": call_id,
                            "action": action,
                            "args": args,
                            "origin": "cli",
                            "session_id": session.id(),
                            "block_id": block.id(),
                        },
                    },
                })
                .to_string(),
            ));
            state.passed_on.insert(call_id, answer);
        }
        Box::pin(async move { answered.await.unwrap_or(Value::Null) })
    }

    /// The program in a terminal prints something.
    pub fn output(&self, block: &FakeBlock, data: impl AsRef<[u8]>) {
        for stream in lock(&block.0.streams).iter() {
            let _ = stream.out.send(StreamOut::Data(data.as_ref().to_vec()));
        }
    }

    /// The server says something of its own in a terminal's stream.
    pub fn message(&self, block: &FakeBlock, message: Value) {
        for stream in lock(&block.0.streams).iter() {
            let _ = stream
                .out
                .send(StreamOut::Data(marked(stream.nonce, &message)));
        }
    }

    /// The program in a terminal ends. The server tells the streams and takes the terminal
    /// out of its session, unless `kept`: then it stays listed with nothing running in it, as
    /// a real server leaves one whose program ends in the moment a client attaches.
    pub fn exit(&self, block: &FakeBlock, code: i32, kept: bool) {
        block.edit(|block| block.exit = Some(code));
        self.message(block, json!({ "type": "child_exited", "exit_code": code }));
        if !kept {
            self.close_block(block);
        }
    }

    /// Close a terminal the way another client would.
    pub fn close_block(&self, block: &FakeBlock) {
        Self::closed(&self.state(), block);
    }

    fn closed(state: &State, block: &FakeBlock) {
        for session in &state.sessions {
            let found = session.edit(|session| {
                let mut found = 0;
                for window in &mut session.windows {
                    if window.blocks.contains(block) {
                        window.blocks.retain(|candidate| candidate != block);
                        found += 1;
                    }
                }
                session.windows.retain(|window| !window.blocks.is_empty());
                found
            });
            for _ in 0..found {
                Self::event(
                    state,
                    session.id(),
                    "block_closed",
                    json!({ "block_id": block.id() }),
                    false,
                );
            }
        }
        Self::streams_dropped(block, 4000, "block closed");
    }

    /// Close a terminal's data connections with this code and reason.
    pub fn drop_streams(&self, block: &FakeBlock, code: u16, reason: &str) {
        Self::streams_dropped(block, code, reason);
    }

    fn streams_dropped(block: &FakeBlock, code: u16, reason: &str) {
        for stream in lock(&block.0.streams).drain(..) {
            let _ = stream.out.send(StreamOut::Close(code, reason.to_string()));
        }
    }

    /// Cut every control connection, as a server that stops does.
    pub fn drop_controls(&self) {
        for client in &self.state().clients {
            let _ = client.out.send(ControlOut::Terminate);
        }
    }

    /// A session as `session.view` describes it.
    pub fn view(&self, session: &FakeSession) -> Value {
        Self::view_of(session)
    }

    fn view_of(session: &FakeSession) -> Value {
        let (label, windows) =
            session.read(|session| (session.label.clone(), session.windows.clone()));
        let mut view = Map::new();
        view.insert("session_id".into(), json!(session.id()));
        view.insert("label".into(), json!(label));
        if let Some(first) = windows.first() {
            view.insert("active_window_id".into(), json!(first.id));
        }
        let windows: Vec<Value> = windows
            .iter()
            .map(|window| {
                let mut layer = Map::new();
                layer.insert(
                    "layer_id".into(),
                    json!(format!("layer:{}", window.id.get(7..).unwrap_or_default())),
                );
                layer.insert("kind".into(), json!("tiled"));
                if let Some(layout) = window
                    .layout
                    .clone()
                    .or_else(|| side_by_side(&window.blocks))
                {
                    layer.insert("layout".into(), layout);
                }
                let blocks: Vec<Value> = window
                    .blocks
                    .iter()
                    .map(|block| {
                        json!({
                            "block_id": block.id(),
                            "label": block.label(),
                            "creator_name": REX_TERMINAL,
                            "flavor": REX_SHELL_FLAVOR,
                        })
                    })
                    .collect();
                layer.insert("blocks".into(), json!(blocks));
                let mut described = Map::new();
                described.insert("window_id".into(), json!(window.id));
                described.insert("label".into(), json!(window.label));
                if let Some(focused) = &window.focused {
                    described.insert("focused_block_id".into(), json!(focused));
                }
                described.insert("layers".into(), json!([layer]));
                Value::Object(described)
            })
            .collect();
        view.insert("windows".into(), json!(windows));
        Value::Object(view)
    }

    fn session_of(state: &State, block: &FakeBlock) -> Option<FakeSession> {
        state
            .sessions
            .iter()
            .find(|session| session.blocks().contains(block))
            .cloned()
    }

    fn event(state: &State, session_id: &str, kind: &str, payload: Value, attached_only: bool) {
        let text = json!({
            "type": "event",
            "payload": {
                "type": "session_event",
                "payload": { "session_id": session_id, "event": { "type": kind, "payload": payload } },
            },
        })
        .to_string();
        for client in &state.clients {
            if !client.attached.contains(session_id) && (attached_only || !client.all) {
                continue;
            }
            let _ = client.out.send(ControlOut::Text(text.clone()));
        }
    }

    // --- Connections --------------------------------------------------------

    async fn accept(
        self,
        listener: UnixListener,
        directory: tempfile::TempDir,
        mut stopped: watch::Receiver<bool>,
    ) {
        let mut connections = JoinSet::new();
        loop {
            tokio::select! {
                _ = stopped.wait_for(|stopped| *stopped) => break,
                accepted = listener.accept() => match accepted {
                    Ok((stream, _)) => {
                        connections.spawn(self.clone().serve(stream));
                    }
                    Err(_) => break,
                },
                Some(_) = connections.join_next() => {}
            }
        }
        drop(listener);
        connections.shutdown().await;
        drop(directory);
    }

    async fn serve(self, stream: UnixStream) {
        let mut path = None;
        let accepted = tokio_tungstenite::accept_hdr_async(
            stream,
            |request: &Request, mut response: Response| {
                let asked = request.uri().path();
                let protocol = match asked {
                    REX_CONTROL_PATH => REX_CONTROL_PROTOCOL,
                    REX_DATA_PATH => REX_DATA_PROTOCOL,
                    _ => {
                        let mut refused = ErrorResponse::new(None);
                        *refused.status_mut() = StatusCode::NOT_FOUND;
                        return Err(refused);
                    }
                };
                response
                    .headers_mut()
                    .insert("Sec-WebSocket-Protocol", HeaderValue::from_static(protocol));
                path = Some(asked.to_string());
                Ok(response)
            },
        )
        .await;
        let Ok(socket) = accepted else {
            return;
        };
        match path.as_deref() {
            Some(REX_CONTROL_PATH) => self.serve_control(socket).await,
            Some(_) => self.serve_data(socket).await,
            None => {}
        }
    }

    // --- Control ------------------------------------------------------------

    async fn serve_control(self, socket: WebSocketStream<UnixStream>) {
        let (mut sink, mut stream) = socket.split();
        let (out, mut outgoing) = mpsc::unbounded_channel();
        let client = Welcomed {
            rex: self.clone(),
            id: format!("client:{}", uuid()),
        };
        let mut greeted = false;
        // What takes a while is answered from a task of its own: the server answers
        // requests side by side.
        let mut answering = JoinSet::new();
        loop {
            tokio::select! {
                command = outgoing.recv() => match command {
                    Some(ControlOut::Text(text)) => {
                        if sink.send(Message::text(text)).await.is_err() {
                            break;
                        }
                    }
                    Some(ControlOut::Close(code, reason)) => {
                        let _ = sink.send(close_message(code, &reason)).await;
                    }
                    Some(ControlOut::Terminate) | None => break,
                },
                message = stream.next() => {
                    let text = match message {
                        Some(Ok(Message::Text(text))) => text.as_str().to_string(),
                        Some(Ok(Message::Binary(data))) => String::from_utf8_lossy(&data).into_owned(),
                        Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                        Some(Ok(_)) => continue,
                    };
                    let Ok(message) = serde_json::from_str::<Value>(&text) else {
                        continue;
                    };
                    if greeted {
                        self.request(&client.id, &out, &mut answering, &message);
                    } else {
                        greeted = true;
                        self.greet(&client.id, &out, message);
                    }
                }
                Some(_) = answering.join_next() => {}
            }
        }
    }

    fn greet(&self, client_id: &str, out: &mpsc::UnboundedSender<ControlOut>, hello: Value) {
        let mut state = self.state();
        state.hellos.push(hello);
        if let Some(reason) = &state.refuse_hello {
            let _ = out.send(ControlOut::Close(4400, reason.clone()));
            return;
        }
        state.clients.push(Client {
            id: client_id.to_string(),
            out: out.clone(),
            attached: HashSet::new(),
            all: false,
        });
        let _ = out.send(ControlOut::Text(
            json!({
                "type": "welcome",
                "api_revision": REX_API_REVISION,
                "server": { "name": "rex", "version": "1.0.2-test" },
            })
            .to_string(),
        ));
    }

    fn request(
        &self,
        client_id: &str,
        out: &mpsc::UnboundedSender<ControlOut>,
        answering: &mut JoinSet<()>,
        message: &Value,
    ) {
        if message.get("type").and_then(Value::as_str) != Some("request") {
            return;
        }
        let method = message
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let payload = message.get("payload").cloned();
        let id = message.get("id").cloned().unwrap_or(Value::Null);
        {
            let mut state = self.state();
            state.calls.push(FakeCall {
                method: method.clone(),
                payload: payload.clone().unwrap_or(Value::Null),
            });
            if state.stalled.contains(&method) {
                return;
            }
        }
        let payload = payload.unwrap_or_else(|| json!({}));
        let respond = |out: &mpsc::UnboundedSender<ControlOut>,
                       id: Value,
                       answer: Result<Value, Refusal>| {
            let response = match answer {
                Ok(payload) => json!({ "type": "response", "id": id, "payload": payload }),
                Err(refusal) => json!({
                    "type": "response",
                    "id": id,
                    "error": { "code": refusal.code, "message": refusal.message, "status": refusal.status },
                }),
            };
            let _ = out.send(ControlOut::Text(response.to_string()));
        };
        let waits = method
            .strip_prefix(REX_TERMINAL)
            .is_some_and(|name| matches!(name, ".write" | ".format"));
        if !waits {
            respond(out, id, self.handle(client_id, &method, &payload));
            return;
        }
        let rex = self.clone();
        let client_id = client_id.to_string();
        let out = out.clone();
        answering.spawn(async move {
            let answer = rex.handle_waiting(&client_id, &method, &payload).await;
            respond(&out, id, answer);
        });
    }

    fn found(state: &State, id: &str) -> Result<FakeSession, Refusal> {
        state
            .sessions
            .iter()
            .find(|session| session.id() == id)
            .cloned()
            .ok_or_else(|| {
                Refusal::new("session_not_found", format!("session {id} not found"), 404)
            })
    }

    fn attached(state: &State, client_id: &str, session_id: &str) -> bool {
        state
            .clients
            .iter()
            .any(|client| client.id == client_id && client.attached.contains(session_id))
    }

    fn usable(state: &State, client_id: &str, id: &str) -> Result<FakeSession, Refusal> {
        let session = Self::found(state, id)?;
        let all = state
            .clients
            .iter()
            .any(|client| client.id == client_id && client.all);
        if !all && !Self::attached(state, client_id, id) {
            return Err(Refusal::new(
                "conflict",
                format!("stream is not attached to session {id}"),
                409,
            ));
        }
        Ok(session)
    }

    fn client<'a>(state: &'a mut State, id: &str) -> Result<&'a mut Client, Refusal> {
        state
            .clients
            .iter_mut()
            .find(|client| client.id == id)
            .ok_or_else(|| Refusal::new("internal", "the client was not welcomed", 500))
    }

    fn created_answer(session: &FakeSession) -> Value {
        let windows: Vec<Value> = session
            .windows()
            .iter()
            .map(|window| {
                let blocks: Vec<&str> = window.blocks.iter().map(FakeBlock::id).collect();
                json!({ "window_id": window.id, "block_ids": blocks })
            })
            .collect();
        json!({ "session_id": session.id(), "initial_windows": windows })
    }

    /// The terminal a request names, and what the request asks of it.
    fn terminal_asked(
        state: &State,
        client_id: &str,
        method: &str,
        payload: &Value,
    ) -> Result<(FakeBlock, Value), Refusal> {
        let session = Self::usable(state, client_id, text(payload, "session_id"))?;
        let block = session.block(text(payload, "block_id"))?;
        if state.unknown.contains(method) {
            return Err(Refusal::unknown_method(method));
        }
        let args = payload.get("args").cloned().unwrap_or_else(|| json!({}));
        Ok((block, args))
    }

    /// The two requests a test can make wait: `write` and `format`.
    async fn handle_waiting(
        &self,
        client_id: &str,
        method: &str,
        payload: &Value,
    ) -> Result<Value, Refusal> {
        let name = &method[REX_TERMINAL.len() + 1..];
        let (block, args) = Self::terminal_asked(&self.state(), client_id, name, payload)?;
        if name == "write" {
            let _held = InFlight::enter(&self.inner);
            let delay = self.state().write_delay;
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let data = args
                .get("data")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            block.edit(|block| block.written.push(data.clone()));
            let hook = self.state().on_write.clone();
            if let Some(hook) = hook {
                hook(self, &block, &data);
            }
            return Ok(json!({}));
        }
        let hook = self.state().on_format.clone();
        if let Some(hook) = hook {
            hook(self.clone(), block.clone()).await;
        }
        let screen = block.read(|block| block.screen.clone());
        let mut state = self.state();
        let page = state.page_bytes;
        if page == 0 || screen.len() <= page {
            return Ok(json!({ "content": screen }));
        }
        state.next_blob += 1;
        let id = state.next_blob;
        let all = Arc::new(screen.into_bytes());
        state.blobs.insert(id, all.clone());
        let head = String::from_utf8_lossy(&all[..whole_characters(&all, page)]).into_owned();
        Ok(json!({ "content": head, "id": id, "total": all.len(), "eof": false }))
    }

    fn handle(&self, client_id: &str, method: &str, payload: &Value) -> Result<Value, Refusal> {
        let mut state = self.state();
        if let Some(name) = method
            .strip_prefix(REX_TERMINAL)
            .and_then(|name| name.strip_prefix('.'))
        {
            let (block, args) = Self::terminal_asked(&state, client_id, name, payload)?;
            return Self::terminal(&state, client_id, &block, name, &args);
        }
        let session_id = text(payload, "session_id");
        match method {
            "session.list" => {
                let sessions: Vec<Value> = state
                    .sessions
                    .iter()
                    .map(|session| json!({ "session_id": session.id(), "label": session.label() }))
                    .collect();
                Ok(json!({ "sessions": sessions }))
            }
            "session.attach_all" => {
                Self::client(&mut state, client_id)?.all = true;
                Ok(json!({}))
            }
            "session.attach" => {
                let session = Self::found(&state, session_id)?;
                Self::client(&mut state, client_id)?
                    .attached
                    .insert(session.id().to_string());
                Ok(json!({ "client_id": client_id, "view": Self::view_of(&session) }))
            }
            "session.view" => Ok(Self::view_of(&Self::usable(&state, client_id, session_id)?)),
            "session.create" => {
                let key = payload.get("idempotency_key").and_then(Value::as_str);
                let before = key.and_then(|key| state.created.get(key)).cloned();
                if let Some(before) = before
                    && state.sessions.contains(&before)
                {
                    return Ok(Self::created_answer(&before));
                }
                let label = match payload.get("label").and_then(Value::as_str) {
                    Some(label) => label.to_string(),
                    None => format!("session-{}", state.sessions.len() + 1),
                };
                let block = FakeBlock::new("shell", "");
                let session = Self::new_session(&mut state, &label, vec![vec![block]]);
                if let Some(key) = key {
                    state.created.insert(key.to_string(), session.clone());
                }
                Ok(Self::created_answer(&session))
            }
            "session.new_window" => {
                let session = Self::usable(&state, client_id, session_id)?;
                let block = FakeBlock::new("shell", "");
                let window = FakeWindow::new(vec![block.clone()]);
                let window_id = window.id.clone();
                session.edit(|session| session.windows.push(window));
                Ok(json!({ "window_id": window_id, "block_ids": [block.id()] }))
            }
            "session.new_split" => {
                let session = Self::usable(&state, client_id, session_id)?;
                let anchor = text(payload, "anchor_id");
                let block = FakeBlock::new("shell", "");
                let placed = session.edit(|session| {
                    let window = session
                        .windows
                        .iter_mut()
                        .find(|window| window.blocks.iter().any(|block| block.id() == anchor))?;
                    window.blocks.push(block.clone());
                    Some(())
                });
                if placed.is_none() {
                    return Err(Refusal::new(
                        "not_found",
                        format!("block not found: {anchor}"),
                        404,
                    ));
                }
                Ok(json!({ "block_ids": [block.id()], "split_ids": [format!("split:{}", uuid())] }))
            }
            "session.set_label" => {
                let session = Self::usable(&state, client_id, session_id)?;
                Self::renamed(&state, &session, text(payload, "label"));
                Ok(json!({}))
            }
            "session.set_window_label" => {
                let session = Self::usable(&state, client_id, session_id)?;
                let window_id = text(payload, "window_id");
                let asked = payload
                    .get("label")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let label = session.edit(|session| {
                    let window = session
                        .windows
                        .iter_mut()
                        .find(|window| window.id == window_id)?;
                    // An empty label gives the window its own name back.
                    window.label = if asked.is_empty() {
                        default_window_label(&window.id)
                    } else {
                        asked.to_string()
                    };
                    Some(window.label.clone())
                });
                let Some(label) = label else {
                    return Err(Refusal::new(
                        "not_found",
                        format!("window not found: {window_id}"),
                        404,
                    ));
                };
                Self::event(
                    &state,
                    session.id(),
                    "window_label_changed",
                    json!({ "window_id": window_id, "label": label }),
                    false,
                );
                Ok(json!({}))
            }
            "session.set_block_label" => {
                let session = Self::usable(&state, client_id, session_id)?;
                let block = session.block(text(payload, "block_id"))?;
                let asked = payload
                    .get("label")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let label = if asked.is_empty() {
                    format!("Block {}", id_tail(block.id()))
                } else {
                    asked.to_string()
                };
                block.edit(|block| block.label = label);
                Self::event(
                    &state,
                    session.id(),
                    "session_view_changed",
                    json!({ "revision": 1 }),
                    false,
                );
                Ok(json!({}))
            }
            "client.reply" => {
                let call_id = text(payload, "call_id");
                let Some(waiting) = state.passed_on.remove(call_id) else {
                    return Err(Refusal::new(
                        "not_found",
                        format!("no such call: {call_id}"),
                        404,
                    ));
                };
                let mut reply = Map::new();
                if let Some(result) = payload.get("result") {
                    reply.insert("result".into(), result.clone());
                }
                if let Some(error) = payload.get("error").filter(|error| !error.is_null()) {
                    reply.insert("error".into(), error.clone());
                }
                let _ = waiting.send(Value::Object(reply));
                Ok(json!({}))
            }
            "block.close" => {
                let session = Self::usable(&state, client_id, session_id)?;
                Self::closed(&state, &session.block(text(payload, "block_id"))?);
                Ok(json!({}))
            }
            "session.close_window" => {
                let session = Self::usable(&state, client_id, session_id)?;
                let window_id = text(payload, "window_id");
                let Some(window) = session
                    .windows()
                    .into_iter()
                    .find(|window| window.id == window_id)
                else {
                    return Err(Refusal::new(
                        "not_found",
                        format!("window not found: {window_id}"),
                        404,
                    ));
                };
                for block in &window.blocks {
                    Self::closed(&state, block);
                }
                Ok(json!({}))
            }
            "session.destroy" => {
                let session = Self::usable(&state, client_id, session_id)?;
                for block in session.blocks() {
                    Self::closed(&state, &block);
                }
                state.sessions.retain(|candidate| candidate != &session);
                Ok(json!({}))
            }
            "session.own_block" => {
                let session = Self::usable(&state, client_id, session_id)?;
                if !Self::attached(&state, client_id, session.id()) {
                    return Err(Refusal::new("conflict", "client is not attached", 409));
                }
                let ids = payload
                    .get("block_ids")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                for id in ids {
                    let id = id.as_str().unwrap_or("undefined");
                    let Ok(found) = session.block(id) else {
                        return Err(Refusal::new(
                            "bad_request",
                            format!("block {id} is not in the session"),
                            400,
                        ));
                    };
                    found.edit(|block| block.owner = Some(client_id.to_string()));
                }
                Ok(json!({}))
            }
            "data.connect" => {
                let session = Self::usable(&state, client_id, session_id)?;
                if !Self::attached(&state, client_id, session.id()) {
                    return Err(Refusal::new("conflict", "client is not attached", 409));
                }
                let block = session.block(text(payload, "block_id"))?;
                let mut ticket = random().to_le_bytes().to_vec();
                ticket.extend_from_slice(&random().to_le_bytes());
                let said = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&ticket);
                state.tickets.insert(ticket, block);
                Ok(json!({ "ticket": said }))
            }
            _ => Err(Refusal::unknown_method(method)),
        }
    }

    /// A terminal's own methods, but for the two that may wait.
    fn terminal(
        state: &State,
        client_id: &str,
        block: &FakeBlock,
        method: &str,
        args: &Value,
    ) -> Result<Value, Refusal> {
        let number = |key: &str| args.get(key).and_then(Value::as_u64);
        match method {
            "resize" => {
                let resized = block.edit(|block| {
                    if block.owner.as_deref().is_some_and(|owner| owner != client_id) {
                        return None;
                    }
                    block.cols = number("columns").unwrap_or_default() as u32;
                    block.rows = number("rows").unwrap_or_default() as u32;
                    Some(json!({ "type": "resize", "cols": block.cols, "rows": block.rows, "owner": block.owner }))
                });
                if let Some(resized) = resized {
                    for stream in lock(&block.0.streams).iter() {
                        let _ = stream
                            .out
                            .send(StreamOut::Data(marked(stream.nonce, &resized)));
                    }
                }
                Ok(json!({}))
            }
            "set_theme" => {
                block.edit(|block| block.theme = Some(args.clone()));
                Ok(json!({}))
            }
            "blob_read" => {
                let id = number("id");
                let Some(all) = id.and_then(|id| state.blobs.get(&id)) else {
                    return Err(Refusal::new(
                        "not_found",
                        format!("blob not found: {}", args.get("id").unwrap_or(&Value::Null)),
                        404,
                    ));
                };
                let offset = (number("offset").unwrap_or_default() as usize).min(all.len());
                let page = state.page_bytes;
                let most = number("max_bytes").map_or(page, |most| (most as usize).min(page));
                let end = whole_characters(all, offset + most).max(offset);
                Ok(json!({
                    "id": id,
                    "data": String::from_utf8_lossy(&all[offset..end]),
                    "total": all.len(),
                    "eof": end >= all.len(),
                }))
            }
            "title" => Ok(block.read(|block| {
                let mut answer = Map::new();
                answer.insert("title".into(), json!(block.title));
                if let Some(owner) = block.title_owner.as_ref().filter(|_| !block.title.is_empty()) {
                    answer.insert("owner".into(), owner.clone());
                }
                Value::Object(answer)
            })),
            "process" => Ok(block.read(|block| match block.exit {
                None => json!({ "last_exit": null, "foreground": block.process, "child": block.process }),
                Some(code) => json!({
                    "last_exit": { "exit_code": code, "error": format!("exit status {code}") },
                    "home": "/home/alice",
                }),
            })),
            "program_status" => Ok(block.read(|block| json!({ "records": block.status }))),
            _ => Err(Refusal::unknown_method(method)),
        }
    }

    // --- Data ---------------------------------------------------------------

    async fn serve_data(self, mut socket: WebSocketStream<UnixStream>) {
        let hello = loop {
            match socket.next().await {
                Some(Ok(Message::Binary(data))) => break data.to_vec(),
                Some(Ok(Message::Text(text))) => break text.as_str().as_bytes().to_vec(),
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                _ => return,
            }
        };
        let ticket = hello.get(1..).unwrap_or_default();
        let (block, reject) = {
            let mut state = self.state();
            let block = if hello.first() == Some(&DATA_HELLO) && ticket.len() == DATA_TOKEN_BYTES {
                state.tickets.get(ticket).cloned()
            } else {
                None
            };
            let reject = state.reject_data;
            if reject.is_none() && block.is_some() {
                state.tickets.remove(ticket);
            }
            (block, reject)
        };
        let Some(block) = block.filter(|_| reject.is_none()) else {
            let refused = vec![DATA_REJECT, reject.unwrap_or(1)];
            let _ = socket.send(Message::binary(refused)).await;
            let _ = socket.send(close_message(1008, "rejected")).await;
            while let Some(Ok(_)) = socket.next().await {}
            return;
        };
        let nonce = random();
        let mut welcome = vec![0u8; DATA_WELCOME_BYTES];
        welcome[0] = DATA_WELCOME;
        welcome[1..1 + DATA_TOKEN_BYTES].copy_from_slice(ticket);
        welcome[24..32].copy_from_slice(&nonce.to_le_bytes());
        // The snapshot in two pieces, cut inside a record, then the size as the server says it.
        let snapshot = self
            .state()
            .snapshot
            .clone()
            .unwrap_or_else(|| snapshot_bytes(&[b"screen state".as_slice()], 1));
        let cut = snapshot.len().min(17);
        let mut rest = snapshot[cut..].to_vec();
        let size = block.read(|block| {
            json!({ "type": "resize", "cols": block.cols, "rows": block.rows, "owner": block.owner })
        });
        rest.extend_from_slice(&marked(nonce, &size));
        // The stream is the terminal's before its opening is through, so that what a test
        // puts out right after an attach is not lost: it follows the opening.
        let (out, mut outgoing) = mpsc::unbounded_channel();
        let stream = Streaming {
            block: block.clone(),
            id: self.inner.next_stream.fetch_add(1, Ordering::SeqCst),
        };
        lock(&block.0.streams).push(FakeStream {
            id: stream.id,
            nonce,
            out,
        });
        for part in [welcome, snapshot[..cut].to_vec(), rest] {
            if socket.send(Message::binary(part)).await.is_err() {
                return;
            }
        }
        let mut open = true;
        loop {
            tokio::select! {
                command = outgoing.recv(), if open => match command {
                    Some(StreamOut::Data(data)) => {
                        if socket.send(Message::binary(data)).await.is_err() {
                            break;
                        }
                    }
                    Some(StreamOut::Close(code, reason)) => {
                        let _ = socket.send(close_message(code, &reason)).await;
                    }
                    // Closed from here: the other side still has to hear of it.
                    None => open = false,
                },
                message = socket.next() => match message {
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                    Some(Ok(_)) => {}
                },
            }
        }
    }
}

/// A control connection the server counts among its clients until it is gone.
struct Welcomed {
    rex: FakeRex,
    id: String,
}

impl Drop for Welcomed {
    fn drop(&mut self) {
        self.rex
            .state()
            .clients
            .retain(|client| client.id != self.id);
    }
}

/// A data connection its terminal counts among its streams until it is gone.
struct Streaming {
    block: FakeBlock,
    id: u64,
}

impl Drop for Streaming {
    fn drop(&mut self) {
        lock(&self.block.0.streams).retain(|stream| stream.id != self.id);
    }
}

/// A `write` the server holds.
struct InFlight(Arc<Inner>);

impl InFlight {
    fn enter(inner: &Arc<Inner>) -> Self {
        let now = inner.writes_in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        inner.max_writes_in_flight.fetch_max(now, Ordering::SeqCst);
        InFlight(inner.clone())
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.writes_in_flight.fetch_sub(1, Ordering::SeqCst);
    }
}
