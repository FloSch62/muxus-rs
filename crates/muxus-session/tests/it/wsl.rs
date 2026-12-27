//! WSL distributions as hosts: the port of `tests/unit/server/terminal-socket-wsl.test.ts`,
//! and the routes that list, start, stop and ask a distribution.
//!
//! WSL is part of Windows, wherever the tests run: the backend is told its terminals run on
//! Windows, is given a WSL that answers as the test says, and a program of the test's own in
//! the place of `wsl.exe`, which runs here what it is asked to run in a distribution.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use muxus_core::api::WslDistribution;
use muxus_core::platform::Platform;
use muxus_core::protocol::{
    ExitReason, TerminalClientMessage, TerminalServerMessage, WslSessionInfo,
};
use muxus_core::tmux::TmuxAction;
use muxus_local::wsl::distributions::{WslCommandOptions, WslCommandResult, WslKeeper, WslTools};
use muxus_session::environments::EnvironmentSource;
use muxus_session::wsl::WslOptions;
use muxus_session::{SessionEvent, SessionHandle};
use serde_json::json;

use crate::support::{Sandbox, body, events_until, next_event, output_until, start, start_in};

const NOT_FOUND: &str =
    "Keine Distribution mit diesem Namen.\r\nFehlercode: Wsl/Service/WSL_E_DISTRO_NOT_FOUND\r\n";

#[derive(Default)]
struct Keeper {
    released: AtomicUsize,
}

impl WslKeeper for Keeper {
    fn release(&self) {
        self.released.fetch_add(1, Ordering::SeqCst);
    }

    fn on_exit(&self, _listener: Box<dyn FnOnce() + Send>) {}
}

/// The WSL of a computer with two distributions, running or not.
#[derive(Default)]
pub(crate) struct FakeWsl {
    running: Mutex<Vec<String>>,
    /// How often a distribution was started and asked where a shell lands.
    prepared: AtomicUsize,
    /// What WSL says in place of starting one.
    refuses: Mutex<Option<String>>,
    held: Mutex<Vec<String>>,
    keepers: Mutex<Vec<Arc<Keeper>>>,
    pub(crate) watched: Mutex<Vec<String>>,
}

impl FakeWsl {
    pub(crate) fn runs(&self, names: &[&str]) {
        *self.running.lock().unwrap() = names.iter().map(|name| name.to_string()).collect();
    }

    pub(crate) fn prepared(&self) -> usize {
        self.prepared.load(Ordering::SeqCst)
    }
}

impl WslTools for FakeWsl {
    fn run(&self, args: &[String], _options: WslCommandOptions) -> WslCommandResult {
        let said = |code: i32, stdout: String| WslCommandResult {
            code: Some(code),
            stdout,
            stderr: String::new(),
        };
        match args.first().map(String::as_str) {
            Some("--list") => said(0, self.running.lock().unwrap().join("\r\n")),
            Some("--terminate") => {
                self.running.lock().unwrap().retain(|name| *name != args[1]);
                said(0, String::new())
            }
            _ => {
                self.prepared.fetch_add(1, Ordering::SeqCst);
                if let Some(refusal) = self.refuses.lock().unwrap().clone() {
                    return said(-1, refusal);
                }
                let name = args
                    .iter()
                    .position(|argument| argument == "-d")
                    .map_or("Ubuntu", |at| args[at + 1].as_str());
                let mut running = self.running.lock().unwrap();
                if !running.iter().any(|known| known == name) {
                    running.push(name.to_string());
                }
                said(
                    0,
                    format!("muxus:{name}\nmuxus:/home/me\nmuxus:/home/me/work\nmuxus:/bin/bash\n"),
                )
            }
        }
    }

    fn hold(&self, distribution: &str) -> Arc<dyn WslKeeper> {
        let keeper = Arc::new(Keeper::default());
        self.held.lock().unwrap().push(distribution.to_string());
        self.keepers.lock().unwrap().push(keeper.clone());
        keeper
    }

