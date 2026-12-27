//! The tabs of terminals a server keeps (port of `client/src/rex-tabs.ts`): the profile of
//! such a tab, which tabs show a host or a session, what opening a terminal, a window or a
//! session puts where, and how the tabs follow what is read.
//!
//! The tab model needs no window, so what opens something does it on the [`TabsState`] it is
//! handed. What the client does through the network or a dialog is left to the caller, and
//! named where it is: asking about unsaved files before tabs close, and asking the server for
//! a terminal beside another.

use std::collections::{HashMap, HashSet};

use muxus_core::environments::{EnvironmentTarget, KeptTerminal};
use muxus_core::protocol::{LocalProfile, SessionProfile, SshProfile};
use muxus_core::rex::{
    KeptActionResponse, RexAction, RexLayout, RexLayoutDirection, RexSession, RexSplitSide,
    RexTerminalInfo, RexWindow, SessionServer,
};
use muxus_core::tmux::TmuxAction;
use muxus_core::wsl::{wsl_distribution_of, wsl_launch};
use muxus_session::environments::EnvironmentSource;
use muxus_store::prefs::state::NewTerminalKind;

use super::hosts::{
    RexHostRecord, RexHosts, RexLink, RexLinkState, record_has_server, rex_record_host,
};
use super::info::{rex_tab_title, rex_terminal_by_id, server_name};
use crate::features::environments::model::{EnvironmentHost, LOCAL_ENVIRONMENT_KEY};
use crate::state::tab_groups::target_key;
use crate::state::tab_titles::{automatic_title, automatic_title_patch};
use crate::state::tabs::{TabPatch, TabsState, TerminalTab};
use crate::state::workspace_layout::{PaneDirection, PaneNode, SplitDirection, parent_split};

/// A terminal a server keeps, as the profile of a tab names it (`KeptTarget`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeptTarget<'a> {
    pub server: SessionServer,
    pub terminal: &'a KeptTerminal,
}

impl<'a> KeptTarget<'a> {
    fn session(&self) -> Option<&'a str> {
        said(&self.terminal.session)
    }

    fn block(&self) -> Option<&'a str> {
        said(&self.terminal.block)
    }

    fn shows(&self, session: &RexSession) -> bool {
        self.terminal.session.as_deref() == Some(session.id.as_str())
            && self.server == session.server()
    }
}

fn said(text: &Option<String>) -> Option<&str> {
    text.as_deref().filter(|text| !text.is_empty())
}

/// The environment of a profile that asks `server` for `terminal`.
pub fn kept_environment(server: SessionServer, terminal: KeptTerminal) -> EnvironmentTarget {
    match server {
        SessionServer::Rex => EnvironmentTarget::Rex(terminal),
        SessionServer::Tmux => EnvironmentTarget::Tmux(terminal),
    }
}

/// The kept terminal a profile names: one of an SSH or a local profile, as those are the
/// profiles a kept tab has.
pub fn kept_target(profile: Option<&SessionProfile>) -> Option<KeptTarget<'_>> {
    let environment = match profile? {
        SessionProfile::Ssh(profile) => profile.environment.as_ref(),
        SessionProfile::Local(profile) => profile.environment.as_ref(),
        _ => None,
    }?;
    Some(KeptTarget {
        server: environment.session_server()?,
        terminal: environment.kept_terminal()?,
    })
}

/// The profile of a tab that shows something a WSL distribution runs. It names the
/// distribution the way a shell profile does (`wslProfile`).
fn wsl_profile(distribution: &str, environment: EnvironmentTarget) -> LocalProfile {
    LocalProfile {
        shell: Some("wsl.exe".into()),
        args: Some(vec!["-d".into(), distribution.to_owned()]),
        environment: Some(environment),
        ..LocalProfile::default()
    }
}

fn enters_wsl(profile: &LocalProfile) -> bool {
    wsl_launch(
        profile.shell.as_deref(),
        profile.args.as_deref().unwrap_or_default(),
    )
    .is_some()
}

/// The distribution a local tab is in: the one its launch names, or for plain `wsl.exe` the
/// default one, which the server names once the tab is open (`tabWslDistribution`).
fn tab_wsl_distribution(tab: &TerminalTab) -> Option<String> {
    let SessionProfile::Local(profile) = tab.profile.as_ref()? else {
        return None;
    };
    let launch = wsl_launch(
        profile.shell.as_deref(),
        profile.args.as_deref().unwrap_or_default(),
    )?;
    launch
        .distribution
        .or_else(|| tab.wsl.as_ref().map(|wsl| wsl.distribution.clone()))
}

