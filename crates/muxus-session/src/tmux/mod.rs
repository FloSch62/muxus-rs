//! tmux sessions of this computer and of the hosts Muxus is connected to: the wiring of
//! `muxus-tmux` to SSH connections, local processes and the backend.
//!
//! - [`TmuxSessions`] is the backend's one [`TmuxHosts`]: what each host's tmux keeps, and
//!   one control client per session that tabs are attached to (`ctx.tmux` of the TypeScript
//!   server).
//! - `routes` has the tmux half of `server/src/routes/environments.ts` as [`Backend`]
//!   methods: [`Backend::tmux_sessions`], [`Backend::tmux_action`] and
//!   [`Backend::attach_tmux`].
//! - [`terminal`] is a pane as a tab's terminal (`server/src/ws/kept-terminal.ts`).
//! - [`discovery_probes`] and [`discovered`] are tmux's part of a host's discovery
//!   (`server/src/environments/discovery.ts`).
//!
//! [`Backend`]: crate::Backend
//! [`Backend::tmux_sessions`]: crate::Backend::tmux_sessions
//! [`Backend::tmux_action`]: crate::Backend::tmux_action
//! [`Backend::attach_tmux`]: crate::Backend::attach_tmux

mod open;
mod routes;
pub mod terminal;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use muxus_core::tmux::{TmuxAction, TmuxActionResponse, TmuxReadingResponse};
use muxus_ssh::connection::ManagedConnection;
use muxus_ssh::connection::manager::ConnectionLease;
pub use muxus_tmux::{
    EndingReason, MaxAge, TerminalEnding, TmuxAttachError, TmuxAttachOptions, TmuxError,
    TmuxErrorCode, TmuxGone, TmuxGoneWhat, TmuxHost, TmuxHosts, TmuxTerminal, TmuxTerminalEvent,
    TmuxTerminalNotice,
};
use muxus_tmux::{parse_tmux_listing, tmux_list_probe, tmux_reading, tmux_version_probe};

pub use open::{local_tmux_open, process_tmux_open, ssh_tmux_open, tmux_probe_run};
pub use terminal::{ATTACHING_STATUS, TRANSPORT_LOST, TmuxAttachment, TmuxTarget};

use crate::adapters::ConnectionCommand;
use crate::environments::probe::{
    Probe, ProbeResult, ProbeResults, ProbeRunner, local_probe_runner, remote_probe_runner,
};

/// How old a reading of a host's tmux may be for a list that asks every few seconds
/// (`TMUX_READING_AGE_MS`).
pub const TMUX_READING_AGE: Duration = Duration::from_secs(10);

/// What names this computer's tmux among the hosts.
pub const LOCAL_HOST_KEY: &str = "local";

/// The tmux of this computer and of every connected host. Cheap to clone; every clone is
/// the same one.
#[derive(Clone, Default)]
pub struct TmuxSessions {
    hosts: TmuxHosts,
    /// Connections whose end is being watched, to forget their tmux with them.
    watched: Arc<Mutex<HashSet<String>>>,
}

impl TmuxSessions {
    pub fn new() -> Self {
        Self::default()
    }

    /// The hosts' clients and readings themselves.
    pub fn hosts(&self) -> &TmuxHosts {
        &self.hosts
    }

    /// This computer's tmux, with its commands and its clients started in `env` (the
    /// environment local terminals start from; `None` is this process's).
    pub fn local_host(&self, env: Option<HashMap<String, String>>) -> TmuxHost {
        TmuxHost {
            key: LOCAL_HOST_KEY.to_owned(),
            run: tmux_probe_run(local_probe_runner(env.clone())),
            open: Some(local_tmux_open(env)),
        }
    }

    /// The tmux of the host a live SSH connection leads to.
    pub fn ssh_host(&self, conn: &Arc<ManagedConnection>) -> TmuxHost {
        TmuxHost {
            key: conn.id.clone(),
            run: tmux_probe_run(remote_probe_runner(Arc::new(ConnectionCommand(
                conn.clone(),
            )))),
            open: Some(ssh_tmux_open(conn.clone())),
        }
    }