    fn watch(&self, distribution: &str, _script: &str) -> Arc<dyn WslKeeper> {
        self.watched.lock().unwrap().push(distribution.to_string());
        Arc::new(Keeper::default())
    }
}

fn installed() -> Vec<WslDistribution> {
    let distribution = |name: &str, is_default: bool| WslDistribution {
        name: name.into(),
        is_default,
        running: None,
        kept: None,
        sessions: None,
        icon: None,
    };
    vec![distribution("Ubuntu", true), distribution("Lab", false)]
}

/// A computer with WSL, as far as the backend can tell.
pub(crate) struct Lab {
    pub(crate) sandbox: Sandbox,
    pub(crate) wsl: Arc<FakeWsl>,
    /// The program in the place of `wsl.exe`.
    pub(crate) program: String,
    /// What it was asked to run in a distribution, a line each.
    calls: PathBuf,
}

/// Write a script another process is about to run. A shell writes it: a file this process
/// held open for writing could still be open in a child another test forked at that
/// moment, and running it would fail with "Text file busy".
fn write_program(program: &Path, script: &str) {
    use std::io::Write;
    let mut writer = std::process::Command::new("sh")
        .args(["-c", "cat > \"$0\" && chmod 755 \"$0\""])
        .arg(program)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .expect("sh");
    writer
        .stdin
        .take()
        .expect("its input")
        .write_all(script.as_bytes())
        .expect("written");
    assert!(writer.wait().expect("sh ends").success());
}

impl Lab {
    /// `runs` is what the program does with a command for a distribution, as lines of `sh`
    /// after the arguments that choose the distribution are gone.
    pub(crate) async fn with(runs: &str) -> Lab {
        let dir = tempfile::tempdir().expect("a folder");
        let calls = dir.path().join("calls");
        let program = dir.path().join("wsl.exe");
        write_program(
            &program,
            &format!(
                "#!/bin/sh\n\
                 while [ $# -gt 0 ]; do case \"$1\" in --exec) shift; break ;; *) shift ;; esac; done\n\
                 # Entered without a command: the login shell.\n\
                 if [ $# -eq 0 ]; then exec /bin/sh; fi\n\
                 printf '%s\\n' \"$*\" >> '{calls}'\n\
                 {runs}\n",
                calls = calls.display(),
            ),
        );
        let wsl = Arc::new(FakeWsl::default());
        let tools = wsl.clone();
        let wsl_exe = program.to_string_lossy().into_owned();
        let sandbox = start_in(dir, |options| {
            options
                .local_environment
                .as_mut()
                .expect("a sandbox has an environment")
                .platform = Platform::Windows;
            options.wsl = WslOptions {
                tools: Some(tools),
                installed: Some(Arc::new(installed)),
                program: Some(wsl_exe.clone()),
            };
        })
        .await;
        Lab {
            sandbox,
            wsl,
            program: program.to_string_lossy().into_owned(),
            calls,
        }
    }

    /// A distribution with nothing in it: every question finds no tool to answer it.
    async fn new() -> Lab {
        Lab::with(
            "case \"$1\" in\n\
             /bin/sh) if [ \"$2\" = -s ]; then cat > /dev/null; exit 0; fi; exec \"$@\" ;;\n\
             *) printf 'ran: %s\\n' \"$*\"; sleep 1 ;;\n\
             esac",
        )
        .await
    }

    /// How often the distribution's tools were asked.
    fn asked(&self) -> usize {
        std::fs::read_to_string(&self.calls)
            .unwrap_or_default()
            .lines()
            .filter(|line| *line == "/bin/sh -s")
            .count()
    }

    /// Ask for a shell in a distribution, the way a tab does.
    fn open(&self, args: &[&str], unattended: bool) -> SessionHandle {
        self.sandbox.backend.open_session(connect(
            json!({ "kind": "local", "shell": self.program, "args": args }),
            unattended,
        ))
    }

