//! `tests/unit/client/rex-host-records.test.ts`.

use muxus_core::protocol::SshProfile;
use muxus_core::rex::{RexEnvironment, RexSession};
use muxus_session::{Backend, BackendOptions};
use serde_json::{Value, json};

use super::fixtures::{build, local, with};
use super::{BLUE, GREEN};
use crate::features::environments::model::EnvironmentHost;
use crate::features::rex::hosts::{
    Found, HOSTS_STORAGE_NAME, KeptFound, PlaceEdge, Rehydrated, RexHostRecord, RexHosts, RexLink,
    RexLinkReason, RexLinkState, order_rex_sessions, read_stored_hosts, rex_record_host,
    write_stored_hosts,
};
use crate::features::tmux::records::TmuxHostRecord;

/// 2026-12-08T10:00:00Z, the time the cases start at.
const NOW: i64 = 1796724000000;

fn session_json(id: &str) -> Value {
    json!({
        "id": format!("session:{id}"),
        "label": id,
        "windows": [{
            "id": format!("window:{id}"),
            "label": "w",
            "terminals": [{ "id": format!("block:{id}"), "label": "shell" }],
            "layout": { "terminal": format!("block:{id}") },
        }],
    })
}

fn session(id: &str) -> RexSession {
    serde_json::from_value(session_json(id)).unwrap()
}

fn rex_of(sessions: &[&str]) -> RexEnvironment {
    RexEnvironment {
        version: None,
        running: true,
        sessions: sessions.iter().map(|id| session(id)).collect(),
    }
}

fn found(sessions: &[&str]) -> KeptFound {
    read(rex_of(sessions))
}

fn read(rex: RexEnvironment) -> KeptFound {
    KeptFound {
        rex: Found::Read(rex),
        ..KeptFound::default()
    }
}

fn versioned(sessions: &[&str], version: &str) -> KeptFound {
    read(RexEnvironment {
        version: Some(version.into()),
        ..rex_of(sessions)
    })
}

fn ssh(key: &str, label: &str, profile: SshProfile) -> EnvironmentHost {
    EnvironmentHost {
        key: key.into(),
        label: label.into(),
        profile: Some(profile),
        ..EnvironmentHost::default()
    }
}

const BUILD: &str = "config:build-01";

fn build_profile() -> Value {
    json!({ "kind": "ssh", "target": "build-01", "useConfig": true })
}

fn written(record: &RexHostRecord) -> Value {
    serde_json::to_value(record).unwrap()
}

fn record_of(rex: &RexHosts, key: &str) -> Value {
    written(&rex.hosts[key])
}

fn link(state: RexLinkState, reason: Option<RexLinkReason>, problem: Option<&str>) -> RexLink {
    RexLink {
        state,
        reason,
        problem: problem.map(str::to_owned),
    }
}

// the hosts Rex was found on

#[test]
fn are_kept_with_their_sessions_in_the_order_they_were_found() {
    let mut rex = RexHosts::default();
    rex.remember(&build(), &versioned(&["work"], "1.0.2"), NOW);
    rex.remember(&local(), &found(&[]), NOW);
    assert_eq!(rex.order, [BUILD, "local"]);
    assert_eq!(
        record_of(&rex, BUILD),
        json!({
            "key": BUILD,
            "label": "build-01",
            "profile": build_profile(),
            "color": GREEN,
            "version": "1.0.2",
            "running": true,
            "sessions": [session_json("work")],
            "seenAt": NOW,
        })
    );
    assert_eq!(
        record_of(&rex, "local"),
        json!({ "key": "local", "label": "This computer", "running": true, "sessions": [], "seenAt": NOW })
    );

    // Read again: the place in the list stays, the sessions follow.
    rex.remember(&build(), &found(&["work", "logs"]), NOW);
    assert_eq!(rex.order, [BUILD, "local"]);
    assert_eq!(rex.hosts[BUILD].sessions.len(), 2);
    assert_eq!(rex.hosts[BUILD].version, None);
}

#[test]
fn follow_the_host_when_it_was_renamed_or_recoloured() {
    let mut rex = RexHosts::default();
    rex.remember(&build(), &found(&[]), NOW);
    let renamed = EnvironmentHost {
        label: "builder".into(),
        color: None,
        system_open_ssh: Some(true),
        ..build()
    };
    rex.remember(&renamed, &found(&[]), NOW);
    assert_eq!(rex.hosts[BUILD].label, "builder");
    assert_eq!(record_of(&rex, BUILD)["systemOpenSsh"], json!(true));
    assert_eq!(rex.hosts[BUILD].color, None);
}

