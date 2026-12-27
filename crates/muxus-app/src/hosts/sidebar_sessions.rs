//! What the sidebar lists beneath a host: everything that runs there. The
//! sessions its Rex server or its tmux keeps, whether or not a tab shows them,
//! and the tabs of this window open to it. One kind of row for all of them, so
//! a host reads the same whatever keeps its sessions alive.
//!
//! Port of `client/src/sidebar-sessions.ts`. Upstream says `rex` for a session
//! either server keeps; here such a session is a *kept* session, described by
//! the shared shape both servers serialize to (`muxus_core::tmux::TmuxSession`,
//! a session saying which server keeps it).
//!
//! Free of UI types, so the rules can be tested.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use muxus_core::environments::EnvironmentTarget;
use muxus_core::tmux::{TmuxPane, TmuxSession};
use muxus_term::drop_paths::wsl_path;
use serde_json::Map;

use super::host_sessions::{is_wsl_host_key, tab_host_key, tab_wsl_distribution, wsl_host_key};
use super::kept_hosts::kept_link_of;
use super::managed::{ManagedHostGroup, managed_host_key};
use crate::features::environments::model::LOCAL_ENVIRONMENT_KEY;
use crate::features::tmux::names::terminal_name;
use crate::features::tmux::records::{ListedHost, TmuxHostRecord, order_sessions, record_listed};
use crate::model::SessionProfile;
use crate::state::tab_state::{TabStatus, TerminalTab};
use crate::state::tab_titles::tab_title;

/// The terminal a server keeps that a tab is attached to (`SidebarTab.rex`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeptTabTarget {
    pub session: Option<String>,
    pub block: Option<String>,
}

/// What the sidebar shows of a tab, and no more: output and focus leave it alone.
#[derive(Clone, Debug, PartialEq)]
pub struct SidebarTab {
    pub id: String,
    /// The row it belongs under: a sidebar host's key, that of a WSL distribution, or `local`.
    pub host_key: String,
    pub title: String,
    pub status: TabStatus,
    pub cwd: Option<String>,
    /// Why its connection ended or was interrupted.
    pub failure: Option<String>,
    /// The terminal a server keeps that it is attached to.
    pub kept: Option<KeptTabTarget>,
}

/// How current a host's kept sessions are (`RexLinkState`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum KeptLinkState {
    Live,
    Connecting,
    Offline,
}

/// Why nothing is connected, when Muxus tried (`RexLink.reason`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum KeptLinkReason {
    /// Waits for the person to sign in.
    Login,
    /// A host the network does not lead to now.
    Unreachable,
}

/// `RexLink` of `client/src/state/rex-hosts.ts`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeptLink {
    pub state: KeptLinkState,
    /// Absent while nothing was tried, and after the person disconnected.
    pub reason: Option<KeptLinkReason>,
    /// What the last try said, or what the server reported.
    pub problem: Option<String>,
}

impl KeptLink {
    pub fn of(state: KeptLinkState) -> Self {
        Self {
            state,
            reason: None,
            problem: None,
        }
    }
}

/// What a host keeps running, in Rex and in tmux, as the sidebar lists it (`RexListing`).
#[derive(Clone, Debug, PartialEq)]
pub struct KeptListing {
    pub host: ListedHost,
    pub record: TmuxHostRecord,
    pub link: KeptLink,
}

/// What was found on a host whose kept sessions no list shows, and how current it is where
/// something was tried: a host taken out of the lists by hand, or one that keeps nothing
/// yet. Its menu puts the sessions back, and its + starts a first one (`NewOnHost` reads
/// `hosts[hostKey]` and `links[hostKey]`, listed or not).
#[derive(Clone, Debug, PartialEq)]
pub struct UnlistedKept {
    pub record: TmuxHostRecord,
    pub link: Option<KeptLink>,
}

/// What a row beneath a host stands for (`HostSessionRow`).
// A session's row carries its host and its terminals and a tab's only a few words; the rows
// are built once and handed around behind an `Arc`, so the room a tab's row leaves empty
// is not copied about.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum HostSessionRow {
    /// `rex-session`: a session a server keeps.
    KeptSession {
        host: ListedHost,
        session: TmuxSession,
        terminals: Vec<TmuxPane>,
        /// The tabs of this window that show it.
        tab_ids: Vec<String>,
        /// Attached tabs whose terminal has no program report from the server.
        fallback_tab_ids: Vec<String>,
        /// Read over a connection that is up; otherwise this is what was last seen.
        live: bool,
        /// One of its tabs is the one in front.
        current: bool,
    },
    /// `rex-terminal`: one terminal of a kept session that has several.
    KeptTerminal {
        host: ListedHost,
        session: TmuxSession,
        terminal: TmuxPane,
        tab_id: Option<String>,
        live: bool,
        current: bool,
    },
    /// A tab of this window.
    Tab {
        tab_id: String,
        title: String,
        status: TabStatus,
        cwd: Option<String>,
        failure: Option<String>,
        /// Attached to a kept terminal the list does not name: closing it ends nothing.
        detaches: bool,
        current: bool,
    },
}

/// A row beneath a host. The tree lays it out and folds it; `row` says what it stands for.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionNode {
    pub key: String,
    /// The host row it is listed under.
    pub host_key: String,
    pub label: String,
    pub row: HostSessionRow,
    /// The terminals of a session that has several; empty otherwise.
    pub children: Vec<Arc<SessionNode>>,
}

/// Everything listed beneath one host.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HostSessions {
    /// The host's server, when its sessions are listed (`rex`).
    pub kept: Option<KeptListing>,
    pub rows: Vec<Arc<SessionNode>>,
    /// Every tab of this window on the host: what closing its tabs closes.
    pub tab_ids: Vec<String>,
    /// How many of them are connected or connecting.
    pub live_tabs: usize,
}

/// Everything the sidebar lists beneath its rows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SidebarSessions {
    /// By the key of the row: a sidebar host's, this computer's, or that of a
    /// host with kept sessions that is no sidebar host.
    pub by_key: HashMap<String, HostSessions>,
    /// The hosts with kept sessions that are no sidebar host, in the order they were found.
    pub unsaved: Vec<String>,
    /// The rows something runs on: a kept session, or a tab of this window.
    pub active: HashSet<String>,
}

/// Whether two readings of a host show the same. How long ago a server was read only shows
/// while nothing reads it, so that alone is no change while it is read (`sessionsSignature`).
fn shows_the_same(before: &HostSessions, next: &HostSessions) -> bool {
    let read = |sessions: &HostSessions| {
        sessions
            .kept
            .as_ref()
            .is_some_and(|kept| kept.link.state == KeptLinkState::Live)
    };
    let (Some(was), Some(now)) = (&before.kept, &next.kept) else {
        return before == next;
    };
    if !read(before) || !read(next) || was.record.seen_at == now.record.seen_at {
        return before == next;
    }
    let mut leveled = next.clone();
    if let Some(kept) = leveled.kept.as_mut() {
        kept.record.seen_at = was.record.seen_at;
    }
    *before == leveled
}

/// The sessions as they were, wherever nothing that shows changed: a host that shows the
/// same keeps what it had, the minute its server was read in included, and where one row of
/// a host changed, or came to the front, the rows of the others stay the ones they were
/// (`shareSidebarSessions`). What comes back equals `previous` when nothing changed at all.
pub fn share_sidebar_sessions(
    previous: Option<&SidebarSessions>,
    next: SidebarSessions,
) -> SidebarSessions {
    let Some(previous) = previous else {
        return next;
    };
    let SidebarSessions {
        by_key,
        unsaved,
        active,
    } = next;
    let by_key = by_key
        .into_iter()
        .map(|(key, sessions)| {
            let shared = match previous.by_key.get(&key) {
                Some(before) if shows_the_same(before, &sessions) => before.clone(),
                Some(before) => {
                    let rows = sessions
                        .rows
                        .iter()
                        .map(|row| {
                            before
                                .rows
                                .iter()
                                .find(|old| old.key == row.key && old == &row)
                                .unwrap_or(row)
                                .clone()
                        })
                        .collect();
                    HostSessions { rows, ..sessions }
                }
                None => sessions,
            };
            (key, shared)
        })
        .collect();
    SidebarSessions {
        by_key,
        unsaved,
        active,
    }
}

/// Keys of session rows start with one of these; no host key does.
pub const KEPT_ROW_PREFIX: &str = "rex:";
pub const TAB_ROW_PREFIX: &str = "tab:";

pub fn is_session_row_key(key: &str) -> bool {
    key.starts_with(KEPT_ROW_PREFIX) || key.starts_with(TAB_ROW_PREFIX)
}

/// One place up or down among the sessions listed with a row (the `delta: -1 | 1` of
/// `rexSessionNeighbour`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SessionStep {
    Up,
    Down,
}

