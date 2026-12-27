//! Port of `tests/unit/server/rex-hosts.test.ts`: what a host's `rex` says of its server, a
//! server that runs, and the servers of the hosts Muxus is connected to.
//!
//! Upstream compares what it reads with object literals; here the same literals are JSON, and
//! what was read is compared as the JSON it is sent to a window as. A Rex environment has no
//! `kind` here: the enum of a host's environments adds it.
//!
//! Three groups of upstream's cases are not here because what they test is not in this
//! crate: the two that run a host's discovery, the one of `sshRexDial`, and those that go
//! through the routes and the terminal socket of a running app.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use muxus_core::rex::{
    KeptActionResponse, KeptMade, RexAction, RexEnvironment, RexReadingResponse, RexSession,
    RexSplitSide,
};
use serde_json::{Value, json};

use super::{answered, client, eventually};
use crate::control::RexControl;
use crate::hosts::{RexDialOptions, RexHost, RexHosts};
use crate::protocol::{RexDial, RexError, RexView};
use crate::server::{
    REX_STATUS_COMMAND, RexCommand, RexCommandResult, RexObservers, RexRunner, RexServerStatus,
    TerminalDetails, most_urgent_status, parse_rex_status, read_rex_sessions, run_rex_action,
    session_from_view,
};
use crate::testing::{FakeRex, FakeSession};

const TERMINAL: &str = "com.superlogical.terminal";

/// How a command on a host ended, with the reason picked out of what it printed the way
/// whoever runs it does (`probeFailure`): its last line, without a leading `error:`.
fn ran(stdout: &str, exit_code: i32, stderr: &str) -> RexCommandResult {
    let failure = (exit_code != 0).then(|| {
        let said = if stderr.is_empty() { stdout } else { stderr };
        match said.lines().map(str::trim).rfind(|line| !line.is_empty()) {
            Some(line) => match line.get(..6) {
                Some(start) if start.eq_ignore_ascii_case("error:") => {
                    line[6..].trim_start().to_string()
                }
                _ => line.to_string(),
            },
            None => format!("exit code {exit_code}"),
        }
    });
    RexCommandResult::Ran {
        exit_code,
        stdout: stdout.to_string(),
        stderr: stderr.to_string(),
        failure,
    }
}

/// What `rex server status` prints for a server that listens on `socket`.
fn status_of(socket: &str) -> RexCommandResult {
    ran(
        &json!({
            "endpoint": format!("unix://{socket}"),
            "rex_version": "1.0.2-preview.2",
            "session_count": 1,
        })
        .to_string(),
        0,
        "",
    )
}

fn not_running() -> RexCommandResult {
    ran(
        "",
        1,
        "Error: rex server is not running\nconnecting to Rex server unix:///run/rex.sock: no such file",
    )
}

/// What a window is sent of something read.
fn sent(value: &impl serde::Serialize) -> Value {
    serde_json::to_value(value).expect("it is sent as JSON")
}

fn view(value: Value) -> RexView {
    serde_json::from_value(value).expect("a view as the server sends it")
}

fn labels(sessions: &[RexSession]) -> Vec<&str> {
    sessions
        .iter()
        .map(|session| session.label.as_str())
        .collect()
}

fn server_labels(rex: &FakeRex) -> Vec<String> {
    rex.sessions().iter().map(FakeSession::label).collect()
}

mod parse_rex_status {
    use super::*;

    #[test]
    fn knows_a_host_without_rex() {
        let absent = RexServerStatus {
            installed: false,
            running: false,
            ..RexServerStatus::default()
        };
        assert_eq!(parse_rex_status(None), absent);
        assert_eq!(parse_rex_status(Some(&RexCommandResult::Missing)), absent);
    }

    #[test]
    fn reads_where_a_running_server_listens() {
        assert_eq!(
            parse_rex_status(Some(&status_of(
                "/home/alice/.local/state/rex/run/server.sock"
            ))),
            RexServerStatus {
                installed: true,
                running: true,
                socket: Some("/home/alice/.local/state/rex/run/server.sock".into()),
                version: Some("1.0.2-preview.2".into()),
                problem: None,
            }
        );
    }

    #[test]
    fn unescapes_a_socket_path_rex_writes_as_a_url() {
        // The macOS app's server listens under ~/Library/Application Support.
        let status = parse_rex_status(Some(&ran(
            &json!({
                "endpoint": "unix:///Users/alice/Library/Application%20Support/rex/server.sock",
                "rex_version": "1.0.1",
            })
            .to_string(),
            0,
            "",
        )));
        assert_eq!(
            status.socket.as_deref(),
            Some("/Users/alice/Library/Application Support/rex/server.sock")
        );
        assert_eq!(status.problem, None);
    }

