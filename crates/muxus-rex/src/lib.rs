//! Rex sessions (`server/src/rex`).
//!
//! [Rex](https://www.superlogical.com/rex/) keeps terminals running on a host and lets
//! clients attach to them. Its server describes its own protocol at `/llms.txt` and
//! `/api/help`; this crate is the part Muxus speaks.
//!
//! Two WebSockets on one address, by default a Unix socket of the user's: `/api/control`
//! carries JSON requests, responses and events ([`RexControl`]), and `/api/data` carries one
//! terminal's output as bytes ([`RexDataStream`]). Input travels as control requests.
//!
//! The crate runs no commands and knows no SSH. A [`RexDial`] hands it streams to a server's
//! address (a Unix socket here, or one behind an SSH connection), and a [`RexRunner`] asks a
//! host's own `rex` where its server listens; `muxus-session` supplies both for a remote
//! host.

pub mod control;
pub mod data_stream;
pub mod hosts;
pub mod names;
pub mod program_status;
pub mod protocol;
pub mod server;
pub mod snapshot;
pub mod stream_filter;
pub mod terminal;
pub mod terminal_attach;
#[cfg(any(test, feature = "testing"))]
pub mod testing;

#[cfg(test)]
mod tests;

pub use control::RexControl;
pub use data_stream::{RexDataEvent, RexDataStream};
pub use hosts::{RexDialOptions, RexHost, RexHostDial, RexHosts};
pub use protocol::{
    RexClientInfo, RexClientReply, RexClientRequest, RexDial, RexError, RexSessionEvent, RexStream,
};
pub use server::{
    REX_STATUS_COMMAND, RexCommand, RexCommandResult, RexRunner, RexServerStatus, local_rex_dial,
};
pub use terminal::{RexColors, RexTerminal, RexTerminalNotice, TerminalEndReason, TerminalEnding};
pub use terminal_attach::{RexAttachError, RexGone, RexGoneWhat, RexTerminalOptions};
