//! The host monitor's loop (`server/src/stats/host-monitor.ts`) and the stream a window
//! watches it over (`server/src/ws/host-monitor-socket.ts`).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use async_trait::async_trait;
use muxus_core::api::ConnectionInfo;
use muxus_core::host_monitor::{
    DEFAULT_HOST_MONITOR_INTERVAL_MS, HostMonitorClientMessage, HostMonitorServerMessage,
    MonitoredHost, MonitoredHostKind, MonitoredHostState,
};
use muxus_core::protocol::SshProfile;
use muxus_ssh::connection::SshConnectionManager;

use super::HostStatsDetail;
use super::reader::{HostStatsOutcome, HostStatsReader, HostStatsRequest};
use crate::backend::Backend;
use crate::error::{ApiError, ApiResult};

/// The fastest and the slowest a client may ask hosts to be read.
const MIN_INTERVAL_MS: i64 = 1_000;
const MAX_INTERVAL_MS: i64 = 300_000;
/// How often the loop looks for hosts that are due, and for new connections.
pub const MONITOR_TICK: Duration = Duration::from_millis(1_000);
/// A host's second reading comes sooner, so its rates appear right away.
const FIRST_RATE_MS: i64 = 1_000;
/// Waits after one, two, three… failed readings in a row; the last one repeats.
pub const MONITOR_RETRY_DELAYS_MS: [i64; 5] = [15_000, 30_000, 60_000, 120_000, 300_000];
/// Hosts read at the same moment by one monitor; the rest wait for the next tick.
const MAX_CONCURRENT_READINGS: usize = 8;

pub trait HostMonitorSources: Send + Sync {
    /// Live transports of the built-in client.
    fn connections(&self) -> Vec<ConnectionInfo>;
    /// Running sessions of the computer's `ssh` program, by their id.
    fn system_sessions(&self) -> Vec<(String, SshProfile)>;
}

/// Every host Muxus is connected to, one row each: tabs, split panes and
/// transports to the same place are one host. This computer comes first.
pub fn monitor_roster(sources: &dyn HostMonitorSources) -> Vec<MonitoredHost> {
    let mut hosts = vec![MonitoredHost::local()];
    let mut add =
        |id: String, conn_id: String, new: &dyn Fn(String, String) -> MonitoredHost| match hosts
            .iter_mut()
            .find(|host| host.id == id)
        {
            Some(known) => known.conn_ids.push(conn_id),
            None => hosts.push(new(id, conn_id)),
        };
    for conn in sources.connections() {
        let id = format!(
            "ssh:{}:{}@{}:{}",
            conn.profile_id.as_deref().unwrap_or_default(),
            conn.user,
            conn.host,
            conn.port
        );
        add(id, conn.id.clone(), &|id, conn_id| MonitoredHost {
            id,
            kind: MonitoredHostKind::Ssh,
            conn_ids: vec![conn_id],
            target: Some(conn.target.clone()),
            profile_id: conn.profile_id.clone().filter(|id| !id.is_empty()),
            use_config: (conn.use_config == Some(false)).then_some(false),
            host: Some(conn.host.clone()),
            port: Some(conn.port),
            user: Some(conn.user.clone()),
            system_open_ssh: None,
        });
    }
    for (session_id, profile) in sources.system_sessions() {
        // `ssh` resolves the address itself, so the dialed name is all there is.
        let id = format!(
            "system-ssh:{}:{}@{}:{}",
            profile.profile_id.as_deref().unwrap_or_default(),
            profile.user.as_deref().unwrap_or_default(),
            profile.target,
            profile
                .port
                .map(|port| port.to_string())
                .unwrap_or_default()
        );
        add(id, session_id, &|id, conn_id| MonitoredHost {
            id,
            kind: MonitoredHostKind::Ssh,
            conn_ids: vec![conn_id],
            target: Some(profile.target.clone()),
            profile_id: profile.profile_id.clone().filter(|id| !id.is_empty()),
            use_config: (profile.use_config == Some(false)).then_some(false),
            host: None,
            port: profile.port.filter(|port| *port != 0),
            user: profile.user.clone().filter(|user| !user.is_empty()),
            system_open_ssh: Some(true),
        });
    }
    hosts
}

