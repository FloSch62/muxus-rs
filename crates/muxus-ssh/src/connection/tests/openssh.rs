//! The connection layer against a real OpenSSH server: logins with passwords, key files,
//! certificates and agents, old and post-quantum algorithms, what a login says, and a tunnel
//! whose client stops reading (ported from tests/openssh/login.test.ts, sessions.test.ts,
//! login-messages.test.ts and forwards.test.ts). The server is the container of
//! hack/e2e/containers/openssh, which is upstream's own.
//!
//! ```bash
//! eval "$(hack/e2e/openssh.sh up)"
//! hack/cargo-gate.sh test -p muxus-ssh --lib connection::tests::openssh -- --ignored
//! hack/e2e/openssh.sh down
//! ```
//!
//! The tests of logging in through an agent also need ssh-agent and ssh-add on this computer;
//! without them they pass without having tested anything.

use std::path::PathBuf;
use std::process::{Command, Stdio};

use muxus_core::protocol::{AgentForwardingState, AuthPromptPurpose, TrustState};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use super::*;
use crate::connection::TerminalShell;
use crate::connection::leases::ConnectionLeaseOwner;
use crate::connection::manager::{ConnectOptions, MuxedConnectionLease};
use crate::connection::profile::SshProfile;
use crate::forwards::{ForwardManager, ForwardManagerOptions};
use crate::types::ForwardType;

struct Server {
    /// The container's name, for docker exec.
    container: String,
    /// Port on 127.0.0.1 that reaches the container's sshd.
    port: u16,
    /// The keys and certificates the container made; see its entrypoint.
    fixtures: PathBuf,
}

fn server() -> Server {
    let var = |name: &str| {
        std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set: see the module docs"))
    };
    Server {
        container: var("MUXUS_OPENSSH_CONTAINER"),
        port: var("MUXUS_OPENSSH_PORT").parse().expect("a port"),
        fixtures: PathBuf::from(var("MUXUS_OPENSSH_FIXTURES")),
    }
}

/// A private key or certificate the container made.
fn fixture(name: &str) -> String {
    server().fixtures.join(name).display().to_string()
}

/// Run a command in the container, as root.
fn in_container(command: &[&str]) -> String {
    let output = Command::new("docker")
        .arg("exec")
        .arg(server().container)
        .args(command)
        .output()
        .expect("docker runs");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn lines(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|part| part.to_string()).collect()
}

/// alice by password. With PAM, sshd offers its password as a keyboard-interactive exchange
/// first, the way ssh meets it; these tests are about the password method.
fn by_password() -> Vec<String> {
    lines(&["User alice", "KbdInteractiveAuthentication no"])
}

/// Only this key file takes part, so each test says exactly what it logs in with.
fn key_only(name: &str) -> Vec<String> {
    vec![
        "IdentitiesOnly yes".to_string(),
        format!("IdentityFile {}", fixture(name)),
    ]
}

fn user_with_key(user: &str, key: &str) -> Vec<String> {
    let mut all = vec![format!("User {user}")];
    all.extend(key_only(key));
    all
}

fn alice() -> Vec<String> {
    user_with_key("alice", "id_ed25519")
}

fn with(mut base: Vec<String>, more: &[&str]) -> Vec<String> {
    base.extend(lines(more));
    base
}

/// A home of its own with an ssh config of these aliases. Every alias reaches the container
/// unless it says otherwise, and starts with an empty known_hosts.
fn home(hosts: &[(&str, Vec<String>)]) -> Sandbox {
    let sandbox = Sandbox::new();
    let port = server().port;
    let says = |options: &[String], keyword: &str| {
        options
            .iter()
            .any(|line| line.to_lowercase().starts_with(&format!("{keyword} ")))
    };
    let mut config = Vec::new();
    for (alias, options) in hosts {
        config.push(format!("Host {alias}"));
        if !says(options, "hostname") {
            config.push("  HostName 127.0.0.1".to_string());
        }
        if !says(options, "port") {
            config.push(format!("  Port {port}"));
        }
        config.extend(options.iter().map(|line| format!("  {line}")));
        config.push(String::new());
    }
    let config: Vec<&str> = config.iter().map(String::as_str).collect();
    sandbox.write_config(&config);
    sandbox
}

/// Answers prompts from `answers` in order, each answering one dialog. A dialog nothing is
/// left for is dismissed, which cancels the login.
fn recording(answers: &[&str], accept_host_key: bool) -> Arc<TestIo> {
    let io = TestIo::default();
    *io.accept_host_keys.lock().unwrap() = accept_host_key;
    io.answers.lock().unwrap().extend(
        answers
            .iter()
            .map(|answer| crate::connection::io::answers([*answer])),
    );
    Arc::new(io)
}