/// The profile of a tab attached to a terminal a server on `host` keeps.
pub fn rex_profile(
    host: &EnvironmentHost,
    target: KeptTerminal,
    server: SessionServer,
) -> SessionProfile {
    let environment = kept_environment(server, target);
    if let Some(distribution) = said(&host.wsl) {
        return SessionProfile::Local(wsl_profile(distribution, environment));
    }
    match &host.profile {
        Some(profile) => SessionProfile::Ssh(SshProfile {
            environment: Some(environment),
            ..profile.clone()
        }),
        None => SessionProfile::Local(LocalProfile {
            environment: Some(environment),
            ..LocalProfile::default()
        }),
    }
}

/// What follows a tab's title on a host that is not this computer.
pub fn host_suffix(host: &EnvironmentHost) -> String {
    if host.profile.is_some() || said(&host.wsl).is_some() {
        format!(" · {}", host.label)
    } else {
        String::new()
    }
}

/// Where the server that keeps a tab's terminal is asked for something (`EnvironmentSource`
/// of the client).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeptSource {
    /// On this computer.
    Local,
    /// In the tab's WSL distribution.
    Wsl { distribution: String },
    /// Over the tab's own connection.
    Ssh { conn_id: String },
}

impl KeptSource {
    /// The source as the backend takes it.
    pub fn environment_source(&self) -> Option<EnvironmentSource> {
        match self {
            KeptSource::Local => Some(EnvironmentSource::Local),
            KeptSource::Wsl { distribution } => Some(EnvironmentSource::wsl(distribution.clone())),
            KeptSource::Ssh { conn_id } => Some(EnvironmentSource::ssh(conn_id.clone())),
        }
    }
}

/// Where the server that keeps a tab's terminal is asked for something: on this computer, in
/// the tab's WSL distribution, or over its own connection.
pub fn tab_kept_source(tab: &TerminalTab) -> Option<KeptSource> {
    if let Some(SessionProfile::Local(profile)) = &tab.profile {
        if !enters_wsl(profile) {
            return Some(KeptSource::Local);
        }
        return tab_wsl_distribution(tab).map(|distribution| KeptSource::Wsl { distribution });
    }
    said(&tab.conn_id).map(|conn_id| KeptSource::Ssh {
        conn_id: conn_id.to_owned(),
    })
}

/// The title Muxus gives the tab of a terminal on a host.
fn rex_title_on(
    host: &EnvironmentHost,
    session: &RexSession,
    terminal: &RexTerminalInfo,
) -> String {
    format!("{}{}", rex_tab_title(session, terminal), host_suffix(host))
}

/// The kept terminal a tab is attached to on `host`, or nothing for any other tab.
pub fn rex_target_on<'a>(tab: &'a TerminalTab, host: &EnvironmentHost) -> Option<KeptTarget<'a>> {
    let profile = tab.profile.as_ref()?;
    let target = kept_target(Some(profile))?;
    if let Some(distribution) = said(&host.wsl) {
        let same = tab_wsl_distribution(tab)
            .is_some_and(|own| own.to_lowercase() == distribution.to_lowercase());
        return same.then_some(target);
    }
    let Some(of_host) = &host.profile else {
        let here = matches!(profile, SessionProfile::Local(local) if !enters_wsl(local));
        return here.then_some(target);
    };
    let SessionProfile::Ssh(profile) = profile else {
        return None;
    };
    let same = match said(&of_host.profile_id) {
        Some(id) => profile.profile_id.as_deref() == Some(id),
        None => said(&profile.profile_id).is_none() && profile.target == of_host.target,
    };
    same.then_some(target)
}

/// The tabs of this window attached to a host's Rex terminals, in tab order: those of one
/// session, or of every session on the host.
pub fn rex_tabs<'a>(
    tabs: &'a [TerminalTab],
    host: &EnvironmentHost,
    session: Option<&RexSession>,
) -> Vec<&'a TerminalTab> {
    tabs.iter()
        .filter(|tab| {
            rex_target_on(tab, host)
                .is_some_and(|target| session.is_none_or(|session| target.shows(session)))
        })
        .collect()
}

/// The tabs of this window attached to the Rex session `tab` shows, itself included: what
/// opening the session with its layout put on screen.
pub fn rex_session_tabs<'a>(tabs: &'a [TerminalTab], tab: &TerminalTab) -> Vec<&'a TerminalTab> {
    let Some(profile) = &tab.profile else {
        return Vec::new();
    };
    let Some(target) = kept_target(Some(profile)).filter(|target| target.session().is_some())
    else {
        return Vec::new();
    };
    let key = target_key(profile);
    tabs.iter()
        .filter(|candidate| {
            let Some(other) = &candidate.profile else {
                return false;
            };
            if other.kind() != profile.kind() {
                return false;
            }
            kept_target(Some(other)).is_some_and(|theirs| {
                theirs.server == target.server && theirs.terminal.session == target.terminal.session
            }) && target_key(other) == key
        })
        .collect()
}

fn ids(tabs: Vec<&TerminalTab>) -> Vec<String> {
    tabs.into_iter().map(|tab| tab.id.clone()).collect()
}

