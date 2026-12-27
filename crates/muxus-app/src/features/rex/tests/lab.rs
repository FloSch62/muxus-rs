//! `tests/unit/client/rex-connection-fixtures.ts`: a hub over a backend the case answers
//! itself, in a window that holds the tabs, shows the toasts and puts the questions.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::time::Duration;

use futures_lite::future::or;
use gpui::{AppContext as _, Entity, TestAppContext};
use muxus_core::protocol::{
    AuthPromptField, AuthPromptInfo, AuthPromptResponse, HostKeyChallenge, SessionProfile,
    SshProfile, TerminalClientMessage, TrustState,
};
use muxus_core::rex::{KeptActionResponse, KeptMade, RexEnvironment, RexSession, RexTerminalInfo};
use muxus_session::environments::EnvironmentSource;
use muxus_session::{ApiError, ApiResult};
use muxus_ui::gpui_kit::Context;
use serde_json::{Value, json};

use super::fixtures;
use crate::features::environments::model::EnvironmentHost;
use crate::features::forwarding::start::{DialAnswer, DialPrompt};
use crate::features::rex::RexPrefs;
use crate::features::rex::hosts::{
    Found, KeptFound, RexHostRecord, RexHosts, RexLink, RexLinkReason, RexLinkState,
};
use crate::features::rex::hub::{
    Abort, DialError, DialHandlers, DialQuestion, DialRequest, Dialed, Later, Outcome, RexApi,
    RexHub, RexHubEvent, RexToast,
};
use crate::features::rex::open::{LinkForward, RexOpenQuestion};
use crate::features::rex::sessions::{KeptAction, KeptConnection, KeptReading};
use crate::state::tabs::{IdGen, TabPatch, TabStatus, TabsState, TerminalTab};

/// 2026-12-08T10:00:00Z, in milliseconds since the epoch.
pub const START: i64 = 1796724000000;

/// One login the code under test started, to be let through or turned away by the case.
pub struct FakeDial {
    pub profile: SshProfile,
    pub quiet: bool,
    pub conn_id: String,
    closed: Rc<Cell<bool>>,
    ended: async_channel::Sender<Result<(), DialError>>,
    gone: async_channel::Sender<Option<String>>,
    questions: async_channel::Sender<DialQuestion>,
}

impl FakeDial {
    /// The login got through.
    pub fn reach(&self) {
        let _ = self.ended.try_send(Ok(()));
    }

    pub fn fail(&self, error: DialError) {
        let _ = self.ended.try_send(Err(error));
    }

    /// The connection went away by itself afterwards.
    pub fn lose(&self) {
        let _ = self.gone.try_send(Some("connection lost".into()));
    }

    /// Whether the connection was let go of from this side.
    pub fn closed(&self) -> bool {
        self.closed.get()
    }

    /// The login asks something; the answer it gets arrives on what is returned.
    pub fn ask(&self, prompt: DialPrompt) -> async_channel::Receiver<DialAnswer> {
        let (reply, answer) = async_channel::bounded(1);
        let _ = self.questions.try_send(DialQuestion { prompt, reply });
        answer
    }
}

/// What an action is answered with, and what happens while the server answers.
pub struct ActAnswer {
    pub result: ApiResult<KeptActionResponse>,
    pub meanwhile: Option<Box<dyn FnOnce()>>,
}

#[derive(Default)]
pub struct FakeApi {
    pub dials: RefCell<Vec<Rc<FakeDial>>>,
    /// Whether a login given up on from this side ends there, as the real one does.
    pub ignore_abort: Cell<bool>,
    /// What reading a host answers, by connection id; `local` is this computer.
    pub readings: RefCell<HashMap<String, ApiResult<KeptReading>>>,
    /// What a reading answers where none is set for its connection.
    pub reading: RefCell<KeptReading>,
    /// The readings that were asked for: where, and whether afresh.
    pub reads: RefCell<Vec<(String, bool)>>,
    /// Readings wait for this before they answer.
    pub held: RefCell<Option<async_channel::Receiver<()>>>,
    /// The actions that were asked for, and where.
    pub actions: RefCell<Vec<(String, KeptAction)>>,
    pub answers: RefCell<VecDeque<ActAnswer>>,
    /// What an action is answered where no answer is queued.
    pub answer: RefCell<KeptActionResponse>,
    pub forwards: RefCell<Vec<(String, LinkForward)>>,
    pub forwarded: RefCell<VecDeque<Result<u16, String>>>,
    pub stored: RefCell<Option<String>>,
}