fn asked(io: &TestIo) -> Vec<String> {
    let prompts = io.prompts.lock().unwrap();
    prompts
        .iter()
        .map(|info| info.prompts[0].prompt.clone())
        .collect()
}

async fn connect(
    manager: &SshConnectionManager,
    io: Arc<TestIo>,
) -> Result<MuxedConnectionLease, String> {
    manager
        .connect(
            &SshProfile::new("box"),
            io,
            ConnectionLeaseOwner::Terminal,
            ConnectOptions::default(),
        )
        .await
        .map_err(|err| err.to_string())
}

async fn open_shell(manager: &SshConnectionManager, alias: &str, io: Arc<TestIo>) -> TerminalShell {
    manager
        .connect_shell(
            &SshProfile::new(alias),
            io,
            100,
            30,
            "xterm-256color",
            None,
            None,
        )
        .await
        .unwrap_or_else(|err| panic!("the shell of {alias} opens: {err}"))
}

/// Reads a terminal's output until `done` says it has seen enough.
async fn output_until(shell: &mut TerminalShell, seen: &mut String, done: impl Fn(&str) -> bool) {
    let wait = async {
        while !done(seen) {
            match shell.channel.wait().await {
                Some(russh::ChannelMsg::Data { data }) => {
                    seen.push_str(&String::from_utf8_lossy(&data));
                }
                Some(_) => {}
                None => break,
            }
        }
    };
    let _ = tokio::time::timeout(Duration::from_secs(15), wait).await;
    assert!(done(seen), "the terminal showed {seen:?}");
}

async fn type_line(shell: &TerminalShell, line: &str) {
    shell
        .channel
        .channel
        .data(format!("{line}\r").as_bytes())
        .await
        .unwrap();
}

/// One test at a time: sshd drops logins that come many at once (MaxStartups), and some tests
/// change what the others' account sees.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn methods(lease: &MuxedConnectionLease) -> Vec<String> {
    lease.connection().facts.handshake.auth_methods.clone()
}

fn key_algorithm(lease: &MuxedConnectionLease) -> Option<String> {
    lease
        .connection()
        .facts
        .handshake
        .auth_key_algorithm
        .clone()
}

// --- logging in to OpenSSH --------------------------------------------------------------

#[tokio::test]
#[ignore = "needs the OpenSSH container: see the module docs"]
async fn asks_about_a_new_host_key_records_it_and_does_not_ask_again() {
    let _serial = SERIAL.lock().await;
    let sandbox = home(&[("box", by_password())]);
    let first = recording(&["alice-pass"], true);
    let lease = connect(&sandbox.manager(), first.clone()).await.unwrap();
    let challenges = first.host_keys.lock().unwrap().clone();
    assert_eq!(challenges.len(), 1);
    assert_eq!(
        (
            challenges[0].host.as_str(),
            challenges[0].port,
            challenges[0].state
        ),
        ("127.0.0.1", server().port, TrustState::New)
    );
    assert!(challenges[0].fingerprint.starts_with("SHA256:"));
    let purposes: Vec<_> = first
        .prompts
        .lock()
        .unwrap()
        .iter()
        .map(|info| info.purpose)
        .collect();
    assert_eq!(purposes, [Some(AuthPromptPurpose::SshPassword)]);
    let facts = &lease.connection().facts.handshake;
    assert!(
        facts
            .server_software
            .as_deref()
            .is_some_and(|software| software.starts_with("OpenSSH_")),
        "{:?}",
        facts.server_software
    );
    assert_eq!(methods(&lease), ["password"]);
    drop(lease);

    let second = recording(&["alice-pass"], true);
    let _again = connect(&sandbox.manager(), second.clone()).await.unwrap();
    assert!(second.host_keys.lock().unwrap().is_empty());
}

#[tokio::test]
#[ignore = "needs the OpenSSH container: see the module docs"]
async fn does_not_connect_to_a_host_whose_key_the_user_turns_down() {
    let _serial = SERIAL.lock().await;
    let sandbox = home(&[("box", by_password())]);
    let io = recording(&["alice-pass"], false);
    let err = connect(&sandbox.manager(), io.clone()).await.unwrap_err();
    assert!(err.contains("the host key was not accepted"), "{err}");
    // Nothing was asked of a server that was not trusted.
    assert_eq!(io.prompt_count(), 0);
}

#[tokio::test]
#[ignore = "needs the OpenSSH container: see the module docs"]
async fn asks_again_after_a_wrong_password() {
    let _serial = SERIAL.lock().await;
    let sandbox = home(&[("box", by_password())]);
    let io = recording(&["not-it", "alice-pass"], true);
    let _lease = connect(&sandbox.manager(), io.clone()).await.unwrap();
    assert_eq!(
        asked(&io),
        [
            "alice@box's password",
            "Permission denied, please try again. Password"
        ]
    );
}

