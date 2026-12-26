//! tests/unit/client/tab-restoration.test.ts
//!
//! The dialogs of `requestForceReconnectAll` and `requestForceReconnect` are the `Question`
//! each would put; confirming one is calling the store action it leads to.

use std::collections::HashSet;

use serde_json::json;

use super::fixtures::*;
use crate::state::session_actions::{force_reconnect_all_question, force_reconnect_question};
use crate::state::tabs::{
    DisconnectReason, ReattachMode, ReconnectOptions, SessionSetEntry, SessionSetLayout, TabPatch,
    TabStatus, TabsState, is_remote_session_tab,
};
use crate::state::workspace_layout::{RestoreWorkspaceOptions, SplitDirection, WorkspaceLayout};

/// A workspace layout as the Electron app writes it.
fn layout(value: serde_json::Value) -> WorkspaceLayout {
    serde_json::from_value(value).expect("a workspace layout")
}

/// One pane with these tabs, as a workspace keeps it.
fn restored_pane(tabs: serde_json::Value, active_tab_id: Option<&str>) -> WorkspaceLayout {
    let mut root = json!({ "id": "pane-restored", "type": "pane", "tabs": tabs });
    let mut saved = json!({ "version": 1 });
    if let Some(active_tab_id) = active_tab_id {
        root["activeTabId"] = json!(active_tab_id);
        saved["activePaneId"] = json!("pane-restored");
    }
    saved["root"] = root;
    layout(saved)
}

fn terminal(id: &str, title: &str, profile: serde_json::Value) -> serde_json::Value {
    json!({
        "id": id,
        "kind": "terminal",
        "title": title,
        "profile": profile,
        "offerReconnect": true,
    })
}

fn status(status: TabStatus) -> TabPatch {
    TabPatch {
        status: Some(status),
        ..TabPatch::default()
    }
}

// describe: workspace restoration

#[test]
fn starts_restored_local_shells_without_reconnecting_remote_sessions() {
    let mut state = store();
    state.restore(
        &restored_pane(
            json!([
                terminal(
                    "local-tab",
                    "Local",
                    json!({ "kind": "local", "cwd": "/srv/app" })
                ),
                terminal(
                    "ssh-tab",
                    "Router",
                    json!({ "kind": "ssh", "target": "router" })
                ),
            ]),
            Some("local-tab"),
        ),
        RestoreWorkspaceOptions::default(),
    );

    let tabs: Vec<_> = state
        .tabs
        .iter()
        .map(|tab| {
            (
                tab.id.as_str(),
                tab.status,
                tab.connect_on_mount,
                tab.restored,
            )
        })
        .collect();
    assert_eq!(
        tabs,
        [
            ("local-tab", TabStatus::Connecting, true, true),
            ("ssh-tab", TabStatus::Closed, false, true),
        ]
    );
}

#[test]
fn starts_tabs_over_that_are_open_under_the_ids_of_the_layout() {
    let saved = restored_pane(
        json!([terminal(
            "ssh-tab",
            "Router",
            json!({ "kind": "ssh", "target": "router" })
        )]),
        Some("ssh-tab"),
    );
    let connect_remote = RestoreWorkspaceOptions {
        connect_remote: true,
    };
    let mut state = store();
    state.restore(&saved, connect_remote);
    state.update("ssh-tab", status(TabStatus::Connected));
    let restore_count = state.restore_count;

    state.restore(&saved, connect_remote);
    let tabs: Vec<_> = state
        .tabs
        .iter()
        .map(|tab| (tab.id.as_str(), tab.status, tab.connect_on_mount))
        .collect();
    assert_eq!(tabs, [("ssh-tab", TabStatus::Connecting, true)]);
    // The canvas shows new views for them, which connect.
    assert_eq!(state.restore_count, restore_count + 1);
}

#[test]
fn dials_restored_remote_sessions_when_the_restore_opts_in() {
    let mut state = store();
    state.restore(
        &restored_pane(
            json!([terminal(
                "ssh-tab",
                "Router",
                json!({ "kind": "ssh", "target": "router" })
            )]),
            Some("ssh-tab"),
        ),
        RestoreWorkspaceOptions {
            connect_remote: true,
        },
    );

    let tabs: Vec<_> = state
        .tabs
        .iter()
        .map(|tab| (tab.id.as_str(), tab.status, tab.connect_on_mount))
        .collect();
    assert_eq!(tabs, [("ssh-tab", TabStatus::Connecting, true)]);
}

