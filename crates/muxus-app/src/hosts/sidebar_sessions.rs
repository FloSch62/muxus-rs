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

use muxus_core::tmux::{TmuxPane, TmuxSession};

use crate::features::tmux::records::{ListedHost, TmuxHostRecord};
use crate::state::tab_state::TabStatus;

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

/// What a row beneath a host stands for (`HostSessionRow`).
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

/// Keys of session rows start with one of these; no host key does.
pub const KEPT_ROW_PREFIX: &str = "rex:";
pub const TAB_ROW_PREFIX: &str = "tab:";

pub fn is_session_row_key(key: &str) -> bool {
    key.starts_with(KEPT_ROW_PREFIX) || key.starts_with(TAB_ROW_PREFIX)
}