    /// The tmux of a host Muxus can run commands on and hold no stream open to, as with
    /// system OpenSSH: listed and acted on, never attached.
    pub fn command_host(&self, key: impl Into<String>, run: ProbeRunner) -> TmuxHost {
        TmuxHost {
            key: key.into(),
            run: tmux_probe_run(run),
            open: None,
        }
    }

    /// Forget a connection's tmux when the connection ends. Asked for as often as the
    /// connection is used; it is watched once.
    pub fn watch(&self, conn: &Arc<ManagedConnection>) {
        let fresh = self
            .watched
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(conn.id.clone());
        if !fresh {
            return;
        }
        let conn = conn.clone();
        let sessions = self.clone();
        tokio::spawn(async move {
            conn.closed().await;
            sessions
                .watched
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(&conn.id);
            sessions.hosts.forget(&conn.id, None);
        });
    }

    /// What the host's tmux keeps. A list that asks every few seconds takes a reading of
    /// the last [`TMUX_READING_AGE`]; `fresh` asks for it as it is now.
    pub async fn read(&self, host: &TmuxHost, fresh: bool) -> TmuxReadingResponse {
        let max_age = if fresh {
            MaxAge::Fresh
        } else {
            MaxAge::Within(TMUX_READING_AGE)
        };
        self.hosts.read(host, max_age).await
    }

    pub async fn act(&self, host: &TmuxHost, action: &TmuxAction) -> TmuxActionResponse {
        self.hosts.act(host, action).await
    }

    /// Attach a tab to a pane of the host's tmux.
    pub async fn attach(
        &self,
        host: &TmuxHost,
        wanted: &TmuxAttachOptions,
    ) -> Result<TmuxAttachment, TmuxAttachError> {
        Ok(TmuxAttachment::new(self.hosts.attach(host, wanted).await?))
    }

    /// Attach a tab to a pane of the host a live SSH connection leads to. The connection is
    /// the tab's for as long as it shows the pane: the attachment keeps `lease`, and the
    /// pane's tab ends as disconnected when the connection does.
    pub async fn attach_over(
        &self,
        lease: ConnectionLease,
        wanted: &TmuxAttachOptions,
    ) -> Result<TmuxAttachment, TmuxAttachError> {
        let conn = lease.connection().clone();
        let attachment = self.attach(&self.ssh_host(&conn), wanted).await?;
        let terminal = Arc::downgrade(attachment.terminal());
        let lost = tokio::spawn(async move {
            let reason = conn.closed().await;
            if let Some(terminal) = terminal.upgrade() {
                terminal.lost(
                    reason
                        .as_deref()
                        .filter(|reason| !reason.is_empty())
                        .unwrap_or(TRANSPORT_LOST),
                );
            }
        });
        Ok(attachment.keeping(lease).keeping(AbortOnDrop(lost)))
    }

    /// Let go of a host's clients, as when what they were reached through is stopped.
    pub fn forget(&self, key: &str, reason: Option<&str>) {
        self.hosts.forget(key, reason);
    }

    /// Muxus is closing: every client detaches, and the sessions run on.
    pub fn close(&self) {
        self.hosts.close();
    }
}

/// Stops a task with what holds it.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// The commands a host's discovery adds to its batch for tmux.
pub fn discovery_probes() -> [Probe; 2] {
    [tmux_version_probe(), tmux_list_probe()].map(|probe| Probe {
        id: probe.id,
        argv: probe.argv,
    })
}

/// What a discovery's batch found of tmux: its sessions for the list of what the host
/// runs, or why a tmux that is there could not be read (the problem of the provider
/// `tmux`). tmux answers on its command line, so what it keeps is in the batch already.
pub fn discovered(results: &ProbeResults) -> TmuxReadingResponse {
    let of = |id: &str| {
        results.get(id).map(|result| match result {
            ProbeResult::Missing => muxus_tmux::ProbeResult::Missing,
            ProbeResult::Ran {
                exit_code,
                stdout,
                stderr,
            } => muxus_tmux::ProbeResult::Ran {
                exit_code: *exit_code,
                stdout: stdout.clone(),
                stderr: stderr.clone(),
            },
        })
    };
    let version = of(muxus_tmux::TMUX_VERSION_PROBE_ID);
    let list = of(muxus_tmux::TMUX_LIST_PROBE_ID);
    tmux_reading(&parse_tmux_listing(version.as_ref(), list.as_ref()))
}