#[test]
fn remembers_whether_a_reconnect_was_the_tabs_own_doing_or_asked_for() {
    let mut state = store();
    let id = state.open(
        profile(json!({ "kind": "ssh", "target": "web-01", "useConfig": true })),
        "web-01",
    );
    state.update(&id, status(TabStatus::Closed));
    state.reconnect(
        &[&id],
        ReconnectOptions {
            unattended: true,
            ..ReconnectOptions::default()
        },
    );
    let reconnecting = tab(&state, &id);
    assert_eq!(reconnecting.status, TabStatus::Connecting);
    assert_eq!(reconnecting.reconnect_request, 1);
    assert!(reconnecting.reconnect_unattended);
    state.update(&id, status(TabStatus::Closed));
    state.reconnect(&[&id], ReconnectOptions::default());
    let reconnecting = tab(&state, &id);
    assert_eq!(reconnecting.reconnect_request, 2);
    assert!(!reconnecting.reconnect_unattended);
}

#[test]
fn reconnects_only_selected_ended_sessions() {
    let mut state = store();
    state.restore(
        &restored_pane(
            json!([
                terminal("ssh-a", "A", json!({ "kind": "ssh", "target": "a" })),
                terminal("ssh-b", "B", json!({ "kind": "ssh", "target": "b" })),
            ]),
            None,
        ),
        RestoreWorkspaceOptions::default(),
    );

    state.reconnect(&["ssh-b"], ReconnectOptions::default());

    let tabs: Vec<_> = state
        .tabs
        .iter()
        .map(|tab| (tab.id.as_str(), tab.status, tab.reconnect_request))
        .collect();
    assert_eq!(
        tabs,
        [
            ("ssh-a", TabStatus::Closed, 0),
            ("ssh-b", TabStatus::Connecting, 1),
        ]
    );
}

#[test]
fn reconnects_every_ended_workspace_session_with_optional_ssh_reattachment() {
    let mut state = store();
    state.restore(
        &restored_pane(
            json!([
                terminal("ssh-a", "A", json!({ "kind": "ssh", "target": "a" })),
                terminal(
                    "telnet-b",
                    "B",
                    json!({ "kind": "telnet", "host": "b", "port": 23 })
                ),
            ]),
            None,
        ),
        RestoreWorkspaceOptions::default(),
    );

    state.reconnect_all(Some(ReattachMode::Tmux));

    let tabs: Vec<_> = state
        .tabs
        .iter()
        .map(|tab| {
            (
                tab.id.as_str(),
                tab.status,
                tab.reconnect_request,
                tab.reconnect_mode,
            )
        })
        .collect();
    assert_eq!(
        tabs,
        [
            ("ssh-a", TabStatus::Connecting, 1, Some(ReattachMode::Tmux)),
            ("telnet-b", TabStatus::Connecting, 1, None),
        ]
    );
}

#[test]
fn force_reconnects_every_remote_session_without_replacing_local_shells() {
    let mut state = store();
    let local_id = state.open(local(), "Local");
    let ssh_id = state.open(ssh("router"), "Router");
    let telnet_id = state.open(
        profile(json!({ "kind": "telnet", "host": "console", "port": 23 })),
        "Console",
    );
    state.update(
        &ssh_id,
        TabPatch {
            status: Some(TabStatus::Connected),
            conn_id: Some(Some("old-transport".into())),
            ..TabPatch::default()
        },
    );
    state.update(
        &telnet_id,
        TabPatch {
            status: Some(TabStatus::Interrupted),
            failure_reason: Some(Some("not responding".into())),
            disconnect_reason: Some(Some(DisconnectReason::Disconnected)),
            ..TabPatch::default()
        },
    );

    state.force_reconnect_all();

    let local_tab = tab(&state, &local_id);
    assert_eq!(local_tab.status, TabStatus::Connecting);
    assert_eq!(local_tab.reconnect_request, 0);
    let ssh_tab = tab(&state, &ssh_id);
    assert_eq!(ssh_tab.status, TabStatus::Connecting);
    assert_eq!(ssh_tab.conn_id, None);
    assert_eq!(ssh_tab.reconnect_request, 1);
    assert!(ssh_tab.fresh_transport.is_some());
    assert_eq!(ssh_tab.failure_reason, None);
    let telnet_tab = tab(&state, &telnet_id);
    assert_eq!(telnet_tab.status, TabStatus::Connecting);
    assert_eq!(telnet_tab.reconnect_request, 1);
    assert_eq!(telnet_tab.fresh_transport, None);
    assert_eq!(telnet_tab.failure_reason, None);
    assert_eq!(telnet_tab.disconnect_reason, None);
}

