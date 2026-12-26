//! tmux sessions (port of `server/src/tmux`).
//!
//! tmux keeps shells running on a host, grouped into sessions of windows and panes. This
//! crate is everything about it that needs no SSH and no store: the control client's
//! protocol ([`control`]), how tmux writes a window's layout ([`layout`]), a pane's screen
//! for a window that has not seen it ([`screen`]), the window names taken out of a pane's
//! output ([`window_name`]), the client a session's tabs share ([`link`]), the command
//! lines that list and change what a host keeps ([`listing`]), and the hosts' clients and
//! readings together ([`hosts`]).
//!
//! What carries it is brought by whoever wires it up: a stream for a control client
//! ([`control::TmuxOpen`]) and a runner for commands ([`probe::ProbeRun`]).

pub mod control;
pub mod hosts;
pub mod layout;
pub mod link;
pub mod listing;
pub mod probe;
pub mod screen;
pub mod window_name;

#[cfg(any(test, feature = "testing"))]
pub mod testing;

#[cfg(test)]
mod tests;

pub use control::{
    BoxFuture, OpenFailure, TmuxControl, TmuxControlHandlers, TmuxError, TmuxErrorCode, TmuxOpen,
    TmuxStream, tmux_command, tmux_quote, unescape_output,
};
pub use hosts::{
    MaxAge, TmuxAttachError, TmuxAttachOptions, TmuxHost, TmuxHosts, client_script,
    process_client_args, ssh_client_command,
};
pub use layout::{
    Cells, Fitted, LayoutPane, TmuxLayout, TmuxLayoutContent, TmuxSplit, fit_layout, layout_panes,
    parse_tmux_layout, to_session_layout,
};
pub use link::{
    Alive, EndingReason, TerminalEnding, TmuxGone, TmuxGoneWhat, TmuxLink, TmuxLinkOptions,
    TmuxTerminal, TmuxTerminalEvent, TmuxTerminalNotice, describe_open_failure,
};
pub use listing::{
    ListedSession, Made, START_KEY_OPTION, SaidVersion, StartSession, TMUX_LIST_FORMAT,
    TMUX_LIST_PROBE_ID, TMUX_MIN_VERSION, TMUX_VERSION_PROBE_ID, TmuxIdParts, TmuxListing,
    TmuxVersion, new_tmux_window, parse_tmux_list, parse_tmux_listing, parse_tmux_version,
    read_tmux, run_tmux_action, split_tmux_id, split_tmux_pane, start_tmux_session, tmux_at_least,
    tmux_id, tmux_list_probe, tmux_reading, tmux_unsupported, tmux_version_probe,
};
pub use probe::{Probe, ProbeResult, ProbeResults, ProbeRun, probe_failure};
pub use window_name::WindowNameFilter;
