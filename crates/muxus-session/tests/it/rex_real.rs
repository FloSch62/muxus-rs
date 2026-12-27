//! Port of `tests/rex/sessions.test.ts`: Muxus against a real Rex server.
//!
//! Upstream builds a container with Rex, an sshd and three users, and drives the Rex client
//! over SSH. Here the server is the machine's own `rex` in scratch folders
//! (`support::real_rex`), one per test, and a tab and the routes drive it through the backend:
//! `Backend::rex_sessions`, `Backend::rex_action` and `Backend::open_session` with a local
//! profile whose environment is a Rex target. Upstream's cases follow one another on one
//! server; a test here first brings its own server to where its case starts.
//!
//! The case of a host that allows no channels to Unix sockets takes another host: the
//! in-process sshd of `muxus_ssh::testing`, whose commands run in the same scratch folders.
//!
//! Ignored by default, since they need `rex` on the machine:
//!
//!   hack/cargo-gate.sh test -p muxus-rex -p muxus-session --lib --tests -- --ignored rex_real::
//!
//! A person who uses Rex has a server of their own running. No test here can reach it: every
//! `rex` a test runs gets its whole environment from `ScratchRex::env`.

#![cfg(target_os = "linux")]

use crate::support;

use std::io::Write as _;
use std::process::Stdio;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use muxus_core::rex::RexAction;
use muxus_session::BackendOptions;
use muxus_session::environments::EnvironmentSource;
use muxus_ssh::testing::server::{ServerSpec, TestServer, start as start_sshd};
use regex::Regex;
use serde_json::{Value, json};
use support::Sandbox;
use support::real_rex::{REX, ScratchRex};
use support::rex::{LIMIT, Tab, assert_matches, matches};

/// A backend that asks the scratch server's `rex`, in the scratch environment and no other.
fn asks(rex: &ScratchRex) -> impl FnOnce(&mut BackendOptions) {
    let env = rex.env();
    move |options| {
        options.rex_program = Some(REX.into());
        options
            .local_environment
            .as_mut()
            .expect("the environment of a sandbox")
            .vars = env;
    }
}

/// This computer with one user's Rex on it, and a backend that reads it.
struct Computer {
    // The backend goes first when a test fails, then the server.
    sandbox: Sandbox,
    rex: ScratchRex,
}

impl Computer {
    /// Rex is installed, and no server runs.
    async fn start() -> Self {
        Self::on(ScratchRex::new()).await
    }

    /// A backend of its own on scratch folders that may hold a running server already.
    async fn on(rex: ScratchRex) -> Self {
        let sandbox = support::start_with(asks(&rex)).await;
        Self { sandbox, rex }
    }

    /// The server runs, with no sessions.
    async fn running() -> Self {
        let computer = Self::start().await;
        let started = computer
            .act(json!({ "kind": "rex", "action": "start-server" }))
            .await;
        assert_eq!(started, json!({ "ok": true, "output": "" }));
        assert!(computer.rex.socket().exists());
        computer
    }

    /// The server runs, with a session called `name`: its id and its terminal's.
    async fn with_session(name: &str) -> (Self, String, String) {
        let computer = Self::running().await;
        let (session, block) = computer.new_session(name).await;
        (computer, session, block)
    }

    async fn act(&self, payload: Value) -> Value {
        act(&self.sandbox, EnvironmentSource::Local, payload).await
    }

    async fn new_session(&self, name: &str) -> (String, String) {
        let made = self
            .act(json!({ "kind": "rex", "action": "new-session", "name": name }))
            .await;
        assert_eq!(made["ok"], true, "{made:#}");
        let id = |key: &str| {
            made["made"][key]
                .as_str()
                .unwrap_or_else(|| panic!("no {key} in {made:#}"))
                .to_string()
        };
        (id("session"), id("block"))
    }

    async fn end_session(&self, session: &str) {
        let ended = self
            .act(json!({ "kind": "rex", "action": "end-session", "session": session }))
            .await;
        assert_eq!(ended["ok"], true, "{ended:#}");
    }

    /// What the server keeps, read without a problem.
    async fn environment(&self) -> Value {
        let reading = read(&self.sandbox, EnvironmentSource::Local).await;
        assert_eq!(reading.get("problem"), None, "{reading:#}");
        reading["environment"].clone()
    }

