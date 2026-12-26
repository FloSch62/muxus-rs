//! One control connection to a Rex server (`server/src/rex/control.ts`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use muxus_core::js;
use serde_json::{Map, Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, WebSocketConfig};
use tokio_tungstenite::tungstenite::{self, Message};

use crate::protocol::{
    REX_API_REVISION, REX_CONTROL_PATH, REX_CONTROL_PROTOCOL, REX_TERMINAL, RexClientInfo,
    RexClientReply, RexClientRequest, RexClientRequestKind, RexDial, RexError, RexSessionEvent,
    RexStream, RexWelcome,
};

/// The server waits five seconds for the hello; the welcome follows at once.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
/// The server's own limit for one control message.
const MAX_MESSAGE_BYTES: usize = 1024 * 1024;

pub(crate) type RexSocket = WebSocketStream<RexStream>;

fn platform_name() -> &'static str {
    // Node's names, but for Windows and macOS: `windows`, `macos`, `linux` …
    std::env::consts::OS
}

/// The code and reason a socket closed with; 1006 when it just broke.
pub(crate) fn close_parts(frame: Option<&CloseFrame>) -> (u16, String) {
    match frame {
        Some(frame) => (u16::from(frame.code), frame.reason.to_string()),
        None => (1005, String::new()),
    }
}

/// The other side went away without a closing word, which is the socket closing with 1006
/// and not an error of its own.
pub(crate) fn just_ended(error: &tungstenite::Error) -> bool {
    matches!(
        error,
        tungstenite::Error::ConnectionClosed
            | tungstenite::Error::AlreadyClosed
            | tungstenite::Error::Protocol(
                tungstenite::error::ProtocolError::ResetWithoutClosingHandshake,
            )
    )
}

/// Open a WebSocket to a Rex server over a stream that already reaches it. Any host name
/// does: the address is the socket, not the URL.
pub(crate) async fn open_rex_socket(
    dial: &RexDial,
    path: &str,
    protocol: &str,
) -> Result<RexSocket, RexError> {
    let stream = dial().await?;
    let mut request = format!("ws://rex{path}")
        .into_client_request()
        .map_err(RexError::unreachable)?;
    request.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        HeaderValue::from_str(protocol).map_err(RexError::unreachable)?,
    );
    let config = WebSocketConfig::default()
        .max_message_size(Some(16 * MAX_MESSAGE_BYTES))
        .max_frame_size(Some(16 * MAX_MESSAGE_BYTES));
    let handshake = tokio_tungstenite::client_async_with_config(request, stream, Some(config));
    let (socket, response) = match tokio::time::timeout(HANDSHAKE_TIMEOUT, handshake).await {
        Err(_) => return Err(RexError::unreachable("it did not answer")),
        Ok(Err(tungstenite::Error::Http(response))) => {
            return Err(RexError::unreachable(format!(
                "it answered with HTTP {}",
                response.status().as_u16()
            )));
        }
        Ok(Err(tungstenite::Error::Protocol(
            tungstenite::error::ProtocolError::SecWebSocketSubProtocolError(_),
        ))) => {
            return Err(RexError::unreachable(format!(
                "it does not speak {protocol}"
            )));
        }
        Ok(Err(error)) => return Err(RexError::unreachable(error)),
        Ok(Ok(opened)) => opened,
    };
    let spoken = response
        .headers()
        .get("Sec-WebSocket-Protocol")
        .and_then(|value| value.to_str().ok());
    if spoken != Some(protocol) {
        return Err(RexError::unreachable(format!(
            "it does not speak {protocol}"
        )));
    }
    Ok(socket)
}

type EventListener = Arc<dyn Fn(&RexSessionEvent) + Send + Sync>;
type CloseListener = Box<dyn FnOnce(&str) + Send>;
type RequestHandler = Arc<dyn Fn(&RexClientRequest) -> bool + Send + Sync>;

