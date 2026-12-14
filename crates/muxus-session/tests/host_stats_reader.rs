//! Port of `tests/unit/server/host-stats-reader.test.ts`, and of the route cases of
//! `tests/unit/server/host-stats.test.ts` (the status bar reads through the same reader).

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use muxus_core::api::{HostStatsResponse, HostStatsSample};
use muxus_session::stats::reader::{
    HostStatsOutcome, HostStatsReader, HostStatsRequest, HostStatsSources, ReadError,
    StatsConnection, StatsSystemSession, host_identity, host_stats_response,
};
use muxus_session::stats::{HostStatsDetail, RemoteCommand, host_stats_script};
use tokio::io::AsyncRead;
use tokio::sync::watch;

const OUTPUT: &str = "@@muxus:begin\n@@muxus:hostname\nweb-01\n@@muxus:end";

#[derive(Default)]
struct HostFacts {
    reply: Option<Result<String, String>>,
    ran_command: Option<bool>,
    commands_declined: bool,
    profile_id: Option<String>,
    gated: bool,
}

/// A live connection: answers each exec once its gate is open, and tells what is known about
/// the host.
struct FakeHost {
    id: String,
    facts: HostFacts,
    execs: AtomicUsize,
    written: Mutex<Vec<String>>,
    gate: watch::Sender<bool>,
    closed: watch::Sender<bool>,
}

impl FakeHost {
    fn new(id: &str, facts: HostFacts) -> Arc<Self> {
        Arc::new(Self {
            id: id.into(),
            gate: watch::channel(!facts.gated).0,
            facts,
            execs: AtomicUsize::new(0),
            written: Mutex::default(),
            closed: watch::channel(false).0,
        })
    }

    fn execs(&self) -> usize {
        self.execs.load(Ordering::SeqCst)
    }

    fn open(&self) {
        self.gate.send_replace(true);
    }

    fn close(&self) {
        self.closed.send_replace(true);
    }
}

#[async_trait]
impl RemoteCommand for FakeHost {
    async fn exec(
        &self,
        command: &str,
        stdin: Vec<u8>,
    ) -> Result<Box<dyn AsyncRead + Send + Unpin>, String> {
        assert_eq!(command, "sh -s");
        self.execs.fetch_add(1, Ordering::SeqCst);
        let reply = self
            .facts
            .reply
            .clone()
            .unwrap_or_else(|| Ok(OUTPUT.into()))?;
        self.written
            .lock()
            .unwrap()
            .push(String::from_utf8(stdin).unwrap());
        let _ = self.gate.subscribe().wait_for(|open| *open).await;
        Ok(Box::new(std::io::Cursor::new(reply.into_bytes())))
    }
}

/// A lease on a fake host; dropping it counts a release.
struct Lease {
    host: Arc<FakeHost>,
    released: Arc<AtomicUsize>,
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.released.fetch_add(1, Ordering::SeqCst);
    }
}

impl StatsConnection for Lease {
    fn id(&self) -> &str {
        &self.host.id
    }

    fn identity(&self) -> String {
        host_identity(
            self.host.facts.profile_id.as_deref(),
            "deploy",
            "web-01.example.net",
            22,
        )
    }

    fn ran_command(&self) -> bool {
        self.host.facts.ran_command.unwrap_or(true)
    }

    fn commands_declined(&self) -> bool {
        self.host.facts.commands_declined
    }

    fn remote(&self) -> &dyn RemoteCommand {
        self.host.as_ref()
    }

    fn closed(&self) -> BoxFuture<'static, ()> {
        let mut closed = self.host.closed.subscribe();
        async move {
            let _ = closed.wait_for(|closed| *closed).await;
        }
        .boxed()
    }
}

#[derive(Default)]
struct Sources {
    hosts: HashMap<String, Arc<FakeHost>>,
    system: Option<Arc<FakeSystem>>,
    acquired: Mutex<Vec<String>>,
    released: Arc<AtomicUsize>,
}

impl HostStatsSources for Sources {
    fn acquire(&self, conn_id: &str) -> Option<Box<dyn StatsConnection>> {
        self.acquired.lock().unwrap().push(conn_id.into());
        let host = self.hosts.get(conn_id)?.clone();
        Some(Box::new(Lease {
            host,
            released: self.released.clone(),
        }))
    }

    fn acquire_system(&self, _conn_id: &str) -> Option<Box<dyn StatsSystemSession>> {
        let system = self.system.clone()?;
        Some(Box::new(SystemLease(system)))
    }
}

