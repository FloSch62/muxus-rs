//! Port of `tests/tmux/sessions.test.ts`: the backend against a real tmux.
//!
//! The TypeScript tests log in to a container that has tmux. These use the tmux of this
//! computer: a server of their own (`tmux -L <name>`, behind a `tmux` put first on the
//! `PATH`), a scratch home, and the in-process SSH server running its commands with the
//! local `sh`. They need a tmux, so they are ignored unless asked for:
//!
//! `cargo test -p muxus-session --test it tmux:: -- --ignored`
//!
//! Not ported: "a host that opens few channels". The test SSH server does not count a
//! channel that runs a command against its limit; what Muxus says then is covered by
//! `muxus-tmux`'s own tests.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use muxus_core::protocol::{
    AuthPromptResponse, ExitReason, TerminalClientMessage, TerminalServerMessage,
};
use muxus_core::tmux::{
    LayoutDirection, SessionLayout, SessionServer, SplitSide, TmuxAction, TmuxActionResponse,
    TmuxEnvironment, TmuxSession,
};
use muxus_local::pty::LocalEnvironment;
use muxus_session::environments::EnvironmentSource;
use muxus_session::tmux::{
    EndingReason, TerminalEnding, TmuxAttachError, TmuxAttachOptions, TmuxAttachment,
    TmuxTerminalEvent, TmuxTerminalNotice,
};
use muxus_session::{SessionEvent, SessionHandle};
use muxus_ssh::connection::ConnectionLeaseOwner;
use muxus_ssh::testing::server::{ServerSpec, TestServer, start as start_sshd};
use regex::Regex;
use serde_json::json;

use crate::support::{Sandbox, body, next_event, start_in};

static LABS: AtomicUsize = AtomicUsize::new(0);

/// The tmux of this computer, if it has one.
fn real_tmux() -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|path| {
        std::env::split_paths(&path)
            .map(|dir| dir.join("tmux"))
            .find(|candidate| candidate.is_file())
    })
}

/// A tmux server of the test's own, and a backend that reaches it.
struct Lab {
    sandbox: Option<Sandbox>,
    env: HashMap<String, String>,
    home: PathBuf,
    scratch: PathBuf,
    real: PathBuf,
    socket: String,
    source: EnvironmentSource,
    _server: Option<TestServer>,
    dial: Option<SessionHandle>,
    /// Programs a test left running on purpose, to stop with the lab.
    pids: Vec<u32>,
}

impl Drop for Lab {
    fn drop(&mut self) {
        // Also when a test failed: nothing of it keeps running.
        let _ = std::process::Command::new(&self.real)
            .args(["-L", &self.socket, "kill-server"])
            .envs(&self.env)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        for pid in &self.pids {
            let _ = std::process::Command::new("kill")
                .arg(pid.to_string())
                .stderr(std::process::Stdio::null())
                .status();
        }
    }
}

/// Where a lab keeps its files: short enough for tmux's socket.
fn lab_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("a folder");
    if dir.path().as_os_str().len() <= 60 {
        return dir;
    }
    tempfile::Builder::new()
        .prefix("mx")
        .tempdir_in("/tmp")
        .expect("a folder")
}