#[tokio::test]
#[ignore = "needs the OpenSSH container: see the module docs"]
async fn gives_the_login_up_when_the_password_prompt_is_dismissed() {
    let _serial = SERIAL.lock().await;
    let sandbox = home(&[("box", by_password())]);
    let err = connect(&sandbox.manager(), recording(&[], true))
        .await
        .unwrap_err();
    assert!(err.contains("authentication cancelled"), "{err}");
}

#[tokio::test]
#[ignore = "needs the OpenSSH container: see the module docs"]
async fn logs_in_with_a_key_file() {
    let _serial = SERIAL.lock().await;
    // OpenSSH announces rsa-sha2-512, and takes no SHA-1 signature any more.
    for (name, algorithm) in [("id_ed25519", "ssh-ed25519"), ("id_rsa", "rsa-sha2-512")] {
        let sandbox = home(&[("box", user_with_key("alice", name))]);
        let io = recording(&[], true);
        let lease = connect(&sandbox.manager(), io.clone()).await.unwrap();
        assert_eq!(io.prompt_count(), 0, "{name}");
        assert_eq!(methods(&lease), ["publickey"], "{name}");
        assert_eq!(key_algorithm(&lease).as_deref(), Some(algorithm), "{name}");
    }
}

#[tokio::test]
#[ignore = "needs the OpenSSH container: see the module docs"]
async fn asks_for_the_passphrase_of_a_key_file_and_again_after_a_wrong_one() {
    let _serial = SERIAL.lock().await;
    // The last one is PEM with 3DES, as older openssl and many appliances write a protected key.
    for name in ["id_ecdsa_protected", "id_rsa_pem_protected", "id_rsa_des3"] {
        let sandbox = home(&[("box", user_with_key("alice", name))]);
        let io = recording(&["wrong", "key-passphrase"], true);
        let lease = connect(&sandbox.manager(), io.clone()).await.unwrap();
        assert_eq!(
            asked(&io),
            [
                format!("Passphrase for {name}"),
                format!("Bad passphrase, try again. Passphrase for {name}")
            ]
        );
        assert_eq!(methods(&lease), ["publickey"], "{name}");
    }
}

#[tokio::test]
#[ignore = "needs the OpenSSH container: see the module docs"]
async fn logs_in_with_the_certificate_of_a_key_which_is_all_that_lets_the_key_in() {
    let _serial = SERIAL.lock().await;
    let failed = format!("authentication to 127.0.0.1:{} failed", server().port);
    for (name, algorithm) in [
        ("id_certified", "ssh-ed25519-cert-v01@openssh.com"),
        ("id_certified_rsa", "rsa-sha2-512-cert-v01@openssh.com"),
    ] {
        // Without the certificate the key is a stranger's.
        let bare = home(&[(
            "box",
            with(
                user_with_key("alice", name),
                &[
                    "PasswordAuthentication no",
                    "KbdInteractiveAuthentication no",
                ],
            ),
        )]);
        let err = connect(&bare.manager(), recording(&[], true))
            .await
            .unwrap_err();
        assert!(err.contains(&failed), "{name}: {err}");

        let certificate = format!("CertificateFile {}", fixture(&format!("{name}-cert.pub")));
        let sandbox = home(&[("box", with(user_with_key("alice", name), &[&certificate]))]);
        let io = recording(&[], true);
        let lease = connect(&sandbox.manager(), io.clone()).await.unwrap();
        assert_eq!(io.prompt_count(), 0, "{name}");
        assert_eq!(methods(&lease), ["publickey"], "{name}");
        assert_eq!(key_algorithm(&lease).as_deref(), Some(algorithm), "{name}");
    }
}

#[tokio::test]
#[ignore = "needs the OpenSSH container: see the module docs"]
async fn answers_a_keyboard_interactive_login_and_again_after_a_wrong_answer() {
    let _serial = SERIAL.lock().await;
    let sandbox = home(&[("box", lines(&["User kbd"]))]);
    let io = recording(&["kbd-pass"], true);
    let lease = connect(&sandbox.manager(), io.clone()).await.unwrap();
    assert_eq!(methods(&lease), ["keyboard-interactive"]);
    // The server's own question, recognized as the one for the account's password.
    {
        let prompts = io.prompts.lock().unwrap();
        assert_eq!(prompts.len(), 1);
        assert_eq!(prompts[0].host.as_deref(), Some("box"));
        assert_eq!(prompts[0].prompts.len(), 1);
        assert_eq!(prompts[0].prompts[0].prompt, "Password: ");
        assert_eq!(prompts[0].purpose, Some(AuthPromptPurpose::SshPassword));
    }
    drop(lease);

    let again = home(&[("box", lines(&["User kbd"]))]);
    let io = recording(&["not-it", "kbd-pass"], true);
    let lease = connect(&again.manager(), io.clone()).await.unwrap();
    assert_eq!(methods(&lease), ["keyboard-interactive"]);
    assert_eq!(io.prompt_count(), 2);
}