/// Every tab of the Rex session a tab shows, to close them: the session keeps running on its
/// server (`closeRexSessionTabs`, before [`close_tabs`]).
pub fn rex_session_tab_ids(tabs: &TabsState, tab_id: &str) -> Vec<String> {
    tabs.tab(tab_id)
        .map(|tab| ids(rex_session_tabs(&tabs.tabs, tab)))
        .unwrap_or_default()
}

/// The tabs of this window whose terminals were ended on purpose just now: all of a session's,
/// or those of the terminals named. Left open they would only say that their terminal is gone,
/// and offer to start it again (`closeEndedRexTabs`, before [`close_tabs`]).
pub fn ended_rex_tab_ids(
    tabs: &TabsState,
    host: &EnvironmentHost,
    session: &RexSession,
    terminals: Option<&[String]>,
) -> Vec<String> {
    rex_tabs(&tabs.tabs, host, Some(session))
        .into_iter()
        .filter(|tab| {
            let Some(terminals) = terminals else {
                return true;
            };
            rex_target_on(tab, host)
                .and_then(|target| target.block())
                .is_some_and(|block| terminals.iter().any(|ended| ended == block))
        })
        .map(|tab| tab.id.clone())
        .collect()
}

/// Every tab of this window that shows a session, or any session of a host
/// (`closeRexTabs`, before [`close_tabs`]).
pub fn rex_tab_ids(
    tabs: &TabsState,
    host: &EnvironmentHost,
    session: Option<&RexSession>,
) -> Vec<String> {
    ids(rex_tabs(&tabs.tabs, host, session))
}

/// Close tabs of kept terminals, and say how many. The terminals keep running on the server:
/// a Rex tab only detaches, so nothing is asked beyond unsaved files, and that the caller has
/// asked already (`confirmDiscardRemoteEditors` over these ids; declined, nothing closes). A
/// pane left without tabs goes too.
pub fn close_tabs(tabs: &mut TabsState, ids: &[String]) -> usize {
    for id in ids {
        tabs.close(id);
    }
    ids.len()
}

/// The open tab already attached to a terminal, if there is one in this window.
pub fn attached_tab(
    tabs: &TabsState,
    host: &EnvironmentHost,
    session: &RexSession,
    block: &str,
) -> Option<String> {
    tabs.tabs
        .iter()
        .find(|tab| {
            rex_target_on(tab, host).is_some_and(|target| {
                target.shows(session) && target.terminal.block.as_deref() == Some(block)
            })
        })
        .map(|tab| tab.id.clone())
}

fn color_as_host(tabs: &mut TabsState, id: &str, host: &EnvironmentHost) {
    if let Some(color) = said(&host.color) {
        tabs.update(
            id,
            TabPatch {
                color: Some(Some(color.to_owned())),
                ..TabPatch::default()
            },
        );
    }
}

fn open_tab(
    tabs: &mut TabsState,
    host: &EnvironmentHost,
    session: &RexSession,
    terminal: &RexTerminalInfo,
) -> String {
    let target = KeptTerminal {
        session: Some(session.id.clone()),
        block: Some(terminal.id.clone()),
        name: Some(session.label.clone()),
        ..KeptTerminal::default()
    };
    let id = tabs.open(
        rex_profile(host, target, session.server()),
        rex_title_on(host, session, terminal),
    );
    color_as_host(tabs, &id, host);
    id
}

/// Attach to one terminal in a tab, or bring the tab that already shows it to the front.
pub fn open_rex_terminal(
    tabs: &mut TabsState,
    host: &EnvironmentHost,
    session: &RexSession,
    terminal: &RexTerminalInfo,
) -> String {
    if let Some(existing) = attached_tab(tabs, host, session, &terminal.id) {
        tabs.activate(&existing);
        return existing;
    }
    open_tab(tabs, host, session, terminal)
}

/// The terminals of a layout in reading order.
pub fn rex_layout_terminals(layout: Option<&RexLayout>) -> Vec<&str> {
    layout.map(RexLayout::terminals).unwrap_or_default()
}

fn split_direction(direction: RexLayoutDirection) -> SplitDirection {
    match direction {
        RexLayoutDirection::Horizontal => SplitDirection::Horizontal,
        RexLayoutDirection::Vertical => SplitDirection::Vertical,
    }
}

/// The canvas of a layout whose terminals are open in the tabs `shown` names.
fn canvas_of(
    layout: &RexLayout,
    shown: &HashMap<&str, String>,
    tabs: &TabsState,
) -> Option<PaneNode> {
    match layout {
        RexLayout::Terminal { terminal } => {
            let tab = tabs.tab(shown.get(terminal.as_str())?)?;
            Some(PaneNode::pane(tab.pane_id.clone(), Some(&tab.id)))
        }
        RexLayout::Split {
            direction,
            ratio,
            first,
            second,
        } => match (
            canvas_of(first, shown, tabs),
            canvas_of(second, shown, tabs),
        ) {
            (Some(a), Some(b)) => Some(PaneNode::split(
                format!("kept-{}", a.id()),
                split_direction(*direction),
                ratio.clamp(0.1, 0.9),
                a,
                b,
            )),
            (a, b) => a.or(b),
        },
    }
}

