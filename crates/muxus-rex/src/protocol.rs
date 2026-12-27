//! The part of the Rex protocol Muxus speaks (`server/src/rex/protocol.ts`).

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use serde::Deserialize;
use serde_json::{Map, Value};
use tokio::io::{AsyncRead, AsyncWrite};

pub const REX_CONTROL_PATH: &str = "/api/control";
pub const REX_DATA_PATH: &str = "/api/data";
pub const REX_CONTROL_PROTOCOL: &str = "rex.control.v1";
pub const REX_DATA_PROTOCOL: &str = "rex.data.terminal.v1";
/// The revision of the control API this client was written for. The server picks the newest both speak.
pub const REX_API_REVISION: u32 = 37;

/// The creator of terminal blocks; its methods are called as `<creator>.<method>`.
pub const REX_TERMINAL: &str = "com.superlogical.terminal";
/// A terminal that runs the user's shell.
pub const REX_SHELL_FLAVOR: &str = "com.superlogical.terminal.shell";

/// A byte stream to a Rex server's address.
pub trait RexIo: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> RexIo for T {}
pub type RexStream = Box<dyn RexIo>;

pub type RexDialFuture = Pin<Box<dyn Future<Output = Result<RexStream, RexError>> + Send>>;
/// Opens a new byte stream to the server's address: a Unix socket here, or one behind an SSH
/// connection. A dial that fails says so as a [`RexError`] of the code `connection`
/// ([`RexError::unreachable`] for a failure that is not the server's answer).
pub type RexDial = Arc<dyn Fn() -> RexDialFuture + Send + Sync>;

/// How this client names itself to the server, which lists its clients to the others.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RexClientInfo {
    pub name: String,
    pub version: String,
    /// Shown beside the name, such as the computer Muxus runs on.
    pub label: Option<String>,
}

/// The server refused a request, or the connection to it failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct RexError {
    pub message: String,
    /// The server's own code, such as `session_not_found`; `connection` when the link itself failed.
    pub code: String,
}

impl RexError {
    pub fn new(message: impl Into<String>, code: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            code: code.into(),
        }
    }

    /// The link itself failed.
    pub fn connection(message: impl Into<String>) -> Self {
        Self::new(message, "connection")
    }

    /// However the way there failed, it is the link and not the server's answer.
    pub fn unreachable(reason: impl std::fmt::Display) -> Self {
        Self::connection(format!("Could not reach the Rex server: {reason}"))
    }

    /// Whether the error carries one of `codes` (`isRexError(error, ...codes)`).
    pub fn is(&self, codes: &[&str]) -> bool {
        codes.contains(&self.code.as_str())
    }

    pub fn is_connection(&self) -> bool {
        self.code == "connection"
    }
}

/// What the server answers a hello with.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct RexWelcome {
    pub api_revision: Option<u32>,
    pub api_server_revision: Option<u32>,
}

