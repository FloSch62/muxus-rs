//! Port of `tests/unit/server/host-monitor.test.ts`, plus the monitor through the backend
//! against the in-process test server of `muxus_ssh::testing`.

mod support;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use muxus_core::api::{ConnectionInfo, HostStatsResponse, HostStatsSample};
use muxus_core::host_monitor::{
    HostMonitorServerMessage, HostMonitorWatch, MonitoredHost, MonitoredHostKind,
    MonitoredHostState,
};
use muxus_core::protocol::{
    AuthPromptResponse, SshProfile, TerminalClientMessage, TerminalServerMessage,
};
use muxus_session::SessionEvent;
use muxus_session::stats::HostStatsDetail;
use muxus_session::stats::monitor::{
    HostMonitorHandle, HostMonitorSession, HostMonitorSources, MONITOR_RETRY_DELAYS_MS,
    MonitorClock, MonitorReader, monitor_roster,
};
use muxus_session::stats::reader::{HostStatsOutcome, HostStatsRequest, ReadError, ReadResult};
use muxus_ssh::testing::server::{ServerSpec, TestServer, start as start_sshd};
use serde_json::json;
use tokio::sync::watch;

fn connection(id: &str, target: &str) -> ConnectionInfo {
    ConnectionInfo {
        id: id.into(),
        target: target.into(),
        host: format!("{target}.example.net"),
        port: 22,
        user: "deploy".into(),
        metadata_alias: None,
        profile_id: None,
        use_config: None,
        sftp_available: true,
    }
}

#[derive(Default)]
struct Sources {
    connections: Mutex<Vec<ConnectionInfo>>,
    system: Mutex<Vec<(String, SshProfile)>>,
}

impl Sources {
    fn of(connections: Vec<ConnectionInfo>) -> Arc<Self> {
        Arc::new(Self {
            connections: Mutex::new(connections),
            ..Self::default()
        })
    }
}

impl HostMonitorSources for Sources {
    fn connections(&self) -> Vec<ConnectionInfo> {
        self.connections.lock().unwrap().clone()
    }

    fn system_sessions(&self) -> Vec<(String, SshProfile)> {
        self.system.lock().unwrap().clone()
    }
}