/// What the loop reads hosts through: [`HostStatsReader`], or a stand-in.
#[async_trait]
pub trait MonitorReader: Send + Sync {
    async fn local(&self, detail: HostStatsDetail) -> ApiResult<HostStatsOutcome>;
    async fn ssh(&self, conn_id: &str, request: HostStatsRequest) -> ApiResult<HostStatsOutcome>;
    fn retry(&self, conn_id: &str);
}

#[async_trait]
impl MonitorReader for HostStatsReader {
    async fn local(&self, detail: HostStatsDetail) -> ApiResult<HostStatsOutcome> {
        HostStatsReader::local(self, detail).await
    }

    async fn ssh(&self, conn_id: &str, request: HostStatsRequest) -> ApiResult<HostStatsOutcome> {
        HostStatsReader::ssh(self, conn_id, request).await
    }

    fn retry(&self, conn_id: &str) {
        HostStatsReader::retry(self, conn_id);
    }
}

/// The time readings are stamped and scheduled with, in milliseconds.
pub trait MonitorClock: Send + Sync {
    fn now(&self) -> i64;
}

/// The computer's clock.
pub struct SystemClock;

impl MonitorClock for SystemClock {
    fn now(&self) -> i64 {
        chrono::Utc::now().timestamp_millis()
    }
}

struct HostProgress {
    /// Tells this row's progress from that of a row with the same id that came later.
    serial: u64,
    /// Not read before this time.
    due_at: i64,
    /// Readings that succeeded since the row appeared.
    readings: u32,
    /// Failed readings in a row.
    failures: usize,
    busy: bool,
    /// The set of connections that was given up on; a new one is asked again.
    gave_up_on: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
struct HostMonitorOptions {
    interval_ms: i64,
    gpu: bool,
    force: HashSet<String>,
}

/// What a window asks the monitor to watch.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WatchRequest {
    pub interval_ms: f64,
    pub gpu: Option<bool>,
    pub force: Option<Vec<String>>,
}

fn clamp_interval(interval_ms: f64) -> i64 {
    if !interval_ms.is_finite() {
        return i64::from(DEFAULT_HOST_MONITOR_INTERVAL_MS);
    }
    (interval_ms.round() as i64).clamp(MIN_INTERVAL_MS, MAX_INTERVAL_MS)
}

/// Which of two outcomes of one host says more, when none of them is a reading.
fn outcome_weight(outcome: &HostStatsOutcome) -> u8 {
    match outcome {
        HostStatsOutcome::Ok { .. } => 3,
        HostStatsOutcome::Timeout => 2,
        HostStatsOutcome::Idle => 1,
        HostStatsOutcome::Unsupported => 0,
    }
}

#[derive(Default)]
struct SessionState {
    options: Option<HostMonitorOptions>,
    ticking: bool,
    closed: bool,
    in_flight: usize,
    /// The roster the window was last sent.
    roster: Option<Vec<MonitoredHost>>,
    progress: HashMap<String, HostProgress>,
    next_serial: u64,
}

struct SessionInner {
    reader: Arc<dyn MonitorReader>,
    sources: Arc<dyn HostMonitorSources>,
    send: Box<dyn Fn(HostMonitorServerMessage) + Send + Sync>,
    clock: Arc<dyn MonitorClock>,
    state: Mutex<SessionState>,
}

/// One monitor window's loop. While it runs it reads every connected host on
/// its interval over the connection that is already there, and sends each
/// reading as it arrives, so a slow host holds nobody else up. It opens no
/// connection of its own and stops asking a host that cannot answer.
///
/// Whoever owns the session calls [`Self::tick`] every [`MONITOR_TICK`] while
/// [`Self::ticking`]; readings run as tasks of the Tokio runtime it is called on.
#[derive(Clone)]
pub struct HostMonitorSession {
    inner: Arc<SessionInner>,
}