fn source_key(source: &EnvironmentSource) -> String {
    match source {
        EnvironmentSource::Local => "local".into(),
        EnvironmentSource::Ssh { conn_id } => conn_id.clone(),
        EnvironmentSource::Wsl { distribution } => format!("wsl:{distribution}"),
    }
}

impl FakeApi {
    pub fn dial(&self, index: usize) -> Rc<FakeDial> {
        self.dials.borrow()[index].clone()
    }

    pub fn last_dial(&self) -> Rc<FakeDial> {
        self.dials.borrow().last().expect("a dial").clone()
    }

    pub fn dialed(&self) -> usize {
        self.dials.borrow().len()
    }

    /// What reading over a connection answers from now on.
    pub fn read(&self, source: &str, reading: ApiResult<KeptReading>) {
        self.readings.borrow_mut().insert(source.into(), reading);
    }

    /// The next action is answered with this.
    pub fn answer_next(&self, result: KeptActionResponse) {
        self.answers.borrow_mut().push_back(ActAnswer {
            result: Ok(result),
            meanwhile: None,
        });
    }
}

impl RexApi for FakeApi {
    fn sessions(&self, source: EnvironmentSource, fresh: bool) -> Later<ApiResult<KeptReading>> {
        let key = source_key(&source);
        self.reads.borrow_mut().push((key.clone(), fresh));
        let answer = self
            .readings
            .borrow()
            .get(&key)
            .cloned()
            .unwrap_or_else(|| Ok(self.reading.borrow().clone()));
        let held = self.held.borrow().clone();
        Box::pin(async move {
            if let Some(held) = held {
                let _ = held.recv().await;
            }
            answer
        })
    }

    fn act(
        &self,
        source: EnvironmentSource,
        action: KeptAction,
    ) -> Later<ApiResult<KeptActionResponse>> {
        self.actions
            .borrow_mut()
            .push((source_key(&source), action));
        let answer = self.answers.borrow_mut().pop_front();
        let otherwise = self.answer.borrow().clone();
        Box::pin(async move {
            match answer {
                Some(answer) => {
                    if let Some(meanwhile) = answer.meanwhile {
                        meanwhile();
                    }
                    answer.result
                }
                None => Ok(otherwise),
            }
        })
    }

    fn dial(&self, request: DialRequest) -> Later<Result<Dialed, DialError>> {
        let (ended, end) = async_channel::bounded(1);
        let (gone, went) = async_channel::bounded::<Option<String>>(1);
        let closed = Rc::new(Cell::new(false));
        let conn_id = format!("conn-{}", self.dials.borrow().len() + 1);
        self.dials.borrow_mut().push(Rc::new(FakeDial {
            profile: request.profile.clone(),
            quiet: request.quiet,
            conn_id: conn_id.clone(),
            closed: closed.clone(),
            ended,
            gone,
            questions: request.questions.clone(),
        }));
        let abort_ends = !self.ignore_abort.get();
        Box::pin(async move {
            let abort = request.abort.clone();
            let reached = async {
                match end.recv().await {
                    Ok(ended) => ended,
                    Err(_) => std::future::pending().await,
                }
            };
            let ended = if abort_ends {
                or(reached, async {
                    abort.aborted().await;
                    Err(DialError::cancelled("cancelled"))
                })
                .await
            } else {
                reached.await
            };
            ended.map(|()| Dialed {
                conn_id,
                closed: Box::pin(async move {
                    match went.recv().await {
                        Ok(reason) => reason,
                        Err(_) => std::future::pending().await,
                    }
                }),
                close: Box::new(move || closed.set(true)),
            })
        })
    }

