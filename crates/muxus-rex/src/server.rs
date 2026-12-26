//! A host's Rex server: where it listens, what it runs, and what Muxus asks of it besides a
//! terminal (`server/src/rex/server.ts`).

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use futures_util::FutureExt;
use futures_util::future::{BoxFuture, Shared, join_all};
use muxus_core::js;
use muxus_core::rex::{
    KeptActionResponse, KeptMade, RexAction, RexEnvironment, RexLayout, RexLayoutDirection,
    RexProgramStatus, RexSession, RexSplitSide, RexTerminalInfo, RexWindow,
};
use serde_json::{Value, json};

use crate::control::RexControl;
use crate::names::{plain_title, program_name, title_by_program};
use crate::protocol::{
    REX_SHELL_FLAVOR, RexClientInfo, RexDial, RexError, RexView, RexViewBlock, RexViewLayout,
    RexViewWindow,
};

/// A command Muxus runs on a host to ask its own `rex` something.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RexCommand {
    pub id: &'static str,
    pub argv: &'static [&'static str],
}

/// Asks the host's own `rex` where its server listens. `--autostart=false` keeps the
/// question from starting one.
pub const REX_STATUS_COMMAND: RexCommand = RexCommand {
    id: "rex-status",
    argv: &[
        "rex",
        "--autostart=false",
        "--color",
        "never",
        "server",
        "status",
        "--json",
    ],
};

const REX_START_COMMAND: RexCommand = RexCommand {
    id: "rex-start",
    argv: &["rex", "--color", "never", "server", "start"],
};

/// How a command on a host ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RexCommandResult {
    /// The host has no such program.
    Missing,
    Ran {
        exit_code: i32,
        stdout: String,
        stderr: String,
        /// The program's own words for why it failed, short enough for one row
        /// (`probeFailure`); whoever ran the command picks them out.
        failure: Option<String>,
    },
}

pub type RexRunFuture =
    Pin<Box<dyn Future<Output = Result<Option<RexCommandResult>, String>> + Send>>;
/// Runs one command on a host, looked up on its PATH, in ~/.local/bin and in the Rex app for
/// macOS. `Ok(None)` when the host gave no result for it; `Err` when the host could not be
/// asked at all.
pub type RexRunner = Arc<dyn Fn(RexCommand) -> RexRunFuture + Send + Sync>;

/// What a host's `rex` says about its server.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RexServerStatus {
    pub installed: bool,
    pub running: bool,
    /// The Unix socket the server listens on.
    pub socket: Option<String>,
    pub version: Option<String>,
    /// Why Muxus cannot use a server that is there.
    pub problem: Option<String>,
}