#[test]
fn are_not_written_again_for_a_reading_that_says_the_same_but_for_the_minute_it_was_read_in() {
    let mut rex = RexHosts::default();
    rex.remember(&build(), &found(&["work"]), NOW);
    let first = rex.hosts.clone();
    let seen = first[BUILD].seen_at;

    assert!(!rex.remember(&build(), &found(&["work"]), NOW + 4_000));
    assert_eq!(rex.hosts, first);

    assert!(rex.remember(&build(), &found(&["work"]), NOW + 64_000));
    assert_eq!(rex.hosts[BUILD].seen_at, seen + 64_000);

    // A change is kept at once.
    assert!(rex.remember(&build(), &found(&["work", "logs"]), NOW + 65_000));
    assert_eq!(rex.hosts[BUILD].seen_at, seen + 65_000);
}

#[test]
fn keep_what_the_person_chose_for_them_across_readings() {
    let mut rex = RexHosts::default();
    rex.remember(&build(), &found(&["work"]), NOW);
    rex.set_hidden(BUILD, true);
    rex.set_asks(BUILD, true);
    rex.remember(&build(), &found(&["work", "logs"]), NOW);
    assert_eq!(record_of(&rex, BUILD)["hidden"], json!(true));
    assert_eq!(record_of(&rex, BUILD)["asks"], json!(true));

    rex.set_hidden(BUILD, false);
    rex.set_asks(BUILD, false);
    let record = record_of(&rex, BUILD);
    assert!(record.get("hidden").is_none());
    assert!(record.get("asks").is_none());
}

#[test]
fn change_nothing_where_nothing_changes() {
    let mut rex = RexHosts::default();
    rex.remember(&build(), &found(&[]), NOW);
    let before = rex.clone();
    assert!(!rex.set_hidden(BUILD, false));
    assert!(!rex.set_asks(BUILD, false));
    assert!(!rex.set_collapsed(BUILD, false));
    assert!(!rex.set_hidden("config:unknown", true));
    assert!(!rex.set_asks("config:unknown", true));
    assert!(!rex.forget("config:unknown"));
    assert_eq!(rex.hosts, before.hosts);
    assert_eq!(rex.collapsed, before.collapsed);
    assert_eq!(rex.order, before.order);

    let timed_out = || {
        link(
            RexLinkState::Offline,
            Some(RexLinkReason::Unreachable),
            Some("timed out"),
        )
    };
    assert!(rex.set_link(BUILD, timed_out()));
    assert!(!rex.set_link(BUILD, timed_out()));
    assert!(rex.set_link(
        BUILD,
        link(
            RexLinkState::Offline,
            Some(RexLinkReason::Unreachable),
            Some("no route to host"),
        ),
    ));
    let login = link(RexLinkState::Offline, Some(RexLinkReason::Login), None);
    assert!(rex.set_link(BUILD, login.clone()));
    assert_eq!(rex.links[BUILD], login);
}

#[test]
fn are_forgotten_with_everything_said_about_them() {
    let mut rex = RexHosts::default();
    rex.remember(&build(), &found(&[]), NOW);
    rex.remember(&local(), &found(&[]), NOW);
    rex.set_collapsed(BUILD, true);
    rex.set_collapsed("local", true);
    rex.set_link(BUILD, RexLink::new(RexLinkState::Live));
    assert!(rex.forget(BUILD));
    assert_eq!(rex.hosts.keys().collect::<Vec<_>>(), ["local"]);
    assert_eq!(rex.hosts["local"].key, "local");
    assert_eq!(rex.order, ["local"]);
    assert_eq!(rex.collapsed, ["local"]);
    assert!(rex.links.is_empty());
}

#[test]
fn fold_and_unfold() {
    let mut rex = RexHosts::default();
    rex.set_collapsed(BUILD, true);
    rex.set_collapsed(BUILD, true);
    assert_eq!(rex.collapsed, [BUILD]);
    rex.set_collapsed(BUILD, false);
    assert!(rex.collapsed.is_empty());
}

#[test]
fn remember_the_folds_of_a_few_hundred_rows_and_let_go_of_the_oldest_beyond() {
    let mut rex = RexHosts::default();
    for index in 0..502 {
        rex.set_collapsed(&format!("ssh:host-{index}"), true);
    }
    assert_eq!(rex.collapsed.len(), 500);
    assert_eq!(rex.collapsed[0], "ssh:host-2");
    assert_eq!(rex.collapsed.last().unwrap(), "ssh:host-501");
}