/// Put the terminals of a layout into panes split off `pane_id`, as the layout splits them.
fn place(
    tabs: &mut TabsState,
    host: &EnvironmentHost,
    session: &RexSession,
    window: &RexWindow,
    layout: &RexLayout,
    pane_id: &str,
    opened: &mut Vec<String>,
) {
    match layout {
        RexLayout::Terminal { terminal } => {
            // The last of them, should the server list an id twice.
            let Some(terminal) = window
                .terminals
                .iter()
                .rfind(|listed| listed.id == *terminal)
            else {
                return;
            };
            tabs.focus_pane(pane_id);
            opened.push(open_tab(tabs, host, session, terminal));
        }
        RexLayout::Split {
            direction,
            ratio,
            first,
            second,
        } => {
            let side = match direction {
                RexLayoutDirection::Horizontal => PaneDirection::Right,
                RexLayoutDirection::Vertical => PaneDirection::Down,
            };
            let Some(added) = tabs.split(pane_id, side) else {
                return;
            };
            let split = parent_split(&tabs.root, &added).map(|(split, _)| split.id.clone());
            if let Some(split) = split {
                tabs.resize_split(&split, *ratio);
            }
            place(tabs, host, session, window, first, pane_id, opened);
            place(tabs, host, session, window, second, &added, opened);
        }
    }
}

/// Open a window of a session the way Rex arranges it: each terminal in a pane of its own,
/// split and sized as on the server. The arrangement is taken once; panes moved here or there
/// afterwards stay where each side put them.
pub fn open_rex_window(
    tabs: &mut TabsState,
    host: &EnvironmentHost,
    session: &RexSession,
    window: &RexWindow,
) -> Vec<String> {
    if tabs.groups.is_some() {
        let mut order: Vec<&str> = Vec::new();
        let mut shown: HashMap<&str, String> = HashMap::new();
        for terminal in &window.terminals {
            let id = open_rex_terminal(tabs, host, session, terminal);
            if shown.insert(&terminal.id, id).is_none() {
                order.push(&terminal.id);
            }
        }
        let root = window
            .layout
            .as_ref()
            .and_then(|layout| canvas_of(layout, &shown, tabs));
        if let Some(root) = root {
            tabs.show_together(&root);
        }
        let opened: Vec<String> = order
            .into_iter()
            .filter_map(|terminal| shown.get(terminal).cloned())
            .collect();
        if let Some(first) = opened.first() {
            tabs.activate(first);
        }
        return opened;
    }
    let mut opened = Vec::new();
    let tiled: HashSet<&str> = rex_layout_terminals(window.layout.as_ref())
        .into_iter()
        .collect();
    if let Some(layout) = window.layout.as_ref().filter(|_| !tiled.is_empty()) {
        let pane = tabs.active_pane_id.clone();
        place(tabs, host, session, window, layout, &pane, &mut opened);
    }
    // Terminals outside the tiled layout (floating ones) open as tabs beside the rest.
    for terminal in &window.terminals {
        if !tiled.contains(terminal.id.as_str()) {
            opened.push(open_tab(tabs, host, session, terminal));
        }
    }
    if let Some(first) = opened.first() {
        tabs.activate(first);
    }
    opened
}

/// What opening a session comes to in a window, given the tabs it has.
#[derive(Debug, Clone, PartialEq)]
pub enum SessionOpening<'a> {
    /// Every terminal of it is in a tab here: the session comes to the front, by this tab
    /// unless one of its tabs is in front already.
    Shown { front: Option<String> },
    /// Some of it is on screen: the rest joins those tabs in `pane`, and the first of the rest
    /// comes to the front.
    Rest {
        pane: String,
        missing: Vec<&'a RexTerminalInfo>,
    },
    /// An empty session gets its first terminal on attach.
    Empty,
    /// Every window that holds a terminal opens, in the server's order: `tiled` ones with
    /// their arrangement, the others as tabs, and the first tab of `shown` comes to the front.
    Windows {
        shown: &'a str,
        windows: Vec<(&'a RexWindow, bool)>,
    },
}

