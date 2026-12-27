//! One hub per window for the sessions the servers of hosts keep running (port of what
//! `client/src/rex-sessions.ts` holds between its functions, with the connections it keeps
//! through `client/src/environments.ts`): the remembered hosts and how current each is, the
//! readings under way, the connections Muxus keeps of its own for the lists, and the logins
//! a person waits for. The rules are in [`super::sessions`]; this holds the state, the
//! timers and the tasks, and calls them.
//!
//! The hub draws nothing and owns no tab. It reads the tabs it was last handed
//! ([`RexHub::sync_tabs`]) and says through [`RexHubEvent`] what is to happen to them and
//! what the person is told or asked. Whoever holds the window applies a [`TabsChange`] to
//! its tabs and hands the tabs back before it returns.
//!
//! What a method starts goes on whether or not anyone waits for its [`Outcome`].

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_lite::future::{or, zip};
use indexmap::IndexMap;
use muxus_core::environments::EnvironmentPortRequest;
use muxus_core::protocol::{
    SessionProfile, SshProfile, TerminalClientMessage, TerminalServerMessage,
};
use muxus_core::rex::{
    KeptActionResponse, KeptMade, RexAction, RexSession, RexTerminalInfo, SessionServer,
};
use muxus_session::environments::EnvironmentSource;
use muxus_session::{ApiResult, Backend, SessionEvent, SessionHandle};
use muxus_store::prefs::state::RexOpenLinks;
use muxus_ui::gpui_kit::{Context, EventEmitter};

use super::RexPrefs;
use super::actions::{
    Asked, RexAnswer, RexAsk, RexDeed, ask_close_rex_terminal, ask_close_rex_window,
    ask_end_rex_session, ask_new_rex_session, ask_rename_rex_session, ask_rename_rex_terminal,
    ask_rename_rex_window,
};
use super::hosts::{
    KeptFound, PlaceEdge, RexHostRecord, RexHosts, RexLink, RexLinkState, read_stored_hosts,
    record_keeps_sessions, rex_link_of, rex_record_host, write_stored_hosts,
};
use super::info::rex_terminal_by_id;
use super::open::{
    LinkForward, LinkForwarding, RexOpenContext, RexOpenDecision, RexOpenGate, RexOpenQuestion,
    RexOpenResult, TAB_NOT_CONNECTED,
};
use super::section::RexRequest;
use super::sessions::{
    CloseKept, KeptAction, KeptClose, KeptConnection, KeptReading, LastReading, NEWS_READ_MS,
    NOT_READY_TO_ASK, QUIET_PARALLEL, QuietEnd, QuietTries, ReadFailure, RexHostAdded, TEND_MS,
    TERMINAL_CHANGED, TabRenamed, Unconnected, asked_end, could_not_connect, keeps_rex_current,
    kept_close, look_at_unconnected, no_longer_runs, nothing_to_list, offline_link, open_made,
    open_split, quiet_end, quiet_try_due, read_failure, read_link, refused, retry_unreachable,
    split_side, tab_news, terminal_closed, unread_link,
};
use super::tabs::{
    NOT_CONNECTED, close_tabs, ended_rex_tab_ids, follow_rex_reading, open_rex_session,
    open_rex_terminal, open_rex_window, rex_host_of_tab, rex_session_tab_ids, rex_sibling,
    rex_sibling_made, rex_tab_ids, rex_tabs, tab_kept_source,
};
use crate::features::environments::model::{
    EnvironmentHost, LiveTab, live_connection_for, tab_runs_commands,
};
use crate::features::forwarding::start::{DialAnswer, DialPrompt};
use crate::state::tabs::{TabStatus, TabsState, TerminalTab};
use crate::state::workspace_layout::PaneDirection;

fn said(text: &Option<String>) -> Option<&str> {
    text.as_deref().filter(|text| !text.is_empty())
}

// ---------------------------------------------------------------------------
// What comes later
// ---------------------------------------------------------------------------

/// Something that is known later, as the backend answers in its own time.
pub type Later<T> = Pin<Box<dyn Future<Output = T>>>;

struct Settling<T> {
    value: Option<T>,
    waiting: Vec<async_channel::Sender<T>>,
}

/// What came of something the hub does in its own time. The work goes on whether or not
/// anyone waits for it, and several may wait for the same.
pub struct Outcome<T>(Rc<RefCell<Settling<T>>>);

impl<T> Clone for Outcome<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T: Clone + 'static> Outcome<T> {
    fn pending() -> Self {
        Self(Rc::new(RefCell::new(Settling {
            value: None,
            waiting: Vec::new(),
        })))
    }

    /// One that is known already.
    pub fn ready(value: T) -> Self {
        Self(Rc::new(RefCell::new(Settling {
            value: Some(value),
            waiting: Vec::new(),
        })))
    }

    fn settle(&self, value: T) {
        let waiting = {
            let mut settling = self.0.borrow_mut();
            if settling.value.is_some() {
                return;
            }
            settling.value = Some(value.clone());
            std::mem::take(&mut settling.waiting)
        };
        for waiter in waiting {
            let _ = waiter.try_send(value.clone());
        }
    }

    /// What came of it, once it is known.
    pub fn get(&self) -> Option<T> {
        self.0.borrow().value.clone()
    }

    /// Wait for it. Nothing when the window went away first.
    pub fn wait(&self) -> impl Future<Output = Option<T>> + use<T> {
        let known = {
            let mut settling = self.0.borrow_mut();
            match &settling.value {
                Some(value) => Ok(value.clone()),
                None => {
                    let (waiter, settled) = async_channel::bounded(1);
                    settling.waiting.push(waiter);
                    Err(settled)
                }
            }
        };
        async move {
            match known {
                Ok(value) => Some(value),
                Err(settled) => settled.recv().await.ok(),
            }
        }
    }
}

/// A way to give up on something under way.
#[derive(Clone)]
pub struct Abort {
    given_up: async_channel::Sender<()>,
    waits: async_channel::Receiver<()>,
}

impl Default for Abort {
    fn default() -> Self {
        let (given_up, waits) = async_channel::bounded(1);
        Self { given_up, waits }
    }
}

impl Abort {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn abort(&self) {
        self.given_up.close();
    }

    pub fn is_aborted(&self) -> bool {
        self.given_up.is_closed()
    }

    /// Ends once it was given up on.
    pub fn aborted(&self) -> impl Future<Output = ()> + use<> {
        let waits = self.waits.clone();
        async move {
            let _ = waits.recv().await;
        }
    }
}

// ---------------------------------------------------------------------------
// What the hub asks of the backend
// ---------------------------------------------------------------------------

/// A question a login puts to the person, and where its answer goes.
pub struct DialQuestion {
    pub prompt: DialPrompt,
    pub reply: async_channel::Sender<DialAnswer>,
}

/// A connection to a host without a terminal, as it is asked for (`dialProfile`).
pub struct DialRequest {
    pub profile: SshProfile,
    /// A connection nobody asked for: it gets through only where the login asks nothing,
    /// and ends `unanswered` where a person would be asked.
    pub quiet: bool,
    /// The SSH keepalive of the settings, in seconds; none at 0.
    pub keepalive_seconds: f64,
    /// Where the login puts its questions. One that is not answered counts as turned down.
    pub questions: async_channel::Sender<DialQuestion>,
    /// Gives up on a dial still in progress, questions included.
    pub abort: Abort,
}

/// Why a dial did not get through (`DialError`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DialError {
    pub message: String,
    /// A quiet dial stopped where the login would have asked the person something.
    pub unanswered: bool,
    /// Given up on from this side: it was aborted, or the person cancelled the sign-in.
    pub cancelled: bool,
}

impl DialError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            ..Self::default()
        }
    }

    pub fn unanswered(message: impl Into<String>) -> Self {
        Self {
            unanswered: true,
            ..Self::new(message)
        }
    }

    pub fn cancelled(message: impl Into<String>) -> Self {
        Self {
            cancelled: true,
            ..Self::new(message)
        }
    }
}

/// A connection that was made (`DialedConnection`).
pub struct Dialed {
    pub conn_id: String,
    /// Ends when the transport went away by itself, with the server's reason when it gave
    /// one.
    pub closed: Later<Option<String>>,
    /// Lets go of the connection.
    pub close: Box<dyn FnOnce()>,
}

/// What the hub asks of the backend. [`Backend`] answers it; a test answers it itself.
pub trait RexApi {
    /// What a host's Rex and its tmux keep running. `fresh` asks the host itself where a
    /// reading of the last seconds would do.
    fn sessions(&self, source: EnvironmentSource, fresh: bool) -> Later<ApiResult<KeptReading>>;
    /// Ask the server that keeps a session for something.
    fn act(
        &self,
        source: EnvironmentSource,
        action: KeptAction,
    ) -> Later<ApiResult<KeptActionResponse>>;
    /// Connect to a host without a terminal.
    fn dial(&self, request: DialRequest) -> Later<Result<Dialed, DialError>>;
    /// Open a port of the far side of a connection on this computer, and say which.
    fn forward(&self, conn_id: String, target: LinkForward) -> Later<Result<u16, String>>;
    /// The remembered hosts as they are stored.
    fn stored_hosts(&self) -> Later<ApiResult<Option<String>>>;
    fn store_hosts(&self, stored: String) -> Later<ApiResult<()>>;
}

impl RexApi for Backend {
    fn sessions(&self, source: EnvironmentSource, fresh: bool) -> Later<ApiResult<KeptReading>> {
        let backend = self.clone();
        Box::pin(async move {
            let (rex, tmux) = zip(
                backend.rex_sessions(source.clone(), fresh),
                backend.tmux_sessions(source, fresh),
            )
            .await;
            Ok(KeptReading {
                rex: rex?,
                tmux: tmux?,
            })
        })
    }

    fn act(
        &self,
        source: EnvironmentSource,
        action: KeptAction,
    ) -> Later<ApiResult<KeptActionResponse>> {
        let backend = self.clone();
        Box::pin(async move {
            match action {
                KeptAction::Rex(action) => backend.rex_action(source, action).await,
                KeptAction::Tmux(action) => backend.tmux_action(source, action).await,
            }
        })
    }

    fn dial(&self, request: DialRequest) -> Later<Result<Dialed, DialError>> {
        Box::pin(dial(self.clone(), request))
    }

    fn forward(&self, conn_id: String, target: LinkForward) -> Later<Result<u16, String>> {
        let backend = self.clone();
        Box::pin(async move {
            backend
                .environment_port(
                    &conn_id,
                    EnvironmentPortRequest {
                        host: target.target.to_owned(),
                        port: target.port,
                        same_port: Some(true),
                    },
                )
                .await
                .map(|forward| forward.local_port)
                .map_err(|error| error.message)
        })
    }

    fn stored_hosts(&self) -> Later<ApiResult<Option<String>>> {
        let backend = self.clone();
        Box::pin(async move { read_stored_hosts(&backend).await })
    }

    fn store_hosts(&self, stored: String) -> Later<ApiResult<()>> {
        let backend = self.clone();
        Box::pin(async move { write_stored_hosts(&backend, &stored).await })
    }
}

/// A dial under way. Given up on, its session ends rather than waits for a window.
struct Dialing(Option<SessionHandle>);

impl Drop for Dialing {
    fn drop(&mut self) {
        if let Some(handle) = &self.0 {
            handle.close();
        }
    }
}

fn or_else(last_status: &str, otherwise: &str) -> String {
    if last_status.is_empty() {
        otherwise.to_owned()
    } else {
        last_status.to_owned()
    }
}

