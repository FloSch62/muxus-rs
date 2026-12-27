//! Takes the server's own messages out of a terminal's output
//! (`server/src/rex/stream-filter.ts`).

use serde_json::Value;

use crate::protocol::RexStreamMessage;

const ESC: u8 = 0x1b;
const BACKSLASH: u8 = 0x5c;
/// A message is a size, a theme or an exit code: far smaller than this.
const MAX_MESSAGE_BYTES: usize = 256 * 1024;

/// The server's messages travel between the program's bytes as
/// `ESC _ rex1;<nonce>;<json> ESC \`, where the nonce is a number only this connection was
/// told, so a program cannot forge one. Everything else, other application commands
/// included, passes through untouched, however the stream is cut into chunks.
#[derive(Debug)]
pub struct RexStreamFilter {
    prefix: Vec<u8>,
    /// Bytes that may be the start of a message: an ESC, or part of the prefix.
    held: Option<Vec<u8>>,
    /// The JSON of a message whose end has not arrived yet.
    body: Option<Vec<u8>>,
}

fn find_esc(data: &[u8], from: usize) -> Option<usize> {
    data[from..]
        .iter()
        .position(|&byte| byte == ESC)
        .map(|at| from + at)
}

impl RexStreamFilter {
    pub fn new(nonce: u64) -> Self {
        Self {
            prefix: format!("\x1b_rex1;{nonce};").into_bytes(),
            held: None,
            body: None,
        }
    }

    /// The program's output in `chunk`. Messages found on the way are reported before it returns.
    pub fn push(&mut self, chunk: &[u8], on_message: &mut dyn FnMut(RexStreamMessage)) -> Vec<u8> {
        let joined;
        let data: &[u8] = match self.held.take() {
            Some(mut held) => {
                held.extend_from_slice(chunk);
                joined = held;
                &joined
            }
            None => chunk,
        };
        let mut output = Vec::with_capacity(data.len());
        // Start of the program's bytes that are not in `output` yet.
        let mut from = 0;
        let mut offset = 0;
        while offset < data.len() {
            if self.body.is_some() {
                offset = self.read_body(data, offset, &mut output, on_message);
                from = offset;
                continue;
            }
            let Some(start) = find_esc(data, offset) else {
                break;
            };
            let available = data.len() - start;
            let compared = available.min(self.prefix.len());
            if data[start..start + compared] != self.prefix[..compared] {
                // Some other escape sequence: the ESC is the program's.
                offset = start + 1;
                continue;
            }
            if start > from {
                output.extend_from_slice(&data[from..start]);
            }
            if available < self.prefix.len() {
                self.held = Some(data[start..].to_vec());
                from = data.len();
                break;
            }
            self.body = Some(Vec::new());
            offset = start + self.prefix.len();
            from = offset;
        }
        if from < data.len() {
            output.extend_from_slice(&data[from..]);
        }
        output
    }

    /// Collect a message's JSON up to its terminator; returns where to go on reading.
    fn read_body(
        &mut self,
        data: &[u8],
        offset: usize,
        output: &mut Vec<u8>,
        on_message: &mut dyn FnMut(RexStreamMessage),
    ) -> usize {
        let end = find_esc(data, offset);
        let end = match end {
            Some(end) if end != data.len() - 1 => end,
            _ => {
                // No terminator yet. An ESC at the very end waits for the byte after it.
                let stop = end.unwrap_or(data.len());
                self.keep(&data[offset..stop], output);
                if self.body.is_none() {
                    return stop;
                }
                if let Some(end) = end {
                    self.held = Some(data[end..].to_vec());
                }
                return data.len();
            }
        };
        self.keep(&data[offset..end], output);
        let Some(body) = self.body.take() else {
            return end;
        };
        if data[end + 1] != BACKSLASH {
            // Cut short by another escape sequence: not a message after all.
            output.extend_from_slice(&self.prefix);
            output.extend_from_slice(&body);
            return end;
        }
        // Unreadable: skipped, like a kind of message this client does not know.
        if let Ok(Value::Object(message)) = serde_json::from_slice::<Value>(&body)
            && message.get("type").is_some_and(Value::is_string)
        {
            on_message(message);
        }
        end + 2
    }

