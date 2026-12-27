//! The Rex servers of the hosts Muxus is connected to (`server/src/rex/hosts.ts`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use muxus_core::rex::{KeptActionResponse, RexAction, RexReadingResponse};

use crate::protocol::{RexClientInfo, RexDial, RexError};
use crate::server::{
    RexCommandResult, RexObservers, RexRunner, RexServerStatus, parse_rex_status,
    read_rex_sessions, rex_environment, rex_server_status, run_rex_action, start_rex_server,
};

/// Opens streams to a socket on the host.
pub type RexHostDial = Arc<dyn Fn(&str) -> RexDial + Send + Sync>;

/// How Muxus reaches one host's Rex server: `run` asks the host's `rex` where it listens,
/// `dial` opens streams to that socket. A host Muxus can run commands on but cannot open
/// sockets on has no `dial`.
#[derive(Clone)]
pub struct RexHost {
    /// Names the host's connection: `local`, or the id of an SSH connection.
    pub key: String,
    pub run: RexRunner,
    pub dial: Option<RexHostDial>,
}

const NO_DIAL: &str = "Rex is reached through Muxus's own SSH connection, which this host is set up not to use (system OpenSSH).";

/// How [`RexHosts::dial`] looks for the server.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RexDialOptions {
    /// Start a server that is not running, for a tab that wants a terminal there.
    pub start: bool,
    /// Ask the host again instead of going by what it last said.
    pub fresh: bool,
}

/// The Rex servers of the hosts Muxus is connected to: where each listens, and one shared
/// connection to each for reading its sessions and acting on them. Terminals open
/// connections of their own.
pub struct RexHosts {
    client: RexClientInfo,
    observers: RexObservers,
    /// What each host's `rex` last said, so reading again needs no command.
    known: Mutex<HashMap<String, RexServerStatus>>,
    /// What each host's tabs hold while they look for their terminals, one at a time.
    queues: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn observer_key(host: &RexHost, socket: &str) -> String {
    format!("{}\n{socket}", host.key)
}

impl RexHosts {
    pub fn new(client: RexClientInfo) -> Self {
        Self {
            observers: RexObservers::new(client.clone()),
            client,
            known: Mutex::new(HashMap::new()),
            queues: Mutex::new(HashMap::new()),
        }
    }

    pub fn client(&self) -> &RexClientInfo {
        &self.client
    }

    fn remember(&self, host: &RexHost, status: &RexServerStatus) {
        lock(&self.known).insert(host.key.clone(), status.clone());
    }

    /// Read a host's sessions. `probed` is the status command's result when a caller already ran it.
    pub async fn read(
        &self,
        host: &RexHost,
        probed: Option<&RexCommandResult>,
    ) -> Result<RexReadingResponse, RexError> {
        let mut status = match probed {
            Some(probed) => Some(parse_rex_status(Some(probed))),
            None => lock(&self.known).get(&host.key).cloned(),
        };
        let mut attempt = 0;
        loop {
            let current = match status.take() {
                Some(status) => status,
                None => rex_server_status(&host.run).await?,
            };
            self.remember(host, &current);
            if !current.installed {
                return Ok(RexReadingResponse::default());
            }
            if let Some(problem) = &current.problem {
                return Ok(RexReadingResponse {
                    environment: Some(rex_environment(&current, Vec::new())),
                    problem: Some(problem.clone()),
                });
            }
            let Some(socket) = current.socket.as_deref().filter(|_| current.running) else {
                let stopped = RexServerStatus {
                    running: false,
                    ..current
                };
                return Ok(RexReadingResponse {
                    environment: Some(rex_environment(&stopped, Vec::new())),
                    problem: None,
                });
            };
            let Some(dial) = &host.dial else {
                return Ok(RexReadingResponse {
                    environment: None,
                    problem: Some(NO_DIAL.into()),
                });
            };
            let read = self
                .observers
                .with(
                    &observer_key(host, socket),
                    &dial(socket),
                    async |control| read_rex_sessions(&control).await,
                )
                .await;
            match read {
                Ok(sessions) => {
                    return Ok(RexReadingResponse {
                        environment: Some(rex_environment(&current, sessions)),
                        problem: None,
                    });
                }
                // What was remembered may be out of date: the server stopped, or moved.
                Err(error) if attempt == 0 && probed.is_none() && error.is_connection() => {
                    attempt += 1;
                }
                Err(error) => {
                    return Ok(RexReadingResponse {
                        environment: Some(rex_environment(&current, Vec::new())),
                        problem: Some(error.message),
                    });
                }
            }
        }
    }

    pub async fn act(
        &self,
        host: &RexHost,
        action: &RexAction,
    ) -> Result<KeptActionResponse, RexError> {
        if matches!(action, RexAction::StartServer) {
            let status = start_rex_server(&host.run).await?;
            self.remember(host, &status);
            let failed = |output: String| KeptActionResponse {
                ok: false,
                output,
                made: None,
            };
            if !status.installed {
                return Ok(failed("rex is not installed on this host".into()));
            }
            return Ok(if status.running && status.problem.is_none() {
                KeptActionResponse {
                    ok: true,
                    output: String::new(),
                    made: None,
                }
            } else {
                failed(
                    status
                        .problem
                        .unwrap_or_else(|| "The server did not start.".into()),
                )
            });
        }
        let dial = self.dial(host, RexDialOptions::default()).await?;
        let socket = lock(&self.known)
            .get(&host.key)
            .and_then(|status| status.socket.clone())
            .unwrap_or_default();
        self.observers
            .with(&observer_key(host, &socket), &dial, async |control| {
                run_rex_action(&control, action).await
            })
            .await
    }

    /// Streams to a host's server, for a terminal.
    pub async fn dial(&self, host: &RexHost, options: RexDialOptions) -> Result<RexDial, RexError> {
        let mut status = if options.fresh {
            None
        } else {
            lock(&self.known).get(&host.key).cloned()
        }
        .filter(|status| status.running && status.socket.is_some());
        let mut status = match status.take() {
            Some(status) => status,
            None => rex_server_status(&host.run).await?,
        };
        if status.installed && !status.running && status.problem.is_none() && options.start {
            status = start_rex_server(&host.run).await?;
        }
        self.remember(host, &status);
        if !status.installed {
            return Err(RexError::new(
                "Rex is not installed on this host: there is no rex on its PATH, in ~/.local/bin or in the Rex app for macOS.",
                "not_found",
            ));
        }
        if let Some(problem) = &status.problem {
            return Err(RexError::connection(format!(
                "Rex on this host: {problem}."
            )));
        }
        let Some(socket) = status.socket.as_deref().filter(|_| status.running) else {
            return Err(RexError::new(
                "No Rex server is running on this host.",
                "not_found",
            ));
        };
        match &host.dial {
            Some(dial) => Ok(dial(socket)),
            None => Err(RexError::new(NO_DIAL, "not_supported")),
        }
    }

    /// What a host's tabs hold, one after another, while they look for their terminals. Tabs
    /// that open together then never both start the session, or the terminal, that is
    /// missing.
    pub fn exclusive(&self, key: &str) -> Arc<tokio::sync::Mutex<()>> {
        lock(&self.queues)
            .entry(key.to_string())
            .or_default()
            .clone()
    }

    /// Forget a host whose connection is gone.
    pub fn forget(&self, key: &str) {
        lock(&self.known).remove(key);
        lock(&self.queues).remove(key);
        self.observers.drop_host(&format!("{key}\n"));
    }

    pub fn close(&self) {
        self.observers.close();
    }
}
