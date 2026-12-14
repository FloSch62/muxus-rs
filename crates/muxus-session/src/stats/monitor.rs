//! The host monitor's loop (`server/src/stats/host-monitor.ts`) and the stream a monitor window
//! talks to (`server/src/ws/host-monitor-socket.ts`).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use async_trait::async_trait;
use muxus_core::api::ConnectionInfo;
use muxus_core::host_monitor::{
    DEFAULT_HOST_MONITOR_INTERVAL_MS, HostMonitorClientMessage, HostMonitorServerMessage,
    HostMonitorWatch, MonitoredHost, MonitoredHostKind, MonitoredHostState,
};
use muxus_core::protocol::SshProfile;

use super::HostStatsDetail;
use super::reader::{HostStatsOutcome, HostStatsReader, HostStatsRequest, ReadError, ReadResult};

/// The fastest and the slowest a client may ask hosts to be read.
const MIN_INTERVAL_MS: u64 = 1_000;
const MAX_INTERVAL_MS: u64 = 300_000;
/// How often the loop looks for hosts that are due, and for new connections.
const TICK: Duration = Duration::from_secs(1);
/// A host's second reading comes sooner, so its rates appear right away.
const FIRST_RATE_MS: u64 = 1_000;
/// Waits after one, two, three… failed readings in a row; the last one repeats.
pub const MONITOR_RETRY_DELAYS_MS: [u64; 5] = [15_000, 30_000, 60_000, 120_000, 300_000];
/// Hosts read at the same moment by one monitor; the rest wait for the next tick.
pub const MAX_CONCURRENT_READINGS: usize = 8;

pub trait HostMonitorSources: Send + Sync {
    /// Live transports of the built-in client.
    fn connections(&self) -> Vec<ConnectionInfo>;
    /// Running sessions of the computer's `ssh` program.
    fn system_sessions(&self) -> Vec<(String, SshProfile)>;
}

/// Every host Muxus is connected to, one row each: tabs, split panes and transports to the same
/// place are one host. This computer comes first.
pub fn monitor_roster(sources: &dyn HostMonitorSources) -> Vec<MonitoredHost> {
    let mut hosts = vec![MonitoredHost::local()];
    let mut add = |host: MonitoredHost, conn_id: String| match hosts
        .iter_mut()
        .find(|known| known.id == host.id)
    {
        Some(known) => known.conn_ids.push(conn_id),
        None => hosts.push(MonitoredHost {
            conn_ids: vec![conn_id],
            ..host
        }),
    };
    for conn in sources.connections() {
        let id = format!(
            "ssh:{}:{}@{}:{}",
            conn.profile_id.as_deref().unwrap_or(""),
            conn.user,
            conn.host,
            conn.port
        );
        add(
            MonitoredHost {
                id,
                kind: MonitoredHostKind::Ssh,
                conn_ids: Vec::new(),
                target: Some(conn.target),
                profile_id: conn.profile_id.filter(|id| !id.is_empty()),
                use_config: (conn.use_config == Some(false)).then_some(false),
                host: Some(conn.host),
                port: Some(conn.port),
                user: Some(conn.user),
                system_open_ssh: None,
            },
            conn.id,
        );
    }
    for (conn_id, profile) in sources.system_sessions() {
        // `ssh` resolves the address itself, so the dialed name is all there is.
        let id = format!(
            "system-ssh:{}:{}@{}:{}",
            profile.profile_id.as_deref().unwrap_or(""),
            profile.user.as_deref().unwrap_or(""),
            profile.target,
            profile
                .port
                .map(|port| port.to_string())
                .unwrap_or_default()
        );
        add(
            MonitoredHost {
                id,
                kind: MonitoredHostKind::Ssh,
                conn_ids: Vec::new(),
                target: Some(profile.target),
                profile_id: profile.profile_id.filter(|id| !id.is_empty()),
                use_config: (profile.use_config == Some(false)).then_some(false),
                host: None,
                port: profile.port.filter(|port| *port != 0),
                user: profile.user.filter(|user| !user.is_empty()),
                system_open_ssh: Some(true),
            },
            conn_id,
        );
    }
    hosts
}

/// What the monitor asks of the reader; [`HostStatsReader`] in the app, a stand-in in tests.
#[async_trait]
pub trait MonitorReader: Send + Sync {
    async fn local(&self, detail: HostStatsDetail) -> ReadResult;
    async fn ssh(&self, conn_id: &str, request: HostStatsRequest) -> ReadResult;
    fn retry(&self, conn_id: &str);
}