    fn forward(&self, conn_id: String, target: LinkForward) -> Later<Result<u16, String>> {
        self.forwards.borrow_mut().push((conn_id, target));
        let answer = self
            .forwarded
            .borrow_mut()
            .pop_front()
            .unwrap_or(Ok(40_000 + target.port % 1_000));
        Box::pin(async move { answer })
    }

    fn stored_hosts(&self) -> Later<ApiResult<Option<String>>> {
        let stored = self.stored.borrow().clone();
        Box::pin(async move { Ok(stored) })
    }

    fn store_hosts(&self, stored: String) -> Later<ApiResult<()>> {
        *self.stored.borrow_mut() = Some(stored);
        Box::pin(async move { Ok(()) })
    }
}

/// A question of a login, as the window shows it.
pub struct Shown {
    pub id: u64,
    pub prompt: DialPrompt,
    pub reply: async_channel::Sender<DialAnswer>,
}

/// What the hub said besides toasts, tabs and questions.
#[derive(Debug, Clone, PartialEq)]
pub enum Said {
    Read(String),
    Disconnected(String, Option<String>),
    Reply(String, Box<TerminalClientMessage>),
    AskLink(String, RexOpenQuestion),
    OpenLink(String),
    SetOpenLinks,
    ReadWsl,
}

#[derive(Default)]
pub struct Window {
    pub tabs: RefCell<TabsState>,
    pub toasts: RefCell<Vec<RexToast>>,
    pub prompts: RefCell<Vec<Shown>>,
    /// The tabs whose unsaved files were asked about, each time.
    pub discards: RefCell<Vec<Vec<String>>>,
    /// Whether tabs with unsaved files may close; nothing keeps the question open.
    pub discard: Cell<Option<bool>>,
    pub open_discards: RefCell<Vec<async_channel::Sender<bool>>>,
    /// What was read of the hosts, as the panel is told.
    pub readings: RefCell<Vec<KeptReading>>,
    pub said: RefCell<Vec<Said>>,
}

pub struct Lab {
    pub hub: Entity<RexHub>,
    pub api: Rc<FakeApi>,
    pub window: Rc<Window>,
    clock: Rc<Cell<i64>>,
}

impl Lab {
    /// A hub with nothing remembered, in a window that cannot put a login's questions yet.
    pub fn new(cx: &mut TestAppContext) -> Self {
        let api = Rc::new(FakeApi::default());
        let window = Rc::new(Window {
            tabs: RefCell::new(TabsState::with_pane("pane-test", IdGen::sequential())),
            discard: Cell::new(Some(true)),
            ..Window::default()
        });
        let clock = Rc::new(Cell::new(START));
        let hub = cx.new(|cx| {
            let mut hub = RexHub::new(api.clone(), cx);
            let now = clock.clone();
            hub.set_clock(Rc::new(move || now.get()));
            hub
        });
        let shown = window.clone();
        cx.update(|cx| {
            cx.subscribe(&hub, move |hub, event: &RexHubEvent, cx| match event {
                RexHubEvent::Toast(toast) => shown.toasts.borrow_mut().push(toast.clone()),
                RexHubEvent::Tabs(change) => {
                    change.apply(&mut shown.tabs.borrow_mut());
                    let tabs = shown.tabs.borrow().clone();
                    hub.update(cx, |hub, cx| hub.sync_tabs(&tabs, cx));
                }
                RexHubEvent::Prompt { id, prompt, reply } => {
                    shown.prompts.borrow_mut().push(Shown {
                        id: *id,
                        prompt: prompt.clone(),
                        reply: reply.clone(),
                    });
                }
                RexHubEvent::PromptWithdrawn { id } => {
                    shown.prompts.borrow_mut().retain(|shown| shown.id != *id);
                }
                RexHubEvent::DiscardEditors { tab_ids, reply } => {
                    shown.discards.borrow_mut().push(tab_ids.clone());
                    match shown.discard.get() {
                        Some(answer) => {
                            let _ = reply.try_send(answer);
                        }
                        None => shown.open_discards.borrow_mut().push(reply.clone()),
                    }
                }
                RexHubEvent::Read { host, reading } => {
                    shown.readings.borrow_mut().push(reading.clone());
                    shown.said.borrow_mut().push(Said::Read(host.key.clone()));
                }
                RexHubEvent::Disconnected { key, reason } => shown
                    .said
                    .borrow_mut()
                    .push(Said::Disconnected(key.clone(), reason.clone())),
                RexHubEvent::Reply { tab_id, message } => shown
                    .said
                    .borrow_mut()
                    .push(Said::Reply(tab_id.clone(), Box::new(message.clone()))),
                RexHubEvent::AskLink { tab_id, question } => shown
                    .said
                    .borrow_mut()
                    .push(Said::AskLink(tab_id.clone(), question.clone())),
                RexHubEvent::OpenLink(link) => {
                    shown.said.borrow_mut().push(Said::OpenLink(link.clone()));
                }
                RexHubEvent::SetOpenLinks(_) => shown.said.borrow_mut().push(Said::SetOpenLinks),
                RexHubEvent::ReadWsl => shown.said.borrow_mut().push(Said::ReadWsl),
            })
            .detach();
        });
        cx.run_until_parked();
        Self {
            hub,
            api,
            window,
            clock,
        }
    }

