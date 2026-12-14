//! End to end against real servers: the OpenSSH and Telnet containers of `hack/e2e/containers.sh`
//! driven through the backend API the UI uses (the GUI scenarios of `hack/e2e/scenarios.py`,
//! below the window). Ignored by default; run them with the containers up:
//!
//! ```text
//! hack/e2e/containers.sh up <key>.pub
//! E2E_KEY=<key> cargo test -p muxus-session --test e2e_openssh -- --ignored
//! ```
//!
//! `E2E_KEY` names the private key the containers authorize; `E2E_SSH_PORT`, `E2E_JUMP_PORT`,
//! `E2E_TOFU_PORT` and `E2E_TELNET_PORT` override the default ports (22201, 22202, 22203,
//! 22323). Every test runs in a scratch home and data folder with no SSH agent.

#![cfg(unix)]

mod support;

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::Duration;

use muxus_core::api::{
    ForwardInfo, HostStatsSample, ScriptRunRequest, ScriptRunState, ScriptRunStatus,
};
use muxus_core::host_monitor::{HostMonitorServerMessage, HostMonitorWatch, MonitoredHostState};
use muxus_core::protocol::{
    AuthPromptInfo, AuthPromptResponse, ExitReason, HostKeyChallenge, SshSessionSummary,
    TerminalClientMessage, TerminalServerMessage, TrustState,
};
use muxus_session::stats::monitor::HostMonitorHandle;
use muxus_session::{Backend, SessionEvent, SessionHandle};
use muxus_ssh::sftp::UploadOptions;
use serde_json::json;
use support::{Sandbox, body, output_until, start};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const WEB_PAGE: &str = "muxus-e2e-web-ok";

struct Servers {
    ssh: u16,
    jump: u16,
    tofu: u16,
    telnet: u16,
    key: PathBuf,
}

fn port(var: &str, default: u16) -> u16 {
    std::env::var(var)
        .ok()
        .map(|value| value.parse().expect("a port number"))
        .unwrap_or(default)
}

fn servers() -> Servers {
    Servers {
        ssh: port("E2E_SSH_PORT", 22201),
        jump: port("E2E_JUMP_PORT", 22202),
        tofu: port("E2E_TOFU_PORT", 22203),
        telnet: port("E2E_TELNET_PORT", 22323),
        key: std::env::var_os("E2E_KEY")
            .map(PathBuf::from)
            .expect("E2E_KEY names the private key the containers authorize"),
    }
}

/// A scratch backend whose `~/.ssh` holds the key and a config naming every test server, as
/// `hack/e2e/run.py` writes it. `known_hosts` starts empty.
async fn lab() -> Sandbox {
    let servers = servers();
    let sandbox = start().await;
    let ssh = sandbox.home().join(".ssh");
    std::fs::create_dir_all(&ssh).unwrap();
    std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o700)).unwrap();
    let key = ssh.join("id_ed25519");
    std::fs::copy(&servers.key, &key).unwrap();
    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
    let key_host = |name: &str, port: u16, user: &str, extra: &[&str]| {
        let mut lines = vec![
            format!("Host {name}"),
            "  HostName 127.0.0.1".into(),
            format!("  Port {port}"),
            format!("  User {user}"),
            "  IdentityFile ~/.ssh/id_ed25519".into(),
            "  IdentitiesOnly yes".into(),
        ];
        lines.extend(extra.iter().map(|line| format!("  {line}")));
        lines
    };
    let mut lines = Vec::new();
    lines.extend(key_host("e2e-ssh", servers.ssh, "alice", &[]));
    lines.extend(key_host("e2e-nofwd", servers.ssh, "nofwd", &[]));
    lines.extend(key_host("e2e-jump", servers.jump, "alice", &[]));
    lines.extend(key_host("e2e-tofu", servers.tofu, "alice", &[]));
    lines.extend(key_host(
        "e2e-strict",
        servers.ssh,
        "alice",
        &["StrictHostKeyChecking yes"],
    ));
    lines.extend(key_host(
        "e2e-sntrup",
        servers.ssh,
        "alice",
        &["KexAlgorithms sntrup761x25519-sha512@openssh.com"],
    ));
    lines.extend(key_host(
        "e2e-agent",
        servers.ssh,
        "alice",
        &["ForwardAgent yes"],
    ));
    for (name, user) in [("e2e-pass", "alice"), ("e2e-kbd", "kbd")] {
        lines.extend([
            format!("Host {name}"),
            "  HostName 127.0.0.1".into(),
            format!("  Port {}", servers.ssh),
            format!("  User {user}"),
            "  PubkeyAuthentication no".into(),
        ]);
    }
    lines.extend([
        "Host e2e-inner".into(),
        "  HostName inner".into(),
        "  User alice".into(),
        "  ProxyJump e2e-jump".into(),
        "  IdentityFile ~/.ssh/id_ed25519".into(),
        "  IdentitiesOnly yes".into(),
    ]);
    let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
    sandbox.write_ssh_config(&lines);
    sandbox
}

fn known_hosts(sandbox: &Sandbox) -> String {
    std::fs::read_to_string(sandbox.home().join(".ssh").join("known_hosts")).unwrap_or_default()
}

