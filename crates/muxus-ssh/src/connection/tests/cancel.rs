//! Giving up a connection that hangs (ported from `tests/unit/server/cancelled-dial.test.ts`),
//! and what the questions of a jump host say (`jump-hops.test.ts`).

use std::sync::atomic::{AtomicUsize, Ordering};

use russh::MethodKind;
use tokio::io::AsyncReadExt;
use tokio::sync::watch;

use super::*;
use crate::connection::io::jump_host_io;
use crate::connection::leases::ConnectionLeaseOwner;
use crate::connection::manager::{ConnectFailure, ConnectOptions, MuxedConnectionLease};
use crate::connection::profile::SshProfile;
use crate::testing::server::{ServerSpec, start};

const PASSWORD: &str = "secret";

/// A port that accepts connections and never says a word, like a host that hangs.
struct SilentHost {
    port: u16,
    live: Arc<AtomicUsize>,
    dials: Arc<AtomicUsize>,
}

impl SilentHost {
    async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let live = Arc::new(AtomicUsize::new(0));
        let dials = Arc::new(AtomicUsize::new(0));
        let (counted, open) = (dials.clone(), live.clone());
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                counted.fetch_add(1, Ordering::SeqCst);
                open.fetch_add(1, Ordering::SeqCst);
                let open = open.clone();
                tokio::spawn(async move {
                    let mut buffer = [0u8; 1024];
                    while matches!(socket.read(&mut buffer).await, Ok(read) if read > 0) {}
                    open.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        Self { port, live, dials }
    }

    fn live(&self) -> usize {
        self.live.load(Ordering::SeqCst)
    }

    fn dials(&self) -> usize {
        self.dials.load(Ordering::SeqCst)
    }
}

/// An io whose attempt can be given up, as a terminal does on Ctrl+C.
struct GivingUp {
    io: Arc<TestIo>,
    given_up: watch::Sender<bool>,
}

impl GivingUp {
    fn new(io: Arc<TestIo>) -> Arc<Self> {
        Arc::new(Self {
            io,
            given_up: watch::Sender::new(false),
        })
    }

    fn cancel(&self) {
        self.given_up.send_replace(true);
    }
}

impl ConnectIo for GivingUp {
    fn status(&self, message: &str, transient: bool) {
        self.io.status(message, transient);
    }
    fn prompt(&self, info: AuthPromptInfo) -> BoxFuture<'_, Result<AuthPromptResponse, Cancelled>> {
        self.io.prompt(info)
    }
    fn host_key(&self, challenge: HostKeyChallenge) -> BoxFuture<'_, Result<bool, Cancelled>> {
        self.io.host_key(challenge)
    }
    fn cancelled(&self) -> BoxFuture<'_, ()> {
        let mut given_up = self.given_up.subscribe();
        Box::pin(async move {
            let _ = given_up.wait_for(|given_up| *given_up).await;
        })
    }
    fn given_up(&self) -> bool {
        *self.given_up.borrow()
    }
}

struct Attempt {
    io: Arc<GivingUp>,
    outcome: tokio::task::JoinHandle<String>,
}

impl Attempt {
    fn cancel(&self) {
        self.io.cancel();
    }

    async fn outcome(self) -> String {
        tokio::time::timeout(Duration::from_secs(10), self.outcome)
            .await
            .expect("the attempt ends")
            .unwrap()
    }
}

fn attempt(manager: &SshConnectionManager, profile: SshProfile) -> Attempt {
    attempt_with(manager, profile, ConnectOptions::default())
}

fn attempt_with(
    manager: &SshConnectionManager,
    profile: SshProfile,
    options: ConnectOptions,
) -> Attempt {
    let io = GivingUp::new(Arc::new(TestIo::default()));
    let (manager, dial_io) = (manager.clone(), io.clone());
    let outcome = tokio::spawn(async move {
        match manager
            .connect(&profile, dial_io, ConnectionLeaseOwner::Terminal, options)
            .await
        {
            Ok(_) => "connected".to_string(),
            Err(err) => err.to_string(),
        }
    });
    Attempt { io, outcome }
}

