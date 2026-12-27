//! What the Rex tests share: a tab on a terminal a Rex server keeps, and the waits and
//! comparisons upstream's tests make (`vi.waitFor`, `toMatchObject`).

use std::time::{Duration, Instant};

use muxus_core::protocol::{AuthPromptResponse, TerminalClientMessage, TerminalServerMessage};
use muxus_session::{Backend, SessionEvent, SessionHandle};
use serde_json::{Value, json};

/// How long a wait may take before its test fails.
pub const LIMIT: Duration = Duration::from_secs(15);

/// Wait until `check` holds (`vi.waitFor`, `expect.poll`): asked every few milliseconds.
pub async fn eventually(what: &str, check: impl FnMut() -> bool) {
    eventually_within(LIMIT, what, check).await;
}

pub async fn eventually_within(limit: Duration, what: &str, mut check: impl FnMut() -> bool) {
    let start = Instant::now();
    while !check() {
        assert!(start.elapsed() < limit, "waited in vain: {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// `toMatchObject`: every key `expected` names holds the same in `actual`, which may have
/// more; a list has as many entries and each matches; a number is the same number however
/// it is written.
pub fn matches(actual: &Value, expected: &Value) -> bool {
    match (actual, expected) {
        (Value::Object(actual), Value::Object(expected)) => expected
            .iter()
            .all(|(key, value)| actual.get(key).is_some_and(|found| matches(found, value))),
        (Value::Array(actual), Value::Array(expected)) => {
            actual.len() == expected.len()
                && actual
                    .iter()
                    .zip(expected)
                    .all(|(found, value)| matches(found, value))
        }
        (Value::Number(actual), Value::Number(expected)) => actual.as_f64() == expected.as_f64(),
        _ => actual == expected,
    }
}

#[track_caller]
pub fn assert_matches(actual: &Value, expected: Value) {
    assert!(
        matches(actual, &expected),
        "{actual:#} does not match {expected:#}"
    );
}

/// A tab: the session a window opens, with everything the session has sent it so far. A
/// login on the way to an SSH host is answered as it comes: any host key is accepted, and a
/// prompt gets `password`.
pub struct Tab {
    pub handle: SessionHandle,
    /// The messages, each as the JSON a window is sent.
    pub messages: Vec<Value>,
    pub output: Vec<u8>,
    /// Set once the handle is finished: the reason it gave, if any.
    pub closed: Option<Option<String>>,
    pub password: String,
}

impl Tab {
    /// Open a tab with the `connect` a window sends: `profile` at a size, and whatever
    /// else `extra` adds to the message (`unattended`).
    pub fn open(backend: &Backend, profile: Value, size: (u32, u32), extra: Value) -> Tab {
        let mut connect = json!({
            "op": "connect",
            "profile": profile,
            "title": "rex",
            "cols": size.0,
            "rows": size.1,
        });
        if let (Some(connect), Some(extra)) = (connect.as_object_mut(), extra.as_object()) {
            connect.extend(extra.clone());
        }
        let connect: TerminalClientMessage =
            serde_json::from_value(connect).expect("a connect message");
        Tab {
            handle: backend.open_session(connect),
            messages: Vec::new(),
            output: Vec::new(),
            closed: None,
            password: String::new(),
        }
    }

    /// Open an SSH connection without a shell, as a window does for a host it only reads
    /// (`dial`). Its `ready` names the connection.
    pub fn dial(backend: &Backend, profile: Value, password: &str) -> Tab {
        let dial: TerminalClientMessage =
            serde_json::from_value(json!({ "op": "dial", "profile": profile }))
                .expect("a dial message");
        Tab {
            handle: backend.open_session(dial),
            messages: Vec::new(),
            output: Vec::new(),
            closed: None,
            password: password.to_string(),
        }
    }

    /// The id of the connection the session is on, once it is `ready`.
    pub async fn conn_id(&mut self) -> String {
        let ready = self.message("ready").await;
        ready["connId"]
            .as_str()
            .expect("a connection id")
            .to_string()
    }

    fn take(&mut self, event: SessionEvent) {
        match event {
            SessionEvent::Data(data) => self.output.extend_from_slice(&data),
            SessionEvent::Message(message) => {
                match &message {
                    TerminalServerMessage::HostKey(_) => self
                        .handle
                        .send(TerminalClientMessage::HostKeyResponse { accept: true }),
                    TerminalServerMessage::AuthPrompt(_) => {
                        self.handle
                            .send(TerminalClientMessage::AuthResponse(AuthPromptResponse {
                                answers: vec![self.password.clone()],
                                remember_password: None,
                                skipped: None,
                            }))
                    }
                    _ => {}
                }
                self.messages
                    .push(serde_json::to_value(&message).expect("a message as JSON"));
            }
            SessionEvent::Closed { reason } => self.closed = Some(reason),
        }
    }

    /// Take in what has arrived, and wait until `seen` holds (`vi.waitFor`). `seen` may
    /// look at the tab or at anything else, such as what the server was sent.
    pub async fn wait(&mut self, what: &str, mut seen: impl FnMut(&Tab) -> bool) {
        let start = Instant::now();
        loop {
            while let Some(event) = self.handle.try_next_event() {
                self.take(event);
            }
            if seen(self) {
                return;
            }
            assert!(
                start.elapsed() < LIMIT,
                "waited in vain: {what}\nmessages: {:#?}\noutput: {:?}\nclosed: {:?}",
                self.messages,
                self.text(),
                self.closed
            );
            let pause = Duration::from_millis(20);
            match tokio::time::timeout(pause, self.handle.next_event()).await {
                Ok(Some(event)) => self.take(event),
                // Nothing more comes from a finished handle; what else `seen` looks at may still change.
                Ok(None) => tokio::time::sleep(pause).await,
                Err(_) => {}
            }
        }
    }

    /// Wait for the first message of a kind and return it.
    pub async fn message(&mut self, op: &str) -> Value {
        self.wait(op, |tab| tab.find(op).is_some()).await;
        self.find(op).cloned().expect("the message")
    }

    /// Wait for the session's end and return its `exit`.
    pub async fn exit(&mut self) -> Value {
        self.message("exit").await
    }

    pub fn find(&self, op: &str) -> Option<&Value> {
        self.messages.iter().find(|message| message["op"] == op)
    }

    pub fn all(&self, op: &str) -> Vec<&Value> {
        self.messages
            .iter()
            .filter(|message| message["op"] == op)
            .collect()
    }

    /// Everything the terminal printed, as text.
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.output).into_owned()
    }

    pub fn send(&self, message: Value) {
        self.handle
            .send(serde_json::from_value(message).expect("a client message"));
    }
}