/// `dialProfile`: an SSH transport with no terminal attached, with the same sign-in round
/// trips as a terminal connection.
async fn dial(backend: Backend, request: DialRequest) -> Result<Dialed, DialError> {
    if request.abort.is_aborted() {
        return Err(DialError::cancelled("cancelled"));
    }
    let mut profile = SshProfile {
        environment: None,
        ..request.profile
    };
    // A disabled keepalive is left out, so a stale value can never outvote it.
    profile.keepalive_interval_seconds =
        (request.keepalive_seconds > 0.).then(|| request.keepalive_seconds.round() as u32);
    let mut dialing = Dialing(Some(backend.open_session(TerminalClientMessage::Dial {
        profile,
        quiet: request.quiet.then_some(true),
    })));
    let abort = request.abort.clone();
    let conn_id = match &dialing.0 {
        Some(handle) => {
            or(sign_in(handle, &request.questions), async move {
                abort.aborted().await;
                Err(DialError::cancelled("cancelled"))
            })
            .await?
        }
        None => return Err(DialError::new("connection failed")),
    };
    let Some(handle) = dialing.0.take().map(Arc::new) else {
        return Err(DialError::new("connection failed"));
    };
    let watched = handle.clone();
    Ok(Dialed {
        conn_id,
        closed: Box::pin(async move {
            let mut reason = None;
            while let Some(event) = watched.next_event().await {
                match event {
                    SessionEvent::Message(TerminalServerMessage::Exit { message, .. }) => {
                        reason = message.filter(|message| !message.is_empty());
                    }
                    SessionEvent::Closed { .. } => break,
                    _ => {}
                }
            }
            reason
        }),
        close: Box::new(move || handle.close()),
    })
}

/// The sign-in of a dial: the id of the connection once it is ready.
async fn sign_in(
    handle: &SessionHandle,
    questions: &async_channel::Sender<DialQuestion>,
) -> Result<String, DialError> {
    enum Step {
        Event(Option<Box<SessionEvent>>),
        Answer(Option<DialAnswer>),
    }
    let next = async || Step::Event(handle.next_event().await.map(Box::new));
    let ask = |prompt: DialPrompt| {
        let (reply, answer) = async_channel::bounded(1);
        let _ = questions.try_send(DialQuestion { prompt, reply });
        answer
    };
    let mut last_status = String::new();
    // The answer to the question on screen, and whether it is about the host's key.
    let mut waiting: Option<(async_channel::Receiver<DialAnswer>, bool)> = None;
    loop {
        let step = match &waiting {
            Some((answer, _)) => or(async { Step::Answer(answer.recv().await.ok()) }, next()).await,
            None => next().await,
        };
        match step {
            Step::Answer(answer) => {
                let host_key = waiting.take().is_some_and(|(_, host_key)| host_key);
                if host_key {
                    handle.send(TerminalClientMessage::HostKeyResponse {
                        accept: matches!(answer, Some(DialAnswer::HostKey(true))),
                    });
                } else if let Some(DialAnswer::Auth(Some(response))) = answer {
                    handle.send(TerminalClientMessage::AuthResponse(response));
                } else {
                    return Err(DialError::cancelled("authentication cancelled"));
                }
            }
            Step::Event(event) => match event.map(|event| *event) {
                None | Some(SessionEvent::Closed { .. }) => {
                    return Err(DialError::new(or_else(
                        &last_status,
                        "connection closed before it was ready",
                    )));
                }
                Some(SessionEvent::Message(message)) => match message {
                    TerminalServerMessage::Status { message, .. } => last_status = message,
                    TerminalServerMessage::AuthPrompt(info) => {
                        waiting = Some((ask(DialPrompt::Auth(info)), false));
                    }
                    TerminalServerMessage::HostKey(challenge) => {
                        waiting = Some((ask(DialPrompt::HostKey(challenge)), true));
                    }
                    TerminalServerMessage::Ready { conn_id, .. } => return Ok(conn_id),
                    TerminalServerMessage::Exit {
                        message,
                        unanswered,
                        ..
                    } => {
                        return Err(DialError {
                            message: message
                                .filter(|message| !message.is_empty())
                                .unwrap_or_else(|| or_else(&last_status, "connection failed")),
                            unanswered: unanswered == Some(true),
                            cancelled: false,
                        });
                    }
                    _ => {}
                },
                Some(_) => {}
            },
        }
    }
}

// ---------------------------------------------------------------------------
// What the hub says
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToastKind {
    Info,
    Warning,
    Error,
}

/// Something the person is told (`showToast`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RexToast {
    pub kind: ToastKind,
    pub message: String,
    pub details: Option<String>,
}

/// A change to the tabs of the window, for whoever holds them to apply.
#[derive(Debug, Clone, PartialEq)]
pub enum TabsChange {
    /// Open a session: its focused window as the server arranged it.
    OpenSession {
        host: EnvironmentHost,
        session: RexSession,
    },
    /// Attach to one terminal in a tab, or bring the tab that already shows it to the front.
    OpenTerminal {
        host: EnvironmentHost,
        session: RexSession,
        terminal: RexTerminalInfo,
    },
    /// Open one window of a session.
    OpenWindow {
        host: EnvironmentHost,
        session: RexSession,
        window: String,
    },
    /// Open the terminal an action made.
    OpenMade {
        host: EnvironmentHost,
        made: KeptMade,
        server: SessionServer,
        session: Option<RexSession>,
    },
    /// Open the terminal a split made, beside the tab that shows the one it was split from.
    OpenSplit {
        host: EnvironmentHost,
        session: RexSession,
        terminal: String,
        direction: PaneDirection,
        made: KeptMade,
    },
    /// Close tabs. The person was asked about their unsaved files.
    Close { ids: Vec<String> },
    /// Close the tabs whose session or terminal was ended, where they are still attached to
    /// what they showed.
    CloseEnded(Box<KeptClose>),
    /// A tab asks for its session by another name.
    Renamed(TabRenamed),
    /// The tabs of a host follow what was read of it: their names, and terminals that are
    /// gone.
    Follow(Box<RexHostRecord>),
}

impl TabsChange {
    pub fn apply(&self, tabs: &mut TabsState) {
        match self {
            TabsChange::OpenSession { host, session } => open_rex_session(tabs, host, session),
            TabsChange::OpenTerminal {
                host,
                session,
                terminal,
            } => {
                open_rex_terminal(tabs, host, session, terminal);
            }
            TabsChange::OpenWindow {
                host,
                session,
                window,
            } => {
                if let Some(window) = session.windows.iter().find(|item| item.id == *window) {
                    open_rex_window(tabs, host, session, window);
                }
            }
            TabsChange::OpenMade {
                host,
                made,
                server,
                session,
            } => {
                open_made(tabs, host, made, *server, session.as_ref(), None);
            }
            TabsChange::OpenSplit {
                host,
                session,
                terminal,
                direction,
                made,
            } => {
                open_split(tabs, host, session, terminal, *direction, made);
            }
            TabsChange::Close { ids } => {
                close_tabs(tabs, ids);
            }
            TabsChange::CloseEnded(close) => {
                let ids = close.ended(&tabs.tabs);
                for id in ids {
                    tabs.close(&id);
                }
            }
            TabsChange::Renamed(renamed) => renamed.apply(tabs),
            TabsChange::Follow(record) => follow_rex_reading(tabs, record),
        }
    }

    /// The host on which this opens a tab.
    fn opens_on(&self) -> Option<&EnvironmentHost> {
        match self {
            TabsChange::OpenSession { host, .. }
            | TabsChange::OpenTerminal { host, .. }
            | TabsChange::OpenWindow { host, .. }
            | TabsChange::OpenMade { host, .. }
            | TabsChange::OpenSplit { host, .. } => Some(host),
            _ => None,
        }
    }
}

/// What the hub asks of whoever holds the window. That its hosts or their links changed it
/// says the way every entity does: observe it.
pub enum RexHubEvent {
    /// Tell the person.
    Toast(RexToast),
    /// Apply this to the tabs, and hand them back with [`RexHub::sync_tabs`] before returning.
    Tabs(Box<TabsChange>),
    /// A login a person asked for puts a question to them; the answer goes on `reply`
    /// (dropping it turns the question down).
    Prompt {
        id: u64,
        prompt: DialPrompt,
        reply: async_channel::Sender<DialAnswer>,
    },
    /// The login gave up: the question `id` is taken back.
    PromptWithdrawn { id: u64 },
    /// Tabs are about to close: settle their unsaved remote files
    /// (`confirmDiscardRemoteEditors`), and say on `reply` whether they may go.
    DiscardEditors {
        tab_ids: Vec<String>,
        reply: async_channel::Sender<bool>,
    },
    /// A host was read: the panel's entry for it, when it has one, follows
    /// ([`KeptReading::panel_after`]).
    Read {
        host: EnvironmentHost,
        reading: KeptReading,
    },
    /// The connection kept to a host is gone: what the panel showed over it is not current
    /// any more (`markDisconnected`). `reason` is the server's, when it went away by itself.
    Disconnected { key: String, reason: Option<String> },
    /// Send this to the session of a tab: the answer to the program that asked for a link.
    Reply {
        tab_id: String,
        message: TerminalClientMessage,
    },
    /// Ask whether a link a program asked for is opened; the answer goes to
    /// [`RexHub::rex_open_answered`].
    AskLink {
        tab_id: String,
        question: RexOpenQuestion,
    },
    /// Open this link in the browser.
    OpenLink(String),
    /// Set the `rexOpenLinks` preference: the box of the question was ticked.
    SetOpenLinks(RexOpenLinks),
    /// Ask which WSL distributions run now (`refreshWslDistributions`): something was just
    /// started in one, or one turned out to have stopped. The answer comes back with
    /// [`RexHub::set_wsl_running`].
    ReadWsl,
}

// ---------------------------------------------------------------------------
// The hub
// ---------------------------------------------------------------------------

/// How a login's questions are answered.
pub enum DialHandlers {
    /// A connection nobody asked for: it joins a transport that is already up, such as a
    /// tab's, or logs in where nothing is asked. Its questions are turned down.
    Quiet,
    /// Somebody waits for it and answers its questions.
    Asked(async_channel::Sender<DialQuestion>),
}

/// A connection of Muxus's own to a host, for its sessions.
struct Kept {
    id: u64,
    conn_id: String,
    close: Option<Box<dyn FnOnce()>>,
}

impl Drop for Kept {
    fn drop(&mut self) {
        if let Some(close) = self.close.take() {
            close();
        }
    }
}

/// An attempt to keep a connection that is under way. A quiet one gives way to one a
/// person waits for.
struct Keeping {
    id: u64,
    quiet: bool,
    run: Outcome<KeptConnection>,
    abort: Abort,
}

/// A login a person asked for that is under way: a second request for the host waits for
/// the first.
struct Asking {
    id: u64,
    abort: Abort,
    done: Outcome<bool>,
}

/// What an action that worked is followed by.
type Then = Box<dyn FnOnce(&mut RexHub, &KeptActionResponse, &mut Context<RexHub>)>;

fn system_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as i64)
}

fn live_tabs(tabs: &[TerminalTab]) -> Vec<LiveTab> {
    tabs.iter()
        .map(|tab| LiveTab {
            profile: tab.profile.clone(),
            connected: tab.status == TabStatus::Connected,
            conn_id: tab.conn_id.clone(),
            runs_commands: tab_runs_commands(tab.system_open_ssh, tab.sftp_available),
        })
        .collect()
}

pub struct RexHub {
    api: Rc<dyn RexApi>,
    /// Milliseconds since the epoch.
    clock: Rc<dyn Fn() -> i64>,
    started: (Instant, i64),
    hosts: RexHosts,
    loaded: bool,
    saving: bool,
    save_again: bool,
    prefs: RexPrefs,
    keepalive_seconds: f64,
    /// The tabs of the window as they were last handed in.
    tabs: TabsState,
    live: Vec<LiveTab>,
    /// Hosts on which a tab was just asked to open, until the tabs come back.
    opening: HashSet<String>,
    /// Whether the window can put a login's questions to the person yet.
    can_ask: bool,
    next_id: u64,

    /// The hosts the lists on screen show.
    watched: Vec<EnvironmentHost>,
    visible: bool,
    tending: bool,