    #[test]
    fn tells_a_server_that_is_not_running_from_rex_failing() {
        assert_eq!(
            parse_rex_status(Some(&not_running())),
            RexServerStatus {
                installed: true,
                running: false,
                ..RexServerStatus::default()
            }
        );
        let failing = parse_rex_status(Some(&ran("", 2, "rex: permission denied")));
        assert!(failing.installed);
        assert!(!failing.running);
        assert_eq!(failing.problem.as_deref(), Some("rex: permission denied"));
    }

    #[test]
    fn says_so_when_the_server_listens_where_muxus_cannot_reach_it() {
        let status = parse_rex_status(Some(&ran(
            &json!({ "endpoint": "https://box.tailnet.ts.net", "rex_version": "1.0.2" })
                .to_string(),
            0,
            "",
        )));
        assert!(status.installed);
        assert!(status.running);
        assert_eq!(status.version.as_deref(), Some("1.0.2"));
        assert_eq!(status.socket, None);
        assert!(
            status
                .problem
                .as_deref()
                .is_some_and(|problem| problem.contains("https://box.tailnet.ts.net")),
            "{status:?}"
        );
    }

    #[test]
    fn does_not_trust_an_answer_that_is_not_json() {
        let status = parse_rex_status(Some(&ran("Rex server running", 0, "")));
        assert!(status.installed);
        assert!(!status.running);
        assert!(
            status
                .problem
                .as_deref()
                .is_some_and(|problem| !problem.is_empty())
        );
    }

    #[test]
    fn asks_without_starting_a_server() {
        assert_eq!(
            REX_STATUS_COMMAND.argv,
            [
                "rex",
                "--autostart=false",
                "--color",
                "never",
                "server",
                "status",
                "--json"
            ]
        );
    }
}

mod most_urgent_status {
    use super::*;

    fn urgent(records: Value) -> Value {
        let records = records.as_array().expect("a list of reports").clone();
        most_urgent_status(Some(&records)).map_or(Value::Null, |status| sent(&status))
    }

    #[test]
    fn picks_the_report_that_needs_the_user_most() {
        assert_eq!(
            urgent(json!([
                { "state": "working", "app": "make", "progress": 40 },
                {
                    "state": "blocked",
                    "app": "terraform",
                    "effective_app": "tofu",
                    "msg": " Apply 3 to add? ",
                    "title": "plan",
                },
                { "state": "done", "app": "tests" },
            ])),
            json!({ "state": "blocked", "app": "tofu", "title": "plan", "message": "Apply 3 to add?" })
        );
        assert_eq!(
            urgent(json!([{ "state": "idle" }, { "state": "error", "app": "cargo" }])),
            json!({ "state": "error", "app": "cargo" })
        );
        assert_eq!(
            urgent(json!([{ "state": "working", "progress": 12.5 }])),
            json!({ "state": "working", "progress": 12.5 })
        );
    }

    #[test]
    fn keeps_a_state_it_does_not_know_behind_those_it_does() {
        assert_eq!(
            urgent(json!([{ "state": "napping" }, { "state": "idle" }])),
            json!({ "state": "idle" })
        );
        assert_eq!(
            urgent(json!([{ "state": "napping" }])),
            json!({ "state": "napping" })
        );
    }

    #[test]
    fn has_nothing_to_say_without_a_report() {
        assert_eq!(most_urgent_status(None), None);
        assert_eq!(most_urgent_status(Some(&[])), None);
        assert_eq!(
            urgent(json!([{ "app": "x" }, { "state": 7 }, { "state": "  " }])),
            Value::Null
        );
    }
}

mod session_from_view {
    use super::*;

    fn whole() -> RexView {
        view(json!({
            "session_id": "session:1",
            "label": "work",
            "active_window_id": "window:1",
            "windows": [
                {
                    "window_id": "window:1",
                    "label": "main",
                    "focused_block_id": "block:b",
                    "layers": [
                        {
                            "kind": "tiled",
                            "layout": {
                                "split": {
                                    "direction": "horizontal",
                                    "ratio": 0.3,
                                    "before": { "block_id": "block:a" },
                                    "after": {
                                        "split": {
                                            "direction": "vertical",
                                            "ratio": 7,
                                            "before": { "block_id": "block:b" },
                                            "after": { "block_id": "block:web" },
                                        },
                                    },
                                },
                            },
                            "blocks": [
                                { "block_id": "block:a", "label": "shell", "creator_name": TERMINAL },
                                { "block_id": "block:b", "label": "logs", "creator_name": TERMINAL },
                                { "block_id": "block:web", "label": "browser", "creator_name": "com.example.browser" },
                            ],
                        },
                        {
                            "kind": "floating",
                            "blocks": [{ "block_id": "block:f", "label": "scratch", "creator_name": TERMINAL }],
                        },
                    ],
                },
                { "window_id": "window:2", "layers": [] },
            ],
        }))
    }