    /// A hub whose list is kept current for every host (`rexStayConnected`), as the cases
    /// about connections start.
    pub fn staying_connected(cx: &mut TestAppContext) -> Self {
        let lab = Self::new(cx);
        lab.prefs(cx, |prefs| prefs.rex_stay_connected = true);
        lab
    }

    /// Ask the hub for something, and let everything settle that can.
    pub fn hub<R>(
        &self,
        cx: &mut TestAppContext,
        ask: impl FnOnce(&mut RexHub, &mut Context<RexHub>) -> R,
    ) -> R {
        let answer = self.hub.update(cx, ask);
        cx.run_until_parked();
        answer
    }

    /// What the hub holds, read.
    pub fn read<R>(&self, cx: &mut TestAppContext, read: impl FnOnce(&RexHub) -> R) -> R {
        self.hub.read_with(cx, |hub, _| read(hub))
    }

    pub fn prefs(&self, cx: &mut TestAppContext, change: impl FnOnce(&mut RexPrefs)) {
        self.hub(cx, |hub, cx| {
            let mut prefs = hub.prefs().clone();
            change(&mut prefs);
            hub.set_prefs(prefs, cx);
        });
    }

    /// The window can put a login's questions to the person (`promptHost`).
    pub fn prompt_host(&self, cx: &mut TestAppContext) {
        self.hub(cx, |hub, _| hub.set_can_ask(true));
    }

    /// Change the tabs as the person or a terminal does; the hub hears of it.
    pub fn tabs<R>(&self, cx: &mut TestAppContext, change: impl FnOnce(&mut TabsState) -> R) -> R {
        let answer = change(&mut self.window.tabs.borrow_mut());
        self.sync(cx);
        answer
    }

    pub fn sync(&self, cx: &mut TestAppContext) {
        let tabs = self.window.tabs.borrow().clone();
        self.hub(cx, |hub, cx| hub.sync_tabs(&tabs, cx));
    }

    pub fn tab_list(&self) -> Vec<TerminalTab> {
        self.window.tabs.borrow().tabs.clone()
    }

    /// Time passes: the clock moves and the timers that are due fire.
    pub fn advance(&self, cx: &mut TestAppContext, ms: u64) {
        self.clock.set(self.clock.get() + ms as i64);
        cx.executor().advance_clock(Duration::from_millis(ms));
        cx.run_until_parked();
    }

    pub fn hosts(&self, cx: &mut TestAppContext) -> RexHosts {
        self.read(cx, |hub| hub.hosts().clone())
    }

    /// The link of a host as the list holds it; nothing where none was set.
    pub fn link(&self, cx: &mut TestAppContext, host: &EnvironmentHost) -> Option<RexLink> {
        self.read(cx, |hub| hub.hosts().links.get(&host.key).cloned())
    }

    pub fn kept(&self, cx: &mut TestAppContext, host: &EnvironmentHost) -> bool {
        self.read(cx, |hub| hub.rex_connection_kept(&host.key))
    }