#[async_trait]
impl MonitorReader for HostStatsReader {
    async fn local(&self, detail: HostStatsDetail) -> ReadResult {
        HostStatsReader::local(self, detail).await
    }

    async fn ssh(&self, conn_id: &str, request: HostStatsRequest) -> ReadResult {
        HostStatsReader::ssh(self, conn_id, request).await
    }

    fn retry(&self, conn_id: &str) {
        HostStatsReader::retry(self, conn_id);
    }
}

/// Time and the loop's ticker.
pub trait MonitorClock: Send + Sync {
    /// Milliseconds since the Unix epoch.
    fn now(&self) -> u64;
    /// Call `tick` every `period` until the returned guard is dropped.
    fn start_ticker(
        &self,
        tick: Box<dyn Fn() + Send + Sync>,
        period: Duration,
    ) -> Box<dyn Send + Sync>;
}

/// The wall clock and a tokio interval.
pub struct SystemClock;

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl MonitorClock for SystemClock {
    fn now(&self) -> u64 {
        u64::try_from(chrono::Utc::now().timestamp_millis()).unwrap_or(0)
    }

    fn start_ticker(
        &self,
        tick: Box<dyn Fn() + Send + Sync>,
        period: Duration,
    ) -> Box<dyn Send + Sync> {
        Box::new(AbortOnDrop(tokio::spawn(async move {
            let mut interval =
                tokio::time::interval_at(tokio::time::Instant::now() + period, period);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                interval.tick().await;
                tick();
            }
        })))
    }
}

struct HostProgress {
    /// Tells this row's progress from that of a row with the same id that came back later.
    generation: u64,
    /// Not read before this time.
    due_at: u64,
    /// Readings that succeeded since the row appeared.
    readings: u32,
    /// Failed readings in a row.
    failures: usize,
    busy: bool,
    /// The set of connections that was given up on; a new one is asked again.
    gave_up_on: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
struct Options {
    interval_ms: u64,
    gpu: bool,
    force: HashSet<String>,
}

fn clamp_interval(interval_ms: f64) -> u64 {
    if !interval_ms.is_finite() {
        return DEFAULT_HOST_MONITOR_INTERVAL_MS;
    }
    (interval_ms.round().max(MIN_INTERVAL_MS as f64) as u64).min(MAX_INTERVAL_MS)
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
struct State {
    options: Option<Options>,
    ticker: Option<Box<dyn Send + Sync>>,
    closed: bool,
    in_flight: usize,
    /// The roster last sent; `None` sends the next one whatever it holds.
    roster: Option<Vec<MonitoredHost>>,
    progress: HashMap<String, HostProgress>,
    next_generation: u64,
}

type Sender = Box<dyn Fn(HostMonitorServerMessage) + Send + Sync>;

struct Inner {
    reader: Arc<dyn MonitorReader>,
    sources: Arc<dyn HostMonitorSources>,
    send: Sender,
    clock: Arc<dyn MonitorClock>,
    state: Mutex<State>,
}

/// One monitor window's loop. While it runs it reads every connected host on its interval over
/// the connection that is already there, and sends each reading as it arrives, so a slow host
/// holds nobody else up. It opens no connection of its own and stops asking a host that cannot
/// answer. Readings run on the tokio runtime the session is driven from.
pub struct HostMonitorSession {
    inner: Arc<Inner>,
}

impl HostMonitorSession {
    pub fn new(
        reader: Arc<dyn MonitorReader>,
        sources: Arc<dyn HostMonitorSources>,
        send: impl Fn(HostMonitorServerMessage) + Send + Sync + 'static,
        clock: Arc<dyn MonitorClock>,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                reader,
                sources,
                send: Box::new(send),
                clock,
                state: Mutex::default(),
            }),
        }
    }

    /// Start watching, or change how. Hosts are read at once after a change.
    pub fn watch(&self, request: &HostMonitorWatch) {
        let mut state = self.inner.lock();
        if state.closed {
            return;
        }
        let next = Options {
            interval_ms: clamp_interval(request.interval_ms),
            gpu: request.gpu == Some(true),
            force: request.force.iter().flatten().cloned().collect(),
        };
        let now = self.inner.clock.now();
        let previous = state.options.replace(next.clone());
        let force_changed = previous.as_ref().is_none_or(|previous| {
            previous.force.len() != next.force.len()
                || next.force.iter().any(|conn| !previous.force.contains(conn))
        });
        let gpu_changed = previous.as_ref().map(|previous| previous.gpu) != Some(next.gpu);
        for progress in state.progress.values_mut() {
            // A shorter interval, a newly asked-for host or another column applies now.
            progress.due_at = if force_changed || gpu_changed {
                progress.due_at.min(now)
            } else {
                progress.due_at.min(now + next.interval_ms)
            };
        }
        if state.ticker.is_none() {
            let weak = Arc::downgrade(&self.inner);
            state.ticker = Some(self.inner.clock.start_ticker(
                Box::new(move || {
                    if let Some(inner) = weak.upgrade() {
                        Inner::tick(&inner);
                    }
                }),
                TICK,
            ));
        }
        // The roster goes out again in full: the window may have just (re)opened.
        state.roster = None;
        drop(state);
        Inner::tick(&self.inner);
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
        if let Some(progress) = self.inner.lock().progress.get_mut(id) {
            progress.gave_up_on = None;
            progress.failures = 0;
            progress.due_at = 0;
        }
        Inner::tick(&self.inner);
    }

    pub fn close(&self) {
        let ticker = {
            let mut state = self.inner.lock();
            state.closed = true;
            state.progress.clear();
            state.ticker.take()
        };
        drop(ticker);
    }
}