    #[test]
    fn lists_terminals_only_with_the_layout_the_window_gives_them() {
        let details = HashMap::from([(
            "block:a".to_string(),
            TerminalDetails {
                title: Some("vim".into()),
                process: Some("vim".into()),
                cwd: Some("/src".into()),
                ..TerminalDetails::default()
            },
        )]);
        let session = session_from_view(&whole(), &details);
        assert_eq!(
            sent(&session),
            json!({
                "id": "session:1",
                "label": "work",
                "activeWindow": "window:1",
                "windows": [
                    {
                        "id": "window:1",
                        "label": "main",
                        "named": true,
                        "focused": "block:b",
                        "terminals": [
                            { "id": "block:a", "label": "shell", "title": "vim", "process": "vim", "cwd": "/src" },
                            { "id": "block:b", "label": "logs", "named": true },
                            { "id": "block:f", "label": "scratch", "named": true },
                        ],
                        // The pane that is no terminal leaves its half to the one beside it.
                        "layout": {
                            "direction": "horizontal",
                            "ratio": 0.3,
                            "first": { "terminal": "block:a" },
                            "second": { "terminal": "block:b" },
                        },
                    },
                    { "id": "window:2", "label": "window", "terminals": [] },
                ],
            })
        );
    }

    #[test]
    fn tells_a_name_somebody_gave_from_the_one_rex_makes_up() {
        let labelled = view(json!({
            "session_id": "session:3",
            "windows": [
                {
                    "window_id": "window:0f8e2a17-93c4-4d0b-8a52-6c1fddea9ec8",
                    "label": "Window ddea9ec8",
                    "layers": [
                        {
                            "blocks": [
                                { "block_id": "block:1", "label": "shell", "flavor": "com.superlogical.terminal.shell" },
                                { "block_id": "block:2", "label": "Logs", "flavor": "com.superlogical.terminal.shell" },
                                // A terminal whose name was taken away again is called after its id.
                                { "block_id": "block:77aa00ff-1b2c-4d3e-9f80-a1b2c3d4e5f6", "label": "Block c3d4e5f6" },
                                { "block_id": "block:4" },
                            ],
                        },
                    ],
                },
                {
                    "window_id": "window:2",
                    "label": "Tests",
                    "layers": [{ "blocks": [{ "block_id": "block:5", "label": "shell" }] }],
                },
            ],
        }));
        let session = session_from_view(&labelled, &HashMap::new());
        let (first, second) = (&session.windows[0], &session.windows[1]);
        assert_eq!(first.named, None);
        let named: Vec<bool> = first
            .terminals
            .iter()
            .map(|terminal| terminal.named.unwrap_or(false))
            .collect();
        assert_eq!(named, [false, true, false, false]);
        assert_eq!(second.label, "Tests");
        assert_eq!(second.named, Some(true));
        assert_eq!(second.terminals[0].named, None);
    }

    #[test]
    fn falls_back_to_an_even_split_for_a_ratio_that_is_none() {
        let odd = view(json!({
            "session_id": "session:2",
            "windows": [
                {
                    "window_id": "window:1",
                    "layers": [
                        {
                            "layout": {
                                "split": {
                                    "direction": "vertical",
                                    "ratio": 7,
                                    "before": { "block_id": "block:a" },
                                    "after": { "block_id": "block:b" },
                                },
                            },
                            "blocks": [{ "block_id": "block:a" }, { "block_id": "block:b" }],
                        },
                    ],
                },
            ],
        }));
        let session = session_from_view(&odd, &HashMap::new());
        assert_eq!(
            sent(&session.windows[0].layout),
            json!({
                "direction": "vertical",
                "ratio": 0.5,
                "first": { "terminal": "block:a" },
                "second": { "terminal": "block:b" },
            })
        );
        assert_eq!(session.label, "session:2");
    }
}

mod a_running_server {
    use super::*;

    /// Read the server's sessions over the connection kept for `box`.
    async fn read(observers: &RexObservers, rex: &FakeRex) -> Vec<RexSession> {
        observers
            .with("box", &rex.dial(), async |control| {
                read_rex_sessions(&control).await
            })
            .await
            .expect("the sessions are read")
    }

