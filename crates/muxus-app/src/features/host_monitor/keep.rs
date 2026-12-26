//! Hosts the monitor keeps a connection to, so they have a row without a session being
//! open (`client/src/host-monitor-keep.ts`). Muxus connects to nothing for the monitor
//! unless the host is on this list, and only while a monitor is open in the window.
//!
//! Connecting never asks: a host that wants a password, a code or a host key answer waits
//! as "sign-in needed" until the user connects it by hand.

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use muxus_core::protocol::{TerminalClientMessage, TerminalServerMessage};
use muxus_session::{Backend, SessionEvent, SessionHandle};
use muxus_ui::gpui_kit::{AsyncApp, Context, EventEmitter, Task, WeakEntity};

use crate::features::environments::model::EnvironmentHost;
use crate::features::forwarding::start::{DialAnswer, DialPrompt};
use crate::model::SshProfile;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeptHostStatus {
    Connecting,
    Connected,
    /// The login needs the user: a password, a second factor, an unknown host key.
    SignIn,
    /// The dial failed or the connection dropped; it is tried again by itself.
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptHostState {
    pub status: KeptHostStatus,
    /// The connection the monitor holds, once it is up.
    pub conn_id: Option<String>,
    pub message: Option<String>,
}

impl KeptHostState {
    pub fn new(status: KeptHostStatus) -> Self {
        Self {
            status,
            conn_id: None,
            message: None,
        }
    }

    pub fn connected(conn_id: impl Into<String>) -> Self {
        Self {
            conn_id: Some(conn_id.into()),
            ..Self::new(KeptHostStatus::Connected)
        }
    }

    pub fn with_message(status: KeptHostStatus, message: impl Into<String>) -> Self {
        Self {
            message: Some(message.into()),
            ..Self::new(status)
        }
    }
}

/// Waits before each redial; the last one repeats.
pub const KEPT_HOST_RETRY_DELAYS_MS: [u64; 5] = [15_000, 30_000, 60_000, 120_000, 300_000];

/// How long to wait before dialing again after `attempts` failed dials in a row.
pub fn kept_host_retry_delay(attempts: usize) -> Duration {
    let last = KEPT_HOST_RETRY_DELAYS_MS.len();
    match attempts.min(last).checked_sub(1) {
        Some(index) => Duration::from_millis(KEPT_HOST_RETRY_DELAYS_MS[index]),
        None => Duration::ZERO,
    }
}

/// The hosts a keep-connected list can hold a connection to: those Muxus dials itself.
pub fn keepable(host: &EnvironmentHost) -> bool {
    host.profile.is_some() && !host.uses_system_open_ssh()
}

/// What the kept hosts ask of their window.
pub enum KeptHostsEvent {
    /// A dial the user started by hand asks a sign-in question; answer on `reply`
    /// (dropping it cancels).
    Prompt {
        prompt: DialPrompt,
        reply: async_channel::Sender<DialAnswer>,
    },
}

/// A shell-less dial that ends with whoever holds it: a handle only let go of would wait
/// to be attached again.
struct Held(SessionHandle);

impl Drop for Held {
    fn drop(&mut self) {
        self.0.close();
    }
}

struct Kept {
    host: EnvironmentHost,
    /// Tells this connect from an earlier one of the same host.
    serial: u64,
    /// Failed dials in a row.
    attempts: usize,
    dial: Option<Arc<Held>>,
    /// The dial on its way, the watch over the connection, or the wait before a redial.
    task: Option<Task<()>>,
}

/// The monitor's own connections, one per kept host. Dropping it lets go of them all.
pub struct KeptHosts {
    backend: Backend,
    keepalive_seconds: f64,
    kept: HashMap<String, Kept>,
    /// By host key.
    states: HashMap<String, KeptHostState>,
    next_serial: u64,
    /// Off where the states are given instead ([`Self::set_states`]).
    dials: bool,
}

impl EventEmitter<KeptHostsEvent> for KeptHosts {}

impl KeptHosts {
    pub fn new(backend: Backend) -> Self {
        Self {
            backend,
            keepalive_seconds: 0.0,
            kept: HashMap::new(),
            states: HashMap::new(),
            next_serial: 0,
            dials: true,
        }
    }

    /// How each kept host's connection stands, by host key.
    pub fn states(&self) -> &HashMap<String, KeptHostState> {
        &self.states
    }

    /// The SSH keepalive preference, sent with the dials.
    pub fn set_keepalive(&mut self, seconds: f64) {
        self.keepalive_seconds = seconds;
    }

    /// Show these states and dial nothing from here on: a scene or a test that draws the
    /// monitor on fixed data.
    pub fn set_states(&mut self, states: HashMap<String, KeptHostState>, cx: &mut Context<Self>) {
        self.dials = false;
        self.kept.clear();
        self.states = states;
        cx.notify();
    }

    /// Hold a connection to exactly these hosts: dial the new ones, let go of the ones
    /// that left the list. A host already connected through a session shares that
    /// connection, so nothing is dialed twice (`syncKeptHosts`).
    pub fn sync(&mut self, hosts: &[EnvironmentHost], cx: &mut Context<Self>) {
        if !self.dials {
            return;
        }
        let wanted: Vec<&EnvironmentHost> = hosts.iter().filter(|host| keepable(host)).collect();
        let gone: Vec<String> = self
            .kept
            .keys()
            .filter(|key| !wanted.iter().any(|host| &host.key == *key))
            .cloned()
            .collect();
        for key in gone {
            self.release(&key, cx);
        }
        for host in wanted {
            if let Some(known) = self.kept.get_mut(&host.key) {
                // Its label or colour may have changed; the connection is the same.
                known.host = host.clone();
                continue;
            }
            self.kept.insert(
                host.key.clone(),
                Kept {
                    host: host.clone(),
                    serial: 0,
                    attempts: 0,
                    dial: None,
                    task: None,
                },
            );
            self.connect(&host.key, false, cx);
        }
    }

    /// Let go of every connection the monitor holds: it closed (`releaseKeptHosts`).
    pub fn release_all(&mut self, cx: &mut Context<Self>) {
        let keys: Vec<String> = self.kept.keys().cloned().collect();
        for key in keys {
            self.release(&key, cx);
        }
    }

    /// Connect a host by hand, answering its prompts through the window
    /// (`connectKeptHost`).
    pub fn connect_by_hand(&mut self, key: &str, cx: &mut Context<Self>) {
        self.connect(key, true, cx);
    }

    fn release(&mut self, key: &str, cx: &mut Context<Self>) {
        // Dropping the entry stops its task and closes its dial.
        self.kept.remove(key);
        if self.states.remove(key).is_some() {
            cx.notify();
        }
    }

    fn set_state(&mut self, key: &str, state: KeptHostState, cx: &mut Context<Self>) {
        self.states.insert(key.to_string(), state);
        cx.notify();
    }

    /// Dial one host. Unless `by_hand`, nobody is asked anything.
    fn connect(&mut self, key: &str, by_hand: bool, cx: &mut Context<Self>) {
        let serial = self.next_serial;
        self.next_serial += 1;
        let keepalive_seconds = self.keepalive_seconds;
        let Some(entry) = self.kept.get_mut(key) else {
            return;
        };
        let Some(profile) = entry.host.profile.clone() else {
            return;
        };
        entry.task = None;
        entry.dial = None;
        entry.serial = serial;
        self.set_state(key, KeptHostState::new(KeptHostStatus::Connecting), cx);
        let backend = self.backend.clone();
        let key = key.to_string();
        let owner = key.clone();
        let task = cx.spawn(async move |this, cx| {
            let needs_user = Cell::new(false);
            let dialed = dial(
                &backend,
                profile,
                keepalive_seconds,
                by_hand,
                &needs_user,
                &this,
                cx,
            )
            .await;
            let held = match dialed {
                Ok((held, conn_id)) => {
                    let held = Arc::new(held);
                    let current = this.update(cx, |this, cx| {
                        let Some(entry) = this.current(&key, serial) else {
                            return false;
                        };
                        entry.dial = Some(held.clone());
                        entry.attempts = 0;
                        this.set_state(&key, KeptHostState::connected(conn_id), cx);
                        true
                    });
                    if !matches!(current, Ok(true)) {
                        return;
                    }
                    held
                }
                Err(message) => {
                    let _ = this.update(cx, |this, cx| {
                        this.dial_failed(&key, serial, message, needs_user.get(), by_hand, cx);
                    });
                    return;
                }
            };
            // The transport went away after the dial succeeded.
            let reason = closed(&held.0).await;
            let _ = this.update(cx, |this, cx| {
                let Some(entry) = this.current(&key, serial) else {
                    return;
                };
                entry.dial = None;
                entry.attempts += 1;
                let message = reason.unwrap_or_else(|| "The connection was lost.".into());
                this.set_state(
                    &key,
                    KeptHostState::with_message(KeptHostStatus::Failed, message),
                    cx,
                );
                this.schedule_retry(&key, serial, cx);
            });
        });
        if let Some(entry) = self.current(&owner, serial) {
            entry.task = Some(task);
        }
    }

    /// The entry of `key`, while the connect numbered `serial` is still its latest.
    fn current(&mut self, key: &str, serial: u64) -> Option<&mut Kept> {
        self.kept
            .get_mut(key)
            .filter(|entry| entry.serial == serial)
    }

    fn dial_failed(
        &mut self,
        key: &str,
        serial: u64,
        message: String,
        needs_user: bool,
        by_hand: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.current(key, serial) else {
            return;
        };
        if needs_user {
            self.set_state(
                key,
                KeptHostState::with_message(KeptHostStatus::SignIn, "Sign-in needed"),
                cx,
            );
            return;
        }
        entry.attempts += 1;
        self.set_state(
            key,
            KeptHostState::with_message(KeptHostStatus::Failed, message),
            cx,
        );
        // A cancelled prompt is the user's answer, not a failure to try again.
        if !by_hand {
            self.schedule_retry(key, serial, cx);
        }
    }

    fn schedule_retry(&mut self, key: &str, serial: u64, cx: &mut Context<Self>) {
        let Some(entry) = self.current(key, serial) else {
            return;
        };
        let delay = kept_host_retry_delay(entry.attempts);
        let key_owned = key.to_string();
        entry.task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |this, cx| {
                if this.current(&key_owned, serial).is_some() {
                    this.connect(&key_owned, false, cx);
                }
            });
        }));
    }
}