impl Drop for HostMonitorSession {
    fn drop(&mut self) {
        self.close();
    }
}

impl Inner {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn tick(this: &Arc<Inner>) {
        let mut state = this.lock();
        let Some(options) = state.options.clone().filter(|_| !state.closed) else {
            return;
        };
        let hosts = monitor_roster(this.sources.as_ref());
        if state.roster.as_ref() != Some(&hosts) {
            state.roster = Some(hosts.clone());
            (this.send)(HostMonitorServerMessage::Hosts {
                hosts: hosts.clone(),
            });
            let present: HashSet<&str> = hosts.iter().map(|host| host.id.as_str()).collect();
            state.progress.retain(|id, _| present.contains(id.as_str()));
        }
        let now = this.clock.now();
        for host in hosts {
            if state.in_flight >= MAX_CONCURRENT_READINGS {
                break;
            }
            let state = &mut *state;
            let progress = state.progress.entry(host.id.clone()).or_insert_with(|| {
                state.next_generation += 1;
                HostProgress {
                    generation: state.next_generation,
                    due_at: 0,
                    readings: 0,
                    failures: 0,
                    busy: false,
                    gave_up_on: None,
                }
            });
            if progress.busy || now < progress.due_at {
                continue;
            }
            if progress
                .gave_up_on
                .as_ref()
                .is_some_and(|gave_up_on| *gave_up_on == host.conn_ids.join(","))
            {
                continue;
            }
            progress.busy = true;
            let generation = progress.generation;
            state.in_flight += 1;
            let weak = Arc::downgrade(this);
            let reader = this.reader.clone();
            let options = options.clone();
            tokio::spawn(async move {
                let result = read_host(reader.as_ref(), &host, &options).await;
                Inner::finish(weak, host, generation, &options, result);
            });
        }
    }

    fn finish(
        weak: Weak<Inner>,
        host: MonitoredHost,
        generation: u64,
        options: &Options,
        result: Result<HostStatsOutcome, String>,
    ) {
        let Some(this) = weak.upgrade() else {
            return;
        };
        let mut state = this.lock();
        state.in_flight -= 1;
        let interval = state
            .options
            .as_ref()
            .map_or(options.interval_ms, |options| options.interval_ms);
        let closed = state.closed;
        // The window closed, or the host left the roster, while it was being read.
        let Some(progress) = state
            .progress
            .get_mut(&host.id)
            .filter(|progress| progress.generation == generation && !closed)
        else {
            return;
        };
        progress.busy = false;
        let now = this.clock.now();
        let message = match result {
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
                    sampled_at: now as i64,
                    sample: *sample,
                    latency_ms,
                }
            }
            Ok(HostStatsOutcome::Idle) => {
                // Nothing was asked, so looking again costs nothing: a shell opened meanwhile
                // makes the host readable.
                progress.due_at = now + interval;
                state_message(host.id, MonitoredHostState::Idle, None)
            }
            Ok(HostStatsOutcome::Unsupported) => {
                progress.gave_up_on = Some(host.conn_ids.join(","));
                state_message(host.id, MonitoredHostState::Unsupported, None)
            }
            failed => {
                progress.failures += 1;
                let delay = MONITOR_RETRY_DELAYS_MS
                    [progress.failures.min(MONITOR_RETRY_DELAYS_MS.len()) - 1];
                progress.due_at = now + delay.max(interval);
                let message = match failed {
                    Err(message) => message,
                    _ => "The host did not answer in time.".to_string(),
                };
                state_message(host.id, MonitoredHostState::Error, Some(message))
            }
        };
        (this.send)(message);
    }
}

