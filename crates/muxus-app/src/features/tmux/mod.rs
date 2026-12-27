//! What a window says of the sessions a host keeps, and what is remembered of such a host:
//! the names in the lists and on the tabs, and the record of a host between runs (the tmux
//! half of `client/src/rex-session-info.ts` and `state/rex-hosts.ts`).
//!
//! Opening a session into tabs, what the rows and tabs ask of a server, and the questions
//! are `features::rex`'s, for tmux as for Rex: upstream has one set of rules for both, each
//! session saying which server keeps it.
//!
//! - [`names`]: what sessions, windows and panes are called in lists and on tabs.
//! - [`records`]: what is remembered of a host between runs (`muxus-rex-hosts`), so its
//!   sessions are listed at startup without connecting, and the opt-in to watch them.

pub mod names;
pub mod records;

#[cfg(test)]
mod tests;
