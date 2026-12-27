//! Port of `tests/unit/server/host-stats-reader.test.ts`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use muxus_core::api::HostStatsSample;
use muxus_session::stats::reader::{
    ClosedProbe, HostStatsOutcome, HostStatsReader, HostStatsRequest, HostStatsSources,
    LeasedSystemSession, LeasedTransport, host_identity,
};
use muxus_session::stats::{HostStatsDetail, RemoteCommand, host_stats_script};
use tokio::io::{AsyncRead, AsyncWriteExt};
use tokio::sync::Semaphore;

const OUTPUT: &str = "@@muxus:begin\n@@muxus:hostname\nweb-01\n@@muxus:end";

/// A live connection as the reader sees it: a transport, and what is known about the host.
pub(crate) struct FakeHost {
    pub id: String,
    /// What an exec is answered with, or the error the channel is refused with.
    pub reply: Result<String, String>,
    pub ran_command: bool,
    pub commands_declined: bool,
    pub profile_id: Option<String>,
    /// The channel stays silent until this is opened.
    pub gate: Option<Arc<Semaphore>>,
    pub commands: Mutex<Vec<String>>,
    /// The scripts written to the channels, in the order they were opened.
    pub written: Mutex<Vec<String>>,
    pub closed: AtomicBool,
    pub releases: AtomicUsize,
}

impl FakeHost {
    pub(crate) fn new(id: &str) -> Self {
        Self {
            id: id.into(),
            reply: Ok(OUTPUT.into()),
            ran_command: true,
            commands_declined: false,
            profile_id: None,
            gate: None,
            commands: Mutex::default(),
            written: Mutex::default(),
            closed: AtomicBool::new(false),
            releases: AtomicUsize::new(0),
        }
    }

    pub(crate) fn replying(id: &str, reply: Result<&str, &str>) -> Self {
        Self {
            reply: reply.map(str::to_string).map_err(str::to_string),
            ..Self::new(id)
        }
    }

    pub(crate) fn execs(&self) -> usize {
        self.commands.lock().unwrap().len()
    }

