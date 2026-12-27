//! The cases of `tests/unit/client/rex-sessions.test.ts` that ask only what a session, a
//! window or a terminal is called and what its program reports.

use muxus_core::rex::{RexEnvironment, RexProgramStatus, RexSession, RexTerminalInfo, RexWindow};
use serde_json::{Value, json};

use super::fixtures::{single, single_json, terminal, terminal_json, window, with, work};
use crate::features::rex::info::{
    rex_most_urgent, rex_own_title, rex_status_hint, rex_status_label, rex_tab_title,
    rex_terminal_name, rex_waiting, rex_whereabouts, rex_window_name,
};

fn status(value: Value) -> RexProgramStatus {
    serde_json::from_value(value).unwrap()
}

fn name(terminal: &RexTerminalInfo) -> &str {
    rex_terminal_name(terminal, None)
}

fn name_in(window: &RexWindow) -> &str {
    rex_terminal_name(&window.terminals[0], Some(window))
}

// what the panel says about a terminal

#[test]
fn names_it_after_its_programs_title_then_the_program_then_rexs_own_name() {
    assert_eq!(
        name(&terminal(
            "a",
            json!({ "title": "notes.md", "process": "vim" })
        )),
        "notes.md"
    );
    assert_eq!(name(&terminal("a", json!({ "process": "vim" }))), "vim");
    assert_eq!(name(&terminal("a", json!({}))), "shell");
}

#[test]
fn does_not_take_a_shell_prompts_user_at_host_for_a_name_the_row_is_beneath_its_host_already() {
    for title in [
        "alice@build-01:~",
        "alice@build-01:~/projects",
        "alice@build-01: ~/src/edge",
        "root@db-01.prod.internal:/var/lib/postgresql",
        "alice@L-PF3RX2PK",
        " alice@build-01:~ ",
    ] {
        assert_eq!(
            name(&terminal("a", json!({ "title": title, "process": "zsh" }))),
            "zsh",
            "{title}"
        );
        assert_eq!(
            name(&terminal("a", json!({ "title": title }))),
            "shell",
            "{title}"
        );
    }
    // What a program says about itself stays, also when it names a host.
    for title in [
        "ssh alice@build-01",
        "vim notes@work.md",
        "cargo build --release",
        "htop",
        "alice@build-01: make test",
    ] {
        assert_eq!(
            name(&terminal("a", json!({ "title": title, "process": "zsh" }))),
            title
        );
    }
}

#[test]
fn calls_a_terminal_by_the_name_it_was_given_before_anything_its_program_says() {
    let logs = terminal(
        "a",
        json!({ "label": "Logs", "named": true, "title": "tail -f app.log", "process": "tail" }),
    );
    assert_eq!(name(&logs), "Logs");
    // A label Rex made up is no name: the program still says more.
    assert_eq!(
        name(&terminal(
            "a",
            json!({ "label": "shell", "process": "tail" })
        )),
        "tail"
    );
    // A terminal that has a named window to itself goes by the window's name.
    let tests = json!({
        "id": "window:t",
        "label": "Tests",
        "named": true,
        "terminals": [terminal_json("t", json!({ "process": "vitest" }))],
    });
    assert_eq!(name_in(&window(tests.clone())), "Tests");
    let shared = with(
        tests.clone(),
        json!({ "terminals": [
            terminal_json("t", json!({ "process": "vitest" })),
            terminal_json("u", json!({ "process": "zsh" })),
        ] }),
    );
    assert_eq!(name_in(&window(shared)), "vitest");
    // Its own name comes before the window's.
    let own = with(
        tests,
        json!({ "terminals": [terminal_json("t", json!({ "label": "Watcher", "named": true }))] }),
    );
    assert_eq!(name_in(&window(own)), "Watcher");
    // A window Rex named after its id gives no name.
    let unnamed = json!({
        "id": "window:u",
        "label": "Window ddea9ec8",
        "terminals": [terminal_json("t", json!({ "process": "zsh" }))],
    });
    assert_eq!(name_in(&window(unnamed)), "zsh");
}