/// The row a tab is listed under, or `None` for a tab of no host.
pub fn sidebar_tab_host_key(tab: &TerminalTab) -> Option<String> {
    let profile = tab.profile.as_ref()?;
    if !matches!(profile, SessionProfile::Local(_)) {
        return tab_host_key(tab);
    }
    // A tab in a WSL distribution belongs to the distribution, whatever it shows there.
    let distribution = tab_wsl_distribution(tab).filter(|distribution| !distribution.is_empty());
    Some(match distribution {
        Some(distribution) => wsl_host_key(&distribution),
        None => LOCAL_ENVIRONMENT_KEY.to_owned(),
    })
}

/// The folder a tab was last in, as the lists write it. A shell in WSL is in /home/me,
/// whatever Windows calls it (`tabFolder` of `client/src/tab-titles.ts`, which
/// `state::tab_titles` does not have).
fn tab_folder(tab: &TerminalTab) -> Option<String> {
    let cwd = tab.terminal_cwd.as_deref().filter(|cwd| !cwd.is_empty())?;
    Some(match &tab.wsl {
        Some(wsl) => wsl_path(
            cwd,
            Some(wsl.distribution.as_str()).filter(|name| !name.is_empty()),
        ),
        None => cwd.to_owned(),
    })
}

fn said(value: Option<&String>) -> Option<String> {
    value.filter(|value| !value.is_empty()).cloned()
}

/// The tabs the sidebar lists, in the order they were opened.
///
/// Upstream also turns them into text (`sidebarTabsSignature`, `parseSidebarTabs`) so
/// that a store selector changes only when something the sidebar shows does. Here the list
/// compares by value, which says the same.
pub fn sidebar_tabs<'a>(tabs: impl IntoIterator<Item = &'a TerminalTab>) -> Vec<SidebarTab> {
    let mut listed = Vec::new();
    for tab in tabs {
        let Some(profile) = &tab.profile else {
            continue;
        };
        let Some(host_key) = sidebar_tab_host_key(tab) else {
            continue;
        };
        let target = match profile {
            SessionProfile::Ssh(ssh) => ssh.environment.as_ref(),
            SessionProfile::Local(local) => local.environment.as_ref(),
            _ => None,
        };
        listed.push(SidebarTab {
            id: tab.id.clone(),
            host_key,
            title: tab_title(tab).to_owned(),
            status: tab.status,
            cwd: tab_folder(tab),
            failure: said(tab.failure_reason.as_ref()),
            kept: target
                .and_then(EnvironmentTarget::kept_terminal)
                .map(|kept| KeptTabTarget {
                    session: said(kept.session.as_ref()),
                    block: said(kept.block.as_ref()),
                }),
        });
    }
    listed
}

/// The session a tab is attached to, and the terminal of it.
fn kept_session_of(tab: &SidebarTab) -> Option<&str> {
    tab.kept.as_ref()?.session.as_deref()
}

fn kept_block_of(tab: &SidebarTab) -> Option<&str> {
    tab.kept.as_ref()?.block.as_deref()
}

fn contains<'a>(needle: &str, values: impl IntoIterator<Item = Option<&'a str>>) -> bool {
    values
        .into_iter()
        .flatten()
        .any(|value| value.to_lowercase().contains(needle))
}

/// Whether a search finds a session by its own name, or by the server that keeps it.
fn session_named(needle: &str, session: &TmuxSession) -> bool {
    contains(
        needle,
        [
            Some(session.label.as_str()),
            Some(session.server().as_str()),
        ],
    )
}

/// Whether a search finds a terminal: by what runs in it, or by a name it or its window was given.
fn terminal_matches(needle: &str, session: &TmuxSession, terminal: &TmuxPane) -> bool {
    let window = session.window_of(&terminal.id);
    contains(
        needle,
        [
            terminal.title.as_deref(),
            terminal.process.as_deref(),
            terminal.cwd.as_deref(),
            Some(terminal.label.as_str()),
            window
                .filter(|window| window.named == Some(true))
                .map(|window| window.label.as_str()),
        ],
    )
}

/// Whether a search finds a session: by its name, or by what runs in one of its terminals
/// (`rexSessionMatches`).
pub fn kept_session_matches(needle: &str, session: &TmuxSession) -> bool {
    session_named(needle, session)
        || session
            .terminals()
            .any(|terminal| terminal_matches(needle, session, terminal))
}

/// What `build_host_sessions` is given (`HostSessionsInput`).
#[derive(Clone, Copy, Debug, Default)]
pub struct HostSessionsInput<'a> {
    /// The key of the host's row.
    pub key: &'a str,
    pub kept: Option<&'a KeptListing>,
    /// The host's tabs in this window.
    pub tabs: &'a [SidebarTab],
    /// The tab in front.
    pub active_id: Option<&'a str>,
    /// The sidebar's search text, lower case.
    pub needle: &'a str,
    /// The search found the host itself: everything beneath it stays listed.
    pub host_matches: bool,
}

/// A host's kept sessions, those of both servers, in the order its row lists them.
fn listed_sessions(record: &TmuxHostRecord) -> Vec<TmuxSession> {
    let sessions: Vec<TmuxSession> = record
        .sessions
        .iter()
        .filter_map(|session| serde_json::from_value(session.clone()).ok())
        .collect();
    order_sessions(sessions, record.session_order.as_deref(), |session| {
        session.id.as_str()
    })
}

/// The row of one kept session, with its terminals beneath it when it has several.
fn session_node(
    input: &HostSessionsInput<'_>,
    kept: &KeptListing,
    session: TmuxSession,
    all: bool,
    live: bool,
) -> Arc<SessionNode> {
    let HostSessionsInput {
        key,
        tabs,
        active_id,
        needle,
        ..
    } = *input;
    let terminals: Vec<TmuxPane> = session.terminals().cloned().collect();
    let attached: Vec<&SidebarTab> = tabs
        .iter()
        .filter(|tab| kept_session_of(tab) == Some(session.id.as_str()))
        .collect();
    let session_key = format!("{KEPT_ROW_PREFIX}{key}:{}", session.id);
    // A search that found the session by its name shows all of its terminals.
    let every_terminal = all || session_named(needle, &session);
    let children: Vec<Arc<SessionNode>> = if terminals.len() > 1 {
        terminals
            .iter()
            .filter(|terminal| every_terminal || terminal_matches(needle, &session, terminal))
            .map(|terminal| {
                let tab = attached
                    .iter()
                    .find(|candidate| kept_block_of(candidate) == Some(terminal.id.as_str()));
                Arc::new(SessionNode {
                    key: format!("{session_key}:{}", terminal.id),
                    host_key: key.to_owned(),
                    label: terminal_name(terminal, session.window_of(&terminal.id)).to_owned(),
                    row: HostSessionRow::KeptTerminal {
                        host: kept.host.clone(),
                        session: session.clone(),
                        terminal: terminal.clone(),
                        tab_id: tab.map(|tab| tab.id.clone()),
                        live,
                        current: tab.is_some_and(|tab| Some(tab.id.as_str()) == active_id),
                    },
                    children: Vec::new(),
                })
            })
            .collect()
    } else {
        Vec::new()
    };
    let fallback_tab_ids = attached
        .iter()
        .filter(|tab| {
            let terminal = if terminals.len() == 1 {
                terminals.first()
            } else {
                terminals
                    .iter()
                    .find(|terminal| Some(terminal.id.as_str()) == kept_block_of(tab))
            };
            terminal.is_some_and(|terminal| terminal.status.is_none())
        })
        .map(|tab| tab.id.clone())
        .collect();
    Arc::new(SessionNode {
        key: session_key,
        host_key: key.to_owned(),
        label: session.label.clone(),
        row: HostSessionRow::KeptSession {
            host: kept.host.clone(),
            tab_ids: attached.iter().map(|tab| tab.id.clone()).collect(),
            fallback_tab_ids,
            live,
            current: attached
                .iter()
                .any(|tab| Some(tab.id.as_str()) == active_id),
            session,
            terminals,
        },
        children,
    })
}

