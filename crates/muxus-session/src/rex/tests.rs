//! The cases of `tests/unit/server/rex-hosts.test.ts` that take what only this crate has: a
//! host's discovery, and the dial over an SSH connection. The other cases of that file are
//! in `muxus-rex` and, for a running backend, in `tests/it/rex_hosts.rs`.

#![cfg(unix)]

use std::sync::Arc;
use std::time::Duration;

use muxus_core::environments::{EnvironmentProvider, HostEnvironment};
use muxus_core::protocol::{AuthPromptResponse, TerminalClientMessage, TerminalServerMessage};
use muxus_rex::testing::FakeRex;
use muxus_rex::{REX_STATUS_COMMAND, RexClientInfo, RexHost, RexHostDial, RexHosts};
use muxus_ssh::connection::ConnectionLeaseOwner;
use muxus_ssh::testing::server::{ServerSpec, TestServer, start as start_sshd};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::{command_result, rex_runner, ssh_dial_failure, ssh_rex_dial};
use crate::environments::discovery::{
    RexReader, discover_environments, discover_environments_with,
};
use crate::environments::probe::{Probe, ProbeResult, ProbeResults, ProbeRunner};
use crate::{Backend, BackendOptions, RuntimeChoice, SessionEvent};

fn client() -> RexClientInfo {
    RexClientInfo {
        name: "Muxus".into(),
        version: "0.0.0-test".into(),
        label: None,
    }
}

/// What `rex server status` prints for a server that listens on `socket`.
fn status_of(socket: &str) -> ProbeResult {
    let status = json!({
        "endpoint": format!("unix://{socket}"),
        "rex_version": "1.0.2-preview.2",
        "session_count": 1,
    });
    ProbeResult::ran(&status.to_string(), 0, "")
}

/// A host with none of the tools a discovery asks for, but for what its `rex` answers.
fn host_with(rex_status: Option<ProbeResult>) -> ProbeRunner {
    Arc::new(move |probes: Vec<Probe>| {
        let rex_status = rex_status.clone();
        Box::pin(async move {
            let mut results = ProbeResults::new();
            for probe in probes {
                let result = match &rex_status {
                    Some(status) if probe.id == REX_STATUS_COMMAND.id => status.clone(),
                    _ => ProbeResult::Missing,
                };
                results.insert(probe.id, result);
            }
            Ok(results)
        })
    })
}

/// How a route reads a host's Rex server for a discovery: `hosts.read(host, status)`.
fn reader(hosts: &Arc<RexHosts>, host: RexHost) -> RexReader {
    let hosts = hosts.clone();
    Box::new(move |status| {
        Box::pin(async move {
            hosts
                .read(&host, Some(&command_result(status)))
                .await
                .map_err(|error| error.message)
        })
    })
}

fn kinds(environments: &[HostEnvironment]) -> Vec<String> {
    environments
        .iter()
        .map(|environment| {
            serde_json::to_value(environment).unwrap()["kind"]
                .as_str()
                .unwrap_or_default()
                .to_string()
        })
        .collect()
}

#[tokio::test]
async fn is_part_of_what_discovery_finds_on_a_host() {
    let rex = FakeRex::start().await;
    rex.add_session("work", vec![vec![rex.add_block("shell", "")]]);
    let hosts = Arc::new(RexHosts::new(client()));
    let run = host_with(Some(status_of(rex.socket_path())));
    let host = |key: &str, reachable: bool| {
        let rex = rex.clone();
        let dial: RexHostDial = Arc::new(move |_socket: &str| rex.dial());
        RexHost {
            key: key.into(),
            run: rex_runner(run.clone()),
            dial: reachable.then_some(dial),
        }
    };

    let found = discover_environments_with(&run, Some(reader(&hosts, host("conn-1", true))))
        .await
        .expect("discovered");
    assert_eq!(kinds(&found.environments), ["rex"]);
    assert_eq!(found.problems, []);
    let HostEnvironment::Rex(listed) = &found.environments[0] else {
        panic!("{:?}", found.environments);
    };
    assert!(listed.running);
    assert_eq!(listed.sessions.len(), 1);
    assert_eq!(listed.sessions[0].label, "work");

    let unreachable = discover_environments_with(&run, Some(reader(&hosts, host("conn-3", false))))
        .await
        .expect("discovered");
    assert_eq!(unreachable.problems.len(), 1, "{:?}", unreachable.problems);
    assert_eq!(unreachable.problems[0].provider, EnvironmentProvider::Rex);
    assert!(
        unreachable.problems[0]
            .message
            .to_lowercase()
            .contains("system openssh"),
        "{}",
        unreachable.problems[0].message
    );

    hosts.close();
    rex.stop().await;
}

