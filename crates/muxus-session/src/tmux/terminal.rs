//! A tmux pane as a tab's terminal: the tmux half of `server/src/ws/kept-terminal.ts`.
//!
//! [`TmuxSessions::attach`](super::TmuxSessions::attach) hands back a [`TmuxAttachment`].
//! The session that shows it (`terminal/run/tmux.rs`, for a `connect` whose profile has a
//! tmux target) does what `attachKeptTerminal` does around it:
//!
//! - before attaching, the status line [`ATTACHING_STATUS`];
//! - a [`TmuxAttachError::Gone`](muxus_tmux::TmuxAttachError::Gone) is no failed
//!   connection: the session ended while nothing showed it, and the tab is told `exit` with
//!   that message and the reason `completed`;
//! - `ready` carries `kept: { session, block, name? }` from [`TmuxAttachment::session`],
//!   [`block`](TmuxAttachment::block) and [`name`](TmuxAttachment::name);
//! - what tmux tells of the pane meanwhile becomes a control message, in the order it was
//!   told ([`TmuxTerminalNotice`]): `Renamed` is `kept-session` with the name, `Changed` is
//!   `kept-session` without one, `Folder` is `terminal-cwd`, `Size` is `terminal-size`;
//! - when the pane is over, [`TmuxAttachment::ending`] has the reason, the exit code and
//!   the message of the tab's `exit`.

use std::any::Any;
use std::sync::Arc;

use muxus_core::environments::{EnvironmentTarget, KeptTerminal};
use muxus_core::stream::{
    BreakOutcome, TransportChannels, TransportEnds, TransportEvent, TransportInput,
};
use muxus_tmux::{
    EndingReason, TerminalEnding, TmuxAttachOptions, TmuxTerminal, TmuxTerminalEvent,
    TmuxTerminalNotice,
};

/// What a tab says while its pane is being attached.
pub const ATTACHING_STATUS: &str = "Attaching to the tmux pane …";

/// Why a pane's tab ended when its SSH connection closed without a reason of its own.
pub const TRANSPORT_LOST: &str = "The SSH transport closed unexpectedly.";

/// The pane a tab asks for (the `KeptTarget` of its `connect`, for tmux).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TmuxTarget {
    /// The session the tab showed last.
    pub session: Option<String>,
    /// Its name, which finds it again when the id is another server's.
    pub name: Option<String>,
    /// The pane the tab showed last.
    pub block: Option<String>,
    /// The tab wants a session of its own.
    pub start_new: bool,
}

impl From<&KeptTerminal> for TmuxTarget {
    fn from(kept: &KeptTerminal) -> Self {
        Self {
            session: kept.session.clone(),
            name: kept.name.clone(),
            block: kept.block.clone(),
            start_new: kept.start_new == Some(true),
        }
    }
}

impl From<&TmuxTarget> for KeptTerminal {
    fn from(target: &TmuxTarget) -> Self {
        Self {
            session: target.session.clone(),
            block: target.block.clone(),
            name: target.name.clone(),
            // Only said where it is so, as the TypeScript build writes it.
            start_new: target.start_new.then_some(true),
        }
    }
}

impl TmuxTarget {
    /// What a tab's profile carries to ask for this pane (`environment: { kind: 'tmux', … }`).
    pub fn environment(&self) -> EnvironmentTarget {
        EnvironmentTarget::Tmux(self.into())
    }

    /// The pane a profile's environment asks for, where it is one of tmux.
    pub fn of(environment: Option<&EnvironmentTarget>) -> Option<Self> {
        match environment {
            Some(EnvironmentTarget::Tmux(kept)) => Some(kept.into()),
            _ => None,
        }
    }

    /// What to attach to for a tab of `cols` by `rows`. A tab nobody asked for just now
    /// (`unattended`: it came back with the window) attaches to what is there and starts
    /// nothing. A tab that asked for a session of its own gets one key for every try, so
    /// that they make one session.
    pub fn wanted(&self, unattended: bool, cols: u32, rows: u32) -> TmuxAttachOptions {
        let start_key = (self.start_new && self.session.is_none())
            .then(|| uuid::Uuid::new_v4().simple().to_string());
        TmuxAttachOptions {
            session_id: self.session.clone(),
            session_name: self.name.clone(),
            block_id: self.block.clone(),
            start_key,
            create: !unattended,
            cols,
            rows,
        }
    }
}

/// A pane a tab is attached to.
pub struct TmuxAttachment {
    terminal: Arc<TmuxTerminal>,
    /// What the tab holds while it shows the pane: its connection's lease, and the watch
    /// for that connection's end.
    keep: Vec<Box<dyn Any + Send + Sync>>,
}

