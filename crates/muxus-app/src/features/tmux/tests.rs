//! The cases of `tests/unit/client/tmux-sessions.test.ts` about what a host keeps sessions
//! in, what is remembered of it and what things are called. Its cases about opening a
//! session, splitting a pane and the questions are with `features::rex`, which does that for
//! both servers.

use muxus_core::tmux::{
    LayoutDirection, SessionLayout, SessionServer, TmuxEnvironment, TmuxPane, TmuxReadingResponse,
    TmuxSession, TmuxWindow,
};
use serde_json::{Value, json};

use super::names::*;
use super::records::*;

fn build() -> ListedHost {
    ListedHost::remote(
        "config:build-01",
        "build-01",
        json!({ "kind": "ssh", "target": "build-01", "useConfig": true }),
    )
}

/// Ids the way Muxus gives them to what a tmux server keeps: the server's start, then tmux's own.
fn id(own: &str) -> String {
    format!("1796800000{own}")
}

fn pane(own: &str, process: &str) -> TmuxPane {
    TmuxPane {
        id: id(own),
        label: process.into(),
        named: None,
        title: None,
        titled: None,
        process: Some(process.into()),
        cwd: None,
        columns: None,
        rows: None,
        status: None,
    }
}

fn window(own: &str, label: &str, terminals: Vec<TmuxPane>, layout: SessionLayout) -> TmuxWindow {
    TmuxWindow {
        id: id(own),
        label: label.into(),
        named: None,
        focused: None,
        terminals,
        layout: Some(layout),
    }
}

fn one(own: &str) -> SessionLayout {
    SessionLayout::Terminal { terminal: id(own) }
}

fn halves(direction: LayoutDirection, ratio: f64, first: &str, second: &str) -> SessionLayout {
    SessionLayout::Split {
        direction,
        ratio,
        first: Box::new(one(first)),
        second: Box::new(one(second)),
    }
}

/// A tmux session with one shell in the window in front, and a second window split in two.
fn deploy() -> TmuxSession {
    TmuxSession {
        id: id("$0"),
        label: "deploy".into(),
        server: Some(SessionServer::Tmux),
        active_window: Some(id("@0")),
        windows: vec![
            window("@0", "bash", vec![pane("%0", "bash")], one("%0")),
            window(
                "@1",
                "logs",
                vec![pane("%1", "tail"), pane("%2", "less")],
                halves(LayoutDirection::Horizontal, 0.6, "%1", "%2"),
            ),
        ],
    }
}

fn record(extra: Value) -> TmuxHostRecord {
    let mut base = json!({
        "key": "config:build-01",
        "label": "build-01",
        "profile": { "kind": "ssh", "target": "build-01", "useConfig": true },
        "running": false,
        "sessions": [],
        "seenAt": 1,
    });
    if let (Some(base), Some(extra)) = (base.as_object_mut(), extra.as_object()) {
        base.extend(extra.clone());
    }
    serde_json::from_value(base).expect("a record")
}

fn kept() -> Value {
    serde_json::to_value(deploy()).expect("a session")
}

// what a host keeps sessions in

#[test]
fn is_named_after_what_was_found_and_tmux_only_where_it_keeps_something_or_is_all_there_is() {
    assert_eq!(server_name(SessionServer::Tmux), "tmux");
    assert_eq!(server_name(SessionServer::Rex), "Rex");
    assert_eq!(kept_servers_label(None), "Rex");
    // A record from before tmux was read.
    assert_eq!(kept_servers_label(Some(&record(json!({})))), "Rex");
    let label = |extra: Value| kept_servers_label(Some(&record(extra)));
    assert_eq!(
        label(json!({ "servers": ["tmux"], "sessions": [kept()] })),
        "tmux"
    );
    assert_eq!(label(json!({ "servers": ["tmux"] })), "tmux");
    assert_eq!(label(json!({ "servers": ["rex", "tmux"] })), "Rex");
    assert_eq!(
        label(json!({ "servers": ["rex", "tmux"], "sessions": [kept()] })),
        "Rex and tmux"
    );
}

#[test]
fn lists_a_host_for_its_rex_and_for_its_tmux_only_when_that_keeps_a_session() {
    let listed = |extra: Value| record_listed(Some(&record(extra)));
    assert!(listed(json!({ "servers": ["rex"] })));
    assert!(!listed(json!({ "servers": ["tmux"] })));
    assert!(listed(json!({ "servers": ["tmux"], "sessions": [kept()] })));
    assert!(!listed(
        json!({ "servers": ["tmux"], "sessions": [kept()], "hidden": true })
    ));
    let mut tmux = TmuxEnvironment {
        version: None,
        sessions: Vec::new(),
        unsupported: None,
    };
    assert!(!tmux_listable(&tmux));
    tmux.sessions.push(deploy());
    assert!(tmux_listable(&tmux));
}