async fn wait_until(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !check() {
        assert!(tokio::time::Instant::now() < deadline, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn sandbox() -> Sandbox {
    let sandbox = Sandbox::new();
    sandbox.write_config(&["Host *", "  IdentityAgent none"]);
    sandbox
}

fn direct(port: u16) -> SshProfile {
    SshProfile {
        use_config: Some(false),
        ..SshProfile::new(format!("root@127.0.0.1:{port}"))
    }
}

#[tokio::test]
async fn hangs_up_at_once_and_the_next_attempt_dials_anew() {
    let host = SilentHost::start().await;
    let sandbox = sandbox();
    let manager = sandbox.manager();
    let first = attempt(&manager, direct(host.port));
    wait_until("the first dial", || host.live() == 1).await;

    first.cancel();
    let second = attempt(&manager, direct(host.port));
    assert_eq!(first.outcome().await, "connection cancelled");
    wait_until("the second dial", || host.dials() == 2).await;
    wait_until("the first hung up", || host.live() == 1).await;
    second.cancel();
    assert_eq!(second.outcome().await, "connection cancelled");
}

#[tokio::test]
async fn goes_on_dialing_for_another_terminal_that_waits_for_the_same_connection() {
    let host = SilentHost::start().await;
    let sandbox = sandbox();
    let manager = sandbox.manager();
    let first = attempt(&manager, direct(host.port));
    wait_until("the dial", || host.live() == 1).await;
    let second = attempt(&manager, direct(host.port));
    wait_until("the second waits", || {
        second
            .io
            .io
            .statuses()
            .iter()
            .any(|status| status.starts_with("Waiting for the SSH connection"))
    })
    .await;

    first.cancel();
    // Whoever gave up has its answer at once; the dial goes on for the other.
    assert_eq!(first.outcome().await, "connection cancelled");
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(host.live(), 1);
    second.cancel();
    assert_eq!(second.outcome().await, "connection cancelled");
    wait_until("the dial is given up", || host.live() == 0).await;
    assert_eq!(host.dials(), 1);
}

#[tokio::test]
async fn gives_a_dial_up_when_the_attempt_is_dropped() {
    let host = SilentHost::start().await;
    let sandbox = sandbox();
    let manager = sandbox.manager();
    let first = attempt(&manager, direct(host.port));
    wait_until("the dial", || host.live() == 1).await;

    first.outcome.abort();
    wait_until("the dial is given up", || host.live() == 0).await;
}

#[tokio::test]
async fn keeps_whoever_may_be_asked_something_out_of_a_dial_nobody_waits_for() {
    let host = SilentHost::start().await;
    let sandbox = sandbox();
    let manager = sandbox.manager();
    let unattended = || ConnectOptions {
        unattended: true,
        ..ConnectOptions::default()
    };
    let background = attempt_with(&manager, direct(host.port), unattended());
    wait_until("the background dial", || host.dials() == 1).await;

    // A terminal dials for itself; another background attempt waits for either.
    let terminal = attempt(&manager, direct(host.port));
    wait_until("the terminal's own dial", || host.dials() == 2).await;
    let another = attempt_with(&manager, direct(host.port), unattended());
    wait_until("the second background attempt waits", || {
        another
            .io
            .io
            .statuses()
            .iter()
            .any(|status| status.starts_with("Waiting for the SSH connection"))
    })
    .await;
    assert_eq!(host.dials(), 2);

    for attempt in [background, terminal, another] {
        attempt.cancel();
        assert_eq!(attempt.outcome().await, "connection cancelled");
    }
    wait_until("every dial is given up", || host.live() == 0).await;
}

#[tokio::test]
async fn does_not_move_on_to_the_next_jump_route() {
    let primary = SilentHost::start().await;
    let fallback = SilentHost::start().await;
    let sandbox = sandbox();
    let manager = sandbox.manager();
    let dial = attempt(
        &manager,
        SshProfile {
            use_config: Some(false),
            proxy_jump: Some(vec![format!("127.0.0.1:{}", primary.port)]),
            proxy_jump_fallbacks: Some(vec![vec![format!("127.0.0.1:{}", fallback.port)]]),
            ..SshProfile::new("root@db.invalid")
        },
    );
    wait_until("the primary route", || primary.live() == 1).await;

    dial.cancel();
    assert_eq!(dial.outcome().await, "connection cancelled");
    assert_eq!(fallback.dials(), 0);
}

fn spec() -> ServerSpec {
    ServerSpec::new()
        .password(PASSWORD)
        .methods(&[MethodKind::Password])
}

fn host(alias: &str, port: u16, extra: &[&str]) -> Vec<String> {
    let mut lines = vec![
        format!("Host {alias}"),
        "  HostName 127.0.0.1".into(),
        "  User tester".into(),
        format!("  Port {port}"),
    ];
    lines.extend(extra.iter().map(|s| s.to_string()));
    lines
}

fn write(sandbox: &Sandbox, blocks: &[Vec<String>]) {
    let lines: Vec<&str> = blocks.iter().flatten().map(String::as_str).collect();
    sandbox.write_config(&lines);
}

async fn connect(
    manager: &SshConnectionManager,
    target: &str,
    io: Arc<dyn ConnectIo>,
) -> Result<MuxedConnectionLease, ConnectFailure> {
    manager
        .connect(
            &SshProfile::new(target),
            io,
            ConnectionLeaseOwner::Terminal,
            ConnectOptions::default(),
        )
        .await
}

#[tokio::test]
async fn gives_up_a_target_the_jump_host_cannot_reach_without_touching_who_else_uses_the_jump_host()
{
    let jump_spec = spec();
    let silent = jump_spec.silent_forward_port.clone();
    let jump = start(jump_spec).await;
    let app = start(spec()).await;
    let gone = {
        let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        probe.local_addr().unwrap().port()
    };
    let sandbox = Sandbox::new();
    write(
        &sandbox,
        &[
            host("app", app.port(), &["  ProxyJump bastion"]),
            host("gone", gone, &["  ProxyJump bastion"]),
            host("bastion", jump.port(), &[]),
        ],
    );
    let manager = sandbox.manager();

    let opener = GivingUp::new(TestIo::accepting(PASSWORD));
    let first = connect(&manager, "app", opener.clone()).await.unwrap();
    let second = connect(&manager, "app", TestIo::accepting(PASSWORD))
        .await
        .unwrap();
    *silent.lock().unwrap() = Some(gone);
    let stop = GivingUp::new(TestIo::accepting(PASSWORD));
    let dial = tokio::spawn({
        let (manager, io) = (manager.clone(), stop.clone());
        async move { connect(&manager, "gone", io).await.map(|_| ()) }
    });
    wait_until("the dial through the jump host", || {
        stop.io
            .statuses()
            .last()
            .is_some_and(|status| status.contains("via bastion over its open connection"))
    })
    .await;
    stop.cancel();
    let err = dial.await.unwrap().unwrap_err();
    assert_eq!(err.to_string(), "connection cancelled");
    assert_eq!(jump.connections(), 1);

    // Closing the terminal that dialed leaves the connection to the other one.
    opener.cancel();
    first.lease.release();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!second.lease.connection().is_closed());
    assert_eq!(app.connections(), 1);
}

/// The io of a tab that is closed at its password prompt. That it is closed is known at once;
/// its own dial hears of it when the question fails, a moment later.
struct ClosedTab {
    asked: watch::Sender<bool>,
    closed: watch::Sender<bool>,
    heard: watch::Sender<bool>,
}

impl ClosedTab {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            asked: watch::Sender::new(false),
            closed: watch::Sender::new(false),
            heard: watch::Sender::new(false),
        })
    }
}