impl HostMonitorSession {
    pub fn new(
        reader: Arc<dyn MonitorReader>,
        sources: Arc<dyn HostMonitorSources>,
        send: impl Fn(HostMonitorServerMessage) + Send + Sync + 'static,
        clock: Arc<dyn MonitorClock>,
    ) -> Self {
        Self {
            inner: Arc::new(SessionInner {
                reader,
                sources,
                send: Box::new(send),
                clock,
                state: Mutex::default(),
            }),
        }
    }

    fn state(&self) -> MutexGuard<'_, SessionState> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Start watching, or change how. Hosts are read at once after a change.
    pub fn watch(&self, request: WatchRequest) {
        {
            let mut state = self.state();
            if state.closed {
                return;
            }
            let next = HostMonitorOptions {
                interval_ms: clamp_interval(request.interval_ms),
                gpu: request.gpu == Some(true),
                force: request.force.unwrap_or_default().into_iter().collect(),
            };
            let now = self.inner.clock.now();
            // A shorter interval, a newly asked-for host or another column applies now.
            let at_once = state.options.as_ref().is_none_or(|previous| {
                previous.gpu != next.gpu
                    || previous.force.len() != next.force.len()
                    || next
                        .force
                        .iter()
                        .any(|conn_id| !previous.force.contains(conn_id))
            });
            let latest = if at_once { now } else { now + next.interval_ms };
            for progress in state.progress.values_mut() {
                progress.due_at = progress.due_at.min(latest);
            }
            state.options = Some(next);
            state.ticking = true;
            // The roster goes out again in full: the window may have just opened.
            state.roster = None;
        }
        self.tick();
    }

    /// Ask a host again that was given up on, because the user said so.
    pub fn retry(&self, id: &str) {
        let Some(host) = monitor_roster(self.inner.sources.as_ref())
            .into_iter()
            .find(|candidate| candidate.id == id)
        else {
            return;
        };
        for conn_id in &host.conn_ids {
            self.inner.reader.retry(conn_id);
        }
        if let Some(progress) = self.state().progress.get_mut(id) {
            progress.gave_up_on = None;
            progress.failures = 0;
            progress.due_at = 0;
        }
        self.tick();
    }

    pub fn close(&self) {
        let mut state = self.state();
        state.closed = true;
        state.ticking = false;
        state.progress.clear();
    }

    /// Whether the loop runs: from the first [`Self::watch`] until [`Self::close`].
    pub fn ticking(&self) -> bool {
        self.state().ticking
    }

    /// Send the roster when it changed, and start a reading of every host that is due.
    pub fn tick(&self) {
        {
            let state = self.state();
            if state.closed || state.options.is_none() {
                return;
            }
        }
        let hosts = monitor_roster(self.inner.sources.as_ref());
        let mut due = Vec::new();
        {
            let mut state = self.state();
            let Some(options) = state.options.clone().filter(|_| !state.closed) else {
                return;
            };
            if state.roster.as_ref() != Some(&hosts) {
                state.roster = Some(hosts.clone());
                (self.inner.send)(HostMonitorServerMessage::Hosts {
                    hosts: hosts.clone(),
                });
                state
                    .progress
                    .retain(|id, _| hosts.iter().any(|host| &host.id == id));
            }
            let now = self.inner.clock.now();
            for host in hosts {
                if state.in_flight >= MAX_CONCURRENT_READINGS {
                    break;
                }
                if !state.progress.contains_key(&host.id) {
                    let serial = state.next_serial;
                    state.next_serial += 1;
                    state.progress.insert(
                        host.id.clone(),
                        HostProgress {
                            serial,
                            due_at: 0,
                            readings: 0,
                            failures: 0,
                            busy: false,
                            gave_up_on: None,
                        },
                    );
                }
                let Some(progress) = state.progress.get_mut(&host.id) else {
                    continue;
                };
                if progress.busy || now < progress.due_at {
                    continue;
                }
                if progress.gave_up_on.as_deref() == Some(host.conn_ids.join(",").as_str()) {
                    continue;
                }
                progress.busy = true;
                let serial = progress.serial;
                state.in_flight += 1;
                due.push((host, serial, options.clone()));
            }
        }
        for (host, serial, options) in due {
            let session = self.clone();
            tokio::spawn(async move { session.read(host, serial, options).await });
        }
    }

