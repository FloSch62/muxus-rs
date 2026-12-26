//! Rex sessions of this computer and of the hosts Muxus is connected to: `muxus-rex` wired
//! to the hosts' own `rex` command, to SSH and to the routes (the dials of
//! `server/src/rex/server.ts` and the Rex half of `server/src/routes/environments.ts`).
//!
//! A host is asked where its server listens with one command, run like the probes of the
//! Workloads panel. The server itself is a Unix socket: opened directly on this computer, and
//! through a `direct-streamlocal` channel of Muxus's own SSH connection on a remote host. A
//! host set to system OpenSSH runs the command but has no such channel, so its sessions are
//! not reached.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use muxus_core::protocol::LocalProfile;
use muxus_core::rex::{KeptActionResponse, RexAction, RexReadingResponse};
use muxus_rex::{
    RexClientInfo, RexCommand, RexCommandResult, RexDial, RexError, RexHost, RexHosts, RexRunner,
    RexStream, local_rex_dial,
};
use muxus_ssh::connection::{ConnectionLeaseOwner, ManagedConnection};

use crate::adapters::ConnectionCommand;
use crate::backend::{Backend, Shared};
use crate::environments::EnvironmentSource;
use crate::environments::probe::{
    Probe, ProbeResult, ProbeRunner, local_probe_runner, probe_failure, remote_probe_runner,
    script_probe_runner,
};
use crate::error::{ApiError, ApiResult};

/// The key of this computer's own server among the hosts.
pub(crate) const LOCAL_HOST_KEY: &str = "local";

/// The Rex servers Muxus knows of, for the routes and for the tabs attached to their terminals.
pub(crate) struct RexService {
    pub hosts: Arc<RexHosts>,
    /// Connections whose end is being watched, to forget their Rex server with them.
    watched: Mutex<HashSet<String>>,
}

impl RexService {
    pub fn new(app_version: &str) -> Self {
        Self {
            hosts: Arc::new(RexHosts::new(RexClientInfo {
                name: "Muxus".into(),
                version: app_version.to_string(),
                label: None,
            })),
            watched: Mutex::new(HashSet::new()),
        }
    }

    pub fn close(&self) {
        self.hosts.close();
    }

    /// Forget a connection's server once the connection is gone. A connection is watched once.
    pub fn watch(self: &Arc<Self>, connection: &Arc<ManagedConnection>) {
        let id = connection.id.clone();
        let first = self
            .watched
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(id.clone());
        if !first {
            return;
        }
        let service = self.clone();
        let connection = connection.clone();
        tokio::spawn(async move {
            connection.closed().await;
            service
                .watched
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(&id);
            service.hosts.forget(&id);
        });
    }
}

/// How a probe ended, as `muxus-rex` reads it.
pub(crate) fn command_result(result: ProbeResult) -> RexCommandResult {
    let failure = probe_failure(Some(&result));
    match result {
        ProbeResult::Missing => RexCommandResult::Missing,
        ProbeResult::Ran {
            exit_code,
            stdout,
            stderr,
        } => RexCommandResult::Ran {
            exit_code,
            stdout,
            stderr,
            failure,
        },
    }
}

/// A host's `rex` command through the runner that runs its probes.
pub(crate) fn rex_runner(run: ProbeRunner) -> RexRunner {
    Arc::new(move |command: RexCommand| {
        let run = run.clone();
        Box::pin(async move {
            let mut results = run(vec![Probe::new(command.id, command.argv)]).await?;
            Ok(results.remove(command.id).map(command_result))
        })
    })
}

/// Streams to a Rex socket on the far side of an SSH connection, as `ssh -L` would open them.
pub(crate) fn ssh_rex_dial(connection: Arc<ManagedConnection>, socket: &str) -> RexDial {
    let socket = socket.to_string();
    Arc::new(move || {
        let connection = connection.clone();
        let socket = socket.clone();
        Box::pin(async move {
            match connection.open_unix(&socket).await {
                Ok(channel) => Ok(Box::new(channel.into_stream()) as RexStream),
                Err(error) => Err(RexError::connection(ssh_dial_failure(
                    &socket,
                    &error.to_string(),
                ))),
            }
        })
    })
}

/// Why a channel to the socket did not open. OpenSSH refuses a channel it is configured not
/// to open with the same "connect failed" it answers when nothing listens on the socket. The
/// host has just said its server runs there, so the setting is named too.
pub(crate) fn ssh_dial_failure(socket: &str, message: &str) -> String {
    let said = message.to_lowercase();
    let refused = [
        "prohibited",
        "disabled",
        "open fail",
        "connect failed",
        "connectfailed",
    ]
    .iter()
    .any(|word| said.contains(word));
    if refused {
        format!(
            "The SSH server did not open a connection to the Rex socket {socket}. It has to allow connections to Unix sockets (AllowStreamLocalForwarding in sshd_config)."
        )
    } else {
        format!("Could not reach the Rex socket {socket} over SSH: {message}")
    }
}