/// Dial `profile` without a terminal (`dialProfile`). `by_hand` puts its questions to
/// the window; otherwise each one is turned down and noted in `needs_user`.
async fn dial(
    backend: &Backend,
    profile: SshProfile,
    keepalive_seconds: f64,
    by_hand: bool,
    needs_user: &Cell<bool>,
    this: &WeakEntity<KeptHosts>,
    cx: &mut AsyncApp,
) -> Result<(Held, String), String> {
    let profile = SshProfile {
        // A disabled keepalive is left out, so a stale value can never outvote it.
        keepalive_interval_seconds: (keepalive_seconds > 0.)
            .then(|| keepalive_seconds.round() as u32),
        ..profile
    };
    let held = Held(backend.open_session(TerminalClientMessage::Dial {
        profile,
        quiet: None,
    }));
    let handle = &held.0;
    let mut last_status = String::new();
    let or_status = |last: &str, otherwise: &str| {
        if last.is_empty() {
            otherwise.to_string()
        } else {
            last.to_string()
        }
    };
    loop {
        let Some(event) = handle.next_event().await else {
            return Err(or_status(
                &last_status,
                "connection closed before it was ready",
            ));
        };
        match event {
            SessionEvent::Message(TerminalServerMessage::Status { message, .. }) => {
                last_status = message;
            }
            SessionEvent::Message(TerminalServerMessage::AuthPrompt(info)) => {
                let answer = if by_hand {
                    ask(this, cx, DialPrompt::Auth(info)).await
                } else {
                    needs_user.set(true);
                    None
                };
                match answer {
                    Some(DialAnswer::Auth(Some(response))) => {
                        handle.send(TerminalClientMessage::AuthResponse(response));
                    }
                    _ => return Err("authentication cancelled".into()),
                }
            }
            SessionEvent::Message(TerminalServerMessage::HostKey(challenge)) => {
                let accept = if by_hand {
                    matches!(
                        ask(this, cx, DialPrompt::HostKey(challenge)).await,
                        Some(DialAnswer::HostKey(true))
                    )
                } else {
                    needs_user.set(true);
                    false
                };
                handle.send(TerminalClientMessage::HostKeyResponse { accept });
            }
            SessionEvent::Message(TerminalServerMessage::Ready { conn_id, .. }) => {
                return Ok((held, conn_id));
            }
            SessionEvent::Message(TerminalServerMessage::Exit { message, .. }) => {
                let message = message.filter(|message| !message.is_empty());
                return Err(message.unwrap_or_else(|| or_status(&last_status, "connection failed")));
            }
            SessionEvent::Closed { .. } => {
                return Err(or_status(
                    &last_status,
                    "connection closed before it was ready",
                ));
            }
            _ => {}
        }
    }
}

/// Wait until a dialed transport goes away; the server's reason, when it gave one.
async fn closed(handle: &SessionHandle) -> Option<String> {
    let mut reason = None;
    loop {
        match handle.next_event().await {
            Some(SessionEvent::Message(TerminalServerMessage::Exit { message, .. })) => {
                reason = message.filter(|message| !message.is_empty());
            }
            Some(SessionEvent::Closed { .. }) | None => return reason,
            Some(_) => {}
        }
    }
}

/// Ask the window a dial's question and wait for the answer; `None` when nobody answers.
async fn ask(
    this: &WeakEntity<KeptHosts>,
    cx: &mut AsyncApp,
    prompt: DialPrompt,
) -> Option<DialAnswer> {
    let (reply, answer) = async_channel::bounded(1);
    this.update(cx, |_, cx| {
        cx.emit(KeptHostsEvent::Prompt { prompt, reply })
    })
    .ok()?;
    answer.recv().await.ok()
}