/// The rows beneath a host. Kept sessions come first, in the order the person gave them or
/// else the server's: a session with one terminal is one row, one with several unfolds into
/// them. The other tabs open to the host follow. A tab attached to a listed session is that
/// session's row, not one of its own.
pub fn build_host_sessions(input: HostSessionsInput<'_>) -> HostSessions {
    let HostSessionsInput {
        key,
        kept,
        tabs,
        active_id,
        needle,
        host_matches,
    } = input;
    let mut rows: Vec<Arc<SessionNode>> = Vec::new();
    let all = needle.is_empty() || host_matches;
    let live = kept.is_some_and(|kept| kept.link.state == KeptLinkState::Live);
    let mut listed: HashSet<String> = HashSet::new();

    if let Some(kept) = kept {
        for session in listed_sessions(&kept.record) {
            listed.insert(session.id.clone());
            if all || kept_session_matches(needle, &session) {
                rows.push(session_node(&input, kept, session, all, live));
            }
        }
    }

    for tab in tabs {
        if kept_session_of(tab).is_some_and(|session| listed.contains(session)) {
            continue;
        }
        if !all && !contains(needle, [Some(tab.title.as_str()), tab.cwd.as_deref()]) {
            continue;
        }
        rows.push(Arc::new(SessionNode {
            key: format!("{TAB_ROW_PREFIX}{}", tab.id),
            host_key: key.to_owned(),
            label: tab.title.clone(),
            row: HostSessionRow::Tab {
                tab_id: tab.id.clone(),
                title: tab.title.clone(),
                status: tab.status,
                cwd: said(tab.cwd.as_ref()),
                failure: said(tab.failure.as_ref()),
                detaches: tab.kept.is_some(),
                current: Some(tab.id.as_str()) == active_id,
            },
            children: Vec::new(),
        }));
    }

    HostSessions {
        kept: kept.cloned(),
        rows,
        tab_ids: tabs.iter().map(|tab| tab.id.clone()).collect(),
        live_tabs: tabs
            .iter()
            .filter(|tab| matches!(tab.status, TabStatus::Connected | TabStatus::Connecting))
            .count(),
    }
}

/// What `list_kept_hosts` is given.
#[derive(Clone, Copy, Debug)]
pub struct KeptHostsInput<'a> {
    /// Host keys in the order something that keeps sessions was found on them.
    pub order: &'a [String],
    pub records: &'a HashMap<String, TmuxHostRecord>,
    pub links: &'a HashMap<String, KeptLink>,
    /// The sidebar's hosts that run commands and the WSL distributions it lists, by the key
    /// of their row.
    pub hosts: &'a HashMap<String, ListedHost>,
    /// This computer.
    pub local: &'a ListedHost,
    /// The SSH config and the saved hosts have been read: a host missing from them is gone.
    pub config_ready: bool,
    pub saved_ready: bool,
}

/// A host that is no row of the sidebar, as its record tells of it.
fn unlisted_host(record: &TmuxHostRecord) -> ListedHost {
    let mut rest = Map::new();
    if let Some(profile) = record.rest.get("profile").filter(|value| !value.is_null()) {
        rest.insert("profile".into(), profile.clone());
    }
    if let Some(color) = record
        .rest
        .get("color")
        .filter(|value| value.as_str().is_some_and(|color| !color.is_empty()))
    {
        rest.insert("color".into(), color.clone());
    }
    ListedHost {
        key: record.key.clone(),
        label: record.label.clone(),
        system_open_ssh: record.system_open_ssh == Some(true),
        rest,
    }
}

/// The hosts whose kept sessions the sidebar lists, in the order they were found: those
/// with Rex, and those whose tmux keeps a session (`listRexHosts`).
pub fn list_kept_hosts(input: KeptHostsInput<'_>) -> Vec<KeptListing> {
    input
        .order
        .iter()
        .filter_map(|key| {
            let record = input.records.get(key)?;
            if !record_listed(Some(record)) {
                return None;
            }
            let known = if key == LOCAL_ENVIRONMENT_KEY {
                Some(input.local)
            } else {
                input.hosts.get(key)
            };
            let host = match known {
                Some(host) => host.clone(),
                None => {
                    // A distribution that is not listed, or no longer installed, lists nothing.
                    if is_wsl_host_key(key) {
                        return None;
                    }
                    // A sidebar host that has been deleted takes its sessions with it; a
                    // host that was only ever typed into the search field has no entry to lose.
                    let deleted = if key.starts_with("ssh:") {
                        input.config_ready
                    } else if key.starts_with("profile:") {
                        input.saved_ready
                    } else {
                        false
                    };
                    if deleted {
                        return None;
                    }
                    unlisted_host(record)
                }
            };
            let link = kept_link_of(input.links, &host);
            Some(KeptListing {
                host,
                record: record.clone(),
                link,
            })
        })
        .collect()
}

/// What a search for this computer's row goes by.
const LOCAL_ROW_WORDS: [&str; 2] = ["local terminal", "this computer"];

/// Whether a search, in lower case, finds this computer's row by itself.
pub fn local_row_matches(needle: &str) -> bool {
    !needle.is_empty() && LOCAL_ROW_WORDS.iter().any(|words| words.contains(needle))
}

/// What `build_sidebar_sessions` is given.
#[derive(Clone, Copy, Debug)]
pub struct SidebarSessionsInput<'a> {
    pub listings: &'a [KeptListing],
    /// The keys of the sidebar's hosts.
    pub host_keys: &'a HashSet<String>,
    /// The keys of the WSL distributions that have a row of their own beneath this
    /// computer's. What runs in another is listed with this computer.
    pub wsl_keys: Option<&'a HashSet<String>>,
    pub tabs: &'a [SidebarTab],
    pub active_id: Option<&'a str>,
    /// The sidebar's search text, lower case.
    pub needle: &'a str,
    /// The hosts the search found by themselves.
    pub host_matches: Option<&'a HashSet<String>>,
}

fn tabs_at<'a>(tabs_of: &'a HashMap<String, Vec<SidebarTab>>, key: &str) -> &'a [SidebarTab] {
    tabs_of.get(key).map_or(&[], Vec::as_slice)
}

/// What every row of the sidebar lists beneath itself. A host on which nothing runs and
/// nothing that keeps sessions was ever found has no entry. While searching, a row that the
/// search did not find by itself keeps only what the search finds beneath it, and a host
/// with kept sessions that is no sidebar host is listed only if it or something on it is
/// found.
///
/// Whoever keeps the last result hands the new one through [`share_sidebar_sessions`], so
/// that what did not change stays what it was.
pub fn build_sidebar_sessions(input: SidebarSessionsInput<'_>) -> SidebarSessions {
    let SidebarSessionsInput {
        listings,
        host_keys,
        wsl_keys,
        tabs,
        active_id,
        needle,
        host_matches,
    } = input;
    let has_row = |key: &str| wsl_keys.is_some_and(|keys| keys.contains(key));
    let tabs_of = tabs_by_host_key(tabs.iter().map(|tab| {
        if is_wsl_host_key(&tab.host_key) && !has_row(&tab.host_key) {
            SidebarTab {
                host_key: LOCAL_ENVIRONMENT_KEY.to_owned(),
                ..tab.clone()
            }
        } else {
            tab.clone()
        }
    }));
    let kept_of: HashMap<&str, &KeptListing> = listings
        .iter()
        .map(|listing| (listing.host.key.as_str(), listing))
        .collect();
    let mut sessions = SidebarSessions::default();

    // How many rows the host has, or nothing for a host that lists nothing.
    let mut add = |key: &str,
                   kept: Option<&KeptListing>,
                   row_tabs: &[SidebarTab],
                   found: bool|
     -> Option<usize> {
        if kept.is_none() && row_tabs.is_empty() {
            return None;
        }
        let built = build_host_sessions(HostSessionsInput {
            key,
            kept,
            tabs: row_tabs,
            active_id,
            needle,
            host_matches: found,
        });
        let rows = built.rows.len();
        sessions.by_key.insert(key.to_owned(), built);
        if !row_tabs.is_empty() || kept.is_some_and(|kept| !kept.record.sessions.is_empty()) {
            sessions.active.insert(key.to_owned());
        }
        Some(rows)
    };

    add(
        LOCAL_ENVIRONMENT_KEY,
        kept_of.get(LOCAL_ENVIRONMENT_KEY).copied(),
        tabs_at(&tabs_of, LOCAL_ENVIRONMENT_KEY),
        local_row_matches(needle),
    );
    for key in host_keys.iter().chain(wsl_keys.into_iter().flatten()) {
        add(
            key,
            kept_of.get(key.as_str()).copied(),
            tabs_at(&tabs_of, key),
            host_matches.is_some_and(|found| found.contains(key)),
        );
    }
    let mut unsaved = Vec::new();
    for listing in listings {
        let key = listing.host.key.as_str();
        if key == LOCAL_ENVIRONMENT_KEY || host_keys.contains(key) || is_wsl_host_key(key) {
            continue;
        }
        // A tab typed the same way as a sidebar host's alias belongs to that host.
        let row_tabs = match typed_host_tab_key(key) {
            Some(tab_key) if !host_keys.contains(&tab_key) => tabs_at(&tabs_of, &tab_key),
            _ => &[],
        };
        let found = !needle.is_empty() && contains(needle, [Some(listing.host.label.as_str())]);
        let rows = add(key, Some(listing), row_tabs, found);
        if needle.is_empty() || found || rows.is_some_and(|rows| rows > 0) {
            unsaved.push(key.to_owned());
        }
    }
    sessions.unsaved = unsaved;
    sessions
}