/// What [`open_rex_session`] is about to do.
pub fn rex_session_opening<'a>(
    tabs: &TabsState,
    host: &EnvironmentHost,
    session: &'a RexSession,
) -> SessionOpening<'a> {
    let open = rex_tabs(&tabs.tabs, host, Some(session));
    if let Some(first) = open.first() {
        let shown: HashSet<Option<&str>> = open
            .iter()
            .map(|tab| rex_target_on(tab, host).and_then(|target| target.terminal.block.as_deref()))
            .collect();
        let missing: Vec<&RexTerminalInfo> = session
            .terminals()
            .filter(|terminal| !shown.contains(&Some(terminal.id.as_str())))
            .collect();
        if missing.is_empty() {
            let in_front = open
                .iter()
                .any(|tab| Some(tab.id.as_str()) == tabs.active_id.as_deref());
            return SessionOpening::Shown {
                front: (!in_front).then(|| first.id.clone()),
            };
        }
        return SessionOpening::Rest {
            pane: first.pane_id.clone(),
            missing,
        };
    }
    let windows: Vec<&RexWindow> = session
        .windows
        .iter()
        .filter(|candidate| !candidate.terminals.is_empty())
        .collect();
    let Some(first) = windows.first().copied() else {
        return SessionOpening::Empty;
    };
    let active = windows
        .iter()
        .copied()
        .find(|candidate| Some(candidate.id.as_str()) == session.active_window.as_deref())
        .unwrap_or(first);
    let divided = |candidate: &RexWindow| candidate.terminals.len() > 1;
    // In the shared strip, every split window gets its own layout. Independent strips still
    // have a single canvas for the window in front.
    // tmux has one window in front as well, but only its own clients move it there: the tabs
    // here show every window at once and leave it be. So where the one in front is a single
    // pane, the first window that is split is laid out, and a split made here is there again.
    let shown = if session.server() == SessionServer::Tmux && !divided(active) {
        windows
            .iter()
            .copied()
            .find(|candidate| divided(candidate))
            .unwrap_or(active)
    } else {
        active
    };
    let grouped = tabs.groups.is_some();
    SessionOpening::Windows {
        shown: &shown.id,
        windows: windows
            .into_iter()
            .map(|window| {
                let tiled = (std::ptr::eq(window, shown) || grouped) && divided(window);
                (window, tiled)
            })
            .collect(),
    }
}

/// Open a session: every terminal of it. The window it showed last opens with its
/// arrangement, and the terminals of its other windows as tabs behind it, in the server's
/// order. A tmux session whose window in front is one pane opens with the arrangement of its
/// first split window instead. A session that has all of its terminals in tabs here comes to
/// the front instead; one that has some of them gets the rest.
pub fn open_rex_session(tabs: &mut TabsState, host: &EnvironmentHost, session: &RexSession) {
    match rex_session_opening(tabs, host, session) {
        SessionOpening::Shown { front } => {
            if let Some(front) = front {
                tabs.activate(&front);
            }
        }
        SessionOpening::Rest { pane, missing } => {
            let mut first = None;
            for terminal in missing {
                tabs.focus_pane(&pane);
                let id = open_tab(tabs, host, session, terminal);
                first.get_or_insert(id);
            }
            if let Some(first) = first {
                tabs.activate(&first);
            }
        }
        SessionOpening::Empty => {
            let target = KeptTerminal {
                session: Some(session.id.clone()),
                name: Some(session.label.clone()),
                ..KeptTerminal::default()
            };
            let id = tabs.open(
                rex_profile(host, target, session.server()),
                format!("{}{}", session.label, host_suffix(host)),
            );
            color_as_host(tabs, &id, host);
        }
        SessionOpening::Windows { shown, windows } => {
            let mut home: Option<String> = None;
            let mut front: Option<String> = None;
            for (window, tiled) in windows {
                if let Some(home) = &home {
                    tabs.focus_pane(home);
                }
                let opened: Vec<String> = if tiled {
                    open_rex_window(tabs, host, session, window)
                } else {
                    window
                        .terminals
                        .iter()
                        .map(|terminal| {
                            if let Some(home) = &home {
                                tabs.focus_pane(home);
                            }
                            open_tab(tabs, host, session, terminal)
                        })
                        .collect()
                };
                if home.is_none() {
                    home = opened
                        .first()
                        .and_then(|id| tabs.tab(id))
                        .map(|tab| tab.pane_id.clone());
                }
                if window.id == shown {
                    front = opened.first().cloned();
                }
            }
            if let Some(front) = front {
                tabs.activate(&front);
            }
        }
    }
}

/// Connect to a host straight into Rex or tmux: its first session, started together with the
/// server when the host has none. A shell that outlives the tab and the connection, without a
/// login shell opened beside it.
pub fn connect_in_rex(
    tabs: &mut TabsState,
    host: &EnvironmentHost,
    server: SessionServer,
) -> String {
    let id = tabs.open(
        rex_profile(host, KeptTerminal::default(), server),
        format!("{}{}", server_name(server), host_suffix(host)),
    );
    color_as_host(tabs, &id, host);
    id
}