    async fn act(control: &RexControl, action: RexAction) -> KeptActionResponse {
        run_rex_action(control, &action)
            .await
            .expect("the server answers")
    }

    #[tokio::test]
    async fn is_read_without_attaching_to_its_sessions() {
        let rex = FakeRex::start().await;
        let shell = rex.add_block("shell", "");
        shell.edit(|shell| {
            shell.title = "alice@box: ~/src".into();
            shell.process = json!({ "name": "vim", "cwd": "/home/alice/src" });
            shell.status = vec![json!({
                "state": "blocked",
                "kind": "permission",
                "app": "deployer",
                "msg": "Continue?",
            })];
        });
        let logs = rex.add_block("logs", "");
        rex.add_session("work", vec![vec![shell.clone(), logs.clone()]]);
        rex.add_session("empty", vec![]);
        let observers = RexObservers::new(client());
        let sessions = read(&observers, &rex).await;
        assert_eq!(labels(&sessions), ["work", "empty"]);
        assert_eq!(
            sent(&sessions[0].windows[0].terminals),
            json!([
                {
                    "id": shell.id(),
                    "label": "shell",
                    "title": "alice@box: ~/src",
                    "process": "vim",
                    "cwd": "/home/alice/src",
                    "status": { "state": "blocked", "kind": "permission", "app": "deployer", "message": "Continue?" },
                },
                { "id": logs.id(), "label": "logs", "named": true, "process": "bash", "cwd": "/home/alice" },
            ])
        );
        assert_eq!(
            sent(&sessions[0].windows[0].layout),
            json!({
                "direction": "horizontal",
                "ratio": 0.5,
                "first": { "terminal": shell.id() },
                "second": { "terminal": logs.id() },
            })
        );
        assert_eq!(rex.calls_of("session.attach"), Vec::<Value>::new());
        assert_eq!(
            rex.calls_of("session.attach_all"),
            [json!({ "event_scope": "session" })]
        );
        observers.close();
        rex.stop().await;
    }

    #[tokio::test]
    async fn calls_a_program_by_the_name_it_was_started_by_and_tells_its_title_from_a_shells() {
        let rex = FakeRex::start().await;
        // Kept under its version number, started through a link in a bin directory.
        let tool = rex.add_block("shell", "");
        tool.edit(|tool| {
            tool.process = json!({
                "pid": 323,
                "name": "2.1.340",
                "argv0": "deployer",
                "invoked_path": "/home/alice/.local/bin/deployer",
                "cwd": "/home/alice/src",
            });
            tool.title = "\u{2733} Roll out the new edge".into();
            tool.title_owner = Some(json!({ "pid": 323, "name": "2.1.340" }));
        });
        let shell = rex.add_block("shell", "");
        shell.edit(|shell| {
            shell.process = json!({
                "pid": 127,
                "name": "bash",
                "argv0": "-bash",
                "invoked_path": "/bin/bash",
                "cwd": "/home/alice",
            });
            shell.title = "alice@box: ~".into();
            shell.title_owner = Some(json!({ "pid": 127, "name": "bash" }));
        });
        let remote = rex.add_block("shell", "");
        remote.edit(|remote| {
            remote.process =
                json!({ "pid": 400, "name": "ssh", "argv0": "ssh", "cwd": "/home/alice" });
            remote.title = "alice@db-01: ~".into();
            remote.title_owner = Some(json!({ "pid": 400, "name": "ssh" }));
        });
        rex.add_session(
            "work",
            vec![vec![tool.clone(), shell.clone(), remote.clone()]],
        );
        let observers = RexObservers::new(client());
        let sessions = read(&observers, &rex).await;
        assert_eq!(
            sent(&sessions[0].windows[0].terminals),
            json!([
                {
                    "id": tool.id(),
                    "label": "shell",
                    "title": "Roll out the new edge",
                    "titled": true,
                    "process": "deployer",
                    "cwd": "/home/alice/src",
                },
                { "id": shell.id(), "label": "shell", "title": "alice@box: ~", "process": "bash", "cwd": "/home/alice" },
                {
                    "id": remote.id(),
                    "label": "shell",
                    "title": "alice@db-01: ~",
                    "titled": true,
                    "process": "ssh",
                    "cwd": "/home/alice",
                },
            ])
        );
        observers.close();
        rex.stop().await;
    }

    #[tokio::test]
    async fn keeps_one_connection_for_reading_again_and_again() {
        let rex = FakeRex::start().await;
        rex.add_session("work", vec![vec![rex.add_block("shell", "")]]);
        let observers = RexObservers::new(client());
        read(&observers, &rex).await;
        read(&observers, &rex).await;
        tokio::join!(read(&observers, &rex), read(&observers, &rex));
        assert_eq!(rex.hellos().len(), 1);
        observers.close();
        eventually("the connection is let go", || rex.control_count() == 0).await;
        rex.stop().await;
    }