/// The session a row would trade places with: the one before or after it among the
/// sessions listed with it, which a search may have cut down (`rexSessionNeighbour`).
pub fn kept_session_neighbour<'a>(
    sessions: Option<&'a HostSessions>,
    node: &SessionNode,
    step: SessionStep,
) -> Option<&'a Arc<SessionNode>> {
    let is_session =
        |candidate: &SessionNode| matches!(candidate.row, HostSessionRow::KeptSession { .. });
    if !is_session(node) {
        return None;
    }
    let listed: Vec<&Arc<SessionNode>> = sessions?
        .rows
        .iter()
        .filter(|candidate| is_session(candidate))
        .collect();
    let index = listed
        .iter()
        .position(|candidate| candidate.key == node.key)?;
    let beside = match step {
        SessionStep::Up => index.checked_sub(1)?,
        SessionStep::Down => index + 1,
    };
    listed.get(beside).copied()
}

/// The tabs of each row, by the key of the row.
pub fn tabs_by_host_key(
    tabs: impl IntoIterator<Item = SidebarTab>,
) -> HashMap<String, Vec<SidebarTab>> {
    let mut by_key: HashMap<String, Vec<SidebarTab>> = HashMap::new();
    for tab in tabs {
        by_key.entry(tab.host_key.clone()).or_default().push(tab);
    }
    by_key
}

/// The key a tab to a host with kept sessions that is no sidebar host is listed under. Such
/// a host is kept by the destination that was typed (`target:alice@build-01`), and a tab
/// opened by typing the same is keyed `ssh:alice@build-01`.
pub fn typed_host_tab_key(record_key: &str) -> Option<String> {
    record_key
        .strip_prefix("target:")
        .map(|target| format!("ssh:{target}"))
}

/// Groups cut down to the hosts in `keep`; a group left without hosts goes.
pub fn narrow_host_groups(
    groups: &[ManagedHostGroup],
    keep: &HashSet<String>,
) -> Vec<ManagedHostGroup> {
    groups
        .iter()
        .filter_map(|group| {
            let mut narrowed = group.clone();
            narrowed
                .hosts
                .retain(|host| keep.contains(&managed_host_key(host)));
            (!narrowed.hosts.is_empty()).then_some(narrowed)
        })
        .collect()
}

/// `Math.round`, which rounds a half up.
fn js_round(value: f64) -> i64 {
    (value + 0.5).floor() as i64
}

/// How long ago something was read, in a few words. Both times are milliseconds since the
/// epoch.
pub fn read_ago(at: i64, now: i64) -> String {
    let minutes = js_round((now - at) as f64 / 60_000.0);
    if minutes < 1 {
        return "just now".into();
    }
    if minutes < 60 {
        return format!("{minutes} min ago");
    }
    let hours = js_round(minutes as f64 / 60.0);
    if hours < 48 {
        return format!("{hours} h ago");
    }
    format!("{} days ago", js_round(hours as f64 / 24.0))
}

/// What the tests of the rows beneath a host are made of, as
/// `tests/unit/client/sidebar-sessions.test.ts` makes them.
#[cfg(test)]
pub(crate) mod fixtures {
    use muxus_core::tmux::{SessionLayout, TmuxWindow};
    use serde_json::json;

    use super::*;

    pub fn terminal(id: &str) -> TmuxPane {
        TmuxPane {
            id: format!("block:{id}"),
            label: "shell".into(),
            named: None,
            title: None,
            titled: None,
            process: None,
            cwd: None,
            columns: None,
            rows: None,
            status: None,
        }
    }

    pub fn session_of(id: &str, terminals: Vec<TmuxPane>) -> TmuxSession {
        TmuxSession {
            id: format!("session:{id}"),
            label: id.into(),
            server: None,
            active_window: None,
            windows: vec![TmuxWindow {
                id: format!("window:{id}"),
                label: "w".into(),
                named: None,
                focused: None,
                layout: terminals.first().map(|first| SessionLayout::Terminal {
                    terminal: first.id.clone(),
                }),
                terminals,
            }],
        }
    }

    /// A session with one shell.
    pub fn session(id: &str) -> TmuxSession {
        session_of(id, vec![terminal(id)])
    }

    pub fn ssh_host(key: &str, label: &str, target: &str) -> ListedHost {
        ListedHost::remote(key, label, json!({ "kind": "ssh", "target": target }))
    }

    pub fn build() -> ListedHost {
        ssh_host("ssh:build-01", "build-01", "build-01")
    }

    pub fn record(host: &ListedHost, sessions: &[TmuxSession]) -> TmuxHostRecord {
        let mut rest = Map::new();
        for field in ["profile", "wsl"] {
            if let Some(value) = host.rest.get(field) {
                rest.insert(field.into(), value.clone());
            }
        }
        TmuxHostRecord {
            key: host.key.clone(),
            label: host.label.clone(),
            system_open_ssh: None,
            running: true,
            servers: None,
            tmux: None,
            sessions: sessions
                .iter()
                .map(|session| serde_json::to_value(session).expect("a session"))
                .collect(),
            session_order: None,
            seen_at: 1_000,
            hidden: None,
            monitor_sessions: None,
            asks: None,
            rest,
        }
    }

    pub fn listing_with(
        host: &ListedHost,
        sessions: &[TmuxSession],
        link: KeptLink,
    ) -> KeptListing {
        KeptListing {
            host: host.clone(),
            record: record(host, sessions),
            link,
        }
    }

    /// A host's sessions, read over a connection that is up.
    pub fn listing(host: &ListedHost, sessions: &[TmuxSession]) -> KeptListing {
        listing_with(host, sessions, KeptLink::of(KeptLinkState::Live))
    }

    pub fn tab(id: &str, host_key: &str) -> SidebarTab {
        SidebarTab {
            id: id.into(),
            host_key: host_key.into(),
            title: id.into(),
            status: TabStatus::Connected,
            cwd: None,
            failure: None,
            kept: None,
        }
    }

    /// A tab attached to a terminal a server keeps.
    pub fn attached(id: &str, host_key: &str, session: &str, block: Option<&str>) -> SidebarTab {
        SidebarTab {
            kept: Some(KeptTabTarget {
                session: Some(session.into()),
                block: block.map(Into::into),
            }),
            ..tab(id, host_key)
        }
    }

