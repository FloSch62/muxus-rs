//! One reader of host statistics for everything that shows them, the status bar and the host
//! monitor (`server/src/stats/host-stats-reader.ts`). Readers asking about the same host at the
//! same moment share one script run, and so one exec channel, instead of opening one each.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Instant;

use async_trait::async_trait;
use futures_util::FutureExt;
use futures_util::future::{BoxFuture, Shared};
use muxus_core::api::{HostStatsResponse, HostStatsSample};
use muxus_ssh::connection::{ConnectionLeaseOwner, SshConnectionManager};

use super::{
    HostStatsDetail, HostStatsReading, RemoteCommand, host_stats_script, read_host_stats_with,
    read_local_host_stats, read_remote_host_stats,
};

/// What asking a host for its statistics came to.
#[derive(Debug, Clone, PartialEq)]
pub enum HostStatsOutcome {
    Ok {
        sample: Box<HostStatsSample>,
        /// How long the host took to start answering, in milliseconds.
        latency_ms: Option<u64>,
    },
    /// Not asked: the server on this connection never ran a command for Muxus. Some network
    /// devices drop the whole connection when a second channel asks to run one, so only an
    /// explicit request reaches such a host.
    Idle,
    /// Asked, and no POSIX shell answered. It is not asked again on this connection.
    Unsupported,
    /// A host that runs commands said nothing in time: busy, not unable.
    Timeout,
}

/// Why a reading failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadError {
    /// The connection is gone (the route's 404).
    NotFound,
    /// The host refused the channel, or the run failed.
    Failed(String),
}

impl std::fmt::Display for ReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReadError::NotFound => f.write_str("connection not found"),
            ReadError::Failed(message) => f.write_str(message),
        }
    }
}

pub type ReadResult = Result<HostStatsOutcome, ReadError>;

/// A reading of the far end of a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HostStatsRequest {
    pub disk_io: bool,
    pub gpu: bool,
    /// The user asked for this host by name, so it is read even though no command ran on the
    /// connection yet. A connection whose shell already showed that the host runs none is still
    /// left alone.
    pub force: bool,
}

impl HostStatsRequest {
    pub fn detail(&self) -> HostStatsDetail {
        HostStatsDetail {
            disk_io: self.disk_io,
            gpu: self.gpu,
        }
    }
}

/// A live built-in connection, under a lease of the reader's own that dropping releases.
pub trait StatsConnection: Send + Sync {
    fn id(&self) -> &str;
    /// Who and where the connection goes, the same for the next connection to that host.
    fn identity(&self) -> String;
    fn ran_command(&self) -> bool;
    fn commands_declined(&self) -> bool;
    fn remote(&self) -> &dyn RemoteCommand;
    /// Completes when the connection closes; holds no lease.
    fn closed(&self) -> BoxFuture<'static, ()>;
}

/// A system OpenSSH session, under a lease of the reader's own that dropping releases.
#[async_trait]
pub trait StatsSystemSession: Send + Sync {
    fn id(&self) -> &str;
    async fn runs_commands(&self) -> Result<bool, String>;
    async fn run_script(&self, script: &str) -> Result<String, String>;
    /// Completes when the session ends; holds no lease.
    fn closed(&self) -> BoxFuture<'static, ()>;
}

pub trait HostStatsSources: Send + Sync {
    fn acquire(&self, conn_id: &str) -> Option<Box<dyn StatsConnection>>;
    fn acquire_system(&self, conn_id: &str) -> Option<Box<dyn StatsSystemSession>>;
}

/// Runs the script on this computer.
pub type LocalReader = Arc<dyn Fn(String) -> BoxFuture<'static, HostStatsSample> + Send + Sync>;

/// `profileId\nuser@host:port`.
pub fn host_identity(profile_id: Option<&str>, user: &str, host: &str, port: u16) -> String {
    format!("{}\n{user}@{host}:{port}", profile_id.unwrap_or(""))
}

/// A richer reading answers a plainer request too, never the other way round.
fn detail_rank(detail: HostStatsDetail) -> u8 {
    u8::from(detail.disk_io) | (u8::from(detail.gpu) << 1)
}

fn covers(have: u8, want: u8) -> bool {
    have & want == want
}