impl ConnectIo for ClosedTab {
    fn status(&self, _message: &str, _transient: bool) {}
    fn prompt(
        &self,
        _info: AuthPromptInfo,
    ) -> BoxFuture<'_, Result<AuthPromptResponse, Cancelled>> {
        Box::pin(async move {
            self.asked.send_replace(true);
            let mut heard = self.heard.subscribe();
            let _ = heard.wait_for(|heard| *heard).await;
            Err(Cancelled)
        })
    }
    fn host_key(&self, _challenge: HostKeyChallenge) -> BoxFuture<'_, Result<bool, Cancelled>> {
        Box::pin(async { Ok(true) })
    }
    fn given_up(&self) -> bool {
        *self.closed.borrow()
    }
}

/// Muxus fix: the next session to a host was now and then told "authentication cancelled"
/// without having been asked anything. It had found the dial of a tab closed a moment
/// before, still running because the close had not reached it, and waited for that one.
#[tokio::test]
async fn hands_nobody_the_cancelled_question_of_a_tab_closed_before_they_came() {
    let server = start(spec()).await;
    let sandbox = Sandbox::new();
    write(&sandbox, &[host("lab", server.port(), &[])]);
    let manager = sandbox.manager();

    let tab = ClosedTab::new();
    let first = tokio::spawn({
        let (manager, io) = (manager.clone(), tab.clone());
        async move { connect(&manager, "lab", io).await.map(|_| ()) }
    });
    let mut asked = tab.asked.subscribe();
    tokio::time::timeout(Duration::from_secs(10), asked.wait_for(|asked| *asked))
        .await
        .expect("the first dial asks its question")
        .unwrap();
    tab.closed.send_replace(true);

    // Whoever comes now dials for itself and is asked.
    let io = TestIo::accepting(PASSWORD);
    let second = tokio::time::timeout(
        Duration::from_secs(10),
        connect(&manager, "lab", io.clone()),
    )
    .await
    .expect("it does not wait for the closed tab's dial")
    .unwrap();
    assert_eq!(io.prompt_count(), 1);
    assert!(
        !io.statuses()
            .iter()
            .any(|status| status.starts_with("Waiting for the SSH connection"))
    );

    tab.heard.send_replace(true);
    let err = first.await.unwrap().unwrap_err();
    assert!(
        err.to_string().contains("authentication cancelled"),
        "{err}"
    );
    assert!(!second.lease.connection().is_closed());
    second.lease.release();
}