#[test]
fn puts_a_given_name_in_the_tabs_title_in_place_of_the_program() {
    let mut session = work();
    session.windows[0].terminals[1] = terminal(
        "b",
        json!({ "label": "Server", "named": true, "process": "node" }),
    );
    session.windows[1].label = "Tests".into();
    session.windows[1].named = Some(true);
    let title = |window: usize, terminal: usize| {
        rex_tab_title(&session, &session.windows[window].terminals[terminal])
    };
    assert_eq!(title(0, 1), "work · Server");
    assert_eq!(title(1, 0), "work · Tests");
    assert_eq!(title(0, 0), "work · notes.md");
}

#[test]
fn calls_a_window_by_its_name_or_by_its_place_in_the_session() {
    let mut session = work();
    session.windows[0].label = "Window ddea9ec8".into();
    session.windows[1].label = "Tests".into();
    session.windows[1].named = Some(true);
    assert_eq!(rex_window_name(&session, &session.windows[0]), "Window 1");
    assert_eq!(rex_window_name(&session, &session.windows[1]), "Tests");
}

#[test]
fn says_in_a_tooltip_what_a_waiting_program_waits_for() {
    let hint = |value: Value| rex_status_hint(Some(&status(value)));
    assert_eq!(
        hint(json!({ "state": "blocked", "kind": "permission", "message": "Run the tests?" }))
            .as_deref(),
        Some("Waiting for your permission: Run the tests?")
    );
    assert_eq!(
        hint(json!({ "state": "blocked", "kind": "auth" })).as_deref(),
        Some("Waiting for you to sign in")
    );
    assert_eq!(
        hint(json!({ "state": "blocked", "kind": "question", "title": "Deploy" })).as_deref(),
        Some("Waiting for your answer: Deploy")
    );
    assert_eq!(
        hint(json!({ "state": "working", "kind": "permission", "title": "Building" })).as_deref(),
        Some("Building")
    );
    assert_eq!(hint(json!({ "state": "blocked" })), None);
    assert_eq!(rex_status_hint(None), None);
}

#[test]
fn titles_a_tab_after_the_session_and_the_terminal_too_when_there_are_several() {
    assert_eq!(
        rex_tab_title(&single(), &single().windows[0].terminals[0]),
        "deploys"
    );
    // By the title its program set, else by the program, else by Rex's name for it.
    let work = work();
    let title = |terminal: usize| rex_tab_title(&work, &work.windows[0].terminals[terminal]);
    assert_eq!(title(0), "work · notes.md");
    assert_eq!(title(1), "work · bash");
    assert_eq!(title(2), "work · logs");
}

/// A session of one terminal, and that terminal.
fn only(label: Option<&str>, extra: Value) -> (RexSession, RexTerminalInfo) {
    let only = terminal_json("x", extra);
    let mut session = with(
        single_json(),
        json!({ "windows": [{ "id": "window:9", "label": "w", "terminals": [only.clone()] }] }),
    );
    if let Some(label) = label {
        session["label"] = json!(label);
    }
    (
        serde_json::from_value(session).unwrap(),
        serde_json::from_value(only).unwrap(),
    )
}

#[test]
fn adds_what_the_program_calls_its_work_to_the_tab_of_a_session_with_one_terminal() {
    let titled = |extra: Value, label: &str| {
        let (session, only) = only(Some(label), with(json!({ "process": "tool" }), extra));
        rex_tab_title(&session, &only)
    };
    let forest = "polished-forest";
    assert_eq!(
        titled(
            json!({ "title": "Fix the login redirect", "titled": true }),
            forest
        ),
        "polished-forest · Fix the login redirect"
    );
    // A name it was given comes first.
    assert_eq!(
        titled(
            json!({ "label": "Review", "named": true, "title": "Fix the login redirect", "titled": true }),
            forest
        ),
        "polished-forest · Review"
    );
    // A program that named the session after its work says nothing new with its title.
    assert_eq!(
        titled(
            json!({ "title": "Fix the Login Redirect", "titled": true }),
            "fix the login redirect"
        ),
        "fix the login redirect"
    );
    // A shell at its prompt: the session's name is all there is to say.
    assert_eq!(
        titled(
            json!({ "title": "alice@build-01:~", "process": "zsh" }),
            forest
        ),
        "polished-forest"
    );
    assert_eq!(
        titled(json!({ "process": "zsh" }), forest),
        "polished-forest"
    );
}

