//! Rex sessions in the app: the rules of what a session, a window and a terminal are called,
//! the hosts and sessions that are remembered between runs, what opening one puts on the
//! tabs, which links a program may ask to open, and which of the terminal's own answers a
//! kept tab holds back.
//!
//! Most of it draws nothing: these are the rules the sidebar, the menus and the terminal view
//! ask. What is drawn here is the questions ([`dialogs::RexDialog`]) and the mark of what the
//! programs of some terminals report ([`state_icon::rex_state_icon`]).
//!
//! # What the sidebar, the tabs and the settings use
//!
//! One [`hub::RexHub`] per window holds what is known and does what is asked. Both servers
//! are served: a session says which one keeps it (`RexSession::server`).
//!
//! The model:
//! - [`hub::RexHub::hosts`] is the remembered hosts ([`hosts::RexHosts`]): each
//!   [`hosts::RexHostRecord`] with its sessions, what the host runs, and whether it is hidden,
//!   monitored or collapsed.
//! - [`hub::RexHub::link`] is how current a host's list is ([`hosts::RexLink`]);
//!   [`hub::RexHub::is_reading`] and [`hub::RexHub::host_connected`] say the rest.
//! - A change is the entity's own notice: observe the hub. What it asks of the window comes
//!   as a [`hub::RexHubEvent`]: subscribe to it.
//!
//! The actions, each a method of [`hub::RexHub`] unless it says otherwise:
//! - open a session, or one terminal of it: [`hub::RexHub::open_listed_rex_session`].
//! - open a window: [`hub::RexHub::open_rex_window`].
//! - new session: [`actions::ask_new_rex_session`] asks its name;
//!   [`hub::RexHub::new_rex_session`] makes it.
//! - new terminal: [`hub::RexHub::new_rex_terminal`].
//! - split: [`hub::RexHub::split_rex_terminal`] from the list;
//!   [`hub::RexHub::rex_sibling_profile`] for the pane or the copy of a tab.
//! - detach: [`hub::RexHub::close_rex_tabs`] closes the tabs of a session or of a host and
//!   leaves the session running; [`hub::RexHub::close_rex_session_tabs`] those of the session
//!   a tab shows; [`hub::RexHub::disconnect_rex_host`] gives up the login kept for a host.
//! - close a tab of a kept terminal: [`actions::close_kept_tab`] says whether it is detached,
//!   ended, or asked about.
//! - end: [`actions::ask_end_rex_session`], [`actions::ask_close_rex_window`],
//!   [`actions::ask_close_rex_terminal`] and, from a tab, [`actions::ask_end_group_session`].
//! - rename: [`actions::ask_rename_rex_session`], [`actions::ask_rename_rex_window`],
//!   [`actions::ask_rename_rex_terminal`] where [`actions::can_rename_rex_terminal`].
//! - what an [`actions::Asked`] comes to once it is answered: [`hub::RexHub::rex_do`].
//! - look for sessions now: [`hub::RexHub::refresh_rex`] reads a connected host,
//!   [`hub::RexHub::connect_rex_host`] logs in first, and [`hub::RexHub::watch`] names the
//!   hosts on screen, which are then looked at every few seconds.
//! - monitoring for a host: [`hub::RexHub::set_rex_monitoring`]; for all of them it is the
//!   preference `rex_stay_connected`, handed over with [`hub::RexHub::set_prefs`].
//! - hide a host: [`hub::RexHub::set_hidden`]; forget it: [`hub::RexHub::forget_host`].
//! - add a host: [`sessions::typed_rex_host`] reads what was typed;
//!   [`hub::RexHub::add_rex_host`] logs in and lists it.
//! - start the server on a host that has none running: [`hub::RexHub::start_rex_server`].
//! - fold a host's sessions, or move one in the list: [`hub::RexHub::set_collapsed`],
//!   [`hub::RexHub::place_session`].
//!
//! # The questions
//!
//! [`dialogs::RexDialog`] puts an [`actions::RexQuestion`] or the question of a link
//! ([`open::RexOpenQuestion`]) before the person, over the whole window, and emits how it
//! ended as a [`dialogs::RexDialogEvent`]: the answer goes to [`actions::RexAsk::answer`], the
//! one about a link to [`hub::RexHub::rex_open_answered`].
//!
//! # What the Workloads panel lists
//!
//! [`section::kept_section`] is the section of one server on one host as data: the heading,
//! what stands beneath it in words, and a line per session, window and terminal, each with
//! the [`section::RexRequest`] its button and its menu entries ask for. The panel draws it
//! and hands the request on; [`hub::RexHub::request`] carries it out, or hands back the
//! question to put first, whose answer [`hub::RexHub::rex_answered`] takes.

use muxus_store::prefs::PrefsState;
use muxus_store::prefs::state::{KeptTabCloseAction, NewTerminalKind, RexOpenLinks};

pub mod actions;
pub mod demo;
pub mod dialogs;
pub mod host_mark;
pub mod hosts;
pub mod hub;
pub mod info;
pub mod open;
pub mod replies;
pub mod save_host;
pub mod section;
pub mod sessions;
pub mod state_icon;
pub mod tabs;

#[cfg(test)]
mod tests;

/// The preferences the rules of kept sessions ask, handed in by whoever holds the
/// preferences (`usePrefsStore` of the client). The defaults are the client's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RexPrefs {
    /// Keep the connection to a host whose sessions are listed after its last tab closed.
    pub rex_stay_connected: bool,
    /// Ask before a session or a terminal is ended.
    pub confirm_rex_end: bool,
    /// What the close button of a Rex or tmux tab does.
    pub kept_tab_close_action: KeptTabCloseAction,
    /// What a new terminal is: an ordinary one, a session of a server, or asked for at the +.
    pub new_terminals: NewTerminalKind,
    /// What happens when a program in a Rex terminal asks for a link to be opened here.
    pub rex_open_links: RexOpenLinks,
    /// The hosts whose kept sessions the host monitor shows.
    pub monitor_kept_hosts: Vec<String>,
}

impl Default for RexPrefs {
    fn default() -> Self {
        Self {
            rex_stay_connected: false,
            confirm_rex_end: true,
            kept_tab_close_action: KeptTabCloseAction::Ask,
            new_terminals: NewTerminalKind::Ask,
            rex_open_links: RexOpenLinks::Ask,
            monitor_kept_hosts: Vec::new(),
        }
    }
}

impl From<&PrefsState> for RexPrefs {
    fn from(prefs: &PrefsState) -> Self {
        Self {
            rex_stay_connected: prefs.rex_stay_connected,
            confirm_rex_end: prefs.confirm_rex_end,
            kept_tab_close_action: prefs.kept_tab_close_action,
            new_terminals: prefs.new_terminals,
            rex_open_links: prefs.rex_open_links,
            monitor_kept_hosts: prefs.monitor_kept_hosts.clone(),
        }
    }
}