    #[tokio::test]
    async fn opens_a_new_connection_when_the_kept_one_died() {
        let rex = FakeRex::start().await;
        rex.add_session("work", vec![vec![rex.add_block("shell", "")]]);
        let observers = RexObservers::new(client());
        read(&observers, &rex).await;
        rex.drop_controls();
        let sessions = read(&observers, &rex).await;
        assert_eq!(sessions.len(), 1);
        assert_eq!(rex.hellos().len(), 2);
        observers.close();
        rex.stop().await;
    }

    #[tokio::test]
    async fn tells_a_program_that_asks_it_for_something_that_it_does_not_do_that_instead_of_leaving_it_waiting()
     {
        let rex = FakeRex::start().await;
        let block = rex.add_block("shell", "");
        rex.add_session("work", vec![vec![block.clone()]]);
        let observers = RexObservers::new(client());
        read(&observers, &rex).await;
        // The connection that only reads is asked, as the one a request happens to be passed on to.
        let reader = rex.client_ids()[0].clone();
        block.edit(|block| block.owner = Some(reader));
        for kind in [
            "client_perform_requested",
            "client_call_requested",
            "client_prompt_requested",
        ] {
            let asked = rex.perform_as(
                &block,
                "client.url.open",
                json!({ "url": "https://example.test/" }),
                kind,
            );
            let reply = answered(asked).await;
            assert_eq!(reply["error"]["code"], "not_supported", "{kind}");
            assert!(
                reply["error"]["message"]
                    .as_str()
                    .is_some_and(|message| message.starts_with("Muxus does not ")),
                "{kind}: {reply}"
            );
        }
        observers.close();
        rex.stop().await;
    }

    #[tokio::test]
    async fn carries_out_what_the_panel_asks_for() {
        let rex = FakeRex::start().await;
        let control = RexControl::open(&rex.dial(), &client()).await.unwrap();
        control
            .request(
                "session.attach_all",
                Some(json!({ "event_scope": "session" })),
            )
            .await
            .unwrap();

        let made = act(
            &control,
            RexAction::NewSession {
                name: Some("deploys".into()),
            },
        )
        .await;
        let session = rex.sessions()[0].clone();
        let id = session.id().to_string();
        let first = session.windows()[0].blocks[0].clone();
        assert_eq!(
            made,
            KeptActionResponse {
                ok: true,
                output: String::new(),
                made: Some(KeptMade {
                    session: id.clone(),
                    block: Some(first.id().into()),
                    name: Some("deploys".into()),
                }),
            }
        );

        let unnamed = act(&control, RexAction::NewSession { name: None }).await;
        assert_eq!(
            unnamed.made.and_then(|made| made.name),
            Some(rex.sessions()[1].label())
        );

        let split = |direction: RexSplitSide| RexAction::Split {
            session: id.clone(),
            block: first.id().into(),
            direction,
        };
        let halved = act(&control, split(RexSplitSide::Down)).await;
        let asked = rex.calls_of("session.new_split")[0].clone();
        assert_eq!(asked["anchor_id"], first.id());
        assert_eq!(asked["direction"], "vertical");
        assert_eq!(asked["side"], "after");
        assert_eq!(
            asked["layout"],
            json!({ "block": { "flavor": "com.superlogical.terminal.shell" } })
        );
        assert_eq!(
            halved.made,
            Some(KeptMade {
                session: id.clone(),
                block: Some(session.windows()[0].blocks[1].id().into()),
                name: None,
            })
        );

        // Rex calls a split horizontal when its halves sit side by side; left and up put the new one first.
        for (direction, across, side) in [
            (RexSplitSide::Right, "horizontal", "after"),
            (RexSplitSide::Left, "horizontal", "before"),
            (RexSplitSide::Up, "vertical", "before"),
        ] {
            act(&control, split(direction)).await;
            let asked = rex.calls_of("session.new_split").pop().unwrap();
            assert_eq!(asked["direction"], across, "{direction:?}");
            assert_eq!(asked["side"], side, "{direction:?}");
        }

        let window = act(
            &control,
            RexAction::NewWindow {
                session: id.clone(),
            },
        )
        .await;
        assert_eq!(session.windows().len(), 2);
        assert_eq!(
            window.made,
            Some(KeptMade {
                session: id.clone(),
                block: Some(session.windows()[1].blocks[0].id().into()),
                name: None,
            })
        );

        act(
            &control,
            RexAction::RenameSession {
                session: id.clone(),
                name: "releases".into(),
            },
        )
        .await;
        assert_eq!(session.label(), "releases");

        let second = session.windows()[1].id.clone();
        let rename_window = |name: &str| RexAction::RenameWindow {
            session: id.clone(),
            window: second.clone(),
            name: name.into(),
        };
        act(&control, rename_window("Tests")).await;
        assert_eq!(session.windows()[1].label, "Tests");
        assert_eq!(
            rex.calls_of("session.set_window_label").pop(),
            Some(json!({ "session_id": id, "window_id": second, "label": "Tests" }))
        );
        // An empty name takes the name away: the window is called what Rex calls it again.
        act(&control, rename_window("")).await;
        assert_eq!(
            session.windows()[1].label,
            format!("Window {}", &second[second.len() - 8..])
        );

        act(
            &control,
            RexAction::RenameTerminal {
                session: id.clone(),
                block: first.id().into(),
                name: "Logs".into(),
            },
        )
        .await;
        assert_eq!(first.label(), "Logs");
        assert_eq!(
            rex.calls_of("session.set_block_label").pop(),
            Some(json!({ "session_id": id, "block_id": first.id(), "label": "Logs" }))
        );

        act(
            &control,
            RexAction::CloseTerminal {
                session: id.clone(),
                block: first.id().into(),
            },
        )
        .await;
        assert!(!session.windows()[0].blocks.contains(&first));

        act(
            &control,
            RexAction::CloseWindow {
                session: id.clone(),
                window: session.windows()[1].id.clone(),
            },
        )
        .await;
        assert_eq!(session.windows().len(), 1);

        let ended = act(
            &control,
            RexAction::EndSession {
                session: id.clone(),
            },
        )
        .await;
        assert_eq!(
            ended,
            KeptActionResponse {
                ok: true,
                output: String::new(),
                made: None,
            }
        );
        // The session that was given no name is the one left.
        let left = rex.sessions();
        assert_eq!(left.len(), 1);
        assert_ne!(left[0].id(), id);
        control.close();
        rex.stop().await;
    }

