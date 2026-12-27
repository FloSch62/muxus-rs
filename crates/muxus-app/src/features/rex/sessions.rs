//! The rules of the sessions a server on a host keeps running, whether or not a tab shows
//! them (port of the rules of `client/src/rex-sessions.ts`): what a reading says of a
//! host, when the background tries a host again, what one look at a host does, how a login
//! that did not get through is shown, what a typed destination stands for, why a host was not
//! added, which tab can have its session or its terminal ended, and the tab an action made.
//! [`super::hub::RexHub`] holds the state, the timers and the connections, and asks these.
//!
//! Two servers keep sessions: Rex, and tmux. Both are described the same way, as sessions of
//! windows of terminals, each session saying which server keeps it, so one set of rules lists,
//! opens and follows them. Rex was the first, which is why the names here say `rex` where
//! they mean either.

use std::collections::HashMap;

use muxus_core::environments::{
    EnvironmentProblem, EnvironmentProvider, HostEnvironment, KeptTerminal,
};
use muxus_core::protocol::{SessionProfile, SshProfile};
use muxus_core::rex::{
    KeptMade, RexAction, RexReadingResponse, RexSession, RexSplitSide, SessionServer,
};
use muxus_core::tmux::{TmuxAction, TmuxReadingResponse};
use muxus_session::ApiError;

use super::hosts::{
    Found, KeptFound, RexHostRecord, RexHosts, RexLink, RexLinkReason, RexLinkState,
    record_has_server, record_listed,
};
use super::info::server_name;
use super::tabs::{
    attached_tab, host_suffix, kept_target, rex_host_of_tab, rex_profile, rex_session_tabs,
};
use crate::features::environments::model::EnvironmentHost;
use crate::state::tab_groups::{SplitRequest, group_key};
use crate::state::tab_titles::{automatic_title, automatic_title_patch};
use crate::state::tabs::{SessionSetEntry, TabPatch, TabStatus, TabsState, TerminalTab};
use crate::state::workspace_layout::PaneDirection;

/// How often a host is read again because its server said that something changed.
pub const NEWS_READ_MS: u64 = 700;
/// How often the sessions on screen are read again while the window is visible.
pub const TEND_MS: u64 = 4_000;
/// How soon a connection that dropped is made again.
pub const QUIET_REDIAL_MS: i64 = 3_000;
/// The first wait after a try that did not get through; it doubles up to the longest.
pub const QUIET_RETRY_MS: i64 = 15_000;
pub const QUIET_RETRY_MAX_MS: i64 = 5 * 60_000;
/// After this many tries in a row the background stops until something changes.
pub const QUIET_RETRY_LIMIT: u32 = 12;
/// Background logins under way at once: a list of unreachable hosts must not hold up the rest
/// for long.
pub const QUIET_PARALLEL: usize = 6;

fn said(text: &Option<String>) -> Option<&str> {
    text.as_deref().filter(|text| !text.is_empty())
}

// ---------------------------------------------------------------------------
// Asking a server for something
// ---------------------------------------------------------------------------

/// What Muxus asks of the server that keeps a session, besides attaching to a terminal
/// (`KeptAction`): the action, for the server it goes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeptAction {
    Rex(RexAction),
    Tmux(TmuxAction),
}

impl KeptAction {
    /// The server the action is sent to.
    pub fn server(&self) -> SessionServer {
        match self {
            KeptAction::Rex(_) => SessionServer::Rex,
            KeptAction::Tmux(_) => SessionServer::Tmux,
        }
    }

    /// Start a session with one shell. Without a name the server picks one.
    pub fn new_session(server: SessionServer, name: Option<String>) -> Self {
        let name = name.filter(|name| !name.is_empty());
        match server {
            SessionServer::Rex => KeptAction::Rex(RexAction::NewSession { name }),
            SessionServer::Tmux => KeptAction::Tmux(TmuxAction::NewSession { name }),
        }
    }

