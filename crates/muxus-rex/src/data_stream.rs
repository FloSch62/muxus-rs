//! One terminal's output (`server/src/rex/data-stream.ts`): a data connection opened with a
//! ticket from `data.connect`. Bytes only flow from the server; input goes over control.

use std::time::Duration;

use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use tokio::sync::watch;
use tokio_tungstenite::tungstenite::Message;

use crate::control::{RexSocket, close_parts, just_ended, open_rex_socket};
use crate::protocol::{
    DATA_HELLO, DATA_REJECT, DATA_TOKEN_BYTES, DATA_WELCOME, DATA_WELCOME_BYTES, REX_DATA_PATH,
    REX_DATA_PROTOCOL, RexDial, RexError, RexStreamMessage, data_reject_reason,
};
use crate::snapshot::SnapshotSkipper;
use crate::stream_filter::RexStreamFilter;

/// The server waits five seconds for the hello and answers at once.
const WELCOME_TIMEOUT: Duration = Duration::from_secs(10);
/// Chunks waiting for whoever reads the stream. A reader that falls behind fills them, and
/// the stream is then not read until it catches up: that is what slows the server down.
const EVENT_CAPACITY: usize = 64;

/// What a stream says, in the order the server said it.
#[derive(Debug, Clone, PartialEq)]
pub enum RexDataEvent {
    /// The program's output from the end of the opening snapshot on, the server's messages taken out.
    Output(Vec<u8>),
    Message(RexStreamMessage),
    /// The stream is over: the code and reason the server closed it with, or 1006 when it
    /// just broke. Nothing follows.
    Closed {
        code: u16,
        reason: String,
    },
}

/// One terminal's output stream. Dropping it lets the stream go.
#[derive(Debug)]
pub struct RexDataStream {
    events: async_channel::Receiver<RexDataEvent>,
    live: watch::Receiver<bool>,
    task: tokio::task::JoinHandle<()>,
}

impl RexDataStream {
    pub async fn open(dial: &RexDial, ticket: &str) -> Result<RexDataStream, RexError> {
        let token = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(ticket.trim_end_matches('='))
            .unwrap_or_default();
        if token.len() != DATA_TOKEN_BYTES {
            return Err(RexError::new(
                "The Rex server gave a stream ticket Muxus cannot use.",
                "bad_request",
            ));
        }
        let mut socket = open_rex_socket(dial, REX_DATA_PATH, REX_DATA_PROTOCOL).await?;
        let mut hello = vec![DATA_HELLO];
        hello.extend_from_slice(&token);
        let failed = |message: String| RexError::connection(message);
        socket
            .send(Message::binary(hello))
            .await
            .map_err(|error| failed(format!("The terminal stream failed: {error}")))?;
        let welcome = async {
            loop {
                let data = match socket.next().await {
                    Some(Ok(Message::Binary(data))) => data.to_vec(),
                    Some(Ok(Message::Text(text))) => text.as_str().as_bytes().to_vec(),
                    Some(Ok(Message::Close(frame))) => {
                        let (code, reason) = close_parts(frame.as_ref());
                        return Err(failed(format!(
                            "The Rex server closed the terminal stream ({}).",
                            if reason.is_empty() {
                                code.to_string()
                            } else {
                                reason
                            }
                        )));
                    }
                    Some(Ok(_)) => continue,
                    Some(Err(error)) if !just_ended(&error) => {
                        return Err(failed(format!("The terminal stream failed: {error}")));
                    }
                    Some(Err(_)) | None => {
                        return Err(failed(
                            "The Rex server closed the terminal stream (1006).".into(),
                        ));
                    }
                };
                if data.first() == Some(&DATA_REJECT) {
                    return Err(failed(format!(
                        "The Rex server refused the terminal stream: {}.",
                        data_reject_reason(data.get(1).copied())
                    )));
                }
                if data.first() != Some(&DATA_WELCOME) || data.len() != DATA_WELCOME_BYTES {
                    return Err(failed(
                        "The Rex server opened the terminal stream with something Muxus cannot read."
                            .into(),
                    ));
                }
                // The nonce marks the server's own messages in the stream.
                let mut nonce = [0u8; 8];
                nonce.copy_from_slice(&data[24..32]);
                return Ok(u64::from_le_bytes(nonce));
            }
        };
        let nonce = match tokio::time::timeout(WELCOME_TIMEOUT, welcome).await {
            Err(_) => {
                return Err(failed(
                    "The Rex server did not open the terminal stream.".into(),
                ));
            }
            Ok(nonce) => nonce?,
        };
        let (events_tx, events_rx) = async_channel::bounded(EVENT_CAPACITY);
        let (live_tx, live_rx) = watch::channel(false);
        let task = tokio::spawn(read(socket, nonce, events_tx, live_tx));
        Ok(RexDataStream {
            events: events_rx,
            live: live_rx,
            task,
        })
    }

    /// The next thing the stream says; `None` once it is over and its end has been read.
    pub async fn next(&self) -> Option<RexDataEvent> {
        self.events.recv().await.ok()
    }

    /// Settles once the opening snapshot has gone by, or the stream ended before that.
    pub async fn live(&self) {
        let mut live = self.live.clone();
        let _ = live.wait_for(|passed| *passed).await;
    }

    /// Let the stream go without reporting its end.
    pub fn close(&self) {
        self.task.abort();
        self.events.close();
    }
}

impl Drop for RexDataStream {
    fn drop(&mut self) {
        self.close();
    }
}

async fn read(
    mut socket: RexSocket,
    nonce: u64,
    events: async_channel::Sender<RexDataEvent>,
    live: watch::Sender<bool>,
) {
    let mut snapshot = SnapshotSkipper::new();
    let mut filter = RexStreamFilter::new(nonce);
    let end = loop {
        let data = match socket.next().await {
            Some(Ok(Message::Binary(data))) => data,
            Some(Ok(Message::Close(frame))) => break close_parts(frame.as_ref()),
            Some(Ok(_)) => continue,
            // A stream that just ends has no reason to give; one that fails says so.
            Some(Err(error)) if !just_ended(&error) => {
                break (1006, "the connection failed".to_string());
            }
            Some(Err(_)) | None => break (1006, String::new()),
        };
        let mut rest: &[u8] = &data;
        if !snapshot.done() {
            match snapshot.push(&data) {
                Err(error) => break (1002, error.0),
                Ok(after) => {
                    if snapshot.done() {
                        let _ = live.send(true);
                    }
                    match after {
                        Some(after) => rest = after,
                        None => continue,
                    }
                }
            }
        }
        let mut messages = Vec::new();
        let output = filter.push(rest, &mut |message| messages.push(message));
        for message in messages {
            if events.send(RexDataEvent::Message(message)).await.is_err() {
                return;
            }
        }
        if !output.is_empty() && events.send(RexDataEvent::Output(output)).await.is_err() {
            return;
        }
    };
    let _ = live.send(true);
    let _ = events
        .send(RexDataEvent::Closed {
            code: end.0,
            reason: end.1,
        })
        .await;
}
