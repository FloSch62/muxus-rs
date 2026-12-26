//! Rex sessions in the app: the rules of what a session, a window and a terminal are called,
//! the hosts and sessions that are remembered between runs, what opening one puts on the
//! tabs, which links a program may ask to open, and which of the terminal's own answers a
//! kept tab holds back.
//!
//! Nothing here draws: these are the rules the sidebar, the menus and the terminal view ask.

use muxus_store::prefs::PrefsState;
use muxus_store::prefs::state::{KeptTabCloseAction, NewTerminalKind, RexOpenLinks};

pub mod actions;
pub mod hosts;
pub mod hub;
pub mod info;
pub mod open;
pub mod replies;
pub mod sessions;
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
