//! Port of `tests/unit/server/host-monitor.test.ts`.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use muxus_core::api::{ConnectionInfo, HostStatsSample};
use muxus_core::host_monitor::{HostMonitorServerMessage, MonitoredHost, MonitoredHostState};
use muxus_core::protocol::SshProfile;
use muxus_session::stats::HostStatsDetail;
use muxus_session::stats::monitor::{
    HostMonitorSession, HostMonitorSources, MONITOR_RETRY_DELAYS_MS, MonitorClock, MonitorReader,
    WatchRequest, monitor_roster,
};
use muxus_session::stats::reader::{HostStatsOutcome, HostStatsRequest};
use muxus_session::{ApiError, ApiResult};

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
    system_sessions: Vec<(String, SshProfile)>,
}

impl HostMonitorSources for Sources {
    fn connections(&self) -> Vec<ConnectionInfo> {
        self.connections.lock().unwrap().clone()
    }

    fn system_sessions(&self) -> Vec<(String, SshProfile)> {
        self.system_sessions.clone()
    }
}

fn sources_of(connections: Vec<ConnectionInfo>) -> Arc<Sources> {
    Arc::new(Sources {
        connections: Mutex::new(connections),
        system_sessions: Vec::new(),
    })
}

#[test]
fn lists_this_computer_first_and_one_row_per_host_whatever_the_number_of_connections() {
    let hosts = monitor_roster(
        sources_of(vec![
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
    let db = &hosts[2];
    assert!(!db.is_local());
    assert_eq!(db.target.as_deref(), Some("db-01"));
    assert_eq!(db.profile_id.as_deref(), Some("p-db"));
    assert_eq!(db.use_config, Some(false));
    // A host dialed through the configuration says nothing about it, as in the TypeScript.
    assert_eq!(hosts[1].use_config, None);
}

#[test]
fn keeps_two_users_of_one_machine_apart() {
    let hosts = monitor_roster(
        sources_of(vec![
            connection("c1", "web-01"),
            ConnectionInfo {
                host: "web-01.example.net".into(),
                user: "root".into(),
                ..connection("c2", "root@web-01")
            },
        ])
        .as_ref(),
    );
    assert_eq!(hosts.iter().filter(|host| !host.is_local()).count(), 2);
}

#[test]
fn gives_the_tabs_of_one_system_openssh_host_a_single_row() {
    let profile = SshProfile::new("legacy");
    let sources = Sources {
        connections: Mutex::default(),
        system_sessions: vec![
            ("system-ssh-1".into(), profile.clone()),
            ("system-ssh-2".into(), profile),
        ],
    };
    let hosts = monitor_roster(&sources);
    assert_eq!(hosts.len(), 2);
    assert_eq!(hosts[1].id, "system-ssh::@legacy:");
    assert_eq!(hosts[1].target.as_deref(), Some("legacy"));
    assert_eq!(hosts[1].system_open_ssh, Some(true));
    assert_eq!(hosts[1].conn_ids, ["system-ssh-1", "system-ssh-2"]);
    assert_eq!((hosts[1].host.as_deref(), hosts[1].port), (None, None));
}

/// A clock the test moves by hand.
struct ManualClock(AtomicI64);

impl MonitorClock for ManualClock {
    fn now(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

type Answer = Pin<Box<dyn Future<Output = ApiResult<HostStatsOutcome>> + Send>>;
type SshReader = Box<dyn Fn(&str, HostStatsRequest) -> Answer + Send + Sync>;

struct StubReader {
    answer: SshReader,
    ssh_calls: Mutex<Vec<(String, HostStatsRequest)>>,
    local_calls: Mutex<Vec<HostStatsDetail>>,
    retries: Mutex<Vec<String>>,
}

#[async_trait]
impl MonitorReader for StubReader {
    async fn local(&self, detail: HostStatsDetail) -> ApiResult<HostStatsOutcome> {
        self.local_calls.lock().unwrap().push(detail);
        Ok(HostStatsOutcome::Ok {
            sample: Box::new(HostStatsSample {
                hostname: Some("laptop".into()),
                ..HostStatsSample::default()
            }),
            latency_ms: None,
        })
    }

    async fn ssh(&self, conn_id: &str, request: HostStatsRequest) -> ApiResult<HostStatsOutcome> {
        let answer = {
            self.ssh_calls
                .lock()
                .unwrap()
                .push((conn_id.to_string(), request));
            (self.answer)(conn_id, request)
        };
        answer.await
    }

    fn retry(&self, conn_id: &str) {
        self.retries.lock().unwrap().push(conn_id.to_string());
    }
}

struct Fixture {
    session: HostMonitorSession,
    reader: Arc<StubReader>,
    sent: Arc<Mutex<Vec<HostMonitorServerMessage>>>,
    clock: Arc<ManualClock>,
}

/// Let every reading that was started finish.
async fn settle() {
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
}

impl Fixture {
    fn new<F, Fut>(ssh: F, sources: Arc<Sources>) -> Self
    where
        F: Fn(String, HostStatsRequest) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ApiResult<HostStatsOutcome>> + Send + 'static,
    {
        let reader = Arc::new(StubReader {
            answer: Box::new(move |conn_id, request| Box::pin(ssh(conn_id.to_string(), request))),
            ssh_calls: Mutex::default(),
            local_calls: Mutex::default(),
            retries: Mutex::default(),
        });
        let sent = Arc::new(Mutex::new(Vec::new()));
        let clock = Arc::new(ManualClock(AtomicI64::new(1_000_000)));
        let outbox = sent.clone();
        let session = HostMonitorSession::new(
            reader.clone(),
            sources,
            move |message| outbox.lock().unwrap().push(message),
            clock.clone(),
        );
        Self {
            session,
            reader,
            sent,
            clock,
        }
    }

    fn answering(outcome: HostStatsOutcome, sources: Arc<Sources>) -> Self {
        Self::new(
            move |_, _| {
                let outcome = outcome.clone();
                async move { Ok(outcome) }
            },
            sources,
        )
    }

    async fn watch(&self, interval_ms: f64) {
        self.session.watch(WatchRequest {
            interval_ms,
            ..WatchRequest::default()
        });
        settle().await;
    }

    /// Move time on and let the ticker and every reading it started finish.
    async fn advance(&self, ms: i64) {
        self.clock.0.fetch_add(ms, Ordering::SeqCst);
        if self.session.ticking() {
            self.session.tick();
        }
        settle().await;
    }

    fn ssh_calls(&self) -> Vec<(String, HostStatsRequest)> {
        self.reader.ssh_calls.lock().unwrap().clone()
    }

    fn rosters(&self) -> Vec<Vec<MonitoredHost>> {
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

    /// The ids of the hosts a reading was sent for.
    fn sampled(&self) -> Vec<String> {
        self.sent
            .lock()
            .unwrap()
            .iter()
            .filter_map(|message| match message {
                HostMonitorServerMessage::Sample { id, .. } => Some(id.clone()),
                _ => None,
            })
            .collect()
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

fn ok() -> HostStatsOutcome {
    HostStatsOutcome::Ok {
        sample: Box::new(HostStatsSample {
            hostname: Some("web-01".into()),
            ..HostStatsSample::default()
        }),
        latency_ms: Some(12),
    }
}

fn state(state: MonitoredHostState, message: Option<&str>) -> HostMonitorServerMessage {
    HostMonitorServerMessage::State {
        id: WEB.into(),
        state,
        message: message.map(str::to_string),
    }
}

fn request(gpu: bool, force: bool) -> HostStatsRequest {
    HostStatsRequest {
        detail: HostStatsDetail { disk_io: true, gpu },
        force,
    }
}

const WEB: &str = "ssh::deploy@web-01.example.net:22";

fn web() -> Arc<Sources> {
    sources_of(vec![connection("c1", "web-01")])
}

#[tokio::test]
async fn reads_nothing_until_the_window_says_how_often() {
    let fixture = Fixture::answering(ok(), web());
    fixture.advance(5_000).await;
    fixture.session.tick();
    settle().await;
    assert!(fixture.sent.lock().unwrap().is_empty());
    assert!(fixture.ssh_calls().is_empty());
    assert!(!fixture.session.ticking());
}

#[tokio::test]
async fn sends_the_roster_then_each_host_as_it_answers_with_disk_counters_asked_for() {
    let fixture = Fixture::answering(ok(), web());
    fixture.watch(5_000.0).await;
    let roster = &fixture.rosters()[0];
    assert_eq!(
        roster
            .iter()
            .map(|host| host.id.as_str())
            .collect::<Vec<_>>(),
        ["local", WEB]
    );
    let mut sampled = fixture.sampled();
    sampled.sort();
    assert_eq!(sampled, ["local", WEB]);
    let sent = fixture.sent.lock().unwrap();
    let web_sample = sent.iter().find_map(|message| match message {
        HostMonitorServerMessage::Sample {
            id,
            sampled_at,
            sample,
            latency_ms,
        } if id == WEB => Some((*sampled_at, sample.hostname.clone(), *latency_ms)),
        _ => None,
    });
    assert_eq!(
        web_sample,
        Some((1_000_000, Some("web-01".to_string()), Some(12)))
    );
    assert_eq!(
        fixture.ssh_calls(),
        [("c1".to_string(), request(false, false))]
    );
    assert_eq!(
        *fixture.reader.local_calls.lock().unwrap(),
        [HostStatsDetail {
            disk_io: true,
            gpu: false
        }]
    );
}

#[tokio::test]
async fn reads_a_host_again_a_second_after_its_first_reading_then_on_the_interval() {
    let fixture = Fixture::answering(ok(), web());
    fixture.watch(10_000.0).await;
    assert_eq!(fixture.ssh_calls().len(), 1);
    fixture.advance(1_000).await;
    assert_eq!(fixture.ssh_calls().len(), 2);
    fixture.advance(5_000).await;
    assert_eq!(fixture.ssh_calls().len(), 2);
    fixture.advance(5_000).await;
    assert_eq!(fixture.ssh_calls().len(), 3);
}

#[tokio::test]
async fn does_not_start_a_second_reading_of_a_host_that_has_not_answered_yet() {
    let answer = Arc::new(tokio::sync::Semaphore::new(0));
    let slow = answer.clone();
    let fixture = Fixture::new(
        move |_, _| {
            let slow = slow.clone();
            async move {
                let _ = slow.acquire().await;
                Ok(ok())
            }
        },
        web(),
    );
    fixture.watch(2_000.0).await;
    fixture.advance(2_000).await;
    fixture.advance(2_000).await;
    assert_eq!(fixture.ssh_calls().len(), 1);
    answer.add_permits(1);
    settle().await;
    assert_eq!(fixture.sampled().iter().filter(|id| *id == WEB).count(), 1);
}

#[tokio::test]
async fn reports_a_host_that_was_not_asked_and_looks_again_without_opening_anything() {
    let fixture = Fixture::answering(HostStatsOutcome::Idle, web());
    fixture.watch(5_000.0).await;
    assert_eq!(fixture.states(), [state(MonitoredHostState::Idle, None)]);
    fixture.advance(5_000).await;
    assert_eq!(fixture.ssh_calls().len(), 2);
}

#[tokio::test]
async fn reads_a_host_the_window_asks_for_by_name_at_once() {
    let fixture = Fixture::new(
        |_, request| async move {
            Ok(if request.force {
                ok()
            } else {
                HostStatsOutcome::Idle
            })
        },
        web(),
    );
    fixture.watch(60_000.0).await;
    assert!(!fixture.sampled().iter().any(|id| id == WEB));
    fixture.session.watch(WatchRequest {
        interval_ms: 60_000.0,
        gpu: None,
        force: Some(vec!["c1".into()]),
    });
    settle().await;
    assert_eq!(
        fixture.ssh_calls().last(),
        Some(&("c1".to_string(), request(false, true)))
    );
    assert!(fixture.sampled().iter().any(|id| id == WEB));
}

#[tokio::test]
async fn gives_up_on_a_host_that_cannot_answer_until_it_has_another_connection() {
    let sources = web();
    let fixture = Fixture::answering(HostStatsOutcome::Unsupported, sources.clone());
    fixture.watch(2_000.0).await;
    assert_eq!(
        fixture.states(),
        [state(MonitoredHostState::Unsupported, None)]
    );
    fixture.advance(2_000).await;
    fixture.advance(60_000).await;
    assert_eq!(fixture.ssh_calls().len(), 1);
    // A reconnect gives the host another connection: that one is asked.
    sources.connections.lock().unwrap()[0] = connection("c9", "web-01");
    fixture.advance(2_000).await;
    assert_eq!(fixture.ssh_calls().last().unwrap().0, "c9");
}

#[tokio::test]
async fn asks_a_host_again_that_was_given_up_on_when_the_user_says_so() {
    let fixture = Fixture::answering(HostStatsOutcome::Unsupported, web());
    fixture.watch(2_000.0).await;
    fixture.session.retry(WEB);
    settle().await;
    assert_eq!(*fixture.reader.retries.lock().unwrap(), ["c1"]);
    assert_eq!(fixture.ssh_calls().len(), 2);
}

#[tokio::test]
async fn waits_longer_after_each_failed_reading_and_says_why() {
    let fixture = Fixture::new(
        |_, _| async { Err(ApiError::internal("Channel open failure")) },
        web(),
    );
    fixture.watch(2_000.0).await;
    assert_eq!(
        fixture.states(),
        [state(
            MonitoredHostState::Error,
            Some("Channel open failure")
        )]
    );
    fixture.advance(MONITOR_RETRY_DELAYS_MS[0] - 1_000).await;
    assert_eq!(fixture.ssh_calls().len(), 1);
    fixture.advance(1_000).await;
    assert_eq!(fixture.ssh_calls().len(), 2);
    fixture.advance(MONITOR_RETRY_DELAYS_MS[0]).await;
    assert_eq!(fixture.ssh_calls().len(), 2);
    fixture
        .advance(MONITOR_RETRY_DELAYS_MS[1] - MONITOR_RETRY_DELAYS_MS[0])
        .await;
    assert_eq!(fixture.ssh_calls().len(), 3);
}

#[tokio::test]
async fn treats_a_host_that_answered_too_late_as_a_failed_reading_not_as_unable() {
    let fixture = Fixture::answering(HostStatsOutcome::Timeout, web());
    fixture.watch(2_000.0).await;
    assert_eq!(
        fixture.states(),
        [state(
            MonitoredHostState::Error,
            Some("The host did not answer in time.")
        )]
    );
}

#[tokio::test]
async fn tries_the_next_connection_of_a_host_when_one_cannot_be_read() {
    let fixture = Fixture::new(
        |conn_id, _| async move {
            Ok(if conn_id == "c1" {
                HostStatsOutcome::Idle
            } else {
                ok()
            })
        },
        sources_of(vec![connection("c1", "web-01"), connection("c2", "web-01")]),
    );
    fixture.watch(5_000.0).await;
    let asked: Vec<String> = fixture
        .ssh_calls()
        .into_iter()
        .map(|(conn_id, _)| conn_id)
        .collect();
    assert_eq!(asked, ["c1", "c2"]);
    assert!(fixture.sampled().iter().any(|id| id == WEB));
    assert_eq!(fixture.states(), []);
}

#[tokio::test]
async fn says_nothing_about_a_connection_that_closed_between_the_roster_and_the_reading() {
    let fixture = Fixture::new(
        |_, _| async { Err(ApiError::not_found("connection not found")) },
        web(),
    );
    fixture.watch(5_000.0).await;
    assert_eq!(fixture.states(), [state(MonitoredHostState::Idle, None)]);
}

#[tokio::test]
async fn sends_the_roster_again_only_when_it_changed() {
    let sources = web();
    let fixture = Fixture::answering(ok(), sources.clone());
    fixture.watch(5_000.0).await;
    fixture.advance(1_000).await;
    assert_eq!(fixture.rosters().len(), 1);
    sources
        .connections
        .lock()
        .unwrap()
        .push(connection("c2", "db-01"));
    fixture.advance(1_000).await;
    let rosters = fixture.rosters();
    assert_eq!(rosters.len(), 2);
    assert_eq!(rosters[1].len(), 3);
}

#[tokio::test]
async fn asks_for_gpus_only_when_the_window_shows_them() {
    let fixture = Fixture::answering(ok(), web());
    fixture.session.watch(WatchRequest {
        interval_ms: 60_000.0,
        gpu: Some(true),
        force: None,
    });
    settle().await;
    assert_eq!(
        fixture.ssh_calls().last(),
        Some(&("c1".to_string(), request(true, false)))
    );
}

#[tokio::test]
async fn stops_reading_when_it_closes() {
    let fixture = Fixture::answering(ok(), web());
    fixture.watch(2_000.0).await;
    let before = fixture.sent.lock().unwrap().len();
    fixture.session.close();
    assert!(!fixture.session.ticking());
    fixture.advance(10_000).await;
    fixture.session.tick();
    settle().await;
    assert_eq!(fixture.sent.lock().unwrap().len(), before);
    assert_eq!(fixture.ssh_calls().len(), 1);
}

#[tokio::test]
async fn keeps_an_interval_a_window_may_ask_for() {
    // One second at least, five minutes at most; a number that is none gives the default.
    let fixture = Fixture::answering(ok(), web());
    fixture.watch(10.0).await;
    fixture.advance(1_000).await;
    assert_eq!(fixture.ssh_calls().len(), 2);
    fixture.advance(999).await;
    assert_eq!(fixture.ssh_calls().len(), 2);
    fixture.advance(1).await;
    assert_eq!(fixture.ssh_calls().len(), 3);
}
