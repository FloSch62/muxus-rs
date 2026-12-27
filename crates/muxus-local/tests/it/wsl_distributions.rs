//! Port of `tests/unit/server/wsl-distributions.test.ts`, and what the TypeScript builds
//! (`tests/fixtures/wsl/golden.json`, written by `generate.mjs` beside it) byte for byte.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use muxus_core::wsl::WslLaunch;
use muxus_local::wsl::distributions::{
    START_TIMEOUT, WslCommandOptions, WslCommandResult, WslDistributions, WslDistributionsOptions,
    WslKeeper, WslSession, WslTools, decode_wsl_output, wsl_executable, wsl_failure_message,
    wsl_session_watch, wsl_terminal_environment, wsl_watch_launch,
};
use muxus_local::{Platform, WslDistribution};
use serde_json::Value;

pub(crate) fn golden() -> Value {
    serde_json::from_str(include_str!("../fixtures/wsl/golden.json")).expect("golden.json")
}

fn text(value: &Value) -> String {
    value.as_str().expect("a string").to_string()
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .expect("an array")
        .iter()
        .map(text)
        .collect()
}

fn map(value: &Value) -> HashMap<String, String> {
    value
        .as_object()
        .expect("an object")
        .iter()
        .map(|(name, value)| (name.clone(), text(value)))
        .collect()
}

fn pairs(value: Option<&Value>) -> Vec<(String, String)> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|pair| (text(&pair[0]), text(&pair[1])))
        .collect()
}

/// The watcher's script, with the tools looked for where the TypeScript looks.
fn watch_script() -> String {
    wsl_session_watch(&text(&golden()["hostToolPath"]))
}

#[derive(Default)]
struct FakeKeeper {
    released: AtomicUsize,
    exit: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl FakeKeeper {
    fn exit(&self) {
        let listener = self.exit.lock().expect("lock").take();
        if let Some(listener) = listener {
            listener();
        }
    }

    fn released(&self) -> usize {
        self.released.load(Ordering::SeqCst)
    }
}

impl WslKeeper for FakeKeeper {
    fn release(&self) {
        self.released.fetch_add(1, Ordering::SeqCst);
    }

    fn on_exit(&self, listener: Box<dyn FnOnce() + Send>) {
        *self.exit.lock().expect("lock") = Some(listener);
    }
}

type Answer = Box<dyn Fn(&[String]) -> WslCommandResult + Send + Sync>;

struct FakeWsl {
    answer: Answer,
    runs: Mutex<Vec<(Vec<String>, WslCommandOptions)>>,
    /// The distributions held, and what holds each.
    held: Mutex<Vec<String>>,
    keepers: Mutex<Vec<Arc<FakeKeeper>>>,
    /// The distributions watched with the script each watcher was given.
    watched: Mutex<Vec<(String, String)>>,
    watchers: Mutex<Vec<Arc<FakeKeeper>>>,
}

impl FakeWsl {
    fn runs(&self) -> Vec<(Vec<String>, WslCommandOptions)> {
        self.runs.lock().expect("lock").clone()
    }

    fn held(&self) -> Vec<String> {
        self.held.lock().expect("lock").clone()
    }

    fn keeper(&self, at: usize) -> Arc<FakeKeeper> {
        self.keepers.lock().expect("lock")[at].clone()
    }

    fn watched(&self) -> Vec<(String, String)> {
        self.watched.lock().expect("lock").clone()
    }

    fn watcher(&self, at: usize) -> Arc<FakeKeeper> {
        self.watchers.lock().expect("lock")[at].clone()
    }
}

impl WslTools for FakeWsl {
    fn run(&self, args: &[String], options: WslCommandOptions) -> WslCommandResult {
        self.runs
            .lock()
            .expect("lock")
            .push((args.to_vec(), options));
        (self.answer)(args)
    }

    fn hold(&self, distribution: &str) -> Arc<dyn WslKeeper> {
        let keeper = Arc::new(FakeKeeper::default());
        self.held.lock().expect("lock").push(distribution.into());
        self.keepers.lock().expect("lock").push(keeper.clone());
        keeper
    }