/// Muxus fix: a window lets go of its connections on its own thread, and a destructor on
/// whichever thread it runs on. Ending the connection there panicked with "there is no
/// reactor running".
#[tokio::test]
async fn lets_go_of_a_connection_from_a_thread_without_a_runtime() {
    let jump = start(spec()).await;
    let app = start(spec()).await;
    let sandbox = Sandbox::new();
    write(
        &sandbox,
        &[
            host("app", app.port(), &["  ProxyJump bastion"]),
            host("bastion", jump.port(), &[]),
        ],
    );
    let manager = sandbox.manager();
    let lease = connect(&manager, "app", TestIo::accepting(PASSWORD))
        .await
        .unwrap();
    let connection = lease.lease.connection().clone();

    std::thread::spawn(move || lease.lease.release())
        .join()
        .expect("letting go needs no runtime");
    wait_until("the connection closes", || connection.is_closed()).await;
    // The jump host that is still open ends from there as well.
    std::thread::spawn(move || manager.close_all())
        .join()
        .expect("closing everything needs no runtime");
}

/// Records who a question was about and where it said the connection is going.
#[derive(Default)]
struct Asked(Mutex<Vec<Question>>);

/// What was asked ("key" or "prompt"), about which host, and for which destination.
type Question = (String, Option<String>, Option<String>);