    /// The sidebar lists the host: it was read in an earlier run.
    pub fn listed(
        &self,
        cx: &mut TestAppContext,
        host: &EnvironmentHost,
        sessions: Vec<RexSession>,
    ) {
        self.hub(cx, |hub, cx| {
            hub.remember(
                host,
                &KeptFound {
                    rex: Found::Read(rex_of(sessions)),
                    tmux: Found::Absent,
                },
                cx,
            )
        });
    }

    /// The list as the cases arrange it between the steps.
    pub fn arrange(&self, cx: &mut TestAppContext, change: impl FnOnce(&mut RexHosts)) {
        self.hub(cx, |hub, _| change(hub.hosts_mut()));
    }

    /// A tab with a connection of its own to the host.
    pub fn connected_tab(
        &self,
        cx: &mut TestAppContext,
        host: &EnvironmentHost,
        conn_id: &str,
    ) -> String {
        let profile = SessionProfile::Ssh(host.profile.clone().expect("a host to connect to"));
        self.tabs(cx, |tabs| {
            let id = tabs.open(profile, host.label.clone());
            tabs.update(
                &id,
                TabPatch {
                    status: Some(TabStatus::Connected),
                    conn_id: Some(Some(conn_id.to_owned())),
                    ..TabPatch::default()
                },
            );
            id
        })
    }

    /// A connection the panel made for itself and logged in to, as it hands it over.
    pub fn panel_dial(&self, host: &EnvironmentHost) -> Dialed {
        let (questions, _unasked) = async_channel::unbounded();
        let dialing = RexApi::dial(
            &*self.api,
            DialRequest {
                profile: host.profile.clone().expect("a host to connect to"),
                quiet: false,
                keepalive_seconds: 0.,
                questions,
                abort: Abort::new(),
            },
        );
        self.api.last_dial().reach();
        futures_lite::future::block_on(dialing).expect("a dial that got through")
    }

    /// The readings the backend was asked for so far.
    pub fn reads(&self) -> usize {
        self.api.reads.borrow().len()
    }

    pub fn actions(&self) -> Vec<(String, KeptAction)> {
        self.api.actions.borrow().clone()
    }

    pub fn tab_ids(&self) -> Vec<String> {
        self.tab_list().into_iter().map(|tab| tab.id).collect()
    }

    pub fn titles(&self) -> Vec<String> {
        self.tab_list().into_iter().map(|tab| tab.title).collect()
    }

    /// The names of a host's sessions as the list has them.
    pub fn labels(&self, cx: &mut TestAppContext, host: &EnvironmentHost) -> Vec<String> {
        self.read(cx, |hub| {
            hub.hosts()
                .hosts
                .get(&host.key)
                .map_or_else(Vec::new, |record| {
                    record
                        .sessions
                        .iter()
                        .map(|session| session.label.clone())
                        .collect()
                })
        })
    }

    pub fn record(&self, cx: &mut TestAppContext, host: &EnvironmentHost) -> Option<RexHostRecord> {
        self.read(cx, |hub| hub.hosts().hosts.get(&host.key).cloned())
    }

    /// One look at a host, as the lists take it.
    pub fn tend(&self, cx: &mut TestAppContext, host: &EnvironmentHost) -> Outcome<()> {
        self.hub(cx, |hub, cx| hub.tend_rex_host(host, cx))
    }

    pub fn refresh(&self, cx: &mut TestAppContext, host: &EnvironmentHost) -> Outcome<()> {
        self.hub(cx, |hub, cx| hub.refresh_rex(host, false, cx))
    }

    /// The person asks for a host's sessions.
    pub fn connect(&self, cx: &mut TestAppContext, host: &EnvironmentHost) -> Outcome<bool> {
        self.hub(cx, |hub, cx| hub.connect_rex_host(host, cx))
    }

    /// A connection kept in the background.
    pub fn keep(&self, cx: &mut TestAppContext, host: &EnvironmentHost) -> Outcome<KeptConnection> {
        self.hub(cx, |hub, cx| {
            hub.keep_connection(host, DialHandlers::Quiet, None, cx)
        })
    }

    pub fn toast(&self) -> Option<RexToast> {
        self.window.toasts.borrow().last().cloned()
    }