/// `decodeURIComponent`: nothing for a malformed escape or bytes that are no text.
fn decode_uri_component(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' {
            let hex = bytes.get(at + 1..at + 3)?;
            let hex = std::str::from_utf8(hex).ok()?;
            decoded.push(u8::from_str_radix(hex, 16).ok()?);
            at += 3;
        } else {
            decoded.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

/// The path in a `unix://` endpoint. Rex escapes it as a URL, so a socket under
/// ~/Library/Application Support reads `Application%20Support`.
pub fn unix_socket(endpoint: Option<&str>) -> Option<String> {
    let path = endpoint?.strip_prefix("unix://")?;
    Some(decode_uri_component(path).unwrap_or_else(|| path.to_string()))
}

pub fn parse_rex_status(result: Option<&RexCommandResult>) -> RexServerStatus {
    let Some(RexCommandResult::Ran {
        exit_code,
        stdout,
        stderr,
        failure,
    }) = result
    else {
        return RexServerStatus::default();
    };
    let installed = RexServerStatus {
        installed: true,
        ..RexServerStatus::default()
    };
    if *exit_code != 0 {
        let said = format!("{stderr}\n{stdout}").to_lowercase();
        if said.contains("server is not running") {
            return installed;
        }
        return RexServerStatus {
            problem: Some(
                failure
                    .clone()
                    .unwrap_or_else(|| "rex did not answer".into()),
            ),
            ..installed
        };
    }
    let Ok(status) = serde_json::from_str::<Value>(stdout) else {
        return RexServerStatus {
            problem: Some("rex answered with something Muxus cannot read".into()),
            ..installed
        };
    };
    let version = status
        .get("rex_version")
        .and_then(Value::as_str)
        .map(str::to_string);
    let endpoint = status.get("endpoint").and_then(Value::as_str);
    let Some(socket) = unix_socket(endpoint) else {
        return RexServerStatus {
            running: true,
            version,
            problem: Some(format!(
                "the server listens on {}, which Muxus cannot reach",
                endpoint.unwrap_or("an unknown address")
            )),
            ..installed
        };
    };
    RexServerStatus {
        running: true,
        socket: Some(socket),
        version,
        ..installed
    }
}

/// The host could not be asked at all.
fn unasked(reason: String) -> RexError {
    RexError::new(reason, "host")
}

pub async fn rex_server_status(run: &RexRunner) -> Result<RexServerStatus, RexError> {
    let result = run(REX_STATUS_COMMAND).await.map_err(unasked)?;
    Ok(parse_rex_status(result.as_ref()))
}

/// Start the user's server on a host and say where it listens. It outlives the command that started it.
pub async fn start_rex_server(run: &RexRunner) -> Result<RexServerStatus, RexError> {
    let started = run(REX_START_COMMAND).await.map_err(unasked)?;
    let Some(RexCommandResult::Ran {
        exit_code, failure, ..
    }) = started
    else {
        return Ok(RexServerStatus::default());
    };
    if exit_code != 0 {
        return Ok(RexServerStatus {
            installed: true,
            problem: Some(failure.unwrap_or_else(|| "rex could not start its server".into())),
            ..RexServerStatus::default()
        });
    }
    rex_server_status(run).await
}

/// Streams to a Rex socket on this computer.
pub fn local_rex_dial(socket: &str) -> RexDial {
    let socket = socket.to_string();
    Arc::new(move || {
        let socket = socket.clone();
        Box::pin(async move { connect_local(&socket).await })
    })
}

#[cfg(unix)]
async fn connect_local(socket: &str) -> Result<crate::protocol::RexStream, RexError> {
    match tokio::net::UnixStream::connect(socket).await {
        Ok(stream) => Ok(Box::new(stream)),
        Err(error) => Err(RexError::connection(format!(
            "Could not reach the Rex socket {socket}: {error}"
        ))),
    }
}

#[cfg(not(unix))]
async fn connect_local(socket: &str) -> Result<crate::protocol::RexStream, RexError> {
    Err(RexError::connection(format!(
        "Could not reach the Rex socket {socket}: this computer has no Unix sockets Muxus can open"
    )))
}

// --- What a server runs -----------------------------------------------------

/// A terminal's own account of itself, asked one terminal at a time.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TerminalDetails {
    pub title: Option<String>,
    pub titled: Option<bool>,
    pub process: Option<String>,
    pub cwd: Option<String>,
    pub status: Option<RexProgramStatus>,
}

/// Most urgent first: a program waiting for the user outranks one that is busy.
const STATE_RANK: [&str; 5] = ["blocked", "error", "working", "done", "idle"];

/// What a blocked program may say it waits for.
const BLOCKED_KINDS: [&str; 3] = ["permission", "question", "auth"];

fn text(value: Option<&Value>) -> Option<String> {
    let trimmed = js::js_trim(value?.as_str()?);
    (!trimmed.is_empty()).then(|| js::utf16_prefix(trimmed, 300).to_string())
}

/// The one status worth a line: the most urgent of what a terminal's programs report.
pub fn most_urgent_status(records: Option<&[Value]>) -> Option<RexProgramStatus> {
    let mut best = None;
    let mut best_rank = usize::MAX;
    for record in records.unwrap_or_default() {
        let Some(state) = text(record.get("state")) else {
            continue;
        };
        let rank = STATE_RANK
            .iter()
            .position(|known| *known == state)
            .unwrap_or(STATE_RANK.len());
        if rank >= best_rank {
            continue;
        }
        best_rank = rank;
        let progress = record
            .get("progress")
            .and_then(Value::as_f64)
            .filter(|progress| progress.is_finite());
        let kind = if state == "blocked" {
            text(record.get("kind")).filter(|kind| BLOCKED_KINDS.contains(&kind.as_str()))
        } else {
            None
        };
        best = Some(RexProgramStatus {
            state,
            kind,
            app: text(record.get("effective_app")).or_else(|| text(record.get("app"))),
            title: text(record.get("title")),
            message: text(record.get("msg")),
            progress,
        });
    }
    best
}