    #[tokio::test]
    async fn reports_a_refusal_as_the_actions_outcome_and_a_dead_link_as_an_error() {
        let rex = FakeRex::start().await;
        let control = RexControl::open(&rex.dial(), &client()).await.unwrap();
        control
            .request(
                "session.attach_all",
                Some(json!({ "event_scope": "session" })),
            )
            .await
            .unwrap();
        let end = RexAction::EndSession {
            session: "session:nope".into(),
        };
        let refused = run_rex_action(&control, &end).await.unwrap();
        assert!(!refused.ok);
        assert!(refused.output.contains("session:nope"), "{refused:?}");
        rex.drop_controls();
        eventually("the connection is gone", || control.closed()).await;
        let dead = run_rex_action(&control, &end).await.unwrap_err();
        assert_eq!(dead.code, "connection");
        rex.stop().await;
    }
}

/// Upstream's `RexHosts` cases.
mod hosts {
    use super::*;

    /// What the host's `rex` answers, by its sub-command.
    struct Answers {
        status: Option<RexCommandResult>,
        start: Option<RexCommandResult>,
    }

    /// A host with a fake server on it, and the `rex` commands run there.
    struct Fixture {
        rex: FakeRex,
        hosts: RexHosts,
        commands: Arc<Mutex<Vec<Vec<String>>>>,
        answers: Arc<Mutex<Answers>>,
    }

    impl Fixture {
        async fn start() -> Fixture {
            let rex = FakeRex::start().await;
            let answers = Answers {
                status: Some(status_of(rex.socket_path())),
                start: Some(ran("Rex server running at unix://\u{2026} (pid 1)", 0, "")),
            };
            Fixture {
                rex,
                hosts: RexHosts::new(client()),
                commands: Arc::default(),
                answers: Arc::new(Mutex::new(answers)),
            }
        }

        fn run(&self) -> RexRunner {
            let (commands, answers) = (self.commands.clone(), self.answers.clone());
            let socket = self.rex.socket_path().to_string();
            Arc::new(move |command: RexCommand| {
                let (commands, answers, socket) =
                    (commands.clone(), answers.clone(), socket.clone());
                Box::pin(async move {
                    commands
                        .lock()
                        .unwrap()
                        .push(command.argv.iter().map(|word| word.to_string()).collect());
                    let mut answers = answers.lock().unwrap();
                    let starting = command.argv.contains(&"start");
                    let started = matches!(
                        answers.start,
                        Some(RexCommandResult::Ran { exit_code: 0, .. })
                    );
                    if starting && started {
                        answers.status = Some(status_of(&socket));
                    }
                    let answer = if starting {
                        answers.start.clone()
                    } else {
                        answers.status.clone()
                    };
                    Ok(Some(answer.unwrap_or(RexCommandResult::Missing)))
                })
            })
        }

