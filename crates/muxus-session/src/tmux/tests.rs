//! The wiring itself, against the fake tmux of `muxus-tmux` and against a shell of this
//! computer. A real tmux is in `tests/it/tmux.rs`.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use muxus_core::stream::{BreakOutcome, TerminalSize, TransportEvent, TransportInput};
use muxus_tmux::testing::{FakePane, FakeTmux};
use muxus_tmux::{TmuxAttachError, TmuxGoneWhat, TmuxHost, TmuxTerminalNotice};

use super::*;
use crate::environments::probe::{ProbeFuture, ProbeResults};

const STAMP: &str = "1796800000";

fn host(tmux: &FakeTmux) -> TmuxHost {
    TmuxHost {
        key: "conn-1".to_owned(),
        run: tmux.run(),
        open: Some(tmux.open()),
    }
}

fn pane_of(session: &str, block: &str) -> TmuxTarget {
    TmuxTarget {
        session: Some(format!("{STAMP}{session}")),
        block: Some(format!("{STAMP}{block}")),
        ..TmuxTarget::default()
    }
}

async fn eventually(what: &str, mut holds: impl FnMut() -> bool) {
    for _ in 0..600 {
        if holds() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("never happened: {what}");
}

async fn data(channels: &muxus_core::stream::TransportChannels) -> String {
    match channels.events.recv().await.expect("an event") {
        TransportEvent::Data(data) => String::from_utf8_lossy(&data).into_owned(),
        other => panic!("not output: {other:?}"),
    }
}

#[test]
fn a_tab_s_profile_names_its_pane_as_the_typescript_build_writes_it() {
    use muxus_core::environments::EnvironmentTarget;

    let written = serde_json::json!({
        "kind": "tmux", "session": "1796800000$3", "block": "1796800000%7", "name": "deploys",
    });
    let environment: EnvironmentTarget = serde_json::from_value(written.clone()).unwrap();
    let target = TmuxTarget::of(Some(&environment)).expect("a pane of tmux");
    assert_eq!(
        target,
        TmuxTarget {
            name: Some("deploys".to_owned()),
            ..pane_of("$3", "%7")
        }
    );
    assert_eq!(serde_json::to_value(target.environment()).unwrap(), written);

    // A new terminal that tmux keeps says so; nothing else does.
    let new = TmuxTarget {
        start_new: true,
        ..TmuxTarget::default()
    };
    assert_eq!(
        serde_json::to_value(new.environment()).unwrap(),
        serde_json::json!({ "kind": "tmux", "startNew": true })
    );
    let asked: EnvironmentTarget =
        serde_json::from_value(serde_json::json!({ "kind": "tmux", "startNew": true })).unwrap();
    assert_eq!(TmuxTarget::of(Some(&asked)), Some(new));

    // A shell, a container or a Rex terminal is not tmux's.
    let rex: EnvironmentTarget =
        serde_json::from_value(serde_json::json!({ "kind": "rex", "name": "deploys" })).unwrap();
    assert_eq!(TmuxTarget::of(Some(&rex)), None);
    assert_eq!(TmuxTarget::of(None), None);
}

#[test]
fn a_tab_asks_for_what_its_connect_names() {
    let shown = TmuxTarget {
        session: Some("1796800000$1".to_owned()),
        name: Some("work".to_owned()),
        block: Some("1796800000%4".to_owned()),
        start_new: true,
    };
    let wanted = shown.wanted(false, 90, 25);
    assert_eq!(wanted.session_id.as_deref(), Some("1796800000$1"));
    assert_eq!(wanted.session_name.as_deref(), Some("work"));
    assert_eq!(wanted.block_id.as_deref(), Some("1796800000%4"));
    assert_eq!((wanted.cols, wanted.rows, wanted.create), (90, 25, true));
    // It names a session: there is none to start.
    assert_eq!(wanted.start_key, None);

    // A session of its own: one key for every try of this tab, another for the next tab.
    let own = TmuxTarget {
        name: Some("deploys".to_owned()),
        start_new: true,
        ..TmuxTarget::default()
    };
    let first = own.wanted(false, 80, 24).start_key.expect("a key");
    let second = own.wanted(false, 80, 24).start_key.expect("a key");
    assert!(!first.is_empty() && first != second);
    // A tab nobody asked for just now starts nothing.
    assert!(!TmuxTarget::default().wanted(true, 80, 24).create);
    assert_eq!(TmuxTarget::default().wanted(false, 80, 24).start_key, None);
}

#[tokio::test(start_paused = true)]
async fn runs_tmux_s_commands_with_the_runner_of_the_host_s_other_tools() {
    let asked: Arc<Mutex<Vec<Probe>>> = Arc::default();
    let heard = asked.clone();
    let runner: ProbeRunner = Arc::new(move |probes: Vec<Probe>| -> ProbeFuture {
        heard.lock().expect("asked").extend(probes);
        Box::pin(async {
            let mut results = ProbeResults::new();
            results.insert("one".to_owned(), ProbeResult::ran("out", 3, "err"));
            results.insert("two".to_owned(), ProbeResult::Missing);
            Ok(results)
        })
    });
    let run = tmux_probe_run(runner);
    let results = run(vec![muxus_tmux::Probe::new("one", &["tmux", "-V"])])
        .await
        .expect("ran");
    assert_eq!(
        *asked.lock().expect("asked"),
        vec![Probe::new("one", &["tmux", "-V"])]
    );
    assert_eq!(
        results.get("one"),
        Some(&muxus_tmux::ProbeResult::ran("out", 3, "err"))
    );
    assert_eq!(results.get("two"), Some(&muxus_tmux::ProbeResult::Missing));
}

#[test]
fn reads_tmux_out_of_a_host_s_discovery() {
    let ids: Vec<String> = discovery_probes()
        .into_iter()
        .map(|probe| probe.id)
        .collect();
    assert_eq!(ids, ["tmux-version", "tmux-list"]);

    // No tmux on the host: nothing to list, and nothing wrong.
    assert_eq!(discovered(&ProbeResults::new()), Default::default());
    let mut results = ProbeResults::new();
    results.insert(
        "tmux-version".to_owned(),
        ProbeResult::ran("tmux 3.4", 0, ""),
    );
    results.insert(
        "tmux-list".to_owned(),
        ProbeResult::ran("", 1, "no server running on /tmp/tmux-1000/default"),
    );
    let found = discovered(&results);
    let environment = found.environment.expect("a tmux");
    assert_eq!(environment.version.as_deref(), Some("3.4"));
    assert!(environment.sessions.is_empty());
    assert_eq!(found.problem, None);

    results.insert(
        "tmux-list".to_owned(),
        ProbeResult::ran("", 1, "permission denied"),
    );
    let unread = discovered(&results);
    assert!(
        unread
            .problem
            .expect("a problem")
            .contains("permission denied")
    );
}

#[tokio::test(start_paused = true)]
async fn a_pane_is_a_terminal_transport() {
    let tmux = FakeTmux::new();
    tmux.add_session(
        "work",
        vec![
            vec![FakePane::new().screen(&["$ "]).cursor(2, 0)],
            vec![FakePane::new()],
        ],
    );
    let sessions = TmuxSessions::new();
    let attachment = sessions
        .attach(&host(&tmux), &pane_of("$0", "%0").wanted(false, 90, 25))
        .await
        .expect("attached");
    assert_eq!(attachment.session(), "1796800000$0");
    assert_eq!(attachment.block(), "1796800000%0");
    assert_eq!(attachment.name().as_deref(), Some("work"));

    let told: Arc<Mutex<Vec<TmuxTerminalNotice>>> = Arc::default();
    let heard = told.clone();
    let channels = attachment.transport(8, move |notice| {
        heard.lock().expect("told").push(notice);
    });
    assert!(channels.feedback.tracks_written_input());
    assert!(channels.feedback.reports_breaks());
    // The screen as it is, and before it the size it is drawn at.
    let screen = data(&channels).await;
    assert!(
        screen.starts_with("\x1bc") && screen.contains("$ "),
        "{screen:?}"
    );
    assert!(
        told.lock()
            .expect("told")
            .contains(&TmuxTerminalNotice::Size { cols: 90, rows: 25 })
    );

    // Typed input reaches the pane, and a paste can wait for it.
    let typed = TransportInput::Data(b"ls\r".to_vec());
    channels.input.send(typed).await.expect("sent");
    channels.feedback.until_written(1).await;
    assert_eq!(
        tmux.with(|state| state.keys.clone()),
        vec![("%0".to_owned(), b"ls\r".to_vec())]
    );

    let size = TerminalSize {
        cols: 100,
        rows: 30,
        ..TerminalSize::default()
    };
    channels
        .input
        .send(TransportInput::Resize(size))
        .await
        .expect("sent");
    eventually("the pane's new size", || {
        told.lock()
            .expect("told")
            .contains(&TmuxTerminalNotice::Size {
                cols: 100,
                rows: 30,
            })
    })
    .await;

    channels
        .input
        .send(TransportInput::Break { duration_ms: 250 })
        .await
        .expect("sent");
    assert_eq!(
        channels.feedback.break_outcome().await,
        Some(BreakOutcome::Failed(
            "BREAK is not available in a tmux pane.".to_owned()
        ))
    );

    tmux.client().output("%0", "hello\r\n");
    assert_eq!(data(&channels).await, "hello\r\n");

    // The pane's program ended: the tab is over, and nothing went wrong.
    tmux.close_pane("%0");
    assert_eq!(
        channels.events.recv().await.expect("an end"),
        TransportEvent::Exit {
            code: None,
            signal: None
        }
    );
    assert_eq!(attachment.ending(), Some(TerminalEnding::completed()));
    eventually("the feedback to close", || channels.feedback.is_closed()).await;
}

#[tokio::test(start_paused = true)]
async fn a_lost_connection_ends_the_transport_with_its_reason() {
    let tmux = FakeTmux::new();
    tmux.add_plain_session("work");
    let sessions = TmuxSessions::new();
    let wanted = TmuxTarget::default().wanted(false, 80, 24);
    let attachment = sessions
        .attach(&host(&tmux), &wanted)
        .await
        .expect("attached");
    let channels = attachment.transport(8, |_| {});
    data(&channels).await;
    attachment.lost(None);
    assert_eq!(
        channels.events.recv().await.expect("an end"),
        TransportEvent::Error(TRANSPORT_LOST.to_owned())
    );
    let ending = attachment.ending().expect("an ending");
    assert_eq!(ending.reason, EndingReason::Disconnected);
    assert_eq!(ending.message.as_deref(), Some(TRANSPORT_LOST));

    // The tab closing its side detaches the client; the session runs on.
    let again = sessions
        .attach(&host(&tmux), &wanted)
        .await
        .expect("attached");
    let channels = again.transport(8, |_| {});
    data(&channels).await;
    channels
        .input
        .send(TransportInput::Close)
        .await
        .expect("sent");
    assert_eq!(
        channels.events.recv().await.expect("an end"),
        TransportEvent::Exit {
            code: None,
            signal: None
        }
    );
    eventually("the client to detach", || tmux.clients().is_empty()).await;
    assert_eq!(tmux.with(|state| state.sessions.len()), 1);
}

#[tokio::test(start_paused = true)]
async fn holds_the_client_back_while_the_window_is_behind() {
    let tmux = FakeTmux::new();
    tmux.add_plain_session("work");
    let sessions = TmuxSessions::new();
    let attachment = sessions
        .attach(&host(&tmux), &TmuxTarget::default().wanted(false, 80, 24))
        .await
        .expect("attached");
    // Room for one piece of output: the screen fills it.
    let channels = attachment.transport(1, |_| {});
    for line in 0..40 {
        tmux.client().output("%0", format!("line-{line}\r\n"));
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    // Nothing is lost and nothing is out of order once the window reads again.
    let mut text = String::new();
    while !text.contains("line-39\r\n") {
        text.push_str(&data(&channels).await);
    }
    let lines: Vec<String> = (0..40).map(|line| format!("line-{line}\r\n")).collect();
    assert!(text.ends_with(&lines.concat()), "{text:?}");
}

#[tokio::test(start_paused = true)]
async fn a_host_without_a_stream_is_listed_and_never_attached() {
    let tmux = FakeTmux::new();
    tmux.add_plain_session("work");
    let sessions = TmuxSessions::new();
    let listed = TmuxHost {
        key: "conn-2".to_owned(),
        run: tmux.run(),
        open: None,
    };
    let reading = sessions.read(&listed, true).await;
    assert_eq!(reading.environment.expect("a tmux").sessions.len(), 1);
    let refused = sessions
        .attach(&listed, &TmuxTarget::default().wanted(false, 80, 24))
        .await
        .expect_err("no stream");
    let TmuxAttachError::Tmux(error) = refused else {
        panic!("not tmux's: {refused}");
    };
    assert_eq!(error.code, TmuxErrorCode::NotSupported);
    assert!(
        error.message.contains("system OpenSSH"),
        "{}",
        error.message
    );

    // And a tab that came back to a session that ended is told so, not failed.
    let gone = sessions
        .attach(
            &host(&tmux),
            &TmuxTarget {
                session: Some("1796700000$4".to_owned()),
                name: Some("old".to_owned()),
                ..TmuxTarget::default()
            }
            .wanted(true, 80, 24),
        )
        .await
        .expect_err("gone");
    let TmuxAttachError::Gone(gone) = gone else {
        panic!("not gone: {gone}");
    };
    assert_eq!(gone.what, TmuxGoneWhat::Session);
    assert!(
        gone.message.contains("session old has ended"),
        "{}",
        gone.message
    );
}

/// A program that speaks enough of tmux's control mode to be attached to: it greets, and
/// answers every line with the line. An empty line detaches it.
#[cfg(unix)]
const FAKE_CLIENT: &str = r#"#!/bin/sh
printf '%%begin 1 1 0\n%%end 1 1 0\n'
count=1
while IFS= read -r line; do
  [ -z "$line" ] && break
  count=$((count + 1))
  printf '%%begin 1 %s 1\n%s\n%%end 1 %s 1\n' "$count" "$line" "$count"
done
printf '%%exit\n'
"#;

#[cfg(unix)]
#[tokio::test]
async fn starts_a_client_behind_a_shell_of_this_computer() {
    use std::os::unix::fs::PermissionsExt;

    use muxus_tmux::{TmuxControl, TmuxControlHandlers};

    struct Heard(Mutex<Vec<String>>);
    impl TmuxControlHandlers for Heard {
        fn output(&self, _pane: &str, _data: Vec<u8>) {}
        fn notification(&self, _name: &str, _rest: &str) {}
        fn closed(&self, exited: bool, _reason: Option<&str>) {
            self.0
                .lock()
                .expect("heard")
                .push(format!("closed {exited}"));
        }
    }

    let dir = tempfile::tempdir().expect("a folder");
    let program = dir.path().join("tmux");
    std::fs::write(&program, FAKE_CLIENT).expect("written");
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).expect("made");
    let path = format!(
        "{}:{}",
        dir.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let env = HashMap::from([
        ("PATH".to_owned(), path),
        // A pane's own surroundings are not the client's.
        ("TMUX".to_owned(), "/tmp/elsewhere,1,0".to_owned()),
    ]);

    let open = local_tmux_open(Some(env));
    let argv = ["tmux", "-u", "-C", "attach-session", "-t", "$0"].map(str::to_owned);
    let stream = match open(argv.to_vec()).await {
        Ok(stream) => stream,
        Err(_) => panic!("the client did not start"),
    };
    let heard = Arc::new(Heard(Mutex::default()));
    let control = TmuxControl::new(stream, heard.clone());
    control.ready().await.expect("attached");
    assert_eq!(
        control
            .command("display-message -p hello".to_owned())
            .await
            .expect("answered"),
        ["display-message -p hello"]
    );
    control.close();
    assert_eq!(*heard.0.lock().expect("heard"), ["closed false"]);

    // A program that is not there says so in tmux's place.
    let missing = process_tmux_open(dir.path().join("no-such-program"), Vec::new(), None);
    let Err(muxus_tmux::OpenFailure::Tmux(error)) = missing(argv.to_vec()).await else {
        panic!("started");
    };
    assert_eq!(error.code, TmuxErrorCode::Connection);
    assert!(
        error.message.starts_with("Could not start tmux: "),
        "{}",
        error.message
    );
}
