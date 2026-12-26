//! The route half of `tests/unit/server/environments.test.ts` (`environment routes`): every
//! route is a `Backend` method; the HTTP status of a failure is on `ApiError`.

use crate::support;

use muxus_core::environments::{
    ContainerAction, ContainerRuntime, EnvironmentAction, EnvironmentPortRequest,
};
use muxus_session::environments::EnvironmentSource;
use support::start;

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

/// `samePort`: a port asked for under its own number gets that number here while nothing
/// listens on it, and any free one when something does.
#[cfg(unix)]
#[tokio::test]
async fn opens_a_port_under_its_own_number_when_that_is_asked_for_and_free() {
    use muxus_ssh::testing::server::{ServerSpec, start as start_sshd};
    use support::rex::Tab;

    let sshd = start_sshd(
        ServerSpec::new()
            .password("pw")
            .methods(&[russh::MethodKind::Password]),
    )
    .await;
    let sandbox = start().await;
    let port = format!("  Port {}", sshd.port());
    sandbox.write_ssh_config(&["Host lab", "  HostName 127.0.0.1", "  User alice", &port]);
    let mut link = Tab::dial(
        &sandbox.backend,
        serde_json::json!({ "kind": "ssh", "target": "lab" }),
        "pw",
    );
    let conn_id = link.conn_id().await;
    let ask = |port: u16| EnvironmentPortRequest {
        host: "127.0.0.1".into(),
        port,
        same_port: Some(true),
    };

    // A number nothing listens on here.
    let free = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let same = sandbox
        .backend
        .environment_port(&conn_id, ask(free))
        .await
        .unwrap();
    assert_eq!(same.local_port, free);

    // A number something else listens on: any free one will do.
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let busy = taken.local_addr().unwrap().port();
    let other = sandbox
        .backend
        .environment_port(&conn_id, ask(busy))
        .await
        .unwrap();
    assert_ne!(other.local_port, busy);
    assert_ne!(other.forward_id, same.forward_id);
}