    /// A new terminal in a window of its own.
    pub fn new_window(server: SessionServer, session: &str) -> Self {
        let session = session.to_owned();
        match server {
            SessionServer::Rex => KeptAction::Rex(RexAction::NewWindow { session }),
            SessionServer::Tmux => KeptAction::Tmux(TmuxAction::NewWindow { session }),
        }
    }

    /// A new terminal on a side of an existing one.
    pub fn split(
        server: SessionServer,
        session: &str,
        block: &str,
        direction: RexSplitSide,
    ) -> Self {
        let (session, block) = (session.to_owned(), block.to_owned());
        match server {
            SessionServer::Rex => KeptAction::Rex(RexAction::Split {
                session,
                block,
                direction,
            }),
            SessionServer::Tmux => KeptAction::Tmux(TmuxAction::Split {
                session,
                block,
                direction,
            }),
        }
    }

    pub fn rename_session(server: SessionServer, session: &str, name: &str) -> Self {
        let (session, name) = (session.to_owned(), name.to_owned());
        match server {
            SessionServer::Rex => KeptAction::Rex(RexAction::RenameSession { session, name }),
            SessionServer::Tmux => KeptAction::Tmux(TmuxAction::RenameSession { session, name }),
        }
    }

    /// An empty name gives the window the server's own name back.
    pub fn rename_window(server: SessionServer, session: &str, window: &str, name: &str) -> Self {
        let (session, window, name) = (session.to_owned(), window.to_owned(), name.to_owned());
        match server {
            SessionServer::Rex => KeptAction::Rex(RexAction::RenameWindow {
                session,
                window,
                name,
            }),
            SessionServer::Tmux => KeptAction::Tmux(TmuxAction::RenameWindow {
                session,
                window,
                name,
            }),
        }
    }

    /// End the program of one terminal.
    pub fn close_terminal(server: SessionServer, session: &str, block: &str) -> Self {
        let (session, block) = (session.to_owned(), block.to_owned());
        match server {
            SessionServer::Rex => KeptAction::Rex(RexAction::CloseTerminal { session, block }),
            SessionServer::Tmux => KeptAction::Tmux(TmuxAction::CloseTerminal { session, block }),
        }
    }

    pub fn close_window(server: SessionServer, session: &str, window: &str) -> Self {
        let (session, window) = (session.to_owned(), window.to_owned());
        match server {
            SessionServer::Rex => KeptAction::Rex(RexAction::CloseWindow { session, window }),
            SessionServer::Tmux => KeptAction::Tmux(TmuxAction::CloseWindow { session, window }),
        }
    }

    /// End every program in a session.
    pub fn end_session(server: SessionServer, session: &str) -> Self {
        let session = session.to_owned();
        match server {
            SessionServer::Rex => KeptAction::Rex(RexAction::EndSession { session }),
            SessionServer::Tmux => KeptAction::Tmux(TmuxAction::EndSession { session }),
        }
    }
}

/// What is said when a server turned an action down without a word of its own.
pub fn refused(server: SessionServer) -> String {
    format!("{} refused.", server_name(server))
}

// ---------------------------------------------------------------------------
// Reading
// ---------------------------------------------------------------------------

/// What one reading of a host's session servers gives (`KeptSessionsResponse`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct KeptReading {
    pub rex: RexReadingResponse,
    pub tmux: TmuxReadingResponse,
}

impl KeptReading {
    /// What the list of remembered hosts is told. A server that could not be asked just now
    /// keeps the sessions it was known to have.
    pub fn found(&self) -> KeptFound {
        KeptFound {
            rex: match &self.rex.environment {
                Some(environment) => Found::Read(environment.clone()),
                None if said(&self.rex.problem).is_some() => Found::Unread,
                None => Found::Absent,
            },
            tmux: match &self.tmux.environment {
                _ if said(&self.tmux.problem).is_some() => Found::Unread,
                Some(environment) => Found::Read(environment.clone()),
                None => Found::Absent,
            },
        }
    }

