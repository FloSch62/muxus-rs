//! The route half of `tests/unit/server/environments.test.ts` (`environment routes`): every
//! route is a `Backend` method; the HTTP status of a failure is on `ApiError`.

use crate::support;

#[cfg(unix)]
use muxus_core::environments::ListeningPortsResponse;
use muxus_core::environments::{
    ContainerAction, ContainerRuntime, EnvironmentAction, EnvironmentPortRequest,
};
use muxus_core::protocol::{AuthPromptResponse, TerminalClientMessage, TerminalServerMessage};
use muxus_session::SessionEvent;
use muxus_session::environments::EnvironmentSource;
use muxus_ssh::testing::server::{ServerSpec, TestServer, start as start_sshd};
use serde_json::json;
use support::{Sandbox, body, next_event, start};
use tokio::net::TcpListener;

/// An SSH server that takes the password `pw`, a sandbox whose ssh_config names it `lab`, and
/// the id of a shell-less connection to it.
async fn connected_lab() -> (Sandbox, TestServer, muxus_session::SessionHandle, String) {
    let server = start_sshd(
        ServerSpec::new()
            .password("pw")
            .methods(&[russh::MethodKind::Password]),
    )
    .await;
    let sandbox = start().await;
    sandbox.write_ssh_config(&[
        "Host lab",
        "  HostName 127.0.0.1",
        "  User tester",
        &format!("  Port {}", server.port()),
        "  StrictHostKeyChecking accept-new",
    ]);
    let dial = sandbox.backend.open_session(body(json!({
        "op": "dial", "profile": { "kind": "ssh", "target": "lab" },
    })));
    let conn_id = loop {
        match next_event(&dial).await {
            SessionEvent::Message(TerminalServerMessage::AuthPrompt(_)) => {
                dial.send(TerminalClientMessage::AuthResponse(AuthPromptResponse {
                    answers: vec!["pw".into()],
                    remember_password: None,
                    skipped: None,
                }))
            }
            SessionEvent::Message(TerminalServerMessage::HostKey(_)) => {
                dial.send(TerminalClientMessage::HostKeyResponse { accept: true })
            }
            SessionEvent::Message(TerminalServerMessage::Exit { message, .. }) => {
                panic!("the dial ended while connecting: {message:?}")
            }
            SessionEvent::Message(TerminalServerMessage::Ready { conn_id, .. }) => break conn_id,
            _ => {}
        }
    };
    (sandbox, server, dial, conn_id)
}

#[tokio::test]
async fn needs_a_live_connection() {
    let sandbox = start().await;
    let error = sandbox
        .backend
        .environments(EnvironmentSource::ssh("nope"), false)
        .await
        .unwrap_err();
    assert_eq!(error.status, 404);
    let port = sandbox
        .backend
        .environment_port(
            "nope",
            EnvironmentPortRequest {
                host: "127.0.0.1".into(),
                port: 8080,
                same_port: None,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(port.status, 404);
    sandbox.stop().await;
}

#[tokio::test]
async fn validates_names_before_running_anything() {
    let sandbox = start().await;
    let pods = sandbox
        .backend
        .environment_pods(EnvironmentSource::Local, None, Some("Not_Valid".into()))
        .await
        .unwrap_err();
    assert_eq!(pods.status, 400);
    let action = sandbox
        .backend
        .environment_action(
            EnvironmentSource::Local,
            EnvironmentAction::Container {
                runtime: ContainerRuntime::Docker,
                container: "--rm".into(),
                action: ContainerAction::Stop,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(action.status, 400);
    let port = sandbox
        .backend
        .environment_port(
            "any",
            EnvironmentPortRequest {
                host: "-oProxyCommand=x".into(),
                port: 22,
                same_port: None,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(port.status, 400);
    sandbox.stop().await;
}

/// `GET …/ports` runs the host's own `ss`, `netstat` or `lsof`: a port this test listens on is
/// among the ports of this computer.
#[cfg(unix)]
#[tokio::test]
async fn lists_the_ports_this_computer_listens_on() {
    let sandbox = start().await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let listed = sandbox
        .backend
        .environment_listening_ports(EnvironmentSource::Local)
        .await
        .unwrap();
    match listed {
        ListeningPortsResponse::Ok { ports, .. } => {
            let found = ports
                .iter()
                .find(|listed| listed.port == port)
                .unwrap_or_else(|| panic!("port {port} is not among {ports:?}"));
            assert_eq!(found.addresses, ["127.0.0.1"]);
        }
        // A machine with none of the three tools says so and lists nothing.
        ListeningPortsResponse::Unavailable { message } => {
            assert!(message.contains("ss, netstat or lsof"), "{message}");
        }
    }
    let gone = sandbox
        .backend
        .environment_listening_ports(EnvironmentSource::ssh("nope"))
        .await
        .unwrap_err();
    assert_eq!(gone.status, 404);
    sandbox.stop().await;
}

/// `/api/environments/wsl/:distribution` exists on Windows only.
#[cfg(not(windows))]
#[tokio::test]
async fn a_wsl_distribution_is_no_place_to_ask_off_windows() {
    let sandbox = start().await;
    let error = sandbox
        .backend
        .environments(EnvironmentSource::wsl("Ubuntu"), false)
        .await
        .unwrap_err();
    assert_eq!(error.status, 404);
    assert_eq!(error.message, "WSL is part of Windows.");
    let ports = sandbox
        .backend
        .environment_listening_ports(EnvironmentSource::wsl("Ubuntu"))
        .await
        .unwrap_err();
    assert_eq!(ports.status, 404);
    sandbox.stop().await;
}

/// `samePort`: the forward listens on the port's own number here when nothing does yet, and on
/// a free one otherwise; a forward to the same place is reused either way.
#[tokio::test]
async fn forwards_a_port_on_its_own_number_when_that_is_free() {
    let (sandbox, _server, dial, conn_id) = connected_lab().await;
    // A number that is free now, above the privileged ones.
    let free = {
        let probe = TcpListener::bind("127.0.0.1:0").await.unwrap();
        probe.local_addr().unwrap().port()
    };
    let request = |port: u16, same_port: Option<bool>| EnvironmentPortRequest {
        host: "127.0.0.1".into(),
        port,
        same_port,
    };
    let same = sandbox
        .backend
        .environment_port(&conn_id, request(free, Some(true)))
        .await
        .unwrap();
    assert_eq!(same.local_port, free);
    // Asked again, with or without the wish: the forward that is there.
    let again = sandbox
        .backend
        .environment_port(&conn_id, request(free, None))
        .await
        .unwrap();
    assert_eq!(again.forward_id, same.forward_id);
    assert_eq!(again.local_port, free);

    // A number something listens on already: any free one will do.
    let taken = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let taken_port = taken.local_addr().unwrap().port();
    let other = sandbox
        .backend
        .environment_port(&conn_id, request(taken_port, Some(true)))
        .await
        .unwrap();
    assert_ne!(other.local_port, taken_port);
    assert_ne!(other.forward_id, same.forward_id);

    // Without the wish the number is whatever is free, as it always was.
    let plain_target = {
        let probe = TcpListener::bind("127.0.0.1:0").await.unwrap();
        probe.local_addr().unwrap().port()
    };
    let plain = sandbox
        .backend
        .environment_port(&conn_id, request(plain_target, None))
        .await
        .unwrap();
    assert_ne!(plain.local_port, 0);

    // A privileged number is never asked for here.
    let low = sandbox
        .backend
        .environment_port(&conn_id, request(80, Some(true)))
        .await
        .unwrap();
    assert!(low.local_port >= 1024);
    dial.close();
    sandbox.stop().await;
}
