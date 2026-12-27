//! The cases of `tests/unit/server/rex-hosts.test.ts` that need a running app: "Rex on this
//! computer, through the routes and the terminal socket". A route is a `Backend` method and
//! the terminal socket a `SessionHandle`; the server is `muxus_rex::testing::FakeRex`.
//!
//! This computer's `rex` is the fixture `tests/fixtures/fake-rex.sh`, linked into the
//! scratch home's `~/.local/bin`, the only place a sandboxed backend looks for one
//! (`BackendOptions::rex_program`): upstream points its local probe runner at the same place.
//! No test here can run the `rex` installed on the machine.
//!
//! Upstream compares with object literals; here they are JSON, compared with what a window
//! is sent. A Rex environment read alone has no `kind`: the enum of a host's environments
//! adds it.

#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};
use std::time::Duration;

use muxus_core::rex::RexAction;
use muxus_core::validate::parse_value;
use muxus_rex::testing::FakeRex;
use muxus_session::environments::EnvironmentSource;
use serde_json::{Value, json};
use support::Sandbox;
use support::rex::{Tab, assert_matches, eventually};

/// This computer with a Rex server on it, and a backend that reads it.
struct Computer {
    rex: FakeRex,
    sandbox: Sandbox,
}

fn fake_rex_cli() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("fake-rex.sh")
}

impl Computer {
    async fn start() -> Self {
        let rex = FakeRex::start().await;
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let bin = home.join(".local").join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        // A link to the fixture, not a copy: a file written a moment ago may still be open
        // for writing in a child some other test is starting, and running it then fails as
        // "text file busy".
        std::os::unix::fs::symlink(fake_rex_cli(), bin.join("rex")).unwrap();
        std::fs::write(home.join("rex-socket"), rex.socket_path()).unwrap();
        std::fs::write(home.join("rex-running"), "").unwrap();
        let sandbox = support::start_in(dir, |options| {
            // The discovery asks virsh too, which would start a libvirt daemon for the
            // scratch home that outlives the test by minutes.
            if let Some(environment) = options.local_environment.as_mut() {
                environment
                    .vars
                    .insert("LIBVIRT_AUTOSTART".into(), "0".into());
            }
        })
        .await;
        Self { rex, sandbox }
    }

    fn home(&self) -> PathBuf {
        self.sandbox.home()
    }

    /// `POST /api/environments/local/actions`: the status and the body. What the route's
    /// schema refuses is no `RexAction` to call the backend with, and what it lets through
    /// the backend checks once more.
    async fn act(&self, payload: Value) -> (u16, Value) {
        assert_eq!(payload["kind"], "rex");
        let Ok(action) = serde_json::from_value::<RexAction>(payload.clone()) else {
            assert!(parse_value::<RexAction>(payload).is_err());
            return (400, Value::Null);
        };
        match self
            .sandbox
            .backend
            .rex_action(EnvironmentSource::Local, action)
            .await
        {
            Ok(done) => (200, serde_json::to_value(done).unwrap()),
            Err(error) => (error.status, json!({ "message": error.message })),
        }
    }

    /// The Rex half of `GET /api/environments/local/sessions`.
    async fn read(&self) -> Value {
        let reading = self
            .sandbox
            .backend
            .rex_sessions(EnvironmentSource::Local, false)
            .await
            .expect("a reading");
        serde_json::to_value(reading).unwrap()
    }

    /// A tab of a local terminal profile whose environment is `environment`, 90 by 25.
    fn tab(&self, environment: Value) -> Tab {
        self.tab_with(environment, json!({}))
    }

    fn tab_with(&self, environment: Value, extra: Value) -> Tab {
        Tab::open(
            &self.sandbox.backend,
            json!({ "kind": "local", "environment": environment }),
            (90, 25),
            extra,
        )
    }

    async fn stop(self) {
        self.sandbox.stop().await;
        self.rex.stop().await;
    }
}