    async fn read(&self, host: MonitoredHost, serial: u64, options: HostMonitorOptions) {
        let outcome = self.read_host(&host, &options).await;
        let mut state = self.state();
        state.in_flight -= 1;
        // The window closed, or the host left the roster, while it was being read.
        let closed = state.closed;
        let interval = state
            .options
            .as_ref()
            .map_or(options.interval_ms, |options| options.interval_ms);
        let Some(progress) = state
            .progress
            .get_mut(&host.id)
            .filter(|progress| progress.serial == serial)
        else {
            return;
        };
        progress.busy = false;
        if closed {
            return;
        }
        let now = self.inner.clock.now();
        let message = match outcome {
            Ok(HostStatsOutcome::Ok { sample, latency_ms }) => {
                progress.readings += 1;
                progress.failures = 0;
                progress.gave_up_on = None;
                progress.due_at = now
                    + if progress.readings == 1 {
                        FIRST_RATE_MS.min(interval)
                    } else {
                        interval
                    };
                HostMonitorServerMessage::Sample {
                    id: host.id,
                    sampled_at: now,
                    sample: *sample,
                    latency_ms,
                }
            }
            Ok(HostStatsOutcome::Idle) => {
                // Nothing was asked, so looking again costs nothing: a shell opened
                // meanwhile makes the host readable.
                progress.due_at = now + interval;
                HostMonitorServerMessage::State {
                    id: host.id,
                    state: MonitoredHostState::Idle,
                    message: None,
                }
            }
            Ok(HostStatsOutcome::Unsupported) => {
                progress.gave_up_on = Some(host.conn_ids.join(","));
                HostMonitorServerMessage::State {
                    id: host.id,
                    state: MonitoredHostState::Unsupported,
                    message: None,
                }
            }
            failed => {
                progress.failures += 1;
                let delay = MONITOR_RETRY_DELAYS_MS
                    [progress.failures.min(MONITOR_RETRY_DELAYS_MS.len()) - 1];
                progress.due_at = now + delay.max(interval);
                HostMonitorServerMessage::State {
                    id: host.id,
                    state: MonitoredHostState::Error,
                    message: Some(match failed {
                        Err(error) => error.message,
                        Ok(_) => "The host did not answer in time.".into(),
                    }),
                }
            }
        };
        (self.inner.send)(message);
    }

    /// Ask the host over each of its connections until one answers.
    async fn read_host(
        &self,
        host: &MonitoredHost,
        options: &HostMonitorOptions,
    ) -> ApiResult<HostStatsOutcome> {
        let detail = HostStatsDetail {
            disk_io: true,
            gpu: options.gpu,
        };
        if host.is_local() {
            return self.inner.reader.local(detail).await;
        }
        let mut best: Option<HostStatsOutcome> = None;
        let mut failure: Option<ApiError> = None;
        for conn_id in &host.conn_ids {
            let request = HostStatsRequest {
                detail,
                force: options.force.contains(conn_id),
            };
            match self.inner.reader.ssh(conn_id, request).await {
                Ok(outcome @ HostStatsOutcome::Ok { .. }) => return Ok(outcome),
                Ok(outcome) => {
                    if best
                        .as_ref()
                        .is_none_or(|best| outcome_weight(&outcome) > outcome_weight(best))
                    {
                        best = Some(outcome);
                    }
                }
                // A connection that closed a moment ago is simply gone from the next roster.
                Err(error) if error.status == 404 => {}
                Err(error) => {
                    failure.get_or_insert(error);
                }
            }
        }
        match failure {
            Some(failure) => Err(failure),
            None => Ok(best.unwrap_or(HostStatsOutcome::Idle)),
        }
    }
}