fn layout_of(node: Option<&RexViewLayout>, terminals: &HashSet<&str>) -> Option<RexLayout> {
    let node = node?;
    if let Some(split) = &node.split {
        let first = layout_of(split.before.as_deref(), terminals);
        let second = layout_of(split.after.as_deref(), terminals);
        let (Some(first), Some(second)) = (&first, &second) else {
            return first.or(second);
        };
        let ratio = split
            .ratio
            .filter(|ratio| *ratio > 0.0 && *ratio < 1.0)
            .unwrap_or(0.5);
        return Some(RexLayout::Split {
            direction: if split.direction.as_deref() == Some("vertical") {
                RexLayoutDirection::Vertical
            } else {
                RexLayoutDirection::Horizontal
            },
            ratio,
            first: Box::new(first.clone()),
            second: Box::new(second.clone()),
        });
    }
    node.block_id
        .as_deref()
        .filter(|id| !id.is_empty() && terminals.contains(id))
        .map(|id| RexLayout::Terminal {
            terminal: id.to_string(),
        })
}

/// The end of an id, which Rex names a window or a terminal by when it has no name: `Window 89abcdef`.
fn id_tail(id: &str) -> String {
    let units: Vec<u16> = id.encode_utf16().collect();
    String::from_utf16_lossy(&units[units.len().saturating_sub(8)..]).to_lowercase()
}

/// Whether a window's label is one somebody gave it. Until then a window is called `Window`
/// and the end of its id, which tells a person nothing.
pub fn window_named(window: &RexViewWindow) -> bool {
    let label = js::js_trim(window.label.as_deref().unwrap_or_default());
    !label.is_empty() && label.to_lowercase() != format!("window {}", id_tail(&window.window_id))
}

/// Whether a terminal's label is one somebody gave it. A new terminal is called after its
/// flavor, `shell`, and one whose name was taken away after its id: `Block 89abcdef`.
pub fn terminal_named(block: &RexViewBlock) -> bool {
    let label = js::js_trim(block.label.as_deref().unwrap_or_default()).to_lowercase();
    if label.is_empty() || label == format!("block {}", id_tail(&block.block_id)) {
        return false;
    }
    let flavor = block
        .flavor
        .as_deref()
        .and_then(|flavor| flavor.rsplit('.').next())
        .map(str::to_lowercase)
        .unwrap_or_else(|| "shell".into());
    label != flavor
}

/// A session as Muxus lists it, from the server's view of it and what its terminals say of themselves.
pub fn session_from_view(view: &RexView, details: &HashMap<String, TerminalDetails>) -> RexSession {
    let windows = view
        .windows()
        .iter()
        .map(|window| {
            let mut terminals = Vec::new();
            for layer in window.layers() {
                for block in layer.blocks() {
                    if !block.is_terminal() {
                        continue;
                    }
                    let known = details.get(&block.block_id).cloned().unwrap_or_default();
                    terminals.push(RexTerminalInfo {
                        id: block.block_id.clone(),
                        label: block.label.clone().unwrap_or_else(|| "terminal".into()),
                        named: terminal_named(block).then_some(true),
                        title: known.title,
                        titled: known.titled,
                        process: known.process,
                        cwd: known.cwd,
                        columns: None,
                        rows: None,
                        status: known.status,
                    });
                }
            }
            let ids: HashSet<&str> = terminals
                .iter()
                .map(|terminal| terminal.id.as_str())
                .collect();
            // The tiled layer is the window's own layout; floating layers sit above it.
            let tiled = window
                .layers()
                .iter()
                .find(|layer| layer.kind.as_deref().is_none_or(|kind| kind == "tiled"));
            let layout = layout_of(tiled.and_then(|layer| layer.layout.as_ref()), &ids);
            let focused = window
                .focused_block_id
                .as_deref()
                .filter(|focused| !focused.is_empty() && ids.contains(focused))
                .map(str::to_string);
            RexWindow {
                id: window.window_id.clone(),
                label: window.label.clone().unwrap_or_else(|| "window".into()),
                named: window_named(window).then_some(true),
                focused,
                terminals,
                layout,
            }
        })
        .collect();
    RexSession {
        id: view.session_id.clone(),
        label: view
            .label
            .clone()
            .unwrap_or_else(|| view.session_id.clone()),
        server: None,
        active_window: view
            .active_window_id
            .clone()
            .filter(|window| !window.is_empty()),
        windows,
    }
}