    /// The rows beneath `key`, with nothing searched for and no tab in front.
    pub fn rows_of(key: &str, kept: Option<&KeptListing>, tabs: &[SidebarTab]) -> HostSessions {
        build_host_sessions(HostSessionsInput {
            key,
            kept,
            tabs,
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use muxus_core::environments::KeptTerminal;
    use muxus_core::protocol::{LocalProfile, SshProfile, TelnetProfile};
    use muxus_core::tmux::{SessionServer, TmuxWindow};
    use serde_json::json;

    use super::fixtures::*;
    use super::*;
    use crate::hosts::managed::group_managed_hosts;
    use crate::hosts::test_support::{ROOT, ssh_host as config_host};

    const BUILD: &str = "ssh:build-01";

    fn keys(built: &HostSessions) -> Vec<&str> {
        built.rows.iter().map(|row| row.key.as_str()).collect()
    }

    fn labels(rows: &[Arc<SessionNode>]) -> Vec<&str> {
        rows.iter().map(|row| row.label.as_str()).collect()
    }

    /// The tabs, whether it is read now and whether it is in front, of a session's row.
    fn session_row(node: &SessionNode) -> (Vec<&str>, bool, bool) {
        let HostSessionRow::KeptSession {
            tab_ids,
            live,
            current,
            ..
        } = &node.row
        else {
            panic!("expected a session, got {:?}", node.row);
        };
        (
            tab_ids.iter().map(String::as_str).collect(),
            *live,
            *current,
        )
    }

    /// The tab and whether it is in front, of a terminal's row.
    fn terminal_row(node: &SessionNode) -> (Option<&str>, bool) {
        let HostSessionRow::KeptTerminal {
            tab_id, current, ..
        } = &node.row
        else {
            panic!("expected a terminal, got {:?}", node.row);
        };
        (tab_id.as_deref(), *current)
    }

    fn strings(values: &[&str]) -> HashSet<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    // the rows beneath a host

    #[test]
    fn list_its_kept_sessions_first_then_the_tabs_that_show_none_of_them() {
        let work = session("work");
        let logs = session_of(
            "logs",
            vec![
                TmuxPane {
                    process: Some("tail".into()),
                    ..terminal("tail")
                },
                TmuxPane {
                    title: Some("less app.log".into()),
                    ..terminal("less")
                },
            ],
        );
        let kept = listing(&build(), &[work.clone(), logs.clone()]);
        let tabs = [
            SidebarTab {
                cwd: Some("/srv".into()),
                ..tab("t1", BUILD)
            },
            attached("t2", BUILD, &work.id, Some("block:work")),
            attached("t3", BUILD, &logs.id, Some("block:less")),
        ];
        let built = build_host_sessions(HostSessionsInput {
            key: BUILD,
            kept: Some(&kept),
            tabs: &tabs,
            active_id: Some("t3"),
            ..Default::default()
        });

        assert_eq!(
            keys(&built),
            [
                "rex:ssh:build-01:session:work",
                "rex:ssh:build-01:session:logs",
                "tab:t1"
            ]
        );
        assert!(
            built
                .rows
                .iter()
                .all(|row| row.host_key == BUILD && is_session_row_key(&row.key))
        );
        // One terminal is the session's own row; several unfold beneath it.
        assert!(built.rows[0].children.is_empty());
        assert_eq!(session_row(&built.rows[0]), (vec!["t2"], true, false));
        assert_eq!(session_row(&built.rows[1]), (vec!["t3"], true, true));
        let children: Vec<(&str, &str)> = built.rows[1]
            .children
            .iter()
            .map(|row| (row.key.as_str(), row.label.as_str()))
            .collect();
        assert_eq!(
            children,
            [
                ("rex:ssh:build-01:session:logs:block:tail", "tail"),
                ("rex:ssh:build-01:session:logs:block:less", "less app.log"),
            ]
        );
        assert_eq!(terminal_row(&built.rows[1].children[0]), (None, false));
        assert_eq!(terminal_row(&built.rows[1].children[1]), (Some("t3"), true));
        assert_eq!(
            built.rows[2].row,
            HostSessionRow::Tab {
                tab_id: "t1".into(),
                title: "t1".into(),
                status: TabStatus::Connected,
                cwd: Some("/srv".into()),
                failure: None,
                detaches: false,
                current: false,
            }
        );
        // Closing its tabs closes all three, and all three are up.
        assert_eq!(built.tab_ids, ["t1", "t2", "t3"]);
        assert_eq!(built.live_tabs, 3);
    }

    #[test]
    fn call_a_terminal_by_the_name_it_or_its_window_was_given_and_are_found_by_it() {
        let dev = TmuxSession {
            id: "session:dev".into(),
            label: "dev".into(),
            server: None,
            active_window: None,
            windows: vec![
                TmuxWindow {
                    id: "window:1".into(),
                    label: "Window ddea9ec8".into(),
                    named: None,
                    focused: None,
                    terminals: vec![
                        TmuxPane {
                            label: "Server".into(),
                            named: Some(true),
                            process: Some("node".into()),
                            ..terminal("server")
                        },
                        TmuxPane {
                            process: Some("zsh".into()),
                            ..terminal("sh")
                        },
                    ],
                    layout: None,
                },
                TmuxWindow {
                    id: "window:2".into(),
                    label: "Tests".into(),
                    named: Some(true),
                    focused: None,
                    terminals: vec![TmuxPane {
                        process: Some("vitest".into()),
                        ..terminal("tests")
                    }],
                    layout: None,
                },
            ],
        };
        let kept = listing(&build(), &[dev, session("other")]);
        let rows = |needle: &str| {
            build_host_sessions(HostSessionsInput {
                key: BUILD,
                kept: Some(&kept),
                needle,
                ..Default::default()
            })
            .rows
        };
        assert_eq!(labels(&rows("")[0].children), ["Server", "zsh", "Tests"]);
        // Searching for a window's name finds the terminal in it, and nothing else of the session.
        assert_eq!(labels(&rows("tests")), ["dev"]);
        assert_eq!(labels(&rows("tests")[0].children), ["Tests"]);
        assert_eq!(labels(&rows("server")[0].children), ["Server"]);
        // The name Rex made up for a window finds nothing.
        assert!(rows("ddea9ec8").is_empty());
    }

    #[test]
    fn say_whether_the_sessions_are_read_now_or_were_last_seen() {
        let link = KeptLink {
            state: KeptLinkState::Offline,
            reason: Some(KeptLinkReason::Login),
            problem: None,
        };
        let kept = listing_with(&build(), &[session("work")], link.clone());
        let stale = rows_of(BUILD, Some(&kept), &[]);
        assert_eq!(session_row(&stale.rows[0]), (vec![], false, false));
        assert_eq!(stale.kept.expect("a listing").link, link);
    }

    #[test]
    fn keep_a_tab_of_its_own_for_a_kept_terminal_the_list_does_not_name() {
        let kept = listing(&build(), &[session("work")]);
        let tabs = [
            SidebarTab {
                status: TabStatus::Closed,
                kept: Some(KeptTabTarget {
                    session: Some("session:ended".into()),
                    block: None,
                }),
                ..tab("gone", BUILD)
            },
            SidebarTab {
                status: TabStatus::Interrupted,
                failure: Some("timed out".into()),
                ..tab("down", BUILD)
            },
        ];
        let built = rows_of(BUILD, Some(&kept), &tabs);
        assert_eq!(
            keys(&built),
            ["rex:ssh:build-01:session:work", "tab:gone", "tab:down"]
        );
        assert!(matches!(
            built.rows[1].row,
            HostSessionRow::Tab {
                detaches: true,
                status: TabStatus::Closed,
                ..
            }
        ));
        assert!(matches!(
            &built.rows[2].row,
            HostSessionRow::Tab { detaches: false, failure: Some(failure), .. } if failure == "timed out"
        ));
        assert_eq!(built.live_tabs, 0);
    }

    #[test]
    fn are_only_the_tabs_for_a_host_nothing_was_found_on_and_none_for_a_host_nothing_runs_on() {
        let tabs = [SidebarTab {
            status: TabStatus::Connecting,
            ..tab("t1", "ssh:db")
        }];
        let plain = rows_of("ssh:db", None, &tabs);
        assert_eq!(plain.kept, None);
        assert_eq!(keys(&plain), ["tab:t1"]);
        assert_eq!(plain.live_tabs, 1);
        assert!(rows_of("ssh:db", None, &[]).rows.is_empty());
    }

    #[test]
    fn are_cut_down_to_what_a_search_finds_unless_the_search_found_the_host_itself() {
        let logs = session_of(
            "logs",
            vec![
                TmuxPane {
                    process: Some("tail".into()),
                    cwd: Some("/var/log".into()),
                    ..terminal("tail")
                },
                TmuxPane {
                    process: Some("less".into()),
                    ..terminal("less")
                },
            ],
        );
        let kept = listing(&build(), &[session("work"), logs]);
        let tabs = [SidebarTab {
            title: "build-01".into(),
            cwd: Some("/srv/www".into()),
            ..tab("t1", BUILD)
        }];
        let search = |needle: &str, host_matches: bool| {
            build_host_sessions(HostSessionsInput {
                key: BUILD,
                kept: Some(&kept),
                tabs: &tabs,
                needle,
                host_matches,
                ..Default::default()
            })
        };

        // By what runs in a terminal: its session, and only that terminal.
        let by_program = search("tail", false);
        assert_eq!(labels(&by_program.rows), ["logs"]);
        assert_eq!(labels(&by_program.rows[0].children), ["tail"]);
        // By the session's name: every terminal of it.
        assert_eq!(search("logs", false).rows[0].children.len(), 2);
        // By where a tab is.
        assert_eq!(keys(&search("www", false)), ["tab:t1"]);
        assert!(search("nothing", false).rows.is_empty());
        // What closing its tabs closes is not a matter of the search.
        assert_eq!(search("nothing", false).tab_ids, ["t1"]);
        // The host itself was found: everything on it stays.
        assert_eq!(search("nothing", true).rows.len(), 3);
    }

    #[test]
    fn are_found_by_name_by_program_by_directory_and_by_the_word_rex() {
        let logs = session_of(
            "logs",
            vec![TmuxPane {
                process: Some("tail".into()),
                cwd: Some("/var/log".into()),
                title: Some("Follow".into()),
                ..terminal("tail")
            }],
        );
        for needle in ["logs", "tail", "/var", "follow", "rex"] {
            assert!(kept_session_matches(needle, &logs), "{needle}");
        }
        assert!(!kept_session_matches("vim", &logs));
        // A session tmux keeps is found by that word.
        let kept_by_tmux = TmuxSession {
            server: Some(SessionServer::Tmux),
            ..logs
        };
        assert!(kept_session_matches("tmux", &kept_by_tmux));
        assert!(!kept_session_matches("rex", &kept_by_tmux));
    }

    // the order of the sessions beneath a host

    fn arranged(order: Option<&[&str]>, needle: &str) -> HostSessions {
        let local = ListedHost::local();
        let sessions = [session("work"), session("test"), session("logs")];
        let mut kept = listing(&local, &sessions);
        kept.record.session_order =
            order.map(|order| order.iter().map(|id| (*id).to_owned()).collect());
        build_host_sessions(HostSessionsInput {
            key: "local",
            kept: Some(&kept),
            tabs: &[tab("t1", "local")],
            needle,
            ..Default::default()
        })
    }

    #[test]
    fn the_order_is_the_one_they_were_put_in_with_the_tabs_after_them_still() {
        assert_eq!(
            keys(&arranged(None, "")),
            [
                "rex:local:session:work",
                "rex:local:session:test",
                "rex:local:session:logs",
                "tab:t1"
            ]
        );
        assert_eq!(
            keys(&arranged(Some(&["session:logs", "session:work"]), "")),
            [
                "rex:local:session:logs",
                "rex:local:session:work",
                "rex:local:session:test",
                "tab:t1"
            ]
        );
        // A session that ended since is no place to be.
        assert_eq!(
            keys(&arranged(Some(&["session:gone", "session:test"]), "")),
            [
                "rex:local:session:test",
                "rex:local:session:work",
                "rex:local:session:logs",
                "tab:t1"
            ]
        );
    }

    #[test]
    fn tells_a_session_the_one_it_would_trade_places_with() {
        let built = arranged(Some(&["session:logs", "session:work"]), "");
        let [logs, work, test, shell] = built.rows.as_slice() else {
            panic!("expected four rows");
        };
        let neighbour = |node: &SessionNode, step| {
            kept_session_neighbour(Some(&built), node, step).map(|found| found.key.as_str())
        };
        assert_eq!(neighbour(logs, SessionStep::Up), None);
        assert_eq!(neighbour(logs, SessionStep::Down), Some(work.key.as_str()));
        assert_eq!(neighbour(work, SessionStep::Up), Some(logs.key.as_str()));
        assert_eq!(neighbour(test, SessionStep::Up), Some(work.key.as_str()));
        // The tabs listed after the sessions are no place for one, and move nowhere themselves.
        assert_eq!(neighbour(test, SessionStep::Down), None);
        assert_eq!(neighbour(shell, SessionStep::Up), None);
        assert!(kept_session_neighbour(None, work, SessionStep::Down).is_none());
    }

    #[test]
    fn trades_places_among_what_a_search_left() {
        let found = arranged(None, "log");
        assert_eq!(keys(&found), ["rex:local:session:logs"]);
        assert!(kept_session_neighbour(Some(&found), &found.rows[0], SessionStep::Up).is_none());
        let all = arranged(None, "");
        // A row of another listing is not found in this one.
        assert!(kept_session_neighbour(Some(&found), &all.rows[0], SessionStep::Down).is_none());
    }

    // the hosts with kept sessions the sidebar lists

    fn typed() -> ListedHost {
        ssh_host("target:alice@devbox", "alice@devbox", "alice@devbox")
    }

    fn list(
        config_ready: bool,
        saved_ready: bool,
        links: &HashMap<String, KeptLink>,
    ) -> Vec<KeptListing> {
        let saved = ListedHost::remote(
            "profile:p1",
            "saved",
            json!({ "kind": "ssh", "target": "saved", "profileId": "p1" }),
        );
        let mut typed_record = record(&typed(), &[]);
        typed_record.rest.insert("color".into(), "#ff0000".into());
        typed_record.system_open_ssh = Some(true);
        let mut hidden = record(&ssh_host("ssh:hidden", "hidden", "hidden"), &[]);
        hidden.hidden = Some(true);
        let records: HashMap<String, TmuxHostRecord> = [
            record(&ListedHost::local(), &[]),
            record(&build(), &[session("work")]),
            record(&ssh_host("ssh:gone", "gone", "gone"), &[]),
            record(&saved, &[]),
            typed_record,
            hidden,
        ]
        .into_iter()
        .map(|record| (record.key.clone(), record))
        .collect();
        let order: Vec<String> = [
            "ssh:hidden",
            BUILD,
            "ssh:gone",
            "local",
            "profile:p1",
            "target:alice@devbox",
            "ssh:unknown",
        ]
        .map(String::from)
        .to_vec();
        let renamed = ListedHost {
            label: "Build server".into(),
            ..build()
        };
        list_kept_hosts(KeptHostsInput {
            order: &order,
            records: &records,
            links,
            hosts: &HashMap::from([(BUILD.to_owned(), renamed)]),
            local: &ListedHost::local(),
            config_ready,
            saved_ready,
        })
    }

    fn host_keys_of(listed: &[KeptListing]) -> Vec<&str> {
        listed.iter().map(|entry| entry.host.key.as_str()).collect()
    }

    #[test]
    fn the_listed_hosts_are_those_not_hidden_as_the_sidebar_knows_them_now() {
        let links = HashMap::from([(BUILD.to_owned(), KeptLink::of(KeptLinkState::Connecting))]);
        let listed = list(false, false, &links);
        assert_eq!(
            host_keys_of(&listed),
            [
                BUILD,
                "ssh:gone",
                "local",
                "profile:p1",
                "target:alice@devbox"
            ]
        );
        assert_eq!(listed[0].host.label, "Build server");
        assert_eq!(listed[0].link, KeptLink::of(KeptLinkState::Connecting));
        // Until something was tried, a host that takes a connection has none, and this computer needs none.
        assert_eq!(listed[1].link, KeptLink::of(KeptLinkState::Offline));
        assert_eq!(listed[2].link, KeptLink::of(KeptLinkState::Live));
        let mut expected = typed();
        expected.rest.insert("color".into(), "#ff0000".into());
        expected.system_open_ssh = true;
        assert_eq!(listed[4].host, expected);
    }

    #[test]
    fn the_listed_hosts_lose_a_sidebar_host_that_was_deleted_once_its_list_has_been_read() {
        let links = HashMap::new();
        assert_eq!(
            host_keys_of(&list(true, false, &links)),
            [BUILD, "local", "profile:p1", "target:alice@devbox"]
        );
        assert_eq!(
            host_keys_of(&list(true, true, &links)),
            [BUILD, "local", "target:alice@devbox"]
        );
    }

    // everything the sidebar lists beneath its rows

    struct Everything {
        listings: Vec<KeptListing>,
        host_keys: HashSet<String>,
        tabs: Vec<SidebarTab>,
    }

    impl Everything {
        fn new() -> Self {
            let quiet = ssh_host("ssh:quiet", "quiet", "quiet");
            Self {
                listings: vec![
                    listing(&build(), &[session("work")]),
                    listing(&ListedHost::local(), &[session("notes")]),
                    listing(&typed(), &[session("debug")]),
                    listing(&quiet, &[]),
                ],
                host_keys: strings(&[BUILD, "ssh:db", "ssh:idle", "ssh:quiet"]),
                tabs: vec![
                    tab("t1", "ssh:db"),
                    SidebarTab {
                        title: "zsh".into(),
                        ..tab("t2", "local")
                    },
                    tab("t3", "ssh:alice@devbox"),
                    tab("t4", "ssh:stranger"),
                    attached("t5", BUILD, "session:work", Some("block:work")),
                ],
            }
        }

        fn input(&self) -> SidebarSessionsInput<'_> {
            SidebarSessionsInput {
                listings: &self.listings,
                host_keys: &self.host_keys,
                wsl_keys: None,
                tabs: &self.tabs,
                active_id: None,
                needle: "",
                host_matches: None,
            }
        }

        fn search(&self, needle: &str, found: &[&str]) -> SidebarSessions {
            let found = strings(found);
            build_sidebar_sessions(SidebarSessionsInput {
                needle,
                host_matches: Some(&found),
                ..self.input()
            })
        }
    }

    fn sorted<'a>(keys: impl IntoIterator<Item = &'a String>) -> Vec<&'a str> {
        let mut keys: Vec<&str> = keys.into_iter().map(String::as_str).collect();
        keys.sort_unstable();
        keys
    }

