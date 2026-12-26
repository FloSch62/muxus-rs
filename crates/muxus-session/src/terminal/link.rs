//! The session's side of a transport's byte stream: ordered, non-blocking input with drain
//! tracking, and the transport's events.

use std::future::Future;
use std::sync::Mutex;

use muxus_core::stream::{
    BreakOutcome, TerminalSize, TransportChannels, TransportEvent, TransportFeedback,
    TransportInput,
};

/// Input to one transport. Writes never block: they queue in order and a pump feeds the
/// transport's bounded input. Each `Data` write is numbered, so a paced paste can wait until
/// that write has left (`drain()` in the TypeScript transports).
pub(crate) struct TransportLink {
    queue: async_channel::Sender<TransportInput>,
    /// `Data` messages queued so far; the lock keeps numbering and queue order the same.
    sent: Mutex<u64>,
    pub feedback: TransportFeedback,
}

impl TransportLink {
    /// Takes over a transport's channels; returns the link and the transport's events.
    pub fn new(
        channels: TransportChannels,
    ) -> (
        std::sync::Arc<Self>,
        async_channel::Receiver<TransportEvent>,
    ) {
        let TransportChannels {
            input,
            events,
            feedback,
        } = channels;
        let (queue_tx, queue_rx) = async_channel::unbounded::<TransportInput>();
        tokio::spawn(async move {
            while let Ok(message) = queue_rx.recv().await {
                let close = matches!(message, TransportInput::Close);
                if input.send(message).await.is_err() || close {
                    break;
                }
            }
            input.close();
        });
        (
            std::sync::Arc::new(Self {
                queue: queue_tx,
                sent: Mutex::new(0),
                feedback,
            }),
            events,
        )
    }

    /// Queue terminal input; returns its number (0 when the session is over).
    pub fn write(&self, data: Vec<u8>) -> u64 {
        let mut sent = self
            .sent
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if self.queue.try_send(TransportInput::Data(data)).is_err() {
            return 0;
        }
        *sent += 1;
        *sent
    }

    /// Queue terminal input; the future settles once it has left for the remote end.
    pub fn write_drained(
        &self,
        data: Vec<u8>,
    ) -> impl Future<Output = Result<(), String>> + Send + 'static {
        let number = self.write(data);
        let wait = self.feedback.until_written(number);
        async move {
            if number == 0 {
                return Err("the session is closed".to_string());
            }
            wait.await;
            Ok(())
        }
    }

    pub fn resize(&self, cols: u32, rows: u32) {
        let clamp = |value: u32| u16::try_from(value).unwrap_or(u16::MAX);
        let _ = self.queue.try_send(TransportInput::Resize(TerminalSize {
            cols: clamp(cols),
            rows: clamp(rows),
            pixel_width: 0,
            pixel_height: 0,
        }));
    }

    pub fn send_break(&self, duration_ms: u32) {
        let _ = self.queue.try_send(TransportInput::Break { duration_ms });
    }

    /// End the transport from this side.
    pub fn close(&self) {
        let _ = self.queue.try_send(TransportInput::Close);
        self.queue.close();
    }
}

/// The `break-result` answer for an outcome (`answerBreak`).
pub(crate) fn break_result(outcome: Option<BreakOutcome>) -> (bool, Option<String>) {
    match outcome {
        Some(BreakOutcome::Sent) => (true, None),
        Some(BreakOutcome::Failed(reason)) => {
            (false, Some(format!("Could not send BREAK: {reason}")))
        }
        Some(BreakOutcome::Declined(message)) => (false, Some(message)),
        None => (
            false,
            Some("Could not send BREAK: the connection is closed".to_string()),
        ),
    }
}

/// The most output that goes on as one piece.
const GATHERED_BYTES: usize = 64 * 1024;

/// A transport's events with the output that is ready taken together. A flood from a pty
/// arrives a hundred or so bytes at a time, and recording and handing on every piece by itself
/// costs more than its bytes. Nothing waits for more: only what the transport has already
/// handed over is gathered, so a key's echo is as early as it was.
pub(crate) struct TransportOutput {
    events: async_channel::Receiver<TransportEvent>,
    /// The event that ended the last gathering.
    held: Option<TransportEvent>,
}

impl TransportOutput {
    pub fn new(events: async_channel::Receiver<TransportEvent>) -> Self {
        Self { events, held: None }
    }

    /// The next event, or none once the transport is gone.
    pub async fn next(&mut self) -> Option<TransportEvent> {
        let event = match self.held.take() {
            Some(event) => event,
            None => self.events.recv().await.ok()?,
        };
        let TransportEvent::Data(mut data) = event else {
            return Some(event);
        };
        while data.len() < GATHERED_BYTES {
            match self.events.try_recv() {
                Ok(TransportEvent::Data(more)) if data.len() + more.len() <= GATHERED_BYTES => {
                    data.extend_from_slice(&more);
                }
                Ok(event) => {
                    self.held = Some(event);
                    break;
                }
                Err(_) => break,
            }
        }
        Some(TransportEvent::Data(data))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn output_that_is_ready_goes_on_together_and_in_order() {
        let (sender, receiver) = async_channel::unbounded();
        let mut output = TransportOutput::new(receiver);
        for piece in ["one\r\n", "two\r\n", "three\r\n"] {
            sender
                .try_send(TransportEvent::Data(piece.as_bytes().to_vec()))
                .unwrap();
        }
        let exit = TransportEvent::Exit {
            code: Some(0),
            signal: None,
        };
        sender.try_send(exit.clone()).unwrap();
        assert_eq!(
            output.next().await,
            Some(TransportEvent::Data(b"one\r\ntwo\r\nthree\r\n".to_vec()))
        );
        assert_eq!(output.next().await, Some(exit));

        // A piece that would make more than 64 KiB starts the next one.
        sender
            .try_send(TransportEvent::Data(vec![b'a'; GATHERED_BYTES - 1]))
            .unwrap();
        sender
            .try_send(TransportEvent::Data(b"bc".to_vec()))
            .unwrap();
        sender
            .try_send(TransportEvent::Data(b"d".to_vec()))
            .unwrap();
        drop(sender);
        assert_eq!(
            output.next().await,
            Some(TransportEvent::Data(vec![b'a'; GATHERED_BYTES - 1]))
        );
        assert_eq!(
            output.next().await,
            Some(TransportEvent::Data(b"bcd".to_vec()))
        );
        assert_eq!(output.next().await, None);
    }
}