struct Pending {
    id: u64,
    rank: u8,
    reading: Shared<BoxFuture<'static, ReadResult>>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

struct Inner {
    sources: Arc<dyn HostStatsSources>,
    read_local: LocalReader,
    in_flight: Mutex<HashMap<String, Vec<Pending>>>,
    next_id: AtomicU64,
    /// Connections that answered without the script's markers.
    unsupported: Mutex<HashSet<String>>,
    /// Hosts that closed the connection when asked by name, by who and where they are. A
    /// connection dialed again for the same host is not asked again.
    refused: Mutex<HashSet<String>>,
}

/// See the module documentation. Cheap to clone; clones share their state.
#[derive(Clone)]
pub struct HostStatsReader {
    inner: Arc<Inner>,
}

impl HostStatsReader {
    pub fn new(sources: Arc<dyn HostStatsSources>) -> Self {
        Self::with_local_reader(
            sources,
            Arc::new(|script| read_local_host_stats(script).boxed()),
        )
    }

    pub fn with_local_reader(sources: Arc<dyn HostStatsSources>, read_local: LocalReader) -> Self {
        Self {
            inner: Arc::new(Inner {
                sources,
                read_local,
                in_flight: Mutex::default(),
                next_id: AtomicU64::new(0),
                unsupported: Mutex::default(),
                refused: Mutex::default(),
            }),
        }
    }

    /// The computer running the Muxus backend.
    pub async fn local(&self, detail: HostStatsDetail) -> ReadResult {
        let read_local = self.inner.read_local.clone();
        self.shared("local".into(), detail, async move {
            Ok(HostStatsOutcome::Ok {
                sample: Box::new(read_local(host_stats_script(detail)).await),
                latency_ms: None,
            })
        })
        .await
    }

    /// The far end of a live connection. Fails with [`ReadError::NotFound`] when the connection
    /// is gone, and with the channel's own error when the host refuses to open one.
    pub async fn ssh(&self, conn_id: &str, request: HostStatsRequest) -> ReadResult {
        if lock(&self.inner.unsupported).contains(conn_id) {
            return Ok(HostStatsOutcome::Unsupported);
        }
        // A forced reading is not shared with one that may have skipped the host.
        let key = format!("ssh:{conn_id}{}", if request.force { ":force" } else { "" });
        let inner = self.inner.clone();
        let conn_id = conn_id.to_string();
        self.shared(key, request.detail(), async move {
            read_ssh(&inner, &conn_id, request).await
        })
        .await
    }

    /// Forget that a host could not answer, because the user asked for it again. The next
    /// reading on this connection asks the host once more.
    pub fn retry(&self, conn_id: &str) {
        lock(&self.inner.unsupported).remove(conn_id);
        if let Some(lease) = self.inner.sources.acquire(conn_id) {
            lock(&self.inner.refused).remove(&lease.identity());
        }
    }

    fn shared(
        &self,
        key: String,
        detail: HostStatsDetail,
        read: impl Future<Output = ReadResult> + Send + 'static,
    ) -> Shared<BoxFuture<'static, ReadResult>> {
        let rank = detail_rank(detail);
        let mut in_flight = lock(&self.inner.in_flight);
        let pending = in_flight.entry(key.clone()).or_default();
        if let Some(running) = pending.iter().find(|entry| covers(entry.rank, rank)) {
            return running.reading.clone();
        }
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let weak = Arc::downgrade(&self.inner);
        // Run apart from whoever asked, so a reader that stops waiting neither cancels the
        // reading for the others nor leaves it listed as running.
        let task = tokio::spawn(async move {
            let result = read.await;
            if let Some(inner) = weak.upgrade() {
                let mut in_flight = lock(&inner.in_flight);
                if let Some(pending) = in_flight.get_mut(&key) {
                    pending.retain(|entry| entry.id != id);
                    if pending.is_empty() {
                        in_flight.remove(&key);
                    }
                }
            }
            result
        });
        let reading = async move {
            task.await
                .unwrap_or_else(|error| Err(ReadError::Failed(error.to_string())))
        }
        .boxed()
        .shared();
        pending.push(Pending {
            id,
            rank,
            reading: reading.clone(),
        });
        reading
    }
}