    /// Why a server that is there could not be read: what Rex said, else what tmux said.
    pub fn problem(&self) -> Option<String> {
        match &self.rex.problem {
            Some(problem) => Some(problem.clone()),
            None => said(&self.tmux.problem).map(|problem| format!("tmux: {problem}")),
        }
        .filter(|problem| !problem.is_empty())
    }

    /// What the panel's entry for the host shows after this reading (the end of
    /// `refreshRex`): what the host's other tools said stays, and what its Rex and its tmux
    /// said takes the place of their last reading.
    pub fn panel_after(
        &self,
        environments: &[HostEnvironment],
        problems: &[EnvironmentProblem],
    ) -> (Vec<HostEnvironment>, Vec<EnvironmentProblem>) {
        let kept = |provider: EnvironmentProvider| {
            matches!(
                provider,
                EnvironmentProvider::Rex | EnvironmentProvider::Tmux
            )
        };
        let mut shown: Vec<HostEnvironment> = environments
            .iter()
            .filter(|environment| {
                !matches!(
                    environment,
                    HostEnvironment::Rex(_) | HostEnvironment::Tmux(_)
                )
            })
            .cloned()
            .collect();
        shown.extend(self.rex.environment.clone().map(HostEnvironment::Rex));
        shown.extend(self.tmux.environment.clone().map(HostEnvironment::Tmux));
        let mut told: Vec<EnvironmentProblem> = problems
            .iter()
            .filter(|problem| !kept(problem.provider))
            .cloned()
            .collect();
        let trouble = [
            (EnvironmentProvider::Rex, &self.rex.problem),
            (EnvironmentProvider::Tmux, &self.tmux.problem),
        ];
        for (provider, problem) in trouble {
            if let Some(message) = said(problem) {
                told.push(EnvironmentProblem {
                    provider,
                    message: message.to_owned(),
                });
            }
        }
        (shown, told)
    }
}

/// What the last reading of a host found: something that keeps sessions, or why there was
/// nothing to list.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LastReading {
    pub found: bool,
    pub problem: Option<String>,
}

/// The link of a host that was read just now.
pub fn read_link(problem: Option<String>) -> RexLink {
    RexLink {
        state: RexLinkState::Live,
        reason: None,
        problem,
    }
}

/// Why a reading did not come back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadFailure {
    /// The connection the reading went over is gone: the next look finds another, or none.
    Gone,
    /// The connection is there, but the reading did not come back over it: a network that
    /// stopped answering, or a host that lets no further command in beside a shell
    /// (MaxSessions).
    Unread,
}

pub fn read_failure(error: &ApiError) -> ReadFailure {
    if error.status == 404 {
        ReadFailure::Gone
    } else {
        ReadFailure::Unread
    }
}

/// What the list says once `failures` readings in a row did not come back over a connection
/// that still looks up. One slip is let pass; after two in a row the list says that it is not
/// current, and why. A connection that is in fact dead notices by itself and is then made
/// again.
pub fn unread_link(failures: u32, said: &str) -> Option<RexLink> {
    (failures >= 2).then(|| {
        read_link(Some(format!(
            "The sessions could not be read just now: {said}"
        )))
    })
}

// ---------------------------------------------------------------------------
// Staying connected for the list
// ---------------------------------------------------------------------------
//
// The sidebar can display cached sessions with no SSH connection. Only hosts selected for
// monitoring keep a separate login beyond a tab or a user action.

/// What the background has tried for a host in this run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuietTries {
    /// A connection was up at some point in this run.
    pub reached: bool,
    pub tried_at: i64,
    /// Tries in a row that did not get through.
    pub failures: u32,
}

impl QuietTries {
    /// A connection is up, or was until `now`: it is made again soon.
    pub fn reached(now: i64) -> Self {
        Self {
            reached: true,
            tried_at: now,
            failures: 0,
        }
    }
}