    reading: HashSet<String>,
    /// Readings in a row that failed over a connection that still looks up, by host key.
    failed_readings: HashMap<String, u32>,
    last_readings: HashMap<String, LastReading>,
    /// Hosts with a reading on the way for news, and whether more news came in since it was
    /// asked for.
    news_reads: HashMap<String, bool>,

    /// Connections that stay whatever is on screen, by host key: the lists show a host's
    /// sessions whether or not a tab is open to it, and read them over these.
    kept: HashMap<String, Kept>,
    /// The connections the Workloads panel dialed, by host key: a host's sessions are read
    /// over one while the panel holds it (`dials` of `client/src/environments.ts`).
    panel: HashMap<String, String>,
    keeping: HashMap<String, Keeping>,
    quiet_tries: HashMap<String, QuietTries>,
    quiet_running: usize,
    /// Hosts the person disconnected from: nothing connects to them again in the background
    /// until they ask for the host, by connecting or by opening one of its sessions. Kept
    /// for this run only.
    released: HashSet<String>,
    /// The WSL distributions that run now, by name in lower case (`wslRunning`).
    wsl_running: HashSet<String>,
    asking: HashMap<String, Asking>,
    /// The tab connection last tried to hold on to, by host key, so one that cannot be
    /// shared is tried once.
    adoption_tried: HashMap<String, String>,
    /// A read, attach or command may share a single login with another action.
    active_requests: HashMap<String, usize>,
    /// Hosts whose login waits for a tab that is opening to take it over.
    handoffs: HashMap<String, EnvironmentHost>,

    links: RexOpenGate,
    /// The tabs whose question about a link is on screen.
    link_contexts: HashMap<String, RexOpenContext>,
}

impl EventEmitter<RexHubEvent> for RexHub {}

impl RexHub {
    /// A hub over `api`. What is remembered of the hosts is read from where it is stored.
    pub fn new(api: Rc<dyn RexApi>, cx: &mut Context<Self>) -> Self {
        let stored = api.stored_hosts();
        cx.spawn(async move |this, cx| {
            let stored = stored.await.ok().flatten();
            let _ = this.update(cx, |hub, cx| hub.stored_changed(stored.as_deref(), cx));
        })
        .detach();
        let now = system_now();
        Self {
            api,
            clock: Rc::new(system_now),
            started: (Instant::now(), now),
            hosts: RexHosts::default(),
            loaded: false,
            saving: false,
            save_again: false,
            prefs: RexPrefs::default(),
            keepalive_seconds: 0.,
            tabs: TabsState::default(),
            live: Vec::new(),
            opening: HashSet::new(),
            can_ask: false,
            next_id: 0,
            watched: Vec::new(),
            visible: true,
            tending: false,
            reading: HashSet::new(),
            failed_readings: HashMap::new(),
            last_readings: HashMap::new(),
            news_reads: HashMap::new(),
            kept: HashMap::new(),
            panel: HashMap::new(),
            keeping: HashMap::new(),
            quiet_tries: HashMap::new(),
            quiet_running: 0,
            released: HashSet::new(),
            wsl_running: HashSet::new(),
            asking: HashMap::new(),
            adoption_tried: HashMap::new(),
            active_requests: HashMap::new(),
            handoffs: HashMap::new(),
            links: RexOpenGate::default(),
            link_contexts: HashMap::new(),
        }
    }

    /// Take the time from `clock` (milliseconds since the epoch) instead of the computer's.
    pub fn set_clock(&mut self, clock: Rc<dyn Fn() -> i64>) {
        self.started = (Instant::now(), clock());
        self.clock = clock;
    }

    fn now(&self) -> i64 {
        (self.clock)()
    }

    /// The clock as the moment the rules of links take.
    fn instant(&self) -> Instant {
        let (at, then) = self.started;
        at + Duration::from_millis((self.now() - then).max(0) as u64)
    }

    fn id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    // -----------------------------------------------------------------------
    // The model
    // -----------------------------------------------------------------------

    /// The remembered hosts with their sessions, their order, the folded groups, and how
    /// current each host is.
    pub fn hosts(&self) -> &RexHosts {
        &self.hosts
    }

    /// How current a host's sessions are.
    pub fn link(&self, host: &EnvironmentHost) -> RexLink {
        rex_link_of(&self.hosts.links, host)
    }

    /// Whether what is stored of the hosts was read yet.
    pub fn loaded(&self) -> bool {
        self.loaded
    }

    pub fn prefs(&self) -> &RexPrefs {
        &self.prefs
    }

    /// Whether a host is being read right now.
    pub fn is_reading(&self, key: &str) -> bool {
        self.reading.contains(key)
    }

    /// Whether Muxus holds a connection of its own to the host for its sessions
    /// (`rexConnectionKept`).
    pub fn rex_connection_kept(&self, key: &str) -> bool {
        self.kept.contains_key(key)
    }

    /// The connection kept to a host, for whoever else may read over it.
    pub fn kept_connection(&self, key: &str) -> Option<&str> {
        self.kept.get(key).map(|kept| kept.conn_id.as_str())
    }

    /// The WSL distributions that run now (`wslRunning`): the installed ones that were not
    /// said to be stopped. One that runs is read as this computer is; one that does not is
    /// started only by what a person asks of it.
    pub fn set_wsl_running(
        &mut self,
        names: impl IntoIterator<Item = String>,
        cx: &mut Context<Self>,
    ) {
        let running: HashSet<String> = names.into_iter().map(|name| name.to_lowercase()).collect();
        if self.wsl_running != running {
            self.wsl_running = running;
            cx.notify();
        }
    }

    /// A WSL distribution stopped (the WSL effect of `useEnvironmentDiscovery`): nothing it
    /// kept running is left, and nothing of it can be read.
    pub fn wsl_stopped(&mut self, key: &str, cx: &mut Context<Self>) {
        let now = self.now();
        self.change_hosts(cx, |hosts| hosts.stopped(key, now));
        if self.hosts.hosts.contains_key(key) {
            self.set_link(key, RexLink::new(RexLinkState::Offline), cx);
        }
    }

    fn wsl_runs(&self, distribution: &str) -> bool {
        self.wsl_running.contains(&distribution.to_lowercase())
    }

    /// Whether Muxus can read the host now without connecting: this computer, a WSL
    /// distribution that runs, a connected tab, or a connection of its own
    /// (`hostConnected`).
    pub fn host_connected(&self, host: &EnvironmentHost) -> bool {
        if let Some(distribution) = said(&host.wsl) {
            return self.wsl_runs(distribution);
        }
        host.profile.is_none()
            || self.panel.contains_key(&host.key)
            || self.kept.contains_key(&host.key)
            || live_connection_for(&self.live, host).is_some()
    }

    /// The connections kept to hosts for their sessions, by host key, for whoever else may
    /// read over them.
    pub fn kept_connections(&self) -> HashMap<String, String> {
        self.kept
            .iter()
            .map(|(key, kept)| (key.clone(), kept.conn_id.clone()))
            .collect()
    }

    /// Whether the lists show the host's sessions and are to keep them current
    /// (`keepsRexCurrent`).
    pub fn keeps_rex_current(&self, key: &str) -> bool {
        self.keeps_current(key)
    }

    /// The connections the Workloads panel holds, whenever they changed: a host's sessions
    /// are read over one of them rather than over a login of their own.
    pub fn set_panel_connections(&mut self, panel: HashMap<String, String>) {
        self.panel = panel;
    }

    /// Where to run a host's tools over what is connected already (`environmentSource`
    /// without dialing).
    fn source_of(&self, host: &EnvironmentHost) -> Option<EnvironmentSource> {
        // A stopped distribution is started only for something a person asked for.
        if let Some(distribution) = said(&host.wsl) {
            return self
                .wsl_runs(distribution)
                .then(|| EnvironmentSource::wsl(distribution));
        }
        if host.profile.is_none() {
            return Some(EnvironmentSource::Local);
        }
        if let Some(live) = live_connection_for(&self.live, host) {
            return Some(EnvironmentSource::ssh(live));
        }
        if let Some(dialed) = self.panel.get(&host.key) {
            return Some(EnvironmentSource::ssh(dialed.clone()));
        }
        self.kept
            .get(&host.key)
            .map(|kept| EnvironmentSource::ssh(kept.conn_id.clone()))
    }

    fn keeps_current(&self, key: &str) -> bool {
        keeps_rex_current(self.hosts.hosts.get(key), self.prefs.rex_stay_connected)
    }

    /// Whether the background keeps the host connected.
    fn monitoring(&self, host: &EnvironmentHost) -> bool {
        host.system_open_ssh != Some(true)
            && !self.released.contains(&host.key)
            && self.keeps_current(&host.key)
    }

    // -----------------------------------------------------------------------
    // What the window hands in
    // -----------------------------------------------------------------------

    /// The tabs of the window, whenever they changed and after every [`TabsChange`].
    pub fn sync_tabs(&mut self, tabs: &TabsState, cx: &mut Context<Self>) {
        self.opening.clear();
        if self.tabs != *tabs {
            self.tabs = tabs.clone();
            self.live = live_tabs(&self.tabs.tabs);
        }
        // A tab that was opening attached, failed or closed: its login is let go.
        let waiting: Vec<EnvironmentHost> = self.handoffs.values().cloned().collect();
        for host in waiting {
            if self.attaching(&host) {
                continue;
            }
            self.handoffs.remove(&host.key);
            self.release_after_use(&host, cx);
        }
    }

    /// The preferences, at the start and whenever they changed. A settings window can turn
    /// monitoring off while no list is on screen.
    pub fn set_prefs(&mut self, prefs: RexPrefs, cx: &mut Context<Self>) {
        let previous = std::mem::replace(&mut self.prefs, prefs);
        if !previous.rex_stay_connected || self.prefs.rex_stay_connected {
            return;
        }
        let kept: Vec<String> = self.kept.keys().cloned().collect();
        for key in kept {
            if let Some(host) = self.hosts.hosts.get(&key).map(rex_record_host) {
                self.release_after_use(&host, cx);
            }
        }
    }

    /// The SSH keepalive of the settings, sent with the hub's own dials.
    pub fn set_keepalive(&mut self, seconds: f64) {
        self.keepalive_seconds = seconds;
    }

    /// Whether the window can put a login's questions to the person
    /// (`setWindowPromptHost`).
    pub fn set_can_ask(&mut self, can_ask: bool) {
        self.can_ask = can_ask;
    }

    /// What is stored of the hosts, at the start and whenever another window wrote it.
    pub fn stored_changed(&mut self, stored: Option<&str>, cx: &mut Context<Self>) {
        let before = self.hosts.hosts.clone();
        let rehydrated = self.hosts.rehydrate(stored);
        self.loaded = true;
        if rehydrated.migrated {
            self.persist(cx);
        }
        if rehydrated.changed {
            self.hosts_changed(&before, cx);
        }
        cx.notify();
    }

