//! The Rex server of a WSL distribution: its sessions through the routes and the terminal
//! socket (the Rex half of `/api/environments/wsl/:distribution` and of
//! `server/src/ws/kept-terminal.ts` for a profile that enters a distribution).
//!
//! WSL is the lab of `wsl.rs`: a backend told that it runs on Windows, with a program in the
//! place of `wsl.exe` that runs here what it is asked to run in a distribution. What it runs
//! finds a home of the test's own, with the fixture `fake-rex.sh` as the only `rex`, which
//! names the socket of a `FakeRex`. The relay to that socket is whatever this computer has
//! of socat, python3 and perl, as it would be in a distribution. No test here can run the
//! `rex` installed on the machine.

#![cfg(unix)]

use std::path::Path;

use muxus_core::environments::{EnvironmentsResponse, HostEnvironment};
use muxus_core::protocol::{TerminalServerMessage, WslSessionInfo};
use muxus_core::rex::RexAction;
use muxus_rex::testing::FakeRex;
use muxus_session::environments::EnvironmentSource;
use serde_json::json;
use tempfile::TempDir;

use crate::support::output_until;
use crate::support::rex::eventually;
use crate::wsl::{Lab, closed, connect, opened, ready_wsl};

/// A computer whose distribution "Lab" has a Rex server in it.
struct Distribution {
    lab: Lab,
    rex: FakeRex,
    /// The home folder of the distribution's user.
    home: TempDir,
}

impl Distribution {
    async fn start() -> Self {
        let rex = FakeRex::start().await;
        let home = tempfile::tempdir().expect("a folder");
        let bin = home.path().join(".local").join("bin");
        std::fs::create_dir_all(&bin).expect("a folder");
        // A link to the fixture, not a copy: a file written a moment ago may still be open
        // for writing in a child some other test is starting, and running it then fails as
        // "text file busy".
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join("fake-rex.sh");
        std::os::unix::fs::symlink(fixture, bin.join("rex")).expect("a link");
        std::fs::write(home.path().join("rex-socket"), rex.socket_path()).expect("written");
        std::fs::write(home.path().join("rex-running"), "").expect("written");
        let lab = Lab::with(&format!(
            "HOME='{}'; PATH='{}':\"$PATH\"; export HOME PATH\nexec \"$@\"",
            home.path().display(),
            bin.display()
        ))
        .await;
        Self { lab, rex, home }
    }