async fn read_ssh(inner: &Arc<Inner>, conn_id: &str, request: HostStatsRequest) -> ReadResult {
    let script = host_stats_script(request.detail());
    if let Some(system) = inner.sources.acquire_system(conn_id) {
        if !system.runs_commands().await.map_err(ReadError::Failed)? {
            return Ok(HostStatsOutcome::Idle);
        }
        let started_at = Instant::now();
        let session = system.as_ref();
        let reading = read_host_stats_with(
            |script| async move { session.run_script(&script).await },
            &script,
        )
        .await
        .map_err(ReadError::Failed)?;
        // Only the whole run can be timed here: `ssh` starts and ends inside it.
        let elapsed = started_at.elapsed().as_secs_f64() * 1000.0;
        return Ok(outcome(
            inner,
            system.id(),
            system.closed(),
            reading,
            Some(elapsed),
        ));
    }
    let lease = inner.sources.acquire(conn_id).ok_or(ReadError::NotFound)?;
    if lease.ran_command() {
        let reading = read_remote_host_stats(lease.remote(), &script)
            .await
            .map_err(ReadError::Failed)?;
        if reading == (HostStatsReading::Unsupported { timed_out: true }) {
            return Ok(HostStatsOutcome::Timeout);
        }
        return Ok(outcome(inner, lease.id(), lease.closed(), reading, None));
    }
    let identity = lease.identity();
    if lease.commands_declined() || lock(&inner.refused).contains(&identity) {
        return Ok(HostStatsOutcome::Unsupported);
    }
    if !request.force {
        return Ok(HostStatsOutcome::Idle);
    }
    // Nothing is known about this host yet, and one reading tells. Whatever goes wrong, it is
    // not tried again: not on this connection, and not on the next one to the same host.
    match read_remote_host_stats(lease.remote(), &script).await {
        Ok(reading) => {
            if matches!(reading, HostStatsReading::Unsupported { .. }) {
                lock(&inner.refused).insert(identity);
            }
            Ok(outcome(inner, lease.id(), lease.closed(), reading, None))
        }
        Err(error) => {
            lock(&inner.refused).insert(identity);
            Err(ReadError::Failed(error))
        }
    }
}

fn outcome(
    inner: &Arc<Inner>,
    conn_id: &str,
    closed: BoxFuture<'static, ()>,
    reading: HostStatsReading,
    latency_ms: Option<f64>,
) -> HostStatsOutcome {
    match reading {
        HostStatsReading::Unsupported { .. } => {
            if lock(&inner.unsupported).insert(conn_id.to_string()) {
                let weak: Weak<Inner> = Arc::downgrade(inner);
                let conn_id = conn_id.to_string();
                tokio::spawn(async move {
                    closed.await;
                    if let Some(inner) = weak.upgrade() {
                        lock(&inner.unsupported).remove(&conn_id);
                    }
                });
            }
            HostStatsOutcome::Unsupported
        }
        HostStatsReading::Supported {
            sample,
            latency_ms: measured,
        } => HostStatsOutcome::Ok {
            sample,
            latency_ms: measured.or(latency_ms).map(|ms| ms.round() as u64),
        },
    }
}

/// The status bar's answer for one outcome.
pub fn host_stats_response(outcome: &HostStatsOutcome, sampled_at_ms: i64) -> HostStatsResponse {
    match outcome {
        HostStatsOutcome::Ok { sample, .. } => HostStatsResponse::Ok {
            sampled_at: sampled_at_ms,
            sample: sample.as_ref().clone(),
        },
        _ => HostStatsResponse::Unsupported {
            message: "The host does not run the statistics command.".into(),
        },
    }
}

// --- the app's live connections ---------------------------------------------------------------

/// The reader's sources over the connection manager, each reading under a lease of its own.
pub struct ManagerSources(pub SshConnectionManager);

struct ManagedStatsConnection {
    _lease: muxus_ssh::connection::TransportLease<muxus_ssh::connection::ManagedConnection>,
    command: crate::adapters::ConnectionCommand,
}

impl StatsConnection for ManagedStatsConnection {
    fn id(&self) -> &str {
        &self.command.0.id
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

    fn closed(&self) -> BoxFuture<'static, ()> {
        let connection = self.command.0.clone();
        async move {
            connection.closed().await;
        }
        .boxed()
    }
}

struct SystemStatsSession(muxus_ssh::system_openssh::SystemOpenSshLease);

#[async_trait]
impl StatsSystemSession for SystemStatsSession {
    fn id(&self) -> &str {
        &self.0.connection().id
    }

    async fn runs_commands(&self) -> Result<bool, String> {
        self.0.connection().runs_commands().await
    }

    async fn run_script(&self, script: &str) -> Result<String, String> {
        self.0.connection().run_script(script).await
    }

    fn closed(&self) -> BoxFuture<'static, ()> {
        let session = self.0.connection().clone();
        async move { session.closed().await }.boxed()
    }
}

impl HostStatsSources for ManagerSources {
    fn acquire(&self, conn_id: &str) -> Option<Box<dyn StatsConnection>> {
        let lease = self.0.acquire(conn_id, ConnectionLeaseOwner::Stats)?;
        let command = crate::adapters::ConnectionCommand(lease.connection().clone());
        Some(Box::new(ManagedStatsConnection {
            _lease: lease,
            command,
        }))
    }

    fn acquire_system(&self, conn_id: &str) -> Option<Box<dyn StatsSystemSession>> {
        let lease = self.0.system_sessions().acquire(conn_id)?;
        Some(Box::new(SystemStatsSession(lease)))
    }
}