    #[test]
    fn hands_back_what_it_had_wherever_nothing_that_shows_changed() {
        let all = Everything::new();
        let first = share_sidebar_sessions(None, build_sidebar_sessions(all.input()));
        let again = share_sidebar_sessions(Some(&first), build_sidebar_sessions(all.input()));
        assert_eq!(again, first);
        for (key, sessions) in &again.by_key {
            for (row, was) in sessions.rows.iter().zip(&first.by_key[key].rows) {
                assert!(Arc::ptr_eq(row, was), "{key}");
            }
        }

        // One host's tab changed: that host is new, the others and the lists are as they
        // were.
        let moved: Vec<SidebarTab> = all
            .tabs
            .iter()
            .cloned()
            .map(|entry| SidebarTab {
                cwd: (entry.id == "t1").then(|| "/tmp".to_string()),
                ..entry
            })
            .collect();
        let next = share_sidebar_sessions(
            Some(&first),
            build_sidebar_sessions(SidebarSessionsInput {
                tabs: &moved,
                ..all.input()
            }),
        );
        assert_ne!(next, first);
        assert_ne!(next.by_key["ssh:db"], first.by_key["ssh:db"]);
        assert!(!Arc::ptr_eq(
            &next.by_key["ssh:db"].rows[0],
            &first.by_key["ssh:db"].rows[0]
        ));
        assert_eq!(next.by_key[BUILD], first.by_key[BUILD]);
        assert!(Arc::ptr_eq(
            &next.by_key[BUILD].rows[0],
            &first.by_key[BUILD].rows[0]
        ));
        assert_eq!(next.unsaved, first.unsaved);
        assert_eq!(next.active, first.active);

        // A host gone, or one more: the list is a new one.
        let fewer_tabs: Vec<SidebarTab> = all
            .tabs
            .iter()
            .filter(|entry| entry.id != "t1")
            .cloned()
            .collect();
        let fewer = share_sidebar_sessions(
            Some(&first),
            build_sidebar_sessions(SidebarSessionsInput {
                tabs: &fewer_tabs,
                ..all.input()
            }),
        );
        assert!(!fewer.by_key.contains_key("ssh:db"));
        assert_ne!(fewer.active, first.active);
        assert_eq!(fewer.by_key["local"], first.by_key["local"]);
        assert!(Arc::ptr_eq(
            &fewer.by_key["local"].rows[0],
            &first.by_key["local"].rows[0]
        ));
    }