impl std::fmt::Debug for TmuxAttachment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TmuxAttachment")
            .field("session", &self.session())
            .field("block", &self.block())
            .finish_non_exhaustive()
    }
}

impl TmuxAttachment {
    pub(crate) fn new(terminal: TmuxTerminal) -> Self {
        Self {
            terminal: Arc::new(terminal),
            keep: Vec::new(),
        }
    }

    /// Keeps `held` for as long as the attachment is.
    pub(crate) fn keeping(mut self, held: impl Any + Send + Sync) -> Self {
        self.keep.push(Box::new(held));
        self
    }

    /// The session the pane is in, as the lists name it.
    pub fn session(&self) -> &str {
        self.terminal.session_id()
    }

    /// The pane, as the lists name it.
    pub fn block(&self) -> &str {
        self.terminal.block_id()
    }

    /// The session's name as it is now.
    pub fn name(&self) -> Option<String> {
        self.terminal.session_name()
    }

    /// The pane itself, for a session that reads its events one by one: what it prints and
    /// what tmux tells of it, in the order they happened.
    pub fn terminal(&self) -> &Arc<TmuxTerminal> {
        &self.terminal
    }

    /// How the pane's tab ended, once it has.
    pub fn ending(&self) -> Option<TerminalEnding> {
        self.terminal.ending()
    }

    /// The connection the pane was reached over is gone.
    pub fn lost(&self, reason: Option<&str>) {
        self.terminal.lost(reason.unwrap_or(TRANSPORT_LOST));
    }

    /// The pane as a terminal transport, for the session code every other transport runs
    /// through. `notice` is told what tmux says of the pane, before the output that
    /// follows it: a window knows the size of what it is about to draw.
    ///
    /// The end arrives as `Exit` when the pane's program or the session ended and as
    /// `Error` when the connection to tmux was lost; [`ending`](Self::ending) has the reason
    /// and the message as the TypeScript's transport gave them. A BREAK is answered as
    /// failed: tmux has none to send. Call it once.
    pub fn transport(
        &self,
        capacity: usize,
        notice: impl Fn(TmuxTerminalNotice) + Send + 'static,
    ) -> TransportChannels {
        let (channels, ends) = TransportChannels::pair(capacity);
        ends.feedback.track_written_input();
        ends.feedback.report_breaks();
        tokio::spawn(pump_output(self.terminal.clone(), ends.clone(), notice));
        tokio::spawn(pump_input(self.terminal.clone(), ends));
        channels
    }
}

async fn pump_output(
    terminal: Arc<TmuxTerminal>,
    ends: TransportEnds,
    notice: impl Fn(TmuxTerminalNotice) + Send + 'static,
) {
    while let Some(event) = terminal.next().await {
        match event {
            TmuxTerminalEvent::Data(data) => {
                match ends.events.try_send(TransportEvent::Data(data)) {
                    Ok(()) => {}
                    Err(async_channel::TrySendError::Full(event)) => {
                        // The window is behind: the client stops reading what tmux has
                        // for it until there is room again.
                        terminal.pause();
                        let sent = ends.events.send(event).await;
                        terminal.resume();
                        if sent.is_err() {
                            break;
                        }
                    }
                    Err(async_channel::TrySendError::Closed(_)) => break,
                }
            }
            TmuxTerminalEvent::Notice(told) => notice(told),
            TmuxTerminalEvent::Closed(ending) => {
                let _ = ends.events.send(end_event(ending)).await;
                break;
            }
        }
    }
    ends.feedback.close();
    terminal.close();
}

/// The transport event of a pane's end.
fn end_event(ending: Option<TerminalEnding>) -> TransportEvent {
    match ending {
        None => TransportEvent::Exit {
            code: None,
            signal: None,
        },
        Some(TerminalEnding {
            reason: EndingReason::Completed,
            code,
            ..
        }) => TransportEvent::Exit { code, signal: None },
        Some(ending) => TransportEvent::Error(ending.message.unwrap_or_default()),
    }
}

async fn pump_input(terminal: Arc<TmuxTerminal>, ends: TransportEnds) {
    while let Ok(input) = ends.input.recv().await {
        match input {
            TransportInput::Data(data) => {
                terminal.write(&data);
                // A paced paste waits for each piece to have reached the pane.
                terminal.drain().await;
                ends.feedback.input_written();
            }
            TransportInput::Resize(size) => {
                terminal.resize(u32::from(size.cols), u32::from(size.rows));
            }
            TransportInput::Break { .. } => {
                let outcome = match terminal.send_break() {
                    Ok(()) => BreakOutcome::Sent,
                    Err(reason) => BreakOutcome::Failed(reason),
                };
                ends.feedback.break_sent(outcome);
            }
            TransportInput::Close => break,
        }
    }
    terminal.close();
}