#[derive(Default)]
struct State {
    pending: HashMap<String, oneshot::Sender<Result<Value, RexError>>>,
    event_listeners: Vec<EventListener>,
    close_listeners: Vec<CloseListener>,
    request_handler: Option<RequestHandler>,
    next_id: u64,
    closed_reason: Option<String>,
}

enum Outgoing {
    Text(String),
    Close,
}

struct Shared {
    welcome: RexWelcome,
    outgoing: mpsc::UnboundedSender<Outgoing>,
    state: Mutex<State>,
    runtime: tokio::runtime::Handle,
}

/// Closes the connection when the last handle to it is gone.
struct Guard(Arc<Shared>);

impl Drop for Guard {
    fn drop(&mut self) {
        self.0.ended("closed");
    }
}

/// One control connection: requests in, responses and events out. Requests may be sent side
/// by side; each response names the request it answers.
///
/// Listeners run on the connection's own task, in the order the server spoke: they must not
/// block, and must not hold a [`RexControl`] themselves (the connection closes when its last
/// handle is dropped).
#[derive(Clone)]
pub struct RexControl {
    shared: Arc<Shared>,
    _guard: Arc<Guard>,
}

impl std::fmt::Debug for RexControl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RexControl")
            .field("revision", &self.revision())
            .field("closed", &self.closed())
            .finish()
    }
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn ended(&self, reason: &str) {
        let (pending, listeners) = {
            let mut state = self.state();
            if state.closed_reason.is_some() {
                return;
            }
            state.closed_reason = Some(reason.to_string());
            state.event_listeners.clear();
            state.request_handler = None;
            (
                std::mem::take(&mut state.pending),
                std::mem::take(&mut state.close_listeners),
            )
        };
        for (_, waiting) in pending {
            let _ = waiting.send(Err(RexError::connection(reason)));
        }
        let _ = self.outgoing.send(Outgoing::Close);
        for listener in listeners {
            listener(reason);
        }
    }

    async fn request(
        self: &Arc<Self>,
        method: &str,
        payload: Option<Value>,
        timeout: Duration,
    ) -> Result<Value, RexError> {
        let mut message = Map::new();
        message.insert("type".into(), json!("request"));
        let (id, answer) = {
            let mut state = self.state();
            if let Some(reason) = &state.closed_reason {
                return Err(RexError::connection(reason.clone()));
            }
            state.next_id += 1;
            let id = state.next_id.to_string();
            message.insert("id".into(), json!(id));
            message.insert("method".into(), json!(method));
            if let Some(payload) = payload {
                message.insert("payload".into(), payload);
            }
            let text = Value::Object(message).to_string();
            if text.len() > MAX_MESSAGE_BYTES {
                return Err(RexError::new(
                    "The request is larger than the Rex server accepts.",
                    "too_large",
                ));
            }
            let (tx, rx) = oneshot::channel();
            state.pending.insert(id.clone(), tx);
            let _ = self.outgoing.send(Outgoing::Text(text));
            (id, rx)
        };
        match tokio::time::timeout(timeout, answer).await {
            Err(_) => {
                self.state().pending.remove(&id);
                Err(RexError::new(
                    format!("The Rex server did not answer {method} in time."),
                    "timeout",
                ))
            }
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(RexError::connection(
                self.state()
                    .closed_reason
                    .clone()
                    .unwrap_or_else(|| "closed".into()),
            )),
        }
    }

    fn reply(self: &Arc<Self>, call_id: &str, outcome: RexClientReply) {
        if self.state().closed_reason.is_some() {
            return;
        }
        let payload = match outcome {
            RexClientReply::Result(result) => json!({ "call_id": call_id, "result": result }),
            RexClientReply::Error { code, message } => {
                json!({ "call_id": call_id, "error": { "code": code, "message": message } })
            }
        };
        let shared = self.clone();
        self.runtime.spawn(async move {
            let _ = shared
                .request("client.reply", Some(payload), REQUEST_TIMEOUT)
                .await;
        });
    }

    fn receive(self: &Arc<Self>, text: &str) {
        let Ok(message) = serde_json::from_str::<Value>(text) else {
            return;
        };
        let kind = message.get("type").and_then(Value::as_str);
        if kind == Some("response")
            && let Some(id) = message.get("id").and_then(Value::as_str)
        {
            let Some(waiting) = self.state().pending.remove(id) else {
                return;
            };
            let result = match message.get("error").filter(|error| !error.is_null()) {
                Some(error) => {
                    let code = error.get("code").and_then(Value::as_str).unwrap_or("");
                    let said = error
                        .get("message")
                        .and_then(Value::as_str)
                        .filter(|said| !said.is_empty())
                        .unwrap_or(code);
                    Err(RexError::new(said, code))
                }
                None => Ok(message
                    .get("payload")
                    .filter(|payload| !payload.is_null())
                    .cloned()
                    .unwrap_or_else(|| json!({}))),
            };
            let _ = waiting.send(result);
            return;
        }
        if kind != Some("event") {
            return;
        }
        // Kinds of message and of event this client does not know are skipped.
        let Some(envelope) = message.get("payload") else {
            return;
        };
        let envelope_type = envelope.get("type").and_then(Value::as_str);
        // The events that ask this client for something, and what each asks for.
        let asked = match envelope_type {
            Some("client_perform_requested") => Some(RexClientRequestKind::Perform),
            Some("client_call_requested") => Some(RexClientRequestKind::Call),
            Some("client_prompt_requested") => Some(RexClientRequestKind::Prompt),
            _ => None,
        };
        let payload = envelope.get("payload");
        if let Some(kind) = asked {
            self.asked(kind, payload.and_then(Value::as_object));
            return;
        }
        if envelope_type != Some("session_event") {
            return;
        }
        let session_id = payload
            .and_then(|payload| payload.get("session_id"))
            .and_then(Value::as_str);
        let event = payload.and_then(|payload| payload.get("event"));
        let event_type = event
            .and_then(|event| event.get("type"))
            .and_then(Value::as_str);
        let (Some(session_id), Some(event_type)) = (session_id, event_type) else {
            return;
        };
        let unwrapped = RexSessionEvent {
            session_id: session_id.to_string(),
            event_type: event_type.to_string(),
            payload: event
                .and_then(|event| event.get("payload"))
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default(),
        };
        let listeners = self.state().event_listeners.clone();
        for listener in listeners {
            listener(&unwrapped);
        }
    }

    fn asked(self: &Arc<Self>, kind: RexClientRequestKind, payload: Option<&Map<String, Value>>) {
        let text = |key: &str| {
            payload
                .and_then(|payload| payload.get(key))
                .and_then(Value::as_str)
                .map(str::to_string)
        };
        let Some(call_id) = text("call_id") else {
            return;
        };
        let request = RexClientRequest {
            kind,
            call_id: call_id.clone(),
            action: text("action"),
            args: payload
                .and_then(|payload| payload.get("args"))
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default(),
            session_id: text("session_id"),
            block_id: text("block_id"),
        };
        let handler = self.state().request_handler.clone();
        if handler.is_some_and(|handler| handler(&request)) {
            return;
        }
        self.reply(
            &call_id,
            RexClientReply::Error {
                code: "not_supported".into(),
                message: if kind == RexClientRequestKind::Prompt {
                    "Muxus does not show this question.".into()
                } else {
                    format!(
                        "Muxus does not perform {}.",
                        request.action.as_deref().unwrap_or("this action")
                    )
                },
            },
        );
    }
}