/// The servers a new terminal on a host can be a session of: those found there that tabs can
/// attach to. A host whose sessions were taken out of the sidebar counts as one without any.
pub fn session_servers_of(record: Option<&RexHostRecord>) -> Vec<SessionServer> {
    let Some(record) = record.filter(|record| record.hidden != Some(true)) else {
        return Vec::new();
    };
    let rex = record_has_server(Some(record), SessionServer::Rex);
    let tmux = record_has_server(Some(record), SessionServer::Tmux)
        && record
            .tmux
            .as_ref()
            .is_none_or(|tmux| said(&tmux.unsupported).is_none())
        && record.system_open_ssh != Some(true);
    rex.then_some(SessionServer::Rex)
        .into_iter()
        .chain(tmux.then_some(SessionServer::Tmux))
        .collect()
}

/// Those of a host's servers that can take a new session now. tmux starts with its first
/// session. A Rex server that is known not to run starts nothing; the mark beside the host
/// starts it.
pub fn startable_servers_of(
    record: Option<&RexHostRecord>,
    link: Option<&RexLink>,
) -> Vec<SessionServer> {
    let running = record.is_some_and(|record| record.running);
    let live = link.is_some_and(|link| link.state == RexLinkState::Live);
    session_servers_of(record)
        .into_iter()
        .filter(|server| *server == SessionServer::Tmux || running || !live)
        .collect()
}

/// The servers a new terminal on the row `key` can be a session of.
pub fn new_terminal_servers(hosts: &RexHosts, key: &str) -> Vec<SessionServer> {
    session_servers_of(hosts.hosts.get(key))
}

/// The server a new terminal on the row `key` is a session of, or nothing for an ordinary
/// terminal: where new terminals are set to be (the `newTerminals` preference), and that
/// server was found on the host. One that is not running is started by the tab.
pub fn new_terminals_server(
    hosts: &RexHosts,
    key: &str,
    wanted: NewTerminalKind,
) -> Option<SessionServer> {
    let wanted = match wanted {
        NewTerminalKind::Rex => SessionServer::Rex,
        NewTerminalKind::Tmux => SessionServer::Tmux,
        NewTerminalKind::Normal | NewTerminalKind::Ask => return None,
    };
    new_terminal_servers(hosts, key)
        .contains(&wanted)
        .then_some(wanted)
}

/// What decides whether a new terminal is a session of a server: the hosts servers were found
/// on, and where new terminals are set to be (`newTerminals` of the preferences). These are
/// the profiles the launchers of `session-actions.ts` open with it.
#[derive(Debug, Clone, Copy)]
pub struct NewTerminals<'a> {
    pub hosts: &'a RexHosts,
    pub wanted: NewTerminalKind,
}

impl<'a> NewTerminals<'a> {
    pub fn new(hosts: &'a RexHosts, wanted: NewTerminalKind) -> Self {
        Self { hosts, wanted }
    }

    /// For a launch that asks for an ordinary terminal whatever the preference says
    /// (`plain`).
    pub fn plain(hosts: &'a RexHosts) -> Self {
        Self::new(hosts, NewTerminalKind::Normal)
    }

    /// The server a new terminal on the row `key` is a session of ([`new_terminals_server`]).
    pub fn server(&self, key: &str) -> Option<SessionServer> {
        new_terminals_server(self.hosts, key, self.wanted)
    }

    /// A new terminal on this computer, where it is a session of a server here, in the shell
    /// the server starts. Nothing where it is the ordinary shell the preferences name
    /// (`openLocalTerminal`).
    pub fn local_profile(&self) -> Option<SessionProfile> {
        let server = self.server(LOCAL_ENVIRONMENT_KEY)?;
        Some(SessionProfile::Local(LocalProfile {
            environment: Some(new_kept_session(server)),
            ..LocalProfile::default()
        }))
    }

    /// What a shell that stands for a WSL distribution opens where new terminals there are
    /// sessions a server keeps: a session of its own on the server that is in it. Nothing for
    /// any other shell, which opens as itself (the distribution of `localShellSession`).
    pub fn wsl_shell_profile(&self, shell: &LocalProfile) -> Option<SessionProfile> {
        if shell.environment.is_some() {
            return None;
        }
        let distribution = wsl_distribution_of(
            shell.shell.as_deref(),
            shell.args.as_deref().unwrap_or_default(),
        )?;
        let server = self.server(&EnvironmentHost::wsl(&distribution).key)?;
        Some(SessionProfile::Local(wsl_profile(
            &distribution,
            new_kept_session(server),
        )))
    }

    /// The server a new terminal on an SSH destination is a session of. A config host is
    /// listed under its alias, a destination that was only typed under what was typed. The
    /// launcher tells a repeated click from another launch by it, too (`connectTarget`).
    pub fn target_server(&self, target: &str) -> Option<SessionServer> {
        self.server(&format!("ssh:{target}"))
            .or_else(|| self.server(&format!("target:{target}")))
    }

    /// What a tab to an ssh_config alias or an ad-hoc `[user@]host[:port]` opens
    /// (`connectTarget`).
    pub fn target_profile(&self, target: &str) -> SessionProfile {
        ssh_to(target, self.target_server(target))
    }