impl Lab {
    /// `None` when this computer has no tmux: there is nothing to test against.
    async fn new(over_ssh: bool) -> Option<Lab> {
        let Some(real) = real_tmux() else {
            eprintln!("no tmux on this computer: skipped");
            return None;
        };
        let dir = lab_dir();
        let scratch = dir.path().join("lab");
        let home = dir.path().join("home");
        let bin = scratch.join("bin");
        let sockets = scratch.join("t");
        for folder in [&home, &bin, &sockets] {
            std::fs::create_dir_all(folder).expect("a folder");
        }
        let socket = format!(
            "muxus-it-{}-{}",
            std::process::id(),
            LABS.fetch_add(1, Ordering::SeqCst)
        );
        // Every `tmux` the backend or the test runs is this server's, and reads no
        // configuration of the person at this computer.
        let shim = bin.join("tmux");
        std::fs::write(
            &shim,
            format!(
                "#!/bin/sh\nexec '{}' -L '{socket}' -f /dev/null \"$@\"\n",
                real.display()
            ),
        )
        .expect("written");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).expect("made");
        }
        let path = format!(
            "{}:{}",
            bin.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let env: HashMap<String, String> = [
            ("HOME", home.display().to_string()),
            ("PATH", path),
            ("TMUX_TMPDIR", sockets.display().to_string()),
            ("LANG", "C.UTF-8".to_owned()),
            ("SHELL", "/bin/sh".to_owned()),
            ("TERM", "xterm-256color".to_owned()),
            (
                "USER",
                std::env::var("USER").unwrap_or_else(|_| "tester".to_owned()),
            ),
        ]
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value))
        .collect();

        let local = env.clone();
        let sandbox = start_in(dir, move |options| {
            options.local_environment = Some(LocalEnvironment {
                vars: local,
                integration_root: None,
                platform: muxus_core::platform::Platform::current(),
                system_locale: None,
            });
        })
        .await;
        let mut lab = Lab {
            sandbox: Some(sandbox),
            env,
            home,
            scratch,
            real,
            socket,
            source: EnvironmentSource::Local,
            _server: None,
            dial: None,
            pids: Vec::new(),
        };
        if over_ssh {
            let mut spec = ServerSpec::new()
                .password("pw")
                .methods(&[russh::MethodKind::Password]);
            spec.exec_shell = true;
            spec.exec_env = lab
                .env
                .iter()
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect();
            let server = start_sshd(spec).await;
            lab.sandbox().write_ssh_config(&[
                "Host lab",
                "  HostName 127.0.0.1",
                "  User tester",
                &format!("  Port {}", server.port()),
            ]);
            lab._server = Some(server);
            lab.login().await;
        }
        Some(lab)
    }

    fn sandbox(&self) -> &Sandbox {
        self.sandbox.as_ref().expect("a backend")
    }

    /// Log in, the way a tab's connection does.
    async fn login(&mut self) {
        let dial = self.sandbox().backend.open_session(body(
            json!({ "op": "dial", "profile": { "kind": "ssh", "target": "lab" } }),
        ));
        let conn_id = loop {
            match next_event(&dial).await {
                SessionEvent::Message(TerminalServerMessage::HostKey(_)) => {
                    dial.send(TerminalClientMessage::HostKeyResponse { accept: true })
                }
                SessionEvent::Message(TerminalServerMessage::AuthPrompt(_)) => {
                    dial.send(TerminalClientMessage::AuthResponse(AuthPromptResponse {
                        answers: vec!["pw".into()],
                        remember_password: None,
                        skipped: None,
                    }))
                }
                SessionEvent::Message(TerminalServerMessage::Ready { conn_id, .. }) => {
                    break conn_id;
                }
                SessionEvent::Message(TerminalServerMessage::Exit { message, .. }) => {
                    panic!("the dial failed: {message:?}")
                }
                _ => {}
            }
        };
        self.dial = Some(dial);
        self.source = EnvironmentSource::ssh(conn_id);
    }

    /// Close the connection the tabs are on, as when the network goes.
    fn drop_connection(&self) {
        let EnvironmentSource::Ssh { conn_id } = &self.source else {
            panic!("not over SSH");
        };
        let lease = self
            .sandbox()
            .backend
            .connections()
            .acquire(conn_id, ConnectionLeaseOwner::Environments)
            .expect("a live connection");
        lease.connection().close();
    }

    /// Run a command the way the person would at a prompt of their own.
    async fn user(&self, command: &str) -> Result<String, String> {
        let output = tokio::process::Command::new("sh")
            .arg("-c")
            .arg(command)
            .env_clear()
            .envs(&self.env)
            .current_dir(&self.home)
            .stdin(std::process::Stdio::null())
            .output()
            .await
            .expect("sh runs");
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
        } else {
            Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
        }
    }

    async fn did(&self, command: &str) -> String {
        match self.user(command).await {
            Ok(output) => output,
            Err(error) => panic!("{command}: {error}"),
        }
    }

    async fn environment(&self) -> TmuxEnvironment {
        let reading = self
            .sandbox()
            .backend
            .tmux_sessions(self.source.clone(), true)
            .await
            .expect("read");
        assert_eq!(reading.problem, None);
        reading.environment.expect("a tmux")
    }

    async fn labels(&self) -> Vec<String> {
        let sessions = self.environment().await.sessions;
        sessions.into_iter().map(|session| session.label).collect()
    }

    async fn session_named(&self, name: &str) -> TmuxSession {
        let sessions = self.environment().await.sessions;
        sessions
            .into_iter()
            .find(|candidate| candidate.label == name)
            .unwrap_or_else(|| panic!("no session {name}"))
    }

    async fn act(&self, action: TmuxAction) -> TmuxActionResponse {
        self.sandbox()
            .backend
            .tmux_action(self.source.clone(), action)
            .await
            .expect("asked")
    }

    /// Start a session and say where it is.
    async fn new_session(&self, name: &str) -> (String, String) {
        let made = self
            .act(TmuxAction::NewSession {
                name: Some(name.to_owned()),
            })
            .await;
        assert!(made.ok, "{}", made.output);
        let made = made.made.expect("a session");
        assert_eq!(made.name.as_deref(), Some(name));
        (made.session, made.block.expect("a pane"))
    }

    async fn try_attach(
        &self,
        wanted: TmuxAttachOptions,
    ) -> Result<TmuxAttachment, TmuxAttachError> {
        self.sandbox()
            .backend
            .attach_tmux(self.source.clone(), wanted)
            .await
    }

    async fn attach(&self, wanted: TmuxAttachOptions) -> Tab {
        match self.try_attach(wanted).await {
            Ok(attachment) => Tab::watch(attachment),
            Err(error) => panic!("not attached: {error}"),
        }
    }

    async fn stop(mut self) {
        let _ = self.user("tmux kill-server").await;
        drop(self.dial.take());
        if let Some(sandbox) = self.sandbox.take() {
            sandbox.stop().await;
        }
    }
}

/// What a tab asks for unless a test says otherwise: started if need be, 100 by 30.
fn wanted() -> TmuxAttachOptions {
    TmuxAttachOptions {
        create: true,
        cols: 100,
        rows: 30,
        ..TmuxAttachOptions::default()
    }
}

fn pane(session: &str, block: &str) -> TmuxAttachOptions {
    TmuxAttachOptions {
        session_id: Some(session.to_owned()),
        block_id: Some(block.to_owned()),
        ..wanted()
    }
}

fn sized(session: &str, block: &str, cols: u32, rows: u32) -> TmuxAttachOptions {
    TmuxAttachOptions {
        cols,
        rows,
        ..pane(session, block)
    }
}

fn panes(session: &TmuxSession) -> Vec<String> {
    session
        .windows
        .iter()
        .flat_map(|window| window.terminals.iter().map(|pane| pane.id.clone()))
        .collect()
}

/// The part of an id tmux itself knows the thing by (`$3`, `@5`, `%7`), and what is before.
fn split_id(id: &str) -> (&str, &str) {
    let at = id.find(['$', '@', '%']).expect("a tmux id");
    id.split_at(at)
}

/// What a terminal printed without the sequences that colour it, title it or move the
/// cursor.
fn plain(text: &str) -> String {
    let title = Regex::new(r"\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)").expect("a pattern");
    let control = Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]").expect("a pattern");
    let escape = Regex::new(r"\x1b(?:[@-Z\\^_c=>]|[()][0-9A-B])").expect("a pattern");
    let text = title.replace_all(text, "");
    let text = control.replace_all(&text, "");
    escape.replace_all(&text, "").into_owned()
}

const PATIENCE: Duration = Duration::from_secs(15);

/// tmux gives a pane its new size at once and tells the program inside a moment later, so
/// that dragging a window's edge is one change to it.
async fn pty_resized() {
    tokio::time::sleep(Duration::from_millis(500)).await;
}

/// Everything a tab's terminal has sent and was told.
struct Tab {
    attachment: TmuxAttachment,
    text: String,
    notices: Vec<TmuxTerminalNotice>,
    closed: bool,
}

impl Tab {
    fn watch(attachment: TmuxAttachment) -> Tab {
        let mut tab = Tab {
            attachment,
            text: String::new(),
            notices: Vec::new(),
            closed: false,
        };
        tab.hear();
        tab
    }