    pub(crate) async fn listed(&self) -> Vec<WslDistribution> {
        self.sandbox
            .backend
            .wsl_distributions()
            .await
            .expect("listed")
            .distributions
    }
}

pub(crate) fn connect(profile: serde_json::Value, unattended: bool) -> TerminalClientMessage {
    body(json!({
        "op": "connect", "profile": profile, "cols": 80, "rows": 24, "unattended": unattended,
    }))
}

fn message(event: &SessionEvent) -> Option<&TerminalServerMessage> {
    match event {
        SessionEvent::Message(message) => Some(message),
        _ => None,
    }
}

/// What the tab was told until it was ready, or over.
pub(crate) async fn opened(handle: &SessionHandle) -> Vec<TerminalServerMessage> {
    events_until(handle, |event| {
        matches!(
            message(event),
            Some(TerminalServerMessage::Ready { .. } | TerminalServerMessage::Exit { .. })
        )
    })
    .await
    .iter()
    .filter_map(message)
    .cloned()
    .collect()
}

pub(crate) fn ready_wsl(told: &[TerminalServerMessage]) -> Option<Option<WslSessionInfo>> {
    told.iter().find_map(|message| match message {
        TerminalServerMessage::Ready { wsl, .. } => Some(wsl.clone()),
        _ => None,
    })
}

fn exit(told: &[TerminalServerMessage]) -> Option<&TerminalServerMessage> {
    told.iter()
        .find(|message| matches!(message, TerminalServerMessage::Exit { .. }))
}

pub(crate) async fn closed(handle: &SessionHandle) {
    handle.close();
    loop {
        if let SessionEvent::Closed { .. } = next_event(handle).await {
            return;
        }
    }
}

