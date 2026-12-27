//! Port of `tests/unit/server/rex-ssh.test.ts`: Rex over an SSH connection. The sshd is the
//! in-process server of `muxus_ssh::testing`, whose only way to a Rex server is what
//! `ssh -L local:/remote/socket` asks for: channels to Unix sockets on its side.
//!
//! Upstream drives the transport, the dial and the terminal by hand; here a tab and the
//! routes do, through `Backend::open_session` and `Backend::rex_sessions`, so the session's
//! own wiring is under test too. That takes a host whose `rex` says where its server
//! listens: the sshd answers the probe script itself and runs no program.

#![cfg(unix)]

use crate::support;

use std::sync::Arc;

use muxus_rex::testing::FakeRex;
use muxus_session::environments::EnvironmentSource;
use muxus_ssh::testing::server::{ServerSpec, TestServer, start as start_sshd};
use serde_json::{Value, json};
use support::rex::{Tab, assert_matches};
use support::{Sandbox, start};

const PASSWORD: &str = "pw";

/// What a host with nothing but Rex prints for a batch of probes: every tool is missing,
/// and its `rex` answers the status command with `status`. Anything that is no batch of
/// probes is a command the host does not have.
fn answer_probes(command: &str, script: &[u8], status: &str) -> Option<(String, u32)> {
    if command != "sh -s" {
        return None;
    }
    let mut printed = String::new();
    for line in String::from_utf8_lossy(script).lines() {
        let mut words = line.split(' ');
        if words.next() != Some("muxus_probe") {
            continue;
        }
        let id = words.next()?;
        printed.push_str(&format!("\n@@muxus-env:{id}\n"));
        if words.next() == Some("rex") && line.contains(" server status") {
            printed.push_str(&format!("{status}\n@@muxus-env-exit:0\n"));
        } else {
            printed.push_str("\n@@muxus-env-missing\n");
        }
    }
    Some((printed, 0))
}

/// An sshd stand-in for a host whose Rex server listens on `socket`. `allowed` plays
/// AllowStreamLocalForwarding.
async fn sshd(socket: &str, allowed: bool) -> TestServer {
    let mut spec = ServerSpec::new()
        .password(PASSWORD)
        .methods(&[russh::MethodKind::Password]);
    spec.refuse_direct_streamlocal = !allowed;
    let status = json!({ "endpoint": format!("unix://{socket}"), "rex_version": "1.0.2" });
    let status = status.to_string();
    spec.exec_handler = Some(Arc::new(move |command, script| {
        answer_probes(command, script, &status)
    }));
    start_sshd(spec).await
}

/// A backend whose ssh_config names `server` as `lab`.
async fn lab(server: &TestServer) -> Sandbox {
    let sandbox = start().await;
    let port = format!("  Port {}", server.port());
    sandbox.write_ssh_config(&["Host lab", "  HostName 127.0.0.1", "  User alice", &port]);
    sandbox
}

/// The sockets the sshd was asked to open channels to, in order.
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

/// A connection to `lab` with no terminal on it, and its id.
async fn connect(sandbox: &Sandbox) -> (Tab, String) {
    let mut link = Tab::dial(
        &sandbox.backend,
        json!({ "kind": "ssh", "target": "lab" }),
        PASSWORD,
    );
    let conn_id = link.conn_id().await;
    (link, conn_id)
}

#[tokio::test]
async fn attaches_to_a_terminal_through_channels_to_the_servers_socket() {
    let rex = FakeRex::start().await;
    let block = rex.add_block("shell", "alice@box:~$ ");
    let session = rex.add_session("work", vec![vec![block.clone()]]);
    let sshd = sshd(rex.socket_path(), true).await;
    let sandbox = lab(&sshd).await;

    let mut tab = Tab::open(
        &sandbox.backend,
        json!({
            "kind": "ssh",
            "target": "lab",
            "environment": { "kind": "rex", "session": session.id(), "block": block.id() },
        }),
        (100, 30),
        json!({}),
    );
    tab.password = PASSWORD.into();
    let ready = tab.message("ready").await;
    assert_matches(
        &ready,
        json!({ "kept": { "session": session.id(), "block": block.id() } }),
    );
    let screen = "\u{1b}calice@box:~$ ";
    tab.wait("the screen", |tab| tab.output.len() >= screen.len())
        .await;
    assert_eq!(tab.text(), screen);
    assert_eq!(block.size(), (100, 30));
    // One channel for requests and one for the terminal's output.
    assert_eq!(asked(&sshd), [rex.socket_path(), rex.socket_path()]);

    tab.handle.send_data(b"uname\r".to_vec());
    tab.wait("the input", |_| block.written().concat() == "uname\r")
        .await;
    // Enough output to need more than one SSH window.
    let flood = "x".repeat(3 * 1024 * 1024);
    rex.output(&block, &flood);
    tab.wait("the flood", |tab| {
        tab.output.len() >= screen.len() + flood.len()
    })
    .await;
    assert_eq!(tab.output.len(), screen.len() + flood.len());
    assert!(tab.output[screen.len()..].iter().all(|byte| *byte == b'x'));

    sshd.disconnect_all().await;
    assert_matches(&tab.exit().await, json!({ "reason": "disconnected" }));
    sandbox.stop().await;
    rex.stop().await;
}