#[test]
fn offers_a_new_terminal_in_each_server_tabs_can_attach_to() {
    use SessionServer::{Rex, Tmux};
    let servers = |extra: Value| session_servers_of(Some(&record(extra)));
    assert_eq!(session_servers_of(None), []);
    assert_eq!(servers(json!({})), [Rex]);
    assert_eq!(servers(json!({ "servers": ["rex", "tmux"] })), [Rex, Tmux]);
    assert_eq!(servers(json!({ "servers": ["tmux"] })), [Tmux]);
    // A tmux older than control mode needs, and a host reached with the system's ssh: listed, not attached to.
    assert_eq!(
        servers(
            json!({ "servers": ["tmux"], "tmux": { "version": "2.9", "unsupported": "too old" } })
        ),
        []
    );
    assert_eq!(
        servers(json!({ "servers": ["rex", "tmux"], "systemOpenSsh": true })),
        [Rex]
    );
    assert_eq!(
        servers(json!({ "servers": ["rex", "tmux"], "hidden": true })),
        []
    );
}

#[test]
fn starts_tmux_with_its_first_session_and_rex_only_where_its_server_runs_or_can_be_started() {
    use SessionServer::{Rex, Tmux};
    let both = record(json!({ "servers": ["rex", "tmux"] }));
    assert_eq!(startable_servers_of(Some(&both), true), [Tmux]);
    let running = record(json!({ "servers": ["rex", "tmux"], "running": true }));
    assert_eq!(startable_servers_of(Some(&running), true), [Rex, Tmux]);
    assert_eq!(startable_servers_of(Some(&both), false), [Rex, Tmux]);
}

#[test]
fn puts_new_terminals_in_tmux_where_they_are_set_to_be_and_tmux_was_found() {
    use SessionServer::{Rex, Tmux};
    let both = record(json!({ "servers": ["rex", "tmux"] }));
    let plain = record(json!({ "key": "config:plain", "servers": ["rex"] }));
    assert_eq!(new_terminals_server(Some(&both), Some(Tmux)), Some(Tmux));
    assert_eq!(new_terminals_server(Some(&plain), Some(Tmux)), None);
    assert_eq!(new_terminals_server(None, Some(Tmux)), None);
    assert_eq!(new_terminals_server(Some(&both), Some(Rex)), Some(Rex));
    assert_eq!(new_terminals_server(Some(&plain), Some(Rex)), Some(Rex));
    // New terminals set to be ordinary ones, or to ask.
    assert_eq!(new_terminals_server(Some(&both), None), None);
}

// what is remembered of a host

#[test]
fn remembers_a_host_s_tmux_beside_what_is_known_of_its_rex() {
    let host = build();
    let found = TmuxFound::Found(TmuxEnvironment {
        version: Some("3.3a".into()),
        sessions: vec![deploy()],
        unsupported: None,
    });
    // A host nothing was known of.
    let Remembered::Record(first) = remember_tmux(&host, None, &found, 5_000) else {
        panic!("a record");
    };
    assert_eq!(
        serde_json::to_value(&*first).expect("json"),
        json!({
            "key": "config:build-01",
            "label": "build-01",
            "profile": { "kind": "ssh", "target": "build-01", "useConfig": true },
            "running": false,
            "servers": ["tmux"],
            "tmux": { "version": "3.3a" },
            "sessions": [kept()],
            "seenAt": 5_000,
        })
    );
    assert_eq!(first.tmux_sessions(), [deploy()]);
    assert_eq!(first.host(), host);
    // The same again within the minute is nothing to write; later only the time is.
    assert_eq!(
        remember_tmux(&host, Some(&first), &found, 20_000),
        Remembered::Unchanged
    );
    let Remembered::Record(later) = remember_tmux(&host, Some(&first), &found, 70_000) else {
        panic!("a record");
    };
    assert_eq!(later.seen_at, 70_000);

    // A host with Rex: what is Rex's stays as it was read, whatever it holds.
    let rex =
        json!({ "id": "session:1", "label": "work", "windows": [], "pinned": { "by": "rex" } });
    let known = record(json!({
        "running": true,
        "version": "0.9.1",
        "sessions": [rex],
        "sessionOrder": ["session:1", "gone"],
        "monitorSessions": true,
        "asks": true,
    }));
    let Remembered::Record(both) = remember_tmux(&host, Some(&known), &found, 5_000) else {
        panic!("a record");
    };
    assert_eq!(
        both.servers,
        Some(vec![SessionServer::Rex, SessionServer::Tmux])
    );
    assert_eq!(both.sessions, [rex.clone(), kept()]);
    assert_eq!(both.rest.get("version"), Some(&json!("0.9.1")));
    assert_eq!(both.session_order, Some(vec!["session:1".to_string()]));
    assert!(both.running && both.monitors() && both.asks == Some(true));
    assert_eq!(kept_servers_label(Some(&both)), "Rex and tmux");

    // tmux could not be asked just now: what was known of it stays.
    let Remembered::Record(unread) = remember_tmux(&host, Some(&both), &TmuxFound::Unread, 90_000)
    else {
        panic!("a record");
    };
    assert_eq!(unread.sessions, both.sessions);
    assert_eq!(unread.tmux, both.tmux);
    // tmux is gone from the host: Rex's record reads as it always did.
    let Remembered::Record(rex_only) =
        remember_tmux(&host, Some(&both), &TmuxFound::Absent, 90_000)
    else {
        panic!("a record");
    };
    assert_eq!(
        (rex_only.servers.clone(), rex_only.tmux.clone()),
        (None, None)
    );
    assert_eq!(rex_only.sessions, [rex]);
    // And a host that had only tmux is forgotten with it.
    assert_eq!(
        remember_tmux(&host, Some(&first), &TmuxFound::Absent, 90_000),
        Remembered::Forgotten
    );
    assert_eq!(
        remember_tmux(&host, None, &TmuxFound::Unread, 90_000),
        Remembered::Forgotten
    );
}