/// Reads what the server says and writes what this client asks, until either side ends it.
async fn run_socket(
    shared: Arc<Shared>,
    socket: RexSocket,
    mut outgoing: mpsc::UnboundedReceiver<Outgoing>,
) {
    let (mut sink, mut stream) = socket.split();
    loop {
        tokio::select! {
            out = outgoing.recv() => match out {
                Some(Outgoing::Text(text)) => {
                    if let Err(error) = sink.send(Message::text(text)).await {
                        shared.ended(&error.to_string());
                        break;
                    }
                }
                Some(Outgoing::Close) | None => {
                    let _ = sink
                        .send(Message::Close(Some(CloseFrame {
                            code: CloseCode::Normal,
                            reason: "".into(),
                        })))
                        .await;
                    break;
                }
            },
            message = stream.next() => match message {
                Some(Ok(Message::Text(text))) => shared.receive(text.as_str()),
                Some(Ok(Message::Close(frame))) => {
                    let (code, text) = close_parts(frame.as_ref());
                    shared.ended(&if text.is_empty() {
                        format!("The connection to the Rex server closed ({code}).")
                    } else {
                        format!("The Rex server closed the connection: {text}.")
                    });
                    break;
                }
                Some(Ok(_)) => {}
                Some(Err(
                    tungstenite::Error::ConnectionClosed
                    | tungstenite::Error::AlreadyClosed
                    | tungstenite::Error::Io(_)
                    | tungstenite::Error::Protocol(
                        tungstenite::error::ProtocolError::ResetWithoutClosingHandshake,
                    ),
                ))
                | None => {
                    shared.ended("The connection to the Rex server closed (1006).");
                    break;
                }
                Some(Err(error)) => {
                    shared.ended(&error.to_string());
                    break;
                }
            },
        }
    }
    shared.ended("closed");
}