        /// The host as its connection `conn-1` reaches it.
        fn host(&self) -> RexHost {
            let rex = self.rex.clone();
            RexHost {
                key: "conn-1".into(),
                run: self.run(),
                dial: Some(Arc::new(move |_socket| rex.dial())),
            }
        }

        fn status(&self, status: Option<RexCommandResult>) {
            self.answers.lock().unwrap().status = status;
        }

        fn commands(&self) -> Vec<Vec<String>> {
            self.commands.lock().unwrap().clone()
        }

        async fn read(&self) -> RexReadingResponse {
            self.hosts
                .read(&self.host(), None)
                .await
                .expect("the host is asked")
        }

        async fn stop(self) {
            self.hosts.close();
            self.rex.stop().await;
        }
    }

    /// What is shown of a host whose server does not run.
    fn stopped() -> RexReadingResponse {
        RexReadingResponse {
            environment: Some(RexEnvironment {
                version: None,
                running: false,
                sessions: Vec::new(),
            }),
            problem: None,
        }
    }

    fn done() -> KeptActionResponse {
        KeptActionResponse {
            ok: true,
            output: String::new(),
            made: None,
        }
    }

    #[tokio::test]
    async fn reads_a_hosts_sessions_and_remembers_where_its_server_is() {
        let at = Fixture::start().await;
        at.rex
            .add_session("work", vec![vec![at.rex.add_block("shell", "")]]);
        let first = at.read().await;
        assert_eq!(first.problem, None);
        let environment = first.environment.expect("the host has Rex");
        assert_eq!(environment.version.as_deref(), Some("1.0.2-preview.2"));
        assert!(environment.running);
        assert_eq!(labels(&environment.sessions), ["work"]);
        at.read().await;
        at.read().await;
        assert_eq!(at.commands().len(), 1);
        assert_eq!(at.rex.hellos().len(), 1);
        at.stop().await;
    }

    #[tokio::test]
    async fn takes_the_status_a_discovery_already_ran() {
        let at = Fixture::start().await;
        let probed = status_of(at.rex.socket_path());
        let reading = at.hosts.read(&at.host(), Some(&probed)).await.unwrap();
        assert_eq!(
            reading.environment.map(|environment| environment.running),
            Some(true)
        );
        assert_eq!(at.commands(), Vec::<Vec<String>>::new());
        at.stop().await;
    }

    #[tokio::test]
    async fn has_nothing_to_show_for_a_host_without_rex() {
        let at = Fixture::start().await;
        at.status(None);
        assert_eq!(at.read().await, RexReadingResponse::default());
        at.stop().await;
    }

    #[tokio::test]
    async fn shows_a_server_that_is_not_running_and_starts_it_when_asked() {
        let at = Fixture::start().await;
        at.status(Some(not_running()));
        assert_eq!(at.read().await, stopped());
        let started = at.hosts.act(&at.host(), &RexAction::StartServer).await;
        assert_eq!(started, Ok(done()));
        let commands = at.commands();
        assert_eq!(
            commands[commands.len() - 2],
            ["rex", "--color", "never", "server", "start"]
        );
        let environment = at.read().await.environment.expect("the host has Rex");
        assert!(environment.running);
        assert_eq!(environment.sessions, []);
        at.stop().await;
    }

    #[tokio::test]
    async fn says_why_a_server_would_not_start() {
        let at = Fixture::start().await;
        at.status(Some(not_running()));
        at.answers.lock().unwrap().start = Some(ran("", 1, "Error: address already in use"));
        let started = at.hosts.act(&at.host(), &RexAction::StartServer).await;
        assert_eq!(
            started,
            Ok(KeptActionResponse {
                ok: false,
                output: "address already in use".into(),
                made: None,
            })
        );
        at.stop().await;
    }

    #[tokio::test]
    async fn asks_the_host_again_when_the_server_it_remembered_is_gone() {
        let at = Fixture::start().await;
        let reading = at.read().await;
        assert_eq!(
            reading.environment.map(|environment| environment.running),
            Some(true)
        );
        // The server stopped: its socket is gone, and rex says so.
        at.rex.stop().await;
        at.status(Some(not_running()));
        assert_eq!(at.read().await, stopped());
        at.stop().await;
    }

