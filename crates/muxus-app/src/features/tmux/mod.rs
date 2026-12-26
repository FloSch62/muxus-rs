//! tmux sessions as a window shows them: the logic behind the session rows of a host, the
//! tabs attached to panes, and what the rows and tabs ask of a host's tmux (the tmux half of
//! `client/src/rex-sessions.ts`, `rex-tabs.ts`, `rex-actions.ts`, `rex-session-info.ts` and
//! `state/rex-hosts.ts`), and the three questions asked in dialogs.
//!
//! Upstream has one set of rules for Rex and tmux, each session saying which server keeps
//! it. Here each server has its own types (`muxus_core::tmux`), so this module holds the
//! rules as they apply to tmux.
//!
//! - [`names`]: what sessions, windows and panes are called in lists and on tabs.
//! - [`records`]: what is remembered of a host between runs (`muxus-rex-hosts`), so its
//!   sessions are listed at startup without connecting, and the opt-in to watch them.
//! - [`plan`]: how a session opens into tabs and splits, over a [`plan::TmuxCanvas`] the
//!   window implements.
//! - [`actions`]: new session, new terminal, split, rename, end, and looking for sessions.
//! - [`dialogs`]: **New tmux session…**, **Rename…** and **End session…**.
//! - [`pinned_size`]: when a pane drawn at tmux's size says so.

pub mod actions;
pub mod dialogs;
pub mod names;
pub mod pinned_size;
pub mod plan;
pub mod records;

#[cfg(test)]
mod tests;