impl RexControl {
    /// Connect and introduce this client. Fails when the server speaks no revision this client does.
    pub async fn open(dial: &RexDial, client: &RexClientInfo) -> Result<RexControl, RexError> {
        let mut socket = open_rex_socket(dial, REX_CONTROL_PATH, REX_CONTROL_PROTOCOL).await?;
        // The hello stays well under the 512 bytes the server reads it into.
        let mut about = Map::new();
        about.insert("kind".into(), json!("app"));
        about.insert("platform".into(), json!(platform_name()));
        about.insert("name".into(), json!(js::utf16_prefix(&client.name, 40)));
        about.insert(
            "version".into(),
            json!(js::utf16_prefix(&client.version, 40)),
        );
        if let Some(label) = client.label.as_deref().filter(|label| !label.is_empty()) {
            about.insert("label".into(), json!(js::utf16_prefix(label, 80)));
        }
        let hello = json!({ "type": "hello", "api_revision": REX_API_REVISION, "client": about });
        let failed = |error: tungstenite::Error| {
            RexError::connection(format!("The connection to the Rex server failed: {error}"))
        };
        socket
            .send(Message::text(hello.to_string()))
            .await
            .map_err(failed)?;
        let greeting = async {
            loop {
                let data = match socket.next().await {
                    Some(Ok(Message::Text(text))) => text.as_str().as_bytes().to_vec(),
                    Some(Ok(Message::Binary(data))) => data.to_vec(),
                    Some(Ok(Message::Close(frame))) => {
                        let (code, text) = close_parts(frame.as_ref());
                        return Err(RexError::connection(
                            if text.to_lowercase().contains("no common api revision") {
                                "This Rex server speaks no version of its protocol that Muxus knows. Update Rex or Muxus.".to_string()
                            } else if text.is_empty() {
                                format!("The Rex server closed the connection ({code}).")
                            } else {
                                format!("The Rex server closed the connection: {text}.")
                            },
                        ));
                    }
                    Some(Ok(_)) => continue,
                    Some(Err(error)) if !just_ended(&error) => return Err(failed(error)),
                    Some(Err(_)) | None => {
                        return Err(RexError::connection(
                            "The Rex server closed the connection (1006).",
                        ));
                    }
                };
                let message = serde_json::from_slice::<Value>(&data).ok();
                if message
                    .as_ref()
                    .and_then(|message| message.get("type"))
                    .and_then(Value::as_str)
                    != Some("welcome")
                {
                    return Err(RexError::connection(
                        "The Rex server answered the greeting with something else.",
                    ));
                }
                let welcome = message
                    .and_then(|message| serde_json::from_value::<RexWelcome>(message).ok())
                    .unwrap_or_default();
                return Ok(welcome);
            }
        };
        let welcome = match tokio::time::timeout(HANDSHAKE_TIMEOUT, greeting).await {
            Err(_) => {
                return Err(RexError::connection(
                    "The Rex server did not answer the greeting.",
                ));
            }
            Ok(welcome) => welcome?,
        };
        let (outgoing_tx, outgoing_rx) = mpsc::unbounded_channel();
        let shared = Arc::new(Shared {
            welcome,
            outgoing: outgoing_tx,
            state: Mutex::new(State::default()),
            runtime: tokio::runtime::Handle::current(),
        });
        tokio::spawn(run_socket(shared.clone(), socket, outgoing_rx));
        Ok(RexControl {
            _guard: Arc::new(Guard(shared.clone())),
            shared,
        })
    }

