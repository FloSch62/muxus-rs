//! Who is asked for statistics, and readers sharing one run
//! (`server/src/stats/host-stats-reader.ts`).

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Instant;

use async_trait::async_trait;
use futures_util::future::{BoxFuture, FutureExt, Shared};
use muxus_core::api::{HostStatsResponse, HostStatsSample};
use muxus_ssh::connection::manager::ConnectionLease;
use muxus_ssh::connection::{ConnectionLeaseOwner, SshConnectionManager};
use muxus_ssh::system_openssh::SystemOpenSshLease;

use super::{
    HostStatsDetail, HostStatsReading, RemoteCommand, host_stats_script, read_host_stats_with,
    read_local_host_stats, read_remote_host_stats,
};
use crate::adapters::ConnectionCommand;
use crate::error::{ApiError, ApiResult};

/// What asking a host for its statistics came to.
#[derive(Debug, Clone, PartialEq)]
pub enum HostStatsOutcome {
    Ok {
        sample: Box<HostStatsSample>,
        latency_ms: Option<u64>,
    },
    /// Not asked: the server on this connection never ran a command for Muxus.
    /// Some network devices drop the whole connection when a second channel
    /// asks to run one, so only an explicit request reaches such a host.
    Idle,
    /// Asked, and no POSIX shell answered. It is not asked again on this connection.
    Unsupported,
    /// A host that runs commands said nothing in time: busy, not unable.
    Timeout,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HostStatsRequest {
    pub detail: HostStatsDetail,
    /// The user asked for this host by name, so it is read even though no
    /// command ran on the connection yet. A connection whose shell already
    /// showed that the host runs none is still left alone.
    pub force: bool,
}

/// Whether a connection has closed, asked after its lease went back.
pub type ClosedProbe = Arc<dyn Fn() -> bool + Send + Sync>;

/// A leased transport of the built-in client. Dropping it gives the lease back.
pub trait LeasedTransport: Send + Sync {
    fn id(&self) -> String;
    /// Who and where the connection goes: see [`host_identity`].
    fn identity(&self) -> String;
    /// The server ran a command for Muxus on this connection.
    fn ran_command(&self) -> bool;
    /// The host showed that it is not one to ask.
    fn commands_declined(&self) -> bool;
    fn remote(&self) -> &dyn RemoteCommand;
    fn closed_probe(&self) -> ClosedProbe;
}

/// A leased session of the computer's `ssh` program. Dropping it gives the lease back.
#[async_trait]
pub trait LeasedSystemSession: Send + Sync {
    fn id(&self) -> String;
    async fn runs_commands(&self) -> Result<bool, String>;
    async fn run_script(&self, script: String) -> Result<String, String>;
    fn closed_probe(&self) -> ClosedProbe;
}

pub trait HostStatsSources: Send + Sync {
    fn acquire(&self, conn_id: &str) -> Option<Box<dyn LeasedTransport>>;
    fn acquire_system(&self, conn_id: &str) -> Option<Box<dyn LeasedSystemSession>>;
}

/// Who and where a connection goes, the same for the next connection to that host.
pub fn host_identity(profile_id: Option<&str>, user: &str, host: &str, port: u16) -> String {
    format!("{}\n{user}@{host}:{port}", profile_id.unwrap_or_default())
}

type Reading = Shared<BoxFuture<'static, ApiResult<HostStatsOutcome>>>;
type LocalRead = Box<dyn Fn(String) -> BoxFuture<'static, HostStatsSample> + Send + Sync>;

struct Pending {
    token: u64,
    rank: u8,
    reading: Reading,
}

/// A richer reading answers a plainer request too, never the other way round.
fn detail_rank(detail: HostStatsDetail) -> u8 {
    u8::from(detail.disk_io) + if detail.gpu { 2 } else { 0 }
}

fn covers(have: u8, want: u8) -> bool {
    have & want == want
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

struct Inner {
    sources: Box<dyn HostStatsSources>,
    read_local: LocalRead,
    in_flight: Mutex<HashMap<String, Vec<Pending>>>,
    next_token: AtomicU64,
    /// Connections that answered without the script's markers, until they close.
    unsupported: Mutex<HashMap<String, ClosedProbe>>,
    /// Hosts that closed the connection when asked by name, by who and where
    /// they are. A connection dialed again for the same host is not asked again.
    refused: Mutex<HashSet<String>>,
}

/// Takes a reading out of the ones in flight when its run ends, however it ends.
struct Clear {
    inner: Weak<Inner>,
    key: String,
    token: u64,
}

impl Drop for Clear {
    fn drop(&mut self) {
        let Some(inner) = self.inner.upgrade() else {
            return;
        };
        let mut in_flight = lock(&inner.in_flight);
        if let Some(pending) = in_flight.get_mut(&self.key) {
            pending.retain(|entry| entry.token != self.token);
            if pending.is_empty() {
                in_flight.remove(&self.key);
            }
        }
    }
}

/// Reads host statistics for everything that shows them: the status bar and
/// the monitor. Readers asking about the same host at the same moment share
/// one script run, and so one exec channel, instead of opening one each.
///
/// Readings start when they are asked for and run on the Tokio runtime of the
/// caller, to their end even when the caller stops waiting: a lease always
/// goes back, and what was learned about the host is kept.
#[derive(Clone)]
pub struct HostStatsReader {
    inner: Arc<Inner>,
}

impl HostStatsReader {
    pub fn new(sources: impl HostStatsSources + 'static) -> Self {
        Self::with_local_reader(sources, |script| async move {
            read_local_host_stats(&script).await
        })
    }

    /// A reader that reads this computer through `read_local`, given the script to run.
    pub fn with_local_reader<F, Fut>(
        sources: impl HostStatsSources + 'static,
        read_local: F,
    ) -> Self
    where
        F: Fn(String) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = HostStatsSample> + Send + 'static,
    {
        Self {
            inner: Arc::new(Inner {
                sources: Box::new(sources),
                read_local: Box::new(move |script| read_local(script).boxed()),
                in_flight: Mutex::default(),
                next_token: AtomicU64::new(0),
                unsupported: Mutex::default(),
                refused: Mutex::default(),
            }),
        }
    }

    /// The computer running the Muxus backend.
    pub fn local(
        &self,
        detail: HostStatsDetail,
    ) -> impl Future<Output = ApiResult<HostStatsOutcome>> + Send + 'static {
        let read = (self.inner.read_local)(host_stats_script(detail));
        self.shared("local".into(), detail, async move {
            Ok(HostStatsOutcome::Ok {
                sample: Box::new(read.await),
                latency_ms: None,
            })
        })
    }

    /// The far end of a live connection. Fails with a 404 when the connection
    /// is gone, and with the channel's own error when the host refuses to
    /// open one.
    pub fn ssh(
        &self,
        conn_id: &str,
        request: HostStatsRequest,
    ) -> impl Future<Output = ApiResult<HostStatsOutcome>> + Send + 'static {
        if self.is_unsupported(conn_id) {
            return async { Ok(HostStatsOutcome::Unsupported) }.boxed().shared();
        }
        // A forced reading is not shared with one that may have skipped the host.
        let key = format!("ssh:{conn_id}{}", if request.force { ":force" } else { "" });
        let reader = self.clone();
        let conn_id = conn_id.to_string();
        self.shared(key, request.detail, async move {
            reader.read_ssh(&conn_id, request).await
        })
    }