/// Runs this computer's own tools, for the Workloads panel and for Rex. A backend told which
/// `rex` to ask (`BackendOptions::rex_program`) asks that one wherever a command names `rex`,
/// and no other: a test's backend never finds the one on the PATH.
pub(crate) fn local_probes(shared: &Shared) -> ProbeRunner {
    let run = local_probe_runner(Some(shared.local_environment().vars));
    let Some(program) = &shared.config.rex_program else {
        return run;
    };
    let program = program.to_string_lossy().into_owned();
    Arc::new(move |mut probes: Vec<Probe>| {
        for probe in &mut probes {
            if let Some(name) = probe.argv.first_mut()
                && name == "rex"
            {
                name.clone_from(&program);
            }
        }
        run(probes)
    })
}

/// This computer's own server.
pub(crate) fn local_rex_host(shared: &Shared) -> RexHost {
    RexHost {
        key: LOCAL_HOST_KEY.into(),
        run: rex_runner(local_probes(shared)),
        dial: Some(Arc::new(local_rex_dial)),
    }
}

/// Where sessions inside a WSL distribution come in (`wslTargetOf` and `wslRexHost` in
/// `server/src/local/wsl-hosts.ts`). On Windows a local profile that launches `wsl.exe`
/// names a distribution, whose Rex server is a host of its own, reached through `wsl.exe`
/// running a relay to the socket. Nothing reaches into a distribution yet, so no profile
/// names one and every local profile is this computer's own server.
pub(crate) fn wsl_rex_host(_profile: &LocalProfile) -> Option<RexHost> {
    None
}

/// The server on the far end of one of Muxus's own SSH connections.
pub(crate) fn ssh_rex_host(connection: &Arc<ManagedConnection>) -> RexHost {
    let dialed = connection.clone();
    RexHost {
        key: connection.id.clone(),
        run: rex_runner(remote_probe_runner(Arc::new(ConnectionCommand(
            connection.clone(),
        )))),
        dial: Some(Arc::new(move |socket: &str| {
            ssh_rex_dial(dialed.clone(), socket)
        })),
    }
}

/// A host whose commands run over the user's own ssh (system OpenSSH): its `rex` answers,
/// but a Rex socket needs a channel of Muxus's own.
pub(crate) fn command_rex_host(key: &str, run: ProbeRunner) -> RexHost {
    RexHost {
        key: key.to_string(),
        run: rex_runner(run),
        dial: None,
    }
}

/// A host for `source`, with whatever keeps its connection while it is used.
struct Reached {
    host: RexHost,
    release: Option<Box<dyn FnOnce() + Send>>,
}

impl Reached {
    fn release(self) {
        if let Some(release) = self.release {
            release();
        }
    }
}

fn reach(shared: &Arc<Shared>, source: &EnvironmentSource) -> ApiResult<Reached> {
    match source {
        EnvironmentSource::Local => Ok(Reached {
            host: local_rex_host(shared),
            release: None,
        }),
        EnvironmentSource::Ssh { conn_id } => {
            if let Some(lease) = shared.connections.system_sessions().acquire(conn_id) {
                // Commands run over the user's ssh; a Rex socket needs a channel of Muxus's own.
                let session = lease.connection().clone();
                return Ok(Reached {
                    host: command_rex_host(
                        conn_id,
                        script_probe_runner(move |script| {
                            let session = session.clone();
                            async move { session.run_script(&script).await }
                        }),
                    ),
                    release: Some(Box::new(move || lease.release())),
                });
            }
            let lease = shared
                .connections
                .acquire(conn_id, ConnectionLeaseOwner::Environments)
                .ok_or_else(|| ApiError::not_found("connection not found"))?;
            shared.rex.watch(lease.connection());
            Ok(Reached {
                host: ssh_rex_host(lease.connection()),
                release: Some(Box::new(move || lease.release())),
            })
        }
        // A distribution's Rex is reached through what keeps the distributions (the WSL
        // hosts feature); until that is here the answer is a stopped distribution's.
        EnvironmentSource::Wsl { distribution } => {
            Err(crate::routes::environments::wsl_unreachable(distribution))
        }
    }
}

impl Backend {
    /// The Rex half of `GET /api/environments/{local,ssh/:connId}/sessions`: what the host's
    /// Rex server keeps running, for a list that keeps its sessions current. It is read over
    /// a connection that stays open between requests, without running a command once the
    /// server's address is known.
    pub async fn rex_sessions(&self, source: EnvironmentSource) -> ApiResult<RexReadingResponse> {
        self.run(move |shared| async move {
            let reached = reach(&shared, &source)?;
            let reading = shared.rex.hosts.read(&reached.host, None).await;
            reached.release();
            reading.map_err(|error| ApiError::internal(error.message))
        })
        .await
    }

    /// `POST …/actions` with `kind: "rex"`: start the server, start a session, a window or a
    /// split, rename, close, end. What the server refuses is an answer, not an error.
    pub async fn rex_action(
        &self,
        source: EnvironmentSource,
        mut action: RexAction,
    ) -> ApiResult<KeptActionResponse> {
        use muxus_core::validate::Validate;
        action
            .validate_at("")
            .map_err(|error| ApiError::bad_request(error.to_string()))?;
        self.run(move |shared| async move {
            let reached = reach(&shared, &source)?;
            let done = shared.rex.hosts.act(&reached.host, &action).await;
            reached.release();
            Ok(done.unwrap_or_else(|error| KeptActionResponse {
                ok: false,
                output: error.message,
                made: None,
            }))
        })
        .await
    }
}

#[cfg(test)]
mod tests;