    fn hear(&mut self) {
        while let Some(event) = self.attachment.terminal().try_next() {
            match event {
                TmuxTerminalEvent::Data(data) => {
                    self.text.push_str(&String::from_utf8_lossy(&data))
                }
                TmuxTerminalEvent::Notice(notice) => self.notices.push(notice),
                TmuxTerminalEvent::Closed(_) => self.closed = true,
            }
        }
    }

    async fn until(&mut self, what: &str, mut holds: impl FnMut(&Tab) -> bool) {
        let deadline = tokio::time::Instant::now() + PATIENCE;
        loop {
            self.hear();
            if holds(self) {
                return;
            }
            if tokio::time::Instant::now() > deadline {
                panic!(
                    "never happened: {what}\nprinted: {:?}\ntold: {:?}",
                    plain(&self.text),
                    self.notices
                );
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Wait for something to show up in what the terminal printed.
    async fn seen(&mut self, pattern: &str) {
        let pattern = Regex::new(pattern).expect("a pattern");
        self.until(&format!("printing {pattern}"), |tab| {
            pattern.is_match(&plain(&tab.text))
        })
        .await;
    }

    async fn told(&mut self, notice: TmuxTerminalNotice) {
        self.until(&format!("{notice:?}"), |tab| tab.notices.contains(&notice))
            .await;
    }

    async fn told_size(&mut self, cols: u32, rows: u32) {
        self.told(TmuxTerminalNotice::Size { cols, rows }).await;
    }

    async fn ended(&mut self) {
        self.until("the end", |tab| tab.closed).await;
    }

    /// The size tmux last said the pane has.
    fn size(&mut self) -> Option<(u32, u32)> {
        self.hear();
        self.notices.iter().rev().find_map(|notice| match notice {
            TmuxTerminalNotice::Size { cols, rows } => Some((*cols, *rows)),
            _ => None,
        })
    }

    async fn in_folder(&mut self, path: &str) {
        self.until(&format!("the folder {path}"), |tab| {
            let last = tab.notices.iter().rev().find_map(|notice| match notice {
                TmuxTerminalNotice::Folder { path } => Some(path.as_str()),
                _ => None,
            });
            last == Some(path)
        })
        .await;
    }

    fn text(&mut self) -> String {
        self.hear();
        self.text.clone()
    }

    fn write(&self, data: &[u8]) {
        self.attachment.terminal().write(data);
    }

    fn type_line(&self, line: &str) {
        self.write(format!("{line}\r").as_bytes());
    }

    fn resize(&self, cols: u32, rows: u32) {
        self.attachment.terminal().resize(cols, rows);
    }

    fn ending(&self) -> Option<TerminalEnding> {
        self.attachment.ending()
    }

    fn close(self) {
        self.attachment.terminal().close();
    }
}

async fn eventually<F, Fut>(what: &str, mut holds: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let deadline = tokio::time::Instant::now() + PATIENCE;
    while !holds().await {
        if tokio::time::Instant::now() > deadline {
            panic!("never happened: {what}");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn gone(result: Result<TmuxAttachment, TmuxAttachError>) -> String {
    match result {
        Err(TmuxAttachError::Gone(gone)) => gone.message,
        Err(other) => panic!("not gone: {other}"),
        Ok(_) => panic!("attached"),
    }
}

fn done() -> TmuxActionResponse {
    TmuxActionResponse::done(None)
}

// --- a user's tmux ---------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a tmux on this computer"]
async fn is_found_on_the_host_without_a_server_being_started() {
    let Some(lab) = Lab::new(true).await else {
        return;
    };
    let found = lab.environment().await;
    assert!(found.sessions.is_empty());
    assert_eq!(found.unsupported, None);
    assert_eq!(
        lab.did("tmux -V").await,
        format!("tmux {}", found.version.expect("a version"))
    );
    // Looking started nothing.
    let nothing = lab.user("tmux list-sessions").await.expect_err("no server");
    assert!(
        nothing.contains("no server running") || nothing.contains("error connecting"),
        "{nothing}"
    );
    lab.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a tmux on this computer"]
async fn starts_a_session_whose_pane_takes_input_follows_the_window_s_size_and_is_listed() {
    let Some(lab) = Lab::new(true).await else {
        return;
    };
    let (session, block) = lab.new_session("work").await;

    let mut output = lab.attach(sized(&session, &block, 90, 20)).await;
    assert_eq!(output.attachment.session(), session);
    assert_eq!(output.attachment.block(), block);
    assert_eq!(output.attachment.name().as_deref(), Some("work"));
    assert_eq!(output.size(), Some((90, 20)));
    output.type_line("echo hello-$((40+2)) size-$(tput cols)x$(tput lines)");
    output.seen("hello-42 size-90x20").await;

    output.resize(100, 30);
    output.told_size(100, 30).await;
    pty_resized().await;
    output.type_line("echo now-$(tput cols)x$(tput lines)");
    output.seen("now-100x30").await;

    // Characters of several bytes arrive whole, however the input was cut.
    let line = "echo \"ünï-日本-😀\"\r".as_bytes();
    output.write(&line[..8]);
    output.write(&line[8..13]);
    output.write(&line[13..]);
    // On a line of its own: the shell's echo of the command is another line.
    output.seen("[\r\n]ünï-日本-😀").await;

    let listed = lab.session_named("work").await;
    assert_eq!(listed.id, session);
    assert_eq!(listed.server, Some(SessionServer::Tmux));
    assert_eq!(panes(&listed), std::slice::from_ref(&block));
    // The shells of a server Muxus started are the user's own, in the user's own language.
    output.type_line("echo \"lc=[${LC_ALL-unset}] lang=[$LANG]\"");
    output.seen(r"lc=\[unset\] lang=\[C\.UTF-8\]").await;
    output.type_line("echo \"caps=$TERM_PROGRAM/$PI_IMAGE_PROTOCOL/$PI_HYPERLINKS/$COLORTERM\"");
    output.seen("caps=tmux/kitty/1/truecolor").await;
    output.type_line("test -n \"$TMUX\" && echo \"pane=$TMUX_PANE\"");
    output.seen(r"pane=%\d+").await;

    // A tab that attaches later is shown what the pane already printed.
    output.close();
    let mut later = lab.attach(pane(&session, &block)).await;
    later
        .seen(r"hello-42 size-90x20[\s\S]*now-100x30[\s\S]*ünï-日本-😀")
        .await;
    // And what it prints from here on.
    later.type_line("echo later-$((1+1))");
    later.seen("later-2").await;

    // What runs in a pane and where is listed, and the names given to a window and a
    // session are followed.
    later.type_line("cd /usr/share && sleep 300");
    eventually("the program to be listed", || async {
        let listed = lab.session_named("work").await;
        let window = &listed.windows[0];
        let shown = &window.terminals[0];
        // Named after its program by tmux, which is not a name somebody gave it.
        shown.process.as_deref() == Some("sleep")
            && shown.cwd.as_deref() == Some("/usr/share")
            && (shown.columns, shown.rows) == (Some(100), Some(30))
            && window.label == "sleep"
            && window.named.is_none()
    })
    .await;

    let window = listed.windows[0].id.clone();
    let rename = |name: &str| {
        lab.act(TmuxAction::RenameWindow {
            session: session.clone(),
            window: window.clone(),
            name: name.to_owned(),
        })
    };
    assert_eq!(rename("build").await, done());
    let renamed = lab.session_named("work").await;
    assert_eq!(renamed.windows[0].label, "build");
    assert_eq!(renamed.windows[0].named, Some(true));
    // The tab hears that its session's lists changed.
    later.told(TmuxTerminalNotice::Changed).await;
    // Without a name tmux names the window after its program again.
    assert_eq!(rename("").await, done());
    eventually("the window to be tmux's to name", || async {
        lab.session_named("work").await.windows[0].named.is_none()
    })
    .await;

    let named = |name: &str| {
        lab.act(TmuxAction::RenameSession {
            session: session.clone(),
            name: name.to_owned(),
        })
    };
    assert_eq!(named("jobs").await, done());
    later
        .told(TmuxTerminalNotice::Renamed {
            name: "jobs".to_owned(),
        })
        .await;
    assert_eq!(later.attachment.name().as_deref(), Some("jobs"));
    assert_eq!(lab.session_named("jobs").await.id, session);
    assert_eq!(named("work").await, done());
    later
        .told(TmuxTerminalNotice::Renamed {
            name: "work".to_owned(),
        })
        .await;
    later.write(b"\x03");
    drop(later);
    lab.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a tmux on this computer"]
async fn tells_a_tab_the_folder_its_pane_is_in_with_no_shell_reporting_one() {
    let Some(lab) = Lab::new(true).await else {
        return;
    };
    let (session, block) = lab.new_session("folders").await;
    let mut output = lab.attach(pane(&session, &block)).await;
    let home = lab.home.display().to_string();
    // Where the pane is as the tab attaches: a session starts in the folder its tmux was
    // asked from, which for the test server's commands is the folder of the tests.
    let started_in = std::env::current_dir().expect("a folder");
    output.in_folder(&started_in.display().to_string()).await;
    // A name that holds what tmux divides its own words by arrives whole.
    let odd = lab.scratch.join("a : b|c").display().to_string();
    output.type_line(&format!("mkdir -p \"{odd}\" && cd \"{odd}\""));
    output.in_folder(&odd).await;
    // The folder of the program in front, which is where its files are.
    output.type_line("(cd /usr/share && sleep 300)");
    output.in_folder("/usr/share").await;
    output.write(b"\x03");
    output.in_folder(&odd).await;
    output.type_line("cd");
    output.in_folder(&home).await;
    // The shell said nothing of it: what the tab was told came from tmux.
    let printed = output.text();
    for report in ["\x1b]7;", "\x1b]133;", "\x1b]633;"] {
        assert!(!printed.contains(report), "{report:?}");
    }
    assert_eq!(lab.act(TmuxAction::EndSession { session }).await, done());
    assert!(lab.labels().await.is_empty());
    drop(output);
    lab.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a tmux on this computer"]
async fn shows_the_windows_and_the_panes_of_a_session_through_one_client_each_at_its_own_size() {
    let Some(lab) = Lab::new(true).await else {
        return;
    };
    let (session, block) = lab.new_session("work").await;
    let made = lab
        .act(TmuxAction::NewWindow {
            session: session.clone(),
        })
        .await;
    assert!(made.ok, "{}", made.output);
    let made = made.made.expect("a window");
    assert_eq!(made.session, session);
    let other = made.block.expect("a pane");
    let listed = lab.session_named("work").await;
    assert_eq!(panes(&listed), [block.clone(), other.clone()]);

    let mut first = lab.attach(pane(&session, &block)).await;
    let mut second = lab.attach(sized(&session, &other, 120, 40)).await;
    pty_resized().await;
    second.type_line("echo second-$(tput cols)x$(tput lines)");
    first.type_line("echo first-$(tput cols)x$(tput lines)");
    first.seen("first-100x30").await;
    // Since tmux 3.3 a client says how large each of its windows is.
    second.seen("second-120x40").await;
    // Each tab gets what its own pane prints.
    assert!(!plain(&second.text()).contains("first-"));
    assert!(!plain(&first.text()).contains("second-"));
    assert_eq!(
        lab.did("tmux list-clients -F '#{client_control_mode}'")
            .await,
        "1"
    );

    // One tab leaving does not take the other's client away, and the last one does.
    first.close();
    second.type_line("echo still-$((2+3))");
    second.seen("still-5").await;
    second.close();
    eventually("the client to detach", || async {
        lab.user("tmux list-clients").await.as_deref() == Ok("")
    })
    .await;
    // Everything is still there.
    assert_eq!(panes(&lab.session_named("work").await).len(), 2);

    // The panes of a split window get the sizes their tabs ask for, as far as they fit
    // together.
    let (_, window) = split_id(&listed.windows[1].id);
    lab.did(&format!("tmux split-window -d -h -t '{window}'"))
        .await;
    let split = lab.session_named("work").await.windows[1].clone();
    let [left, right] = [split.terminals[0].id.clone(), split.terminals[1].id.clone()];
    let Some(SessionLayout::Split {
        direction,
        first: before,
        second: after,
        ..
    }) = &split.layout
    else {
        panic!("a split");
    };
    assert_eq!(*direction, LayoutDirection::Horizontal);
    assert_eq!(before.terminals(), [left.as_str()]);
    assert_eq!(after.terminals(), [right.as_str()]);

    let mut first = lab.attach(sized(&session, &left, 60, 20)).await;
    // Its neighbour keeps its width, and no longer decides how tall the window is.
    assert_eq!(first.size(), Some((60, 20)));
    let mut second = lab.attach(sized(&session, &right, 50, 20)).await;
    assert_eq!(second.size(), Some((50, 20)));
    first.told_size(60, 20).await;
    assert_eq!(first.size(), Some((60, 20)));
    pty_resized().await;
    first.type_line("echo left-$(tput cols)x$(tput lines)");
    first.seen("left-60x20").await;
    second.type_line("echo right-$(tput cols)x$(tput lines)");
    second.seen("right-50x20").await;

    // Panes side by side are as tall as each other, and no taller than the tab with the
    // least room.
    first.resize(80, 24);
    first.told_size(80, 20).await;
    assert_eq!(second.size(), Some((50, 20)));
    second.resize(50, 24);
    first.told_size(80, 24).await;
    second.told_size(50, 24).await;
    drop((first, second));
    lab.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a tmux on this computer"]
async fn splits_a_pane_where_a_tab_asks_for_it_and_keeps_the_split() {
    let Some(lab) = Lab::new(true).await else {
        return;
    };
    let (session, block) = lab.new_session("tiles").await;
    let mut first = lab.attach(sized(&session, &block, 101, 30)).await;
    let split = |block: &str, direction: SplitSide| {
        lab.act(TmuxAction::Split {
            session: session.clone(),
            block: block.to_owned(),
            direction,
        })
    };
    let made = |response: TmuxActionResponse| {
        assert!(response.ok, "{}", response.output);
        let made = response.made.expect("a pane");
        assert_eq!(made.session, session);
        made.block.expect("a pane")
    };

    let beside = made(split(&block, SplitSide::Right).await);
    // Each tab has half of the room the first one had.
    first.resize(50, 30);
    let mut second = lab.attach(sized(&session, &beside, 50, 30)).await;
    first.told_size(50, 30).await;
    assert_eq!(second.size(), Some((50, 30)));
    pty_resized().await;
    second.type_line("echo beside-$(tput cols)x$(tput lines)");
    second.seen("beside-50x30").await;

    let below = made(split(&beside, SplitSide::Down).await);
    // Two tabs one above the other have less room together than the tab beside them: no
    // pane gets more lines than its tab has, and the tall one leaves the rest empty.
    second.resize(50, 13);
    let mut third = lab.attach(sized(&session, &below, 50, 12)).await;
    first.told_size(50, 26).await;
    second.told_size(50, 13).await;
    assert_eq!(third.size(), Some((50, 12)));
    third.close();
    let above = made(split(&block, SplitSide::Up).await);

    // tmux keeps the arrangement: closing the tabs loses nothing of it.
    first.close();
    second.close();
    let window = lab.session_named("tiles").await.windows[0].clone();
    assert_eq!(window.terminals.len(), 4);
    let stacked = |layout: &SessionLayout, top: &str, bottom: &str| {
        let SessionLayout::Split {
            direction,
            first,
            second,
            ..
        } = layout
        else {
            panic!("a split");
        };
        assert_eq!(*direction, LayoutDirection::Vertical);
        assert_eq!(first.terminals(), [top]);
        assert_eq!(second.terminals(), [bottom]);
    };
    let Some(SessionLayout::Split {
        direction,
        first: left,
        second: right,
        ..
    }) = &window.layout
    else {
        panic!("a split");
    };
    assert_eq!(*direction, LayoutDirection::Horizontal);
    stacked(left, &above, &block);
    stacked(right, &beside, &below);
    assert_eq!(lab.act(TmuxAction::EndSession { session }).await, done());
    lab.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a tmux on this computer"]
async fn draws_a_pane_at_the_size_tmux_gives_it_while_a_terminal_elsewhere_decides() {
    let Some(mut lab) = Lab::new(true).await else {
        return;
    };
    let (session, block) = lab.new_session("work").await;
    let mut output = lab.attach(pane(&session, &block)).await;
    assert_eq!(output.size(), Some((100, 30)));
    // Somebody attaches from a terminal of 70 columns and 16 rows, one of which is tmux's
    // status line, and types: a window is as large as the terminal that was typed in last.
    let keys = lab.scratch.join("keys").display().to_string();
    let held = lab.scratch.join("held").display().to_string();
    lab.did(&format!(
        "rm -f '{keys}'; mkfifo '{keys}'; (sleep 300 >'{keys}' 2>/dev/null & echo $! >'{held}'); (TERM=xterm script -qfc 'stty rows 16 cols 70; exec tmux attach -t work' /dev/null <'{keys}' >/dev/null 2>&1 &); sleep 1; printf ' ' >'{keys}'; sleep 0.5"
    ))
    .await;
    // What keeps the other terminal's keys open is stopped with the lab.
    let held = std::fs::read_to_string(&held).expect("a process");
    lab.pids.push(held.trim().parse().expect("a process"));
    output.told_size(70, 15).await;
    pty_resized().await;
    output.type_line("echo theirs-$(tput cols)x$(tput lines)");
    output.seen("theirs-70x15").await;

    // Once they leave, the window is the tab's own again.
    lab.did(
        "for client in $(tmux list-clients -F '#{?client_control_mode,,#{client_name}}'); do tmux detach-client -t \"$client\"; done",
    )
    .await;
    output.told_size(100, 30).await;
    drop(output);
    lab.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a tmux on this computer"]
async fn draws_the_screen_of_a_full_screen_program_and_the_shell_s_screen_beneath_it() {
    let Some(lab) = Lab::new(true).await else {
        return;
    };
    let (session, block) = lab.new_session("work").await;
    let mut first = lab.attach(pane(&session, &block)).await;
    first.type_line("clear; echo before-$((10+1)); less /etc/passwd");
    first.seen("root:x:0:0").await;

    let mut second = lab.attach(pane(&session, &block)).await;
    let drawn = second.text();
    // The shell's screen, the switch to the program's, and what the program shows.
    let screens = Regex::new(r"before-11[\s\S]*\x1b\[\?1049h[\s\S]*root:x:0:0").expect("a pattern");
    assert!(screens.is_match(&drawn), "{drawn:?}");
    second.write(b"q");
    second.seen(r"\$ $").await;
    assert!(second.text()[drawn.len()..].contains("\x1b[?1049l"));
    second.type_line("echo after-$((20+2))");
    second.seen("after-22").await;
    first.seen("after-22").await;
    drop((first, second));
    lab.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a tmux on this computer"]
async fn ends_a_tab_when_its_pane_is_closed_and_every_tab_when_the_session_ends() {
    let Some(lab) = Lab::new(true).await else {
        return;
    };
    lab.new_session("work").await;
    let (session, block) = lab.new_session("short").await;
    let more = lab
        .act(TmuxAction::NewWindow {
            session: session.clone(),
        })
        .await;
    let other = more.made.expect("a window").block.expect("a pane");
    let mut first = lab.attach(pane(&session, &block)).await;
    let mut second = lab.attach(pane(&session, &other)).await;

    second.type_line("exit");
    second.ended().await;
    assert_eq!(second.ending(), Some(TerminalEnding::completed()));
    first.type_line("echo alive-$((3+4))");
    first.seen("alive-7").await;

    assert_eq!(lab.act(TmuxAction::EndSession { session }).await, done());
    first.ended().await;
    assert_eq!(
        first.ending(),
        Some(TerminalEnding {
            reason: EndingReason::Completed,
            code: None,
            message: Some("The tmux session has ended.".to_owned()),
        })
    );
    assert_eq!(lab.labels().await, ["work"]);
    lab.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a tmux on this computer"]
async fn comes_back_with_a_new_shell_where_the_pane_is_gone_unless_nobody_asked_for_the_tab() {
    let Some(lab) = Lab::new(true).await else {
        return;
    };
    lab.new_session("work").await;
    let session = lab.session_named("work").await;
    let (stamp, _) = split_id(&session.id);
    let gone_pane = format!("{stamp}%999");
    let gone_session = format!("{stamp}$999");
    let came_back = |session: &str, name: Option<&str>, block: Option<&str>| TmuxAttachOptions {
        session_id: Some(session.to_owned()),
        session_name: name.map(str::to_owned),
        block_id: block.map(str::to_owned),
        ..wanted()
    };

    // A tab that is restored on its own starts nothing.
    let unasked = |options: TmuxAttachOptions| TmuxAttachOptions {
        create: false,
        ..options
    };
    gone(
        lab.try_attach(unasked(came_back(&session.id, None, Some(&gone_pane))))
            .await,
    );
    let ended = gone(
        lab.try_attach(unasked(came_back(&gone_session, None, None)))
            .await,
    );
    assert!(ended.contains("has ended"), "{ended}");
    let ended = gone(
        lab.try_attach(unasked(came_back(&gone_session, Some("nowhere"), None)))
            .await,
    );
    assert!(ended.contains("tmux session nowhere has ended"), "{ended}");
    assert_eq!(panes(&lab.session_named("work").await), panes(&session));

    // One somebody asked for gets a new window in its session, never a pane another tab
    // may show.
    let fresh = lab
        .attach(came_back(&session.id, None, Some(&gone_pane)))
        .await;
    assert_eq!(fresh.attachment.session(), session.id);
    assert!(!panes(&session).contains(&fresh.attachment.block().to_owned()));
    assert!(panes(&lab.session_named("work").await).contains(&fresh.attachment.block().to_owned()));

    // A session that is gone is found by its name, and started when it has to be.
    let by_name = lab
        .attach(came_back(&gone_session, Some("work"), Some(&gone_pane)))
        .await;
    assert_eq!(by_name.attachment.session(), session.id);
    let mut started = lab
        .attach(came_back(&gone_session, Some("again"), Some(&gone_pane)))
        .await;
    assert_eq!(started.attachment.name().as_deref(), Some("again"));
    started.type_line("echo started-$((5+5))");
    started.seen("started-10").await;
    drop((fresh, by_name, started));
    lab.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a tmux on this computer"]
async fn starts_one_session_for_a_tab_that_asks_for_its_own_however_often_it_asks() {
    let Some(lab) = Lab::new(true).await else {
        return;
    };
    lab.new_session("work").await;
    let before = lab.environment().await.sessions.len();
    let own = |key: &str, name: Option<&str>| TmuxAttachOptions {
        start_key: Some(key.to_owned()),
        session_name: name.map(str::to_owned),
        ..wanted()
    };
    let (first, second) = tokio::join!(
        lab.attach(own("tab-1", None)),
        lab.attach(own("tab-1", None))
    );
    assert_eq!(second.attachment.session(), first.attachment.session());
    assert_eq!(second.attachment.block(), first.attachment.block());
    // Another tab gets another, and a name that is taken is left to the session that has
    // it.
    let other = lab.attach(own("tab-2", Some("work"))).await;
    assert_ne!(other.attachment.session(), first.attachment.session());
    assert_ne!(other.attachment.name().as_deref(), Some("work"));
    assert_eq!(lab.environment().await.sessions.len(), before + 2);
    drop((first, second, other));
    lab.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a tmux on this computer"]
async fn leaves_no_client_behind_when_the_connection_closes_while_a_pane_is_printing() {
    let Some(lab) = Lab::new(true).await else {
        return;
    };
    // A pane that never stops printing, so tmux always has something left to write to its
    // client.
    lab.did("tmux new-session -d -s busy 'while :; do echo busy-line; done'")
        .await;
    let session = lab.session_named("busy").await;
    let mut output = lab.attach(pane(&session.id, &panes(&session)[0])).await;
    output.seen("busy-line").await;
    assert_ne!(lab.did("tmux list-clients -t busy").await, "");
    // The connection goes, and nobody reads what the client prints any more. tmux lets a
    // client go only once it has written everything it had for it.
    lab.drop_connection();
    eventually("the client to be let go", || async {
        lab.user("tmux list-clients -t busy").await.as_deref() == Ok("")
    })
    .await;
    // And the tab knows that its connection is gone.
    output.ended().await;
    assert_eq!(
        output.ending().expect("an ending").reason,
        EndingReason::Disconnected
    );
    lab.did("tmux kill-session -t busy").await;
    lab.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a tmux on this computer"]
async fn defaults_images_and_links_in_an_existing_session_and_respects_its_settings() {
    let Some(lab) = Lab::new(true).await else {
        return;
    };
    lab.did("tmux new-session -d -s preferences").await;
    let session = lab.session_named("preferences").await.id;
    let made = lab
        .act(TmuxAction::NewWindow {
            session: session.clone(),
        })
        .await;
    let block = made.made.expect("a window").block.expect("a pane");
    let mut first = lab.attach(pane(&session, &block)).await;
    first.type_line("echo \"caps=$PI_IMAGE_PROTOCOL/$PI_HYPERLINKS\"");
    first.seen("caps=kitty/1").await;

    lab.did(
        "tmux set-environment -t preferences PI_IMAGE_PROTOCOL none && tmux set-environment -t preferences PI_HYPERLINKS 0",
    )
    .await;
    let split = lab
        .act(TmuxAction::Split {
            session: session.clone(),
            block,
            direction: SplitSide::Down,
        })
        .await;
    let below = split.made.expect("a pane").block.expect("a pane");
    let mut second = lab.attach(pane(&session, &below)).await;
    second.type_line("echo \"caps=$PI_IMAGE_PROTOCOL/$PI_HYPERLINKS\"");
    second.seen("caps=none/0").await;
    drop((first, second));
    lab.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a tmux on this computer"]
async fn does_not_take_a_new_server_s_sessions_for_the_ones_it_knew() {
    let Some(lab) = Lab::new(true).await else {
        return;
    };
    lab.new_session("work").await;
    let session = lab.session_named("work").await;
    let shown = panes(&session)[0].clone();
    let mut output = lab.attach(pane(&session.id, &shown)).await;
    lab.did("tmux kill-server").await;
    output.ended().await;
    assert_eq!(
        output.ending().expect("an ending").reason,
        EndingReason::Completed
    );
    // A server started later numbers its sessions from the start again.
    lab.did("sleep 1.2; tmux new-session -d -s other; tmux new-session -d -s work")
        .await;
    let now = lab.session_named("work").await;
    assert_ne!(now.id, session.id);
    let ended = lab
        .act(TmuxAction::EndSession {
            session: session.id.clone(),
        })
        .await;
    assert!(
        !ended.ok && ended.output.contains("restarted"),
        "{}",
        ended.output
    );
    let mut labels = lab.labels().await;
    labels.sort();
    assert_eq!(labels, ["other", "work"]);
    // The tab finds its session by name.
    let again = lab
        .attach(TmuxAttachOptions {
            session_name: Some("work".to_owned()),
            ..pane(&session.id, &shown)
        })
        .await;
    assert_eq!(again.attachment.session(), now.id);
    drop((output, again));
    lab.stop().await;
}

// --- a host that has tmux and no server --------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a tmux on this computer"]
async fn gets_a_server_when_a_tab_asks_for_a_session() {
    let Some(mut lab) = Lab::new(true).await else {
        return;
    };
    assert!(lab.environment().await.sessions.is_empty());
    let named = |create: bool, cols: u32, rows: u32| TmuxAttachOptions {
        session_name: Some("main".to_owned()),
        create,
        cols,
        rows,
        ..TmuxAttachOptions::default()
    };
    gone(lab.try_attach(named(false, 100, 30)).await);
    let mut output = lab.attach(named(true, 132, 43)).await;
    assert_eq!(output.attachment.name().as_deref(), Some("main"));
    assert_eq!(output.size(), Some((132, 43)));
    output.type_line("echo first-$(tput cols)x$(tput lines)");
    output.seen("first-132x43").await;
    // It outlives the connection that started it.
    output.close();
    lab.drop_connection();
    let before = lab.source.clone();
    eventually("the connection to close", || async {
        lab.sandbox()
            .backend
            .tmux_sessions(before.clone(), true)
            .await
            .is_err()
    })
    .await;
    lab.login().await;
    assert_ne!(lab.source, before);
    assert_eq!(lab.labels().await, ["main"]);
    lab.stop().await;
}

// --- this computer's own tmux ----------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a tmux on this computer"]
async fn lists_starts_and_attaches_to_this_computer_s_tmux() {
    let Some(lab) = Lab::new(false).await else {
        return;
    };
    assert!(lab.environment().await.sessions.is_empty());
    let (session, block) = lab.new_session("here").await;
    let mut output = lab.attach(sized(&session, &block, 90, 20)).await;
    assert_eq!(output.size(), Some((90, 20)));
    output.type_line("echo local-$((6*7)) size-$(tput cols)x$(tput lines)");
    output.seen("local-42 size-90x20").await;
    assert_eq!(
        lab.did("tmux list-clients -F '#{client_control_mode}'")
            .await,
        "1"
    );
    // A pane that keeps printing does not keep its client once the tab is gone.
    output.type_line("while :; do echo busy-line; done");
    output.seen("busy-line\r\nbusy-line").await;
    output.close();
    eventually("the client to detach", || async {
        lab.user("tmux list-clients").await.as_deref() == Ok("")
    })
    .await;
    // The session runs on, and ends when it is asked to.
    assert_eq!(lab.labels().await, ["here"]);
    assert_eq!(lab.act(TmuxAction::EndSession { session }).await, done());
    assert!(lab.labels().await.is_empty());
    lab.stop().await;
}

// --- what needs no tmux ------------------------------------------------------------------

#[tokio::test]
async fn needs_a_live_connection_and_ids_that_are_tmux_s() {
    let sandbox = crate::support::start().await;
    let nowhere = EnvironmentSource::ssh("nope");
    let unread = sandbox
        .backend
        .tmux_sessions(nowhere.clone(), false)
        .await
        .expect_err("no connection");
    assert_eq!(unread.status, 404);
    let ended = TmuxAction::EndSession {
        session: "1796800000$1".to_owned(),
    };
    let refused = sandbox
        .backend
        .tmux_action(nowhere.clone(), ended)
        .await
        .expect_err("no connection");
    assert_eq!(refused.status, 404);
    let Err(TmuxAttachError::Other(message)) = sandbox.backend.attach_tmux(nowhere, wanted()).await
    else {
        panic!("attached");
    };
    assert_eq!(message, "connection not found");

    // Nothing is run for an id that could be anything.
    for session in ["$1", "1796800000$1; kill-server", "session:abc"] {
        let action = TmuxAction::EndSession {
            session: session.to_owned(),
        };
        let invalid = sandbox
            .backend
            .tmux_action(EnvironmentSource::Local, action)
            .await
            .expect_err("not an id");
        assert_eq!(invalid.status, 400, "{session}");
    }
    let named = TmuxAction::NewSession {
        name: Some("two\nlines".to_owned()),
    };
    let invalid = sandbox
        .backend
        .tmux_action(EnvironmentSource::Local, named)
        .await
        .expect_err("not a name");
    assert_eq!(invalid.status, 400);
    sandbox.stop().await;
}

// --- a tab of a window ---------------------------------------------------------------------

/// What a window's tab has been told and shown so far.
#[derive(Default)]
struct Window {
    said: Vec<TerminalServerMessage>,
    text: String,
}

impl Window {
    /// Take what the session sends until `holds` does.
    async fn until(&mut self, handle: &SessionHandle, what: &str, holds: impl Fn(&Window) -> bool) {
        let waiting = async {
            while !holds(self) {
                match handle.next_event().await {
                    Some(SessionEvent::Message(message)) => self.said.push(message),
                    Some(SessionEvent::Data(data)) => {
                        self.text.push_str(&String::from_utf8_lossy(&data));
                    }
                    Some(SessionEvent::Closed { .. }) | None => break,
                }
            }
        };
        let _ = tokio::time::timeout(Duration::from_secs(15), waiting).await;
        assert!(
            holds(self),
            "{what} never happened: {:?} {:?}",
            self.said,
            self.text
        );
    }

    fn told(&self, matches: impl Fn(&TerminalServerMessage) -> bool) -> bool {
        self.said.iter().any(matches)
    }
}

async fn a_window_s_tab_shows_a_pane(over_ssh: bool) {
    let Some(lab) = Lab::new(over_ssh).await else {
        return;
    };
    let connect = |environment: serde_json::Value, unattended: bool| -> TerminalClientMessage {
        let profile = if over_ssh {
            json!({ "kind": "ssh", "target": "lab", "environment": environment })
        } else {
            json!({ "kind": "local", "environment": environment })
        };
        body(json!({
            "op": "connect", "profile": profile, "cols": 100, "rows": 30, "unattended": unattended,
        }))
    };
    let backend = &lab.sandbox().backend;

    // A new terminal that tmux keeps: a session of its own, and no shell beside it.
    let tab = backend.open_session(connect(json!({ "kind": "tmux", "startNew": true }), false));
    let mut window = Window::default();
    window
        .until(&tab, "ready", |window| {
            window.told(|message| {
                matches!(
                    message,
                    TerminalServerMessage::Ready { .. } | TerminalServerMessage::Exit { .. }
                )
            })
        })
        .await;
    assert!(window.told(|message| matches!(
        message,
        TerminalServerMessage::Status { message, .. } if message == "Attaching to the tmux pane …"
    )));
    let kept = window
        .said
        .iter()
        .find_map(|message| match message {
            TerminalServerMessage::Ready { kept, host, .. } => {
                assert_eq!(host.is_some(), over_ssh);
                kept.clone()
            }
            _ => None,
        })
        .expect("the pane the tab is attached to");
    assert!(muxus_core::tmux::is_tmux_id(&kept.session), "{kept:?}");
    assert!(muxus_core::tmux::is_tmux_id(&kept.block), "{kept:?}");
    let name = kept.name.clone().expect("the session's name");
    assert_eq!(lab.labels().await, std::slice::from_ref(&name));

    // What tmux has of the pane follows: its size and its folder, then what it shows.
    tab.send_data(b"echo tab-$((40+2))\r".to_vec());
    window
        .until(&tab, "the pane's output, size and folder", |window| {
            window.text.contains("tab-42")
                && window.told(|message| {
                    matches!(message, TerminalServerMessage::TerminalSize { .. })
                })
                && window.told(|message| {
                    matches!(message, TerminalServerMessage::TerminalCwd { cwd } if !cwd.is_empty())
                })
        })
        .await;
    let ready = window
        .said
        .iter()
        .position(|message| matches!(message, TerminalServerMessage::Ready { .. }));
    let size = window
        .said
        .iter()
        .position(|message| matches!(message, TerminalServerMessage::TerminalSize { .. }));
    assert!(ready < size, "{:?}", window.said);

    // A name given elsewhere reaches the tab, which asks for the session by it from then on.
    lab.did(&format!("tmux rename-session -t '{name}' renamed"))
        .await;
    window
        .until(&tab, "the new name", |window| {
            window.told(|message| {
                matches!(
                    message,
                    TerminalServerMessage::KeptSession { name: Some(name) } if name == "renamed"
                )
            })
        })
        .await;

    // The session ends: so does the tab, and not as a connection that failed.
    lab.did("tmux kill-session -t renamed").await;
    window
        .until(&tab, "the end", |window| {
            window.told(|message| matches!(message, TerminalServerMessage::Exit { .. }))
        })
        .await;
    assert!(window.told(|message| matches!(
        message,
        TerminalServerMessage::Exit {
            reason: ExitReason::Completed,
            ..
        }
    )));

    // A tab that comes back by itself to a session that is gone starts nothing in its place.
    let back = backend.open_session(connect(
        json!({ "kind": "tmux", "session": kept.session, "block": kept.block, "name": "renamed" }),
        true,
    ));
    let mut window = Window::default();
    window
        .until(&back, "the end", |window| {
            window.told(|message| {
                matches!(
                    message,
                    TerminalServerMessage::Ready { .. } | TerminalServerMessage::Exit { .. }
                )
            })
        })
        .await;
    assert!(
        window.told(|message| matches!(
            message,
            TerminalServerMessage::Exit {
                reason: ExitReason::Completed,
                message: Some(_),
                ..
            }
        )),
        "{:?}",
        window.said
    );
    assert!(lab.labels().await.is_empty());
    lab.stop().await;
}

#[tokio::test]
#[ignore = "needs a tmux on this computer"]
async fn a_window_s_tab_shows_a_pane_of_this_computer_s_tmux() {
    a_window_s_tab_shows_a_pane(false).await;
}

#[tokio::test]
#[ignore = "needs a tmux on this computer"]
async fn a_window_s_tab_shows_a_pane_over_its_connection() {
    a_window_s_tab_shows_a_pane(true).await;
}
