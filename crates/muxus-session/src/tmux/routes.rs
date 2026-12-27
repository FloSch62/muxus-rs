//! The tmux half of `server/src/routes/environments.ts` (`GET …/sessions`, `POST …/actions`
//! with `kind: "tmux"`) and of `server/src/ws/kept-terminal.ts`, as [`Backend`] methods.

use std::sync::Arc;

use muxus_core::tmux::{TmuxAction, TmuxActionResponse, TmuxReadingResponse};
use muxus_core::validate::Validate;
use muxus_ssh::connection::ConnectionLeaseOwner;
use muxus_ssh::connection::manager::ConnectionLease;
use muxus_ssh::system_openssh::SystemOpenSshLease;
use muxus_tmux::{TmuxAttachError, TmuxAttachOptions, TmuxHost};

use super::TmuxAttachment;
use crate::backend::{Backend, Shared};
use crate::environments::EnvironmentSource;
use crate::environments::probe::script_probe_runner;
use crate::error::{ApiError, ApiResult};

/// What keeps a host's connection while its tmux is asked.
enum HostLease {
    Ssh(ConnectionLease),
    System(SystemOpenSshLease),
}

/// A host's tmux, with the lease that keeps its connection meanwhile.
struct Reached {
    host: TmuxHost,
    lease: Option<HostLease>,
}

impl Reached {
    fn release(self) {
        match self.lease {
            None => {}
            Some(HostLease::Ssh(lease)) => lease.release(),
            Some(HostLease::System(lease)) => lease.release(),
        }
    }
}

/// The tmux of `source` (`withRunner`). `owner` names what the connection is kept for.
fn reach(
    shared: &Shared,
    source: &EnvironmentSource,
    owner: ConnectionLeaseOwner,
) -> ApiResult<Reached> {
    match source {
        EnvironmentSource::Local => Ok(Reached {
            host: shared
                .tmux
                .local_host(Some(shared.local_environment().vars)),
            lease: None,
        }),
        EnvironmentSource::Wsl { distribution } => {
            Err(crate::routes::environments::wsl_unreachable(distribution))
        }
        EnvironmentSource::Ssh { conn_id } => {
            if let Some(lease) = shared.connections.system_sessions().acquire(conn_id) {
                // Commands run over the user's ssh; a tmux client needs a channel of
                // Muxus's own.
                let session = lease.connection().clone();
                let run = script_probe_runner(move |script| {
                    let session = session.clone();
                    async move { session.run_script(&script).await }
                });
                return Ok(Reached {
                    host: shared.tmux.command_host(conn_id.clone(), run),
                    lease: Some(HostLease::System(lease)),
                });
            }
            let lease = shared
                .connections
                .acquire(conn_id, owner)
                .ok_or_else(|| ApiError::not_found("connection not found"))?;
            shared.tmux.watch(lease.connection());
            Ok(Reached {
                host: shared.tmux.ssh_host(lease.connection()),
                lease: Some(HostLease::Ssh(lease)),
            })
        }
    }
}

impl Backend {
    /// The tmux half of `GET /api/environments/local/sessions` and
    /// `/api/environments/ssh/:connId/sessions`: only what the host's tmux keeps running,
    /// for a list that keeps its sessions current. tmux is asked through a client a tab is
    /// attached with; with no tab there it takes a command, so a reading is good for a few
    /// seconds unless `fresh` asks for a new one.
    pub async fn tmux_sessions(
        &self,
        source: EnvironmentSource,
        fresh: bool,
    ) -> ApiResult<TmuxReadingResponse> {
        self.run(move |shared| async move {
            let reached = reach(&shared, &source, ConnectionLeaseOwner::Environments)?;
            let reading = shared.tmux.read(&reached.host, fresh).await;
            reached.release();
            Ok(reading)
        })
        .await
    }

    /// `POST …/actions` with `kind: "tmux"`: start, split, rename, close or end. What tmux
    /// refuses comes back as `ok: false` with its words; only a request that is not one
    /// fails.
    pub async fn tmux_action(
        &self,
        source: EnvironmentSource,
        action: TmuxAction,
    ) -> ApiResult<TmuxActionResponse> {
        let mut action = action;
        action.validate().map_err(ApiError::invalid)?;
        self.run(move |shared| async move {
            let reached = reach(&shared, &source, ConnectionLeaseOwner::Environments)?;
            let done = shared.tmux.act(&reached.host, &action).await;
            reached.release();
            Ok(done)
        })
        .await
    }

    /// Attach to a pane of this computer's tmux, or of the host of a live SSH connection
    /// (the tmux half of `attachKeptTerminal`). The attachment keeps the connection while
    /// it lives, and its pane's tab ends as disconnected when the connection does.
    pub async fn attach_tmux(
        &self,
        source: EnvironmentSource,
        wanted: TmuxAttachOptions,
    ) -> Result<TmuxAttachment, TmuxAttachError> {
        let attached = self
            .run(move |shared| async move { Ok(attach(shared, source, wanted).await) })
            .await;
        match attached {
            Ok(attached) => attached,
            Err(error) => Err(TmuxAttachError::Other(error.message)),
        }
    }
}

async fn attach(
    shared: Arc<Shared>,
    source: EnvironmentSource,
    wanted: TmuxAttachOptions,
) -> Result<TmuxAttachment, TmuxAttachError> {
    let Reached { host, lease } = reach(&shared, &source, ConnectionLeaseOwner::Terminal)
        .map_err(|error| TmuxAttachError::Other(error.message))?;
    match lease {
        Some(HostLease::Ssh(lease)) => shared.tmux.attach_over(lease, &wanted).await,
        lease => {
            let attached = shared.tmux.attach(&host, &wanted).await;
            Reached { host, lease }.release();
            attached
        }
    }
}