    async fn sessions(&self) -> Vec<Value> {
        self.environment().await["sessions"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    }

    async fn labels(&self) -> Vec<String> {
        strings(&self.sessions().await, "label")
    }

    async fn session(&self, id: &str) -> Value {
        let sessions = self.sessions().await;
        sessions
            .iter()
            .find(|session| session["id"] == id)
            .unwrap_or_else(|| panic!("no session {id} among {sessions:#?}"))
            .clone()
    }

    async fn session_named(&self, name: &str) -> Value {
        let sessions = self.sessions().await;
        sessions
            .iter()
            .find(|session| session["label"] == name)
            .unwrap_or_else(|| panic!("no session {name} among {sessions:#?}"))
            .clone()
    }

    /// A tab of a local terminal profile whose environment is `environment`.
    fn tab(&self, environment: Value, size: (u32, u32)) -> Tab {
        self.tab_with(environment, size, json!({}))
    }

    fn tab_with(&self, environment: Value, size: (u32, u32), extra: Value) -> Tab {
        Tab::open(
            &self.sandbox.backend,
            json!({ "kind": "local", "environment": environment }),
            size,
            extra,
        )
    }

    /// A tab on a terminal the server keeps, once it is attached.
    async fn attached(&self, session: &str, block: &str, size: (u32, u32)) -> Tab {
        let mut tab = self.tab(
            json!({ "kind": "rex", "session": session, "block": block }),
            size,
        );
        let ready = tab.message("ready").await;
        assert_matches(
            &ready["kept"],
            json!({ "session": session, "block": block }),
        );
        tab
    }

    /// Stop the backend, then the server, and see that nothing of it is left running.
    async fn stop(self) {
        let Computer { sandbox, mut rex } = self;
        sandbox.stop().await;
        assert_eq!(rex.stop(), Vec::<u32>::new(), "processes left behind");
    }
}

/// `POST …/actions` with `kind: "rex"`.
async fn act(sandbox: &Sandbox, source: EnvironmentSource, payload: Value) -> Value {
    assert_eq!(payload["kind"], "rex");
    let action: RexAction = serde_json::from_value(payload).expect("an action");
    let done = sandbox
        .backend
        .rex_action(source, action)
        .await
        .expect("an answer");
    serde_json::to_value(done).unwrap()
}

/// The Rex half of `GET …/sessions`.
async fn read(sandbox: &Sandbox, source: EnvironmentSource) -> Value {
    let reading = sandbox
        .backend
        .rex_sessions(source, false)
        .await
        .expect("a reading");
    serde_json::to_value(reading).unwrap()
}

fn strings(values: &[Value], key: &str) -> Vec<String> {
    values
        .iter()
        .filter_map(|value| value[key].as_str().map(str::to_string))
        .collect()
}

/// The ids of a session's terminals, window after window.
fn terminals(session: &Value) -> Vec<Value> {
    session["windows"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|window| window["terminals"].as_array().cloned().unwrap_or_default())
        .collect()
}

/// What a terminal printed without the sequences that colour it, title it or move the cursor.
fn plain(text: &str) -> String {
    static TITLE_SEQUENCE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)").unwrap());
    static CONTROL_SEQUENCE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]").unwrap());
    static ESCAPE_SEQUENCE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\x1b[@-Z\\^_c]").unwrap());
    let text = TITLE_SEQUENCE.replace_all(text, "");
    let text = CONTROL_SEQUENCE.replace_all(&text, "");
    ESCAPE_SEQUENCE.replace_all(&text, "").into_owned()
}

/// Wait for something to show up in what a tab's terminal printed.
async fn seen(tab: &mut Tab, pattern: &str) {
    let pattern = Regex::new(pattern).unwrap();
    tab.wait(pattern.as_str(), |tab| {
        pattern.is_match(&plain(&tab.text()))
    })
    .await;
}

fn type_line(tab: &Tab, line: &str) {
    tab.handle.send_data(format!("{line}\r").into_bytes());
}

/// Take in what a tab was sent so far.
async fn hear(tab: &mut Tab) {
    tab.wait("what has arrived", |_| true).await;
}

