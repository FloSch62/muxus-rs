//! Rex sessions in the app: the rules of what a session, a window and a terminal are called,
//! the hosts and sessions that are remembered between runs, what opening one puts on the
//! tabs, which links a program may ask to open, and which of the terminal's own answers a
//! kept tab holds back.
//!
//! Nothing here draws: these are the rules the sidebar, the menus and the terminal view ask.

pub mod hosts;
pub mod info;

#[cfg(test)]
mod tests;