/// What the socket's schema let through: anything else is dropped unanswered.
fn accepted(message: &HostMonitorClientMessage) -> bool {
    let length = |text: &str, max: usize| (1..=max).contains(&text.encode_utf16().count());
    match message {
        HostMonitorClientMessage::Watch {
            interval_ms, force, ..
        } => {
            interval_ms.is_finite()
                && *interval_ms > 0.0
                && force.as_ref().is_none_or(|force| {
                    force.len() <= 2000 && force.iter().all(|conn_id| length(conn_id, 200))
                })
        }
        HostMonitorClientMessage::Retry { id } => length(id, 1000),
    }
}

struct LiveHosts(SshConnectionManager);

impl HostMonitorSources for LiveHosts {
    fn connections(&self) -> Vec<ConnectionInfo> {
        self.0.list()
    }

    fn system_sessions(&self) -> Vec<(String, SshProfile)> {
        self.0.system_sessions().list()
    }
}

/// A window's host monitor: the `/ws/host-monitor` socket of the TypeScript
/// server. Nothing is read before the window says how often, and everything
/// stops when the handle is dropped, so a monitor that is closed or hidden
/// costs the hosts nothing.
pub struct HostMonitorHandle {
    commands: tokio::sync::mpsc::UnboundedSender<HostMonitorClientMessage>,
    messages: async_channel::Receiver<HostMonitorServerMessage>,
}

impl std::fmt::Debug for HostMonitorHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostMonitorHandle").finish_non_exhaustive()
    }
}

impl HostMonitorHandle {
    /// Never blocks. A message the socket's schema refused is dropped.
    pub fn send(&self, message: HostMonitorClientMessage) {
        let _ = self.commands.send(message);
    }

    /// The next message; `None` once the backend has shut down.
    pub async fn recv(&self) -> Option<HostMonitorServerMessage> {
        self.messages.recv().await.ok()
    }

    /// The messages, for a reader that outlives a borrow of the handle.
    pub fn messages(&self) -> async_channel::Receiver<HostMonitorServerMessage> {
        self.messages.clone()
    }
}

impl Backend {
    /// `GET /ws/host-monitor`: statistics of every connected host, pushed as they are read.
    pub fn open_host_monitor(&self) -> HostMonitorHandle {
        let (commands, mut from_window) = tokio::sync::mpsc::unbounded_channel();
        let (to_window, messages) = async_channel::unbounded();
        let reader: Arc<dyn MonitorReader> = Arc::new(self.shared.host_stats.clone());
        let sources: Arc<dyn HostMonitorSources> =
            Arc::new(LiveHosts(self.shared.connections.clone()));
        self.shared.runtime.spawn(async move {
            let session = HostMonitorSession::new(
                reader,
                sources,
                move |message| {
                    let _ = to_window.try_send(message);
                },
                Arc::new(SystemClock),
            );
            let mut ticker = tokio::time::interval(MONITOR_TICK);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    message = from_window.recv() => match message {
                        Some(message) if !accepted(&message) => {}
                        Some(HostMonitorClientMessage::Watch { interval_ms, gpu, force }) => {
                            session.watch(WatchRequest { interval_ms, gpu, force });
                        }
                        Some(HostMonitorClientMessage::Retry { id }) => session.retry(&id),
                        None => break,
                    },
                    _ = ticker.tick(), if session.ticking() => session.tick(),
                }
            }
            session.close();
        });
        HostMonitorHandle { commands, messages }
    }
}