    /// What a host of the SSH config opens when its whole group is launched
    /// (`launchManagedHostGroup`).
    pub fn config_host_profile(&self, alias: &str) -> SessionProfile {
        ssh_to(alias, self.server(&format!("ssh:{alias}")))
    }

    /// What a tab to a saved host opens: the host's profile, which carries its id, as a
    /// session of its own on the host's Rex server or in its tmux where new terminals are
    /// those and that server was found there. A host that opens in an environment of its own
    /// is left alone, and so is one that is no SSH host (`savedHostSessionProfile`).
    pub fn saved_host_profile(&self, id: &str, profile: SessionProfile) -> SessionProfile {
        match profile {
            SessionProfile::Ssh(profile) if profile.environment.is_none() => {
                let environment = self.server(&format!("profile:{id}")).map(new_kept_session);
                SessionProfile::Ssh(SshProfile {
                    environment,
                    ..profile
                })
            }
            other => other,
        }
    }
}

fn ssh_to(target: &str, server: Option<SessionServer>) -> SessionProfile {
    SessionProfile::Ssh(SshProfile {
        environment: server.map(new_kept_session),
        ..SshProfile::new(target)
    })
}

/// What a new terminal asks a server for: a session of its own, started for the tab and named
/// by the server.
pub fn new_kept_session(server: SessionServer) -> EnvironmentTarget {
    kept_environment(
        server,
        KeptTerminal {
            start_new: Some(true),
            ..KeptTerminal::default()
        },
    )
}

/// A tab has attached, and comes back to this very terminal from here on. One that started its
/// session takes the session's name, as the tabs opened from the list have it: it was opened
/// under the name of its host.
pub fn rex_tab_attached(
    tabs: &mut TabsState,
    tab_id: &str,
    session: &str,
    block: &str,
    name: Option<&str>,
) {
    let tab = tabs.tab(tab_id).cloned();
    tabs.set_rex_terminal(tab_id, session, block, name);
    let Some(tab) = tab else {
        return;
    };
    let started = kept_target(tab.profile.as_ref())
        .is_some_and(|target| target.terminal.start_new == Some(true));
    let Some(name) = name.filter(|name| started && !name.is_empty()) else {
        return;
    };
    let here = matches!(&tab.profile, Some(SessionProfile::Local(local)) if !enters_wsl(local));
    let title = if here {
        name.to_owned()
    } else {
        format!("{name} · {}", automatic_title(&tab))
    };
    tabs.update(tab_id, automatic_title_patch(&tab, title));
}

/// The saved Rex host a tab's terminal runs on, when its sessions are listed.
pub fn rex_host_of_tab(hosts: &RexHosts, tab: &TerminalTab) -> Option<EnvironmentHost> {
    hosts
        .hosts
        .values()
        .map(rex_record_host)
        .find(|host| rex_target_on(tab, host).is_some())
}

/// The server that keeps the terminal a tab shows, Rex or tmux; nothing for any other tab.
pub fn tab_server(tab: &TerminalTab) -> Option<SessionServer> {
    kept_target(tab.profile.as_ref()).map(|target| target.server)
}

/// Whether a tab shows a terminal a server keeps, which closing the tab leaves running.
pub fn is_rex_tab(tab: &TerminalTab) -> bool {
    tab_server(tab).is_some()
}

/// Whether a tab is attached to a kept terminal its server has named.
pub fn shows_rex_terminal(tab: &TerminalTab) -> bool {
    kept_target(tab.profile.as_ref())
        .is_some_and(|target| target.session().is_some() && target.block().is_some())
}

/// Where a kept tab asks for the directory of its terminal, and which server: nothing for a
/// tab that is not attached to a terminal, or has no connection to ask over.
///
/// A shell inside a kept terminal may never send an OSC 7 directory report. Its server is
/// asked on a relative-path click, afresh, when even a recent listing may predate a directory
/// change; [`kept_terminal_cwd`] reads the answer.
pub fn kept_cwd_question(tab: &TerminalTab) -> Option<(KeptSource, SessionServer)> {
    let server = tab_server(tab).filter(|_| shows_rex_terminal(tab))?;
    Some((tab_kept_source(tab)?, server))
}

/// The directory of a tab's kept terminal among the sessions its server just listed.
pub fn kept_terminal_cwd<'a>(tab: &TerminalTab, sessions: &'a [RexSession]) -> Option<&'a str> {
    let target = kept_target(tab.profile.as_ref())?;
    let (id, block) = (target.session()?, target.block()?);
    let session = sessions.iter().find(|entry| entry.id == id)?;
    rex_terminal_by_id(session, block)?.cwd.as_deref()
}

/// What a kept tab asks its server for to get a new terminal beside the one it shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RexSibling {
    pub server: SessionServer,
    pub session: String,
    pub block: String,
    /// The side the pane is split to here; none for a window of its own in the session.
    pub direction: Option<RexSplitSide>,
}