    fn watch(&self, distribution: &str, script: &str) -> Arc<dyn WslKeeper> {
        let watcher = Arc::new(FakeKeeper::default());
        self.watched
            .lock()
            .expect("lock")
            .push((distribution.into(), script.into()));
        self.watchers.lock().expect("lock").push(watcher.clone());
        watcher
    }
}

fn distribution(name: &str, is_default: bool) -> WslDistribution {
    WslDistribution {
        name: name.into(),
        is_default,
        running: None,
        kept: None,
        sessions: None,
        icon: None,
    }
}

fn installed() -> Vec<WslDistribution> {
    vec![
        distribution("Containerlab", true),
        distribution("Ubuntu", false),
    ]
}

fn ok(stdout: &str) -> WslCommandResult {
    WslCommandResult {
        code: Some(0),
        stdout: stdout.into(),
        stderr: String::new(),
    }
}

fn failed(stdout: &str) -> WslCommandResult {
    WslCommandResult {
        // 4294967295, as Windows reports it.
        code: Some(-1),
        stdout: stdout.into(),
        stderr: String::new(),
    }
}

const NOT_FOUND: &str =
    "Keine Distribution mit diesem Namen.\r\nFehlercode: Wsl/Service/WSL_E_DISTRO_NOT_FOUND\r\n";

/// A clock the test moves.
#[derive(Clone, Default)]
struct Clock(Arc<AtomicU64>);

impl Clock {
    fn advance(&self, ms: u64) {
        self.0.fetch_add(ms, Ordering::SeqCst);
    }
}

struct Setup {
    wsl: WslDistributions,
    fake: Arc<FakeWsl>,
    clock: Clock,
}

fn setup_with(
    answer: impl Fn(&[String]) -> WslCommandResult + Send + Sync + 'static,
    shim: Option<&str>,
    installed: Vec<WslDistribution>,
) -> Setup {
    let fake = Arc::new(FakeWsl {
        answer: Box::new(answer),
        runs: Mutex::default(),
        held: Mutex::default(),
        keepers: Mutex::default(),
        watched: Mutex::default(),
        watchers: Mutex::default(),
    });
    let clock = Clock::default();
    let shim = shim.map(PathBuf::from);
    let now = clock.clone();
    let wsl = WslDistributions::new(WslDistributionsOptions {
        tools: fake.clone(),
        installed: Arc::new(move || installed.clone()),
        shim_folder: Arc::new(move || shim.clone()),
        watch_script: watch_script(),
        clock: Some(Arc::new(move || {
            Duration::from_millis(now.0.load(Ordering::SeqCst))
        })),
    });
    Setup { wsl, fake, clock }
}

fn setup(answer: impl Fn(&[String]) -> WslCommandResult + Send + Sync + 'static) -> Setup {
    setup_with(answer, Some("/shims"), installed())
}

fn probe(lines: &[&str]) -> WslCommandResult {
    let said: Vec<String> = lines.iter().map(|line| format!("muxus:{line}")).collect();
    ok(&format!("a banner\n{}\n", said.join("\n")))
}

fn enter() -> WslLaunch {
    WslLaunch {
        distribution: Some("Containerlab".into()),
        options: ["-d", "Containerlab", "--cd", "~"]
            .map(String::from)
            .to_vec(),
        command: false,
    }
}

fn names(integration: &[(String, String)]) -> Vec<&str> {
    integration.iter().map(|(name, _)| name.as_str()).collect()
}

// --- WSL distribution state --------------------------------------------------------------

#[test]
fn says_which_installed_distributions_run() {
    let Setup { wsl, .. } = setup(|_| ok("Containerlab\r\n"));
    assert_eq!(
        wsl.list(),
        [
            WslDistribution {
                running: Some(true),
                ..distribution("Containerlab", true)
            },
            WslDistribution {
                running: Some(false),
                ..distribution("Ubuntu", false)
            },
        ]
    );
}

#[test]
fn takes_the_failure_wsl_reports_with_nothing_running_for_that() {
    let Setup { wsl, .. } = setup(|_| failed("There are no running distributions."));
    let running: Vec<_> = wsl.list().into_iter().map(|found| found.running).collect();
    assert_eq!(running, [Some(false), Some(false)]);
}

#[test]
fn claims_no_state_when_wsl_did_not_answer() {
    let Setup { wsl, .. } = setup(|_| WslCommandResult::default());
    assert_eq!(wsl.list(), installed());
    assert!(wsl.is_running("Ubuntu"));
}

#[test]
fn does_not_run_wsl_exe_where_nothing_is_installed() {
    let Setup { wsl, fake, .. } = setup_with(|_| ok(""), Some("/shims"), Vec::new());
    assert_eq!(wsl.list(), []);
    assert!(fake.runs().is_empty());
}

#[test]
fn reads_the_utf16_an_older_wsl_exe_writes() {
    let utf16: Vec<u8> = "Ubuntu\r\n"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    assert_eq!(decode_wsl_output(&utf16), "Ubuntu\r\n");
    assert_eq!(decode_wsl_output("Übung\n".as_bytes()), "Übung\n");
    // The mark some versions put first is no part of what was said.
    let marked: Vec<u8> = "\u{feff}Ubuntu"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    assert_eq!(decode_wsl_output(&marked), "Ubuntu");
}

#[test]
fn asks_which_run_once_for_all_who_ask_within_a_moment() {
    let Setup {
        wsl, fake, clock, ..
    } = setup(|_| ok("Ubuntu\r\n"));
    assert!(wsl.is_running("ubuntu"));
    assert!(!wsl.is_running("Containerlab"));
    wsl.list();
    assert_eq!(fake.runs().len(), 1);
    assert_eq!(fake.runs()[0].0, ["--list", "--running", "--quiet"]);
    assert_eq!(fake.runs()[0].1, WslCommandOptions::default());
    clock.advance(1_500);
    wsl.list();
    assert_eq!(fake.runs().len(), 2);
}

// --- entering a WSL distribution ---------------------------------------------------------

#[test]
fn starts_it_as_the_terminal_will_and_learns_where_that_lands() {
    let Setup { wsl, fake, .. } = setup(|_| {
        probe(&[
            "Containerlab",
            "/home/clab",
            "/home/clab",
            "/bin/zsh",
            "shim",
        ])
    });
    let session = wsl.prepare(&enter()).expect("starts").expect("a session");
    assert_eq!(
        fake.runs()[0].0,
        ["-d", "Containerlab", "--cd", "~", "--exec", "/bin/sh", "-s"]
    );
    assert_eq!(session.distribution, "Containerlab");
    assert_eq!(session.home, "/home/clab");
    assert_eq!(session.cwd, "/home/clab");
    assert_eq!(names(&session.integration), ["ZDOTDIR"]);
}

#[test]
fn never_points_zsh_at_startup_files_the_distribution_cannot_read() {
    let Setup { wsl, .. } =
        setup(|_| probe(&["Containerlab", "/home/clab", "/home/clab", "/bin/zsh"]));
    let session = wsl.prepare(&enter()).expect("starts").expect("a session");
    assert!(session.integration.is_empty());
}

#[test]
fn gives_bash_a_prompt_hook_but_not_a_command_run_in_its_place() {
    let Setup { wsl, .. } = setup(|_| probe(&["Ubuntu", "/home/me", "/srv", "/bin/bash"]));
    let session = wsl.prepare(&enter()).expect("starts").expect("a session");
    assert_eq!(names(&session.integration), ["PROMPT_COMMAND", "PS0"]);
    let command = WslLaunch {
        command: true,
        ..enter()
    };
    let session = wsl.prepare(&command).expect("starts").expect("a session");
    assert!(session.integration.is_empty());
}

#[test]
fn explains_a_failure_whatever_language_windows_speaks() {
    let Setup { wsl, .. } = setup(|_| failed(NOT_FOUND));
    let message = wsl.prepare(&enter()).expect_err("fails");
    assert!(message.contains("WSL has no distribution named “Containerlab”."));
}

#[test]
fn opens_the_terminal_all_the_same_when_only_the_question_failed() {
    let Setup { wsl, .. } = setup(|_| WslCommandResult {
        code: Some(127),
        stdout: String::new(),
        stderr: "sh: not found".into(),
    });
    assert_eq!(wsl.prepare(&enter()), Ok(None));
}

#[test]
fn keeps_the_message_and_code_of_a_failure_it_does_not_know() {
    assert_eq!(
        wsl_failure_message(
            "Etwas ging schief.\r\nFehlercode: Wsl/Service/E_FAIL\r\n",
            Some("Ubuntu")
        ),
        "WSL could not start “Ubuntu”: Etwas ging schief. Fehlercode: Wsl/Service/E_FAIL",
    );
}

#[test]
fn says_nothing_of_a_distribution_that_did_not_say_where_it_landed() {
    for lines in [
        &["Ubuntu", "/home/me"][..],
        &["", "/home/me", "/srv"],
        &["Ubuntu", "home", "/srv"],
        &["Ubuntu", "/home/me", "C:\\Users"],
    ] {
        let lines = lines.to_vec();
        let Setup { wsl, .. } = setup(move |_| probe(&lines));
        assert_eq!(wsl.prepare(&enter()), Ok(None));
    }
}

// --- starting and stopping WSL distributions ---------------------------------------------

#[test]
fn keeps_a_started_one_running_until_it_is_stopped() {
    let Setup { wsl, fake, .. } = setup(|args| {
        if args[0] == "--list" {
            ok("Ubuntu")
        } else {
            ok("")
        }
    });
    wsl.start("ubuntu").expect("starts");
    wsl.start("Ubuntu").expect("starts");
    assert_eq!(fake.held(), ["Ubuntu"]);
    let listed = wsl.list();
    assert_eq!(listed[1].running, Some(true));
    assert_eq!(listed[1].kept, Some(true));

    wsl.stop("Ubuntu").expect("stops");
    let stop = fake
        .runs()
        .into_iter()
        .find(|(args, _)| args[..] == ["--terminate", "Ubuntu"])
        .expect("asked to stop");
    assert_eq!(stop.1.timeout, Some(START_TIMEOUT));
    assert_eq!(fake.keeper(0).released(), 1);
    assert_eq!(wsl.list()[1].kept, None);
}

#[test]
fn notices_one_stopped_elsewhere_and_can_start_it_again() {
    let Setup { wsl, fake, .. } = setup(|_| ok(""));
    wsl.start("Ubuntu").expect("starts");
    fake.keeper(0).exit();
    assert_eq!(wsl.list()[1].kept, None);
    wsl.start("Ubuntu").expect("starts");
    assert_eq!(fake.held().len(), 2);
}

#[test]
fn lets_go_of_them_when_muxus_closes() {
    let Setup { wsl, fake, .. } = setup(|_| ok(""));
    wsl.start("Ubuntu").expect("starts");
    wsl.close();
    assert_eq!(fake.keeper(0).released(), 1);
}

#[test]
fn passes_only_installed_names_to_wsl_exe() {
    let Setup { wsl, fake, .. } = setup(|_| ok(""));
    let message = wsl.stop("--shutdown").expect_err("unknown");
    assert!(message.contains("WSL has no distribution named"));
    let message = wsl.start("Debian").expect_err("unknown");
    assert!(message.contains("WSL has no distribution named"));
    assert!(fake.runs().is_empty());
}

#[test]
fn reports_a_stop_that_failed() {
    let Setup { wsl, .. } = setup(|_| failed("Zugriff verweigert"));
    assert_eq!(
        wsl.stop("Ubuntu"),
        Err("WSL could not stop “Ubuntu”: Zugriff verweigert".to_string())
    );
    let Setup { wsl, .. } = setup(|_| failed(" \r\n"));
    assert_eq!(
        wsl.stop("Ubuntu"),
        Err("WSL could not stop “Ubuntu”.".to_string())
    );
}

#[test]
fn does_not_keep_one_that_could_not_be_started() {
    let Setup { wsl, fake, .. } = setup(|_| failed(NOT_FOUND));
    let message = wsl.start("Ubuntu").expect_err("fails");
    assert!(message.contains("WSL has no distribution named “Ubuntu”."));
    assert!(fake.held().is_empty());
    assert!(!wsl.held("Ubuntu"));
}

// --- what keeps a WSL distribution running -----------------------------------------------

#[test]
fn is_a_terminal_open_in_it_the_wish_to_keep_it_or_sessions_in_it() {
    let Setup { wsl, .. } = setup(|_| ok("Ubuntu\r\n"));
    assert!(!wsl.held("Ubuntu"));
    let first = wsl.use_distribution("Ubuntu");
    let second = wsl.use_distribution("ubuntu");
    first.release();
    first.release();
    assert!(wsl.held("Ubuntu"));
    second.release();
    assert!(!wsl.held("Ubuntu"));
    wsl.note_sessions("Ubuntu", 2);
    assert!(wsl.held("UBUNTU"));
    wsl.note_sessions("Ubuntu", 0);
    assert!(!wsl.held("Ubuntu"));
    wsl.start("Ubuntu").expect("starts");
    assert!(wsl.held("Ubuntu"));
}

#[test]
fn a_terminal_that_is_gone_no_longer_keeps_its_distribution() {
    let Setup { wsl, .. } = setup(|_| ok(""));
    let terminal = wsl.use_distribution("Ubuntu");
    assert!(wsl.held("Ubuntu"));
    drop(terminal);
    assert!(!wsl.held("Ubuntu"));
}

#[test]
fn watches_a_distribution_with_sessions_once() {
    let Setup { wsl, fake, .. } = setup(|_| ok(""));
    wsl.note_sessions("Ubuntu", 0);
    assert!(fake.watched().is_empty());
    wsl.note_sessions("Ubuntu", 1);
    wsl.note_sessions("Ubuntu", 3);
    wsl.session_started("Ubuntu");
    assert_eq!(fake.watched(), [("Ubuntu".to_string(), watch_script())]);
    assert_eq!(fake.watcher(0).released(), 0);
}

#[test]
fn counts_a_session_it_started_itself_before_any_reading_found_it() {
    let Setup { wsl, fake, .. } = setup(|_| ok(""));
    wsl.session_started("Ubuntu");
    assert!(wsl.held("Ubuntu"));
    assert_eq!(fake.watched().len(), 1);
}

#[test]
fn watches_again_once_the_watcher_left_because_the_sessions_had_ended() {
    let Setup {
        wsl, fake, clock, ..
    } = setup(|_| ok(""));
    wsl.note_sessions("Ubuntu", 1);
    clock.advance(60_000);
    fake.watcher(0).exit();
    wsl.note_sessions("Ubuntu", 1);
    assert_eq!(fake.watched().len(), 2);
}

#[test]
fn leaves_a_distribution_to_the_watcher_that_was_there_first() {
    let Setup {
        wsl, fake, clock, ..
    } = setup(|_| ok(""));
    wsl.note_sessions("Ubuntu", 1);
    // It left at once: another Muxus already watches.
    fake.watcher(0).exit();
    wsl.note_sessions("Ubuntu", 1);
    assert_eq!(fake.watched().len(), 1);
    assert!(wsl.held("Ubuntu"));
    clock.advance(61_000);
    wsl.note_sessions("Ubuntu", 1);
    assert_eq!(fake.watched().len(), 2);
}

#[test]
fn says_how_many_sessions_a_running_distribution_keeps_and_forgets_those_of_one_that_stopped() {
    let running = Arc::new(Mutex::new("Containerlab\r\nUbuntu\r\n"));
    let says = running.clone();
    let Setup { wsl, clock, .. } = setup(move |_| ok(*says.lock().expect("lock")));
    wsl.note_sessions("Ubuntu", 2);
    assert_eq!(
        wsl.list()[1],
        WslDistribution {
            running: Some(true),
            sessions: Some(2),
            ..distribution("Ubuntu", false)
        }
    );
    *running.lock().expect("lock") = "Containerlab\r\n";
    clock.advance(1_600);
    assert_eq!(
        wsl.list()[1],
        WslDistribution {
            running: Some(false),
            ..distribution("Ubuntu", false)
        }
    );
    assert!(!wsl.held("Ubuntu"));
}

#[test]
fn leaves_the_watchers_running_when_muxus_closes_and_forgets_them_when_the_distribution_is_stopped()
{
    let Setup { wsl, fake, .. } = setup(|_| ok(""));
    wsl.note_sessions("Ubuntu", 1);
    wsl.close();
    assert_eq!(fake.watcher(0).released(), 0);
    wsl.stop("Ubuntu").expect("stops");
    assert!(!wsl.held("Ubuntu"));
    wsl.note_sessions("Ubuntu", 1);
    assert_eq!(fake.watched().len(), 2);
}

#[test]
fn names_the_distribution_asked_for_as_wsl_registered_it_or_the_default_one() {
    let Setup { wsl, .. } = setup(|_| ok(""));
    assert_eq!(wsl.resolve(Some("ubuntu")), Ok("Ubuntu".to_string()));
    assert_eq!(wsl.resolve(None), Ok("Containerlab".to_string()));
    let message = wsl.resolve(Some("Debian")).expect_err("unknown");
    assert!(message.contains("WSL has no distribution named"));
    // With none marked as the default, the first one is it; with none at all, WSL has none.
    let Setup { wsl, .. } = setup_with(|_| ok(""), None, vec![distribution("Lab", false)]);
    assert_eq!(wsl.resolve(None), Ok("Lab".to_string()));
    let Setup { wsl, .. } = setup_with(|_| ok(""), None, Vec::new());
    assert_eq!(
        wsl.resolve(None),
        Err(
            "WSL has no distribution installed. Run \"wsl --install\" in PowerShell to install one."
                .to_string()
        )
    );
}

// --- the environment of a WSL terminal ---------------------------------------------------

#[test]
fn shares_what_the_terminal_can_do_and_keeps_what_was_shared_before() {
    let env = wsl_terminal_environment(
        HashMap::from(
            [
                ("COLORTERM", "truecolor"),
                ("TERM_PROGRAM", "muxus-kitty"),
                ("WSLENV", "GOPATH/l:COLORTERM"),
            ]
            .map(|(name, value)| (name.to_string(), value.to_string())),
        ),
        Some(&WslSession {
            distribution: "Ubuntu".into(),
            home: "/h".into(),
            cwd: "/h".into(),
            integration: vec![("ZDOTDIR".into(), "C:\\shims\\zsh".into())],
        }),
        Platform::Windows,
    );
    assert_eq!(env["WSLENV"], "GOPATH/l:COLORTERM:TERM_PROGRAM:ZDOTDIR/p");
    assert_eq!(env["ZDOTDIR"], "C:\\shims\\zsh");
}

#[test]
fn finds_what_windows_names_in_another_case() {
    let env = wsl_terminal_environment(
        HashMap::from(
            [("ColorTerm", "truecolor"), ("WslEnv", "GOPATH/l")]
                .map(|(name, value)| (name.to_string(), value.to_string())),
        ),
        None,
        Platform::Windows,
    );
    assert_eq!(
        env,
        HashMap::from(
            [("ColorTerm", "truecolor"), ("WSLENV", "GOPATH/l:COLORTERM")]
                .map(|(name, value)| (name.to_string(), value.to_string())),
        )
    );
}

// --- how a session watcher is started ----------------------------------------------------

fn watch_env() -> HashMap<String, String> {
    HashMap::from(
        [("SystemRoot", "C:\\Windows"), ("WSLENV", "FOO/p")]
            .map(|(name, value)| (name.to_string(), value.to_string())),
    )
}

#[test]
fn starts_wsl_exe_by_a_hidden_cmd_exe_so_that_it_stays_without_a_window_when_muxus_is_gone() {
    let launch = wsl_watch_launch("Ubuntu-24.04", &watch_script(), &watch_env());
    assert_eq!(launch.file, "C:\\Windows\\System32\\cmd.exe");
    assert_eq!(
        launch.args,
        [
            "/d",
            "/s",
            "/c",
            r#"""C:\Windows\System32\wsl.exe" -d Ubuntu-24.04 --cd ~ --exec /bin/sh -c "eval \"$MUXUS_WSL_WATCH\""""#,
        ]
    );
    assert!(launch.verbatim);
}

#[test]
fn hands_the_script_on_in_the_environment_where_cmd_exe_does_not_read_it() {
    let launch = wsl_watch_launch("Ubuntu", &watch_script(), &watch_env());
    assert!(!launch.args.join(" ").contains("flock"));
    let env = launch.env.expect("an environment of its own");
    assert_eq!(env["MUXUS_WSL_WATCH"], watch_script());
    assert_eq!(env["WSLENV"], "FOO/p:MUXUS_WSL_WATCH/u");
    assert_eq!(env["SystemRoot"], "C:\\Windows");
    let plain = HashMap::from([("SystemRoot".to_string(), "C:\\Windows".to_string())]);
    let launch = wsl_watch_launch("Ubuntu", "true", &plain);
    assert_eq!(
        launch.env.expect("an environment")["WSLENV"],
        "MUXUS_WSL_WATCH/u"
    );
}

#[test]
fn starts_a_distribution_cmd_exe_could_misread_by_wsl_exe_itself_hidden() {
    let launch = wsl_watch_launch("My & Distro", "true", &watch_env());
    assert_eq!(launch.file, "C:\\Windows\\System32\\wsl.exe");
    assert_eq!(
        launch.args,
        [
            "-d",
            "My & Distro",
            "--cd",
            "~",
            "--exec",
            "/bin/sh",
            "-c",
            "true"
        ]
    );
    assert!(!launch.verbatim);
    assert_eq!(launch.env, None);
}

// --- what the TypeScript builds, byte for byte -------------------------------------------

#[test]
fn the_watcher_script_is_the_typescripts() {
    assert_eq!(watch_script(), text(&golden()["sessionWatch"]));
}

#[test]
fn the_words_for_a_failure_are_the_typescripts() {
    let golden = golden();
    let failures = golden["failures"].as_array().expect("failures");
    assert!(failures.len() >= 13);
    for failure in failures {
        let distribution = failure.get("distribution").map(text);
        assert_eq!(
            wsl_failure_message(&text(&failure["output"]), distribution.as_deref()),
            text(&failure["message"]),
            "{failure}"
        );
    }
}

#[test]
fn a_watcher_is_started_as_the_typescript_starts_it() {
    let golden = golden();
    let launches = golden["watchLaunches"].as_array().expect("launches");
    assert!(launches.len() >= 6);
    for case in launches {
        let launch = wsl_watch_launch(
            &text(&case["distribution"]),
            &text(&case["script"]),
            &map(&case["env"]),
        );
        let expected = &case["launch"];
        assert_eq!(launch.file, text(&expected["file"]), "{case}");
        assert_eq!(launch.args, strings(&expected["args"]), "{case}");
        let options = &expected["options"];
        assert_eq!(
            launch.verbatim,
            options["windowsVerbatimArguments"]
                .as_bool()
                .unwrap_or(false),
            "{case}"
        );
        assert_eq!(launch.env, options.get("env").map(map), "{case}");
    }
}

#[test]
fn wsl_exe_is_found_where_the_typescript_finds_it() {
    let golden = golden();
    let cases = golden["executables"].as_array().expect("executables");
    assert!(cases.len() >= 4);
    for case in cases {
        assert_eq!(
            wsl_executable(&map(&case["env"])),
            text(&case["file"]),
            "{case}"
        );
    }
}

#[test]
fn the_environment_of_a_terminal_is_the_typescripts() {
    let golden = golden();
    let cases = golden["terminalEnvironments"].as_array().expect("cases");
    assert!(cases.len() >= 4);
    for case in cases {
        let session = case.get("integration").map(|integration| WslSession {
            integration: pairs(Some(integration)),
            ..WslSession::default()
        });
        // The TypeScript reads a copy of the environment, by the names as they are written.
        let env = wsl_terminal_environment(map(&case["env"]), session.as_ref(), Platform::Linux);
        assert_eq!(env, map(&case["result"]), "{case}");
    }
}

#[test]
fn a_distribution_is_asked_where_it_lands_as_the_typescript_asks() {
    let golden = golden();
    let Setup { wsl, fake, .. } = setup(|_| probe(&["Ubuntu", "/home/me", "/srv", "/bin/bash"]));
    let launch = WslLaunch {
        distribution: Some("Ubuntu".into()),
        options: ["-d", "Ubuntu", "--cd", "~"].map(String::from).to_vec(),
        command: false,
    };
    let session = wsl.prepare(&launch).expect("starts").expect("a session");
    let (args, options) = fake.runs().remove(0);
    let asked = &golden["probe"];
    assert_eq!(args, strings(&asked["args"]));
    assert_eq!(options.input, text(&asked["options"]["input"]));
    assert_eq!(
        options.env.into_iter().collect::<HashMap<_, _>>(),
        map(&asked["options"]["env"])
    );
    assert_eq!(
        options.timeout,
        asked["options"]["timeoutMs"]
            .as_u64()
            .map(Duration::from_millis)
    );
    assert_eq!(session.integration, pairs(Some(&golden["bashIntegration"])));

    let Setup { wsl, .. } =
        setup(|_| probe(&["Ubuntu", "/home/me", "/srv", "/usr/bin/zsh", "shim"]));
    let session = wsl.prepare(&launch).expect("starts").expect("a session");
    assert_eq!(session.integration, pairs(Some(&golden["zshIntegration"])));

    // Without the files of the shell integration there is nothing to point a shell at.
    let Setup { wsl, fake, .. } = setup_with(
        |_| probe(&["Ubuntu", "/home/me", "/srv", "/usr/bin/zsh", "shim"]),
        None,
        installed(),
    );
    let session = wsl.prepare(&launch).expect("starts").expect("a session");
    assert!(session.integration.is_empty());
    assert!(fake.runs()[0].1.env.is_empty());
}