#[test]
fn move_to_the_saved_host_when_a_typed_one_is_saved() {
    let typed = ssh(
        "target:alice@devbox",
        "alice@devbox",
        SshProfile::new("alice@devbox"),
    );
    let saved = EnvironmentHost {
        color: Some(BLUE.into()),
        ..ssh("ssh:devbox", "devbox", SshProfile::new("devbox"))
    };
    let mut rex = RexHosts::default();
    rex.remember(&local(), &found(&[]), NOW);
    rex.remember(&typed, &versioned(&["debug"], "1.0.2"), NOW);
    rex.remember(&build(), &found(&[]), NOW);
    rex.set_asks(&typed.key, true);
    rex.set_hidden(&typed.key, true);
    rex.set_collapsed(&typed.key, true);
    rex.set_link(&typed.key, RexLink::new(RexLinkState::Live));
    let seen = rex.hosts[&typed.key].seen_at;

    assert!(rex.adopt(&typed.key, &saved));
    // In its place, with what was read of it; shown again, and read again from there on.
    assert_eq!(rex.order, ["local", "ssh:devbox", BUILD]);
    assert!(!rex.hosts.contains_key(&typed.key));
    assert_eq!(
        record_of(&rex, "ssh:devbox"),
        json!({
            "key": "ssh:devbox",
            "label": "devbox",
            "profile": { "kind": "ssh", "target": "devbox" },
            "color": BLUE,
            "version": "1.0.2",
            "running": true,
            "sessions": [session_json("debug")],
            "seenAt": seen,
            "asks": true,
        })
    );
    assert!(rex.collapsed.is_empty());
    assert!(rex.links.is_empty());
}

#[test]
fn keep_what_was_read_of_the_saved_host_itself_when_both_were() {
    let typed = ssh("target:build-01", "build-01", SshProfile::new("build-01"));
    let mut rex = RexHosts::default();
    rex.remember(&build(), &found(&["work"]), NOW);
    rex.remember(&typed, &found(&["old"]), NOW);
    let kept = rex.hosts[BUILD].clone();

    assert!(rex.adopt(&typed.key, &build()));
    assert_eq!(rex.order, [BUILD]);
    assert_eq!(rex.hosts.len(), 1);
    assert_eq!(rex.hosts[BUILD], kept);

    // Nothing to move: an unknown host, or a host onto itself.
    let before = rex.clone();
    assert!(!rex.adopt("target:unknown", &build()));
    assert!(!rex.adopt(BUILD, &build()));
    assert_eq!(rex.hosts, before.hosts);
    assert_eq!(rex.order, before.order);
}

#[test]
fn drop_the_oldest_beyond_two_hundred() {
    let mut rex = RexHosts::default();
    for index in 0..203 {
        let host = EnvironmentHost {
            key: format!("config:host-{index}"),
            label: format!("host-{index}"),
            ..build()
        };
        rex.remember(&host, &found(&[]), NOW);
    }
    assert_eq!(rex.order.len(), 200);
    assert_eq!(rex.order[0], "config:host-3");
    assert_eq!(rex.hosts.len(), 200);
    assert!(!rex.hosts.contains_key("config:host-0"));
}

#[test]
fn stand_for_the_host_again_to_connect_to_it() {
    let mut rex = RexHosts::default();
    let system = EnvironmentHost {
        system_open_ssh: Some(true),
        ..build()
    };
    rex.remember(&system, &found(&["work"]), NOW);
    rex.remember(&local(), &found(&[]), NOW);
    assert_eq!(rex_record_host(&rex.hosts[BUILD]), system);
    assert_eq!(rex_record_host(&rex.hosts["local"]), local());
}

// the order of a host's sessions

fn ids(rex: &RexHosts, key: &str) -> Vec<String> {
    let record = &rex.hosts[key];
    order_rex_sessions(&record.sessions, record.session_order.as_deref())
        .into_iter()
        .map(|entry| entry.id.clone())
        .collect()
}