// --- a shell in a WSL distribution -------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn starts_a_stopped_distribution_when_the_person_opens_the_tab() {
    let lab = Lab::new().await;
    let tab = lab.open(&["-d", "Ubuntu"], false);
    let told = opened(&tab).await;
    assert_eq!(lab.wsl.prepared(), 1);
    assert_eq!(
        ready_wsl(&told),
        Some(Some(WslSessionInfo {
            distribution: "Ubuntu".into(),
            home: "/home/me".into(),
            cwd: "/home/me/work".into(),
        }))
    );
    // The shell is there.
    tab.send_data(b"echo wsl-$((40+2))\r".to_vec());
    output_until(&tab, "wsl-42").await;
    closed(&tab).await;
    lab.sandbox.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn starts_it_for_a_tab_that_comes_back_with_the_window_too_what_was_open_is_open_again() {
    let lab = Lab::new().await;
    let tab = lab.open(&["-d", "Ubuntu"], true);
    let told = opened(&tab).await;
    assert_eq!(lab.wsl.prepared(), 1);
    assert!(exit(&told).is_none());
    assert!(ready_wsl(&told).is_some());
    tab.send_data(b"echo wsl-$((40+2))\r".to_vec());
    output_until(&tab, "wsl-42").await;
    closed(&tab).await;
    lab.sandbox.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn keeps_the_distribution_in_use_for_as_long_as_the_tab_is_open() {
    let lab = Lab::new().await;
    lab.wsl.runs(&["Ubuntu"]);
    let ubuntu = EnvironmentSource::wsl("ubuntu");
    let backend = &lab.sandbox.backend;
    // Nothing keeps it running: a list that asks by itself is answered from what was read.
    backend
        .environments(ubuntu.clone(), true)
        .await
        .expect("read");
    backend
        .environments(ubuntu.clone(), true)
        .await
        .expect("read");
    assert_eq!(lab.asked(), 1);

    // Plain wsl.exe is the default distribution.
    let tab = lab.open(&[], true);
    let told = opened(&tab).await;
    let wsl = ready_wsl(&told).flatten().expect("a distribution");
    assert_eq!(wsl.distribution, "Ubuntu");
    // While the tab is open it runs anyway, and what it keeps is read as often as asked.
    backend
        .environments(ubuntu.clone(), true)
        .await
        .expect("read");
    backend
        .environments(ubuntu.clone(), true)
        .await
        .expect("read");
    assert_eq!(lab.asked(), 3);

    closed(&tab).await;
    // Released with the tab: from then on it is left alone again.
    let mut asked = lab.asked();
    for _ in 0..200 {
        backend
            .environments(ubuntu.clone(), true)
            .await
            .expect("read");
        if lab.asked() == asked {
            break;
        }
        asked = lab.asked();
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    backend
        .environments(ubuntu.clone(), true)
        .await
        .expect("read");
    assert_eq!(lab.asked(), asked);
    // A person who asks is answered with what is there now.
    backend.environments(ubuntu, false).await.expect("read");
    assert_eq!(lab.asked(), asked + 1);
    lab.sandbox.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn says_why_a_distribution_could_not_be_started() {
    let lab = Lab::new().await;
    *lab.wsl.refuses.lock().unwrap() = Some(NOT_FOUND.into());
    let tab = lab.open(&["-d", "Ubuntu"], false);
    let told = opened(&tab).await;
    match exit(&told) {
        Some(TerminalServerMessage::Exit {
            message, reason, ..
        }) => {
            assert_eq!(
                message.as_deref(),
                Some(
                    "WSL has no distribution named “Ubuntu”. It may have been renamed or removed."
                )
            );
            assert_eq!(*reason, ExitReason::Failed);
        }
        _ => panic!("the tab was not told why: {told:?}"),
    }
    lab.sandbox.stop().await;
}

async fn exit_of(tab: &SessionHandle) -> TerminalServerMessage {
    events_until(tab, |event| {
        matches!(message(event), Some(TerminalServerMessage::Exit { .. }))
    })
    .await
    .iter()
    .filter_map(message)
    .next_back()
    .cloned()
    .expect("an exit")
}

#[tokio::test(flavor = "multi_thread")]
async fn says_that_a_distribution_was_stopped_under_its_shell() {
    let lab = Lab::new().await;
    lab.wsl.runs(&["Ubuntu"]);
    // A shell that ends badly in a distribution that runs on says nothing more.
    let tab = lab.open(&["-d", "Ubuntu"], false);
    opened(&tab).await;
    tab.send_data(b"exit 3\r".to_vec());
    assert_eq!(
        exit_of(&tab).await,
        TerminalServerMessage::Exit {
            code: Some(3),
            message: None,
            reason: ExitReason::Completed,
            unanswered: None,
        }
    );

    // Stopping a distribution ends its shells with a status that does not say so.
    let tab = lab.open(&["-d", "Ubuntu"], false);
    opened(&tab).await;
    lab.wsl.runs(&[]);
    tab.send_data(b"exit 1\r".to_vec());
    assert_eq!(
        exit_of(&tab).await,
        TerminalServerMessage::Exit {
            code: Some(1),
            message: Some("“Ubuntu” was stopped.".into()),
            reason: ExitReason::Completed,
            unanswered: None,
        }
    );
    lab.sandbox.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn enters_a_container_from_inside_a_distribution() {
    let lab = Lab::new().await;
    let tab = lab.sandbox.backend.open_session(connect(
        json!({
            "kind": "local", "shell": lab.program, "args": ["-d", "Lab"],
            "environment": { "kind": "container", "runtime": "docker", "container": "web", "shell": "sh" },
        }),
        false,
    ));
    let told = opened(&tab).await;
    assert_eq!(lab.wsl.prepared(), 1);
    // A container's paths are its own, not those of the distribution it is entered from.
    assert_eq!(ready_wsl(&told), Some(None));
    // The distribution's own tool is what runs.
    output_until(&tab, "ran: docker exec -it -e TERM=xterm-256color web sh").await;
    lab.sandbox.stop().await;
}

// --- starting and stopping ---------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn lists_starts_and_stops_distributions() {
    let lab = Lab::new().await;
    lab.wsl.runs(&["Ubuntu"]);
    let backend = &lab.sandbox.backend;
    let listed = lab.listed().await;
    assert_eq!(
        listed
            .iter()
            .map(|found| (
                found.name.as_str(),
                found.is_default,
                found.running,
                found.kept
            ))
            .collect::<Vec<_>>(),
        [
            ("Ubuntu", true, Some(true), None),
            ("Lab", false, Some(false), None)
        ]
    );

    // Named in any case; the answer is the list as it is then.
    let started = backend
        .wsl_start("lab")
        .await
        .expect("started")
        .distributions;
    assert_eq!(started[1].running, Some(true));
    assert_eq!(started[1].kept, Some(true));
    assert_eq!(*lab.wsl.held.lock().unwrap(), ["Lab"]);

    let stopped = backend
        .wsl_stop("Lab")
        .await
        .expect("stopped")
        .distributions;
    assert_eq!(stopped[1].running, Some(false));
    assert_eq!(stopped[1].kept, None);
    assert_eq!(
        lab.wsl.keepers.lock().unwrap()[0]
            .released
            .load(Ordering::SeqCst),
        1
    );
    lab.sandbox.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn refuses_what_is_no_distribution_and_says_what_wsl_said() {
    let lab = Lab::new().await;
    let backend = &lab.sandbox.backend;
    for name in ["", &"x".repeat(257)] {
        let error = backend.wsl_start(name).await.expect_err("no name");
        assert_eq!(
            (error.status, error.message.as_str()),
            (400, "a distribution name is required")
        );
        let error = backend.wsl_stop(name).await.expect_err("no name");
        assert_eq!(
            (error.status, error.message.as_str()),
            (400, "a distribution name is required")
        );
    }
    let unknown = "WSL has no distribution named “Debian”. It may have been renamed or removed.";
    let error = backend.wsl_start("Debian").await.expect_err("unknown");
    assert_eq!((error.status, error.message.as_str()), (502, unknown));
    let error = backend.wsl_stop("Debian").await.expect_err("unknown");
    assert_eq!((error.status, error.message.as_str()), (502, unknown));

    *lab.wsl.refuses.lock().unwrap() = Some("Wsl/Service/CreateInstance/E_FAIL".into());
    let error = backend.wsl_start("Lab").await.expect_err("refused");
    assert_eq!(
        (error.status, error.message.as_str()),
        (
            502,
            "WSL could not start “Lab”: Wsl/Service/CreateInstance/E_FAIL"
        )
    );
    assert!(lab.wsl.held.lock().unwrap().is_empty());
    lab.sandbox.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn lets_go_of_what_it_kept_running_when_muxus_closes() {
    let lab = Lab::new().await;
    lab.sandbox.backend.wsl_start("Lab").await.expect("started");
    let wsl = lab.wsl.clone();
    lab.sandbox.stop().await;
    assert_eq!(
        wsl.keepers.lock().unwrap()[0]
            .released
            .load(Ordering::SeqCst),
        1
    );
}

// --- what a distribution runs ------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn wsl_is_part_of_windows() {
    let sandbox = start().await;
    let error = sandbox
        .backend
        .environments(EnvironmentSource::wsl("Ubuntu"), false)
        .await
        .expect_err("no WSL here");
    assert_eq!(
        (error.status, error.message.as_str()),
        (404, "WSL is part of Windows.")
    );
    let error = sandbox
        .backend
        .tmux_sessions(EnvironmentSource::wsl("Ubuntu"), true)
        .await
        .expect_err("no WSL here");
    assert_eq!(
        (error.status, error.message.as_str()),
        (404, "WSL is part of Windows.")
    );
    sandbox.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn leaves_a_stopped_distribution_stopped_for_a_question() {
    let lab = Lab::new().await;
    let backend = &lab.sandbox.backend;
    let lab_source = EnvironmentSource::wsl("lab");
    let stopped = (409, "“Lab” is not running.");
    let error = backend
        .environments(lab_source.clone(), false)
        .await
        .expect_err("stopped");
    assert_eq!((error.status, error.message.as_str()), stopped);
    let error = backend
        .environments(lab_source.clone(), true)
        .await
        .expect_err("stopped");
    assert_eq!((error.status, error.message.as_str()), stopped);
    let error = backend
        .environment_listening_ports(lab_source.clone())
        .await
        .expect_err("stopped");
    assert_eq!((error.status, error.message.as_str()), stopped);
    let error = backend
        .tmux_sessions(lab_source.clone(), true)
        .await
        .expect_err("stopped");
    assert_eq!((error.status, error.message.as_str()), stopped);
    // Nothing was started, and nothing run in it.
    assert_eq!(lab.wsl.prepared(), 0);
    assert_eq!(lab.asked(), 0);

    let error = backend
        .environments(EnvironmentSource::wsl("Debian"), false)
        .await
        .expect_err("unknown");
    assert_eq!(
        (error.status, error.message.as_str()),
        (
            404,
            "WSL has no distribution named “Debian”. It may have been renamed or removed."
        )
    );
    lab.sandbox.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn asks_a_running_distribution_through_wsl_exe() {
    let lab = Lab::new().await;
    lab.wsl.runs(&["Lab"]);
    let backend = &lab.sandbox.backend;
    let found = backend
        .environments(EnvironmentSource::wsl("Lab"), false)
        .await
        .expect("read");
    match found {
        muxus_core::environments::EnvironmentsResponse::Ok {
            environments,
            problems,
            ..
        } => {
            assert!(environments.is_empty(), "{environments:?}");
            assert!(problems.is_empty(), "{problems:?}");
        }
        other => panic!("not read: {other:?}"),
    }
    let read = lab.asked();
    assert_eq!(read, 1);
    let ports = backend
        .environment_listening_ports(EnvironmentSource::wsl("Lab"))
        .await
        .expect("read");
    // Nothing in it answers: no tool says what listens.
    assert!(matches!(
        ports,
        muxus_core::environments::ListeningPortsResponse::Unavailable { .. }
    ));
    assert!(lab.asked() > read);
    assert_eq!(lab.wsl.prepared(), 0);
    lab.sandbox.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn starts_a_stopped_distribution_for_what_a_person_asks_of_its_tmux() {
    let lab = Lab::new().await;
    let backend = &lab.sandbox.backend;
    let new_session = || TmuxAction::NewSession { name: None };
    let error = backend
        .tmux_action(EnvironmentSource::wsl("Debian"), new_session())
        .await
        .expect_err("unknown");
    assert_eq!(error.status, 404);
    assert_eq!(lab.wsl.prepared(), 0);

    // What WSL says of a distribution it cannot start is the answer.
    *lab.wsl.refuses.lock().unwrap() = Some("Wsl/Service/CreateInstance/E_FAIL".into());
    let error = backend
        .tmux_action(EnvironmentSource::wsl("Lab"), new_session())
        .await
        .expect_err("refused");
    assert_eq!(
        (error.status, error.message.as_str()),
        (
            502,
            "WSL could not start “Lab”: Wsl/Service/CreateInstance/E_FAIL"
        )
    );
    assert_eq!(lab.wsl.prepared(), 1);

    // The distribution has no tmux: the answer is tmux's, and the distribution was started.
    *lab.wsl.refuses.lock().unwrap() = None;
    let done = backend
        .tmux_action(EnvironmentSource::wsl("Lab"), new_session())
        .await
        .expect("asked");
    assert!(!done.ok);
    assert_eq!(lab.wsl.prepared(), 2);
    assert_eq!(lab.listed().await[1].running, Some(true));
    // No session was made, so nothing keeps the distribution running for one.
    assert!(lab.wsl.watched.lock().unwrap().is_empty());
    lab.sandbox.stop().await;
}

// --- the tmux of a distribution ----------------------------------------------------------

/// Ends the tmux server a test started, also when the test failed.
struct TmuxServer {
    real: PathBuf,
    socket: String,
}

impl Drop for TmuxServer {
    fn drop(&mut self) {
        let _ = std::process::Command::new(&self.real)
            .args(["-L", &self.socket, "kill-server"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

static SERVERS: AtomicUsize = AtomicUsize::new(0);

/// A distribution with a tmux in it: this computer's, as a server of the test's own that
/// reads no configuration of the person here. `None` when this computer has no tmux.
async fn lab_with_tmux() -> Option<(Lab, TmuxServer)> {
    let real = std::env::var_os("PATH").and_then(|path| {
        std::env::split_paths(&path)
            .map(|dir| dir.join("tmux"))
            .find(|candidate| candidate.is_file())
    })?;
    let socket = format!(
        "muxus-wsl-{}-{}",
        std::process::id(),
        SERVERS.fetch_add(1, Ordering::SeqCst)
    );
    let bin = tempfile::tempdir().expect("a folder").keep();
    write_program(
        &bin.join("tmux"),
        &format!(
            "#!/bin/sh\nexec '{}' -L '{socket}' -f /dev/null \"$@\"\n",
            real.display()
        ),
    );
    let lab = Lab::with(&format!(
        "PATH='{}':\"$PATH\"; export PATH\nexec \"$@\"",
        bin.display()
    ))
    .await;
    Some((lab, TmuxServer { real, socket }))
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a tmux on this computer"]
async fn keeps_a_distribution_running_for_the_tmux_sessions_in_it() {
    let Some((lab, _server)) = lab_with_tmux().await else {
        eprintln!("no tmux on this computer: skipped");
        return;
    };
    let backend = &lab.sandbox.backend;
    let source = EnvironmentSource::wsl("lab");
    // A list of sessions starts nothing.
    let error = backend
        .tmux_sessions(source.clone(), true)
        .await
        .expect_err("stopped");
    assert_eq!(
        (error.status, error.message.as_str()),
        (409, "“Lab” is not running.")
    );

    // A person starts a session: the distribution is started for it, and kept running for
    // the session, which is to outlive Muxus.
    let made = backend
        .tmux_action(
            source.clone(),
            TmuxAction::NewSession {
                name: Some("work".into()),
            },
        )
        .await
        .expect("asked");
    assert!(made.ok, "{}", made.output);
    let made = made.made.expect("a session");
    assert_eq!(lab.wsl.prepared(), 1);
    assert_eq!(*lab.wsl.watched.lock().unwrap(), ["Lab"]);

    // What the lists read of it is counted, and shown with the distribution.
    let reading = backend
        .tmux_sessions(source.clone(), true)
        .await
        .expect("read");
    let sessions = reading.environment.expect("a tmux").sessions;
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].label, "work");
    assert_eq!(lab.listed().await[1].sessions, Some(1));

    // A tab on its pane: reached through wsl.exe, as the user the profile names.
    let tab = backend.open_session(connect(
        json!({
            "kind": "local", "shell": lab.program, "args": ["-d", "Lab"],
            "environment": { "kind": "tmux", "session": made.session, "block": made.block },
        }),
        false,
    ));
    let told = opened(&tab).await;
    assert!(told.iter().any(|message| matches!(
        message,
        TerminalServerMessage::Status { message, .. } if message == "Attaching to the tmux pane …"
    )));
    // A kept session starts in the home folder of the distribution.
    assert_eq!(
        ready_wsl(&told),
        Some(Some(WslSessionInfo {
            distribution: "Lab".into(),
            home: "/home/me".into(),
            cwd: "/home/me".into(),
        }))
    );
    assert!(told.iter().any(|message| matches!(
        message,
        TerminalServerMessage::Ready { kept: Some(kept), .. } if kept.session == made.session
    )));
    assert_eq!(lab.wsl.prepared(), 2);
    tab.send_data(b"echo pane-$((40+2))\r".to_vec());
    output_until(&tab, "pane-42").await;
    closed(&tab).await;

    // With its last session gone, nothing keeps it running for one.
    let ended = backend
        .tmux_action(
            source.clone(),
            TmuxAction::EndSession {
                session: made.session.clone(),
            },
        )
        .await
        .expect("asked");
    assert!(ended.ok, "{}", ended.output);
    let reading = backend.tmux_sessions(source, true).await.expect("read");
    assert!(
        reading
            .environment
            .is_none_or(|tmux| tmux.sessions.is_empty())
    );
    assert_eq!(lab.listed().await[1].sessions, None);
    lab.sandbox.stop().await;
}

// --- source control in a distribution -----------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn reads_a_repository_with_the_git_of_its_distribution_and_leaves_a_stopped_one_alone() {
    use muxus_core::source_control::{SourceControlStatusResponse, SourceControlTarget};

    let git = |home: &Path, cwd: &Path, args: &[&str]| {
        let done = std::process::Command::new("git")
            .args(args)
            .current_dir(cwd)
            .env("HOME", home)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output();
        done.is_ok_and(|output| output.status.success())
    };
    let scratch = tempfile::tempdir().expect("a folder");
    let home = std::fs::canonicalize(scratch.path()).expect("real path");
    if !git(&home, &home, &["--version"]) {
        eprintln!("no git on this computer: skipped");
        return;
    }
    let repo = home.join("work").join("edge");
    std::fs::create_dir_all(&repo).expect("a folder");
    assert!(git(&home, &repo, &["init", "-q", "-b", "main"]));
    assert!(git(
        &home,
        &repo,
        &["config", "user.email", "test@example.com"]
    ));
    assert!(git(&home, &repo, &["config", "user.name", "Test"]));
    std::fs::write(repo.join("README.md"), "# edge\n").expect("written");
    assert!(git(&home, &repo, &["add", "."]));
    assert!(git(&home, &repo, &["commit", "-qm", "first"]));
    std::fs::write(repo.join("notes.txt"), "later\n").expect("written");

    // The distribution's git reads no settings of the person at this computer.
    let lab = Lab::with(&format!(
        "HOME='{}'; GIT_CONFIG_GLOBAL=/dev/null; GIT_CONFIG_NOSYSTEM=1\n\
         export HOME GIT_CONFIG_GLOBAL GIT_CONFIG_NOSYSTEM\nexec \"$@\"",
        home.display()
    ))
    .await;
    let backend = &lab.sandbox.backend;
    // The folder as Windows knows it: on the share of the distribution.
    let inside = repo.to_string_lossy().into_owned();
    let folder = format!("\\\\wsl.localhost\\Lab{}", inside.replace('/', "\\"));

    // Reading git starts no distribution that was stopped.
    let stopped = backend
        .source_control_status(SourceControlTarget::Local, vec![folder.clone()], false)
        .await
        .expect("answered");
    assert_eq!(
        stopped,
        SourceControlStatusResponse::Unsupported {
            message: "The WSL distribution “Lab” is stopped.".into()
        }
    );
    assert_eq!(lab.asked(), 0);
    assert_eq!(lab.wsl.prepared(), 0);

    tokio::time::sleep(std::time::Duration::from_millis(1600)).await;
    lab.wsl.runs(&["Lab"]);
    let status = backend
        .source_control_status(SourceControlTarget::Local, vec![folder.clone()], false)
        .await
        .expect("answered");
    match status {
        SourceControlStatusResponse::Ok { repositories, .. } => {
            assert_eq!(repositories.len(), 1, "{repositories:?}");
            assert_eq!(repositories[0].root, format!("//wsl.localhost/Lab{inside}"));
            assert_eq!(repositories[0].folders, [folder]);
            assert_eq!(repositories[0].head.branch.as_deref(), Some("main"));
            assert_eq!(repositories[0].changes.len(), 1);
            assert_eq!(repositories[0].changes[0].path, "notes.txt");
        }
        other => panic!("not read: {other:?}"),
    }
    assert_eq!(lab.asked(), 1);
    lab.sandbox.stop().await;
}