/// Whether the background may try a host at `now` (milliseconds since the epoch).
pub fn quiet_try_due(tries: Option<&QuietTries>, now: i64) -> bool {
    let Some(tries) = tries else {
        return true;
    };
    if tries.failures >= QUIET_RETRY_LIMIT {
        return false;
    }
    let wait = if tries.failures == 0 {
        QUIET_REDIAL_MS
    } else {
        QUIET_RETRY_MAX_MS.min(QUIET_RETRY_MS.saturating_mul(1 << (tries.failures - 1).min(30)))
    };
    now - tries.tried_at >= wait
}

/// The network may lead somewhere else now: the computer came back online, or the person came
/// back to the window, perhaps after joining a VPN. Hosts that could not be reached are tried
/// again at the next look instead of after the rest of their wait. Tries of the last seconds
/// stand, so coming and going between windows does not turn into a stream of logins.
pub fn retry_unreachable(tries: &mut HashMap<String, QuietTries>, now: i64) {
    for tried in tries.values_mut() {
        if tried.failures == 0 || now - tried.tried_at < QUIET_RETRY_MS {
            continue;
        }
        tried.failures = 1;
        tried.tried_at = 0;
    }
}

/// Whether the sidebar lists the host's Rex or tmux sessions and is to keep them current
/// (`keepsRexCurrent`): the host was chosen for it, or the setting says all are.
pub fn keeps_rex_current(record: Option<&RexHostRecord>, stay_connected: bool) -> bool {
    let Some(record) = record else {
        return false;
    };
    if record.system_open_ssh == Some(true) || !record_listed(Some(record)) {
        return false;
    }
    record.monitor_sessions == Some(true) || stay_connected
}

/// How an attempt to keep a connection to a host ended (`KeptConnection`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct KeptConnection {
    pub reached: bool,
    /// What the login said when it did not get through.
    pub problem: Option<String>,
    /// A quiet attempt stopped where a person would have been asked something.
    pub unanswered: bool,
    /// Given up on from this side, before it got anywhere.
    pub cancelled: bool,
}

impl KeptConnection {
    pub fn reached() -> Self {
        Self {
            reached: true,
            ..Self::default()
        }
    }

    pub fn not_reached() -> Self {
        Self::default()
    }
}

/// The link of a host nothing is connected to; one whose login asks waits for the person.
pub fn offline_link(asks: bool) -> RexLink {
    RexLink {
        state: RexLinkState::Offline,
        reason: asks.then_some(RexLinkReason::Login),
        problem: None,
    }
}

/// What a background login that did not get through leaves behind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuietEnd {
    /// A person's own attempt took over: its result is the one that counts.
    Cancelled,
    /// The login asks: not something waiting helps with, and not something to knock for again.
    Asks { link: RexLink },
    /// The host did not answer: it is tried again after a wait that grows.
    Unreachable { tries: QuietTries, link: RexLink },
}

pub fn quiet_end(result: &KeptConnection, previous: Option<&QuietTries>, now: i64) -> QuietEnd {
    if result.cancelled {
        return QuietEnd::Cancelled;
    }
    if result.unanswered {
        return QuietEnd::Asks {
            link: offline_link(true),
        };
    }
    QuietEnd::Unreachable {
        tries: QuietTries {
            reached: previous.is_some_and(|previous| previous.reached),
            tried_at: now,
            failures: previous.map_or(0, |previous| previous.failures) + 1,
        },
        link: RexLink {
            state: RexLinkState::Offline,
            reason: Some(RexLinkReason::Unreachable),
            problem: said(&result.problem).map(str::to_owned),
        },
    }
}

/// What a login a person asked for leaves behind when it did not get through: how the host is
/// shown, and whether they are told. `asked` says the login put a question to them, `dismissed`
/// that they turned one down, `asks` that the host is known to ask.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskedEnd {
    pub link: RexLink,
    /// The words of the toast, and its details; nothing when giving up was their own doing.
    pub told: Option<(String, Option<String>)>,
}