#[test]
fn is_the_servers_until_a_session_is_moved() {
    let mut rex = RexHosts::default();
    rex.remember(&build(), &found(&["work", "test", "logs"]), NOW);
    assert!(record_of(&rex, BUILD).get("sessionOrder").is_none());
    assert_eq!(
        ids(&rex, BUILD),
        ["session:work", "session:test", "session:logs"]
    );
    let listed = [session("a"), session("b")];
    assert_eq!(
        order_rex_sessions(&listed, Some(&[])),
        listed.iter().collect::<Vec<_>>()
    );
}

#[test]
fn puts_a_session_before_or_after_another() {
    let mut rex = RexHosts::default();
    rex.remember(&build(), &found(&["work", "test", "logs"]), NOW);
    rex.place_session(BUILD, "session:logs", "session:work", PlaceEdge::Before);
    assert_eq!(
        ids(&rex, BUILD),
        ["session:logs", "session:work", "session:test"]
    );
    rex.place_session(BUILD, "session:logs", "session:test", PlaceEdge::After);
    assert_eq!(
        ids(&rex, BUILD),
        ["session:work", "session:test", "session:logs"]
    );
    rex.place_session(BUILD, "session:work", "session:test", PlaceEdge::After);
    assert_eq!(
        ids(&rex, BUILD),
        ["session:test", "session:work", "session:logs"]
    );
    // What the server lists is left as it was read.
    let read: Vec<&str> = rex.hosts[BUILD]
        .sessions
        .iter()
        .map(|entry| entry.id.as_str())
        .collect();
    assert_eq!(read, ["session:work", "session:test", "session:logs"]);
}

#[test]
fn changes_nothing_for_a_move_that_goes_nowhere() {
    let mut rex = RexHosts::default();
    rex.remember(&build(), &found(&["work", "test"]), NOW);
    let before = rex.hosts.clone();
    for (key, session, target, edge) in [
        (BUILD, "session:work", "session:work", PlaceEdge::Before),
        (BUILD, "session:work", "session:test", PlaceEdge::Before),
        (BUILD, "session:test", "session:work", PlaceEdge::After),
        (BUILD, "session:gone", "session:work", PlaceEdge::Before),
        (BUILD, "session:work", "session:gone", PlaceEdge::Before),
        (
            "config:nowhere",
            "session:work",
            "session:test",
            PlaceEdge::After,
        ),
    ] {
        assert!(!rex.place_session(key, session, target, edge));
    }
    assert_eq!(rex.hosts, before);
}

#[test]
fn holds_across_readings_with_a_new_session_after_the_others_and_an_ended_one_let_go() {
    let mut rex = RexHosts::default();
    rex.remember(&build(), &found(&["work", "test", "logs"]), NOW);
    rex.place_session(BUILD, "session:logs", "session:work", PlaceEdge::Before);

    rex.remember(&build(), &found(&["work", "test", "logs", "new"]), NOW);
    assert_eq!(
        ids(&rex, BUILD),
        [
            "session:logs",
            "session:work",
            "session:test",
            "session:new"
        ]
    );

    rex.remember(&build(), &found(&["work", "logs", "new"]), NOW);
    assert_eq!(
        rex.hosts[BUILD].session_order.as_deref().unwrap(),
        ["session:logs", "session:work"]
    );
    assert_eq!(
        ids(&rex, BUILD),
        ["session:logs", "session:work", "session:new"]
    );

    // The last arranged session ends: nothing is left to arrange.
    rex.remember(&build(), &found(&["new"]), NOW);
    assert!(record_of(&rex, BUILD).get("sessionOrder").is_none());
}

#[test]
fn outlasts_a_server_that_stopped_and_came_back() {
    let mut rex = RexHosts::default();
    rex.remember(&build(), &found(&["work", "test"]), NOW);
    rex.place_session(BUILD, "session:test", "session:work", PlaceEdge::Before);
    let stopped = read(RexEnvironment {
        running: false,
        ..rex_of(&[])
    });
    rex.remember(&build(), &stopped, NOW);
    assert_eq!(
        rex.hosts[BUILD].session_order.as_deref().unwrap(),
        ["session:test", "session:work"]
    );
    rex.remember(&build(), &found(&["work", "test"]), NOW);
    assert_eq!(ids(&rex, BUILD), ["session:test", "session:work"]);
}

#[test]
fn moves_with_a_typed_host_that_is_saved() {
    let typed = ssh(
        "target:alice@devbox",
        "alice@devbox",
        SshProfile::new("alice@devbox"),
    );
    let saved = ssh("ssh:devbox", "devbox", SshProfile::new("devbox"));
    let mut rex = RexHosts::default();
    rex.remember(&typed, &found(&["work", "test"]), NOW);
    rex.place_session(
        &typed.key,
        "session:test",
        "session:work",
        PlaceEdge::Before,
    );
    rex.adopt(&typed.key, &saved);
    assert_eq!(ids(&rex, "ssh:devbox"), ["session:test", "session:work"]);
}