fn state_message(
    id: String,
    state: MonitoredHostState,
    message: Option<String>,
) -> HostMonitorServerMessage {
    HostMonitorServerMessage::State { id, state, message }
}

/// Ask the host over each of its connections until one answers.
async fn read_host(
    reader: &dyn MonitorReader,
    host: &MonitoredHost,
    options: &Options,
) -> Result<HostStatsOutcome, String> {
    let detail = HostStatsDetail {
        disk_io: true,
        gpu: options.gpu,
    };
    if host.kind == MonitoredHostKind::Local {
        return reader
            .local(detail)
            .await
            .map_err(|error| error.to_string());
    }
    let mut best: Option<HostStatsOutcome> = None;
    let mut failure: Option<String> = None;
    for conn_id in &host.conn_ids {
        let request = HostStatsRequest {
            disk_io: detail.disk_io,
            gpu: detail.gpu,
            force: options.force.contains(conn_id),
        };
        match reader.ssh(conn_id, request).await {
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
            Err(ReadError::NotFound) => {}
            Err(ReadError::Failed(message)) => {
                failure.get_or_insert(message);
            }
        }
    }
    match failure {
        Some(message) => Err(message),
        None => Ok(best.unwrap_or(HostStatsOutcome::Idle)),
    }
}

// --- the stream a monitor window talks to -------------------------------------------------------

/// A monitor window's end of its stream (`/ws/host-monitor`): say how to watch, and read the
/// roster, samples and states as they come. Nothing is read before the first
/// [`HostMonitorHandle::watch`], and everything stops when the handle is dropped, so a monitor
/// that is closed or hidden costs the hosts nothing: drop the handle while the tab is hidden.
pub struct HostMonitorHandle {
    commands: async_channel::Sender<HostMonitorClientMessage>,
    events: async_channel::Receiver<HostMonitorServerMessage>,
}

impl HostMonitorHandle {
    /// Start a session on `runtime` that lives as long as the handle.
    pub fn spawn(
        runtime: &tokio::runtime::Handle,
        reader: Arc<dyn MonitorReader>,
        sources: Arc<dyn HostMonitorSources>,
        clock: Arc<dyn MonitorClock>,
    ) -> Self {
        let (commands, inbox) = async_channel::unbounded::<HostMonitorClientMessage>();
        let (outbox, events) = async_channel::unbounded();
        runtime.spawn(async move {
            let session = HostMonitorSession::new(
                reader,
                sources,
                move |message| {
                    let _ = outbox.try_send(message);
                },
                clock,
            );
            while let Ok(message) = inbox.recv().await {
                if !accepts(&message) {
                    continue;
                }
                match message {
                    HostMonitorClientMessage::Watch(watch) => session.watch(&watch),
                    HostMonitorClientMessage::Retry { id } => session.retry(&id),
                }
            }
            session.close();
        });
        Self { commands, events }
    }

    /// Start watching, or change how.
    pub fn watch(&self, watch: HostMonitorWatch) {
        self.send(HostMonitorClientMessage::Watch(watch));
    }

    /// Ask a host again that was given up on.
    pub fn retry(&self, id: impl Into<String>) {
        self.send(HostMonitorClientMessage::Retry { id: id.into() });
    }

    pub fn send(&self, message: HostMonitorClientMessage) {
        let _ = self.commands.try_send(message);
    }

    /// The roster, samples and states, in the order the backend sent them.
    pub fn events(&self) -> &async_channel::Receiver<HostMonitorServerMessage> {
        &self.events
    }
}

/// The socket's message schema: a positive interval, at most 2000 forced connections of 1 to
/// 200 characters, a host id of 1 to 1000 characters.
fn accepts(message: &HostMonitorClientMessage) -> bool {
    let length = |text: &str| text.encode_utf16().count();
    match message {
        HostMonitorClientMessage::Watch(watch) => {
            watch.interval_ms.is_finite()
                && watch.interval_ms > 0.0
                && watch.force.as_ref().is_none_or(|force| {
                    force.len() <= 2000
                        && force
                            .iter()
                            .all(|conn_id| (1..=200).contains(&length(conn_id)))
                })
        }
        HostMonitorClientMessage::Retry { id } => (1..=1000).contains(&length(id)),
    }
}

/// The monitor's sources over the connection manager.
pub struct ManagerMonitorSources(pub muxus_ssh::connection::SshConnectionManager);

impl HostMonitorSources for ManagerMonitorSources {
    fn connections(&self) -> Vec<ConnectionInfo> {
        self.0.list()
    }

    fn system_sessions(&self) -> Vec<(String, SshProfile)> {
        self.0.system_sessions().list()
    }
}