pub fn asked_end(
    host: &EnvironmentHost,
    result: &KeptConnection,
    asked: bool,
    dismissed: bool,
    asks: bool,
) -> AskedEnd {
    if result.cancelled || dismissed {
        return AskedEnd {
            link: offline_link(asks),
            told: None,
        };
    }
    let problem = said(&result.problem).map(str::to_owned);
    AskedEnd {
        link: RexLink {
            state: RexLinkState::Offline,
            reason: Some(if asked {
                RexLinkReason::Login
            } else {
                RexLinkReason::Unreachable
            }),
            problem: problem.clone(),
        },
        told: Some((could_not_connect(host), result.problem.clone())),
    }
}

/// The toast of a login that did not get through.
pub fn could_not_connect(host: &EnvironmentHost) -> String {
    format!("Could not connect to {}.", host.label)
}

/// What the window says when a login is asked for before it can put questions to the person.
pub const NOT_READY_TO_ASK: &str = "Muxus is not ready to ask for sign-ins yet.";

/// What is known of a host nothing can read right now, for one look at it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unconnected<'a> {
    /// A WSL distribution: never started for a list.
    pub wsl: bool,
    /// The host is one the background keeps current.
    pub background: bool,
    pub link: Option<&'a RexLink>,
    /// Its login asks for something only a person can give.
    pub asks: bool,
    /// A background try is due, and there is room for one more.
    pub may_try: bool,
}

/// What one look does about a host nothing can read.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Look {
    /// The link to show from now on, where it changes.
    pub link: Option<RexLink>,
    /// What a stopped distribution kept is gone, and it says so.
    pub stopped: bool,
    /// Connect in the background.
    pub connect: bool,
}

pub fn look_at_unconnected(host: &Unconnected<'_>) -> Look {
    let offline = host
        .link
        .is_some_and(|link| link.state == RexLinkState::Offline);
    if host.wsl {
        return Look {
            link: (!offline).then(|| offline_link(false)),
            stopped: true,
            connect: false,
        };
    }
    if host
        .link
        .is_some_and(|link| link.state == RexLinkState::Connecting)
    {
        return Look::default();
    }
    if !host.background {
        return Look {
            link: (!offline).then(|| offline_link(host.asks)),
            ..Look::default()
        };
    }
    if host.asks {
        let waits = offline
            && host
                .link
                .is_some_and(|link| link.reason == Some(RexLinkReason::Login));
        return Look {
            link: (!waits).then(|| offline_link(true)),
            ..Look::default()
        };
    }
    // What the last try said stays on screen until the next one replaces it.
    Look {
        link: (!offline).then(|| offline_link(false)),
        stopped: false,
        connect: host.may_try,
    }
}

// ---------------------------------------------------------------------------
// Adding a host by naming it
// ---------------------------------------------------------------------------

/// The host a typed destination stands for: `user@host`, an alias from the SSH config,
/// `host:port`. Keyed like a tab that was opened by typing the same.
pub fn typed_rex_host(text: &str) -> Option<EnvironmentHost> {
    let target = text.trim();
    if target.is_empty() || target.chars().any(char::is_whitespace) {
        return None;
    }
    Some(EnvironmentHost {
        key: format!("target:{target}"),
        label: target.to_owned(),
        profile: Some(SshProfile::new(target)),
        ..EnvironmentHost::default()
    })
}

/// How asking for a host's sessions ended (`RexHostAdded`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RexHostAdded {
    /// Its sessions are in the list.
    Added,
    /// Not in the list, and why, unless the person was already told or gave up themselves.
    NotAdded { problem: Option<String> },
}