#[tokio::test]
async fn finds_nothing_where_discovery_is_not_given_a_way_to_read_rex() {
    let found = discover_environments(&host_with(None))
        .await
        .expect("discovered");
    assert_eq!(found.environments, []);
    // Nor where the host's `rex` says a server runs: only the caller could reach it.
    let found = discover_environments(&host_with(Some(status_of("/run/rex.sock"))))
        .await
        .expect("discovered");
    assert_eq!(found.environments, []);
    assert_eq!(found.problems, []);
    // And a host without rex is none to read, whoever asks.
    let hosts = Arc::new(RexHosts::new(client()));
    let never = RexHost {
        key: "conn-1".into(),
        run: rex_runner(host_with(None)),
        dial: None,
    };
    let found = discover_environments_with(&host_with(None), Some(reader(&hosts, never)))
        .await
        .expect("discovered");
    assert_eq!(found.environments, []);
    assert_eq!(found.problems, []);
}

/// `describe('sshRexDial')`. Upstream hands the dial an object with an `openUnix`; a
/// connection of Muxus's own has no stand-in, so the dial opens its channels on the
/// in-process sshd, to a socket that listens, to one that does not, and on a server that
/// allows none.
mod ssh_rex_dial_cases {
    use super::*;

    const PASSWORD: &str = "pw";

    /// A backend with a connection of its own to `server`, and the session that keeps it.
    struct Connected {
        _dir: tempfile::TempDir,
        backend: Backend,
        _session: crate::SessionHandle,
        conn_id: String,
    }

    async fn connect(server: &TestServer) -> Connected {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        std::fs::write(
            home.join(".ssh").join("config"),
            format!(
                "Host lab\n  HostName 127.0.0.1\n  User alice\n  Port {}\n",
                server.port()
            ),
        )
        .unwrap();
        let mut options = BackendOptions::sandbox(dir.path().join("data"), home);
        options.runtime = RuntimeChoice::Own { worker_threads: 2 };
        let backend = Backend::start(options).await.expect("the backend starts");
        let dial: TerminalClientMessage = serde_json::from_value(
            json!({ "op": "dial", "profile": { "kind": "ssh", "target": "lab" } }),
        )
        .unwrap();
        let session = backend.open_session(dial);
        let conn_id = loop {
            let event = tokio::time::timeout(Duration::from_secs(15), session.next_event())
                .await
                .expect("an event in time")
                .expect("the session is still open");
            match event {
                SessionEvent::Message(TerminalServerMessage::HostKey(_)) => {
                    session.send(TerminalClientMessage::HostKeyResponse { accept: true })
                }
                SessionEvent::Message(TerminalServerMessage::AuthPrompt(_)) => {
                    session.send(TerminalClientMessage::AuthResponse(AuthPromptResponse {
                        answers: vec![PASSWORD.into()],
                        remember_password: None,
                        skipped: None,
                    }))
                }
                SessionEvent::Message(TerminalServerMessage::Ready { conn_id, .. }) => {
                    break conn_id;
                }
                SessionEvent::Message(TerminalServerMessage::Exit { message, .. }) => {
                    panic!("the connection ended while it was made: {message:?}")
                }
                SessionEvent::Closed { reason } => panic!("closed: {reason:?}"),
                _ => {}
            }
        };
        Connected {
            _dir: dir,
            backend,
            _session: session,
            conn_id,
        }
    }