    fn keep(&mut self, part: &[u8], output: &mut Vec<u8>) {
        let Some(body) = self.body.as_mut() else {
            return;
        };
        if body.len() + part.len() > MAX_MESSAGE_BYTES {
            // Never a message of the server's: give the bytes back to the terminal.
            output.extend_from_slice(&self.prefix);
            output.extend_from_slice(body);
            output.extend_from_slice(part);
            self.body = None;
            return;
        }
        body.extend_from_slice(part);
    }
}

#[cfg(test)]
mod tests {
    //! The `RexStreamFilter` cases of `tests/unit/server/rex-protocol.test.ts`.
    use super::*;
    use serde_json::json;

    const NONCE: u64 = 1_234_567_890_123;

    fn mark_with(message: Value, nonce: u64) -> String {
        format!("\x1b_rex1;{nonce};{message}\x1b\\")
    }

    fn mark(message: Value) -> String {
        mark_with(message, NONCE)
    }

    fn run(chunks: &[&[u8]]) -> (Vec<Value>, Vec<u8>) {
        let mut messages = Vec::new();
        let mut filter = RexStreamFilter::new(NONCE);
        let mut output = Vec::new();
        for chunk in chunks {
            output.extend(filter.push(chunk, &mut |message| messages.push(Value::Object(message))));
        }
        (messages, output)
    }

    #[test]
    fn takes_the_servers_messages_out_of_the_output() {
        let text = format!(
            "one{}two",
            mark(json!({ "type": "resize", "cols": 90, "rows": 30, "owner": null }))
        );
        let (messages, output) = run(&[text.as_bytes()]);
        assert_eq!(output, b"onetwo");
        assert_eq!(
            messages,
            vec![json!({ "type": "resize", "cols": 90, "rows": 30, "owner": null })]
        );
    }

    #[test]
    fn finds_a_message_however_the_stream_is_cut() {
        let text = format!(
            "ab{}cd\x1b[1mef{}",
            mark(json!({ "type": "child_exited", "exit_code": 3 })),
            mark(json!({ "type": "theme" }))
        );
        for size in 1..=9 {
            let chunks: Vec<&[u8]> = text.as_bytes().chunks(size).collect();
            let (messages, output) = run(&chunks);
            assert_eq!(output, b"abcd\x1b[1mef", "chunks of {size}");
            assert_eq!(
                messages,
                vec![
                    json!({ "type": "child_exited", "exit_code": 3 }),
                    json!({ "type": "theme" })
                ],
                "chunks of {size}"
            );
        }
    }

    #[test]
    fn leaves_alone_what_a_program_printed() {
        // Another nonce, another APC, a lone ESC.
        let forged = mark_with(json!({ "type": "child_exited", "exit_code": 0 }), 42);
        let kitty = "\x1b_Gi=31;OK\x1b\\";
        let first = format!("x{forged}y{kitty}z\x1b");
        let (messages, output) = run(&[first.as_bytes(), b"[0m"]);
        assert!(messages.is_empty());
        assert_eq!(output, format!("x{forged}y{kitty}z\x1b[0m").into_bytes());
    }

    #[test]
    fn drops_a_message_of_the_servers_that_it_cannot_read() {
        let text = format!("a\x1b_rex1;{NONCE};{{not json\x1b\\b");
        let (messages, output) = run(&[text.as_bytes()]);
        assert!(messages.is_empty());
        assert_eq!(output, b"ab");
    }

    #[test]
    fn does_not_hold_an_endless_message_in_memory() {
        let start = format!("\x1b_rex1;{NONCE};");
        let body = "x".repeat(300 * 1024);
        let (messages, output) = run(&[start.as_bytes(), body.as_bytes(), b"tail"]);
        assert!(messages.is_empty());
        assert_eq!(output.len(), start.len() + body.len() + "tail".len());
    }

    #[test]
    fn keeps_bytes_that_are_not_text_as_they_are() {
        let bytes = [0xff, 0xfe, 0x00, 0x1b, 0x41, 0x80];
        let mut filter = RexStreamFilter::new(NONCE);
        assert_eq!(filter.push(&bytes, &mut |_| {}), bytes);
    }
}