    /// Read what is stored of the hosts again: another window may have written it.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let stored = self.api.stored_hosts();
        cx.spawn(async move |this, cx| {
            if let Ok(stored) = stored.await {
                let _ = this.update(cx, |hub, cx| hub.stored_changed(stored.as_deref(), cx));
            }
        })
        .detach();
    }

    // -----------------------------------------------------------------------
    // The remembered hosts
    // -----------------------------------------------------------------------

    fn persist(&mut self, cx: &mut Context<Self>) {
        if self.saving {
            self.save_again = true;
            return;
        }
        self.saving = true;
        let written = self.api.store_hosts(self.hosts.stored());
        cx.spawn(async move |this, cx| {
            let _ = written.await;
            let _ = this.update(cx, |hub, cx| {
                hub.saving = false;
                if std::mem::take(&mut hub.save_again) {
                    hub.persist(cx);
                }
            });
        })
        .detach();
    }

    /// Change what is remembered, keep it for the next run, and let what depends on it
    /// follow.
    fn change_hosts(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut RexHosts) -> bool,
    ) -> bool {
        let before = self.hosts.hosts.clone();
        if !change(&mut self.hosts) {
            return false;
        }
        self.persist(cx);
        self.hosts_changed(&before, cx);
        true
    }

    fn hosts_changed(&mut self, before: &IndexMap<String, RexHostRecord>, cx: &mut Context<Self>) {
        // Monitoring was turned off, or the host was hidden or forgotten: here, or in a
        // second window.
        let kept: Vec<String> = self.kept.keys().cloned().collect();
        for key in kept {
            if let Some(earlier) = before.get(&key)
                && self.hosts.hosts.get(&key) != Some(earlier)
                && !self.keeps_current(&key)
            {
                self.release_after_use(&rex_record_host(earlier), cx);
            }
        }
        let followed: Vec<RexHostRecord> = self
            .hosts
            .hosts
            .iter()
            .filter(|(key, record)| {
                before
                    .get(*key)
                    .is_some_and(|earlier| earlier.sessions != record.sessions)
            })
            .map(|(_, record)| record.clone())
            .collect();
        for record in followed {
            self.change_tabs(TabsChange::Follow(Box::new(record)), cx);
        }
        cx.notify();
    }

    fn set_link(&mut self, key: &str, link: RexLink, cx: &mut Context<Self>) {
        if self.hosts.set_link(key, link) {
            cx.notify();
        }
    }

    fn change_tabs(&mut self, change: TabsChange, cx: &mut Context<Self>) {
        if let Some(host) = change.opens_on() {
            self.opening.insert(host.key.clone());
        }
        cx.emit(RexHubEvent::Tabs(Box::new(change)));
    }

    fn toast(
        &mut self,
        kind: ToastKind,
        message: impl Into<String>,
        details: Option<String>,
        cx: &mut Context<Self>,
    ) {
        cx.emit(RexHubEvent::Toast(RexToast {
            kind,
            message: message.into(),
            details,
        }));
    }

    /// What a reading of everything a host runs said of its session servers
    /// (`discoverHost`): the panel came across them, so the lists show them.
    pub fn remember(&mut self, host: &EnvironmentHost, found: &KeptFound, cx: &mut Context<Self>) {
        let now = self.now();
        self.change_hosts(cx, |hosts| hosts.remember(host, found, now));
        // It was read just now, so it is connected.
        if self.hosts.hosts.contains_key(&host.key) {
            self.set_link(&host.key, RexLink::new(RexLinkState::Live), cx);
        }
    }

    /// The list itself, for a case to arrange what an earlier run or look left behind.
    #[cfg(test)]
    pub(crate) fn hosts_mut(&mut self) -> &mut RexHosts {
        &mut self.hosts
    }

    /// Take a host out of the sidebar, or put it back. One that is taken out is no longer
    /// kept connected.
    pub fn set_hidden(&mut self, key: &str, hidden: bool, cx: &mut Context<Self>) {
        self.change_hosts(cx, |hosts| hosts.set_hidden(key, hidden));
        if hidden {
            self.stop_keeping_rex(key, cx);
        }
    }

    /// Forget a host and what was read of it.
    pub fn forget_host(&mut self, key: &str, cx: &mut Context<Self>) {
        self.change_hosts(cx, |hosts| hosts.forget(key));
        self.stop_keeping_rex(key, cx);
    }

    /// Fold or unfold a group of the lists.
    pub fn set_collapsed(&mut self, key: &str, collapsed: bool, cx: &mut Context<Self>) {
        self.change_hosts(cx, |hosts| hosts.set_collapsed(key, collapsed));
    }

    /// Move one of a host's sessions to sit before or after another of them.
    pub fn place_session(
        &mut self,
        key: &str,
        session: &str,
        target: &str,
        edge: PlaceEdge,
        cx: &mut Context<Self>,
    ) {
        self.change_hosts(cx, |hosts| hosts.place_session(key, session, target, edge));
    }

    /// A host that was only typed has been saved: what was read of it goes on under the
    /// saved host.
    pub fn adopt_host(&mut self, from: &str, host: &EnvironmentHost, cx: &mut Context<Self>) {
        self.change_hosts(cx, |hosts| hosts.adopt(from, host));
    }

    // -----------------------------------------------------------------------
    // News from a tab's server
    // -----------------------------------------------------------------------

    /// The server of the session a tab shows said that something about it changed
    /// (`TerminalServerMessage::KeptSession`, `rexTabNews`).
    pub fn rex_tab_news(&mut self, tab_id: &str, name: Option<&str>, cx: &mut Context<Self>) {
        let Some(news) = tab_news(&self.tabs.tabs, &self.hosts, tab_id, name) else {
            return;
        };
        if let Some(renamed) = news.renamed {
            self.change_tabs(TabsChange::Renamed(renamed), cx);
        }
        if let Some(host) = news.host {
            self.read_for_news(&host, cx);
        }
    }

    fn read_for_news(&mut self, host: &EnvironmentHost, cx: &mut Context<Self>) {
        if let Some(again) = self.news_reads.get_mut(&host.key) {
            *again = true;
            return;
        }
        // A reading that is on its way may have been taken before the news.
        let again = self.reading.contains(&host.key);
        self.news_reads.insert(host.key.clone(), again);
        let waited = cx
            .background_executor()
            .timer(Duration::from_millis(NEWS_READ_MS));
        let later = host.clone();
        cx.spawn(async move |this, cx| {
            waited.await;
            let _ = this.update(cx, |hub, cx| {
                if hub.news_reads.remove(&later.key) == Some(true) {
                    hub.read_for_news(&later, cx);
                }
            });
        })
        .detach();
        self.refresh_rex(host, false, cx);
    }

    // -----------------------------------------------------------------------
    // Reading
    // -----------------------------------------------------------------------

    /// Read what a host keeps running again, in Rex and in tmux, over whatever connection
    /// there is (`refreshRex`). The result is what the lists show and is kept for the next
    /// run. `fresh` asks the host itself where a reading of the last seconds would do.
    /// Nothing is read while a reading of the host is under way.
    pub fn refresh_rex(
        &mut self,
        host: &EnvironmentHost,
        fresh: bool,
        cx: &mut Context<Self>,
    ) -> Outcome<()> {
        if self.reading.contains(&host.key) {
            return Outcome::ready(());
        }
        let Some(source) = self.source_of(host) else {
            if said(&host.wsl).is_some() {
                let now = self.now();
                self.change_hosts(cx, |hosts| hosts.stopped(&host.key, now));
            }
            if self
                .hosts
                .links
                .get(&host.key)
                .is_some_and(|link| link.state == RexLinkState::Live)
            {
                self.set_link(&host.key, RexLink::new(RexLinkState::Offline), cx);
            }
            return Outcome::ready(());
        };
        self.reading.insert(host.key.clone());
        let read = self.api.sessions(source.clone(), fresh);
        let host = host.clone();
        let done = Outcome::pending();
        let settled = done.clone();
        cx.spawn(async move |this, cx| {
            let result = read.await;
            let _ = this.update(cx, |hub, cx| {
                hub.was_read(&host, &source, result, cx);
                hub.reading.remove(&host.key);
            });
            settled.settle(());
        })
        .detach();
        done
    }

    fn was_read(
        &mut self,
        host: &EnvironmentHost,
        source: &EnvironmentSource,
        result: ApiResult<KeptReading>,
        cx: &mut Context<Self>,
    ) {
        let key = host.key.as_str();
        let reading = match result {
            Ok(reading) => reading,
            Err(error) => {
                if error.status == 409 && matches!(source, EnvironmentSource::Wsl { .. }) {
                    // The distribution stopped since it was last listed, and what it kept
                    // with it.
                    let now = self.now();
                    self.change_hosts(cx, |hosts| hosts.stopped(key, now));
                    self.set_link(key, RexLink::new(RexLinkState::Offline), cx);
                    cx.emit(RexHubEvent::ReadWsl);
                    return;
                }
                match read_failure(&error) {
                    ReadFailure::Gone => self.drop_connection(key, source),
                    ReadFailure::Unread => {
                        let failures = self.failed_readings.entry(key.to_owned()).or_default();
                        *failures += 1;
                        if let Some(link) = unread_link(*failures, &error.message) {
                            self.set_link(key, link, cx);
                        }
                    }
                }
                return;
            }
        };
        self.failed_readings.remove(key);
        let (found, problem) = (reading.found(), reading.problem());
        let now = self.now();
        self.change_hosts(cx, |hosts| hosts.remember(host, &found, now));
        let record = self.hosts.hosts.get(key);
        let (known, keeps) = (record.is_some(), record_keeps_sessions(record));
        self.last_readings.insert(
            key.to_owned(),
            LastReading {
                found: keeps,
                problem: problem.clone(),
            },
        );
        if known || problem.is_some() {
            self.set_link(key, read_link(problem.clone()), cx);
        }
        // Nothing there keeps a session, or no longer: nothing to stay connected for.
        if !keeps && problem.is_none() {
            self.stop_keeping_rex(key, cx);
        }
        cx.emit(RexHubEvent::Read {
            host: host.clone(),
            reading,
        });
    }

    /// Let go of a connection of Muxus's own that turned out to be gone.
    fn drop_connection(&mut self, key: &str, source: &EnvironmentSource) {
        let EnvironmentSource::Ssh { conn_id } = source else {
            return;
        };
        if self
            .kept
            .get(key)
            .is_some_and(|kept| kept.conn_id == *conn_id)
        {
            self.kept.remove(key);
        }
    }

    // -----------------------------------------------------------------------
    // Connections kept for the lists
    // -----------------------------------------------------------------------

    /// Connect to a host without a terminal and keep the connection until it is let go
    /// (`keepConnection`). An attempt a person waits for replaces a quiet one under way to
    /// the same host; aborting `signal` gives up on an attempt.
    pub fn keep_connection(
        &mut self,
        host: &EnvironmentHost,
        handlers: DialHandlers,
        signal: Option<Abort>,
        cx: &mut Context<Self>,
    ) -> Outcome<KeptConnection> {
        let Some(profile) = host
            .profile
            .clone()
            .filter(|_| host.system_open_ssh != Some(true))
        else {
            return Outcome::ready(KeptConnection {
                reached: self.host_connected(host),
                ..KeptConnection::default()
            });
        };
        if self.kept.contains_key(&host.key) {
            return Outcome::ready(KeptConnection::reached());
        }
        let quiet = matches!(handlers, DialHandlers::Quiet);
        if let Some(pending) = self.keeping.get(&host.key) {
            if quiet || !pending.quiet {
                return pending.run.clone();
            }
            // Somebody asks now: the quiet attempt would only tell them that it was not
            // answered.
            pending.abort.abort();
        }
        let abort = Abort::new();
        if signal.as_ref().is_some_and(Abort::is_aborted) {
            abort.abort();
        }
        let (questions, turned_down) = match handlers {
            DialHandlers::Asked(questions) => (questions, None),
            DialHandlers::Quiet => {
                let (questions, asked) = async_channel::unbounded::<DialQuestion>();
                (questions, Some(asked))
            }
        };
        let dialed = self.api.dial(DialRequest {
            profile,
            quiet,
            keepalive_seconds: self.keepalive_seconds,
            questions,
            abort: abort.clone(),
        });
        let id = self.id();
        let run = Outcome::pending();
        self.keeping.insert(
            host.key.clone(),
            Keeping {
                id,
                quiet,
                run: run.clone(),
                abort: abort.clone(),
            },
        );
        let settled = run.clone();
        let host = host.clone();
        cx.spawn(async move |this, cx| {
            // Beside the dial: nothing is answered in the background, and giving up on the
            // request gives up on the dial.
            let beside = async {
                let refuse = async {
                    let Some(asked) = turned_down else {
                        return std::future::pending::<Result<Dialed, DialError>>().await;
                    };
                    while let Ok(question) = asked.recv().await {
                        let _ = question.reply.try_send(match question.prompt {
                            DialPrompt::Auth(_) => DialAnswer::Auth(None),
                            DialPrompt::HostKey(_) => DialAnswer::HostKey(false),
                        });
                    }
                    std::future::pending::<Result<Dialed, DialError>>().await
                };
                let give_up = async {
                    let Some(signal) = signal else {
                        return std::future::pending::<Result<Dialed, DialError>>().await;
                    };
                    signal.aborted().await;
                    abort.abort();
                    std::future::pending::<Result<Dialed, DialError>>().await
                };
                or(refuse, give_up).await
            };
            let dialed = or(dialed, beside).await;
            let _ = this.update(cx, |hub, cx| {
                let result = match dialed {
                    Ok(dialed) => {
                        hub.hold(&host, dialed, cx);
                        KeptConnection::reached()
                    }
                    Err(error) => KeptConnection {
                        reached: false,
                        problem: Some(error.message),
                        unanswered: error.unanswered,
                        cancelled: error.cancelled,
                    },
                };
                if hub.keeping.get(&host.key).is_some_and(|run| run.id == id) {
                    hub.keeping.remove(&host.key);
                }
                settled.settle(result);
            });
        })
        .detach();
        run
    }

    /// Keep a connection that was made, and watch for it going away by itself.
    fn hold(&mut self, host: &EnvironmentHost, dialed: Dialed, cx: &mut Context<Self>) {
        let Dialed {
            conn_id,
            closed,
            close,
        } = dialed;
        // Another attempt may have got there first while this one was under way.
        if self.kept.contains_key(&host.key) {
            close();
            return;
        }
        let id = self.id();
        self.kept.insert(
            host.key.clone(),
            Kept {
                id,
                conn_id,
                close: Some(close),
            },
        );
        let host = host.clone();
        cx.spawn(async move |this, cx| {
            let reason = closed.await;
            let _ = this.update(cx, |hub, cx| {
                if hub.kept.get(&host.key).is_none_or(|kept| kept.id != id) {
                    return;
                }
                hub.kept.remove(&host.key);
                cx.emit(RexHubEvent::Disconnected {
                    key: host.key.clone(),
                    reason,
                });
                hub.kept_closed(&host, cx);
            });
        })
        .detach();
        cx.notify();
    }

    /// Take over a connection that was made for something else, such as the panel's when
    /// the panel closes (`releaseEnvironmentDials`): a host the lists keep current needs
    /// the login after that. Whether it was taken; one that was not is closed.
    pub fn take_over(
        &mut self,
        host: &EnvironmentHost,
        dialed: Dialed,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.keeps_current(&host.key) && !self.kept.contains_key(&host.key) {
            self.hold(host, dialed, cx);
            return true;
        }
        (dialed.close)();
        false
    }

    fn release_kept_connection(&mut self, key: &str, cx: &mut Context<Self>) {
        if self.kept.remove(key).is_some() {
            cx.emit(RexHubEvent::Disconnected {
                key: key.to_owned(),
                reason: None,
            });
            cx.notify();
        }
    }

    /// What happens when a connection kept for a host goes away by itself.
    fn kept_closed(&mut self, host: &EnvironmentHost, cx: &mut Context<Self>) {
        // It was up, so it is made again soon, where that takes no answer.
        self.quiet_tries
            .insert(host.key.clone(), QuietTries::reached(self.now()));
        if self.host_connected(host) {
            return;
        }
        let asks = self.asks(&host.key);
        self.set_link(&host.key, offline_link(asks), cx);
    }

    fn asks(&self, key: &str) -> bool {
        self.hosts
            .hosts
            .get(key)
            .is_some_and(|record| record.asks == Some(true))
    }

    /// Whether a tab that was just opened still has to take over the login.
    fn attaching(&self, host: &EnvironmentHost) -> bool {
        if self.opening.contains(&host.key) {
            return true;
        }
        live_connection_for(&self.live, host).is_none()
            && rex_tabs(&self.tabs.tabs, host, None)
                .iter()
                .any(|tab| tab.connect_on_mount && tab.status == TabStatus::Connecting)
    }

    fn release_after_use(&mut self, host: &EnvironmentHost, cx: &mut Context<Self>) {
        let key = host.key.as_str();
        if self.active_requests.contains_key(key)
            || !self.kept.contains_key(key)
            || self.monitoring(host)
        {
            return;
        }
        // A newly opened tab acquires its own SSH lease asynchronously. Keep the login
        // until it attaches, fails or closes so it needn't authenticate twice.
        if self.attaching(host) {
            self.handoffs.insert(key.to_owned(), host.clone());
            return;
        }
        self.stop_keeping_rex(key, cx);
        if !self.host_connected(host) {
            self.set_link(key, RexLink::new(RexLinkState::Offline), cx);
        }
    }

    /// A read, attach or command begins: it may share a single login with another.
    fn enter(&mut self, host: &EnvironmentHost) -> bool {
        if host.profile.is_none() {
            return false;
        }
        *self.active_requests.entry(host.key.clone()).or_default() += 1;
        true
    }

    fn leave(&mut self, host: &EnvironmentHost, cx: &mut Context<Self>) {
        let remaining = self
            .active_requests
            .get(&host.key)
            .map_or(0, |requests| requests.saturating_sub(1));
        if remaining > 0 {
            self.active_requests.insert(host.key.clone(), remaining);
        } else {
            self.active_requests.remove(&host.key);
            self.release_after_use(host, cx);
        }
    }

    /// What came of something done with access to a host, once the access is given back.
    fn leaving<T: Clone + 'static>(
        &mut self,
        host: &EnvironmentHost,
        entered: bool,
        result: Outcome<T>,
        cx: &mut Context<Self>,
    ) -> Outcome<T> {
        if !entered {
            return result;
        }
        let host = host.clone();
        let done = Outcome::pending();
        let settled = done.clone();
        cx.spawn(async move |this, cx| {
            let Some(value) = result.wait().await else {
                return;
            };
            let _ = this.update(cx, |hub, cx| hub.leave(&host, cx));
            settled.settle(value);
        })
        .detach();
        done
    }

    /// Watch a host's sessions even when no terminal is open to it, or stop doing so
    /// (`setRexMonitoring`).
    pub fn set_rex_monitoring(
        &mut self,
        host: &EnvironmentHost,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        if enabled {
            self.released.remove(&host.key);
        }
        self.change_hosts(cx, |hosts| hosts.set_monitoring(&host.key, enabled));
        if enabled {
            self.tend_rex_host(host, cx);
        }
    }

    /// One background login. Nothing on screen says it is under way: only its result shows.
    fn connect_quietly(&mut self, host: &EnvironmentHost, cx: &mut Context<Self>) -> Outcome<bool> {
        let previous = self.quiet_tries.get(&host.key).copied();
        self.quiet_running += 1;
        let kept = self.keep_connection(host, DialHandlers::Quiet, None, cx);
        let host = host.clone();
        let done = Outcome::pending();
        let settled = done.clone();
        cx.spawn(async move |this, cx| {
            let result = kept.wait().await;
            let Ok(read) = this.update(cx, |hub, cx| {
                hub.quiet_running = hub.quiet_running.saturating_sub(1);
                let result = result?;
                if result.reached && !hub.monitoring(&host) {
                    hub.release_after_use(&host, cx);
                    return None;
                }
                if result.reached {
                    hub.quiet_tries
                        .insert(host.key.clone(), QuietTries::reached(hub.now()));
                    hub.change_hosts(cx, |hosts| hosts.set_asks(&host.key, false));
                    return Some(hub.refresh_rex(&host, false, cx));
                }
                match quiet_end(&result, previous.as_ref(), hub.now()) {
                    QuietEnd::Cancelled => {}
                    QuietEnd::Asks { link } => {
                        hub.change_hosts(cx, |hosts| hosts.set_asks(&host.key, true));
                        hub.set_link(&host.key, link, cx);
                    }
                    QuietEnd::Unreachable { tries, link } => {
                        hub.quiet_tries.insert(host.key.clone(), tries);
                        hub.set_link(&host.key, link, cx);
                    }
                }
                None
            }) else {
                return;
            };
            match read {
                Some(read) => {
                    read.wait().await;
                    settled.settle(true);
                }
                None => settled.settle(false),
            }
        })
        .detach();
        done
    }

    /// Read the list on demand: connect to the host, asking what its login needs
    /// (`connectRexHost`). A successful read does not require staying connected.
    pub fn connect_rex_host(
        &mut self,
        host: &EnvironmentHost,
        cx: &mut Context<Self>,
    ) -> Outcome<bool> {
        let entered = self.enter(host);
        let connected = self.ensure_rex_connection(host, cx);
        self.leaving(host, entered, connected, cx)
    }

    fn ensure_rex_connection(
        &mut self,
        host: &EnvironmentHost,
        cx: &mut Context<Self>,
    ) -> Outcome<bool> {
        // Asking for the host takes back an earlier "disconnect".
        self.released.remove(&host.key);
        if self.host_connected(host) {
            return Outcome::ready(true);
        }
        if host.profile.is_none() || host.system_open_ssh == Some(true) {
            return Outcome::ready(false);
        }
        if let Some(under) = self.asking.get(&host.key) {
            return under.done.clone();
        }
        let abort = Abort::new();
        let id = self.id();
        let done = self.asked_connect(host, id, abort.clone(), cx);
        if done.get().is_none() {
            self.asking.insert(
                host.key.clone(),
                Asking {
                    id,
                    abort,
                    done: done.clone(),
                },
            );
        }
        done
    }

    fn asked_connect(
        &mut self,
        host: &EnvironmentHost,
        id: u64,
        signal: Abort,
        cx: &mut Context<Self>,
    ) -> Outcome<bool> {
        if !self.can_ask {
            self.toast(
                ToastKind::Error,
                could_not_connect(host),
                Some(NOT_READY_TO_ASK.to_owned()),
                cx,
            );
            return Outcome::ready(false);
        }
        self.set_link(&host.key, RexLink::new(RexLinkState::Connecting), cx);
        let (questions, asked_of) = async_channel::unbounded::<DialQuestion>();
        let kept = self.keep_connection(
            host,
            DialHandlers::Asked(questions),
            Some(signal.clone()),
            cx,
        );
        let host = host.clone();
        let done = Outcome::pending();
        let settled = done.clone();
        cx.spawn(async move |this, cx| {
            enum Step {
                Ended(Option<KeptConnection>),
                Question(Option<DialQuestion>),
                Answer(Option<DialAnswer>),
                GivenUp,
            }
            // What the login needed from the person decides how the host is treated in the
            // background afterwards.
            let mut asked = false;
            let mut dismissed = false;
            let mut ended = Box::pin(kept.wait());
            let result = loop {
                let step = or(async { Step::Ended((&mut ended).await) }, async {
                    Step::Question(asked_of.recv().await.ok())
                })
                .await;
                let question = match step {
                    Step::Question(Some(question)) => question,
                    // Nobody is left to ask anything: only the end is waited for.
                    Step::Question(None) => break (&mut ended).await,
                    Step::Ended(result) => break result,
                    Step::Answer(_) | Step::GivenUp => continue,
                };
                let (reply, answer) = async_channel::bounded(1);
                let Ok(prompt_id) = this.update(cx, |hub, cx| {
                    let prompt_id = hub.id();
                    cx.emit(RexHubEvent::Prompt {
                        id: prompt_id,
                        prompt: question.prompt.clone(),
                        reply,
                    });
                    prompt_id
                }) else {
                    return;
                };
                let about_key = matches!(question.prompt, DialPrompt::HostKey(_));
                if !about_key {
                    asked = true;
                }
                let step = or(
                    or(async { Step::Answer(answer.recv().await.ok()) }, async {
                        signal.aborted().await;
                        Step::GivenUp
                    }),
                    async { Step::Ended((&mut ended).await) },
                )
                .await;
                if matches!(step, Step::GivenUp | Step::Ended(_)) {
                    // The question is still on screen, and nobody waits for its answer.
                    let _ = this.update(cx, |_, cx| {
                        cx.emit(RexHubEvent::PromptWithdrawn { id: prompt_id })
                    });
                }
                let turned_down = if about_key {
                    DialAnswer::HostKey(false)
                } else {
                    DialAnswer::Auth(None)
                };
                let answer = match step {
                    Step::Ended(result) => {
                        let _ = question.reply.try_send(turned_down);
                        break result;
                    }
                    Step::Answer(Some(answer)) => answer,
                    _ => turned_down,
                };
                match &answer {
                    DialAnswer::Auth(None) => dismissed = true,
                    // A key that was accepted is known from now on: only a refusal leaves
                    // the question open.
                    DialAnswer::HostKey(false) => {
                        asked = true;
                        dismissed = true;
                    }
                    _ => {}
                }
                let _ = question.reply.try_send(answer);
            };
            let Some(result) = result else {
                return;
            };
            let Ok(read) = this.update(cx, |hub, cx| {
                if result.reached {
                    hub.quiet_tries
                        .insert(host.key.clone(), QuietTries::reached(hub.now()));
                    return Some(hub.refresh_rex(&host, false, cx));
                }
                if asked {
                    hub.change_hosts(cx, |hosts| hosts.set_asks(&host.key, true));
                }
                let asks = asked || hub.asks(&host.key);
                let end = asked_end(&host, &result, asked, dismissed, asks);
                hub.set_link(&host.key, end.link, cx);
                if let Some((message, details)) = end.told {
                    hub.toast(ToastKind::Error, message, details, cx);
                }
                None
            }) else {
                return;
            };
            if let Some(read) = &read {
                read.wait().await;
            }
            let _ = this.update(cx, |hub, cx| {
                if read.is_some() {
                    // After the reading: a host that was added just now is only known from
                    // there on.
                    hub.change_hosts(cx, |hosts| hosts.set_asks(&host.key, asked));
                    // Nothing was read over it after all: say so rather than leave
                    // "connecting".
                    if hub
                        .hosts
                        .links
                        .get(&host.key)
                        .is_some_and(|link| link.state == RexLinkState::Connecting)
                    {
                        hub.set_link(&host.key, RexLink::new(RexLinkState::Live), cx);
                    }
                }
                if hub
                    .asking
                    .get(&host.key)
                    .is_some_and(|under| under.id == id)
                {
                    hub.asking.remove(&host.key);
                }
                settled.settle(read.is_some());
            });
        })
        .detach();
        done
    }

    /// Give up on a login the person asked for and is waiting on (`cancelRexConnect`).
    pub fn cancel_rex_connect(&mut self, key: &str) {
        if let Some(under) = self.asking.get(key) {
            under.abort.abort();
        }
    }

    /// Let go of the connection kept for a host's sessions. Tabs keep theirs
    /// (`stopKeepingRex`).
    pub fn stop_keeping_rex(&mut self, key: &str, cx: &mut Context<Self>) {
        self.handoffs.remove(key);
        self.release_kept_connection(key, cx);
        self.quiet_tries.remove(key);
        self.adoption_tried.remove(key);
    }

    /// Close the connection Muxus keeps to a host for its sessions, and leave it closed
    /// (`disconnectRexHost`). The sessions run on; they are listed as last read. Tabs keep
    /// their own connection, and the list stays current through it while one is open.
    pub fn disconnect_rex_host(&mut self, host: &EnvironmentHost, cx: &mut Context<Self>) {
        self.released.insert(host.key.clone());
        self.cancel_rex_connect(&host.key);
        self.stop_keeping_rex(&host.key, cx);
        if !self.host_connected(host) {
            self.set_link(&host.key, RexLink::new(RexLinkState::Offline), cx);
        }
    }

    /// The network may lead somewhere else now: hosts that could not be reached are tried
    /// again at the next look (`retryUnreachableRexHosts`).
    pub fn retry_unreachable_rex_hosts(&mut self) {
        let now = self.now();
        retry_unreachable(&mut self.quiet_tries, now);
    }

    // -----------------------------------------------------------------------
    // Looking at the hosts on screen
    // -----------------------------------------------------------------------

    /// One look at a host a list shows (`tendRexHost`). A host that can be read is read,
    /// and a connection a tab made to it is held on to, so the list stays current after the
    /// tab closes without another login. A host that cannot is connected to in the
    /// background when it is one to keep current, its login asks nothing, and a try is due.
    pub fn tend_rex_host(&mut self, host: &EnvironmentHost, cx: &mut Context<Self>) -> Outcome<()> {
        let key = host.key.as_str();
        let background = self.monitoring(host);
        if self.host_connected(host) {
            let read = self.refresh_rex(host, false, cx);
            let host = host.clone();
            let done = Outcome::pending();
            let settled = done.clone();
            cx.spawn(async move |this, cx| {
                read.wait().await;
                let _ = this.update(cx, |hub, cx| {
                    if background {
                        hub.hold_on_to_tab(&host, cx);
                    }
                });
                settled.settle(());
            })
            .detach();
            return done;
        }
        let look = look_at_unconnected(&Unconnected {
            wsl: said(&host.wsl).is_some(),
            background,
            link: self.hosts.links.get(key),
            asks: self.asks(key),
            may_try: quiet_try_due(self.quiet_tries.get(key), self.now())
                && self.quiet_running < QUIET_PARALLEL,
        });
        if look.stopped {
            let now = self.now();
            self.change_hosts(cx, |hosts| hosts.stopped(key, now));
        }
        if let Some(link) = look.link {
            self.set_link(key, link, cx);
        }
        if !look.connect {
            return Outcome::ready(());
        }
        let connected = self.connect_quietly(host, cx);
        let done = Outcome::pending();
        let settled = done.clone();
        cx.spawn(async move |_, _| {
            if connected.wait().await.is_some() {
                settled.settle(());
            }
        })
        .detach();
        done
    }

    /// Hold on to the connection a tab made to a host the background keeps current.
    fn hold_on_to_tab(&mut self, host: &EnvironmentHost, cx: &mut Context<Self>) {
        if !self.monitoring(host) || host.profile.is_none() || self.kept.contains_key(&host.key) {
            return;
        }
        let Some(tab) = live_connection_for(&self.live, host) else {
            return;
        };
        if self.adoption_tried.get(&host.key) == Some(&tab) {
            return;
        }
        self.adoption_tried.insert(host.key.clone(), tab);
        // Joins the tab's transport: no login, and none is attempted behind it.
        let kept = self.keep_connection(host, DialHandlers::Quiet, None, cx);
        let host = host.clone();
        cx.spawn(async move |this, cx| {
            kept.wait().await;
            let _ = this.update(cx, |hub, cx| hub.release_after_use(&host, cx));
        })
        .detach();
    }

    /// The hosts the lists on screen show: they are looked at now, and every few seconds
    /// while the window is visible. Nothing is looked at for an empty list.
    pub fn watch(&mut self, hosts: Vec<EnvironmentHost>, cx: &mut Context<Self>) {
        let began = self.watched.is_empty() && !hosts.is_empty();
        self.watched = hosts;
        if !began {
            return;
        }
        self.tend(cx);
        if self.tending {
            return;
        }
        self.tending = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(TEND_MS))
                    .await;
                let Ok(watching) = this.update(cx, |hub, cx| {
                    if hub.watched.is_empty() {
                        hub.tending = false;
                        return false;
                    }
                    hub.tend(cx);
                    true
                }) else {
                    break;
                };
                if !watching {
                    break;
                }
            }
        })
        .detach();
    }

    /// Look at every host on screen once, as the interval does and as "look for sessions
    /// now" asks.
    pub fn tend(&mut self, cx: &mut Context<Self>) {
        if !self.visible {
            return;
        }
        let mut looked = HashSet::new();
        for host in self.watched.clone() {
            if looked.insert(host.key.clone()) {
                self.tend_rex_host(&host, cx);
            }
        }
    }

    /// The window was hidden, or shown again.
    pub fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        let was = std::mem::replace(&mut self.visible, visible);
        if visible && !was {
            self.came_back(cx);
        }
    }

    /// Back online, or back at the window, perhaps on another network or a VPN: hosts that
    /// were out of reach are worth another try now.
    pub fn came_back(&mut self, cx: &mut Context<Self>) {
        if !self.visible {
            return;
        }
        self.retry_unreachable_rex_hosts();
        self.tend(cx);
    }

    // -----------------------------------------------------------------------
    // Opening what is listed
    // -----------------------------------------------------------------------

    fn open(
        &mut self,
        host: &EnvironmentHost,
        session: &RexSession,
        terminal: Option<&RexTerminalInfo>,
        cx: &mut Context<Self>,
    ) {
        let (host, session) = (host.clone(), session.clone());
        self.change_tabs(
            match terminal {
                Some(terminal) => TabsChange::OpenTerminal {
                    host,
                    session,
                    terminal: terminal.clone(),
                },
                None => TabsChange::OpenSession { host, session },
            },
            cx,
        );
    }

    /// Open a session, or one terminal of it, from the list (`openListedRexSession`). What
    /// is listed of a host nothing is connected to is what was last read, so the host is
    /// read first: a session that ended in the meantime is said to be gone instead of being
    /// started again under its name, and one that changed opens as it is now. Connecting
    /// asks what the login needs once, here; the tabs ride on that connection.
    pub fn open_listed_rex_session(
        &mut self,
        host: &EnvironmentHost,
        session: &RexSession,
        terminal: Option<&RexTerminalInfo>,
        cx: &mut Context<Self>,
    ) -> Outcome<()> {
        // Its tabs are on screen: showing them needs no reading.
        let shown = !rex_tabs(&self.tabs.tabs, host, Some(session)).is_empty();
        let current = self.host_connected(host)
            && self
                .hosts
                .links
                .get(&host.key)
                .is_some_and(|link| link.state == RexLinkState::Live);
        if shown || current {
            self.open(host, session, terminal, cx);
            return Outcome::ready(());
        }
        let entered = self.enter(host);
        let connected = self.ensure_rex_connection(host, cx);
        let attached = Outcome::pending();
        let settled = attached.clone();
        let (listed, session, terminal) = (host.clone(), session.clone(), terminal.cloned());
        cx.spawn(async move |this, cx| {
            if connected.wait().await == Some(true) {
                let Ok(read) = this.update(cx, |hub, cx| hub.refresh_rex(&listed, false, cx))
                else {
                    return;
                };
                read.wait().await;
                let _ = this.update(cx, |hub, cx| {
                    hub.open_as_read(&listed, &session, terminal.as_ref(), cx)
                });
            }
            settled.settle(());
        })
        .detach();
        self.leaving(host, entered, attached, cx)
    }

    /// Open a listed session as it was read just now, or say what became of it.
    fn open_as_read(
        &mut self,
        host: &EnvironmentHost,
        session: &RexSession,
        terminal: Option<&RexTerminalInfo>,
        cx: &mut Context<Self>,
    ) {
        let current = self
            .hosts
            .hosts
            .get(&host.key)
            .and_then(|record| record.sessions.iter().find(|item| item.id == session.id))
            .cloned();
        let Some(current) = current else {
            self.toast(ToastKind::Info, no_longer_runs(session, host), None, cx);
            return;
        };
        let still = terminal.and_then(|terminal| rex_terminal_by_id(&current, &terminal.id));
        if terminal.is_some() && still.is_none() {
            self.toast(ToastKind::Info, terminal_closed(session), None, cx);
            return;
        }
        let still = still.cloned();
        self.open(host, &current, still.as_ref(), cx);
    }

    /// Open one window of a session that is listed and current.
    pub fn open_rex_window(
        &mut self,
        host: &EnvironmentHost,
        session: &RexSession,
        window: &str,
        cx: &mut Context<Self>,
    ) {
        self.change_tabs(
            TabsChange::OpenWindow {
                host: host.clone(),
                session: session.clone(),
                window: window.to_owned(),
            },
            cx,
        );
    }

    /// Put a host's sessions in the list because the person asked for them: the host
    /// itself, without waiting for Muxus to come across a server there (`addRexHost`). It
    /// is connected to, which asks what its login needs, and its servers are read. A host
    /// without one is said to have none and is not listed.
    pub fn add_rex_host(
        &mut self,
        host: &EnvironmentHost,
        cx: &mut Context<Self>,
    ) -> Outcome<RexHostAdded> {
        let entered = self.enter(host);
        let connected = self.host_connected(host);
        self.last_readings.remove(&host.key);
        let ensured = self.ensure_rex_connection(host, cx);
        let added = Outcome::pending();
        let settled = added.clone();
        let asked = host.clone();
        cx.spawn(async move |this, cx| {
            // A failed connection has been told to the person where they asked for it.
            if ensured.wait().await != Some(true) {
                settled.settle(RexHostAdded::NotAdded { problem: None });
                return;
            }
            // Connecting reads the host; a host that was connected already is read now.
            let Ok(read) = this.update(cx, |hub, cx| {
                (connected || !hub.last_readings.contains_key(&asked.key))
                    .then(|| hub.refresh_rex(&asked, false, cx))
            }) else {
                return;
            };
            if let Some(read) = read {
                read.wait().await;
            }
            let Ok(added) = this.update(cx, |hub, cx| {
                let key = asked.key.as_str();
                if record_keeps_sessions(hub.hosts.hosts.get(key)) {
                    hub.change_hosts(cx, |hosts| hosts.set_hidden(key, false));
                    hub.change_hosts(cx, |hosts| hosts.set_collapsed(key, false));
                    return RexHostAdded::Added;
                }
                // Nothing to list, so nothing to keep a connection for.
                hub.stop_keeping_rex(key, cx);
                nothing_to_list(&asked, hub.hosts.hosts.get(key), hub.last_readings.get(key))
            }) else {
                return;
            };
            settled.settle(added);
        })
        .detach();
        self.leaving(host, entered, added, cx)
    }

    // -----------------------------------------------------------------------
    // Acting
    // -----------------------------------------------------------------------

    /// Where to ask a host's server for something. A host nothing is connected to is
    /// connected to first, which asks the person what its login needs; nothing when that
    /// did not work out, which they have been told.
    fn rex_source(
        &mut self,
        host: &EnvironmentHost,
        cx: &mut Context<Self>,
    ) -> Outcome<Option<EnvironmentSource>> {
        // A distribution that is stopped is started by what is asked of it.
        if let Some(distribution) = said(&host.wsl) {
            return Outcome::ready(Some(EnvironmentSource::wsl(distribution)));
        }
        if let Some(ready) = self.source_of(host) {
            return Outcome::ready(Some(ready));
        }
        let ensured = self.ensure_rex_connection(host, cx);
        let host = host.clone();
        let source = Outcome::pending();
        let settled = source.clone();
        cx.spawn(async move |this, cx| {
            let Some(connected) = ensured.wait().await else {
                return;
            };
            let found = if connected {
                this.update(cx, |hub, _| hub.source_of(&host))
                    .ok()
                    .flatten()
            } else {
                None
            };
            settled.settle(found);
        })
        .detach();
        source
    }

    /// Ask a host's Rex server or its tmux for something and read it again (`rexAct`).
    /// Failures are shown, not handed back.
    pub fn rex_act(
        &mut self,
        host: &EnvironmentHost,
        action: KeptAction,
        cx: &mut Context<Self>,
    ) -> Outcome<Option<KeptActionResponse>> {
        self.act(host, action, None, cx)
    }

    fn act(
        &mut self,
        host: &EnvironmentHost,
        action: KeptAction,
        then: Option<Then>,
        cx: &mut Context<Self>,
    ) -> Outcome<Option<KeptActionResponse>> {
        let entered = self.enter(host);
        let source = self.rex_source(host, cx);
        let performed = self.perform(Some(host.clone()), action, source, cx);
        let acted = Outcome::pending();
        let settled = acted.clone();
        let stopped = said(&host.wsl).is_some_and(|distribution| !self.wsl_runs(distribution));
        cx.spawn(async move |this, cx| {
            let Some(result) = performed.wait().await else {
                return;
            };
            if let (Some(result), Some(then)) = (&result, then) {
                let _ = this.update(cx, |hub, cx| then(hub, result, cx));
            }
            // What was asked may have started the distribution: it is read as running from
            // here on.
            if stopped {
                let _ = this.update(cx, |_, cx| cx.emit(RexHubEvent::ReadWsl));
            }
            settled.settle(result);
        })
        .detach();
        self.leaving(host, entered, acted, cx)
    }

    fn perform(
        &mut self,
        host: Option<EnvironmentHost>,
        action: KeptAction,
        destination: Outcome<Option<EnvironmentSource>>,
        cx: &mut Context<Self>,
    ) -> Outcome<Option<KeptActionResponse>> {
        let api = self.api.clone();
        let performed = Outcome::pending();
        let settled = performed.clone();
        cx.spawn(async move |this, cx| {
            let Some(source) = destination.wait().await else {
                return;
            };
            let server = action.server();
            let result = match source {
                None => None,
                Some(source) => {
                    let (result, told) = match api.act(source, action).await {
                        Ok(result) if result.ok => (Some(result), None),
                        Ok(result) if result.output.is_empty() => (None, Some(refused(server))),
                        Ok(result) => (None, Some(result.output)),
                        Err(error) => (None, Some(error.message)),
                    };
                    if let Some(told) = told {
                        let _ = this.update(cx, |hub, cx| {
                            hub.toast(ToastKind::Error, told, None, cx);
                        });
                    }
                    result
                }
            };
            if let Some(host) = &host {
                // Finish the read before returning a temporary login. An existing terminal
                // or monitor can refresh without delaying the action.
                let Ok((read, awaited)) = this.update(cx, |hub, cx| {
                    let read = hub.refresh_rex(host, false, cx);
                    (
                        read,
                        hub.kept.contains_key(&host.key) && !hub.monitoring(host),
                    )
                }) else {
                    return;
                };
                if awaited {
                    read.wait().await;
                }
            }
            settled.settle(result);
        })
        .detach();
        performed
    }

    /// Start the server of a host that has Rex installed but not running.
    pub fn start_rex_server(
        &mut self,
        host: &EnvironmentHost,
        cx: &mut Context<Self>,
    ) -> Outcome<Option<KeptActionResponse>> {
        self.rex_act(host, KeptAction::Rex(RexAction::StartServer), cx)
    }

    /// Start a session with one shell and attach to it (`newRexSession`). Without a name
    /// the server picks one.
    pub fn new_rex_session(
        &mut self,
        host: &EnvironmentHost,
        name: Option<String>,
        server: SessionServer,
        cx: &mut Context<Self>,
    ) -> Outcome<Option<KeptActionResponse>> {
        let on = host.clone();
        self.act(
            host,
            KeptAction::new_session(server, name),
            Some(Box::new(move |hub, result, cx| {
                if let Some(made) = result.made.clone() {
                    hub.change_tabs(
                        TabsChange::OpenMade {
                            host: on,
                            made,
                            server,
                            session: None,
                        },
                        cx,
                    );
                }
            })),
            cx,
        )
    }

    /// A new terminal in a window of its own in a session, attached in a new tab
    /// (`newRexTerminal`).
    pub fn new_rex_terminal(
        &mut self,
        host: &EnvironmentHost,
        session: &RexSession,
        cx: &mut Context<Self>,
    ) -> Outcome<Option<KeptActionResponse>> {
        let server = session.server();
        let (on, of) = (host.clone(), session.clone());
        self.act(
            host,
            KeptAction::new_window(server, &session.id),
            Some(Box::new(move |hub, result, cx| {
                if let Some(made) = result.made.clone() {
                    hub.change_tabs(
                        TabsChange::OpenMade {
                            host: on,
                            made,
                            server,
                            session: Some(of),
                        },
                        cx,
                    );
                }
            })),
            cx,
        )
    }

    /// A new terminal beside or below an existing one, split off on the server that keeps
    /// it, and opened here in a pane on the same side of the tab that shows the existing
    /// one (`splitRexTerminal`).
    pub fn split_rex_terminal(
        &mut self,
        host: &EnvironmentHost,
        session: &RexSession,
        terminal: &RexTerminalInfo,
        direction: PaneDirection,
        cx: &mut Context<Self>,
    ) -> Outcome<Option<KeptActionResponse>> {
        let (on, of, beside) = (host.clone(), session.clone(), terminal.id.clone());
        self.act(
            host,
            KeptAction::split(
                session.server(),
                &session.id,
                &terminal.id,
                split_side(direction),
            ),
            Some(Box::new(move |hub, result, cx| {
                if let Some(made) = result.made.clone() {
                    hub.change_tabs(
                        TabsChange::OpenSplit {
                            host: on,
                            session: of,
                            terminal: beside,
                            direction,
                            made,
                        },
                        cx,
                    );
                }
            })),
            cx,
        )
    }

    /// A new terminal beside the one a tab shows, as a profile to open
    /// (`rexSiblingProfile`): what splitting or duplicating a kept tab asks its server
    /// for, over the tab's own login. Nothing when the tab shows no kept terminal, or when
    /// the server refused, which is shown.
    pub fn rex_sibling_profile(
        &mut self,
        tab: &TerminalTab,
        direction: Option<PaneDirection>,
        cx: &mut Context<Self>,
    ) -> Outcome<Option<SessionProfile>> {
        let Some(sibling) = rex_sibling(tab, direction) else {
            return Outcome::ready(None);
        };
        let Some(source) = tab_kept_source(tab).and_then(|source| source.environment_source())
        else {
            self.toast(ToastKind::Error, NOT_CONNECTED, None, cx);
            return Outcome::ready(None);
        };
        let asked = self.api.act(
            source,
            match sibling.server {
                SessionServer::Rex => KeptAction::Rex(sibling.rex_action()),
                SessionServer::Tmux => KeptAction::Tmux(sibling.tmux_action()),
            },
        );
        let tab = tab.clone();
        let made = Outcome::pending();
        let settled = made.clone();
        cx.spawn(async move |this, cx| {
            let profile = match asked.await {
                Ok(answer) => rex_sibling_made(&tab, &answer),
                Err(error) => Err(error.message),
            };
            let profile = match profile {
                Ok(profile) => Some(profile),
                Err(why) => {
                    let _ = this.update(cx, |hub, cx| {
                        hub.toast(ToastKind::Error, why, None, cx);
                    });
                    None
                }
            };
            settled.settle(profile);
        })
        .detach();
        made
    }

    // -----------------------------------------------------------------------
    // Closing tabs
    // -----------------------------------------------------------------------

    /// Close tabs once their unsaved files are settled; how many went.
    fn close(&mut self, ids: Vec<String>, cx: &mut Context<Self>) -> Outcome<usize> {
        if ids.is_empty() {
            return Outcome::ready(0);
        }
        let (reply, answer) = async_channel::bounded(1);
        cx.emit(RexHubEvent::DiscardEditors {
            tab_ids: ids.clone(),
            reply,
        });
        let closed = Outcome::pending();
        let settled = closed.clone();
        cx.spawn(async move |this, cx| {
            if !answer.recv().await.unwrap_or(false) {
                settled.settle(0);
                return;
            }
            let count = ids.len();
            let _ = this.update(cx, |hub, cx| {
                hub.change_tabs(TabsChange::Close { ids }, cx);
            });
            settled.settle(count);
        })
        .detach();
        closed
    }

    /// Close every tab of this window that shows a session, or any session of a host
    /// (`closeRexTabs`). The terminals keep running on the server: a kept tab only
    /// detaches, so nothing is asked beyond unsaved files.
    pub fn close_rex_tabs(
        &mut self,
        host: &EnvironmentHost,
        session: Option<&RexSession>,
        cx: &mut Context<Self>,
    ) -> Outcome<usize> {
        let ids = rex_tab_ids(&self.tabs, host, session);
        self.close(ids, cx)
    }

    /// Close every tab of the session a tab shows (`closeRexSessionTabs`). The session
    /// keeps running on its server.
    pub fn close_rex_session_tabs(
        &mut self,
        tab_id: &str,
        cx: &mut Context<Self>,
    ) -> Outcome<usize> {
        let ids = rex_session_tab_ids(&self.tabs, tab_id);
        self.close(ids, cx)
    }

    /// Close the tabs of this window whose terminals were ended on purpose just now: all of
    /// a session's, or those of the terminals named (`closeEndedRexTabs`). Left open they
    /// would only say that their terminal is gone, and offer to start it again.
    pub fn close_ended_rex_tabs(
        &mut self,
        host: &EnvironmentHost,
        session: &RexSession,
        terminals: Option<&[String]>,
        cx: &mut Context<Self>,
    ) -> Outcome<usize> {
        let ids = ended_rex_tab_ids(&self.tabs, host, session, terminals);
        self.close(ids, cx)
    }

    /// Detach a tab from the terminal it shows, end that terminal, or end its whole session
    /// (`closeKeptAttachment`): over the live attachment's exact login, even if the host
    /// isn't listed.
    pub fn close_kept_attachment(
        &mut self,
        tab: &TerminalTab,
        action: CloseKept,
        cx: &mut Context<Self>,
    ) -> Outcome<()> {
        let Some(close) = kept_close(&self.tabs.tabs, tab, action) else {
            return Outcome::ready(());
        };
        let (reply, answer) = async_channel::bounded(1);
        cx.emit(RexHubEvent::DiscardEditors {
            tab_ids: close.tab_ids(),
            reply,
        });
        let closed = Outcome::pending();
        let settled = closed.clone();
        cx.spawn(async move |this, cx| {
            if answer.recv().await.unwrap_or(false) {
                let Ok(ended) = this.update(cx, |hub, cx| {
                    if !close.stands(&hub.tabs.tabs) {
                        hub.toast(ToastKind::Warning, TERMINAL_CHANGED, None, cx);
                        return None;
                    }
                    let Some(request) = close.request() else {
                        hub.change_tabs(
                            TabsChange::Close {
                                ids: vec![close.tab.id.clone()],
                            },
                            cx,
                        );
                        return None;
                    };
                    let host = rex_host_of_tab(&hub.hosts, &close.tab);
                    let source =
                        tab_kept_source(&close.tab).and_then(|source| source.environment_source());
                    Some(hub.perform(host, request, Outcome::ready(source), cx))
                }) else {
                    return;
                };
                if let Some(ended) = ended
                    && ended.wait().await.flatten().is_some()
                {
                    let _ = this.update(cx, |hub, cx| {
                        hub.change_tabs(TabsChange::CloseEnded(Box::new(close)), cx);
                    });
                }
            }
            settled.settle(());
        })
        .detach();
        closed
    }

    /// Carry out what a question of [`super::actions`] came to, or what needed none.
    pub fn rex_do(&mut self, deed: RexDeed, cx: &mut Context<Self>) -> Outcome<()> {
        let done = Outcome::pending();
        let settled = done.clone();
        match deed {
            RexDeed::NewSession { host, name, server } => {
                let started = self.new_rex_session(&host, name, server, cx);
                cx.spawn(async move |_, _| {
                    if started.wait().await.is_some() {
                        settled.settle(());
                    }
                })
                .detach();
            }
            RexDeed::Act {
                host,
                action,
                ended,
            } => {
                let acted = self.rex_act(&host, action, cx);
                cx.spawn(async move |this, cx| {
                    let Some(result) = acted.wait().await else {
                        return;
                    };
                    if let (Some(_), Some(ended)) = (result, ended) {
                        let Ok(closed) = this.update(cx, |hub, cx| {
                            hub.close_ended_rex_tabs(
                                &host,
                                &ended.session,
                                ended.terminals.as_deref(),
                                cx,
                            )
                        }) else {
                            return;
                        };
                        closed.wait().await;
                    }
                    settled.settle(());
                })
                .detach();
            }
            RexDeed::CloseAttachment { tab, action } => {
                return self.close_kept_attachment(&tab, action, cx);
            }
        }
        done
    }

    // -----------------------------------------------------------------------
    // What a line of the Workloads panel asks for
    // -----------------------------------------------------------------------

    /// Carry out what a line of the Workloads panel asked for ([`RexRequest`]). What comes
    /// back is a question to put before the person first (a
    /// [`super::dialogs::RexDialog`] of its [`RexAsk::question`], then
    /// [`RexHub::rex_answered`]); nothing where the request was carried out or needed
    /// nothing.
    pub fn request(&mut self, request: RexRequest, cx: &mut Context<Self>) -> Option<Box<RexAsk>> {
        let prefs = self.prefs.clone();
        let asked = match request {
            // The panel lists what was read just now: it opens as it is listed.
            RexRequest::Open {
                host,
                session,
                terminal,
            } => {
                self.open(&host, &session, terminal.as_ref(), cx);
                Asked::Nothing
            }
            RexRequest::OpenListed { host, session } => {
                self.open_listed_rex_session(&host, &session, None, cx);
                Asked::Nothing
            }
            RexRequest::OpenWindow {
                host,
                session,
                window,
            } => {
                self.open_rex_window(&host, &session, &window, cx);
                Asked::Nothing
            }
            RexRequest::NewSession { host, server } => ask_new_rex_session(&host, server),
            RexRequest::StartServer { host } => {
                self.start_rex_server(&host, cx);
                Asked::Nothing
            }
            RexRequest::NewTerminal { host, session } => {
                self.new_rex_terminal(&host, &session, cx);
                Asked::Nothing
            }
            RexRequest::Split {
                host,
                session,
                terminal,
                direction,
            } => {
                self.split_rex_terminal(&host, &session, &terminal, direction, cx);
                Asked::Nothing
            }
            RexRequest::RenameSession { host, session } => ask_rename_rex_session(&host, &session),
            RexRequest::RenameWindow {
                host,
                session,
                window,
            } => ask_rename_rex_window(&host, &session, &window),
            RexRequest::RenameTerminal {
                host,
                session,
                terminal,
            } => ask_rename_rex_terminal(&host, &session, &terminal),
            RexRequest::EndSession { host, session } => {
                ask_end_rex_session(&host, &session, &prefs)
            }
            RexRequest::CloseWindow {
                host,
                session,
                window,
            } => ask_close_rex_window(&host, &session, &window, &prefs),
            RexRequest::CloseTerminal {
                host,
                session,
                terminal,
            } => ask_close_rex_terminal(&host, &session, &terminal, &prefs),
            RexRequest::ShowInSidebar { host } => {
                self.set_hidden(&host, false, cx);
                Asked::Nothing
            }
            // Nothing is read for a window nobody looks at.
            RexRequest::Refresh { host } => {
                if self.visible {
                    self.refresh_rex(&host, false, cx);
                }
                Asked::Nothing
            }
        };
        match asked {
            Asked::Nothing => None,
            Asked::Do(deed) => {
                self.rex_do(*deed, cx);
                None
            }
            Asked::Ask(ask) => Some(ask),
        }
    }

    /// Do what the answer to a question comes to. True where the box of the question was
    /// ticked: whoever holds the preferences then turns `confirmRexEnd` off.
    pub fn rex_answered(&mut self, ask: RexAsk, answer: RexAnswer, cx: &mut Context<Self>) -> bool {
        let answered = ask.answer(answer);
        if let Some(deed) = answered.deed {
            self.rex_do(deed, cx);
        }
        answered.stop_asking
    }

    // -----------------------------------------------------------------------
    // Links a program asks to have opened
    // -----------------------------------------------------------------------

    /// A program in the terminal of a tab asked for a link to be opened here
    /// (`TerminalServerMessage::RexOpen`, `openRexLink`). What the program is told comes as
    /// [`RexHubEvent::Reply`].
    pub fn rex_open(
        &mut self,
        id: &str,
        url: &str,
        context: RexOpenContext,
        cx: &mut Context<Self>,
    ) {
        let (mode, now) = (self.prefs.rex_open_links, self.instant());
        let decision = self.links.decide(url, &context, mode, now);
        if let Some(told) = decision.told_at_once() {
            cx.emit(RexHubEvent::Reply {
                tab_id: context.tab_id.clone(),
                message: told.message(id),
            });
        }
        match decision {
            RexOpenDecision::Refuse(_) => {}
            RexOpenDecision::Ask(question) => {
                self.link_contexts
                    .insert(context.tab_id.clone(), context.clone());
                cx.emit(RexHubEvent::AskLink {
                    tab_id: context.tab_id,
                    question,
                });
            }
            RexOpenDecision::Open(forwarding) => {
                let forwarded = self.forward_for(forwarding, context.conn_id.clone(), cx);
                let id = id.to_owned();
                cx.spawn(async move |this, cx| {
                    let Some(link) = forwarded.wait().await else {
                        return;
                    };
                    let _ = this.update(cx, |_, cx| {
                        let told = match link {
                            Ok(link) => {
                                cx.emit(RexHubEvent::OpenLink(link));
                                RexOpenResult::Ok
                            }
                            Err(why) => RexOpenResult::Refused(why),
                        };
                        cx.emit(RexHubEvent::Reply {
                            tab_id: context.tab_id,
                            message: told.message(id),
                        });
                    });
                })
                .detach();
            }
        }
    }

    /// The question about a link of a tab was answered, or dismissed. `ticked`: the box
    /// that opens links without a question from then on.
    pub fn rex_open_answered(
        &mut self,
        tab_id: &str,
        confirmed: bool,
        ticked: bool,
        cx: &mut Context<Self>,
    ) {
        let context = self.link_contexts.remove(tab_id);
        if confirmed && ticked {
            cx.emit(RexHubEvent::SetOpenLinks(RexOpenQuestion::TICKED));
        }
        let Some(forwarding) = self.links.answered(tab_id, confirmed) else {
            return;
        };
        let conn_id = context.and_then(|context| context.conn_id);
        let forwarded = self.forward_for(forwarding, conn_id, cx);
        cx.spawn(async move |this, cx| {
            let Some(link) = forwarded.wait().await else {
                return;
            };
            let _ = this.update(cx, |hub, cx| match link {
                Ok(link) => cx.emit(RexHubEvent::OpenLink(link)),
                Err(why) => hub.toast(ToastKind::Error, why, None, cx),
            });
        })
        .detach();
    }

    /// Forward the host's ports a link needs, one after the other: the link as it opens
    /// here, or why it does not (`forwardFor`).
    fn forward_for(
        &mut self,
        mut forwarding: LinkForwarding,
        conn_id: Option<String>,
        cx: &mut Context<Self>,
    ) -> Outcome<Result<String, String>> {
        let api = self.api.clone();
        let forwarded = Outcome::pending();
        let settled = forwarded.clone();
        cx.spawn(async move |this, cx| {
            while let Some(next) = forwarding.next() {
                let outcome = match &conn_id {
                    Some(conn_id) => api.forward(conn_id.clone(), next).await,
                    None => Err(TAB_NOT_CONNECTED.to_owned()),
                };
                match forwarding.forwarded(outcome) {
                    Ok(None) => {}
                    Ok(Some(notice)) => {
                        let _ = this.update(cx, |hub, cx| {
                            hub.toast(ToastKind::Warning, notice.message, Some(notice.details), cx);
                        });
                    }
                    Err(why) => {
                        settled.settle(Err(why));
                        return;
                    }
                }
            }
            settled.settle(Ok(forwarding.link().to_string()));
        })
        .detach();
        forwarded
    }
}