#[test]
fn reads_what_a_reading_found_and_watches_only_hosts_that_were_opted_in() {
    let environment = TmuxEnvironment {
        version: None,
        sessions: Vec::new(),
        unsupported: None,
    };
    let reading =
        |environment: Option<TmuxEnvironment>, problem: Option<&str>| TmuxReadingResponse {
            environment,
            problem: problem.map(str::to_owned),
        };
    assert_eq!(found_of(&reading(None, None)), (TmuxFound::Absent, None));
    assert_eq!(
        found_of(&reading(Some(environment.clone()), None)),
        (TmuxFound::Found(environment.clone()), None)
    );
    assert_eq!(
        found_of(&reading(Some(environment), Some("no server"))),
        (TmuxFound::Unread, Some("tmux: no server".into()))
    );

    let listed = record(json!({ "servers": ["tmux"], "sessions": [kept()] }));
    assert!(!keeps_current(Some(&listed), false));
    assert!(keeps_current(Some(&listed), true));
    let watched = listed.with_monitoring(true).expect("a change");
    assert_eq!(
        serde_json::to_value(&watched).expect("json")["monitorSessions"],
        json!(true)
    );
    assert!(keeps_current(Some(&watched), false));
    assert_eq!(watched.with_monitoring(true), None);
    assert_eq!(watched.with_monitoring(false), Some(listed.clone()));
    // Nothing to list, taken out of the list, or reached with the system's ssh: not watched.
    assert!(!keeps_current(
        Some(&record(
            json!({ "servers": ["tmux"], "monitorSessions": true })
        )),
        true
    ));
    assert!(!keeps_current(None, true));
    let system =
        record(json!({ "servers": ["tmux"], "sessions": [kept()], "systemOpenSsh": true }));
    assert!(!keeps_current(Some(&system), true));

    // The person's own order of the sessions, then the ones that arrived since.
    let mut second = deploy();
    second.id = id("$1");
    second.label = "logs".into();
    let arranged = record(json!({
        "servers": ["tmux"],
        "sessions": [kept(), serde_json::to_value(&second).expect("json")],
        "sessionOrder": [id("$1")],
    }));
    let labels: Vec<String> = arranged
        .tmux_sessions()
        .into_iter()
        .map(|s| s.label)
        .collect();
    assert_eq!(labels, ["logs", "deploy"]);

    assert_eq!(
        nothing_listed(&build(), Some(&record(json!({ "servers": ["tmux"] })))),
        "tmux keeps no session on build-01, and Rex is not installed there."
    );
    assert_eq!(
        nothing_listed(&ListedHost::local(), None),
        "Neither Rex nor tmux is installed on this computer."
    );
}

// what the lists and the tabs call things

#[test]
fn calls_a_pane_by_its_window_s_name_its_program_s_title_or_its_program() {
    let mut session = deploy();
    let shell = session.windows[0].terminals[0].clone();
    assert_eq!(tab_title(&session, &shell), "deploy · bash");
    assert_eq!(window_name(&session, &session.windows[1]), "Window 2");
    // A title that only says where the shell is says nothing a list does not.
    let mut titled = shell.clone();
    titled.title = Some("clab@build-01: ~/src".into());
    assert_eq!(own_title(&titled), None);
    titled.title = Some("~/src".into());
    assert_eq!(own_title(&titled), None);
    titled.titled = Some(true);
    assert_eq!(own_title(&titled), Some("~/src"));
    titled.titled = None;
    titled.title = Some("make test".into());
    assert_eq!(terminal_name(&titled, None), "make test");
    assert_eq!(terminal_name(&shell, None), "bash");
    // A window with a name of its own names the pane that has it to itself.
    session.windows[0].named = Some(true);
    session.windows[0].label = "Tests".into();
    assert_eq!(given_name(&shell, Some(&session.windows[0])), Some("Tests"));
    assert_eq!(tab_title(&session, &shell), "deploy · Tests");
    assert_eq!(window_name(&session, &session.windows[0]), "Tests");
    assert_eq!(
        given_name(&session.windows[1].terminals[0], Some(&session.windows[1])),
        None
    );
    // A session of one pane needs no telling, and where it runs tells it from its neighbours.
    let mut only = deploy();
    only.windows.truncate(1);
    only.windows[0].terminals[0].cwd = Some("/srv/app".into());
    assert_eq!(tab_title(&only, &only.windows[0].terminals[0]), "deploy");
    assert_eq!(
        whereabouts(&only, only.windows[0].terminals.first()),
        "bash · /srv/app"
    );
    assert_eq!(whereabouts(&only, None), "");
}