    /// Forget that a host could not answer, because the user asked for it again.
    /// The next reading on this connection asks the host once more.
    pub fn retry(&self, conn_id: &str) {
        lock(&self.inner.unsupported).remove(conn_id);
        if let Some(lease) = self.inner.sources.acquire(conn_id) {
            lock(&self.inner.refused).remove(&lease.identity());
        }
    }

    fn shared<F>(&self, key: String, detail: HostStatsDetail, read: F) -> Reading
    where
        F: Future<Output = ApiResult<HostStatsOutcome>> + Send + 'static,
    {
        let rank = detail_rank(detail);
        let mut in_flight = lock(&self.inner.in_flight);
        let running = in_flight
            .get(&key)
            .and_then(|pending| pending.iter().find(|entry| covers(entry.rank, rank)));
        if let Some(running) = running {
            return running.reading.clone();
        }
        let token = self.inner.next_token.fetch_add(1, Ordering::Relaxed);
        let clear = Clear {
            inner: Arc::downgrade(&self.inner),
            key: key.clone(),
            token,
        };
        let (answer, answered) = tokio::sync::oneshot::channel();
        let reading = async move {
            answered.await.unwrap_or_else(|_| {
                Err(ApiError::internal(
                    "the reading ended before it had an answer",
                ))
            })
        }
        .boxed()
        .shared();
        in_flight.entry(key).or_default().push(Pending {
            token,
            rank,
            reading: reading.clone(),
        });
        // The run starts once the list is let go of. A runtime that is shutting down drops
        // the run where it is started, and with it `clear`, which takes the list itself: under
        // the lock that waited on this very thread for good.
        drop(in_flight);
        tokio::spawn(async move {
            let _clear = clear;
            let _ = answer.send(read.await);
        });
        reading
    }