#[tokio::test]
#[ignore = "needs the OpenSSH container: see the module docs"]
async fn logs_in_in_two_steps_when_the_server_wants_a_key_and_then_a_password() {
    let _serial = SERIAL.lock().await;
    let sandbox = home(&[("box", user_with_key("twostep", "id_ed25519"))]);
    let io = recording(&["twostep-pass"], true);
    let lease = connect(&sandbox.manager(), io).await.unwrap();
    assert_eq!(methods(&lease), ["publickey", "password"]);
    assert_eq!(key_algorithm(&lease).as_deref(), Some("ssh-ed25519"));
}

#[tokio::test]
#[ignore = "needs the OpenSSH container: see the module docs"]
async fn says_that_the_login_failed_when_the_server_takes_nothing_on_offer() {
    let _serial = SERIAL.lock().await;
    let sandbox = home(&[("box", by_password())]);
    let io = recording(&["not-it", "not-it", "not-it"], true);
    let err = connect(&sandbox.manager(), io.clone()).await.unwrap_err();
    let failed = format!("authentication to 127.0.0.1:{} failed", server().port);
    assert!(err.contains(&failed), "{err}");
    assert_eq!(io.prompt_count(), 3);
}

// --- logging in through an ssh-agent ----------------------------------------------------

/// An ssh-agent of a test's own; it ends with the test.
struct Agent {
    socket: String,
    process: std::process::Child,
}