    pub(crate) fn releases(&self) -> usize {
        self.releases.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl RemoteCommand for FakeHost {
    async fn exec(
        &self,
        command: &str,
        stdin: Vec<u8>,
    ) -> Result<Box<dyn AsyncRead + Send + Unpin>, String> {
        self.commands.lock().unwrap().push(command.to_string());
        let reply = self.reply.clone()?;
        self.written
            .lock()
            .unwrap()
            .push(String::from_utf8(stdin).unwrap());
        let (mut channel, stdout) = tokio::io::duplex(64 * 1024);
        let gate = self.gate.clone();
        tokio::spawn(async move {
            if let Some(gate) = gate {
                let _ = gate.acquire().await;
            }
            let _ = channel.write_all(reply.as_bytes()).await;
        });
        Ok(Box::new(stdout))
    }
}

struct FakeLease(Arc<FakeHost>);

impl Drop for FakeLease {
    fn drop(&mut self) {
        self.0.releases.fetch_add(1, Ordering::SeqCst);
    }
}

impl LeasedTransport for FakeLease {
    fn id(&self) -> String {
        self.0.id.clone()
    }

    fn identity(&self) -> String {
        host_identity(
            self.0.profile_id.as_deref(),
            "deploy",
            "web-01.example.net",
            22,
        )
    }

    fn ran_command(&self) -> bool {
        self.0.ran_command
    }

    fn commands_declined(&self) -> bool {
        self.0.commands_declined
    }

    fn remote(&self) -> &dyn RemoteCommand {
        self.0.as_ref()
    }

    fn closed_probe(&self) -> ClosedProbe {
        let host = self.0.clone();
        Arc::new(move || host.closed.load(Ordering::SeqCst))
    }
}

/// A session of the computer's `ssh` program that answers every script with [`OUTPUT`].
#[derive(Default)]
struct FakeSystem {
    scripts: Mutex<Vec<String>>,
    releases: AtomicUsize,
}

struct FakeSystemLease(Arc<FakeSystem>);

impl Drop for FakeSystemLease {
    fn drop(&mut self) {
        self.0.releases.fetch_add(1, Ordering::SeqCst);
    }
}

#[async_trait]
impl LeasedSystemSession for FakeSystemLease {
    fn id(&self) -> String {
        "system-ssh-1".into()
    }

    async fn runs_commands(&self) -> Result<bool, String> {
        Ok(true)
    }

    async fn run_script(&self, script: String) -> Result<String, String> {
        self.0.scripts.lock().unwrap().push(script);
        Ok(OUTPUT.into())
    }

    fn closed_probe(&self) -> ClosedProbe {
        Arc::new(|| false)
    }
}

#[derive(Default)]
struct FakeSources {
    hosts: HashMap<String, Arc<FakeHost>>,
    system: Option<Arc<FakeSystem>>,
}

impl HostStatsSources for FakeSources {
    fn acquire(&self, conn_id: &str) -> Option<Box<dyn LeasedTransport>> {
        let host = self.hosts.get(conn_id)?;
        Some(Box::new(FakeLease(host.clone())))
    }

    fn acquire_system(&self, _conn_id: &str) -> Option<Box<dyn LeasedSystemSession>> {
        let system = self.system.as_ref()?;
        Some(Box::new(FakeSystemLease(system.clone())))
    }
}

/// A reader over `hosts`, by their ids, on a computer called `this-computer`.
pub(crate) fn reader_for(hosts: &[&Arc<FakeHost>]) -> HostStatsReader {
    let sources = FakeSources {
        hosts: hosts
            .iter()
            .map(|host| (host.id.clone(), Arc::clone(host)))
            .collect(),
        system: None,
    };
    HostStatsReader::with_local_reader(sources, |_script| async {
        HostStatsSample {
            hostname: Some("this-computer".into()),
            ..HostStatsSample::default()
        }
    })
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

fn asking(disk_io: bool, gpu: bool) -> HostStatsRequest {
    HostStatsRequest {
        detail: HostStatsDetail { disk_io, gpu },
        force: false,
    }
}

fn hostname(outcome: &HostStatsOutcome) -> Option<&str> {
    match outcome {
        HostStatsOutcome::Ok { sample, .. } => sample.hostname.as_deref(),
        _ => None,
    }
}

#[tokio::test]
async fn reads_a_host_that_runs_commands_and_releases_its_lease() {
    let host = Arc::new(FakeHost::new("c1"));
    let reader = reader_for(&[&host]);
    let outcome = reader.ssh("c1", plain()).await.unwrap();
    assert_eq!(hostname(&outcome), Some("web-01"));
    assert_eq!(*host.commands.lock().unwrap(), ["sh -s"]);
    assert_eq!(host.releases(), 1);
}

#[tokio::test]
async fn lets_a_plainer_request_ride_a_richer_reading_that_is_already_running() {
    let gate = Arc::new(Semaphore::new(0));
    let host = Arc::new(FakeHost {
        gate: Some(gate.clone()),
        ..FakeHost::new("c1")
    });
    let reader = reader_for(&[&host]);
    let monitor = reader.ssh("c1", asking(true, false));
    let status_bar = reader.ssh("c1", plain());
    gate.add_permits(8);
    let (monitor, status_bar) = tokio::join!(monitor, status_bar);
    assert_eq!(monitor, status_bar);
    assert_eq!(host.execs(), 1);
    assert_eq!(
        host.written.lock().unwrap()[0],
        host_stats_script(HostStatsDetail {
            disk_io: true,
            gpu: false
        })
    );
}

#[tokio::test]
async fn runs_a_richer_reading_of_its_own_beside_a_plainer_one() {
    let gate = Arc::new(Semaphore::new(0));
    let host = Arc::new(FakeHost {
        gate: Some(gate.clone()),
        ..FakeHost::new("c1")
    });
    let reader = reader_for(&[&host]);
    let status_bar = reader.ssh("c1", plain());
    let monitor = reader.ssh("c1", asking(true, true));
    gate.add_permits(8);
    let (status_bar, monitor) = tokio::join!(status_bar, monitor);
    assert!(status_bar.is_ok() && monitor.is_ok());
    assert_eq!(host.execs(), 2);
    assert!(host.written.lock().unwrap()[1].contains("nvidia-smi"));
}

#[tokio::test]
async fn does_not_ask_a_connection_whose_server_never_ran_a_command() {
    let host = Arc::new(FakeHost {
        ran_command: false,
        ..FakeHost::new("c1")
    });
    let reader = reader_for(&[&host]);
    assert_eq!(reader.ssh("c1", plain()).await, Ok(HostStatsOutcome::Idle));
    assert_eq!(host.execs(), 0);
    assert_eq!(host.releases(), 1);
}

#[tokio::test]
async fn asks_such_a_connection_once_when_the_user_asked_for_the_host_by_name() {
    let host = Arc::new(FakeHost {
        ran_command: false,
        ..FakeHost::new("c1")
    });
    let reader = reader_for(&[&host]);
    let outcome = reader.ssh("c1", forced()).await.unwrap();
    assert!(matches!(outcome, HostStatsOutcome::Ok { .. }));
    assert_eq!(host.execs(), 1);
}

#[tokio::test]
async fn leaves_a_host_alone_that_already_showed_it_runs_no_commands_even_when_asked_by_name() {
    // Its shell asked and got no answer: old SR OS drops the connection on the next exec.
    let host = Arc::new(FakeHost {
        ran_command: false,
        commands_declined: true,
        ..FakeHost::new("c1")
    });
    let reader = reader_for(&[&host]);
    assert_eq!(
        reader.ssh("c1", forced()).await,
        Ok(HostStatsOutcome::Unsupported)
    );
    assert_eq!(host.execs(), 0);
}

#[tokio::test]
async fn remembers_a_host_that_answered_without_the_markers_until_the_connection_closes() {
    let host = Arc::new(FakeHost::replying("c1", Ok("Invalid command\r\n")));
    let reader = reader_for(&[&host]);
    assert_eq!(
        reader.ssh("c1", plain()).await,
        Ok(HostStatsOutcome::Unsupported)
    );
    assert_eq!(
        reader.ssh("c1", plain()).await,
        Ok(HostStatsOutcome::Unsupported)
    );
    assert_eq!(host.execs(), 1);
    host.closed.store(true, Ordering::SeqCst);
    reader.ssh("c1", plain()).await.unwrap();
    assert_eq!(host.execs(), 2);
}

#[tokio::test]
async fn does_not_ask_a_host_by_name_again_on_its_next_connection_after_it_refused() {
    let first = Arc::new(FakeHost {
        ran_command: false,
        ..FakeHost::replying("c1", Err("Unable to exec"))
    });
    let second = Arc::new(FakeHost {
        ran_command: false,
        ..FakeHost::new("c2")
    });
    let reader = reader_for(&[&first, &second]);
    let refusal = reader.ssh("c1", forced()).await.unwrap_err();
    assert!(refusal.message.contains("Unable to exec"));
    // The same host, dialed again: SR OS keeps every refused channel until the connection closes.
    assert_eq!(
        reader.ssh("c2", forced()).await,
        Ok(HostStatsOutcome::Unsupported)
    );
    assert_eq!(second.execs(), 0);
}

#[tokio::test]
async fn asks_again_after_the_user_says_so() {
    let first = Arc::new(FakeHost {
        ran_command: false,
        ..FakeHost::replying("c1", Err("Unable to exec"))
    });
    let second = Arc::new(FakeHost {
        ran_command: false,
        ..FakeHost::new("c2")
    });
    let reader = reader_for(&[&first, &second]);
    assert!(reader.ssh("c1", forced()).await.is_err());
    reader.retry("c2");
    let outcome = reader.ssh("c2", forced()).await.unwrap();
    assert!(matches!(outcome, HostStatsOutcome::Ok { .. }));
}

#[tokio::test]
async fn keeps_a_failed_reading_of_a_host_that_runs_commands_retryable() {
    let host = Arc::new(FakeHost::replying("c1", Err("Channel open failure")));
    let reader = reader_for(&[&host]);
    for _ in 0..2 {
        let failure = reader.ssh("c1", plain()).await.unwrap_err();
        assert!(failure.message.contains("Channel open failure"));
    }
    assert_eq!(host.execs(), 2);
}

#[tokio::test]
async fn answers_404_for_a_connection_that_is_gone() {
    let reader = reader_for(&[]);
    let gone = reader.ssh("gone", plain()).await.unwrap_err();
    assert_eq!(
        (gone.status, gone.message.as_str()),
        (404, "connection not found")
    );
}

/// Muxus fix: a runtime that is shutting down drops a task where it is started. The reader
/// started its readings with its list locked, and what a dropped reading leaves behind takes
/// that list: the thread waited on itself, and everyone after it on the thread.
#[test]
fn answers_a_reading_asked_for_while_the_runtime_shuts_down() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let stopped = runtime.handle().clone();
    drop(runtime);

    let (answer, answered) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _entered = stopped.enter();
        let reader = reader_for(&[]);
        let first = reader.local(HostStatsDetail::default());
        // The list is free for the next reading.
        let second = reader.local(HostStatsDetail::default());
        let _ = answer.send((
            futures_lite::future::block_on(first),
            futures_lite::future::block_on(second),
        ));
    });
    let (first, second) = answered
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("the reader does not wait on itself");
    assert_eq!(first.unwrap_err().status, 500);
    assert_eq!(second.unwrap_err().status, 500);
}