impl ConnectIo for Asked {
    fn status(&self, _message: &str, _transient: bool) {}
    fn prompt(&self, info: AuthPromptInfo) -> BoxFuture<'_, Result<AuthPromptResponse, Cancelled>> {
        Box::pin(async move {
            let answers = crate::connection::io::answers(vec![PASSWORD; info.prompts.len()]);
            self.0
                .lock()
                .unwrap()
                .push(("prompt".into(), info.host, info.destination));
            Ok(answers)
        })
    }
    fn host_key(&self, challenge: HostKeyChallenge) -> BoxFuture<'_, Result<bool, Cancelled>> {
        Box::pin(async move {
            self.0
                .lock()
                .unwrap()
                .push(("key".into(), challenge.hop, challenge.destination));
            Ok(true)
        })
    }
}

fn asked(kind: &str, host: Option<&str>, destination: Option<&str>) -> Question {
    (
        kind.to_string(),
        host.map(str::to_string),
        destination.map(str::to_string),
    )
}

#[tokio::test]
async fn says_in_the_questions_of_every_jump_host_where_the_connection_is_going() {
    let outer = start(spec()).await;
    let inner = start(spec()).await;
    let db = start(spec()).await;
    let sandbox = Sandbox::new();
    // db is reached through inner, and inner through bastion.
    write(
        &sandbox,
        &[
            host("inner", inner.port(), &["  ProxyJump bastion"]),
            host("db", db.port(), &["  ProxyJump inner"]),
            host("bastion", outer.port(), &[]),
        ],
    );
    let manager = sandbox.manager();
    let io = Arc::new(Asked::default());
    let lease = connect(&manager, "db", io.clone()).await.unwrap();
    lease.lease.release();

    assert_eq!(
        *io.0.lock().unwrap(),
        [
            asked("key", Some("bastion"), Some("db")),
            asked("prompt", Some("bastion"), Some("db")),
            asked("key", Some("inner"), Some("db")),
            asked("prompt", Some("inner"), Some("db")),
            asked("key", None, None),
            asked("prompt", Some("db"), None),
        ]
    );
}

#[tokio::test]
async fn calls_the_host_in_them_what_the_sidebar_calls_it() {
    let jump = start(spec()).await;
    let app = start(spec()).await;
    let sandbox = Sandbox::new();
    write(
        &sandbox,
        &[
            host("app", app.port(), &["  ProxyJump bastion"]),
            host("bastion", jump.port(), &[]),
        ],
    );
    let mut options = sandbox.options();
    options.open_ssh_host_name = Some(Arc::new(|alias: &str| {
        (alias == "app").then(|| "Billing database".to_string())
    }));
    let manager = SshConnectionManager::new(options);
    let io = Arc::new(Asked::default());
    let lease = connect(&manager, "app", io.clone()).await.unwrap();
    lease.lease.release();

    let keys: Vec<_> =
        io.0.lock()
            .unwrap()
            .iter()
            .filter(|(kind, ..)| kind == "key")
            .cloned()
            .collect();
    assert_eq!(
        keys,
        [
            asked("key", Some("bastion"), Some("Billing database")),
            asked("key", None, None),
        ]
    );
}

#[tokio::test]
async fn uses_the_name_the_person_gave_the_connection_but_not_for_a_question_of_the_vault() {
    let recorded = Arc::new(TestIo::default());
    let io = jump_host_io(recorded.clone(), "win-build");
    let question = |host: Option<&str>, name: Option<&str>| AuthPromptInfo {
        host: host.map(str::to_string),
        destination: host.map(|_| "gateway".to_string()),
        name: name.map(str::to_string),
        instructions: None,
        prompts: Vec::new(),
        purpose: None,
        remember_password: None,
        skip_label: None,
    };
    let _ = io.prompt(question(Some("bastion"), None)).await;
    let _ = io
        .prompt(question(None, Some("Unlock password vault")))
        .await;

    let prompts = recorded.prompts.lock().unwrap();
    assert_eq!(prompts[0].host.as_deref(), Some("bastion"));
    assert_eq!(prompts[0].destination.as_deref(), Some("win-build"));
    assert_eq!(prompts[1].name.as_deref(), Some("Unlock password vault"));
    assert_eq!(prompts[1].destination, None);
}