#[test]
fn lists_this_computer_first_and_one_row_per_host_whatever_the_number_of_connections() {
    let hosts = monitor_roster(
        Sources::of(vec![
            connection("c1", "web-01"),
            ConnectionInfo {
                profile_id: Some("p-db".into()),
                use_config: Some(false),
                ..connection("c2", "db-01")
            },
            // A second transport to the same place, such as a forced reconnect's replacement.
            connection("c3", "web-01"),
        ])
        .as_ref(),
    );
    let rows: Vec<(&str, Vec<&str>)> = hosts
        .iter()
        .map(|host| {
            (
                host.id.as_str(),
                host.conn_ids.iter().map(String::as_str).collect(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            ("local", vec![]),
            ("ssh::deploy@web-01.example.net:22", vec!["c1", "c3"]),
            ("ssh:p-db:deploy@db-01.example.net:22", vec!["c2"]),
        ]
    );
    assert_eq!(hosts[2].kind, MonitoredHostKind::Ssh);
    assert_eq!(hosts[2].target.as_deref(), Some("db-01"));
    assert_eq!(hosts[2].profile_id.as_deref(), Some("p-db"));
    assert_eq!(hosts[2].use_config, Some(false));
}

#[test]
fn keeps_two_users_of_one_machine_apart() {
    let hosts = monitor_roster(
        Sources::of(vec![
            connection("c1", "web-01"),
            ConnectionInfo {
                host: "web-01.example.net".into(),
                user: "root".into(),
                ..connection("c2", "root@web-01")
            },
        ])
        .as_ref(),
    );
    assert_eq!(
        hosts
            .iter()
            .filter(|host| host.kind == MonitoredHostKind::Ssh)
            .count(),
        2
    );
}

#[test]
fn gives_the_tabs_of_one_system_openssh_host_a_single_row() {
    let sources = Sources::default();
    let profile = SshProfile::new("legacy");
    *sources.system.lock().unwrap() = vec![
        ("system-ssh-1".into(), profile.clone()),
        ("system-ssh-2".into(), profile),
    ];
    let hosts = monitor_roster(&sources);
    assert_eq!(hosts[1].target.as_deref(), Some("legacy"));
    assert_eq!(hosts[1].system_open_ssh, Some(true));
    assert_eq!(hosts[1].conn_ids, ["system-ssh-1", "system-ssh-2"]);
    assert_eq!(hosts[1].host, None);
}

/// The session's ticker, while it runs.
type TickSlot = Arc<Mutex<Option<Arc<dyn Fn() + Send + Sync>>>>;

/// A clock the test moves by hand; the session's ticker runs when it is told to.
#[derive(Default)]
struct ManualClock {
    now: AtomicU64,
    tick: TickSlot,
}

struct TickerGuard(TickSlot);

impl Drop for TickerGuard {
    fn drop(&mut self) {
        *self.0.lock().unwrap() = None;
    }
}

impl MonitorClock for ManualClock {
    fn now(&self) -> u64 {
        self.now.load(Ordering::SeqCst)
    }

    fn start_ticker(
        &self,
        tick: Box<dyn Fn() + Send + Sync>,
        _period: Duration,
    ) -> Box<dyn Send + Sync> {
        *self.tick.lock().unwrap() = Some(Arc::from(tick));
        Box::new(TickerGuard(self.tick.clone()))
    }
}

impl ManualClock {
    /// Move time on and let the ticker and every reading it started finish.
    async fn advance(&self, ms: u64) {
        self.now.fetch_add(ms, Ordering::SeqCst);
        let tick = self.tick.lock().unwrap().clone();
        if let Some(tick) = tick {
            tick();
        }
        settle().await;
    }

    fn running(&self) -> bool {
        self.tick.lock().unwrap().is_some()
    }
}

async fn settle() {
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
}

type SshReader =
    Box<dyn Fn(&str, HostStatsRequest) -> BoxFuture<'static, ReadResult> + Send + Sync>;

struct StubReader {
    ssh: SshReader,
    ssh_calls: Mutex<Vec<(String, HostStatsRequest)>>,
    local_calls: Mutex<Vec<HostStatsDetail>>,
    retries: Mutex<Vec<String>>,
}

#[async_trait]
impl MonitorReader for StubReader {
    async fn local(&self, detail: HostStatsDetail) -> ReadResult {
        self.local_calls.lock().unwrap().push(detail);
        Ok(HostStatsOutcome::Ok {
            sample: Box::new(HostStatsSample {
                hostname: Some("laptop".into()),
                ..HostStatsSample::default()
            }),
            latency_ms: None,
        })
    }

    async fn ssh(&self, conn_id: &str, request: HostStatsRequest) -> ReadResult {
        self.ssh_calls
            .lock()
            .unwrap()
            .push((conn_id.into(), request));
        (self.ssh)(conn_id, request).await
    }

    fn retry(&self, conn_id: &str) {
        self.retries.lock().unwrap().push(conn_id.into());
    }
}

impl StubReader {
    fn calls(&self) -> usize {
        self.ssh_calls.lock().unwrap().len()
    }

    fn last_call(&self) -> (String, HostStatsRequest) {
        self.ssh_calls.lock().unwrap().last().cloned().unwrap()
    }
}

struct Harness {
    session: HostMonitorSession,
    reader: Arc<StubReader>,
    sent: Arc<Mutex<Vec<HostMonitorServerMessage>>>,
    time: Arc<ManualClock>,
}

impl Harness {
    fn hosts(&self) -> Vec<Vec<MonitoredHost>> {
        self.sent
            .lock()
            .unwrap()
            .iter()
            .filter_map(|message| match message {
                HostMonitorServerMessage::Hosts { hosts } => Some(hosts.clone()),
                _ => None,
            })
            .collect()
    }

    fn samples(&self) -> Vec<(String, HostStatsSample, Option<u64>)> {
        self.sent
            .lock()
            .unwrap()
            .iter()
            .filter_map(|message| match message {
                HostMonitorServerMessage::Sample {
                    id,
                    sample,
                    latency_ms,
                    ..
                } => Some((id.clone(), sample.clone(), *latency_ms)),
                _ => None,
            })
            .collect()
    }

    fn sampled(&self, id: &str) -> bool {
        self.samples().iter().any(|(sample_id, ..)| sample_id == id)
    }

    fn states(&self) -> Vec<HostMonitorServerMessage> {
        self.sent
            .lock()
            .unwrap()
            .iter()
            .filter(|message| matches!(message, HostMonitorServerMessage::State { .. }))
            .cloned()
            .collect()
    }
}

fn session_for(
    ssh: impl Fn(&str, HostStatsRequest) -> BoxFuture<'static, ReadResult> + Send + Sync + 'static,
    sources: Arc<Sources>,
) -> Harness {
    let sent = Arc::new(Mutex::new(Vec::new()));
    let time = Arc::new(ManualClock {
        now: AtomicU64::new(1_000_000),
        ..ManualClock::default()
    });
    let reader = Arc::new(StubReader {
        ssh: Box::new(ssh),
        ssh_calls: Mutex::default(),
        local_calls: Mutex::default(),
        retries: Mutex::default(),
    });
    let outbox = sent.clone();
    let session = HostMonitorSession::new(
        reader.clone(),
        sources,
        move |message| outbox.lock().unwrap().push(message),
        time.clone(),
    );
    Harness {
        session,
        reader,
        sent,
        time,
    }
}

fn ok() -> ReadResult {
    Ok(HostStatsOutcome::Ok {
        sample: Box::new(HostStatsSample {
            hostname: Some("web-01".into()),
            ..HostStatsSample::default()
        }),
        latency_ms: Some(12),
    })
}

fn answer(result: ReadResult) -> impl Fn(&str, HostStatsRequest) -> BoxFuture<'static, ReadResult> {
    move |_, _| {
        let result = result.clone();
        async move { result }.boxed()
    }
}

fn watch(interval_ms: f64) -> HostMonitorWatch {
    HostMonitorWatch {
        interval_ms,
        ..HostMonitorWatch::default()
    }
}

const WEB: &str = "ssh::deploy@web-01.example.net:22";

fn state(id: &str, state: MonitoredHostState, message: Option<&str>) -> HostMonitorServerMessage {
    HostMonitorServerMessage::State {
        id: id.into(),
        state,
        message: message.map(Into::into),
    }
}

fn request(disk_io: bool, gpu: bool, force: bool) -> HostStatsRequest {
    HostStatsRequest {
        disk_io,
        gpu,
        force,
    }
}

#[tokio::test]
async fn reads_nothing_until_the_window_says_how_often() {
    let h = session_for(answer(ok()), Sources::of(vec![connection("c1", "web-01")]));
    h.time.advance(5_000).await;
    assert!(h.sent.lock().unwrap().is_empty());
    assert_eq!(h.reader.calls(), 0);
    assert!(!h.time.running());
}

#[tokio::test]
async fn sends_the_roster_then_each_host_as_it_answers_with_disk_counters_asked_for() {
    let h = session_for(answer(ok()), Sources::of(vec![connection("c1", "web-01")]));
    h.session.watch(&watch(5_000.0));
    settle().await;
    let roster: Vec<String> = h.hosts()[0].iter().map(|host| host.id.clone()).collect();
    assert_eq!(roster, ["local", WEB]);
    let mut sampled: Vec<String> = h.samples().into_iter().map(|(id, ..)| id).collect();
    sampled.sort();
    assert_eq!(sampled, ["local", WEB]);
    let (_, sample, latency) = h.samples().into_iter().find(|(id, ..)| id == WEB).unwrap();
    assert_eq!(latency, Some(12));
    assert_eq!(sample.hostname.as_deref(), Some("web-01"));
    assert_eq!(
        h.reader.last_call(),
        ("c1".into(), request(true, false, false))
    );
    assert_eq!(
        *h.reader.local_calls.lock().unwrap(),
        [HostStatsDetail {
            disk_io: true,
            gpu: false
        }]
    );
}

#[tokio::test]
async fn reads_a_host_again_a_second_after_its_first_reading_then_on_the_interval() {
    let h = session_for(answer(ok()), Sources::of(vec![connection("c1", "web-01")]));
    h.session.watch(&watch(10_000.0));
    settle().await;
    assert_eq!(h.reader.calls(), 1);
    h.time.advance(1_000).await;
    assert_eq!(h.reader.calls(), 2);
    h.time.advance(5_000).await;
    assert_eq!(h.reader.calls(), 2);
    h.time.advance(5_000).await;
    assert_eq!(h.reader.calls(), 3);
}

#[tokio::test]
async fn does_not_start_a_second_reading_of_a_host_that_has_not_answered_yet() {
    let (open, gate) = watch::channel(false);
    let h = session_for(
        move |_, _| {
            let mut gate = gate.clone();
            async move {
                let _ = gate.wait_for(|open| *open).await;
                ok()
            }
            .boxed()
        },
        Sources::of(vec![connection("c1", "web-01")]),
    );
    h.session.watch(&watch(2_000.0));
    settle().await;
    h.time.advance(2_000).await;
    h.time.advance(2_000).await;
    assert_eq!(h.reader.calls(), 1);
    open.send_replace(true);
    settle().await;
    assert!(h.sampled(WEB));
}

#[tokio::test]
async fn reports_a_host_that_was_not_asked_and_looks_again_without_opening_anything() {
    let h = session_for(
        answer(Ok(HostStatsOutcome::Idle)),
        Sources::of(vec![connection("c1", "web-01")]),
    );
    h.session.watch(&watch(5_000.0));
    settle().await;
    assert_eq!(h.states(), [state(WEB, MonitoredHostState::Idle, None)]);
    h.time.advance(5_000).await;
    assert_eq!(h.reader.calls(), 2);
}

#[tokio::test]
async fn reads_a_host_the_window_asks_for_by_name_at_once() {
    let h = session_for(
        |_, request: HostStatsRequest| {
            async move {
                if request.force {
                    ok()
                } else {
                    Ok(HostStatsOutcome::Idle)
                }
            }
            .boxed()
        },
        Sources::of(vec![connection("c1", "web-01")]),
    );
    h.session.watch(&watch(60_000.0));
    settle().await;
    assert!(!h.sampled(WEB));
    h.session.watch(&HostMonitorWatch {
        force: Some(vec!["c1".into()]),
        ..watch(60_000.0)
    });
    settle().await;
    assert_eq!(
        h.reader.last_call(),
        ("c1".into(), request(true, false, true))
    );
    assert!(h.sampled(WEB));
}

#[tokio::test]
async fn gives_up_on_a_host_that_cannot_answer_until_it_has_another_connection() {
    let sources = Sources::of(vec![connection("c1", "web-01")]);
    let h = session_for(answer(Ok(HostStatsOutcome::Unsupported)), sources.clone());
    h.session.watch(&watch(2_000.0));
    settle().await;
    assert_eq!(
        h.states(),
        [state(WEB, MonitoredHostState::Unsupported, None)]
    );
    h.time.advance(2_000).await;
    h.time.advance(60_000).await;
    assert_eq!(h.reader.calls(), 1);
    // A reconnect gives the host another connection: that one is asked.
    sources.connections.lock().unwrap()[0] = connection("c9", "web-01");
    h.time.advance(2_000).await;
    assert_eq!(h.reader.last_call().0, "c9");
}

#[tokio::test]
async fn asks_a_host_again_that_was_given_up_on_when_the_user_says_so() {
    let h = session_for(
        answer(Ok(HostStatsOutcome::Unsupported)),
        Sources::of(vec![connection("c1", "web-01")]),
    );
    h.session.watch(&watch(2_000.0));
    settle().await;
    h.session.retry(WEB);
    settle().await;
    assert_eq!(*h.reader.retries.lock().unwrap(), ["c1"]);
    assert_eq!(h.reader.calls(), 2);
}

#[tokio::test]
async fn waits_longer_after_each_failed_reading_and_says_why() {
    let h = session_for(
        answer(Err(ReadError::Failed("Channel open failure".into()))),
        Sources::of(vec![connection("c1", "web-01")]),
    );
    h.session.watch(&watch(2_000.0));
    settle().await;
    assert_eq!(
        h.states(),
        [state(
            WEB,
            MonitoredHostState::Error,
            Some("Channel open failure")
        )]
    );
    h.time.advance(MONITOR_RETRY_DELAYS_MS[0] - 1_000).await;
    assert_eq!(h.reader.calls(), 1);
    h.time.advance(1_000).await;
    assert_eq!(h.reader.calls(), 2);
    h.time.advance(MONITOR_RETRY_DELAYS_MS[0]).await;
    assert_eq!(h.reader.calls(), 2);
    h.time
        .advance(MONITOR_RETRY_DELAYS_MS[1] - MONITOR_RETRY_DELAYS_MS[0])
        .await;
    assert_eq!(h.reader.calls(), 3);
}

#[tokio::test]
async fn treats_a_host_that_answered_too_late_as_a_failed_reading_not_as_unable() {
    let h = session_for(
        answer(Ok(HostStatsOutcome::Timeout)),
        Sources::of(vec![connection("c1", "web-01")]),
    );
    h.session.watch(&watch(2_000.0));
    settle().await;
    assert_eq!(
        h.states(),
        [state(
            WEB,
            MonitoredHostState::Error,
            Some("The host did not answer in time.")
        )]
    );
}

#[tokio::test]
async fn tries_the_next_connection_of_a_host_when_one_cannot_be_read() {
    let h = session_for(
        |conn_id: &str, _| {
            let idle = conn_id == "c1";
            async move {
                if idle {
                    Ok(HostStatsOutcome::Idle)
                } else {
                    ok()
                }
            }
            .boxed()
        },
        Sources::of(vec![connection("c1", "web-01"), connection("c2", "web-01")]),
    );
    h.session.watch(&watch(5_000.0));
    settle().await;
    let asked: Vec<String> = h
        .reader
        .ssh_calls
        .lock()
        .unwrap()
        .iter()
        .map(|(conn_id, _)| conn_id.clone())
        .collect();
    assert_eq!(asked, ["c1", "c2"]);
    assert!(h.sampled(WEB));
    assert!(h.states().is_empty());
}

#[tokio::test]
async fn says_nothing_about_a_connection_that_closed_between_the_roster_and_the_reading() {
    let h = session_for(
        answer(Err(ReadError::NotFound)),
        Sources::of(vec![connection("c1", "web-01")]),
    );
    h.session.watch(&watch(5_000.0));
    settle().await;
    assert_eq!(h.states(), [state(WEB, MonitoredHostState::Idle, None)]);
}

#[tokio::test]
async fn sends_the_roster_again_only_when_it_changed() {
    let sources = Sources::of(vec![connection("c1", "web-01")]);
    let h = session_for(answer(ok()), sources.clone());
    h.session.watch(&watch(5_000.0));
    settle().await;
    h.time.advance(1_000).await;
    assert_eq!(h.hosts().len(), 1);
    sources
        .connections
        .lock()
        .unwrap()
        .push(connection("c2", "db-01"));
    h.time.advance(1_000).await;
    assert_eq!(h.hosts().len(), 2);
    assert_eq!(h.hosts()[1].len(), 3);
}

#[tokio::test]
async fn asks_for_gpus_only_when_the_window_shows_them() {
    let h = session_for(answer(ok()), Sources::of(vec![connection("c1", "web-01")]));
    h.session.watch(&HostMonitorWatch {
        gpu: Some(true),
        ..watch(60_000.0)
    });
    settle().await;
    assert_eq!(
        h.reader.last_call(),
        ("c1".into(), request(true, true, false))
    );
}

#[tokio::test]
async fn stops_reading_when_it_closes() {
    let h = session_for(answer(ok()), Sources::of(vec![connection("c1", "web-01")]));
    h.session.watch(&watch(2_000.0));
    settle().await;
    let before = h.sent.lock().unwrap().len();
    h.session.close();
    assert!(!h.time.running());
    h.time.advance(10_000).await;
    assert_eq!(h.sent.lock().unwrap().len(), before);
    assert_eq!(h.reader.calls(), 1);
}

#[tokio::test]
async fn reads_at_most_eight_hosts_at_once() {
    let (open, gate) = watch::channel(false);
    let connections = (0..12)
        .map(|index| connection(&format!("c{index}"), &format!("host-{index}")))
        .collect();
    let h = session_for(
        move |_, _| {
            let mut gate = gate.clone();
            async move {
                let _ = gate.wait_for(|open| *open).await;
                ok()
            }
            .boxed()
        },
        Sources::of(connections),
    );
    h.session.watch(&watch(5_000.0));
    settle().await;
    // This computer is one of the eight.
    assert_eq!(h.reader.calls(), 7);
    open.send_replace(true);
    settle().await;
    h.time.advance(0).await;
    assert_eq!(h.reader.calls(), 12);
}

// --- through the backend ------------------------------------------------------------------------

/// A test server answering execs as `spec` says, signed into with a terminal from a scratch
/// backend whose ssh_config names it `lab`; returns the connection.
async fn connected(
    spec: ServerSpec,
) -> (
    support::Sandbox,
    TestServer,
    muxus_session::SessionHandle,
    String,
) {
    let server = start_sshd(spec.password("pw").methods(&[russh::MethodKind::Password])).await;
    let sandbox = support::start().await;
    let port = format!("  Port {}", server.port());
    sandbox.write_ssh_config(&["Host lab", "  HostName 127.0.0.1", "  User tester", &port]);
    let handle = sandbox.backend.open_session(support::body(json!({
        "op": "connect",
        "profile": { "kind": "ssh", "target": "lab" },
        "cols": 80,
        "rows": 24,
    })));
    loop {
        let event = support::next_event(&handle).await;
        let SessionEvent::Message(message) = event else {
            panic!("the session closed while connecting");
        };
        match message {
            TerminalServerMessage::HostKey(_) => {
                handle.send(TerminalClientMessage::HostKeyResponse { accept: true })
            }
            TerminalServerMessage::AuthPrompt(_) => {
                handle.send(TerminalClientMessage::AuthResponse(AuthPromptResponse {
                    answers: vec!["pw".into()],
                    remember_password: None,
                    skipped: None,
                }))
            }
            TerminalServerMessage::Ready { conn_id, .. } => {
                return (sandbox, server, handle, conn_id);
            }
            TerminalServerMessage::Exit { message, .. } => {
                panic!("the session ended while connecting: {message:?}")
            }
            _ => {}
        }
    }
}

async fn next_message(monitor: &HostMonitorHandle) -> HostMonitorServerMessage {
    tokio::time::timeout(Duration::from_secs(20), monitor.events().recv())
        .await
        .expect("a monitor message in time")
        .expect("the monitor stream is open")
}

#[tokio::test]
async fn a_monitor_reads_a_connected_host_and_shares_the_status_bar_reader() {
    let (sandbox, server, handle, conn_id) = connected(ServerSpec {
        exec_shell: true,
        ..ServerSpec::new()
    })
    .await;
    let row = format!("ssh::tester@127.0.0.1:{}", server.port());
    let monitor = sandbox.backend.host_monitor();
    monitor.watch(watch(2_000.0));
    let sample = loop {
        if let HostMonitorServerMessage::Sample { id, sample, .. } = next_message(&monitor).await
            && id == row
        {
            break sample;
        }
    };
    // The server runs execs on this computer.
    assert!(sample.hostname.is_some());
    assert!(sample.disk.is_some());
    let status_bar = sandbox.backend.ssh_host_stats(&conn_id).await.unwrap();
    assert!(
        matches!(status_bar, HostStatsResponse::Ok { .. }),
        "{status_bar:?}"
    );
    drop(monitor);
    handle.close();
    sandbox.stop().await;
}

#[tokio::test]
async fn leaves_a_host_alone_whose_shell_never_answered_even_when_asked_by_name() {
    // A device CLI: whatever is asked, it answers with an error of its own.
    let (sandbox, server, handle, conn_id) = connected(ServerSpec {
        exec_output: Some("% Invalid input detected\r\n".into()),
        ..ServerSpec::new()
    })
    .await;
    let row = format!("ssh::tester@127.0.0.1:{}", server.port());
    let execs = server.log.lock().unwrap().execs.len();
    let monitor = sandbox.backend.host_monitor();
    monitor.watch(HostMonitorWatch {
        force: Some(vec![conn_id]),
        ..watch(2_000.0)
    });
    loop {
        match next_message(&monitor).await {
            HostMonitorServerMessage::State { id, state, .. } if id == row => {
                assert_eq!(state, MonitoredHostState::Unsupported);
                break;
            }
            HostMonitorServerMessage::Sample { id, .. } if id == row => {
                panic!("the host was read")
            }
            _ => {}
        }
    }
    assert_eq!(server.log.lock().unwrap().execs.len(), execs);
    drop(monitor);
    handle.close();
    sandbox.stop().await;
}