// the list kept between runs

fn record(key: &str) -> Value {
    json!({ "key": key, "label": key, "running": true, "sessions": [session_json("work")], "seenAt": 1 })
}

fn item(state: &Value, version: u32) -> String {
    json!({ "state": state, "version": version }).to_string()
}

fn hosts_of(rex: &RexHosts) -> Value {
    Value::Object(
        rex.hosts
            .iter()
            .map(|(key, record)| (key.clone(), written(record)))
            .collect(),
    )
}

#[test]
fn holds_the_hosts_their_order_and_what_is_folded_but_not_how_they_are_connected() {
    let mut rex = RexHosts::default();
    rex.remember(&build(), &found(&["work"]), NOW);
    rex.set_collapsed(BUILD, true);
    rex.set_link(BUILD, RexLink::new(RexLinkState::Live));
    let stored: Value = serde_json::from_str(&rex.stored()).unwrap();
    assert_eq!(
        stored,
        json!({
            "state": { "hosts": hosts_of(&rex), "order": [BUILD], "collapsed": [BUILD] },
            "version": 2,
        })
    );
}

#[test]
fn starts_empty_from_the_first_shape_which_only_named_the_hosts() {
    let empty = RexHosts::default();
    let mut first = RexHosts::default();
    let taken = first.rehydrate(Some(&item(&json!({ "keys": ["local", BUILD] }), 1)));
    assert_eq!(first, empty);
    // What was migrated is written again in today's shape.
    assert!(taken.migrated);
    assert_eq!(
        serde_json::from_str::<Value>(&first.stored()).unwrap(),
        json!({ "state": { "hosts": {}, "order": [], "collapsed": [] }, "version": 2 })
    );
    assert_eq!(RexHosts::from_stored(Some(&item(&Value::Null, 2))), empty);

    let saved =
        json!({ "hosts": { "local": record("local") }, "order": ["local"], "collapsed": [] });
    let mut kept = RexHosts::default();
    assert_eq!(
        kept.rehydrate(Some(&item(&saved, 2))),
        Rehydrated {
            changed: true,
            migrated: false
        }
    );
    assert_eq!(hosts_of(&kept), saved["hosts"]);
    assert_eq!(kept.order, ["local"]);
    // The same list from the shape before says nothing of the hosts.
    assert_eq!(RexHosts::from_stored(Some(&item(&saved, 1))), empty);
}

#[test]
fn takes_in_only_what_it_can_list() {
    let mut current = RexHosts::default();
    current.set_link(BUILD, RexLink::new(RexLinkState::Live));
    let links = current.links.clone();
    let saved = json!({
        "hosts": {
            "local": with(record("local"), json!({ "asks": true })),
            "config:broken": { "key": "config:broken", "label": "broken", "sessions": "none" },
            "config:mismatch": record("config:other"),
            "config:orphan": record("config:orphan"),
        },
        "order": ["config:missing", "local", "config:broken", "config:mismatch"],
        "collapsed": ["local", "config:broken", "config:gone"],
    });
    let mut merged = current.clone();
    merged.rehydrate(Some(&item(&saved, 2)));
    assert_eq!(merged.order, ["local"]);
    assert_eq!(
        hosts_of(&merged),
        json!({ "local": with(record("local"), json!({ "asks": true })) })
    );
    // Any row folds, not only a host Rex was found on: a host with nothing but tabs beneath it too.
    assert_eq!(merged.collapsed, ["local", "config:broken", "config:gone"]);
    assert_eq!(merged.links, links);

    // An order of sessions that is no list of names is let go, and the host is kept.
    let saved = json!({
        "hosts": {
            "local": with(record("local"), json!({ "sessionOrder": ["session:work"] })),
            "config:odd": with(record("config:odd"), json!({ "sessionOrder": { "0": "session:work" } })),
            "config:mixed": with(record("config:mixed"), json!({ "sessionOrder": ["session:work", 7] })),
        },
        "order": ["local", "config:odd", "config:mixed"],
        "collapsed": [],
    });
    let arranged = RexHosts::from_stored(Some(&item(&saved, 2)));
    assert_eq!(
        hosts_of(&arranged),
        json!({
            "local": with(record("local"), json!({ "sessionOrder": ["session:work"] })),
            "config:odd": record("config:odd"),
            "config:mixed": record("config:mixed"),
        })
    );

    // Nothing saved, or something else entirely.
    let empty = RexHosts::default();
    assert_eq!(RexHosts::from_stored(None), empty);
    assert_eq!(
        RexHosts::from_stored(Some(&item(
            &json!({ "hosts": [], "order": "x", "collapsed": 3 }),
            2
        ))),
        empty
    );
    // Text that is no JSON leaves the list as it is.
    let mut kept = merged.clone();
    assert_eq!(kept.rehydrate(Some("{")), Rehydrated::default());
    assert_eq!(kept, merged);
}