/// Details are asked for this many terminals; a server with more lists the rest by name only.
const MAX_DETAILED_TERMINALS: usize = 200;

/// A field that is there: not `null`.
fn present<'a>(value: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    value?.get(key).filter(|found| !found.is_null())
}

async fn terminal_details(
    control: &RexControl,
    session_id: &str,
    block_id: &str,
) -> TerminalDetails {
    let ask = async |method: &str| {
        control
            .terminal(session_id, block_id, method, json!({}))
            .await
            .ok()
    };
    let (title, process, status) =
        tokio::join!(ask("title"), ask("process"), ask("program_status"));
    let program =
        present(process.as_ref(), "foreground").or_else(|| present(process.as_ref(), "child"));
    let urgent = most_urgent_status(
        present(status.as_ref(), "records")
            .and_then(Value::as_array)
            .map(Vec::as_slice),
    );
    let shown = plain_title(title.as_ref().and_then(|title| title.get("title")));
    let titled = shown.is_some() && title_by_program(present(title.as_ref(), "owner"));
    TerminalDetails {
        titled: titled.then_some(true),
        title: shown,
        process: program_name(program),
        cwd: text(program.and_then(|program| program.get("cwd"))),
        status: urgent,
    }
}

/// Every session of a server with its windows and terminals.
pub async fn read_rex_sessions(control: &RexControl) -> Result<Vec<RexSession>, RexError> {
    let listed = control.request("session.list", None).await?;
    let ids: Vec<String> = listed
        .get("sessions")
        .and_then(Value::as_array)
        .map(|sessions| {
            sessions
                .iter()
                .filter_map(|session| session.get("session_id")?.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let views = join_all(ids.iter().map(async |id| {
        let view = control
            .request("session.view", Some(json!({ "session_id": id })))
            .await
            .ok()?;
        serde_json::from_value::<RexView>(view).ok()
    }))
    .await;
    let present: Vec<RexView> = views.into_iter().flatten().collect();
    let none = HashMap::new();
    let mut wanted: Vec<(String, String)> = Vec::new();
    for view in &present {
        for window in session_from_view(view, &none).windows {
            for terminal in window.terminals {
                wanted.push((view.session_id.clone(), terminal.id));
            }
        }
    }
    wanted.truncate(MAX_DETAILED_TERMINALS);
    let details: HashMap<String, TerminalDetails> =
        join_all(wanted.iter().map(async |(session, block)| {
            (
                block.clone(),
                terminal_details(control, session, block).await,
            )
        }))
        .await
        .into_iter()
        .collect();
    Ok(present
        .iter()
        .map(|view| session_from_view(view, &details))
        .collect())
}

// --- A connection kept for looking and for actions --------------------------

/// How long a connection nobody uses stays open, so a panel that reads every few seconds keeps one.
const OBSERVER_IDLE: Duration = Duration::from_secs(45);

type Opening = Shared<BoxFuture<'static, Result<RexControl, RexError>>>;

struct Observer {
    /// Tells this connection from one opened later under the same key.
    id: u64,
    control: Opening,
    timer: Option<tokio::task::AbortHandle>,
}

#[derive(Default)]
struct Observing {
    open: HashMap<String, Observer>,
    next_id: u64,
}

struct ObserversInner {
    client: RexClientInfo,
    state: Mutex<Observing>,
}

impl ObserversInner {
    fn state(&self) -> MutexGuard<'_, Observing> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Let go of the connection for `key`; with an `id`, only when it is still that one.
    fn drop_observer(&self, key: &str, id: Option<u64>) {
        let observer = {
            let mut state = self.state();
            if id.is_some_and(|id| state.open.get(key).is_none_or(|open| open.id != id)) {
                return;
            }
            state.open.remove(key)
        };
        let Some(observer) = observer else {
            return;
        };
        if let Some(timer) = observer.timer {
            timer.abort();
        }
        // An opening that is still under way closes once it is through.
        match observer.control.clone().now_or_never() {
            Some(Ok(control)) => control.close(),
            Some(Err(_)) => {}
            None => {
                if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                    runtime.spawn(async move {
                        if let Ok(control) = observer.control.await {
                            control.close();
                        }
                    });
                }
            }
        }
    }
}

/// One control connection per server for reading what it runs and for acting on it. It may
/// use every session without attaching to any, so the server does not count it among a
/// session's clients.
pub struct RexObservers {
    inner: Arc<ObserversInner>,
}

impl RexObservers {
    pub fn new(client: RexClientInfo) -> Self {
        Self {
            inner: Arc::new(ObserversInner {
                client,
                state: Mutex::new(Observing::default()),
            }),
        }
    }

    /// Run `work` on the connection for `key`, opening it with `dial` when there is none.
    pub async fn with<T, Fut>(
        &self,
        key: &str,
        dial: &RexDial,
        work: impl Fn(RexControl) -> Fut,
    ) -> Result<T, RexError>
    where
        Fut: Future<Output = Result<T, RexError>>,
    {
        let mut attempt = 0;
        loop {
            let (id, opening) = self.connection(key, dial);
            let result = match opening.await {
                Ok(control) => work(control).await,
                Err(error) => {
                    self.inner.drop_observer(key, Some(id));
                    return Err(error);
                }
            };
            match result {
                // A connection that died while idle: once more on a new one.
                Err(error) if attempt == 0 && error.is_connection() => {
                    self.inner.drop_observer(key, None);
                    attempt += 1;
                }
                other => return other,
            }
        }
    }

    fn connection(&self, key: &str, dial: &RexDial) -> (u64, Opening) {
        let mut state = self.inner.state();
        if !state.open.contains_key(key) {
            state.next_id += 1;
            let id = state.next_id;
            let dial = dial.clone();
            let client = self.inner.client.clone();
            let observers: Weak<ObserversInner> = Arc::downgrade(&self.inner);
            let owned_key = key.to_string();
            let opening: BoxFuture<'static, Result<RexControl, RexError>> = Box::pin(async move {
                let control = RexControl::open(&dial, &client).await?;
                if let Err(error) = control
                    .request(
                        "session.attach_all",
                        Some(json!({ "event_scope": "session" })),
                    )
                    .await
                {
                    control.close();
                    return Err(error);
                }
                control.on_close(move |_| {
                    if let Some(observers) = observers.upgrade() {
                        observers.drop_observer(&owned_key, Some(id));
                    }
                });
                Ok(control)
            });
            state.open.insert(
                key.to_string(),
                Observer {
                    id,
                    control: opening.shared(),
                    timer: None,
                },
            );
        }
        let observer = state
            .open
            .get_mut(key)
            .expect("the connection was just put there");
        if let Some(timer) = observer.timer.take() {
            timer.abort();
        }
        let id = observer.id;
        let observers = Arc::downgrade(&self.inner);
        let idle_key = key.to_string();
        observer.timer = Some(
            tokio::spawn(async move {
                tokio::time::sleep(OBSERVER_IDLE).await;
                if let Some(observers) = observers.upgrade() {
                    // Not from within this task: letting go aborts it.
                    let timer = observers
                        .state()
                        .open
                        .get_mut(&idle_key)
                        .filter(|open| open.id == id)
                        .and_then(|open| open.timer.take());
                    drop(timer);
                    observers.drop_observer(&idle_key, Some(id));
                }
            })
            .abort_handle(),
        );
        (id, observer.control.clone())
    }

    pub fn drop_key(&self, key: &str) {
        self.inner.drop_observer(key, None);
    }

    /// Let go of every connection whose key starts with `prefix`.
    pub fn drop_host(&self, prefix: &str) {
        let keys: Vec<String> = self
            .inner
            .state()
            .open
            .keys()
            .filter(|key| key.starts_with(prefix))
            .cloned()
            .collect();
        for key in keys {
            self.inner.drop_observer(&key, None);
        }
    }

    pub fn close(&self) {
        self.drop_host("");
    }
}