/// One event of a session, unwrapped from its envelope.
#[derive(Debug, Clone, PartialEq)]
pub struct RexSessionEvent {
    pub session_id: String,
    /// `block_event`, `block_created`, `block_closed`, `session_view_changed` …
    pub event_type: String,
    pub payload: Map<String, Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RexClientRequestKind {
    Perform,
    Call,
    Prompt,
}

/// Something the server asks this client to do and waits for: one of the client's own
/// actions, for another client's request (`rex open` asks for `client.url.open`), a call on
/// another server, or a question to the person.
#[derive(Debug, Clone, PartialEq)]
pub struct RexClientRequest {
    pub kind: RexClientRequestKind,
    /// Names the request in the answer.
    pub call_id: String,
    /// The action to perform, such as `client.url.open`.
    pub action: Option<String>,
    pub args: Map<String, Value>,
    /// The session and the terminal the action is about, as whoever asked named them.
    pub session_id: Option<String>,
    pub block_id: Option<String>,
}

/// How a request the server passed on ended: what the action gave back, or why it was not done.
#[derive(Debug, Clone, PartialEq)]
pub enum RexClientReply {
    Result(Value),
    Error { code: String, message: String },
}

/// The action behind `rex open`: open a link on the computer the client runs on.
pub const REX_OPEN_URL_ACTION: &str = "client.url.open";

// --- session.view -----------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct RexViewBlock {
    pub block_id: String,
    pub label: Option<String>,
    pub creator_name: Option<String>,
    pub flavor: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct RexViewSplit {
    pub direction: Option<String>,
    pub ratio: Option<f64>,
    pub before: Option<Box<RexViewLayout>>,
    pub after: Option<Box<RexViewLayout>>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct RexViewLayout {
    pub block_id: Option<String>,
    pub split: Option<RexViewSplit>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct RexViewLayer {
    pub kind: Option<String>,
    pub layout: Option<RexViewLayout>,
    pub blocks: Option<Vec<RexViewBlock>>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct RexViewWindow {
    pub window_id: String,
    pub label: Option<String>,
    pub focused_block_id: Option<String>,
    pub layers: Option<Vec<RexViewLayer>>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct RexView {
    pub session_id: String,
    pub label: Option<String>,
    pub active_window_id: Option<String>,
    pub windows: Option<Vec<RexViewWindow>>,
}

impl RexView {
    pub fn windows(&self) -> &[RexViewWindow] {
        self.windows.as_deref().unwrap_or_default()
    }
}

impl RexViewWindow {
    pub fn layers(&self) -> &[RexViewLayer] {
        self.layers.as_deref().unwrap_or_default()
    }
}

impl RexViewLayer {
    pub fn blocks(&self) -> &[RexViewBlock] {
        self.blocks.as_deref().unwrap_or_default()
    }
}

impl RexViewBlock {
    /// Blocks of other kinds are not terminals Muxus can show.
    pub fn is_terminal(&self) -> bool {
        self.creator_name
            .as_deref()
            .is_none_or(|creator| creator == REX_TERMINAL)
    }
}

/// Every terminal of a view, window by window.
pub fn view_terminals(view: &RexView) -> Vec<(&RexViewWindow, &RexViewBlock)> {
    let mut found = Vec::new();
    for window in view.windows() {
        for layer in window.layers() {
            for block in layer.blocks() {
                if block.is_terminal() {
                    found.push((window, block));
                }
            }
        }
    }
    found
}

// --- /api/data --------------------------------------------------------------

pub const DATA_HELLO: u8 = 0x01;
pub const DATA_WELCOME: u8 = 0x81;
pub const DATA_REJECT: u8 = 0x82;
/// A ticket and a reconnect token are both this long.
pub const DATA_TOKEN_BYTES: usize = 16;
pub const DATA_WELCOME_BYTES: usize = 32;
/// The server closes a data connection with this code when its terminal was closed.
pub const DATA_CLOSE_BLOCK_CLOSED: u16 = 4000;

pub fn data_reject_reason(code: Option<u8>) -> String {
    let known = match code {
        Some(0x01) => "the ticket was unknown or had expired",
        Some(0x02) => "the stream is already connected",
        Some(0x03) => "the terminal has no output stream",
        Some(0x04) => "the server has too many streams open",
        Some(0x05) => "the server could not read the request",
        Some(0x06) => "the server failed",
        Some(0x07) => "the server speaks another stream protocol",
        _ => "",
    };
    if !known.is_empty() {
        return known.to_string();
    }
    match code {
        Some(code) => format!("reason {code}"),
        None => "reason unknown".into(),
    }
}

/// A message the server puts into a terminal's output for its clients, apart from the
/// program's own output: an object with a `type`, such as `resize` (`cols`, `rows`, `owner`)
/// or `child_exited` (`exit_code`).
pub type RexStreamMessage = Map<String, Value>;