    fn asked(server: &TestServer) -> Vec<String> {
        server
            .events()
            .iter()
            .filter_map(|event| {
                event
                    .strip_prefix("direct-streamlocal ")
                    .map(str::to_string)
            })
            .collect()
    }

    #[tokio::test]
    async fn opens_a_stream_to_the_socket_and_explains_a_refusal() {
        let sockets = tempfile::tempdir().unwrap();
        let socket = sockets.path().join("rex.sock");
        let socket = socket.to_string_lossy().into_owned();
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        let server = tokio::spawn(async move {
            let (mut peer, _) = listener.accept().await.unwrap();
            let mut asked = [0u8; 4];
            peer.read_exact(&mut asked).await.unwrap();
            peer.write_all(b"rex:").await.unwrap();
            peer.write_all(&asked).await.unwrap();
            peer.shutdown().await.unwrap();
        });

        let open_sshd = start_sshd(ServerSpec::new().password(PASSWORD)).await;
        let open = connect(&open_sshd).await;
        let lease = open
            .backend
            .shared
            .connections
            .acquire(&open.conn_id, ConnectionLeaseOwner::Environments)
            .expect("the connection");
        let connection = lease.connection().clone();
        let mut stream = ssh_rex_dial(connection.clone(), &socket)()
            .await
            .expect("a stream to the socket");
        assert_eq!(asked(&open_sshd), [socket.as_str()]);
        // It is the socket's: what is written reaches whoever listens there, and back.
        stream.write_all(b"ping").await.unwrap();
        let mut answer = Vec::new();
        tokio::time::timeout(Duration::from_secs(10), stream.read_to_end(&mut answer))
            .await
            .expect("an answer in time")
            .unwrap();
        assert_eq!(answer, b"rex:ping");
        server.await.unwrap();

        // Nothing listens there: sshd answers "connect failed", as it does for a channel
        // it is set up not to open.
        let Err(error) = ssh_rex_dial(connection, "/s")().await else {
            panic!("a stream to a socket nobody listens on");
        };
        assert_eq!(error.code, "connection");
        assert!(error.message.contains("/s"), "{}", error.message);
        assert!(
            error.message.contains("AllowStreamLocalForwarding"),
            "{}",
            error.message
        );
        lease.release();

        let mut spec = ServerSpec::new().password(PASSWORD);
        spec.refuse_direct_streamlocal = true;
        let shut_sshd = start_sshd(spec).await;
        let shut = connect(&shut_sshd).await;
        let lease = shut
            .backend
            .shared
            .connections
            .acquire(&shut.conn_id, ConnectionLeaseOwner::Environments)
            .expect("the connection");
        let Err(error) = ssh_rex_dial(lease.connection().clone(), "/s")().await else {
            panic!("a stream through a server that allows none");
        };
        assert_eq!(error.code, "connection");
        assert!(
            error.message.contains("AllowStreamLocalForwarding"),
            "{}",
            error.message
        );
        lease.release();

        // The refusals as upstream words them, which another SSH library would report.
        assert!(
            ssh_dial_failure("/s", "Channel open failure: administratively prohibited")
                .contains("AllowStreamLocalForwarding")
        );
        assert!(ssh_dial_failure("/s", "Channel open failure: connect failed").contains("/s"));
        // Anything else is told as it is.
        assert_eq!(
            ssh_dial_failure("/s", "the connection is closed"),
            "Could not reach the Rex socket /s over SSH: the connection is closed"
        );

        open.backend.shutdown().await;
        shut.backend.shutdown().await;
    }
}

/// The scratch folders of a real Rex server, shared with the integration tests.
#[cfg(target_os = "linux")]
#[allow(dead_code)]
#[path = "../../tests/it/support/real_rex.rs"]
mod real_rex;