#[tokio::test]
async fn reads_this_computer_with_the_script_the_viewer_asked_for() {
    let scripts = Arc::new(Mutex::new(Vec::new()));
    let seen = scripts.clone();
    let reader = HostStatsReader::with_local_reader(FakeSources::default(), move |script| {
        seen.lock().unwrap().push(script);
        async {
            HostStatsSample {
                hostname: Some("laptop".into()),
                ..HostStatsSample::default()
            }
        }
    });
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

#[tokio::test]
async fn reads_a_system_openssh_session_through_its_shared_login() {
    let system = Arc::new(FakeSystem::default());
    let reader = HostStatsReader::new(FakeSources {
        hosts: HashMap::new(),
        system: Some(system.clone()),
    });
    let outcome = reader
        .ssh("system-ssh-1", asking(true, false))
        .await
        .unwrap();
    assert_eq!(hostname(&outcome), Some("web-01"));
    assert!(matches!(
        outcome,
        HostStatsOutcome::Ok {
            latency_ms: Some(_),
            ..
        }
    ));
    assert_eq!(
        *system.scripts.lock().unwrap(),
        [host_stats_script(HostStatsDetail {
            disk_io: true,
            gpu: false
        })]
    );
    assert_eq!(system.releases.load(Ordering::SeqCst), 1);
}