fn stamp() -> String {
    format!(
        "{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    )
}

// --- signing in --------------------------------------------------------------------------------

/// Real servers and jump hosts are slower than the in-process test server.
async fn next_event(handle: &SessionHandle) -> SessionEvent {
    tokio::time::timeout(Duration::from_secs(30), handle.next_event())
        .await
        .expect("an event in time")
        .expect("the session is still open")
}

fn message(event: &SessionEvent) -> Option<&TerminalServerMessage> {
    match event {
        SessionEvent::Message(message) => Some(message),
        _ => None,
    }
}

#[derive(Debug)]
struct Ready {
    conn_id: String,
    host: Option<String>,
    user: Option<String>,
    sftp: Option<bool>,
    summary: Option<SshSessionSummary>,
}

#[derive(Debug, Default)]
struct SignIn {
    host_keys: Vec<HostKeyChallenge>,
    prompts: Vec<AuthPromptInfo>,
    statuses: Vec<String>,
    /// Set once the session is ready.
    ready: Option<Ready>,
    /// The exit when the session ended instead.
    exit: Option<(Option<String>, ExitReason)>,
}

impl SignIn {
    fn ready(self) -> Ready {
        match self.ready {
            Some(ready) => ready,
            None => panic!("the session did not get ready: {self:?}"),
        }
    }
}

/// Answer host-key questions with `accept` and every password prompt with `password`, until
/// the session is ready or ends.
async fn sign_in(handle: &SessionHandle, accept: bool, password: &str) -> SignIn {
    let mut outcome = SignIn::default();
    loop {
        let event = next_event(handle).await;
        match message(&event) {
            Some(TerminalServerMessage::HostKey(challenge)) => {
                outcome.host_keys.push(challenge.clone());
                handle.send(TerminalClientMessage::HostKeyResponse { accept });
            }
            Some(TerminalServerMessage::AuthPrompt(info)) => {
                outcome.prompts.push(info.clone());
                handle.send(TerminalClientMessage::AuthResponse(AuthPromptResponse {
                    answers: info.prompts.iter().map(|_| password.to_string()).collect(),
                    remember_password: None,
                    skipped: None,
                }));
            }
            Some(TerminalServerMessage::Status { message, .. }) => {
                outcome.statuses.push(message.clone())
            }
            Some(TerminalServerMessage::Ready {
                conn_id,
                host,
                user,
                sftp_available,
                summary,
                ..
            }) => {
                outcome.ready = Some(Ready {
                    conn_id: conn_id.clone(),
                    host: host.clone(),
                    user: user.clone(),
                    sftp: *sftp_available,
                    summary: summary.clone(),
                });
                return outcome;
            }
            Some(TerminalServerMessage::Exit {
                message, reason, ..
            }) => {
                outcome.exit = Some((message.clone(), *reason));
                return outcome;
            }
            _ => {}
        }
        if let SessionEvent::Closed { reason } = &event {
            panic!("closed ({reason:?}) while signing in: {outcome:?}");
        }
    }
}

fn terminal(target: &str) -> TerminalClientMessage {
    body(json!({
        "op": "connect",
        "profile": { "kind": "ssh", "target": target },
        "cols": 80,
        "rows": 24,
    }))
}

/// A shell-less connection, as the file browser and tunnels open one.
fn dial(target: &str) -> TerminalClientMessage {
    body(json!({ "op": "dial", "profile": { "kind": "ssh", "target": target } }))
}

/// A terminal on `target`, signed in with its key (trusting new host keys).
async fn shell(backend: &Backend, target: &str) -> (SessionHandle, Ready) {
    let handle = backend.open_session(terminal(target));
    let ready = sign_in(&handle, true, "").await.ready();
    (handle, ready)
}

/// Type `line` and wait for `expect`, which must be computed by the remote shell so the echo
/// of the typed line cannot match it.
async fn run_line(handle: &SessionHandle, line: &str, expect: &str) -> String {
    handle.send_data(format!("{line}\r").into_bytes());
    output_until(handle, expect).await
}

async fn exit_shell(handle: &SessionHandle) {
    handle.send_data(b"exit\r".to_vec());
    loop {
        match tokio::time::timeout(Duration::from_secs(15), handle.next_event()).await {
            Ok(Some(SessionEvent::Closed { .. })) | Ok(None) => return,
            Ok(Some(_)) => {}
            Err(_) => panic!("the session did not end after exit"),
        }
    }
}

// --- sign-in methods and host keys -------------------------------------------------------------

#[tokio::test]
#[ignore = "needs the hack/e2e containers"]
async fn key_login_runs_a_shell_that_takes_input_and_resizes() {
    let sandbox = lab().await;
    let (handle, ready) = shell(&sandbox.backend, "e2e-ssh").await;
    assert_eq!(ready.host.as_deref(), Some("127.0.0.1"));
    assert_eq!(ready.user.as_deref(), Some("alice"));
    assert_eq!(ready.sftp, Some(true));
    let summary = ready.summary.expect("a session summary");
    assert_eq!(summary.auth_methods, vec!["publickey".to_string()]);
    assert!(
        summary
            .server_software
            .as_deref()
            .is_some_and(|software| software.starts_with("OpenSSH_")),
        "{summary:?}"
    );
    let out = run_line(&handle, "echo e2e-$((40+2)) $(hostname)", "e2e-42 e2e-ssh").await;
    assert!(out.contains("e2e-42"));
    handle.send(TerminalClientMessage::Resize {
        cols: 132,
        rows: 43,
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    run_line(&handle, "echo size-$(stty size | tr ' ' x)", "size-43x132").await;
    exit_shell(&handle).await;
    sandbox.stop().await;
}

#[tokio::test]
#[ignore = "needs the hack/e2e containers"]
async fn agrees_on_a_post_quantum_key_exchange_unasked_and_on_sntrup761_by_name() {
    let sandbox = lab().await;
    let (handle, ready) = shell(&sandbox.backend, "e2e-ssh").await;
    let kex = ready.summary.expect("a session summary").kex;
    // Which one depends on the server: OpenSSH has ML-KEM from 9.9 and sntrup761 before that.
    assert!(
        matches!(
            kex.as_deref(),
            Some(
                "mlkem768x25519-sha256"
                    | "sntrup761x25519-sha512"
                    | "sntrup761x25519-sha512@openssh.com"
            )
        ),
        "{kex:?}"
    );
    exit_shell(&handle).await;

    let (handle, ready) = shell(&sandbox.backend, "e2e-sntrup").await;
    assert_eq!(
        ready.summary.expect("a session summary").kex.as_deref(),
        Some("sntrup761x25519-sha512@openssh.com")
    );
    run_line(&handle, "echo sntrup-$((6*7))", "sntrup-42").await;
    exit_shell(&handle).await;
    sandbox.stop().await;
}

#[tokio::test]
#[ignore = "needs the hack/e2e containers"]
async fn password_login_asks_once() {
    let sandbox = lab().await;
    let handle = sandbox.backend.open_session(terminal("e2e-pass"));
    let outcome = sign_in(&handle, true, "alice-pass").await;
    let asked: Vec<_> = outcome
        .prompts
        .iter()
        .filter(|prompt| !prompt.prompts.is_empty())
        .collect();
    assert_eq!(asked.len(), 1, "{outcome:?}");
    assert!(!asked[0].prompts[0].echo);
    let ready = outcome.ready();
    let methods = ready.summary.unwrap().auth_methods;
    assert!(
        methods == ["password"] || methods == ["keyboard-interactive"],
        "{methods:?}"
    );
    run_line(&handle, "echo pass-$((1+1)) $(whoami)", "pass-2 alice").await;
    exit_shell(&handle).await;
    sandbox.stop().await;
}

#[tokio::test]
#[ignore = "needs the hack/e2e containers"]
async fn keyboard_interactive_only_login() {
    let sandbox = lab().await;
    let handle = sandbox.backend.open_session(terminal("e2e-kbd"));
    let outcome = sign_in(&handle, true, "kbd-pass").await;
    let asked = outcome
        .prompts
        .iter()
        .filter(|prompt| !prompt.prompts.is_empty())
        .count();
    assert_eq!(asked, 1, "{outcome:?}");
    let ready = outcome.ready();
    assert_eq!(
        ready.summary.unwrap().auth_methods,
        vec!["keyboard-interactive".to_string()]
    );
    run_line(&handle, "echo kbd-$((2+2)) $(whoami)", "kbd-4 kbd").await;
    exit_shell(&handle).await;
    sandbox.stop().await;
}

#[tokio::test]
#[ignore = "needs the hack/e2e containers"]
async fn a_wrong_password_is_not_accepted() {
    let sandbox = lab().await;
    let handle = sandbox.backend.open_session(terminal("e2e-pass"));
    // Keep answering wrong: the server gives up after its attempts and the session ends.
    let outcome = sign_in(&handle, true, "not-the-password").await;
    assert!(outcome.ready.is_none(), "{outcome:?}");
    assert!(
        outcome.prompts.len() > 1,
        "the password is asked again: {outcome:?}"
    );
    sandbox.stop().await;
}

#[tokio::test]
#[ignore = "needs the hack/e2e containers"]
async fn an_unknown_host_key_is_asked_about_and_recorded_when_accepted() {
    let servers = servers();
    let sandbox = lab().await;
    let handle = sandbox.backend.open_session(terminal("e2e-tofu"));
    let outcome = sign_in(&handle, true, "").await;
    assert_eq!(outcome.host_keys.len(), 1, "{outcome:?}");
    let challenge = outcome.host_keys[0].clone();
    assert_eq!(challenge.host, "127.0.0.1");
    assert_eq!(challenge.port, servers.tofu);
    assert_eq!(challenge.state, TrustState::New);
    assert!(
        challenge.fingerprint.starts_with("SHA256:"),
        "{challenge:?}"
    );
    assert!(challenge.hop.is_none());
    outcome.ready();
    let known = known_hosts(&sandbox);
    let entry = format!("[127.0.0.1]:{} {} ", servers.tofu, challenge.key_type);
    assert!(
        known.lines().any(|line| line.starts_with(&entry)),
        "known_hosts lacks {entry:?}: {known:?}"
    );
    run_line(&handle, "echo tofu-$((3+3))", "tofu-6").await;
    exit_shell(&handle).await;

    // The recorded key is trusted: no question the next time.
    let handle = sandbox.backend.open_session(terminal("e2e-tofu"));
    let again = sign_in(&handle, false, "").await;
    assert!(again.host_keys.is_empty(), "{again:?}");
    again.ready();
    exit_shell(&handle).await;
    sandbox.stop().await;
}

#[tokio::test]
#[ignore = "needs the hack/e2e containers"]
async fn a_rejected_host_key_ends_the_session_and_records_nothing() {
    let sandbox = lab().await;
    let handle = sandbox.backend.open_session(terminal("e2e-tofu"));
    let outcome = sign_in(&handle, false, "").await;
    assert_eq!(outcome.host_keys.len(), 1, "{outcome:?}");
    assert!(outcome.ready.is_none());
    let (_, reason) = outcome.exit.expect("an exit");
    assert_eq!(reason, ExitReason::Failed);
    assert!(
        known_hosts(&sandbox).trim().is_empty(),
        "{:?}",
        known_hosts(&sandbox)
    );
    sandbox.stop().await;
}

/// A known_hosts line for the SSH server with a key that is not its own (the test user key).
fn wrong_host_key(sandbox: &Sandbox) {
    let servers = servers();
    let public = std::fs::read_to_string(servers.key.with_extension("pub")).unwrap();
    let mut fields = public.split_whitespace();
    let (kind, key) = (fields.next().unwrap(), fields.next().unwrap());
    std::fs::write(
        sandbox.home().join(".ssh").join("known_hosts"),
        format!("[127.0.0.1]:{} {kind} {key}\n", servers.ssh),
    )
    .unwrap();
}

#[tokio::test]
#[ignore = "needs the hack/e2e containers"]
async fn a_changed_host_key_is_shown_as_a_mismatch_and_refused() {
    let sandbox = lab().await;
    wrong_host_key(&sandbox);
    let before = known_hosts(&sandbox);
    let handle = sandbox.backend.open_session(terminal("e2e-ssh"));
    let outcome = sign_in(&handle, false, "").await;
    assert_eq!(outcome.host_keys.len(), 1, "{outcome:?}");
    let challenge = &outcome.host_keys[0];
    assert_eq!(challenge.state, TrustState::Mismatch);
    assert!(
        challenge
            .previous
            .as_deref()
            .is_some_and(|previous| previous.starts_with("SHA256:")),
        "{challenge:?}"
    );
    assert_ne!(
        challenge.previous.as_deref(),
        Some(challenge.fingerprint.as_str())
    );
    assert!(outcome.ready.is_none());
    assert_eq!(outcome.exit.expect("an exit").1, ExitReason::Failed);
    assert_eq!(known_hosts(&sandbox), before);
    sandbox.stop().await;
}

#[tokio::test]
#[ignore = "needs the hack/e2e containers"]
async fn a_changed_host_key_under_strict_checking_is_refused_without_asking() {
    let sandbox = lab().await;
    wrong_host_key(&sandbox);
    let handle = sandbox.backend.open_session(terminal("e2e-strict"));
    let outcome = sign_in(&handle, true, "").await;
    assert!(outcome.host_keys.is_empty(), "{outcome:?}");
    assert!(outcome.ready.is_none(), "{outcome:?}");
    assert!(
        outcome
            .statuses
            .iter()
            .any(|status| status.starts_with("HOST KEY CHANGED for 127.0.0.1")),
        "{outcome:?}"
    );
    sandbox.stop().await;
}

#[tokio::test]
#[ignore = "needs the hack/e2e containers"]
async fn a_proxy_jump_reaches_the_inner_host() {
    let servers = servers();
    let sandbox = lab().await;
    let handle = sandbox.backend.open_session(terminal("e2e-inner"));
    let outcome = sign_in(&handle, true, "").await;
    // Both keys are new: the jump host's (a hop) and the inner host's.
    assert_eq!(outcome.host_keys.len(), 2, "{outcome:?}");
    assert!(outcome.host_keys[0].hop.is_some(), "{outcome:?}");
    assert_eq!(outcome.host_keys[0].port, servers.jump);
    assert_eq!(outcome.host_keys[1].host, "inner");
    assert!(outcome.host_keys[1].hop.is_none());
    let ready = outcome.ready();
    assert_eq!(ready.host.as_deref(), Some("inner"));
    let summary = ready.summary.unwrap();
    assert_eq!(summary.jump_hosts.len(), 1, "{summary:?}");
    run_line(&handle, "echo inner-$((5+5)) $(hostname)", "inner-10 inner").await;
    let known = known_hosts(&sandbox);
    assert!(
        known.contains(&format!("[127.0.0.1]:{} ", servers.jump)),
        "{known:?}"
    );
    assert!(
        known.lines().any(|line| line.starts_with("inner ")),
        "{known:?}"
    );
    exit_shell(&handle).await;
    sandbox.stop().await;
}

#[tokio::test]
#[ignore = "needs the hack/e2e containers"]
async fn without_an_agent_key_login_works_and_nothing_is_forwarded() {
    let sandbox = lab().await;
    let (handle, ready) = shell(&sandbox.backend, "e2e-agent").await;
    assert_eq!(
        ready.summary.unwrap().auth_methods,
        vec!["publickey".to_string()]
    );
    run_line(
        &handle,
        "echo agent-${SSH_AUTH_SOCK:+set}${SSH_AUTH_SOCK:-none}",
        "agent-none",
    )
    .await;
    exit_shell(&handle).await;
    sandbox.stop().await;
}

// --- exec and SFTP -----------------------------------------------------------------------------

async fn script(backend: &Backend, conn_id: &str, text: &str) -> ScriptRunStatus {
    let id = backend
        .start_script_run(ScriptRunRequest {
            conn_id: conn_id.into(),
            body: text.into(),
            timeout_seconds: Some(30),
        })
        .await
        .expect("the run starts");
    for _ in 0..600 {
        let status = backend.script_run_status(&id, 0).await.unwrap();
        if status.state != ScriptRunState::Running {
            return status;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the run did not finish");
}

#[tokio::test]
#[ignore = "needs the hack/e2e containers"]
async fn a_command_runs_over_exec_with_its_output_and_exit_code() {
    let sandbox = lab().await;
    let (handle, ready) = shell(&sandbox.backend, "e2e-ssh").await;
    let ok = script(
        &sandbox.backend,
        &ready.conn_id,
        "echo out-$((6*7))\nhostname\necho to-stderr >&2\n",
    )
    .await;
    assert_eq!(ok.state, ScriptRunState::Completed, "{ok:?}");
    assert_eq!(ok.exit_code, Some(0));
    for needle in ["out-42", "e2e-ssh", "to-stderr"] {
        assert!(ok.output.contains(needle), "{needle:?} in {ok:?}");
    }
    let failed = script(&sandbox.backend, &ready.conn_id, "echo before\nexit 3\n").await;
    assert_eq!(failed.state, ScriptRunState::Failed, "{failed:?}");
    assert_eq!(failed.exit_code, Some(3));
    assert!(failed.output.contains("before"));
    // Host stats run their command over exec too, once the terminal's shell probe has shown
    // that the server runs commands (a shell-less connection is never asked).
    let stats = sandbox
        .backend
        .ssh_host_stats(&ready.conn_id)
        .await
        .unwrap();
    assert!(
        matches!(stats, muxus_core::api::HostStatsResponse::Ok { .. }),
        "{stats:?}"
    );
    exit_shell(&handle).await;
    sandbox.stop().await;
}

// --- the host monitor ---------------------------------------------------------------------------

/// The next message of a monitor, failing after a while.
async fn monitor_event(monitor: &HostMonitorHandle) -> HostMonitorServerMessage {
    tokio::time::timeout(Duration::from_secs(20), monitor.events().recv())
        .await
        .expect("a monitor message in time")
        .expect("the monitor stream is open")
}

/// Read monitor messages until `want` picks one.
async fn monitor_until<T>(
    monitor: &HostMonitorHandle,
    mut want: impl FnMut(&HostMonitorServerMessage) -> Option<T>,
) -> T {
    loop {
        if let Some(found) = want(&monitor_event(monitor).await) {
            return found;
        }
    }
}

fn sample_of(
    message: &HostMonitorServerMessage,
    row: &str,
) -> Option<(HostStatsSample, Option<u64>)> {
    match message {
        HostMonitorServerMessage::Sample {
            id,
            sample,
            latency_ms,
            ..
        } if id == row => Some((sample.clone(), *latency_ms)),
        _ => None,
    }
}

#[tokio::test]
#[ignore = "needs the hack/e2e containers"]
async fn the_host_monitor_reads_a_connected_host_and_this_computer() {
    let servers = servers();
    let sandbox = lab().await;
    let backend = &sandbox.backend;
    let (handle, _) = shell(backend, "e2e-ssh").await;
    // A shell-less connection to the same server: no command ran on it yet.
    let silent = backend.open_session(dial("e2e-nofwd"));
    let silent_conn = sign_in(&silent, true, "").await.ready().conn_id;

    let monitor = backend.host_monitor();
    monitor.watch(HostMonitorWatch {
        interval_ms: 2_000.0,
        ..HostMonitorWatch::default()
    });
    let web = format!("ssh::alice@127.0.0.1:{}", servers.ssh);
    let quiet = format!("ssh::nofwd@127.0.0.1:{}", servers.ssh);
    let roster = monitor_until(&monitor, |message| match message {
        HostMonitorServerMessage::Hosts { hosts } => Some(hosts.clone()),
        _ => None,
    })
    .await;
    let ids: Vec<&str> = roster.iter().map(|host| host.id.as_str()).collect();
    assert_eq!(ids, ["local", web.as_str(), quiet.as_str()], "{roster:?}");

    let (first, latency) = monitor_until(&monitor, |message| sample_of(message, &web)).await;
    assert_eq!(first.hostname.as_deref(), Some("e2e-ssh"));
    assert!(
        first
            .kernel
            .as_deref()
            .is_some_and(|kernel| kernel.starts_with("Linux "))
    );
    assert!(
        latency.is_some_and(|latency| latency < 5_000),
        "{latency:?}"
    );
    let cpu = first.cpu_time.expect("CPU time");
    assert!(cpu.total > 0.0 && cpu.idle <= cpu.total, "{cpu:?}");
    assert!(first.cores.is_some_and(|cores| cores > 0));
    assert!(first.load_average.is_some());
    let memory = first.memory.expect("memory");
    assert!(memory.total_bytes > 0 && memory.available_bytes <= memory.total_bytes);
    let disk = first.disk.clone().expect("the root filesystem");
    assert_eq!(disk.mount, "/");
    assert!(
        disk.total_bytes > 0 && disk.used_bytes <= disk.total_bytes,
        "{disk:?}"
    );
    let network = first.network.clone().expect("network counters");
    assert!(!network.interface.is_empty());
    let disk_io = first.disk_io.expect("disk counters");

    // The second reading comes a second later, so rates appear at once.
    let (second, _) = monitor_until(&monitor, |message| sample_of(message, &web)).await;
    let later = second.cpu_time.expect("CPU time");
    assert!(
        later.total >= cpu.total && later.idle >= cpu.idle,
        "{later:?}"
    );
    let traffic = second.network.expect("network counters");
    assert_eq!(traffic.interface, network.interface);
    assert!(traffic.received_bytes >= network.received_bytes);
    let io = second.disk_io.expect("disk counters");
    assert!(io.read_bytes >= disk_io.read_bytes && io.written_bytes >= disk_io.written_bytes);
    assert!(second.uptime_seconds >= first.uptime_seconds);

    let (local, _) = monitor_until(&monitor, |message| sample_of(message, "local")).await;
    assert!(local.hostname.is_some());
    assert!(local.memory.is_some_and(|memory| memory.total_bytes > 0));

    // The shell-less connection is not asked until the window asks for it by name.
    monitor_until(&monitor, |message| match message {
        HostMonitorServerMessage::State { id, state, .. } if *id == quiet => {
            assert_eq!(*state, MonitoredHostState::Idle);
            Some(())
        }
        HostMonitorServerMessage::Sample { id, .. } if *id == quiet => {
            panic!("a connection without a command was read")
        }
        _ => None,
    })
    .await;
    monitor.watch(HostMonitorWatch {
        interval_ms: 2_000.0,
        gpu: None,
        force: Some(vec![silent_conn]),
    });
    let (forced, _) = monitor_until(&monitor, |message| sample_of(message, &quiet)).await;
    assert_eq!(forced.hostname.as_deref(), Some("e2e-ssh"));

    drop(monitor);
    silent.close();
    exit_shell(&handle).await;
    sandbox.stop().await;
}

#[tokio::test]
#[ignore = "needs the hack/e2e containers"]
async fn sftp_lists_uploads_downloads_renames_and_deletes() {
    let sandbox = lab().await;
    let backend = &sandbox.backend;
    let connection = backend.open_session(dial("e2e-ssh"));
    let conn = sign_in(&connection, true, "").await.ready().conn_id;

    let home = backend.sftp_home(&conn).await.unwrap();
    assert_eq!(home.path, "/home/alice");
    let listing = backend.sftp_list(&conn, ".").await.unwrap();
    assert_eq!(listing.path, "/home/alice");
    let names: Vec<&str> = listing.entries.iter().map(|e| e.name.as_str()).collect();
    for name in [
        "hello.txt",
        "many",
        ".bashrc",
        "link-to-projects",
        "broken-link",
    ] {
        assert!(names.contains(&name), "{name:?} in {names:?}");
    }
    // Several READDIR batches.
    let many = backend.sftp_list(&conn, "/home/alice/many").await.unwrap();
    assert_eq!(many.entries.len(), 1560);
    assert_eq!(
        backend
            .sftp_read_file(&conn, "/home/alice/hello.txt")
            .await
            .unwrap()
            .content,
        "hello\n"
    );
    let denied = backend
        .sftp_read_file(&conn, "/home/alice/root-only.txt")
        .await
        .unwrap_err();
    assert!(denied.status >= 400, "{denied:?}");

    let dir = format!("/home/alice/e2e-ops-{}", stamp());
    backend.sftp_mkdir(&conn, &dir, false).await.unwrap();
    let local = sandbox.dir.path().join("upload-me.txt");
    let content = b"uploaded-content\n".repeat(20_000);
    std::fs::write(&local, &content).unwrap();
    let uploaded = format!("{dir}/upload-me.txt");
    backend
        .sftp_upload(
            &conn,
            &uploaded,
            UploadOptions {
                size: Some(content.len() as u64),
                ..UploadOptions::default()
            },
            local.clone(),
            |_| {},
        )
        .await
        .unwrap();
    let listed = backend.sftp_list(&conn, &dir).await.unwrap();
    assert_eq!(listed.entries.len(), 1);
    assert_eq!(listed.entries[0].size, Some(content.len() as u64));
    // An existing file is not replaced unless the user agreed.
    let refused = backend
        .sftp_upload(&conn, &uploaded, UploadOptions::default(), local, |_| {})
        .await
        .unwrap_err();
    assert_eq!(refused.status, 409, "{refused:?}");

    let downloaded = backend
        .sftp_download(&conn, &uploaded)
        .await
        .unwrap()
        .read_all()
        .await
        .unwrap();
    assert_eq!(downloaded, content);

    let renamed = format!("{dir}/renamed.txt");
    backend
        .sftp_rename(&conn, &uploaded, &renamed)
        .await
        .unwrap();
    let names: Vec<String> = backend
        .sftp_list(&conn, &dir)
        .await
        .unwrap()
        .entries
        .into_iter()
        .map(|entry| entry.name)
        .collect();
    assert_eq!(names, vec!["renamed.txt".to_string()]);
    backend.sftp_delete(&conn, &renamed).await.unwrap();
    assert!(
        backend
            .sftp_list(&conn, &dir)
            .await
            .unwrap()
            .entries
            .is_empty()
    );
    backend.sftp_delete(&conn, &dir).await.unwrap();
    assert!(backend.sftp_list(&conn, &dir).await.is_err());
    connection.close();
    sandbox.stop().await;
}

// --- forwards ----------------------------------------------------------------------------------

async fn free_port() -> u16 {
    let probe = TcpListener::bind("127.0.0.1:0").await.unwrap();
    probe.local_addr().unwrap().port()
}

async fn http_get(stream: &mut TcpStream) -> String {
    stream
        .write_all(b"GET / HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n")
        .await
        .unwrap();
    let mut reply = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(10), stream.read_to_end(&mut reply)).await;
    String::from_utf8_lossy(&reply).into_owned()
}

async fn http_through(port: u16) -> String {
    match TcpStream::connect(("127.0.0.1", port)).await {
        Ok(mut stream) => http_get(&mut stream).await,
        Err(error) => format!("error: {error}"),
    }
}

/// An HTTP request to `host:port` through the SOCKS5 proxy on `proxy`.
async fn http_through_socks(proxy: u16, host: &str, port: u16) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", proxy)).await.unwrap();
    stream.write_all(&[5, 1, 0]).await.unwrap();
    let mut choice = [0u8; 2];
    stream.read_exact(&mut choice).await.unwrap();
    assert_eq!(choice, [5, 0]);
    let mut request = vec![5, 1, 0, 3, host.len() as u8];
    request.extend_from_slice(host.as_bytes());
    request.extend_from_slice(&port.to_be_bytes());
    stream.write_all(&request).await.unwrap();
    let mut head = [0u8; 4];
    stream.read_exact(&mut head).await.unwrap();
    assert_eq!(head[1], 0, "the proxy refused the request: {head:?}");
    let rest = match head[3] {
        1 => 4 + 2,
        4 => 16 + 2,
        3 => {
            let mut len = [0u8; 1];
            stream.read_exact(&mut len).await.unwrap();
            usize::from(len[0]) + 2
        }
        other => panic!("address type {other}"),
    };
    let mut bound = vec![0u8; rest];
    stream.read_exact(&mut bound).await.unwrap();
    http_get(&mut stream).await
}

async fn forward(backend: &Backend, request: serde_json::Value) -> Result<ForwardInfo, String> {
    backend
        .start_forward(body(request))
        .await
        .map_err(|error| error.message)
}

#[tokio::test]
#[ignore = "needs the hack/e2e containers"]
async fn local_remote_and_socks_forwards_carry_traffic() {
    let sandbox = lab().await;
    let backend = &sandbox.backend;
    let (handle, ready) = shell(backend, "e2e-ssh").await;
    let conn = ready.conn_id;

    // -L to the web page on the server's own loopback.
    let local_port = free_port().await;
    let local = forward(
        backend,
        json!({ "connId": conn, "type": "local", "bindPort": local_port,
                "targetHost": "127.0.0.1", "targetPort": 8080 }),
    )
    .await
    .unwrap();
    assert!(http_through(local_port).await.contains(WEB_PAGE));

    // -D: the server resolves the target, so 127.0.0.1 is its loopback.
    let socks_port = free_port().await;
    forward(
        backend,
        json!({ "connId": conn, "type": "dynamic", "bindPort": socks_port }),
    )
    .await
    .unwrap();
    assert!(
        http_through_socks(socks_port, "127.0.0.1", 8080)
            .await
            .contains(WEB_PAGE)
    );

    // -R to a web server on this machine, fetched from the server.
    let web = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let web_port = web.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = web.accept().await {
            let mut request = [0u8; 1024];
            let _ = socket.read(&mut request).await;
            let _ = socket
                .write_all(b"HTTP/1.0 200 OK\r\nContent-Length: 13\r\n\r\nlocal-web-ok\n")
                .await;
        }
    });
    let remote_port = 19000 + (std::process::id() % 500) as u16;
    forward(
        backend,
        json!({ "connId": conn, "type": "remote", "bindPort": remote_port,
                "targetHost": "127.0.0.1", "targetPort": web_port }),
    )
    .await
    .unwrap();
    let fetched = script(
        backend,
        &conn,
        &format!("curl -s -m 5 127.0.0.1:{remote_port}\n"),
    )
    .await;
    assert_eq!(fetched.output, "local-web-ok\n", "{fetched:?}");
    assert_eq!(backend.forwards(Some(&conn)).await.unwrap().len(), 3);

    // A port already in use.
    let taken = forward(
        backend,
        json!({ "connId": conn, "type": "local", "bindPort": socks_port,
                "targetHost": "127.0.0.1", "targetPort": 8080 }),
    )
    .await
    .unwrap_err();
    assert!(taken.contains("in use"), "{taken:?}");

    backend.stop_forward(&local.id).await.unwrap();
    assert!(http_through(local_port).await.starts_with("error"));

    // The session's forwards stop with its last terminal.
    exit_shell(&handle).await;
    tokio::time::timeout(Duration::from_secs(10), async {
        while !backend.forwards(None).await.unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the forwards stop with the session");
    sandbox.stop().await;
}

#[tokio::test]
#[ignore = "needs the hack/e2e containers"]
async fn ssh_config_forwards_start_with_the_session_and_stop_with_it() {
    let servers = servers();
    let sandbox = lab().await;
    let (local_port, socks_port) = (free_port().await, free_port().await);
    let config = format!(
        "{}Host e2e-cfgfwd\n  HostName 127.0.0.1\n  Port {}\n  User alice\n  \
         IdentityFile ~/.ssh/id_ed25519\n  IdentitiesOnly yes\n  \
         LocalForward {local_port} 127.0.0.1:8080\n  DynamicForward {socks_port}\n",
        sandbox.ssh_config(),
        servers.ssh
    );
    std::fs::write(sandbox.home().join(".ssh").join("config"), config).unwrap();
    let (handle, ready) = shell(&sandbox.backend, "e2e-cfgfwd").await;
    let summary = ready.summary.unwrap();
    assert_eq!(summary.forwards.len(), 2, "{summary:?}");
    assert!(http_through(local_port).await.contains(WEB_PAGE));
    assert!(
        http_through_socks(socks_port, "127.0.0.1", 8080)
            .await
            .contains(WEB_PAGE)
    );
    // Closing the terminal ends the session's forwards.
    handle.close();
    tokio::time::timeout(Duration::from_secs(10), async {
        while !http_through(local_port).await.starts_with("error") {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the config forward stops with its session");
    sandbox.stop().await;
}

#[tokio::test]
#[ignore = "needs the hack/e2e containers"]
async fn a_server_without_tcp_forwarding_refuses_forwards() {
    let sandbox = lab().await;
    let backend = &sandbox.backend;
    let (handle, ready) = shell(backend, "e2e-nofwd").await;
    let conn = ready.conn_id;
    let remote_port = 19500 + (std::process::id() % 400) as u16;
    let refused = forward(
        backend,
        json!({ "connId": conn, "type": "remote", "bindPort": remote_port,
                "targetHost": "127.0.0.1", "targetPort": 8080 }),
    )
    .await
    .unwrap_err();
    assert!(
        refused.contains(&format!("Unable to bind to 127.0.0.1:{remote_port}")),
        "{refused:?}"
    );
    // A local forward listens, but the server refuses each channel: no page arrives.
    let local_port = free_port().await;
    forward(
        backend,
        json!({ "connId": conn, "type": "local", "bindPort": local_port,
                "targetHost": "127.0.0.1", "targetPort": 8080 }),
    )
    .await
    .unwrap();
    let reply = http_through(local_port).await;
    assert!(!reply.contains(WEB_PAGE), "{reply:?}");
    exit_shell(&handle).await;
    sandbox.stop().await;
}

// --- saved-host algorithm lists ----------------------------------------------------------------

/// Save a host in Muxus app data for the OpenSSH container, logging in with the key, with the
/// algorithm lists in `algorithms`; returns the terminal message that connects to it.
async fn saved_host_terminal(
    backend: &Backend,
    algorithms: serde_json::Value,
) -> TerminalClientMessage {
    let mut profile = json!({
        "kind": "ssh",
        "target": "127.0.0.1",
        "useConfig": false,
        "user": "alice",
        "port": servers().ssh,
        "identityFiles": ["~/.ssh/id_ed25519"],
        "identitiesOnly": true,
    });
    profile
        .as_object_mut()
        .unwrap()
        .extend(algorithms.as_object().unwrap().clone());
    let saved = backend
        .save_saved_host(body(
            json!({ "name": format!("algorithms-{}", stamp()), "profile": profile }),
        ))
        .await
        .unwrap();
    body(json!({
        "op": "connect",
        // What a tab sends: the ID; the backend reads the rest from the database.
        "profile": { "kind": "ssh", "profileId": saved.id, "target": "stale.example.test", "useConfig": false },
        "cols": 80,
        "rows": 24,
    }))
}

#[tokio::test]
#[ignore = "needs the hack/e2e containers"]
async fn a_saved_host_restricted_to_one_algorithm_of_each_kind_connects_with_them() {
    let sandbox = lab().await;
    let connect = saved_host_terminal(
        &sandbox.backend,
        json!({
            "kexAlgorithms": "diffie-hellman-group14-sha256",
            "hostKeyAlgorithms": "ecdsa-sha2-nistp256",
            "ciphers": "aes256-ctr",
            "macs": "hmac-sha2-512",
        }),
    )
    .await;
    let handle = sandbox.backend.open_session(connect);
    let outcome = sign_in(&handle, true, "").await;
    assert_eq!(
        outcome.host_keys.first().map(|key| key.key_type.as_str()),
        Some("ecdsa-sha2-nistp256"),
        "{outcome:?}"
    );
    let summary = outcome.ready().summary.expect("a session summary");
    assert_eq!(
        summary.kex.as_deref(),
        Some("diffie-hellman-group14-sha256")
    );
    assert_eq!(summary.cipher.as_deref(), Some("aes256-ctr"));
    run_line(&handle, "echo algo-$((6*7))", "algo-42").await;
    exit_shell(&handle).await;
    sandbox.stop().await;
}

#[tokio::test]
#[ignore = "needs the hack/e2e containers"]
async fn a_saved_host_asking_for_a_cipher_the_server_lacks_is_pointed_to_its_algorithm_fields() {
    let sandbox = lab().await;
    let connect = saved_host_terminal(&sandbox.backend, json!({ "ciphers": "aes128-cbc" })).await;
    let handle = sandbox.backend.open_session(connect);
    let outcome = sign_in(&handle, true, "").await;
    assert!(outcome.ready.is_none(), "{outcome:?}");
    let error = outcome
        .statuses
        .iter()
        .chain(
            outcome
                .exit
                .as_ref()
                .and_then(|(message, _)| message.as_ref()),
        )
        .find(|line| line.contains("no matching cipher"))
        .unwrap_or_else(|| panic!("no handshake error: {outcome:?}"));
    assert!(
        error.ends_with(
            "only speaks legacy algorithms, set KexAlgorithms/Ciphers/HostKeyAlgorithms for this host (Advanced → Algorithms in the host editor)"
        ),
        "{error}"
    );
    sandbox.stop().await;
}

// --- telnet ------------------------------------------------------------------------------------

#[tokio::test]
#[ignore = "needs the hack/e2e containers"]
async fn telnet_login_and_shell() {
    let servers = servers();
    let sandbox = lab().await;
    let handle = sandbox.backend.open_session(body(json!({
        "op": "connect",
        "profile": { "kind": "telnet", "host": "127.0.0.1", "port": servers.telnet },
        "cols": 80,
        "rows": 24,
    })));
    output_until(&handle, "login: ").await;
    handle.send_data(b"tuser\r".to_vec());
    output_until(&handle, "assword: ").await;
    handle.send_data(b"tuser-pass\r".to_vec());
    output_until(&handle, "muxus e2e telnet").await;
    run_line(&handle, "echo tel-$((2+3)) $(whoami)", "tel-5 tuser").await;
    handle.send(TerminalClientMessage::Resize {
        cols: 100,
        rows: 30,
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    run_line(&handle, "echo size-$(stty size | tr ' ' x)", "size-30x100").await;
    exit_shell(&handle).await;
    sandbox.stop().await;
}