    /// The revision of the API both sides agreed on.
    pub fn revision(&self) -> u32 {
        self.shared.welcome.api_revision.unwrap_or(0)
    }

    pub fn closed(&self) -> bool {
        self.shared.state().closed_reason.is_some()
    }

    /// Ask the server for something. The answer is the response's payload, an empty object
    /// when it has none.
    pub async fn request(&self, method: &str, payload: Option<Value>) -> Result<Value, RexError> {
        self.shared.request(method, payload, REQUEST_TIMEOUT).await
    }

    pub async fn request_within(
        &self,
        method: &str,
        payload: Option<Value>,
        timeout: Duration,
    ) -> Result<Value, RexError> {
        self.shared.request(method, payload, timeout).await
    }

    /// Call a method of one terminal, such as `write` or `format`.
    pub async fn terminal(
        &self,
        session_id: &str,
        block_id: &str,
        method: &str,
        args: Value,
    ) -> Result<Value, RexError> {
        self.terminal_within(session_id, block_id, method, args, REQUEST_TIMEOUT)
            .await
    }

    pub async fn terminal_within(
        &self,
        session_id: &str,
        block_id: &str,
        method: &str,
        args: Value,
        timeout: Duration,
    ) -> Result<Value, RexError> {
        self.shared
            .request(
                &format!("{REX_TERMINAL}.{method}"),
                Some(json!({ "session_id": session_id, "block_id": block_id, "args": args })),
                timeout,
            )
            .await
    }

    /// Events of the sessions this connection attached to.
    pub fn on_event(&self, listener: impl Fn(&RexSessionEvent) + Send + Sync + 'static) {
        let mut state = self.shared.state();
        if state.closed_reason.is_none() {
            state.event_listeners.push(Arc::new(listener));
        }
    }

    /// Take the requests the server passes on to this client. The handler says whether it
    /// will answer one with [`RexControl::reply`]. Every request waits for an answer, and
    /// whoever asked waits with it, so one the handler leaves, or that arrives while there
    /// is none, is answered here: not supported.
    pub fn on_client_request(
        &self,
        handler: impl Fn(&RexClientRequest) -> bool + Send + Sync + 'static,
    ) {
        let mut state = self.shared.state();
        if state.closed_reason.is_none() {
            state.request_handler = Some(Arc::new(handler));
        }
    }

    /// Answer a request the server passed on.
    pub fn reply(&self, call_id: &str, outcome: RexClientReply) {
        self.shared.reply(call_id, outcome);
    }

    /// Called once when the connection is gone, whoever closed it.
    pub fn on_close(&self, listener: impl FnOnce(&str) + Send + 'static) {
        let reason = {
            let mut state = self.shared.state();
            match &state.closed_reason {
                Some(reason) => reason.clone(),
                None => {
                    state.close_listeners.push(Box::new(listener));
                    return;
                }
            }
        };
        self.shared.runtime.spawn(async move { listener(&reason) });
    }

    pub fn close(&self) {
        self.shared.ended("closed");
    }
}