#[test]
fn takes_a_title_for_a_name_by_who_set_it() {
    let own = |extra: Value| {
        let terminal = terminal("a", extra);
        rex_own_title(&terminal).map(str::to_owned)
    };
    // A program's title is its own, also when it looks like a prompt: a shell somewhere else.
    assert_eq!(
        own(json!({ "title": "alice@db-01:~", "titled": true })).as_deref(),
        Some("alice@db-01:~")
    );
    assert_eq!(
        own(json!({ "title": "~/src/edge", "titled": true })).as_deref(),
        Some("~/src/edge")
    );
    // A shell's only says where it is, as the directory beside it does.
    for title in [
        "alice@build-01:~",
        "alice@build-01",
        "~",
        "~/src/edge",
        "/var/log",
    ] {
        assert_eq!(own(json!({ "title": title })), None, "{title}");
    }
    // Unless somebody had it say more.
    assert_eq!(
        own(json!({ "title": "Server logs" })).as_deref(),
        Some("Server logs")
    );
    assert_eq!(
        own(json!({ "title": " make test " })).as_deref(),
        Some("make test")
    );
    assert_eq!(own(json!({ "title": "  " })), None);
    assert_eq!(own(json!({})), None);
}

#[test]
fn says_beside_a_session_with_one_terminal_what_the_terminal_is_called_or_its_program_and_where_it_runs()
 {
    let beside = |extra: Value| {
        let (session, only) = only(None, extra);
        rex_whereabouts(&session, Some(&only))
    };
    assert_eq!(
        beside(json!({ "process": "zsh", "cwd": "~/src", "title": "alice@build-01:~/src" })),
        "zsh · ~/src"
    );
    assert_eq!(
        beside(
            json!({ "process": "tool", "cwd": "~/src", "title": "Fix the login redirect", "titled": true })
        ),
        "Fix the login redirect · ~/src"
    );
    // The session's own name is on the row already.
    assert_eq!(
        beside(json!({ "process": "tool", "cwd": "~/src", "title": "Deploys", "titled": true })),
        "tool · ~/src"
    );
    assert_eq!(
        beside(json!({ "label": "Logs", "named": true, "process": "tail" })),
        "Logs"
    );
    assert_eq!(beside(json!({})), "");
    assert_eq!(rex_whereabouts(&single(), None), "");
}

#[test]
fn puts_a_programs_report_in_a_few_words() {
    let label = |value: Value| rex_status_label(Some(&status(value)));
    assert_eq!(
        label(json!({ "state": "blocked" })).as_deref(),
        Some("waiting for you")
    );
    assert_eq!(
        label(json!({ "state": "working" })).as_deref(),
        Some("working")
    );
    assert_eq!(
        label(json!({ "state": "working", "progress": 41.6 })).as_deref(),
        Some("working 42%")
    );
    assert_eq!(
        label(json!({ "state": "error" })).as_deref(),
        Some("failed")
    );
    assert_eq!(
        label(json!({ "state": "done", "progress": 100 })).as_deref(),
        Some("done")
    );
    assert_eq!(label(json!({ "state": "idle" })), None);
    assert_eq!(
        label(json!({ "state": "napping" })).as_deref(),
        Some("napping")
    );
    assert_eq!(rex_status_label(None), None);
}

#[test]
fn shows_for_a_session_the_report_that_needs_the_user_most() {
    let terminals = [
        terminal("a", json!({ "status": { "state": "working" } })),
        terminal(
            "b",
            json!({ "status": { "state": "blocked", "message": "Continue?" } }),
        ),
        terminal("c", json!({ "status": { "state": "idle" } })),
        terminal("d", json!({})),
    ];
    assert_eq!(
        rex_most_urgent(&terminals),
        Some(&status(
            json!({ "state": "blocked", "message": "Continue?" })
        ))
    );
    assert_eq!(rex_most_urgent(&terminals[2..]), None);
    let environment = RexEnvironment {
        version: None,
        running: true,
        sessions: vec![RexSession {
            id: "session:s".into(),
            label: "s".into(),
            windows: vec![RexWindow {
                id: "window:w".into(),
                label: "w".into(),
                terminals: terminals.to_vec(),
                ..RexWindow::default()
            }],
            ..RexSession::default()
        }],
    };
    assert_eq!(rex_waiting(&environment), 1);
}