fn reader_for(hosts: &[&Arc<FakeHost>]) -> (HostStatsReader, Arc<Sources>) {
    let sources = Arc::new(Sources {
        hosts: hosts
            .iter()
            .map(|host| (host.id.clone(), (*host).clone()))
            .collect(),
        ..Sources::default()
    });
    let reader = HostStatsReader::with_local_reader(
        sources.clone(),
        Arc::new(|_| {
            async {
                HostStatsSample {
                    hostname: Some("this-computer".into()),
                    ..HostStatsSample::default()
                }
            }
            .boxed()
        }),
    );
    (reader, sources)
}

fn plain() -> HostStatsRequest {
    HostStatsRequest::default()
}

fn forced() -> HostStatsRequest {
    HostStatsRequest {
        force: true,
        ..HostStatsRequest::default()
    }
}

fn hostname(result: &Result<HostStatsOutcome, ReadError>) -> Option<&str> {
    match result {
        Ok(HostStatsOutcome::Ok { sample, .. }) => sample.hostname.as_deref(),
        _ => None,
    }
}

const REFUSAL: &str = "Unable to exec";

async fn settle() {
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
}

#[tokio::test]
async fn reads_a_host_that_runs_commands_and_releases_its_lease() {
    let host = FakeHost::new("c1", HostFacts::default());
    let (reader, sources) = reader_for(&[&host]);
    assert_eq!(hostname(&reader.ssh("c1", plain()).await), Some("web-01"));
    assert_eq!(host.execs(), 1);
    assert_eq!(sources.released.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn lets_a_plainer_request_ride_a_richer_reading_that_is_already_running() {
    let host = FakeHost::new(
        "c1",
        HostFacts {
            gated: true,
            ..HostFacts::default()
        },
    );
    let (reader, _) = reader_for(&[&host]);
    let rich = HostStatsRequest {
        disk_io: true,
        ..plain()
    };
    let monitor = reader.ssh("c1", rich);
    let status_bar = reader.ssh("c1", plain());
    host.open();
    let (monitor, status_bar) = tokio::join!(monitor, status_bar);
    assert_eq!(monitor, status_bar);
    assert_eq!(host.execs(), 1);
    assert_eq!(
        host.written.lock().unwrap()[0],
        host_stats_script(HostStatsDetail {
            disk_io: true,
            gpu: false,
        })
    );
}

#[tokio::test]
async fn runs_a_richer_reading_of_its_own_beside_a_plainer_one() {
    let host = FakeHost::new(
        "c1",
        HostFacts {
            gated: true,
            ..HostFacts::default()
        },
    );
    let (reader, _) = reader_for(&[&host]);
    let rich = HostStatsRequest {
        disk_io: true,
        gpu: true,
        force: false,
    };
    let status_bar = reader.ssh("c1", plain());
    let monitor = reader.ssh("c1", rich);
    let opener = async {
        settle().await;
        host.open();
    };
    let (status_bar, monitor, ()) = tokio::join!(status_bar, monitor, opener);
    assert!(status_bar.is_ok() && monitor.is_ok());
    assert_eq!(host.execs(), 2);
    assert!(
        host.written
            .lock()
            .unwrap()
            .iter()
            .any(|script| script.contains("nvidia-smi"))
    );
}

#[tokio::test]
async fn does_not_ask_a_connection_whose_server_never_ran_a_command() {
    let host = FakeHost::new(
        "c1",
        HostFacts {
            ran_command: Some(false),
            ..HostFacts::default()
        },
    );
    let (reader, sources) = reader_for(&[&host]);
    assert_eq!(reader.ssh("c1", plain()).await, Ok(HostStatsOutcome::Idle));
    assert_eq!(host.execs(), 0);
    assert_eq!(sources.released.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn asks_such_a_connection_once_when_the_user_asked_for_the_host_by_name() {
    let host = FakeHost::new(
        "c1",
        HostFacts {
            ran_command: Some(false),
            ..HostFacts::default()
        },
    );
    let (reader, _) = reader_for(&[&host]);
    assert_eq!(hostname(&reader.ssh("c1", forced()).await), Some("web-01"));
    assert_eq!(host.execs(), 1);
}

#[tokio::test]
async fn leaves_a_host_alone_that_already_showed_it_runs_no_commands_even_when_asked_by_name() {
    // Its shell asked and got no answer: old SR OS drops the connection on the next exec.
    let host = FakeHost::new(
        "c1",
        HostFacts {
            ran_command: Some(false),
            commands_declined: true,
            ..HostFacts::default()
        },
    );
    let (reader, _) = reader_for(&[&host]);
    assert_eq!(
        reader.ssh("c1", forced()).await,
        Ok(HostStatsOutcome::Unsupported)
    );
    assert_eq!(host.execs(), 0);
}

#[tokio::test]
async fn remembers_a_host_that_answered_without_the_markers_until_the_connection_closes() {
    let host = FakeHost::new(
        "c1",
        HostFacts {
            reply: Some(Ok("Invalid command\r\n".into())),
            ..HostFacts::default()
        },
    );
    let (reader, _) = reader_for(&[&host]);
    assert_eq!(
        reader.ssh("c1", plain()).await,
        Ok(HostStatsOutcome::Unsupported)
    );
    assert_eq!(
        reader.ssh("c1", plain()).await,
        Ok(HostStatsOutcome::Unsupported)
    );
    assert_eq!(host.execs(), 1);
    host.close();
    settle().await;
    let _ = reader.ssh("c1", plain()).await;
    assert_eq!(host.execs(), 2);
}

#[tokio::test]
async fn does_not_ask_a_host_by_name_again_on_its_next_connection_after_it_refused() {
    let first = FakeHost::new(
        "c1",
        HostFacts {
            ran_command: Some(false),
            reply: Some(Err(REFUSAL.into())),
            ..HostFacts::default()
        },
    );
    let second = FakeHost::new(
        "c2",
        HostFacts {
            ran_command: Some(false),
            ..HostFacts::default()
        },
    );
    let (reader, _) = reader_for(&[&first, &second]);
    assert_eq!(
        reader.ssh("c1", forced()).await,
        Err(ReadError::Failed(REFUSAL.into()))
    );
    // The same host, dialed again: SR OS keeps every refused channel until the connection closes.
    assert_eq!(
        reader.ssh("c2", forced()).await,
        Ok(HostStatsOutcome::Unsupported)
    );
    assert_eq!(second.execs(), 0);
}

#[tokio::test]
async fn asks_again_after_the_user_says_so() {
    let first = FakeHost::new(
        "c1",
        HostFacts {
            ran_command: Some(false),
            reply: Some(Err(REFUSAL.into())),
            ..HostFacts::default()
        },
    );
    let second = FakeHost::new(
        "c2",
        HostFacts {
            ran_command: Some(false),
            ..HostFacts::default()
        },
    );
    let (reader, _) = reader_for(&[&first, &second]);
    assert!(reader.ssh("c1", forced()).await.is_err());
    reader.retry("c2");
    assert_eq!(hostname(&reader.ssh("c2", forced()).await), Some("web-01"));
}

#[tokio::test]
async fn keeps_a_failed_reading_of_a_host_that_runs_commands_retryable() {
    let host = FakeHost::new(
        "c1",
        HostFacts {
            reply: Some(Err("Channel open failure".into())),
            ..HostFacts::default()
        },
    );
    let (reader, _) = reader_for(&[&host]);
    let failure = Err(ReadError::Failed("Channel open failure".into()));
    assert_eq!(reader.ssh("c1", plain()).await, failure);
    assert_eq!(reader.ssh("c1", plain()).await, failure);
    assert_eq!(host.execs(), 2);
}

#[tokio::test]
async fn answers_404_for_a_connection_that_is_gone() {
    let (reader, _) = reader_for(&[]);
    assert_eq!(reader.ssh("gone", plain()).await, Err(ReadError::NotFound));
    assert_eq!(ReadError::NotFound.to_string(), "connection not found");
}

#[tokio::test]
async fn reads_this_computer_with_the_script_the_viewer_asked_for() {
    let scripts = Arc::new(Mutex::new(Vec::new()));
    let seen = scripts.clone();
    let reader = HostStatsReader::with_local_reader(
        Arc::new(Sources::default()),
        Arc::new(move |script| {
            seen.lock().unwrap().push(script);
            async {
                HostStatsSample {
                    hostname: Some("laptop".into()),
                    ..HostStatsSample::default()
                }
            }
            .boxed()
        }),
    );
    let detail = HostStatsDetail {
        disk_io: true,
        gpu: false,
    };
    assert_eq!(
        reader.local(detail).await,
        Ok(HostStatsOutcome::Ok {
            sample: Box::new(HostStatsSample {
                hostname: Some("laptop".into()),
                ..HostStatsSample::default()
            }),
            latency_ms: None,
        })
    );
    assert_eq!(*scripts.lock().unwrap(), [host_stats_script(detail)]);
}

/// A system OpenSSH session that runs commands over its shared login.
struct FakeSystem {
    scripts: Mutex<Vec<String>>,
    released: AtomicUsize,
}

struct SystemLease(Arc<FakeSystem>);

impl Drop for SystemLease {
    fn drop(&mut self) {
        self.0.released.fetch_add(1, Ordering::SeqCst);
    }
}

#[async_trait]
impl StatsSystemSession for SystemLease {
    fn id(&self) -> &str {
        "system-ssh-1"
    }

    async fn runs_commands(&self) -> Result<bool, String> {
        Ok(true)
    }

    async fn run_script(&self, script: &str) -> Result<String, String> {
        self.0.scripts.lock().unwrap().push(script.into());
        tokio::time::sleep(Duration::from_millis(2)).await;
        Ok(OUTPUT.into())
    }

    fn closed(&self) -> BoxFuture<'static, ()> {
        std::future::pending().boxed()
    }
}

#[tokio::test]
async fn reads_a_system_openssh_session_through_its_shared_login() {
    let system = Arc::new(FakeSystem {
        scripts: Mutex::default(),
        released: AtomicUsize::new(0),
    });
    let reader = HostStatsReader::with_local_reader(
        Arc::new(Sources {
            system: Some(system.clone()),
            ..Sources::default()
        }),
        Arc::new(|_| async { HostStatsSample::default() }.boxed()),
    );
    let detail = HostStatsDetail {
        disk_io: true,
        gpu: false,
    };
    let request = HostStatsRequest {
        disk_io: true,
        ..plain()
    };
    let outcome = reader.ssh("system-ssh-1", request).await;
    assert_eq!(hostname(&outcome), Some("web-01"));
    assert!(matches!(
        outcome,
        Ok(HostStatsOutcome::Ok {
            latency_ms: Some(_),
            ..
        })
    ));
    assert_eq!(*system.scripts.lock().unwrap(), [host_stats_script(detail)]);
    assert_eq!(system.released.load(Ordering::SeqCst), 1);
}

// --- the status bar route (`server/host-stats.test.ts`) -----------------------------------

fn respond(result: Result<HostStatsOutcome, ReadError>) -> Result<HostStatsResponse, ReadError> {
    result.map(|outcome| host_stats_response(&outcome, 1))
}

#[tokio::test]
async fn reads_a_live_connection_under_its_own_lease_and_releases_it() {
    let host = FakeHost::new("conn-1", HostFacts::default());
    let (reader, sources) = reader_for(&[&host]);
    let response = respond(reader.ssh("conn-1", plain()).await).unwrap();
    assert_eq!(*sources.acquired.lock().unwrap(), ["conn-1"]);
    assert_eq!(host.execs(), 1);
    assert_eq!(sources.released.load(Ordering::SeqCst), 1);
    assert!(matches!(
        response,
        HostStatsResponse::Ok { sample, .. } if sample.hostname.as_deref() == Some("web-01")
    ));
}

#[tokio::test]
async fn shares_one_reading_between_requests_for_the_same_connection() {
    let host = FakeHost::new(
        "conn-1",
        HostFacts {
            gated: true,
            ..HostFacts::default()
        },
    );
    let (reader, _) = reader_for(&[&host]);
    let opener = async {
        settle().await;
        host.open();
    };
    let (first, second, ()) = tokio::join!(
        reader.ssh("conn-1", plain()),
        reader.ssh("conn-1", plain()),
        opener
    );
    assert_eq!(host.execs(), 1);
    assert_eq!(first, second);
    // Once it is done, the next poll reads again.
    reader.ssh("conn-1", plain()).await.unwrap();
    assert_eq!(host.execs(), 2);
}

#[tokio::test]
async fn answers_unsupported_for_a_host_without_a_posix_shell() {
    let host = FakeHost::new(
        "conn-1",
        HostFacts {
            reply: Some(Ok("Invalid command\r\n".into())),
            ..HostFacts::default()
        },
    );
    let (reader, _) = reader_for(&[&host]);
    assert!(matches!(
        respond(reader.ssh("conn-1", plain()).await),
        Ok(HostStatsResponse::Unsupported { .. })
    ));
}

#[tokio::test]
async fn never_opens_a_channel_on_a_connection_whose_server_has_not_run_a_command() {
    // Old SR OS releases drop the whole transport when a second channel asks to exec.
    let host = FakeHost::new(
        "conn-1",
        HostFacts {
            ran_command: Some(false),
            ..HostFacts::default()
        },
    );
    let (reader, sources) = reader_for(&[&host]);
    assert!(matches!(
        respond(reader.ssh("conn-1", plain()).await),
        Ok(HostStatsResponse::Unsupported { .. })
    ));
    assert_eq!(host.execs(), 0);
    assert_eq!(sources.released.load(Ordering::SeqCst), 1);
}