#[test]
fn confirms_before_force_reconnecting_live_remote_sessions() {
    let mut state = store();
    let ssh_id = state.open(ssh("router"), "Router");
    state.update(&ssh_id, status(TabStatus::Connected));

    let (question, _) = force_reconnect_all_question(&state.tabs).expect("a confirmation");

    assert_eq!(question.title, "Force reconnect 1 remote session?");
    assert!(question.destructive);
    // Confirmed, it goes ahead.
    state.force_reconnect_all();

    assert_eq!(state.tabs.len(), 1);
    let reconnecting = &state.tabs[0];
    assert_eq!(reconnecting.id, ssh_id);
    assert_eq!(reconnecting.status, TabStatus::Connecting);
    assert_eq!(reconnecting.reconnect_request, 1);
    assert!(reconnecting.fresh_transport.is_some());
}

#[test]
fn force_reconnects_one_session_while_its_siblings_keep_their_transport() {
    let mut state = store();
    let ssh_id = state.open(ssh("router"), "Router");
    let sibling_id = state.open(ssh("router"), "Router 2");
    for id in [&ssh_id, &sibling_id] {
        state.update(
            id,
            TabPatch {
                status: Some(TabStatus::Connected),
                conn_id: Some(Some("shared".into())),
                ..TabPatch::default()
            },
        );
    }

    state.force_reconnect(&ssh_id);

    assert_eq!(ids(&state), [ssh_id.clone(), sibling_id.clone()]);
    let reconnecting = &state.tabs[0];
    assert_eq!(reconnecting.status, TabStatus::Connecting);
    assert_eq!(reconnecting.conn_id, None);
    assert_eq!(reconnecting.reconnect_request, 1);
    assert!(reconnecting.fresh_transport.is_some());
    let sibling = &state.tabs[1];
    assert_eq!(sibling.status, TabStatus::Connected);
    assert_eq!(sibling.conn_id.as_deref(), Some("shared"));
    assert_eq!(sibling.reconnect_request, 0);
    assert_eq!(state.tabs[1].fresh_transport, None);
}

#[test]
fn confirms_before_force_reconnecting_one_live_session() {
    let mut state = store();
    let ssh_id = state.open(ssh("router"), "Router");
    state.update(&ssh_id, status(TabStatus::Connected));

    let question = force_reconnect_question(tab(&state, &ssh_id)).expect("a confirmation");

    assert_eq!(question.title, "Force reconnect Router?");
    assert!(question.destructive);
    // Confirmed, it goes ahead.
    state.force_reconnect(&ssh_id);

    assert_eq!(state.tabs[0].status, TabStatus::Connecting);
    assert_eq!(state.tabs[0].reconnect_request, 1);
    assert!(state.tabs[0].fresh_transport.is_some());
}

#[test]
fn force_reconnects_an_ended_session_without_a_confirmation() {
    let mut state = store();
    let ssh_id = state.open(ssh("router"), "Router");
    state.update(&ssh_id, status(TabStatus::Closed));

    // A remote session that has ended: nothing is asked, and it goes ahead.
    assert!(is_remote_session_tab(tab(&state, &ssh_id)));
    assert_eq!(force_reconnect_question(tab(&state, &ssh_id)), None);
    state.force_reconnect(&ssh_id);

    assert_eq!(state.tabs[0].status, TabStatus::Connecting);
    assert_eq!(state.tabs[0].reconnect_request, 1);
    assert!(state.tabs[0].fresh_transport.is_some());
}