/// The labels of the sessions a reading lists.
fn labels(reading: &Value) -> Vec<String> {
    reading["environment"]["sessions"]
        .as_array()
        .map(|sessions| {
            sessions
                .iter()
                .filter_map(|session| session["label"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn lists_rex_with_the_other_tools_and_reads_it_alone() {
    let computer = Computer::start().await;
    let rex = &computer.rex;
    let block = rex.add_block("shell", "");
    block.edit(|block| {
        block.status = vec![json!({ "state": "working", "app": "make", "progress": 60 })];
    });
    rex.add_session("work", vec![vec![block.clone()]]);
    // The first reading asks every tool the machine has. Where container tools are
    // installed and nothing answers them, as on a build runner, that takes seconds.
    let all = computer
        .sandbox
        .backend
        .environments(EnvironmentSource::Local, false)
        .await
        .expect("a discovery");
    let all = serde_json::to_value(all).unwrap();
    assert_eq!(all["status"], "ok", "{all:#}");
    let found = all["environments"]
        .as_array()
        .unwrap()
        .iter()
        .find(|environment| environment["kind"] == "rex")
        .unwrap_or_else(|| panic!("no Rex among {all:#}"));
    assert_matches(
        found,
        json!({ "kind": "rex", "version": "1.0.2-test", "running": true }),
    );
    let alone = computer.read().await;
    assert_matches(
        &alone["environment"]["sessions"][0],
        json!({
            "label": "work",
            "windows": [{
                "terminals": [{
                    "id": block.id(),
                    "status": { "state": "working", "app": "make", "progress": 60 },
                }],
            }],
        }),
    );
    computer.stop().await;
}

#[tokio::test]
async fn starts_a_stopped_server_and_makes_a_session_in_it() {
    let computer = Computer::start().await;
    let rex = &computer.rex;
    std::fs::remove_file(computer.home().join("rex-running")).unwrap();
    assert_eq!(
        computer.read().await,
        json!({ "environment": { "running": false, "sessions": [] } })
    );
    assert_eq!(
        computer
            .act(json!({ "kind": "rex", "action": "start-server" }))
            .await,
        (200, json!({ "ok": true, "output": "" }))
    );
    let (_, made) = computer
        .act(json!({ "kind": "rex", "action": "new-session", "name": "deploys" }))
        .await;
    assert_matches(
        &made,
        json!({ "ok": true, "made": { "session": rex.sessions()[0].id(), "name": "deploys" } }),
    );
    assert_eq!(labels(&computer.read().await), ["deploys"]);
    computer.stop().await;
}

#[tokio::test]
async fn answers_a_refusal_with_its_reason_and_rejects_what_is_no_request() {
    let computer = Computer::start().await;
    let rex = &computer.rex;
    let (status, refused) = computer
        .act(json!({ "kind": "rex", "action": "end-session", "session": "session:nope" }))
        .await;
    assert_eq!(status, 200);
    assert_eq!(refused["ok"], false, "{refused:#}");
    for payload in [
        json!({ "kind": "rex", "action": "end-session", "session": "no id; rm -rf /" }),
        json!({ "kind": "rex", "action": "rename-session", "session": "session:a", "name": "two\nlines" }),
        json!({ "kind": "rex", "action": "rename-session", "session": "session:a", "name": "" }),
        json!({ "kind": "rex", "action": "rename-window", "session": "session:a", "window": "no id", "name": "Tests" }),
        json!({ "kind": "rex", "action": "rename-terminal", "session": "session:a", "block": "block:b", "name": "two\nlines" }),
        json!({ "kind": "rex", "action": "split", "session": "session:a", "block": "block:b", "direction": "sideways" }),
        json!({ "kind": "rex", "action": "self-destruct" }),
    ] {
        assert_eq!(computer.act(payload.clone()).await.0, 400, "{payload}");
    }
    let asked: Vec<String> = rex
        .calls()
        .into_iter()
        .map(|call| call.method)
        .filter(|method| method != "session.attach_all")
        .collect();
    assert_eq!(asked.len(), 1, "{asked:?}");
    computer.stop().await;
}

#[tokio::test]
async fn attaches_a_tab_to_a_terminal_and_carries_it_both_ways() {
    let computer = Computer::start().await;
    let rex = &computer.rex;
    let block = rex.add_block("shell", "alice@box:~$ ");
    let session = rex.add_session("work", vec![vec![block.clone()]]);
    let mut tab = computer.tab(
        json!({ "kind": "rex", "session": session.id(), "block": block.id(), "name": "work" }),
    );
    let ready = tab.message("ready").await;
    assert_matches(
        &ready,
        json!({ "kept": { "session": session.id(), "block": block.id() } }),
    );
    tab.wait("the screen", |tab| {
        tab.text().contains("\u{1b}calice@box:~$ ")
    })
    .await;
    assert_eq!(block.size(), (90, 25));

    tab.handle.send_data(b"ls\r".to_vec());
    tab.wait("the input", |_| block.written().concat() == "ls\r")
        .await;
    rex.output(&block, "ls\r\nfile.txt\r\n");
    tab.wait("the output", |tab| tab.text().contains("file.txt"))
        .await;

    tab.send(json!({ "op": "resize", "cols": 120, "rows": 40 }));
    tab.wait("the new size", |_| block.size() == (120, 40))
        .await;

    tab.send(json!({
        "op": "colors",
        "foreground": "#1f2328",
        "background": "#ffffff",
        "palette": [{ "index": 4, "color": "#0969da" }],
    }));
    let theme = json!({
        "foreground": "#1f2328",
        "background": "#ffffff",
        "cursor": "",
        "palette": ["4=#0969da"],
    });
    tab.wait("the colors", |_| block.theme().as_ref() == Some(&theme))
        .await;

    // Closing the tab detaches: the terminal stays.
    tab.handle.close();
    eventually("the tab's stream to end", || block.stream_count() == 0).await;
    assert!(session.blocks().contains(&block));
    assert_eq!(rex.calls_of("block.close"), Vec::<Value>::new());
    computer.stop().await;
}

#[tokio::test]
async fn tells_the_tab_what_the_server_says_of_its_session_and_opens_a_link_a_program_asks_for() {
    let computer = Computer::start().await;
    let rex = &computer.rex;
    let block = rex.add_block("shell", "alice@box:~$ ");
    block.edit(|block| {
        block.status = vec![json!({
            "id": "job", "state": "blocked", "kind": "question", "app": "make", "msg": "Continue?",
        })];
    });
    let session = rex.add_session("work", vec![vec![block.clone()]]);
    let mut tab = computer.tab(
        json!({ "kind": "rex", "session": session.id(), "block": block.id(), "name": "work" }),
    );
    tab.message("ready").await;
    // The screen is followed by what its programs report right now.
    tab.wait("what the program reports", |tab| {
        tab.text()
            .contains("\u{1b}]7501;state=blocked:id=job:kind=question:app=make:msg=")
    })
    .await;

    // A program in the session renames it: `rex session rename`.
    rex.rename(&session, "fix-login-redirect");
    let renamed = json!({ "op": "kept-session", "name": "fix-login-redirect" });
    tab.wait("the new name", |tab| tab.messages.contains(&renamed))
        .await;
    tab.wait("the change", |tab| {
        tab.messages.contains(&json!({ "op": "kept-session" }))
    })
    .await;

    // A program asks for a link: `rex open`, or anything that starts `$BROWSER`.
    let opened = rex.perform(
        &block,
        "client.url.open",
        json!({ "url": "https://example.test/device?code=ABCD" }),
    );
    let asked = tab.message("rex-open").await;
    assert_eq!(asked["url"], "https://example.test/device?code=ABCD");
    tab.send(json!({ "op": "rex-open-result", "id": asked["id"], "ok": true }));
    assert_eq!(answered(opened).await, json!({ "result": null }));

    let refused = rex.perform(
        &block,
        "client.url.open",
        json!({ "url": "file:///etc/passwd" }),
    );
    tab.wait("the second link", |tab| tab.all("rex-open").len() == 2)
        .await;
    let second = tab.all("rex-open")[1].clone();
    tab.send(json!({
        "op": "rex-open-result",
        "id": second["id"],
        "ok": false,
        "message": "Muxus opens web links, not files of the host.",
    }));
    assert_eq!(
        answered(refused).await,
        json!({ "error": { "code": "refused", "message": "Muxus opens web links, not files of the host." } })
    );
    computer.stop().await;
}

/// What the tab answers a request the server passed on, which it does before long.
async fn answered(asked: impl Future<Output = Value>) -> Value {
    tokio::time::timeout(Duration::from_secs(10), asked)
        .await
        .expect("the tab answers")
}

#[tokio::test]
async fn connects_straight_into_rex_starting_the_server_and_a_session() {
    let computer = Computer::start().await;
    let rex = &computer.rex;
    std::fs::remove_file(computer.home().join("rex-running")).unwrap();
    let mut tab = computer.tab(json!({ "kind": "rex" }));
    let ready = tab.message("ready").await;
    let sessions = rex.sessions();
    assert_eq!(sessions.len(), 1);
    // The name comes back too: it is what the tab asks by once the session's id is gone.
    assert_eq!(
        ready["kept"],
        json!({
            "session": sessions[0].id(),
            "block": sessions[0].blocks()[0].id(),
            "name": sessions[0].label(),
        })
    );
    computer.stop().await;
}

#[tokio::test]
async fn ends_a_tab_that_comes_back_by_itself_to_an_ended_session_and_starts_nothing() {
    let computer = Computer::start().await;
    let rex = &computer.rex;
    let kept = rex.add_session("other", vec![vec![rex.add_block("shell", "")]]);
    let lost = json!({ "kind": "rex", "session": "session:ended", "block": "block:ended", "name": "work" });
    let mut tab = computer.tab_with(lost.clone(), json!({ "unattended": true }));
    // An ending, not a failure: nothing redials by itself, and nothing asks to be diagnosed.
    assert_matches(
        &tab.exit().await,
        json!({
            "reason": "completed",
            "message": "The Rex session work has ended. Reconnecting starts it again.",
        }),
    );
    assert_eq!(tab.find("ready"), None);
    assert_eq!(rex.sessions(), [kept]);

    // The person who then asks for the tab gets the session started.
    let mut asked = computer.tab(lost);
    let ready = asked.message("ready").await;
    let sessions = rex.sessions();
    let names: Vec<String> = sessions.iter().map(|session| session.label()).collect();
    assert_eq!(names, ["other", "work"]);
    assert_matches(
        &ready["kept"],
        json!({ "session": sessions[1].id(), "name": "work" }),
    );
    computer.stop().await;
}

#[tokio::test]
async fn ends_a_tab_that_comes_back_by_itself_to_a_closed_terminal_of_a_session_that_still_runs() {
    let computer = Computer::start().await;
    let rex = &computer.rex;
    let block = rex.add_block("shell", "");
    let session = rex.add_session("work", vec![vec![block.clone()]]);
    let mut tab = computer.tab_with(
        json!({ "kind": "rex", "session": session.id(), "block": "block:closed", "name": "work" }),
        json!({ "unattended": true }),
    );
    assert_matches(
        &tab.exit().await,
        json!({
            "reason": "completed",
            "message": "This terminal was closed on the Rex server. Reconnecting opens a new one.",
        }),
    );
    assert_eq!(session.blocks(), [block]);
    computer.stop().await;
}

#[tokio::test]
async fn ends_the_tab_with_the_programs_exit_status() {
    let computer = Computer::start().await;
    let rex = &computer.rex;
    let block = rex.add_block("shell", "");
    let session = rex.add_session("work", vec![vec![block.clone()]]);
    let mut tab =
        computer.tab(json!({ "kind": "rex", "session": session.id(), "block": block.id() }));
    tab.message("ready").await;
    rex.message(&block, json!({ "type": "child_exited", "exit_code": 3 }));
    assert_matches(
        &tab.exit().await,
        json!({ "reason": "completed", "code": 3 }),
    );
    computer.stop().await;
}

#[tokio::test]
async fn tells_a_tab_whose_terminal_was_closed_on_the_server() {
    let computer = Computer::start().await;
    let rex = &computer.rex;
    let block = rex.add_block("shell", "");
    let session = rex.add_session(
        "work",
        vec![vec![block.clone(), rex.add_block("shell", "")]],
    );
    let mut tab =
        computer.tab(json!({ "kind": "rex", "session": session.id(), "block": block.id() }));
    tab.message("ready").await;
    let (_, closed) = computer
        .act(json!({
            "kind": "rex", "action": "close-terminal", "session": session.id(), "block": block.id(),
        }))
        .await;
    assert_eq!(closed["ok"], true, "{closed:#}");
    assert_matches(
        &tab.exit().await,
        json!({ "reason": "completed", "message": "The terminal was closed on the Rex server." }),
    );
    computer.stop().await;
}

#[tokio::test]
async fn says_so_when_this_computer_has_no_rex() {
    let computer = Computer::start().await;
    std::fs::remove_file(computer.home().join(".local").join("bin").join("rex")).unwrap();
    let mut tab = computer.tab(json!({ "kind": "rex", "name": "work" }));
    tab.exit().await;
    let said = Value::Array(tab.messages.clone()).to_string();
    assert!(said.contains("Rex is not installed"), "{said}");
    assert_eq!(tab.find("ready"), None);
    computer.stop().await;
}

#[tokio::test]
async fn refuses_a_target_that_names_a_terminal_without_its_session() {
    let computer = Computer::start().await;
    let mut tab = computer.tab(json!({ "kind": "rex", "block": "block:a" }));
    // The socket closed such a connect as a violation of the protocol (1008); a handle is
    // finished at once, and says why.
    tab.wait("the refusal", |tab| tab.closed.is_some()).await;
    assert_eq!(
        tab.closed,
        Some(Some("expected connect or attach".to_string()))
    );
    assert_eq!(tab.find("ready"), None);
    assert_eq!(computer.rex.hellos(), Vec::<Value>::new());
    computer.stop().await;
}