/// Why a host that was read keeps nothing to list.
pub fn nothing_to_list(
    host: &EnvironmentHost,
    record: Option<&RexHostRecord>,
    reading: Option<&LastReading>,
) -> RexHostAdded {
    let Some(reading) = reading else {
        return RexHostAdded::NotAdded {
            problem: Some(format!("{} could not be read.", host.label)),
        };
    };
    if let Some(problem) = said(&reading.problem) {
        return RexHostAdded::NotAdded {
            problem: Some(problem.to_owned()),
        };
    }
    let place = if host.profile.is_some() {
        format!("on {}", host.label)
    } else if said(&host.wsl).is_some() {
        format!("in {}", host.label)
    } else {
        "on this computer".to_owned()
    };
    RexHostAdded::NotAdded {
        problem: Some(if record_has_server(record, SessionServer::Tmux) {
            format!("tmux keeps no session {place}, and Rex is not installed there.")
        } else {
            format!("Neither Rex nor tmux is installed {place}.")
        }),
    }
}

/// What is said when a listed session is gone from its host.
pub fn no_longer_runs(session: &RexSession, host: &EnvironmentHost) -> String {
    format!("{} no longer runs on {}.", session.label, host.label)
}

/// What is said when a listed terminal was closed since it was read.
pub fn terminal_closed(session: &RexSession) -> String {
    format!("That terminal of {} has been closed.", session.label)
}

// ---------------------------------------------------------------------------
// News from a tab's server
// ---------------------------------------------------------------------------

/// What a tab does with news of the session it shows.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TabNews {
    /// The session has another name now.
    pub renamed: Option<TabRenamed>,
    /// The listed host to read again right away.
    pub host: Option<EnvironmentHost>,
}

/// A tab asks for its session by another name from now on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabRenamed {
    pub tab_id: String,
    pub session: String,
    pub block: String,
    pub name: String,
    /// The title that follows at once, where Muxus gave the tab its title and no reading of
    /// the host will.
    pub title: Option<String>,
}

impl TabRenamed {
    pub fn apply(&self, tabs: &mut TabsState) {
        let Some(tab) = tabs.tab(&self.tab_id) else {
            return;
        };
        let patch = self
            .title
            .as_ref()
            .map(|title| automatic_title_patch(tab, title.clone()));
        tabs.set_rex_terminal(&self.tab_id, &self.session, &self.block, Some(&self.name));
        if let Some(patch) = patch {
            tabs.update(&self.tab_id, patch);
        }
    }
}

/// The server of the session a tab shows said that something about it changed
/// (`rexTabNews`). With a `name` the session was renamed, by a person or by a program in it:
/// the tab asks for it by that name from now on, and a title Muxus gave the tab follows at
/// once. Either way the host is read again right away, so the lists and the other tabs of the
/// session say the same without waiting for the next look, and also while no list is on
/// screen to look. Nothing for a tab that shows no kept terminal.
pub fn tab_news(
    tabs: &[TerminalTab],
    hosts: &RexHosts,
    tab_id: &str,
    name: Option<&str>,
) -> Option<TabNews> {
    let tab = tabs.iter().find(|candidate| candidate.id == tab_id)?;
    let target = kept_target(tab.profile.as_ref())?;
    let session = said(&target.terminal.session)?;
    let block = said(&target.terminal.block)?;
    let host = rex_host_of_tab(hosts, tab);
    let was = target.terminal.name.as_deref();
    let renamed = name
        .filter(|name| !name.is_empty() && Some(*name) != was)
        .map(|name| {
            // Where the host's sessions are listed the reading renames the tab, as it knows
            // the session's terminals. Without one the name is all there is.
            let title = automatic_title(tab);
            let follows = was.filter(|was| {
                host.is_none()
                    && !was.is_empty()
                    && (title == *was || title.starts_with(&format!("{was} · ")))
            });
            TabRenamed {
                tab_id: tab_id.to_owned(),
                session: session.to_owned(),
                block: block.to_owned(),
                name: name.to_owned(),
                title: follows.map(|was| format!("{name}{}", &title[was.len()..])),
            }
        });
    Some(TabNews { renamed, host })
}

// ---------------------------------------------------------------------------
// Ending what a tab shows
// ---------------------------------------------------------------------------