/// `vi.waitFor` around something that is asked for: `ask` every quarter of a second until
/// it answers, and what it last said in place of an answer when it never does.
async fn until<T>(what: &str, mut ask: impl AsyncFnMut() -> Result<T, Value>) -> T {
    let start = Instant::now();
    loop {
        match ask().await {
            Ok(found) => return found,
            Err(last) => assert!(
                start.elapsed() < LIMIT,
                "waited in vain: {what}\nlast: {last:#}"
            ),
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// What the first tab of a session types: a sum the shell works out, the terminal's size
/// before and after the window changes it, and characters of several bytes.
async fn types_at_two_sizes(tab: &mut Tab) {
    type_line(tab, "echo hello-$((40+2)) size-$(tput cols)x$(tput lines)");
    seen(tab, "hello-42 size-90x20").await;

    tab.send(json!({ "op": "resize", "cols": 100, "rows": 30 }));
    type_line(tab, "echo now-$(tput cols)x$(tput lines)");
    seen(tab, "now-100x30").await;

    // Characters of several bytes arrive whole, however the input was cut.
    let line = "echo \"ünï-日本-😀\"\r".as_bytes();
    tab.handle.send_data(line[..8].to_vec());
    tab.handle.send_data(line[8..13].to_vec());
    tab.handle.send_data(line[13..].to_vec());
    // On a line of its own: the shell's echo of the command may spell the bytes out instead.
    seen(tab, "[\r\n]ünï-日本-😀").await;
}

mod a_users_rex_server {
    use super::*;

    #[tokio::test]
    #[ignore = "needs the rex binary"]
    async fn is_found_on_the_host_without_being_started() {
        let computer = Computer::start().await;
        let found = computer.environment().await;
        assert_matches(&found, json!({ "running": false, "sessions": [] }));
        // A server that is not running does not say which version it is.
        assert_eq!(found.get("version"), None);
        // Looking again starts nothing either.
        assert_eq!(computer.environment().await["running"], false);
        assert!(!computer.rex.socket().exists());
        computer.stop().await;
    }

    #[tokio::test]
    #[ignore = "needs the rex binary"]
    async fn starts_when_asked_and_stays_up_after_the_connection_that_started_it() {
        let first = Computer::start().await;
        assert_eq!(
            first
                .act(json!({ "kind": "rex", "action": "start-server" }))
                .await,
            json!({ "ok": true, "output": "" })
        );
        let started = first.environment().await;
        assert_eq!(started["running"], true);
        let version = started["version"].as_str().unwrap_or_default();
        assert!(!version.is_empty(), "{started:#}");
        assert!(first.rex.version().contains(version), "{version}");
        // The backend that started it goes, as upstream's SSH connection does.
        let Computer { sandbox, rex } = first;
        sandbox.stop().await;
        let second = Computer::on(rex).await;
        assert_eq!(second.environment().await["running"], true);
        second.stop().await;
    }

    #[tokio::test]
    #[ignore = "needs the rex binary"]
    async fn starts_a_session_whose_terminal_takes_input_and_follows_the_windows_size() {
        let computer = Computer::running().await;
        let made = computer
            .act(json!({ "kind": "rex", "action": "new-session", "name": "work" }))
            .await;
        assert_eq!(made["ok"], true, "{made:#}");
        let session = made["made"]["session"].as_str().expect("a session");
        let block = made["made"]["block"].as_str().expect("a terminal");

        let mut tab = computer.attached(session, block, (90, 20)).await;
        types_at_two_sizes(&mut tab).await;

        let listed = computer.session_named("work").await;
        assert_eq!(listed["id"], session);
        assert_eq!(strings(&terminals(&listed), "id"), [block]);
        computer.stop().await;
    }

    #[tokio::test]
    #[ignore = "needs the rex binary"]
    async fn shows_a_tab_that_attaches_later_what_the_terminal_already_printed() {
        let (computer, session, block) = Computer::with_session("work").await;
        let mut first = computer.attached(&session, &block, (90, 20)).await;
        types_at_two_sizes(&mut first).await;
        first.handle.close();

        let session = computer.session_named("work").await;
        let block = session["windows"][0]["terminals"][0]["id"]
            .as_str()
            .expect("a terminal");
        let mut tab = computer
            .attached(session["id"].as_str().unwrap(), block, (100, 30))
            .await;
        seen(
            &mut tab,
            r"hello-42 size-90x20[\s\S]*now-100x30[\s\S]*ünï-日本-😀",
        )
        .await;
        computer.stop().await;
    }

    #[tokio::test]
    #[ignore = "needs the rex binary"]
    async fn says_what_a_program_reports_about_itself() {
        let (computer, session, block) = Computer::with_session("work").await;
        let tab = computer.attached(&session, &block, (100, 30)).await;
        let status = async || {
            let now = computer.session_named("work").await;
            now["windows"][0]["terminals"][0]["status"].clone()
        };
        type_line(
            &tab,
            r"printf '\033]7501;state=blocked:kind=question:app=deploy\033\\'; sleep 30",
        );
        until("the program to say it waits", async || {
            let status = status().await;
            matches(&status, &json!({ "state": "blocked", "app": "deploy" }))
                .then_some(())
                .ok_or(status)
        })
        .await;
        // What a program said stands until it says something else: ending it changes nothing by itself.
        tab.handle.send_data(vec![3]);
        type_line(&tab, r"printf '\033]7501;state=idle\033\\'");
        until("the program to say it is idle", async || {
            let status = status().await;
            (status["state"].as_str().unwrap_or("idle") == "idle")
                .then_some(())
                .ok_or(status)
        })
        .await;
        computer.stop().await;
    }

    #[tokio::test]
    #[ignore = "needs the rex binary"]
    async fn splits_a_terminal_on_the_side_asked_for() {
        let (computer, session, first) = Computer::with_session("work").await;
        let split = computer
            .act(json!({
                "kind": "rex", "action": "split", "session": session, "block": first, "direction": "left",
            }))
            .await;
        assert_matches(
            &split,
            json!({ "ok": true, "made": { "session": session } }),
        );
        let added = split["made"]["block"].as_str().expect("a terminal");
        assert_ne!(added, first);

        let window = computer.session_named("work").await["windows"][0].clone();
        let mut listed = strings(window["terminals"].as_array().unwrap(), "id");
        listed.sort();
        let mut expected = [first.clone(), added.to_string()];
        expected.sort();
        assert_eq!(listed, expected);
        // Side by side, the new terminal first.
        assert_matches(
            &window["layout"],
            json!({
                "direction": "horizontal",
                "first": { "terminal": added },
                "second": { "terminal": first },
            }),
        );
        computer.stop().await;
    }

    #[tokio::test]
    #[ignore = "needs the rex binary"]
    async fn tells_how_a_program_ended_and_gives_the_tab_a_new_shell_in_the_same_session() {
        let (computer, session, first) = Computer::with_session("work").await;
        let split = computer
            .act(json!({
                "kind": "rex", "action": "split", "session": session, "block": first, "direction": "left",
            }))
            .await;
        assert_eq!(split["ok"], true, "{split:#}");
        let window = computer.session_named("work").await["windows"][0].clone();
        let block = window["layout"]["first"]["terminal"]
            .as_str()
            .unwrap_or_else(|| panic!("no first terminal in {window:#}"))
            .to_string();

        let mut tab = computer.attached(&session, &block, (80, 24)).await;
        type_line(&tab, "exit 7");
        assert_matches(&tab.exit().await, json!({ "code": 7 }));

        // The tab remembers a terminal that is gone now.
        let mut again = computer.tab(
            json!({ "kind": "rex", "session": session, "block": block }),
            (80, 24),
        );
        let ready = again.message("ready").await;
        assert_eq!(ready["kept"]["session"], session.as_str());
        assert_ne!(ready["kept"]["block"], block.as_str());
        type_line(&again, "echo again-$((1+1))");
        seen(&mut again, "again-2").await;
        computer.stop().await;
    }

    #[tokio::test]
    #[ignore = "needs the rex binary"]
    async fn ends_a_session_under_the_tab_that_shows_it() {
        let (computer, _, _) = Computer::with_session("work").await;
        let (session, block) = computer.new_session("short-lived").await;
        let mut tab = computer.attached(&session, &block, (80, 24)).await;
        computer.end_session(&session).await;
        let exit = tab.exit().await;
        let message = exit["message"].as_str().unwrap_or_default();
        assert!(message.contains("closed on the Rex server"), "{exit:#}");
        let left = computer.labels().await;
        assert!(left.contains(&"work".to_string()), "{left:?}");
        assert!(!left.contains(&"short-lived".to_string()), "{left:?}");
        computer.stop().await;
    }

    #[tokio::test]
    #[ignore = "needs the rex binary"]
    async fn leaves_an_ended_session_ended_for_a_tab_that_comes_back_by_itself_and_starts_it_for_one_that_is_asked_for()
     {
        let (computer, session, block) = Computer::with_session("comes-back").await;
        computer.end_session(&session).await;
        let kept =
            json!({ "kind": "rex", "session": session, "name": "comes-back", "block": block });

        let mut gone = computer.tab_with(kept.clone(), (80, 24), json!({ "unattended": true }));
        let exit = gone.exit().await;
        // An ending, not a failure.
        assert_eq!(exit["reason"], "completed", "{exit:#}");
        let message = exit["message"].as_str().unwrap_or_default();
        assert!(message.contains("comes-back has ended"), "{exit:#}");
        assert_eq!(gone.find("ready"), None);
        let left = computer.labels().await;
        assert!(!left.contains(&"comes-back".to_string()), "{left:?}");

        let mut tab = computer.tab(kept, (80, 24));
        let ready = tab.message("ready").await;
        assert_eq!(ready["kept"]["name"], "comes-back");
        type_line(&tab, "echo back-$((20 + 3))");
        seen(&mut tab, "back-23").await;
        let again = computer.session_named("comes-back").await;
        computer.end_session(again["id"].as_str().unwrap()).await;
        computer.stop().await;
    }

    /// A tab's key for the session it starts is its own, made when it connects, so two
    /// tries with one key are what `src/rex/tests.rs` makes of the same case; here a second
    /// tab that asks is the other key.
    #[tokio::test]
    #[ignore = "needs the rex binary"]
    async fn starts_a_session_of_its_own_for_a_tab_that_asks_for_one_and_one_only_when_its_attach_is_tried_twice()
     {
        let (computer, _, _) = Computer::with_session("work").await;
        let before = strings(&computer.sessions().await, "id");
        let own = json!({ "kind": "rex", "startNew": true });

        let mut tab = computer.tab(own.clone(), (80, 24));
        let ready = tab.message("ready").await;
        let started = ready["kept"]["session"].as_str().expect("a session");
        assert!(!before.contains(&started.to_string()), "{ready:#}");
        // The server named it, and the tab is told the name.
        let name = ready["kept"]["name"].as_str().unwrap_or_default();
        assert!(!name.is_empty(), "{ready:#}");
        type_line(&tab, "echo own-$((30 + 4))");
        seen(&mut tab, "own-34").await;

        let mut other = computer.tab(own, (80, 24));
        let other_ready = other.message("ready").await;
        let other_started = other_ready["kept"]["session"].as_str().expect("a session");
        assert_ne!(other_started, started);

        let after = computer.sessions().await;
        let mut new: Vec<String> = strings(&after, "id")
            .into_iter()
            .filter(|id| !before.contains(id))
            .collect();
        new.sort();
        let mut expected = [started.to_string(), other_started.to_string()];
        expected.sort();
        assert_eq!(new, expected);
        let listed = after.iter().find(|session| session["id"] == started);
        assert_eq!(listed.map(|session| &session["label"]), Some(&json!(name)));
        for session in [started, other_started] {
            computer.end_session(session).await;
        }
        computer.stop().await;
    }

    #[tokio::test]
    #[ignore = "needs the rex binary"]
    async fn tells_a_tab_at_once_when_a_program_renames_its_session_and_reads_the_names_windows_and_terminals_were_given()
     {
        let (computer, session, block) = Computer::with_session("naming").await;
        let mut tab = computer.tab(
            json!({ "kind": "rex", "session": session, "name": "naming", "block": block }),
            (100, 30),
        );
        tab.message("ready").await;
        let current = async || computer.session(&session).await;
        let window_of = |session: &Value, block: &str| {
            session["windows"]
                .as_array()
                .unwrap()
                .iter()
                .find(|window| {
                    strings(window["terminals"].as_array().unwrap(), "id")
                        .contains(&block.to_string())
                })
                .unwrap_or_else(|| panic!("no window with {block} in {session:#}"))
                .clone()
        };
        let terminal_of = |window: &Value, block: &str| {
            window["terminals"]
                .as_array()
                .unwrap()
                .iter()
                .find(|terminal| terminal["id"] == block)
                .unwrap_or_else(|| panic!("no terminal {block} in {window:#}"))
                .clone()
        };

        // Nobody named anything yet: what Rex calls a window and a terminal is no name.
        let fresh = current().await;
        assert_eq!(fresh["windows"].as_array().map(Vec::len), Some(1));
        assert_eq!(fresh["windows"][0].get("named"), None, "{fresh:#}");
        assert_eq!(
            fresh["windows"][0]["terminals"][0].get("named"),
            None,
            "{fresh:#}"
        );

        // A program in the terminal names the session after what it is doing.
        type_line(
            &tab,
            "rex session rename 'fix-login-redirect'; echo renamed-$?",
        );
        seen(&mut tab, "renamed-0").await;
        let renamed = json!({ "op": "kept-session", "name": "fix-login-redirect" });
        tab.wait("the new name", |tab| tab.messages.contains(&renamed))
            .await;
        // Changes that come together are told together, a moment later at most.
        tab.wait("the change", |tab| {
            tab.messages.contains(&json!({ "op": "kept-session" }))
        })
        .await;
        assert_eq!(current().await["label"], "fix-login-redirect");

        // Reading the host is no news to the tab, or every reading would ask for the next.
        tokio::time::sleep(Duration::from_millis(600)).await;
        hear(&mut tab).await;
        let heard = tab.all("kept-session").len();
        for _ in 0..3 {
            current().await;
        }
        tokio::time::sleep(Duration::from_millis(900)).await;
        hear(&mut tab).await;
        assert_eq!(tab.all("kept-session").len(), heard, "{:#?}", tab.messages);

        // A window made with a name, and a terminal split off with one.
        type_line(
            &tab,
            "rex window new Tests; rex split --label Logs; echo made-$?",
        );
        seen(&mut tab, "made-0").await;
        until("the names to be read", async || {
            let now = current().await;
            let window = now["windows"]
                .as_array()
                .unwrap()
                .iter()
                .find(|window| window["named"] == true)
                .map(|window| window["label"].clone());
            let terminal = terminals(&now)
                .into_iter()
                .find(|terminal| terminal["named"] == true)
                .map(|terminal| terminal["label"].clone());
            (window == Some(json!("Tests")) && terminal == Some(json!("Logs")))
                .then_some(())
                .ok_or(now)
        })
        .await;
        let named = current().await;
        let first = window_of(&named, &block);
        assert_eq!(first.get("named"), None, "{first:#}");
        assert_eq!(terminal_of(&first, &block).get("named"), None, "{first:#}");

        // Named from here, and the names taken away again: both read as Rex's own afterwards.
        let rename_window = |name: &str| {
            computer.act(json!({
                "kind": "rex", "action": "rename-window", "session": session, "window": first["id"], "name": name,
            }))
        };
        let rename_terminal = |name: &str| {
            computer.act(json!({
                "kind": "rex", "action": "rename-terminal", "session": session, "block": block, "name": name,
            }))
        };
        assert_matches(&rename_window("api").await, json!({ "ok": true }));
        assert_matches(&rename_terminal("server").await, json!({ "ok": true }));
        let renamed = window_of(&current().await, &block);
        assert_eq!(renamed["id"], first["id"]);
        assert_matches(&renamed, json!({ "label": "api", "named": true }));
        assert_matches(
            &terminal_of(&renamed, &block),
            json!({ "label": "server", "named": true }),
        );
        rename_window("").await;
        rename_terminal("").await;
        let cleared = window_of(&current().await, &block);
        assert_eq!(cleared.get("named"), None, "{cleared:#}");
        let plain_terminal = terminal_of(&cleared, &block);
        assert_eq!(plain_terminal.get("named"), None, "{plain_terminal:#}");

        computer.end_session(&session).await;
        computer.stop().await;
    }

    #[tokio::test]
    #[ignore = "needs the rex binary"]
    async fn calls_a_program_by_the_name_it_was_started_by_and_shows_the_title_it_set_not_its_shells()
     {
        let (computer, session, block) = Computer::with_session("titles").await;
        let mut tab = computer.attached(&session, &block, (100, 30)).await;
        let only = async || computer.session(&session).await["windows"][0]["terminals"][0].clone();
        // Upstream's container gives its users bash; here the shell is the account's.
        let shell = computer.rex.shell();
        let at_its_prompt = async || {
            until("the shell to be the program", async || {
                let now = only().await;
                matches(&now, &json!({ "process": shell }))
                    .then_some(())
                    .ok_or(now)
            })
            .await;
        };

        // At its prompt the shell is the program, and its title says only where it is.
        at_its_prompt().await;
        assert_eq!(only().await.get("titled"), None);

        // A tool kept under its version number and started through a link: by the file's name it
        // would be called 2.1.340. It titles the terminal after its work, with a star ahead that
        // turns into a spinner while it is busy.
        type_line(
            &tab,
            "mkdir -p ~/tool/versions ~/tool/bin && cp /usr/bin/perl ~/tool/versions/2.1.340 && \
             ln -sf ~/tool/versions/2.1.340 ~/tool/bin/deployer && echo made-$?",
        );
        seen(&mut tab, "made-0").await;
        type_line(
            &tab,
            r#"~/tool/bin/deployer -e '$|=1; print "\e]2;\xe2\x9c\xb3 Roll out the edge\a"; my @f=("\xe2\xa0\x82","\xe2\xa0\x90"); for my $i (1..3000) { select(undef,undef,undef,0.2); print "\e]2;", $f[$i % 2], " Roll out the edge\a" }'"#,
        );
        let titled = json!({ "process": "deployer", "title": "Roll out the edge", "titled": true });
        until("the program and its title", async || {
            let now = only().await;
            matches(&now, &titled).then_some(()).ok_or(now)
        })
        .await;
        // The list can already reflect the title while its notification is still queued.
        tab.wait("the change", |tab| {
            tab.messages.contains(&json!({ "op": "kept-session" }))
        })
        .await;

        // The spinner turns five times a second: the same title, and no news for the window.
        tokio::time::sleep(Duration::from_millis(600)).await;
        hear(&mut tab).await;
        let heard = tab.all("kept-session").len();
        tokio::time::sleep(Duration::from_millis(1500)).await;
        hear(&mut tab).await;
        assert_eq!(tab.all("kept-session").len(), heard, "{:#?}", tab.messages);
        assert_matches(
            &only().await,
            json!({ "title": "Roll out the edge", "titled": true }),
        );

        // It ends, the shell writes its prompt's title again, and the list goes back to the shell.
        tab.handle.send_data(vec![3]);
        at_its_prompt().await;
        let after = only().await;
        assert_eq!(after.get("titled"), None, "{after:#}");
        let title = after["title"].as_str().unwrap_or_default();
        let user = computer.rex.user();
        assert!(title.starts_with(&format!("{user}@")), "{after:#}");

        computer.end_session(&session).await;
        computer.stop().await;
    }

    #[tokio::test]
    #[ignore = "needs the rex binary"]
    async fn opens_a_link_a_program_asks_for_where_the_window_is_and_tells_the_program_how_that_went()
     {
        let (computer, session, block) = Computer::with_session("links").await;
        let mut tab = computer.attached(&session, &block, (100, 30)).await;

        type_line(
            &tab,
            "rex open \"https://example.test/device?code=ABCD\"; echo opened-$?",
        );
        tab.wait("the link", |tab| tab.all("rex-open").len() == 1)
            .await;
        let first = tab.all("rex-open")[0].clone();
        assert_eq!(first["url"], "https://example.test/device?code=ABCD");
        tab.send(json!({ "op": "rex-open-result", "id": first["id"], "ok": true }));
        seen(&mut tab, "opened-0").await;

        // What a command-line tool starts as its browser ends up here too.
        type_line(
            &tab,
            "\"$BROWSER\" \"http://localhost:8976/callback\"; echo browser-$?",
        );
        tab.wait("the second link", |tab| tab.all("rex-open").len() == 2)
            .await;
        let second = tab.all("rex-open")[1].clone();
        assert_eq!(second["url"], "http://localhost:8976/callback");
        tab.send(json!({
            "op": "rex-open-result",
            "id": second["id"],
            "ok": false,
            "message": "Opening links is turned off here.",
        }));
        seen(&mut tab, "browser-[1-9]").await;
        assert!(
            plain(&tab.text()).contains("Opening links is turned off here."),
            "{:?}",
            tab.text()
        );

        // A window that attaches while a program waits for the person hears of it with the screen.
        type_line(
            &tab,
            r"printf '\033]7501;state=blocked:id=job:kind=permission:app=deploy\033\\'; sleep 30",
        );
        let waits = json!({ "state": "blocked", "kind": "permission", "app": "deploy" });
        until("the program to say it waits", async || {
            let status =
                computer.session(&session).await["windows"][0]["terminals"][0]["status"].clone();
            matches(&status, &waits).then_some(()).ok_or(status)
        })
        .await;
        let mut late = computer.attached(&session, &block, (100, 30)).await;
        let said = "\x1b]7501;state=blocked:id=job:kind=permission:app=deploy\x1b\\";
        late.wait("what the program reports", |late| {
            late.text().contains(said)
        })
        .await;
        // After the screen, which starts from a reset: a window forgets what it knew at a reset.
        let drawn = late.text();
        assert!(
            drawn.find("\x1b]7501;state=blocked") > drawn.find("\x1bc"),
            "{drawn:?}"
        );
        assert!(drawn.contains("\x1bc"), "{drawn:?}");

        computer.end_session(&session).await;
        computer.stop().await;
    }
}

mod a_host_whose_rex_server_is_not_running {
    use super::*;

    #[tokio::test]
    #[ignore = "needs the rex binary"]
    async fn gets_a_server_and_a_first_session_from_the_tab_that_wants_a_terminal_there() {
        let computer = Computer::start().await;
        assert_eq!(computer.environment().await["running"], false);
        // Without the tab's say-so nothing is started: what needs a server says there is none.
        let refused = computer
            .act(json!({ "kind": "rex", "action": "new-session" }))
            .await;
        assert_eq!(refused["ok"], false, "{refused:#}");
        let reason = refused["output"].as_str().unwrap_or_default();
        assert!(reason.contains("No Rex server is running"), "{refused:#}");
        assert!(!computer.rex.socket().exists());

        let mut tab = computer.tab(json!({ "kind": "rex" }), (80, 24));
        let ready = tab.message("ready").await;
        type_line(&tab, "echo first-$((2+3)) as $(whoami)");
        seen(&mut tab, &format!("first-5 as {}", computer.rex.user())).await;

        let found = computer.environment().await;
        assert_eq!(found["running"], true);
        let ids = strings(found["sessions"].as_array().unwrap(), "id");
        assert_eq!(ids, [ready["kept"]["session"].as_str().unwrap()]);

        // A second tab of the same kind joins that session's terminal and starts nothing.
        let mut second = computer.tab(json!({ "kind": "rex" }), (80, 24));
        let joined = second.message("ready").await;
        assert_matches(
            &joined["kept"],
            json!({ "session": ready["kept"]["session"], "block": ready["kept"]["block"] }),
        );
        assert_eq!(computer.sessions().await.len(), 1);
        computer.stop().await;
    }
}

mod an_ssh_server_that_allows_no_connections_to_unix_sockets {
    use super::*;

    const PASSWORD: &str = "nosock-pass";

    /// An sshd whose commands run on this machine, in the scratch environment and no other:
    /// a batch of probes is the only command it knows. It opens no channels to Unix sockets.
    async fn sshd(rex: &ScratchRex) -> TestServer {
        let mut spec = ServerSpec::new()
            .password(PASSWORD)
            .methods(&[russh::MethodKind::Password]);
        spec.refuse_direct_streamlocal = true;
        let shell = {
            let env = rex.env();
            let home = rex.home();
            move || {
                let mut shell = std::process::Command::new("sh");
                shell.arg("-s").env_clear().envs(&env).current_dir(&home);
                shell
            }
        };
        spec.exec_handler = Some(Arc::new(move |command, script| {
            if command != "sh -s" {
                return None;
            }
            let mut child = shell()
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .ok()?;
            child.stdin.take()?.write_all(script).ok()?;
            let ran = child.wait_with_output().ok()?;
            let code = ran.status.code().unwrap_or(1);
            Some((
                String::from_utf8_lossy(&ran.stdout).into_owned(),
                code as u32,
            ))
        }));
        start_sshd(spec).await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "needs the rex binary"]
    async fn is_named_as_the_reason_rex_cannot_be_reached() {
        let mut rex = ScratchRex::new();
        let sshd = sshd(&rex).await;
        // The backend's own computer has no Rex: all of it is on the host.
        let sandbox = support::start().await;
        let port = format!("  Port {}", sshd.port());
        sandbox.write_ssh_config(&["Host lab", "  HostName 127.0.0.1", "  User nosock", &port]);
        let mut link = Tab::dial(
            &sandbox.backend,
            json!({ "kind": "ssh", "target": "lab" }),
            PASSWORD,
        );
        let link_id = link.conn_id().await;
        let host = || EnvironmentSource::ssh(link_id.as_str());

        let started = act(
            &sandbox,
            host(),
            json!({ "kind": "rex", "action": "start-server" }),
        )
        .await;
        assert_eq!(started["ok"], true, "{started:#}");
        assert!(rex.socket().exists());
        let reading = read(&sandbox, host()).await;
        let problem = reading["problem"].as_str().unwrap_or_default();
        assert!(
            problem.contains("AllowStreamLocalForwarding"),
            "{reading:#}"
        );
        assert_matches(
            &reading["environment"],
            json!({ "running": true, "sessions": [] }),
        );

        let mut tab = Tab::open(
            &sandbox.backend,
            json!({ "kind": "ssh", "target": "lab", "environment": { "kind": "rex" } }),
            (80, 24),
            json!({}),
        );
        tab.password = PASSWORD.into();
        let exit = tab.exit().await;
        let message = exit["message"].as_str().unwrap_or_default();
        assert!(message.contains("AllowStreamLocalForwarding"), "{exit:#}");
        assert_eq!(tab.find("ready"), None);

        sandbox.stop().await;
        assert_eq!(rex.stop(), Vec::<u32>::new(), "processes left behind");
    }
}