impl Drop for Agent {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

fn runs(program: &str) -> bool {
    Command::new(program)
        .arg("-?")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok()
}

/// An agent holding these keys in this order, or nothing where this computer has no agent.
async fn start_agent(sandbox: &Sandbox, keys: &[&str]) -> Option<Agent> {
    if !runs("ssh-agent") || !runs("ssh-add") {
        return None;
    }
    let socket = sandbox.dir.path().join("agent.sock").display().to_string();
    let process = Command::new("ssh-agent")
        .args(["-D", "-a", &socket])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let agent = Agent { socket, process };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !std::path::Path::new(&agent.socket).exists() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "ssh-agent did not start"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    for key in keys {
        let added = Command::new("ssh-add")
            .arg(fixture(key))
            .env("SSH_AUTH_SOCK", &agent.socket)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(added.success(), "ssh-add {key}");
    }
    Some(agent)
}

fn through_agent(sandbox: &Sandbox, agent: &Agent, options: &[&str]) {
    let port = format!("  Port {}", server().port);
    let identity_agent = format!("  IdentityAgent {}", agent.socket);
    let mut config = vec!["Host box", "  HostName 127.0.0.1", &port, &identity_agent];
    let options: Vec<String> = options.iter().map(|line| format!("  {line}")).collect();
    config.extend(options.iter().map(String::as_str));
    sandbox.write_config(&config);
}

#[tokio::test]
#[ignore = "needs the OpenSSH container: see the module docs"]
async fn signs_with_a_key_the_agent_holds_without_touching_a_key_file() {
    let _serial = SERIAL.lock().await;
    let sandbox = Sandbox::new();
    let Some(agent) = start_agent(&sandbox, &["id_rsa"]).await else {
        return;
    };
    through_agent(&sandbox, &agent, &["User alice"]);
    let io = recording(&[], true);
    let lease = connect(&sandbox.manager(), io.clone()).await.unwrap();
    assert_eq!(methods(&lease), ["agent"]);
    assert_eq!(key_algorithm(&lease).as_deref(), Some("rsa-sha2-512"));
    assert_eq!(
        lease.connection().facts.handshake.agent_forwarding,
        AgentForwardingState::Off
    );
    assert_eq!(io.prompt_count(), 0);
}

#[tokio::test]
#[ignore = "needs the OpenSSH container: see the module docs"]
async fn offers_a_certificate_in_the_agent_before_its_plain_keys_as_openssh_does() {
    let _serial = SERIAL.lock().await;
    // fewtries lets only the certificate in, and gives up after two refused keys.
    let sandbox = Sandbox::new();
    let Some(agent) = start_agent(&sandbox, &["id_ed25519", "id_rsa", "id_certified"]).await else {
        return;
    };
    let listing = Command::new("ssh-add")
        .arg("-L")
        .env("SSH_AUTH_SOCK", &agent.socket)
        .output()
        .unwrap();
    let listing = String::from_utf8_lossy(&listing.stdout).into_owned();
    let types: Vec<&str> = listing
        .trim()
        .lines()
        .map(|line| line.split(' ').next().unwrap_or_default())
        .collect();
    assert_eq!(
        types,
        [
            "ssh-ed25519",
            "ssh-rsa",
            "ssh-ed25519",
            "ssh-ed25519-cert-v01@openssh.com"
        ]
    );
    through_agent(&sandbox, &agent, &["User fewtries"]);
    let io = recording(&[], true);
    let lease = connect(&sandbox.manager(), io.clone()).await.unwrap();
    assert_eq!(methods(&lease), ["agent"]);
    assert_eq!(
        key_algorithm(&lease).as_deref(),
        Some("ssh-ed25519-cert-v01@openssh.com")
    );
    assert_eq!(io.prompt_count(), 0);
}

#[tokio::test]
#[ignore = "needs the OpenSSH container: see the module docs"]
async fn forwards_the_agent_so_the_host_can_use_the_keys_it_holds() {
    let _serial = SERIAL.lock().await;
    let sandbox = Sandbox::new();
    let Some(agent) = start_agent(&sandbox, &["id_ed25519"]).await else {
        return;
    };
    through_agent(&sandbox, &agent, &["User alice", "ForwardAgent yes"]);
    let lease = connect(&sandbox.manager(), recording(&[], true))
        .await
        .unwrap();
    assert_eq!(
        lease.connection().facts.handshake.agent_forwarding,
        AgentForwardingState::On
    );
    let listing = lease
        .connection()
        .exec("ssh-add -l", Duration::from_secs(20))
        .await
        .unwrap();
    assert_eq!(listing.exit_status, Some(0));
    // The key's comment, as the agent on this side holds it.
    let listed = String::from_utf8_lossy(&listing.stdout).into_owned();
    assert!(listed.contains("ed25519"), "{listed}");
}

#[tokio::test]
#[ignore = "needs the OpenSSH container: see the module docs"]
async fn carries_on_with_a_password_when_the_agent_socket_leads_nowhere() {
    let _serial = SERIAL.lock().await;
    let nowhere = Sandbox::new();
    let agent = format!(
        "IdentityAgent {}",
        nowhere.dir.path().join("no-agent.sock").display()
    );
    let sandbox = home(&[("box", with(by_password(), &[&agent]))]);
    let io = recording(&["alice-pass"], true);
    let lease = connect(&sandbox.manager(), io.clone()).await.unwrap();
    assert_eq!(methods(&lease), ["password"]);
    // A stale agent socket is not worth a word to the user.
    let about_agents: Vec<String> = io
        .statuses()
        .into_iter()
        .filter(|status| status.to_lowercase().contains("agent"))
        .collect();
    assert!(about_agents.is_empty(), "{about_agents:?}");
}

// --- sessions on OpenSSH ----------------------------------------------------------------

#[tokio::test]
#[ignore = "needs the OpenSSH container: see the module docs"]
async fn speaks_what_old_devices_need() {
    let _serial = SERIAL.lock().await;
    for (cipher, kex) in [
        ("aes256-cbc", "diffie-hellman-group14-sha1"),
        ("3des-cbc", "diffie-hellman-group1-sha1"),
    ] {
        let options = [
            format!("Ciphers {cipher}"),
            format!("KexAlgorithms {kex}"),
            "MACs hmac-sha1".to_string(),
            "HostKeyAlgorithms ssh-rsa".to_string(),
        ];
        let options: Vec<&str> = options.iter().map(String::as_str).collect();
        let sandbox = home(&[("box", with(alice(), &options))]);
        let io = recording(&[], true);
        let mut shell = open_shell(&sandbox.manager(), "box", io.clone()).await;
        assert_eq!(shell.summary.cipher.as_deref(), Some(cipher));
        assert_eq!(shell.summary.kex.as_deref(), Some(kex));
        assert_eq!(io.host_keys.lock().unwrap()[0].key_type, "ssh-rsa");
        type_line(&shell, "echo legacy-$((6*7))").await;
        let mut seen = String::new();
        output_until(&mut shell, &mut seen, |text| text.contains("legacy-42")).await;
    }
}

#[tokio::test]
#[ignore = "needs the OpenSSH container: see the module docs"]
async fn agrees_on_a_post_quantum_key_exchange_without_being_asked_and_on_sntrup761_by_name() {
    let _serial = SERIAL.lock().await;
    let sandbox = home(&[("box", alice())]);
    let unasked = open_shell(&sandbox.manager(), "box", recording(&[], true)).await;
    // Which one depends on the server: OpenSSH has ML-KEM from 9.9 and sntrup761 before that.
    let agreed = unasked.summary.kex.clone().unwrap_or_default();
    assert!(
        [
            "mlkem768x25519-sha256",
            "sntrup761x25519-sha512",
            "sntrup761x25519-sha512@openssh.com"
        ]
        .contains(&agreed.as_str()),
        "{agreed}"
    );
    drop(unasked);

    let kex = "sntrup761x25519-sha512@openssh.com";
    let named = format!("KexAlgorithms {kex}");
    let sandbox = home(&[("box", with(alice(), &[&named]))]);
    let mut shell = open_shell(&sandbox.manager(), "box", recording(&[], true)).await;
    assert_eq!(shell.summary.kex.as_deref(), Some(kex));
    type_line(&shell, "echo sntrup-$((6*7))").await;
    let mut seen = String::new();
    output_until(&mut shell, &mut seen, |text| text.contains("sntrup-42")).await;
}

#[tokio::test]
#[ignore = "needs the OpenSSH container: see the module docs"]
async fn explains_a_handshake_that_finds_no_common_algorithm_and_notes_entries_it_cannot_offer() {
    let _serial = SERIAL.lock().await;
    let sandbox = home(&[("box", with(alice(), &["Ciphers aes128-cbc"]))]);
    let err = connect(&sandbox.manager(), recording(&[], true))
        .await
        .unwrap_err();
    let explained = format!(
        "Handshake failed: no matching cipher — if 127.0.0.1:{} only speaks legacy algorithms",
        server().port
    );
    assert!(err.contains(&explained), "{err}");

    let sandbox = home(&[("box", with(alice(), &["MACs +umac-128-etm@openssh.com"]))]);
    let noted = recording(&[], true);
    let _lease = connect(&sandbox.manager(), noted.clone()).await.unwrap();
    let statuses = noted.statuses();
    assert!(
        statuses.iter().any(|status| status
            == "MACs: skipping umac-128-etm@openssh.com — not supported by the SSH engine."),
        "{statuses:?}"
    );
}

#[tokio::test]
#[ignore = "needs the OpenSSH container: see the module docs"]
async fn gives_a_refused_connection_and_an_unknown_name_their_own_words() {
    let _serial = SERIAL.lock().await;
    let sandbox = home(&[("box", with(alice(), &["Port 1"]))]);
    let err = connect(&sandbox.manager(), recording(&[], true))
        .await
        .unwrap_err();
    assert!(
        err.contains("connection refused by 127.0.0.1:1 — is sshd running?"),
        "{err}"
    );
    let sandbox = home(&[("box", with(alice(), &["HostName no-such-host.invalid"]))]);
    let err = connect(&sandbox.manager(), recording(&[], true))
        .await
        .unwrap_err();
    assert!(
        err.contains("could not resolve host no-such-host.invalid"),
        "{err}"
    );
}

// --- what a login says on OpenSSH -------------------------------------------------------

const MOTD: &str = "muxus-test: maintenance on Sunday";

/// Takes the message of the day away again, however the test ends.
struct MotdFiles;

impl MotdFiles {
    /// A message of the day in every place pam_motd reads: a name in an earlier folder replaces
    /// the same name in a later one, and a link to /dev/null silences it. One file has no line
    /// end of its own.
    fn write() -> Self {
        let script = [
            format!("printf '%s\\n' '{MOTD}' >/etc/motd"),
            "mkdir -p /etc/motd.d /run/motd.d /usr/lib/motd.d".to_string(),
            "printf 'from /usr/lib: 10\\n' >/usr/lib/motd.d/10-vendor".to_string(),
            "printf 'from /usr/lib: 20, replaced\\n' >/usr/lib/motd.d/20-site".to_string(),
            "printf 'from /etc: 20' >/etc/motd.d/20-site".to_string(),
            "printf 'from /usr/lib: 30, silenced\\n' >/usr/lib/motd.d/30-quiet".to_string(),
            "ln -sf /dev/null /etc/motd.d/30-quiet".to_string(),
            "printf 'from /run: 40\\n' >/run/motd.d/40-state".to_string(),
        ]
        .join(" && ");
        in_container(&["sh", "-c", &script]);
        Self
    }
}

impl Drop for MotdFiles {
    fn drop(&mut self) {
        let _ = Command::new("docker")
            .args(["exec", &server().container, "sh", "-c"])
            .arg(
                "rm -f /etc/motd /etc/motd.d/20-site /etc/motd.d/30-quiet /run/motd.d/40-state \
                 /usr/lib/motd.d/10-vendor /usr/lib/motd.d/20-site /usr/lib/motd.d/30-quiet \
                 /home/alice/.hushlogin",
            )
            .status();
    }
}

/// The end of bash's prompt, which is colored and so not one run of text.
fn at_the_prompt(text: &str) -> bool {
    text.ends_with("$ ")
}

/// Open a terminal and return what it showed before the shell's own output.
async fn login_text(manager: &SshConnectionManager, alias: &str) -> String {
    let mut shell = open_shell(manager, alias, recording(&[], true)).await;
    let mut seen = String::new();
    output_until(&mut shell, &mut seen, at_the_prompt).await;
    drop(shell);
    // bash starts with an escape sequence, and neither message holds one. sshd ends its own
    // line with a carriage return more, which no terminal shows.
    let before = seen.split('\u{1b}').next().unwrap_or_default();
    let mut text = String::new();
    for line in before.split_inclusive('\n') {
        match line.strip_suffix('\n') {
            Some(body) => {
                text.push_str(body.trim_end_matches('\r'));
                text.push('\n');
            }
            None => text.push_str(line),
        }
    }
    text
}

/// A "Last login:" line: where it starts, its length, the time it names (seconds, as if UTC)
/// and where the login came from.
struct LastLoginLine {
    at: usize,
    len: usize,
    time: i64,
    origin: String,
}

fn last_login_line(text: &str) -> Option<LastLoginLine> {
    let at = text.find("Last login: ")?;
    let rest = &text[at..];
    let len = rest.find('\n')? + 1;
    let (when, origin) = rest["Last login: ".len()..len - 1].split_once(" from ")?;
    // "Sat Dec 26 19:53:01 2026"
    let parts: Vec<&str> = when.split_whitespace().collect();
    let [_, month, day, clock, year] = parts.as_slice() else {
        return None;
    };
    let month = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ]
    .iter()
    .position(|name| name == month)? as i64
        + 1;
    let (day, year): (i64, i64) = (day.parse().ok()?, year.parse().ok()?);
    let clock: Vec<i64> = clock
        .split(':')
        .filter_map(|part| part.parse().ok())
        .collect();
    let [hours, minutes, seconds] = clock.as_slice() else {
        return None;
    };
    // Days from 1970-01-01 of a date of the Gregorian calendar.
    let shifted = if month <= 2 { year - 1 } else { year };
    let era = shifted.div_euclid(400);
    let year_of_era = shifted.rem_euclid(400);
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    Some(LastLoginLine {
        at,
        len,
        time: days * 86_400 + hours * 3600 + minutes * 60 + seconds,
        origin: origin.to_string(),
    })
}