fn tab_session(tab: &TerminalTab) -> Option<&str> {
    kept_target(tab.profile.as_ref()).and_then(|target| said(&target.terminal.session))
}

fn tab_block(tab: &TerminalTab) -> Option<&str> {
    kept_target(tab.profile.as_ref()).and_then(|target| said(&target.terminal.block))
}

/// Whether the session a tab shows can be ended on its server (`canEndTabSession`): the
/// tab is attached, over a connection that can carry the request.
pub fn can_end_tab_session(tab: &TerminalTab) -> bool {
    tab.tool.is_none()
        && tab.status == TabStatus::Connected
        && tab_session(tab).is_some()
        && (matches!(tab.profile, Some(SessionProfile::Local(_))) || said(&tab.conn_id).is_some())
}

/// Whether the terminal a tab shows can be ended on its server (`canEndTabTerminal`).
pub fn can_end_tab_terminal(tab: &TerminalTab) -> bool {
    can_end_tab_session(tab) && tab_block(tab).is_some()
}

/// A terminal may have been replaced or reattached while a confirmation was open.
pub fn same_attachment(current: &TerminalTab, requested: &TerminalTab) -> bool {
    current.id == requested.id
        && group_key(current) == group_key(requested)
        && tab_block(current) == tab_block(requested)
        && current.reconnect_request == requested.reconnect_request
}

/// What closing a tab does about the terminal it is attached to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CloseKept {
    /// The tab closes; the terminal keeps running.
    Detach,
    /// The program of the terminal is ended, for everyone.
    CloseTerminal,
    /// Every program of the session is ended, for everyone.
    EndSession,
}

/// Closing the attachment of a tab, as far as it is settled before anything is asked.
#[derive(Debug, Clone, PartialEq)]
pub struct KeptClose {
    /// The tab as it was when its closing was asked for.
    pub tab: TerminalTab,
    pub action: CloseKept,
    /// The tabs that go with it: all of its session's when the session ends.
    pub affected: Vec<TerminalTab>,
}

/// What closing the attachment of `tab` is about; nothing for a tab that is not attached to a
/// terminal a server keeps.
pub fn kept_close(tabs: &[TerminalTab], tab: &TerminalTab, action: CloseKept) -> Option<KeptClose> {
    tab_session(tab)?;
    if !can_end_tab_session(tab) {
        return None;
    }
    if action != CloseKept::EndSession && tab_block(tab).is_none() {
        return None;
    }
    let affected = if action == CloseKept::EndSession {
        rex_session_tabs(tabs, tab).into_iter().cloned().collect()
    } else {
        vec![tab.clone()]
    };
    Some(KeptClose {
        tab: tab.clone(),
        action,
        affected,
    })
}

/// What is said when the tab is not what it was when its closing was asked for.
pub const TERMINAL_CHANGED: &str = "The terminal changed. Check the tab and try again.";

impl KeptClose {
    /// The ids of the tabs whose unsaved files are asked about first.
    pub fn tab_ids(&self) -> Vec<String> {
        self.affected.iter().map(|tab| tab.id.clone()).collect()
    }

    /// Whether the tab is still the attachment that was meant, now that the questions are
    /// answered.
    pub fn stands(&self, tabs: &[TerminalTab]) -> bool {
        tabs.iter()
            .find(|item| item.id == self.tab.id)
            .is_some_and(|current| {
                can_end_tab_session(current)
                    && current.conn_id == self.tab.conn_id
                    && same_attachment(current, &self.tab)
            })
    }

    /// What the server is asked; nothing to ask for a tab that only detaches.
    pub fn request(&self) -> Option<KeptAction> {
        let target = kept_target(self.tab.profile.as_ref())?;
        let session = said(&target.terminal.session)?;
        match self.action {
            CloseKept::Detach => None,
            CloseKept::EndSession => Some(KeptAction::end_session(target.server, session)),
            CloseKept::CloseTerminal => Some(KeptAction::close_terminal(
                target.server,
                session,
                said(&target.terminal.block)?,
            )),
        }
    }