// what another window wrote

#[test]
fn is_taken_over_while_the_connections_this_window_holds_stay_its_own() {
    let mut rex = RexHosts::default();
    rex.remember(&build(), &found(&["work"]), NOW);
    rex.set_link(BUILD, RexLink::new(RexLinkState::Live));

    // The other window found Rex on this computer too, and took build-01 out of its sidebar.
    let theirs = json!({
        "hosts": {
            BUILD: with(record_of(&rex, BUILD), json!({ "hidden": true })),
            "local": { "key": "local", "label": "This computer", "running": true, "sessions": [session_json("notes")], "seenAt": 1 },
        },
        "order": [BUILD, "local"],
        "collapsed": ["local"],
    });
    let taken = rex.rehydrate(Some(&item(&theirs, 2)));
    // Taken over as it is stored: nothing is to be written again.
    assert_eq!(
        taken,
        Rehydrated {
            changed: true,
            migrated: false
        }
    );
    assert_eq!(rex.order, [BUILD, "local"]);
    assert_eq!(rex.hosts[BUILD].hidden, Some(true));
    assert_eq!(rex.collapsed, ["local"]);
    assert_eq!(rex.links[BUILD], RexLink::new(RexLinkState::Live));
    assert_eq!(
        serde_json::from_str::<Value>(&rex.stored()).unwrap()["state"],
        theirs
    );
}

// The list in the file the Electron build keeps it in.

#[test]
fn is_kept_in_the_client_state_under_the_name_the_persisted_store_has() {
    let data = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let backend =
        Backend::start_blocking(BackendOptions::sandbox(data.path(), home.path())).unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        assert_eq!(read_stored_hosts(&backend).await.unwrap(), None);
        let mut rex = RexHosts::default();
        rex.remember(&build(), &versioned(&["work"], "1.0.2"), NOW);
        rex.set_collapsed(BUILD, true);
        rex.set_link(BUILD, RexLink::new(RexLinkState::Live));
        write_stored_hosts(&backend, &rex.stored()).await.unwrap();

        let stored = backend.client_state_item(HOSTS_STORAGE_NAME).await.unwrap();
        assert_eq!(stored.as_deref(), Some(rex.stored().as_str()));
        let read = RexHosts::from_stored(read_stored_hosts(&backend).await.unwrap().as_deref());
        assert_eq!(read.hosts, rex.hosts);
        assert_eq!(read.order, rex.order);
        assert_eq!(read.collapsed, rex.collapsed);
        assert!(read.links.is_empty());
    });
}

#[test]
fn a_record_is_the_json_the_tmux_half_reads_and_writes() {
    let stored = json!({
        "key": BUILD,
        "label": "build-01",
        "profile": build_profile(),
        "wsl": "Ubuntu",
        "color": GREEN,
        "systemOpenSsh": true,
        "version": "1.0.2",
        "running": true,
        "servers": ["rex", "tmux"],
        "tmux": { "version": "3.4", "unsupported": "too old" },
        "sessions": [session_json("work"), with(session_json("logs"), json!({ "server": "tmux" }))],
        "seenAt": NOW,
        "monitorSessions": true,
        "hidden": true,
        "asks": true,
        "sessionOrder": ["session:logs", "session:work"],
    });
    let record: RexHostRecord = serde_json::from_value(stored.clone()).unwrap();
    assert_eq!(written(&record), stored);
    // Through the record of the tmux half and back, nothing of either half is lost.
    let tmux: TmuxHostRecord = serde_json::from_value(written(&record)).unwrap();
    let through: RexHostRecord =
        serde_json::from_value(serde_json::to_value(&tmux).unwrap()).unwrap();
    assert_eq!(through, record);
}