    async fn stop(self) {
        self.lab.sandbox.stop().await;
        self.rex.stop().await;
        drop(self.home);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn leaves_a_stopped_distribution_stopped_for_a_list_of_its_rex_sessions() {
    let distribution = Distribution::start().await;
    let backend = &distribution.lab.sandbox.backend;
    for fresh in [false, true] {
        let error = backend
            .rex_sessions(EnvironmentSource::wsl("lab"), fresh)
            .await
            .expect_err("stopped");
        assert_eq!(
            (error.status, error.message.as_str()),
            (409, "“Lab” is not running.")
        );
    }
    let error = backend
        .rex_sessions(EnvironmentSource::wsl("Debian"), true)
        .await
        .expect_err("unknown");
    assert_eq!(error.status, 404);
    // Nothing was started, and its server was not asked.
    assert_eq!(distribution.lab.wsl.prepared(), 0);
    assert_eq!(distribution.rex.control_count(), 0);
    distribution.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn keeps_a_distribution_running_for_the_rex_sessions_in_it() {
    let distribution = Distribution::start().await;
    let (lab, rex) = (&distribution.lab, &distribution.rex);
    let backend = &lab.sandbox.backend;
    let source = EnvironmentSource::wsl("lab");

    // A person starts a session: the distribution is started for it, and kept running for
    // the session, which is to outlive Muxus.
    let made = backend
        .rex_action(
            source.clone(),
            RexAction::NewSession {
                name: Some("work".into()),
            },
        )
        .await
        .expect("asked");
    assert!(made.ok, "{}", made.output);
    let made = made.made.expect("a session");
    assert_eq!(made.session, rex.sessions()[0].id());
    assert_eq!(lab.wsl.prepared(), 1);
    assert_eq!(*lab.wsl.watched.lock().unwrap(), ["Lab"]);

    // What the lists read of it is counted, and shown with the distribution.
    let reading = backend
        .rex_sessions(source.clone(), true)
        .await
        .expect("read");
    let sessions = reading.environment.expect("a Rex server").sessions;
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].label, "work");
    assert_eq!(lab.listed().await[1].sessions, Some(1));

    // A tab on its terminal: reached through wsl.exe, by a relay to the server's socket.
    let block = rex.sessions()[0].blocks()[0].clone();
    let tab = backend.open_session(connect(
        json!({
            "kind": "local", "shell": lab.program, "args": ["-d", "Lab"],
            "environment": { "kind": "rex", "session": made.session, "block": block.id() },
        }),
        false,
    ));
    let told = opened(&tab).await;
    assert!(told.iter().any(|message| matches!(
        message,
        TerminalServerMessage::Status { message, .. } if message == "Attaching to the Rex terminal …"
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
        TerminalServerMessage::Ready { kept: Some(kept), .. }
            if kept.session == made.session && kept.block == block.id()
    )));
    assert_eq!(lab.wsl.prepared(), 2);
    tab.send_data(b"ls\r".to_vec());
    eventually("the input", || block.written().concat() == "ls\r").await;
    rex.output(&block, "ls\r\nfile.txt\r\n");
    output_until(&tab, "file.txt").await;
    // Closing the tab detaches: the terminal stays.
    closed(&tab).await;
    eventually("the tab's stream to end", || block.stream_count() == 0).await;
    assert_eq!(rex.sessions().len(), 1);

    // With its last session gone, nothing keeps it running for one.
    let ended = backend
        .rex_action(
            source.clone(),
            RexAction::EndSession {
                session: made.session.clone(),
            },
        )
        .await
        .expect("asked");
    assert!(ended.ok, "{}", ended.output);
    let reading = backend.rex_sessions(source, true).await.expect("read");
    assert!(
        reading
            .environment
            .is_none_or(|rex| rex.sessions.is_empty())
    );
    assert_eq!(lab.listed().await[1].sessions, None);
    distribution.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stays_connected_only_to_a_distribution_that_is_kept_running() {
    let distribution = Distribution::start().await;
    let (lab, rex) = (&distribution.lab, &distribution.rex);
    let backend = &lab.sandbox.backend;
    let source = EnvironmentSource::wsl("Lab");
    // It runs, and nothing of Muxus keeps it running: its server keeps no session.
    lab.wsl.runs(&["Lab"]);
    let reading = backend
        .rex_sessions(source.clone(), true)
        .await
        .expect("read");
    let found = reading.environment.expect("a Rex server");
    assert!(found.running);
    assert!(found.sessions.is_empty());
    assert_eq!(lab.listed().await[1].sessions, None);
    // No connection stays open to it: the connection would keep it running by itself.
    eventually("the connection to its server to go", || {
        rex.control_count() == 0
    })
    .await;
    // What it answered is good for a while: the lists that ask again and again do not
    // put off the moment WSL stops it.
    rex.clear_calls();
    backend
        .rex_sessions(source.clone(), false)
        .await
        .expect("read");
    assert!(rex.calls().is_empty(), "{:?}", rex.calls());

    // Rex is read with the other tools of the distribution, and a session found there is
    // word to the distribution's keeper.
    let block = rex.add_block("shell", "");
    rex.add_session("deploys", vec![vec![block]]);
    let found = backend
        .environments(source.clone(), false)
        .await
        .expect("read");
    let EnvironmentsResponse::Ok { environments, .. } = found else {
        panic!("not read: {found:?}");
    };
    let sessions = environments
        .iter()
        .find_map(|environment| match environment {
            HostEnvironment::Rex(rex) => Some(&rex.sessions),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no Rex among {environments:?}"));
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].label, "deploys");
    assert_eq!(lab.listed().await[1].sessions, Some(1));
    // Kept running for its session, it is read live from here on.
    assert_eq!(rex.control_count(), 1);
    backend.rex_sessions(source, false).await.expect("read");
    assert_eq!(rex.control_count(), 1);
    // Nothing of this started it.
    assert_eq!(lab.wsl.prepared(), 0);
    distribution.stop().await;
}