    /// The tabs to close once the server ended what they showed: those that are still the
    /// attachments they were. An exit event can clear the connection id before the answer to
    /// the action arrives.
    pub fn ended(&self, tabs: &[TerminalTab]) -> Vec<String> {
        self.affected
            .iter()
            .filter(|previous| {
                tabs.iter()
                    .find(|item| item.id == previous.id)
                    .is_some_and(|item| same_attachment(item, previous))
            })
            .map(|previous| previous.id.clone())
            .collect()
    }
}

// ---------------------------------------------------------------------------
// The terminal an action made
// ---------------------------------------------------------------------------

/// The tab of a terminal an action made (`openMade`).
#[derive(Debug, Clone, PartialEq)]
pub struct MadeTab {
    pub profile: SessionProfile,
    pub title: String,
    pub color: Option<String>,
}

/// What the tab of a terminal an action made on `host` is: attached to it, and called after
/// the name the server gave, else its session, else the server.
pub fn made_tab(
    host: &EnvironmentHost,
    made: &KeptMade,
    server: SessionServer,
    session: Option<&RexSession>,
) -> MadeTab {
    let name = made
        .name
        .clone()
        .or_else(|| session.map(|session| session.label.clone()))
        .unwrap_or_else(|| server_name(server).to_owned());
    let profile = rex_profile(
        host,
        KeptTerminal {
            session: Some(made.session.clone()),
            block: said(&made.block).map(str::to_owned),
            name: Some(name.clone()),
            ..KeptTerminal::default()
        },
        server,
    );
    MadeTab {
        profile,
        title: format!("{name}{}", host_suffix(host)),
        color: host.color.clone(),
    }
}

/// Open the terminal an action made: in a tab, or where every tab has a pane of its own and
/// it was split off another, in a pane on that side of the other's.
pub fn open_made(
    tabs: &mut TabsState,
    host: &EnvironmentHost,
    made: &KeptMade,
    server: SessionServer,
    session: Option<&RexSession>,
    split: Option<SplitRequest>,
) -> String {
    let tab = made_tab(host, made, server, session);
    if let Some(split) = split
        && tabs.groups.is_some()
    {
        return tabs.open_pane(
            SessionSetEntry {
                profile: tab.profile,
                title: tab.title,
                color: tab.color,
            },
            None,
            Some(split),
            None,
        );
    }
    let id = tabs.open(tab.profile, tab.title);
    if let Some(color) = said(&tab.color) {
        tabs.update(
            &id,
            TabPatch {
                color: Some(Some(color.to_owned())),
                ..TabPatch::default()
            },
        );
    }
    id
}

/// Open the terminal a split made beside or below `terminal`: here in a pane on the same side
/// of the tab that shows the existing one, when a tab does (`splitRexTerminal`).
pub fn open_split(
    tabs: &mut TabsState,
    host: &EnvironmentHost,
    session: &RexSession,
    terminal: &str,
    direction: PaneDirection,
    made: &KeptMade,
) -> String {
    let beside = attached_tab(tabs, host, session, terminal);
    let pane = beside
        .as_deref()
        .and_then(|id| tabs.tab(id))
        .map(|tab| tab.pane_id.clone());
    if let Some(pane) = pane
        && let Some(added) = tabs.split(&pane, direction)
    {
        tabs.focus_pane(&added);
    }
    open_made(
        tabs,
        host,
        made,
        session.server(),
        Some(session),
        beside.map(|source| SplitRequest { source, direction }),
    )
}

/// The side of a terminal a pane direction splits off on.
pub fn split_side(direction: PaneDirection) -> RexSplitSide {
    match direction {
        PaneDirection::Left => RexSplitSide::Left,
        PaneDirection::Right => RexSplitSide::Right,
        PaneDirection::Up => RexSplitSide::Up,
        PaneDirection::Down => RexSplitSide::Down,
    }
}