fn without(text: &str, line: &LastLoginLine) -> String {
    format!("{}{}", &text[..line.at], &text[line.at + line.len..])
}

/// sshd prints the message of the day and the last login for the shell it starts itself, and
/// keeps both back from a session with a command, which an integrated shell is. The alias
/// plain gets sshd's own shell, to compare with. One test, because the three parts share the
/// account and its files.
#[tokio::test]
#[ignore = "needs the OpenSSH container: see the module docs"]
async fn says_in_an_integrated_shell_what_sshd_says_in_its_own() {
    let _serial = SERIAL.lock().await;
    let _motd = MotdFiles::write();
    let sandbox = home(&[("box", alice()), ("plain", alice())]);
    let manager = || {
        let mut options = sandbox.options();
        options.disable_sftp_for_host = Some(Arc::new(|alias: &str| alias == "plain"));
        SshConnectionManager::new(options)
    };

    let connections = manager();
    // A first login to report, which also uses up Ubuntu's one-time legal notice.
    login_text(&connections, "plain").await;
    let plain = login_text(&connections, "plain").await;
    let integrated = login_text(&connections, "box").await;

    // sshd's own words hold all of it, or the comparison would prove nothing.
    let all = format!("{MOTD}\nfrom /usr/lib: 10\nfrom /etc: 20\nfrom /run: 40\n");
    assert!(plain.contains(&all), "{plain:?}");
    assert!(
        !plain.contains("replaced") && !plain.contains("silenced"),
        "{plain:?}"
    );
    let before = last_login_line(&plain).unwrap_or_else(|| panic!("no last login in {plain:?}"));
    let reported =
        last_login_line(&integrated).unwrap_or_else(|| panic!("no last login in {integrated:?}"));
    assert_eq!(without(&integrated, &reported), without(&plain, &before));
    assert_eq!(reported.at, before.at);
    // Each line names the login before its own: the same origin, the integrated one later.
    assert_eq!(reported.origin, before.origin);
    let seconds = reported.time - before.time;
    assert!((0..30).contains(&seconds), "{seconds} s apart");

    // The login of the terminal opened before is reported, and that of no later one.
    let connections = manager();
    let mut first = open_shell(&connections, "box", recording(&[], true)).await;
    let mut one = String::new();
    output_until(&mut first, &mut one, at_the_prompt).await;
    type_line(&first, "echo \"at=$(date +%s) from=${SSH_CLIENT%% *}\"").await;
    let stamp = |text: &str| -> Option<(i64, String)> {
        let found = text.match_indices("at=").find_map(|(index, _)| {
            let rest = &text[index + 3..];
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            let from = rest[digits.len()..].strip_prefix(" from=")?;
            let origin: String = from.chars().take_while(|c| !c.is_whitespace()).collect();
            (!digits.is_empty() && !origin.is_empty() && from.len() > origin.len())
                .then(|| (digits.parse().ok(), origin))
        })?;
        Some((found.0?, found.1))
    };
    output_until(&mut first, &mut one, |text| stamp(text).is_some()).await;
    let (at, from) = stamp(&one).unwrap();
    let second = login_text(&connections, "box").await;
    let reported =
        last_login_line(&second).unwrap_or_else(|| panic!("no last login in {second:?}"));
    assert_eq!(reported.origin, from);
    // The first terminal's login, recorded a moment before its date ran.
    let behind = at - reported.time;
    assert!((0..15).contains(&behind), "{behind} s behind");
    drop(first);

    // Nothing is said to a user with a .hushlogin.
    in_container(&["touch", "/home/alice/.hushlogin"]);
    let connections = manager();
    assert_eq!(login_text(&connections, "plain").await, "");
    assert_eq!(login_text(&connections, "box").await, "");
}