    fn is_unsupported(&self, conn_id: &str) -> bool {
        let mut unsupported = lock(&self.inner.unsupported);
        match unsupported.get(conn_id) {
            Some(closed) if closed() => {
                unsupported.remove(conn_id);
                false
            }
            Some(_) => true,
            None => false,
        }
    }

    async fn read_ssh(
        &self,
        conn_id: &str,
        request: HostStatsRequest,
    ) -> ApiResult<HostStatsOutcome> {
        let script = host_stats_script(request.detail);
        if let Some(system) = self.inner.sources.acquire_system(conn_id) {
            if !system.runs_commands().await.map_err(ApiError::internal)? {
                return Ok(HostStatsOutcome::Idle);
            }
            let started_at = Instant::now();
            let reading = read_host_stats_with(|script| system.run_script(script), &script)
                .await
                .map_err(ApiError::internal)?;
            // Only the whole run can be timed here: `ssh` starts and ends inside it.
            let whole_run = started_at.elapsed().as_secs_f64() * 1000.0;
            return Ok(self.outcome(system.id(), system.closed_probe(), reading, Some(whole_run)));
        }
        let Some(lease) = self.inner.sources.acquire(conn_id) else {
            return Err(ApiError::not_found("connection not found"));
        };
        if lease.ran_command() {
            let reading = read_remote_host_stats(lease.remote(), &script)
                .await
                .map_err(ApiError::internal)?;
            if matches!(reading, HostStatsReading::Unsupported { timed_out: true }) {
                return Ok(HostStatsOutcome::Timeout);
            }
            return Ok(self.outcome(lease.id(), lease.closed_probe(), reading, None));
        }
        let identity = lease.identity();
        if lease.commands_declined() || lock(&self.inner.refused).contains(&identity) {
            return Ok(HostStatsOutcome::Unsupported);
        }
        if !request.force {
            return Ok(HostStatsOutcome::Idle);
        }
        // Nothing is known about this host yet, and one reading tells. Whatever
        // goes wrong, it is not tried again: not on this connection, and not on
        // the next one to the same host.
        match read_remote_host_stats(lease.remote(), &script).await {
            Ok(reading) => {
                if matches!(reading, HostStatsReading::Unsupported { .. }) {
                    lock(&self.inner.refused).insert(identity);
                }
                Ok(self.outcome(lease.id(), lease.closed_probe(), reading, None))
            }
            Err(message) => {
                lock(&self.inner.refused).insert(identity);
                Err(ApiError::internal(message))
            }
        }
    }