    #[test]
    fn keeps_the_rows_of_the_other_tabs_when_one_of_a_host_changes() {
        let all = Everything::new();
        let listed = [tab("l1", "local"), tab("l2", "local"), tab("l3", "local")];
        let at = |active_id: &'static str| {
            build_sidebar_sessions(SidebarSessionsInput {
                listings: &[],
                tabs: &listed,
                active_id: Some(active_id),
                ..all.input()
            })
        };
        let first = share_sidebar_sessions(None, at("l1"));
        let next = share_sidebar_sessions(Some(&first), at("l2"));
        let (before, after) = (&first.by_key["local"].rows, &next.by_key["local"].rows);
        let kept: Vec<bool> = after
            .iter()
            .zip(before)
            .map(|(row, was)| Arc::ptr_eq(row, was))
            .collect();
        assert_eq!(kept, [false, false, true]);
        let current: Vec<bool> = after
            .iter()
            .map(|row| matches!(row.row, HostSessionRow::Tab { current: true, .. }))
            .collect();
        assert_eq!(current, [false, true, false]);
    }

    #[test]
    fn does_not_take_the_minute_a_server_was_read_in_for_a_change_while_it_is_read() {
        let all = Everything::new();
        let at = |seen_at: i64, state: KeptLinkState| {
            let mut listing = listing_with(&build(), &[session("work")], KeptLink::of(state));
            listing.record.seen_at = seen_at;
            build_sidebar_sessions(SidebarSessionsInput {
                listings: &[listing],
                tabs: &[],
                ..all.input()
            })
        };
        let seen = |sessions: &SidebarSessions| {
            sessions.by_key[BUILD]
                .kept
                .as_ref()
                .map(|kept| kept.record.seen_at)
        };
        let live = share_sidebar_sessions(None, at(1_000, KeptLinkState::Live));
        assert_eq!(
            share_sidebar_sessions(Some(&live), at(61_000, KeptLinkState::Live)),
            live
        );

        // Not read any more, how long ago it was is what the row says.
        let offline = share_sidebar_sessions(Some(&live), at(61_000, KeptLinkState::Offline));
        assert_eq!(seen(&offline), Some(61_000));
        let later = share_sidebar_sessions(Some(&offline), at(121_000, KeptLinkState::Offline));
        assert_eq!(seen(&later), Some(121_000));
    }

    #[test]
    fn is_keyed_by_row_sidebar_hosts_this_computer_and_hosts_that_are_no_sidebar_hosts() {
        let all = Everything::new();
        let typed_key = "target:alice@devbox";
        let built = build_sidebar_sessions(SidebarSessionsInput {
            active_id: Some("t5"),
            ..all.input()
        });
        // The map keeps no order; upstream's is the one the rows were added in.
        assert_eq!(
            sorted(built.by_key.keys()),
            ["local", BUILD, "ssh:db", "ssh:quiet", typed_key]
        );
        assert_eq!(labels(&built.by_key["local"].rows), ["notes", "zsh"]);
        assert_eq!(
            session_row(&built.by_key[BUILD].rows[0]),
            (vec!["t5"], true, true)
        );
        assert_eq!(keys(&built.by_key["ssh:db"]), ["tab:t1"]);
        // A tab opened by typing the same destination is listed with the typed host.
        assert_eq!(
            keys(&built.by_key[typed_key]),
            ["rex:target:alice@devbox:session:debug", "tab:t3"]
        );
        assert_eq!(built.by_key[typed_key].tab_ids, ["t3"]);
        assert_eq!(built.unsaved, [typed_key]);
        // A host Rex was found on is known even while nothing runs there; that is not active.
        assert!(built.by_key["ssh:quiet"].rows.is_empty());
        assert!(built.by_key["ssh:quiet"].tab_ids.is_empty());
        assert_eq!(sorted(&built.active), ["local", BUILD, "ssh:db", typed_key]);
    }

    #[test]
    fn leaves_a_typed_destination_its_tabs_only_where_no_sidebar_host_goes_by_that_name() {
        let all = Everything::new();
        let alias = ssh_host("target:db", "db", "db");
        let built = build_sidebar_sessions(SidebarSessionsInput {
            listings: &[listing(&alias, &[])],
            ..all.input()
        });
        assert_eq!(built.by_key["ssh:db"].tab_ids, ["t1"]);
        assert!(built.by_key["target:db"].tab_ids.is_empty());
        assert!(!built.active.contains("target:db"));
    }

    #[test]
    fn narrows_to_what_a_search_finds_and_says_which_typed_hosts_are_still_listed() {
        let all = Everything::new();
        let typed_key = "target:alice@devbox";
        let by_host = all.search("build", &[BUILD]);
        assert_eq!(by_host.by_key[BUILD].rows.len(), 1);
        assert!(by_host.by_key["local"].rows.is_empty());
        assert!(by_host.unsaved.is_empty());
        // What runs anywhere is active whatever the search shows of it.
        assert!(by_host.active.contains("local"));

        let by_session = all.search("debug", &[]);
        assert!(by_session.by_key[BUILD].rows.is_empty());
        assert_eq!(labels(&by_session.by_key[typed_key].rows), ["debug"]);
        assert_eq!(by_session.unsaved, [typed_key]);

        // The typed host by its own name, and this computer by what its row is called.
        assert_eq!(all.search("alice", &[]).by_key[typed_key].rows.len(), 2);
        assert_eq!(all.search("local", &[]).by_key["local"].rows.len(), 2);
    }

    // the tabs the sidebar lists

    fn window_tabs() -> Vec<TerminalTab> {
        let open = |id: &str, title: &str, status: TabStatus, profile: Option<SessionProfile>| {
            let mut tab = TerminalTab::fresh(id, "pane", title, profile);
            tab.status = status;
            tab
        };
        let ssh = |target: &str| SshProfile::new(target);
        let mut a = open(
            "a",
            "build-01",
            TabStatus::Connected,
            Some(SessionProfile::Ssh(ssh("build-01"))),
        );
        a.terminal_cwd = Some("/srv".into());
        let mut b = open(
            "b",
            "saved",
            TabStatus::Interrupted,
            Some(SessionProfile::Ssh(SshProfile {
                profile_id: Some("p1".into()),
                ..ssh("x")
            })),
        );
        b.failure_reason = Some("timed out".into());
        let c = open(
            "c",
            "zsh",
            TabStatus::Connected,
            Some(SessionProfile::Local(LocalProfile::default())),
        );
        let d = open(
            "d",
            "work",
            TabStatus::Connecting,
            Some(SessionProfile::Ssh(SshProfile {
                environment: Some(EnvironmentTarget::Rex(KeptTerminal {
                    session: Some("session:work".into()),
                    block: Some("block:work".into()),
                    ..KeptTerminal::default()
                })),
                ..ssh("build-01")
            })),
        );
        let e = open(
            "e",
            "router",
            TabStatus::Connected,
            Some(SessionProfile::Telnet(TelnetProfile {
                profile_id: Some("p2".into()),
                host: "r1".into(),
                port: 23,
            })),
        );
        let f = open("f", "Hosts", TabStatus::Idle, None);
        vec![a, b, c, d, e, f]
    }

    #[test]
    fn the_listed_tabs_are_those_of_a_host_or_of_this_computer_cut_down_to_what_a_row_shows() {
        let listed = sidebar_tabs(&window_tabs());
        assert_eq!(
            listed,
            [
                SidebarTab {
                    title: "build-01".into(),
                    cwd: Some("/srv".into()),
                    ..tab("a", BUILD)
                },
                SidebarTab {
                    title: "saved".into(),
                    status: TabStatus::Interrupted,
                    failure: Some("timed out".into()),
                    ..tab("b", "profile:p1")
                },
                SidebarTab {
                    title: "zsh".into(),
                    ..tab("c", "local")
                },
                SidebarTab {
                    title: "work".into(),
                    status: TabStatus::Connecting,
                    ..attached("d", BUILD, "session:work", Some("block:work"))
                },
                SidebarTab {
                    title: "router".into(),
                    ..tab("e", "profile:p2")
                },
            ]
        );
    }

    /// The part of "travel as text that only changes when something a row shows does" that
    /// is about the tabs: the text itself is a trick of the React store.
    #[test]
    fn the_listed_tabs_only_change_when_something_a_row_shows_does() {
        let tabs = window_tabs();
        let mut busier = tabs.clone();
        for tab in &mut busier {
            tab.reconnect_request = 4;
            tab.search_request = 2;
        }
        assert_eq!(sidebar_tabs(&busier), sidebar_tabs(&tabs));
        let mut moved = tabs.clone();
        moved[0].terminal_cwd = Some("/tmp".into());
        assert_ne!(sidebar_tabs(&moved), sidebar_tabs(&tabs));
        assert!(sidebar_tabs(&[]).is_empty());
    }

    // helpers

    #[test]
    fn cut_groups_down_to_some_hosts_dropping_a_group_left_empty() {
        let hosts = [
            config_host("edge", Some("Prod")),
            config_host("core", Some("Prod")),
            config_host("lab", Some("Lab")),
            config_host("loose", None),
        ];
        let groups = group_managed_hosts(&hosts, &[], &[ROOT.to_owned()], Some(ROOT), "");
        let narrowed = narrow_host_groups(&groups, &strings(&["ssh:core", "ssh:loose"]));
        let shown: Vec<(&str, Vec<String>)> = narrowed
            .iter()
            .map(|group| {
                (
                    group.label.as_str(),
                    group.hosts.iter().map(managed_host_key).collect(),
                )
            })
            .collect();
        let last = groups.last().expect("the ungrouped hosts");
        assert_eq!(
            shown,
            [
                ("Prod", vec!["ssh:core".to_owned()]),
                (last.label.as_str(), vec!["ssh:loose".to_owned()]),
            ]
        );
        assert!(narrow_host_groups(&groups, &HashSet::new()).is_empty());
    }

    #[test]
    fn know_the_key_a_typed_destination_opens_its_tabs_under() {
        assert_eq!(
            typed_host_tab_key("target:alice@devbox").as_deref(),
            Some("ssh:alice@devbox")
        );
        assert_eq!(typed_host_tab_key(BUILD), None);
        assert_eq!(typed_host_tab_key("local"), None);
    }

    #[test]
    fn find_this_computer_by_what_its_row_is_called() {
        for needle in [
            "local",
            "terminal",
            "local terminal",
            "this comp",
            "computer",
        ] {
            assert!(local_row_matches(needle), "{needle}");
        }
        for needle in ["", "build", "local terminals"] {
            assert!(!local_row_matches(needle), "{needle}");
        }
    }

    #[test]
    fn tell_session_rows_from_host_rows_by_their_key() {
        assert!(is_session_row_key("rex:ssh:build-01:session:work"));
        assert!(is_session_row_key("tab:t1"));
        for key in [BUILD, "profile:p1", "target:a@b", "local", "folder:prod"] {
            assert!(!is_session_row_key(key), "{key}");
        }
    }

    #[test]
    fn say_how_long_ago_something_was_read() {
        let now = 10 * 24 * 3_600_000;
        assert_eq!(read_ago(now - 20_000, now), "just now");
        assert_eq!(read_ago(now - 5 * 60_000, now), "5 min ago");
        assert_eq!(read_ago(now - 3 * 3_600_000, now), "3 h ago");
        assert_eq!(read_ago(now - 3 * 24 * 3_600_000, now), "3 days ago");
    }

    // tests/unit/client/wsl-hosts.test.ts: what the sidebar lists beneath a distribution

    fn lab() -> ListedHost {
        let mut rest = Map::new();
        rest.insert("wsl".into(), "Containerlab".into());
        ListedHost {
            key: "wsl:containerlab".into(),
            label: "Containerlab".into(),
            system_open_ssh: false,
            rest,
        }
    }

    fn lab_session() -> TmuxSession {
        serde_json::from_value(json!({
            "id": "s1",
            "label": "work",
            "windows": [{
                "id": "w1",
                "label": "w",
                "terminals": [{ "id": "b1", "label": "zsh" }],
                "layout": { "terminal": "b1" },
            }],
        }))
        .expect("a session")
    }

    fn wsl_tabs() -> [SidebarTab; 3] {
        [
            tab("t1", "wsl:containerlab"),
            tab("t2", "wsl:ubuntu"),
            tab("t3", "local"),
        ]
    }

    #[test]
    fn files_a_tab_under_its_distribution_whatever_it_shows_there() {
        let open = |profile: LocalProfile| {
            TerminalTab::fresh("t", "pane", "t", Some(SessionProfile::Local(profile)))
        };
        let wsl = |distribution: &str| LocalProfile {
            shell: Some("wsl.exe".into()),
            args: Some(vec!["-d".into(), distribution.into()]),
            ..LocalProfile::default()
        };
        let kept = LocalProfile {
            environment: Some(EnvironmentTarget::Rex(KeptTerminal {
                session: Some("s1".into()),
                ..KeptTerminal::default()
            })),
            ..wsl("Containerlab")
        };
        assert_eq!(
            sidebar_tab_host_key(&open(LocalProfile::default())).as_deref(),
            Some("local")
        );
        assert_eq!(
            sidebar_tab_host_key(&open(wsl("Ubuntu"))).as_deref(),
            Some("wsl:ubuntu")
        );
        assert_eq!(
            sidebar_tab_host_key(&open(kept)).as_deref(),
            Some("wsl:containerlab")
        );
    }

    #[test]
    fn a_distribution_is_its_sessions_and_its_tabs_and_it_is_no_unsaved_host() {
        let listings = [listing(&lab(), &[lab_session()])];
        let tabs = wsl_tabs();
        let built = build_sidebar_sessions(SidebarSessionsInput {
            listings: &listings,
            host_keys: &HashSet::new(),
            wsl_keys: Some(&strings(&["wsl:containerlab", "wsl:ubuntu"])),
            tabs: &tabs,
            active_id: None,
            needle: "",
            host_matches: None,
        });
        assert_eq!(
            labels(&built.by_key["wsl:containerlab"].rows),
            ["work", "t1"]
        );
        assert_eq!(built.by_key["wsl:ubuntu"].tab_ids, ["t2"]);
        assert_eq!(built.by_key["local"].tab_ids, ["t3"]);
        assert!(built.unsaved.is_empty());
        assert!(built.active.contains("wsl:containerlab"));
    }

    #[test]
    fn what_runs_in_a_distribution_goes_to_this_computer_where_the_distribution_has_no_row() {
        let tabs = wsl_tabs();
        let none = HashSet::new();
        let input = SidebarSessionsInput {
            listings: &[],
            host_keys: &none,
            wsl_keys: None,
            tabs: &tabs,
            active_id: None,
            needle: "",
            host_matches: None,
        };
        let built = build_sidebar_sessions(SidebarSessionsInput {
            wsl_keys: Some(&strings(&["wsl:containerlab"])),
            ..input
        });
        assert_eq!(built.by_key["local"].tab_ids, ["t2", "t3"]);
        assert!(!built.by_key.contains_key("wsl:ubuntu"));
        assert_eq!(
            build_sidebar_sessions(input).by_key["local"].tab_ids,
            ["t1", "t2", "t3"]
        );
    }

    #[test]
    fn lists_the_sessions_of_a_distribution_only_while_it_has_a_row() {
        let records = HashMap::from([(
            "wsl:containerlab".to_owned(),
            record(&lab(), &[lab_session()]),
        )]);
        let order = ["wsl:containerlab".to_owned()];
        let list = |hosts: &HashMap<String, ListedHost>| {
            list_kept_hosts(KeptHostsInput {
                order: &order,
                records: &records,
                links: &HashMap::new(),
                hosts,
                local: &ListedHost::local(),
                config_ready: true,
                saved_ready: true,
            })
        };
        assert!(list(&HashMap::new()).is_empty());
        assert_eq!(
            list(&HashMap::from([("wsl:containerlab".to_owned(), lab())])),
            [KeptListing {
                host: lab(),
                record: records["wsl:containerlab"].clone(),
                link: KeptLink::of(KeptLinkState::Offline),
            }]
        );
    }
}