// --- port forwards through OpenSSH ------------------------------------------------------

/// The body of a page fetched over HTTP/1.0 from a port of this computer.
async fn get(port: u16, path: &str) -> std::io::Result<Vec<u8>> {
    let mut socket = TcpStream::connect(("127.0.0.1", port)).await?;
    socket
        .write_all(format!("GET {path} HTTP/1.0\r\n\r\n").as_bytes())
        .await?;
    let mut answer = Vec::new();
    socket.read_to_end(&mut answer).await?;
    let body = answer
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(|| std::io::Error::other("no page"))?;
    Ok(answer.split_off(body + 4))
}

#[tokio::test]
#[ignore = "needs the OpenSSH container: see the module docs"]
async fn carries_a_local_forward_and_closes_a_tunnel_whose_client_stops_reading() {
    let _serial = SERIAL.lock().await;
    in_container(&[
        "sh",
        "-c",
        "test -f /srv/www/large.bin || head -c 40000000 /dev/urandom > /srv/www/large.bin",
    ]);
    let sandbox = home(&[("box", alice())]);
    let manager = sandbox.manager();
    let forwards = ForwardManager::new(manager.clone(), ForwardManagerOptions::default());
    let lease = connect(&manager, recording(&[], true)).await.unwrap();
    let info = forwards
        .start(crate::forwards::ForwardRequest {
            conn_id: lease.connection().id.clone(),
            kind: ForwardType::Local,
            bind_port: 0,
            target_host: Some("127.0.0.1".into()),
            target_port: Some(8080),
            tunnel_id: None,
            independent: None,
        })
        .await
        .unwrap();
    assert!(info.bind_port > 0);
    // A service only the server can reach.
    assert_eq!(
        get(info.bind_port, "/").await.unwrap(),
        b"muxus-openssh-web-ok\n"
    );

    // A client that asks for a large file and then never reads a byte of it.
    let mut stalled = TcpStream::connect(("127.0.0.1", info.bind_port))
        .await
        .unwrap();
    stalled
        .write_all(b"GET /large.bin HTTP/1.0\r\n\r\n")
        .await
        .unwrap();
    // Give the download time to back up behind the client.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let started = std::time::Instant::now();
    let answer = lease
        .connection()
        .exec("echo still-answering", Duration::from_secs(40))
        .await
        .unwrap();
    assert_eq!(answer.stdout, b"still-answering\n");
    // The tunnel is given ten seconds; the connection is not held longer than that.
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "{:?}",
        started.elapsed()
    );
    // The exec did not have to wait for it, but a tunnel whose local end took nothing for ten
    // seconds is closed: what the client reads after that ends short of the file.
    tokio::time::sleep(crate::forwards::tunnel::STALL_TIMEOUT + Duration::from_secs(2)).await;
    let mut received = Vec::new();
    let read =
        tokio::time::timeout(Duration::from_secs(30), stalled.read_to_end(&mut received)).await;
    assert!(read.is_ok(), "the stalled client was not dropped");
    assert!(
        received.len() < 40_000_000,
        "{} bytes arrived",
        received.len()
    );

    forwards.stop(&info.id);
    assert!(get(info.bind_port, "/").await.is_err());
}