#[test]
fn keeps_an_unfulfilled_fresh_transport_request_across_retries_until_success() {
    let mut state = store();
    let ssh_id = state.open(ssh("router"), "Router");
    state.update(&ssh_id, status(TabStatus::Connected));
    state.force_reconnect_all();
    let token = state.tabs[0].fresh_transport.clone();
    assert!(token.is_some());

    // A failed forced dial retries through reconnect() and must stay fresh:
    // never silently multiplex onto the transport it was meant to replace.
    state.update(&ssh_id, status(TabStatus::Closed));
    state.reconnect(&[&ssh_id], ReconnectOptions::default());
    assert_eq!(state.tabs[0].fresh_transport, token);

    // Success clears it, the way the terminal ready handler does.
    state.update(
        &ssh_id,
        TabPatch {
            status: Some(TabStatus::Connected),
            fresh_transport: Some(None),
            ..TabPatch::default()
        },
    );
    assert_eq!(state.tabs[0].fresh_transport, None);
}

#[test]
fn clears_stale_failure_details_when_manually_reconnecting() {
    let mut state = store();
    state.restore(
        &restored_pane(
            json!([terminal(
                "ssh-a",
                "A",
                json!({ "kind": "ssh", "target": "a" })
            )]),
            None,
        ),
        RestoreWorkspaceOptions::default(),
    );
    state.update(
        "ssh-a",
        TabPatch {
            failure_reason: Some(Some("network unreachable".into())),
            disconnect_reason: Some(Some(DisconnectReason::Failed)),
            ..TabPatch::default()
        },
    );

    state.reconnect(&["ssh-a"], Some(ReattachMode::Screen));

    let reconnecting = &state.tabs[0];
    assert_eq!(reconnecting.status, TabStatus::Connecting);
    assert_eq!(reconnecting.reconnect_mode, Some(ReattachMode::Screen));
    assert_eq!(reconnecting.failure_reason, None);
    assert_eq!(reconnecting.disconnect_reason, None);
}

#[test]
fn clears_the_canvas_when_opening_an_empty_workspace() {
    let mut state = store();
    state.open(ssh("router"), "Router");
    state.restore(
        &layout(json!({ "version": 1, "root": null })),
        RestoreWorkspaceOptions::default(),
    );

    assert!(state.tabs.is_empty());
    let root = state.root.as_pane().expect("a pane");
    assert_eq!(root.active_tab_id, None);
    assert_eq!(state.active_id, None);
}

// describe: session-set layouts

fn entries() -> Vec<SessionSetEntry> {
    [("a", "A"), ("b", "B"), ("c", "C"), ("d", "D")]
        .into_iter()
        .map(|(target, title)| SessionSetEntry {
            profile: ssh(target),
            title: title.to_owned(),
            color: None,
        })
        .collect()
}

fn panes_with_tabs(state: &TabsState) -> usize {
    state
        .tabs
        .iter()
        .map(|tab| tab.pane_id.as_str())
        .collect::<HashSet<_>>()
        .len()
}

#[test]
fn launches_a_group_as_tabs_in_one_pane() {
    let mut state = store();
    state.launch_set(&entries(), SessionSetLayout::Tabs);
    assert!(state.root.is_pane());
    assert_eq!(panes_with_tabs(&state), 1);
    assert!(
        state
            .tabs
            .iter()
            .all(|tab| tab.status == TabStatus::Connecting)
    );
}

#[test]
fn launches_a_group_as_an_even_grid() {
    let mut state = store();
    state.launch_set(&entries(), SessionSetLayout::Grid);
    let root = state.root.as_split().expect("a split");
    assert_eq!(root.direction, SplitDirection::Horizontal);
    for column in [branch(&state.root, 0), branch(&state.root, 1)] {
        assert_eq!(
            column.as_split().expect("a split").direction,
            SplitDirection::Vertical
        );
    }
    assert_eq!(panes_with_tabs(&state), 4);
}
