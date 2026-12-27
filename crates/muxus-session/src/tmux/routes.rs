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
use crate::wsl::WslKept;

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
        // A distribution is asked through `crate::wsl::WslHosts`, which first sees that it runs.
        EnvironmentSource::Wsl { .. } => Err(ApiError::internal(
            "a WSL distribution is reached on its own",
        )),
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
            if let EnvironmentSource::Wsl { distribution } = &source {
                // A distribution nothing of Muxus keeps running is read seldom, so that it
                // stops when WSL would stop it; what is found is word to its keeper.
                return shared
                    .wsl
                    .polled(&shared, distribution, "sessions/tmux", fresh, |reached| {
                        let shared = shared.clone();
                        async move {
                            let host = shared.wsl.tmux_host(&reached.target);
                            let reading = shared.tmux.read(&host, fresh).await;
                            let sessions = reading
                                .environment
                                .as_ref()
                                .map_or(0, |tmux| tmux.sessions.len());
                            let read = sessions > 0 || reading.problem.is_none();
                            shared
                                .wsl
                                .note_kept(&reached, WslKept::Tmux, read.then_some(sessions))
                                .await;
                            Ok(reading)
                        }
                    })
                    .await;
            }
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
            if let EnvironmentSource::Wsl { distribution } = &source {
                // A person asked: a distribution that is stopped is started for it.
                return shared
                    .wsl
                    .within(&shared, distribution, true, |reached| {
                        let shared = shared.clone();
                        async move {
                            let host = shared.wsl.tmux_host(&reached.target);
                            let done = shared.tmux.act(&host, &action).await;
                            if done.ok && action.starts_session() {
                                shared.wsl.session_started(&reached.distribution).await;
                            }
                            Ok(done)
                        }
                    })
                    .await;
            }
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
    if let EnvironmentSource::Wsl { distribution } = &source {
        return attach_in_wsl(&shared, distribution, &wanted).await;
    }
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

/// Attach to a pane of a WSL distribution's tmux. A stopped distribution is started for it;
/// while the attachment lives the distribution is in use, and it is kept running for the
/// session, which is to outlive the attachment and Muxus.
async fn attach_in_wsl(
    shared: &Arc<Shared>,
    distribution: &str,
    wanted: &TmuxAttachOptions,
) -> Result<TmuxAttachment, TmuxAttachError> {
    let reached = shared
        .wsl
        .within(
            shared,
            distribution,
            true,
            |reached| async move { Ok(reached) },
        )
        .await
        .map_err(|error| TmuxAttachError::Other(error.message))?;
    let using = shared
        .wsl
        .distributions
        .use_distribution(&reached.distribution);
    let host = shared.wsl.tmux_host(&reached.target);
    let attachment = shared.tmux.attach(&host, wanted).await?;
    shared.wsl.session_started(&reached.distribution).await;
    Ok(attachment.keeping(using))
}