impl Drop for RexObservers {
    fn drop(&mut self) {
        self.close();
    }
}

// --- Actions ----------------------------------------------------------------

fn shell() -> Value {
    json!({ "block": { "flavor": REX_SHELL_FLAVOR } })
}

fn done(made: Option<KeptMade>) -> KeptActionResponse {
    KeptActionResponse {
        ok: true,
        output: String::new(),
        made,
    }
}

fn first_block(list: Option<&Value>) -> Option<String> {
    list?.as_array()?.first()?.as_str().map(str::to_string)
}

async fn session_label(control: &RexControl, session_id: &str) -> Option<String> {
    let listed = control.request("session.list", None).await.ok()?;
    listed
        .get("sessions")?
        .as_array()?
        .iter()
        .find(|session| session.get("session_id").and_then(Value::as_str) == Some(session_id))?
        .get("label")?
        .as_str()
        .map(str::to_string)
}

async fn act(control: &RexControl, action: &RexAction) -> Result<KeptActionResponse, RexError> {
    let made = |session: &str, created: &Value| {
        done(Some(KeptMade {
            session: session.to_string(),
            block: first_block(created.get("block_ids")),
            name: None,
        }))
    };
    match action {
        // A command on the host, not a request.
        RexAction::StartServer => Err(RexError::new(
            "Starting a Rex server is not asked of the server.",
            "not_supported",
        )),
        RexAction::NewSession { name } => {
            let mut payload = serde_json::Map::new();
            if let Some(name) = name.as_deref().filter(|name| !name.is_empty()) {
                payload.insert("label".into(), json!(name));
            }
            payload.insert("initial_windows".into(), json!([{ "layout": shell() }]));
            let created = control
                .request("session.create", Some(Value::Object(payload)))
                .await?;
            let session = created
                .get("session_id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let name = match name {
                Some(name) => Some(name.clone()),
                None => session_label(control, &session).await,
            };
            Ok(done(Some(KeptMade {
                block: first_block(
                    created
                        .get("initial_windows")
                        .and_then(Value::as_array)
                        .and_then(|windows| windows.first())
                        .and_then(|window| window.get("block_ids")),
                ),
                session,
                name: name.filter(|name| !name.is_empty()),
            })))
        }
        RexAction::NewWindow { session } => {
            let created = control
                .request(
                    "session.new_window",
                    Some(json!({ "session_id": session, "layout": shell() })),
                )
                .await?;
            Ok(made(session, &created))
        }
        RexAction::Split {
            session,
            block,
            direction,
        } => {
            let created = control
                .request(
                    "session.new_split",
                    Some(json!({
                        "session_id": session,
                        "anchor_id": block,
                        // Rex calls a split horizontal when its terminals sit side by side.
                        "direction": if matches!(direction, RexSplitSide::Left | RexSplitSide::Right) {
                            "horizontal"
                        } else {
                            "vertical"
                        },
                        "side": if matches!(direction, RexSplitSide::Left | RexSplitSide::Up) {
                            "before"
                        } else {
                            "after"
                        },
                        "layout": shell(),
                    })),
                )
                .await?;
            Ok(made(session, &created))
        }
        RexAction::RenameSession { session, name } => {
            control
                .request(
                    "session.set_label",
                    Some(json!({ "session_id": session, "label": name })),
                )
                .await?;
            Ok(done(None))
        }
        RexAction::RenameWindow {
            session,
            window,
            name,
        } => {
            control
                .request(
                    "session.set_window_label",
                    Some(json!({ "session_id": session, "window_id": window, "label": name })),
                )
                .await?;
            Ok(done(None))
        }
        RexAction::RenameTerminal {
            session,
            block,
            name,
        } => {
            control
                .request(
                    "session.set_block_label",
                    Some(json!({ "session_id": session, "block_id": block, "label": name })),
                )
                .await?;
            Ok(done(None))
        }
        RexAction::CloseTerminal { session, block } => {
            control
                .request(
                    "block.close",
                    Some(json!({ "session_id": session, "block_id": block })),
                )
                .await?;
            Ok(done(None))
        }
        RexAction::CloseWindow { session, window } => {
            control
                .request(
                    "session.close_window",
                    Some(json!({ "session_id": session, "window_id": window })),
                )
                .await?;
            Ok(done(None))
        }
        RexAction::EndSession { session } => {
            control
                .request("session.destroy", Some(json!({ "session_id": session })))
                .await?;
            Ok(done(None))
        }
    }
}

/// Carry out one action on a running server. `start-server` is a command on the host, not a
/// request. A failure of the connection is an error; what the server refuses is an answer.
pub async fn run_rex_action(
    control: &RexControl,
    action: &RexAction,
) -> Result<KeptActionResponse, RexError> {
    match act(control, action).await {
        Err(error) if !error.is_connection() => Ok(KeptActionResponse {
            ok: false,
            output: error.message,
            made: None,
        }),
        other => other,
    }
}

/// What the panel shows for a host that has Rex: its sessions, or that no server runs.
pub fn rex_environment(status: &RexServerStatus, sessions: Vec<RexSession>) -> RexEnvironment {
    RexEnvironment {
        version: status.version.clone().filter(|version| !version.is_empty()),
        running: status.running,
        sessions,
    }
}