/// What of `tests/rex/sessions.test.ts` a tab cannot show. The rest of that file, and what
/// a tab can show of this case, is in `tests/it/rex_real.rs`:
///
///   hack/cargo-gate.sh test -p muxus-rex -p muxus-session --lib --tests -- --ignored rex
#[cfg(target_os = "linux")]
mod a_users_rex_server {
    use muxus_core::rex::RexAction;
    use muxus_rex::{RexDialOptions, RexTerminal, RexTerminalOptions};

    use super::real_rex::{REX, ScratchRex};
    use super::*;
    use crate::rex::local_rex_host;

    /// A tab keeps one key for the session it starts through every try of its attach, and
    /// makes the key itself when it connects. Two tries with one key are therefore made
    /// here, with the client a tab attaches by, on this computer's Rex as the backend
    /// reaches it. A terminal's input and output are the tab's, in the other file.
    #[tokio::test]
    #[ignore = "needs the rex binary"]
    async fn starts_a_session_of_its_own_for_a_tab_that_asks_for_one_and_one_only_when_its_attach_is_tried_twice()
     {
        // Stopped last, also when the test fails: after the backend that asks it.
        let mut scratch = ScratchRex::new();
        let dir = tempfile::tempdir().unwrap();
        let mut options = BackendOptions::sandbox(dir.path().join("data"), dir.path().join("home"));
        options.runtime = RuntimeChoice::Own { worker_threads: 2 };
        options.rex_program = Some(REX.into());
        options
            .local_environment
            .as_mut()
            .expect("the environment of a sandbox")
            .vars = scratch.env();
        let backend = Backend::start(options).await.expect("the backend starts");
        let hosts = backend.shared.rex.hosts.clone();
        let host = local_rex_host(&backend.shared);

        let started = hosts.act(&host, &RexAction::StartServer).await;
        assert_eq!(started.map(|started| started.ok), Ok(true));
        let sessions = async || {
            let reading = hosts.read(&host, None).await.expect("a reading");
            assert_eq!(reading.problem, None);
            reading.environment.expect("a server").sessions
        };
        let ids = async || -> Vec<String> {
            let sessions = sessions().await;
            sessions.into_iter().map(|session| session.id).collect()
        };
        let before = ids().await;
        let attach = async |start_key: &str| {
            let dial = hosts
                .dial(&host, RexDialOptions::default())
                .await
                .expect("a way to the server");
            RexTerminal::attach(RexTerminalOptions {
                dial,
                client: hosts.client().clone(),
                session_id: None,
                session_name: None,
                start_key: Some(start_key.into()),
                block_id: None,
                create: true,
                cols: 80,
                rows: 24,
                exclusive: None,
            })
            .await
            .expect("a terminal")
        };

        let terminal = attach("tab-1").await;
        assert!(!before.contains(&terminal.session_id().to_string()));
        // The server named it, and the tab is told the name.
        let name = terminal.session_name().unwrap_or_default();
        assert!(!name.is_empty());

        let again = attach("tab-1").await;
        assert_eq!(again.session_id(), terminal.session_id());
        let other = attach("tab-1-other").await;
        assert_ne!(other.session_id(), terminal.session_id());

        let after = sessions().await;
        let mut new: Vec<&str> = after
            .iter()
            .map(|session| session.id.as_str())
            .filter(|id| !before.iter().any(|known| known == id))
            .collect();
        new.sort_unstable();
        let mut expected = [terminal.session_id(), other.session_id()];
        expected.sort_unstable();
        assert_eq!(new, expected);
        let listed = after
            .iter()
            .find(|session| session.id == terminal.session_id());
        assert_eq!(listed.map(|session| session.label.clone()), Some(name));
        for session in [terminal.session_id(), other.session_id()] {
            let ended = hosts
                .act(
                    &host,
                    &RexAction::EndSession {
                        session: session.to_string(),
                    },
                )
                .await;
            assert_eq!(ended.map(|ended| ended.ok), Ok(true));
        }
        for attached in [&terminal, &again, &other] {
            attached.close();
        }

        backend.shutdown().await;
        assert_eq!(scratch.stop(), Vec::<u32>::new(), "processes left behind");
    }
}