#[tokio::test]
async fn reads_a_hosts_sessions_and_says_why_when_the_ssh_server_forbids_the_way_there() {
    let rex = FakeRex::start().await;
    rex.add_session("work", vec![vec![rex.add_block("shell", "")]]);
    let read = async |sandbox: &Sandbox, conn_id: &str| -> Value {
        let reading = sandbox
            .backend
            .rex_sessions(EnvironmentSource::ssh(conn_id), false)
            .await
            .expect("a reading");
        serde_json::to_value(reading).unwrap()
    };

    let open_sshd = sshd(rex.socket_path(), true).await;
    let open = lab(&open_sshd).await;
    let (_open_link, open_id) = connect(&open).await;
    let reading = read(&open, &open_id).await;
    let labels: Vec<&str> = reading["environment"]["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|session| session["label"].as_str())
        .collect();
    assert_eq!(labels, ["work"], "{reading:#}");

    let shut_sshd = sshd(rex.socket_path(), false).await;
    let shut = lab(&shut_sshd).await;
    let (_shut_link, shut_id) = connect(&shut).await;
    let refused = read(&shut, &shut_id).await;
    assert_matches(
        &refused["environment"],
        json!({ "running": true, "sessions": [] }),
    );
    // Said in terms of what to change on the host, not as a channel number.
    let problem = refused["problem"].as_str().unwrap_or_default();
    assert!(
        problem.contains(&format!(
            "did not open a connection to the Rex socket {}",
            rex.socket_path()
        )),
        "{problem}"
    );
    assert!(problem.contains("AllowStreamLocalForwarding"), "{problem}");

    open.stop().await;
    shut.stop().await;
    rex.stop().await;
}

/// Not a case of upstream's file: the discovery route of a connected host, which reads Rex
/// with the same batch that asks for the host's other tools.
#[tokio::test]
async fn lists_a_connected_hosts_rex_among_what_the_host_runs() {
    let rex = FakeRex::start().await;
    rex.add_session("work", vec![vec![rex.add_block("shell", "")]]);
    let discover = async |sandbox: &Sandbox, conn_id: &str| -> Value {
        let found = sandbox
            .backend
            .environments(EnvironmentSource::ssh(conn_id), false)
            .await
            .expect("a discovery");
        serde_json::to_value(found).unwrap()
    };

    let open_sshd = sshd(rex.socket_path(), true).await;
    let open = lab(&open_sshd).await;
    let (_open_link, open_id) = connect(&open).await;
    let found = discover(&open, &open_id).await;
    assert_matches(
        &found,
        json!({
            "status": "ok",
            "environments": [{
                "kind": "rex",
                "version": "1.0.2",
                "running": true,
                "sessions": [{ "label": "work" }],
            }],
            "problems": [],
        }),
    );
    // Reading the sessions alone afterwards asks the host nothing: the discovery's answer
    // is remembered, and the connection to the server is kept.
    let execs = open_sshd.log.lock().unwrap().execs.len();
    let alone = open
        .backend
        .rex_sessions(EnvironmentSource::ssh(&open_id), false)
        .await
        .expect("a reading");
    assert_eq!(alone.environment.map(|rex| rex.sessions.len()), Some(1));
    assert_eq!(open_sshd.log.lock().unwrap().execs.len(), execs);
    assert_eq!(asked(&open_sshd).len(), 1);

    let shut_sshd = sshd(rex.socket_path(), false).await;
    let shut = lab(&shut_sshd).await;
    let (_shut_link, shut_id) = connect(&shut).await;
    let found = discover(&shut, &shut_id).await;
    assert_matches(
        &found["environments"],
        json!([{ "kind": "rex", "running": true, "sessions": [] }]),
    );
    assert_eq!(found["problems"][0]["provider"], "rex", "{found:#}");

    open.stop().await;
    shut.stop().await;
    rex.stop().await;
}