    /// Answer the question on screen.
    pub fn answer_prompt(&self, cx: &mut TestAppContext, answer: DialAnswer) {
        let shown = self.window.prompts.borrow_mut().remove(0);
        let _ = shown.reply.try_send(answer);
        cx.run_until_parked();
    }
}

pub fn host(name: &str) -> EnvironmentHost {
    EnvironmentHost {
        key: format!("config:{name}"),
        label: name.to_owned(),
        profile: Some(SshProfile {
            use_config: Some(true),
            ..SshProfile::new(name)
        }),
        ..EnvironmentHost::default()
    }
}

pub fn terminal(id: &str) -> RexTerminalInfo {
    fixtures::terminal(id, json!({}))
}

pub fn terminal_with(id: &str, extra: Value) -> RexTerminalInfo {
    fixtures::terminal(id, extra)
}

/// A session of one window with one terminal, called after its id.
pub fn session(id: &str) -> RexSession {
    session_of(id, id, vec![terminal(&format!("{id}-a"))])
}

pub fn session_of(id: &str, label: &str, terminals: Vec<RexTerminalInfo>) -> RexSession {
    let first = terminals[0].id.clone();
    fixtures::session(json!({
        "id": format!("session:{id}"),
        "label": label,
        "windows": [{
            "id": format!("window:{id}"),
            "label": "w",
            "terminals": terminals,
            "layout": { "terminal": first },
        }],
    }))
}

pub fn rex_of(sessions: Vec<RexSession>) -> RexEnvironment {
    RexEnvironment {
        version: None,
        running: true,
        sessions,
    }
}

/// What a host's Rex says; its tmux is asked in the same reading and is not there.
pub fn reading(sessions: Vec<RexSession>) -> ApiResult<KeptReading> {
    Ok(KeptReading {
        rex: muxus_core::rex::RexReadingResponse {
            environment: Some(rex_of(sessions)),
            problem: None,
        },
        ..KeptReading::default()
    })
}

pub fn failed(message: &str) -> ApiResult<KeptReading> {
    Err(ApiError::new(500, message))
}

pub fn password() -> DialPrompt {
    DialPrompt::Auth(AuthPromptInfo {
        name: Some("Sign in".into()),
        instructions: Some(String::new()),
        prompts: vec![AuthPromptField {
            prompt: "Password:".into(),
            echo: false,
        }],
        ..AuthPromptInfo::default()
    })
}

/// The key of a host met for the first time.
pub fn host_key() -> DialPrompt {
    DialPrompt::HostKey(HostKeyChallenge {
        host: "box".into(),
        port: 22,
        key_type: "ssh-ed25519".into(),
        fingerprint: "SHA256:test".into(),
        state: TrustState::New,
        previous: None,
        hop: None,
        destination: None,
    })
}

pub fn ok() -> KeptActionResponse {
    KeptActionResponse {
        ok: true,
        ..KeptActionResponse::default()
    }
}

pub fn refused(output: &str) -> KeptActionResponse {
    KeptActionResponse {
        ok: false,
        output: output.into(),
        made: None,
    }
}

pub fn made(session: &str, block: &str, name: Option<&str>) -> KeptActionResponse {
    KeptActionResponse {
        ok: true,
        output: String::new(),
        made: Some(KeptMade {
            session: session.into(),
            block: Some(block.into()),
            name: name.map(str::to_owned),
        }),
    }
}

pub fn offline() -> RexLink {
    RexLink::new(RexLinkState::Offline)
}

pub fn live() -> RexLink {
    RexLink::new(RexLinkState::Live)
}

/// Not connected, and waiting for the person to sign in.
pub fn login() -> RexLink {
    RexLink {
        reason: Some(RexLinkReason::Login),
        ..offline()
    }
}

pub fn unreachable(problem: &str) -> RexLink {
    RexLink {
        reason: Some(RexLinkReason::Unreachable),
        problem: Some(problem.into()),
        ..offline()
    }
}

pub fn secret(answer: &str) -> DialAnswer {
    DialAnswer::Auth(Some(AuthPromptResponse {
        answers: vec![answer.to_owned()],
        ..AuthPromptResponse::default()
    }))
}