    fn outcome(
        &self,
        conn_id: String,
        closed: ClosedProbe,
        reading: HostStatsReading,
        latency_ms: Option<f64>,
    ) -> HostStatsOutcome {
        match reading {
            HostStatsReading::Unsupported { .. } => {
                let mut unsupported = lock(&self.inner.unsupported);
                // Connections that closed since are of no interest any more.
                unsupported.retain(|_, closed| !closed());
                unsupported.entry(conn_id).or_insert(closed);
                HostStatsOutcome::Unsupported
            }
            HostStatsReading::Supported {
                sample,
                latency_ms: own,
            } => HostStatsOutcome::Ok {
                sample,
                latency_ms: own.or(latency_ms).map(|ms| ms.round() as u64),
            },
        }
    }
}

/// The status bar answer for one reading (`routes/host-stats.ts`): a host that
/// was not asked gives it no more than one that could not answer.
pub fn host_stats_response(outcome: HostStatsOutcome, sampled_at_ms: i64) -> HostStatsResponse {
    match outcome {
        HostStatsOutcome::Ok { sample, .. } => HostStatsResponse::Ok {
            sampled_at: sampled_at_ms,
            sample: *sample,
        },
        _ => HostStatsResponse::Unsupported {
            message: "The host does not run the statistics command.".into(),
        },
    }
}

struct LeasedConnection {
    command: ConnectionCommand,
    _lease: ConnectionLease,
}

impl LeasedTransport for LeasedConnection {
    fn id(&self) -> String {
        self.command.0.id.clone()
    }

    fn identity(&self) -> String {
        let connection = &self.command.0;
        host_identity(
            connection.profile.profile_id.as_deref(),
            &connection.user,
            &connection.host,
            connection.port,
        )
    }

    fn ran_command(&self) -> bool {
        self.command.0.ran_command()
    }

    fn commands_declined(&self) -> bool {
        self.command.0.commands_declined()
    }

    fn remote(&self) -> &dyn RemoteCommand {
        &self.command
    }

    fn closed_probe(&self) -> ClosedProbe {
        let connection = Arc::downgrade(&self.command.0);
        Arc::new(move || {
            connection
                .upgrade()
                .is_none_or(|connection| connection.is_closed())
        })
    }
}

struct LeasedSystem(SystemOpenSshLease);

#[async_trait]
impl LeasedSystemSession for LeasedSystem {
    fn id(&self) -> String {
        self.0.connection().id.clone()
    }

    async fn runs_commands(&self) -> Result<bool, String> {
        self.0.connection().runs_commands().await
    }

    async fn run_script(&self, script: String) -> Result<String, String> {
        self.0.connection().run_script(&script).await
    }

    fn closed_probe(&self) -> ClosedProbe {
        let session = Arc::downgrade(self.0.connection());
        Arc::new(move || {
            session
                .upgrade()
                .is_none_or(|session| session.is_finished())
        })
    }
}

struct LiveConnections(SshConnectionManager);

impl HostStatsSources for LiveConnections {
    fn acquire(&self, conn_id: &str) -> Option<Box<dyn LeasedTransport>> {
        let lease = self.0.acquire(conn_id, ConnectionLeaseOwner::Stats)?;
        Some(Box::new(LeasedConnection {
            command: ConnectionCommand(lease.connection().clone()),
            _lease: lease,
        }))
    }

    fn acquire_system(&self, conn_id: &str) -> Option<Box<dyn LeasedSystemSession>> {
        let lease = self.0.system_sessions().acquire(conn_id)?;
        Some(Box::new(LeasedSystem(lease)))
    }
}

/// The reader over the backend's live connections, each reading under a lease of its own.
pub fn host_stats_reader_for(connections: SshConnectionManager) -> HostStatsReader {
    HostStatsReader::new(LiveConnections(connections))
}