    #[tokio::test]
    async fn reports_a_server_it_cannot_reach_instead_of_hiding_it() {
        let at = Fixture::start().await;
        let nowhere: RexDial = Arc::new(|| Box::pin(async { Err(RexError::unreachable("nope")) }));
        let host = RexHost {
            dial: Some(Arc::new(move |_socket| nowhere.clone())),
            ..at.host()
        };
        let reading = at.hosts.read(&host, None).await.unwrap();
        let environment = reading.environment.expect("the server is shown");
        assert!(environment.running);
        assert_eq!(environment.sessions, []);
        assert!(
            reading
                .problem
                .as_deref()
                .is_some_and(|problem| !problem.is_empty())
        );
        at.stop().await;
    }

    #[tokio::test]
    async fn explains_a_host_whose_connection_cannot_carry_it() {
        let at = Fixture::start().await;
        let host = RexHost {
            dial: None,
            ..at.host()
        };
        let reading = at.hosts.read(&host, None).await.unwrap();
        assert!(
            reading
                .problem
                .as_deref()
                .is_some_and(|problem| problem.to_lowercase().contains("system openssh")),
            "{reading:?}"
        );
        let refused = at.hosts.dial(&host, RexDialOptions::default()).await;
        assert_eq!(
            refused.err().map(|error| error.code).as_deref(),
            Some("not_supported")
        );
        at.stop().await;
    }

    #[tokio::test]
    async fn acts_on_the_server_over_the_connection_it_reads_with() {
        let at = Fixture::start().await;
        at.read().await;
        let made = at
            .hosts
            .act(
                &at.host(),
                &RexAction::NewSession {
                    name: Some("ops".into()),
                },
            )
            .await
            .unwrap();
        assert!(made.ok);
        assert_eq!(server_labels(&at.rex), ["ops"]);
        assert_eq!(at.rex.hellos().len(), 1);
        at.stop().await;
    }

    #[tokio::test]
    async fn dials_for_a_terminal_starting_the_server_only_when_told_to() {
        let at = Fixture::start().await;
        at.status(Some(not_running()));
        let refused = at.hosts.dial(&at.host(), RexDialOptions::default()).await;
        assert!(
            refused
                .err()
                .is_some_and(|error| error.message.contains("No Rex server is running"))
        );
        let start = RexDialOptions {
            start: true,
            fresh: false,
        };
        let dial = at.hosts.dial(&at.host(), start).await.unwrap();
        let stream = dial().await;
        assert!(stream.is_ok());
        drop(stream);
        assert!(
            at.commands()
                .iter()
                .any(|argv| argv.iter().any(|word| word == "start"))
        );
        at.stop().await;
    }

    #[tokio::test]
    async fn says_when_rex_is_not_there_to_dial() {
        let at = Fixture::start().await;
        at.status(None);
        let start = RexDialOptions {
            start: true,
            fresh: false,
        };
        let refused = at.hosts.dial(&at.host(), start).await;
        assert!(
            refused
                .err()
                .is_some_and(|error| error.message.contains("not installed"))
        );
        at.stop().await;
    }

    /// Upstream hands the work to the hosts; here they hand out what the work holds while it
    /// runs, so a piece of work is whatever happens between taking it and letting it go.
    #[tokio::test]
    async fn runs_a_hosts_work_one_piece_after_another_whatever_fails() {
        let at = Fixture::start().await;
        let order: Mutex<Vec<&str>> = Mutex::default();
        let said = |what| order.lock().unwrap().push(what);
        let slow = async {
            let _alone = at.hosts.exclusive("conn-1").lock_owned().await;
            said("first starts");
            tokio::time::sleep(Duration::from_millis(30)).await;
            said("first ends");
            Err::<u8, &str>("first failed")
        };
        let next = async {
            let _alone = at.hosts.exclusive("conn-1").lock_owned().await;
            said("second");
            2
        };
        let elsewhere = async {
            let _alone = at.hosts.exclusive("conn-2").lock_owned().await;
            said("other host");
            3
        };
        let (slow, next, elsewhere) = tokio::join!(slow, next, elsewhere);
        assert_eq!(slow, Err("first failed"));
        assert_eq!(next, 2);
        assert_eq!(elsewhere, 3);
        assert_eq!(
            *order.lock().unwrap(),
            ["first starts", "other host", "first ends", "second"]
        );
        at.stop().await;
    }

    #[tokio::test]
    async fn forgets_a_host_whose_connection_closed() {
        let at = Fixture::start().await;
        at.read().await;
        at.hosts.forget("conn-1");
        eventually("the connection is let go", || at.rex.control_count() == 0).await;
        at.read().await;
        assert_eq!(at.commands().len(), 2);
        at.stop().await;
    }
}