impl RexSibling {
    /// The action when Rex keeps the terminal.
    pub fn rex_action(&self) -> RexAction {
        match self.direction {
            Some(direction) => RexAction::Split {
                session: self.session.clone(),
                block: self.block.clone(),
                direction,
            },
            None => RexAction::NewWindow {
                session: self.session.clone(),
            },
        }
    }

    /// The action when tmux keeps it.
    pub fn tmux_action(&self) -> TmuxAction {
        match self.direction {
            Some(direction) => TmuxAction::Split {
                session: self.session.clone(),
                block: self.block.clone(),
                direction,
            },
            None => TmuxAction::NewWindow {
                session: self.session.clone(),
            },
        }
    }
}

/// What a sibling of a tab that has no connection is refused with.
pub const NOT_CONNECTED: &str = "The session is not connected.";

/// A new terminal beside the one a tab shows, as what to ask its server for. This is what
/// splitting or duplicating a kept tab means: a second view of the same terminal would only
/// mirror the first. With a `direction` the terminal is split on the server the way its pane
/// is split here, so the server keeps the arrangement and the window opens split again the
/// next time; without one the new terminal gets a window of its own in the session.
///
/// Nothing for a tab that shows no kept terminal. The action is sent to
/// [`tab_kept_source`]; a tab without one is told [`NOT_CONNECTED`], and what the server
/// answers goes to [`rex_sibling_made`].
pub fn rex_sibling(tab: &TerminalTab, direction: Option<PaneDirection>) -> Option<RexSibling> {
    let target = kept_target(tab.profile.as_ref())?;
    Some(RexSibling {
        server: target.server,
        session: target.session()?.to_owned(),
        block: target.block()?.to_owned(),
        direction: direction.map(|direction| match direction {
            PaneDirection::Left => RexSplitSide::Left,
            PaneDirection::Right => RexSplitSide::Right,
            PaneDirection::Up => RexSplitSide::Up,
            PaneDirection::Down => RexSplitSide::Down,
        }),
    })
}

/// The profile of the terminal a server made beside a tab's, to open. When the server refused
/// it is what it said, or that it refused, which is shown as an error.
pub fn rex_sibling_made(
    tab: &TerminalTab,
    answer: &KeptActionResponse,
) -> Result<SessionProfile, String> {
    let refused = || match kept_target(tab.profile.as_ref()) {
        Some(target) if answer.output.is_empty() => {
            format!("{} refused.", server_name(target.server))
        }
        _ => answer.output.clone(),
    };
    let (Some(profile), Some(target)) = (&tab.profile, kept_target(tab.profile.as_ref())) else {
        return Err(refused());
    };
    let Some(made) = answer.made.as_ref().filter(|_| answer.ok) else {
        return Err(refused());
    };
    let environment = Some(kept_environment(
        target.server,
        KeptTerminal {
            session: Some(made.session.clone()),
            block: said(&made.block).map(str::to_owned),
            name: said(&target.terminal.name).map(str::to_owned),
            ..KeptTerminal::default()
        },
    ));
    match profile.clone() {
        SessionProfile::Ssh(profile) => Ok(SessionProfile::Ssh(SshProfile {
            environment,
            ..profile
        })),
        SessionProfile::Local(profile) => Ok(SessionProfile::Local(LocalProfile {
            environment,
            ..profile
        })),
        _ => Err(refused()),
    }
}

/// Keep the tabs of a host's sessions in step with a new reading. A session renamed on the
/// server is asked for by its new name from then on, and a title Muxus gave a tab follows the
/// session's name and the program in its terminal. A title the person typed is theirs and
/// stays.
pub fn follow_rex_reading(tabs: &mut TabsState, record: &RexHostRecord) {
    let host = rex_record_host(record);
    let attached: Vec<(String, SessionServer, String, String, Option<String>)> = tabs
        .tabs
        .iter()
        .filter_map(|tab| {
            let target = rex_target_on(tab, &host)?;
            Some((
                tab.id.clone(),
                target.server,
                target.session()?.to_owned(),
                target.block()?.to_owned(),
                target.terminal.name.clone(),
            ))
        })
        .collect();
    for (id, server, session_id, block, name) in attached {
        let Some(session) = record
            .sessions
            .iter()
            .find(|candidate| candidate.id == session_id && candidate.server() == server)
        else {
            continue;
        };
        if Some(session.label.as_str()) != name.as_deref() {
            tabs.set_rex_terminal(&id, &session_id, &block, Some(&session.label));
        }
        let Some(terminal) = rex_terminal_by_id(session, &block) else {
            continue;
        };
        let title = rex_title_on(&host, session, terminal);
        let patch = tabs
            .tab(&id)
            .filter(|tab| automatic_title(tab) != title)
            .map(|tab| automatic_title_patch(tab, title));
        if let Some(patch) = patch {
            tabs.update(&id, patch);
        }
    }
}
