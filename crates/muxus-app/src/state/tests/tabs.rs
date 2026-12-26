//! tests/unit/client/tabs.test.ts
//!
//! Not ported:
//! - host SFTP action ("connects with the file browser in front, ready for the session",
//!   "reuses and activates an existing suitable connection", "brings a hidden sidebar back for
//!   the file browser", "does nothing when SFTP is explicitly disabled"): hosts package.
//!   `openManagedHostSftp` has no model port; `managed_host_supports_sftp` is tested in
//!   `hosts/managed.rs`.

use std::collections::HashSet;
use std::time::Instant;

use serde_json::json;

use super::fixtures::*;
use crate::model::SessionProfile;
use crate::state::session_actions::{LaunchGuard, open_session_profile};
use crate::state::tabs::{
    DisconnectReason, EditorPosition, TabPatch, TabStatus, ViewKind, is_empty_tab,
    tab_lost_connection,
};
use crate::state::workspace_layout::{
    PaneDirection, RestoreWorkspaceOptions, WorkspaceLayout, find_pane,
};

fn set(ids: &[&str]) -> HashSet<String> {
    ids.iter().map(|id| (*id).to_owned()).collect()
}

/// What an SSH session dials, for a profile that is one.
fn ssh_target(profile: Option<&SessionProfile>) -> Option<&str> {
    match profile {
        Some(SessionProfile::Ssh(profile)) => Some(profile.target.as_str()),
        _ => None,
    }
}

/// A workspace layout as the Electron app writes it.
fn layout(value: serde_json::Value) -> WorkspaceLayout {
    serde_json::from_value(value).expect("a workspace layout")
}

// describe: terminal output notifications

#[test]
fn marks_output_on_a_hidden_tab_and_clears_it_when_the_tab_is_activated() {
    let mut state = store();
    let background = state.open(local(), "Background");
    let active = state.open(local(), "Active");

    state.notify_output(&background);
    state.notify_output(&active);

    assert_eq!(state.unread_output_ids, set(&[&background]));

    state.activate(&background);
    assert_eq!(state.unread_output_ids, set(&[]));
}

#[test]
fn does_not_update_state_again_for_subsequent_output_while_a_notification_is_unread() {
    let mut state = store();
    let background = state.open(local(), "Background");
    state.open(local(), "Active");
    state.notify_output(&background);
    let before = state.clone();

    assert!(!state.notify_output(&background));

    assert_eq!(state.unread_output_ids, before.unread_output_ids);
    assert_eq!(state, before);
}

#[test]
fn clears_notifications_when_cycling_to_or_closing_a_background_tab() {
    let mut state = store();
    let first = state.open(local(), "First");
    let second = state.open(local(), "Second");
    state.notify_output(&first);

    state.cycle(true);
    assert_eq!(state.unread_output_ids, set(&[]));

    state.notify_output(&second);
    state.close(&second);
    assert_eq!(state.unread_output_ids, set(&[]));
}

#[test]
fn treats_the_selected_tab_in_every_split_pane_as_visible() {
    let mut state = store();
    let left = state.open(local(), "Left");
    state.split("pane-test", PaneDirection::Right);
    state.open(local(), "Right");

    state.notify_output(&left);

    assert_eq!(state.unread_output_ids, set(&[]));
}

#[test]
fn notifies_for_panes_hidden_by_zoom_and_clears_when_they_become_visible_again() {
    let mut state = store();
    let left = state.open(local(), "Left");
    state.split("pane-test", PaneDirection::Right);
    state.open(local(), "Right");
    state.toggle_zoom(None);

    state.notify_output(&left);
    assert_eq!(state.unread_output_ids, set(&[&left]));

    state.toggle_zoom(None);
    assert_eq!(state.unread_output_ids, set(&[]));
}

#[test]
fn treats_a_terminal_covered_by_its_remote_editor_as_hidden() {
    let mut state = store();
    let id = state.open(ssh("router"), "Router");
    state.open_editor(&id, "/etc/hosts");

    state.notify_output(&id);
    assert_eq!(state.unread_output_ids, set(&[&id]));

    state.close_editor(&id, "/etc/hosts");
    assert_eq!(state.unread_output_ids, set(&[]));
}

#[test]
fn preserves_unread_output_for_the_selected_tab_in_a_zoom_hidden_pane() {
    let mut state = store();
    let closing = state.open(local(), "Closing");
    let unread = state.open(local(), "Unread");
    state.split("pane-test", PaneDirection::Right);
    state.open(local(), "Zoomed");
    state.toggle_zoom(None);
    state.notify_output(&unread);

    state.close(&closing);

    assert_eq!(state.unread_output_ids, set(&[&unread]));
}

// describe: recently used tabs

#[test]
fn lists_the_tab_in_front_first_then_the_ones_before_it_and_forgets_closed_ones() {
    let mut state = store();
    let first = state.open(local(), "First");
    let second = state.open(local(), "Second");
    let third = state.open(local(), "Third");
    assert_eq!(
        state.recent_tab_ids(),
        [third.clone(), second.clone(), first.clone()]
    );

    state.activate(&first);
    assert_eq!(
        state.recent_tab_ids(),
        [first.clone(), third.clone(), second.clone()]
    );

    state.close(&third);
    assert_eq!(state.recent_tab_ids(), [first, second]);
}

// describe: blank session tabs

#[test]
fn opens_an_idle_chooser_instead_of_starting_a_local_process() {
    let mut state = store();
    let id = state.open_empty();

    assert_eq!(state.active_id.as_deref(), Some(id.as_str()));
    assert_eq!(state.tabs.len(), 1);
    let tab = &state.tabs[0];
    assert_eq!(tab.id, id);
    assert_eq!(tab.title, "New tab");
    assert_eq!(tab.profile, None);
    assert_eq!(tab.status, TabStatus::Idle);
    assert!(!tab.connect_on_mount);
}

#[test]
fn replaces_the_chooser_when_a_local_session_is_selected() {
    let mut state = store();
    let id = state.open_empty();

    assert!(state.replace_empty(&id, local(), "Local"));
    assert_eq!(state.tabs.len(), 1);
    let tab = &state.tabs[0];
    assert_eq!(tab.id, id);
    assert_eq!(tab.title, "Local");
    assert!(matches!(tab.profile, Some(SessionProfile::Local(_))));
    assert_eq!(tab.status, TabStatus::Connecting);
    assert!(tab.connect_on_mount);
}

#[test]
fn replaces_the_chooser_when_an_ssh_target_is_selected() {
    let mut state = store();
    let id = state.open_empty();

    assert!(state.replace_empty(&id, ssh("edge-router"), "Edge router"));
    assert_eq!(state.tabs.len(), 1);
    let tab = &state.tabs[0];
    assert_eq!(tab.id, id);
    assert_eq!(tab.title, "Edge router");
    assert_eq!(ssh_target(tab.profile.as_ref()), Some("edge-router"));
    assert_eq!(tab.status, TabStatus::Connecting);
}

// describe: remote editor tabs

#[test]
fn applies_terminal_locations_only_to_the_file_reached_by_that_click() {
    let mut state = store();
    let id = state.open(local(), "Shell");
    let position = EditorPosition {
        line_number: 12,
        column: 3,
    };
    state.open_editor_at(&id, "/a.ts", false, Some(position));
    assert_eq!(state.tabs[0].editor_position, Some(position));
    state.open_editor(&id, "/b.ts");
    assert_eq!(state.tabs[0].editor_position, None);
    state.open_editor_at(&id, "/a.ts", false, Some(position));
    state.activate_editor(&id, "/b.ts");
    assert_eq!(state.tabs[0].editor_position, None);
    state.open_editor_at(&id, "/a.ts", false, Some(position));
    state.close_editor(&id, "/a.ts");
    assert_eq!(state.tabs[0].editor_position, None);
}

#[test]
fn opens_activates_and_closes_remote_files_without_disturbing_the_terminal_tab() {
    let mut state = store();
    let id = state.open(ssh("edge-router"), "Edge router");

    state.open_editor(&id, "/etc/hosts");
    state.open_editor(&id, "/etc/ssh/sshd_config");
    assert_eq!(
        state.tabs[0].editor_paths,
        ["/etc/hosts", "/etc/ssh/sshd_config"]
    );
    assert_eq!(
        state.tabs[0].active_editor_path.as_deref(),
        Some("/etc/ssh/sshd_config")
    );

    state.activate_editor(&id, "/etc/hosts");
    state.close_editor(&id, "/etc/hosts");
    assert_eq!(
        ssh_target(state.tabs[0].profile.as_ref()),
        Some("edge-router")
    );
    assert_eq!(state.tabs[0].editor_paths, ["/etc/ssh/sshd_config"]);
    assert_eq!(
        state.tabs[0].active_editor_path.as_deref(),
        Some("/etc/ssh/sshd_config")
    );

    state.close_editor(&id, "/etc/ssh/sshd_config");
    assert!(state.tabs[0].editor_paths.is_empty());
    assert_eq!(state.tabs[0].active_editor_path, None);
}

#[test]
fn shows_a_file_that_is_only_looked_at_in_a_tab_the_next_one_takes_over() {
    let mut state = store();
    let id = state.open(ssh("edge-router"), "Edge router");

    state.open_editor(&id, "/etc/hosts");
    state.open_editor_at(&id, "/etc/motd", true, None);
    assert_eq!(state.tabs[0].editor_paths, ["/etc/hosts", "/etc/motd"]);
    assert_eq!(
        state.tabs[0].active_editor_path.as_deref(),
        Some("/etc/motd")
    );
    assert_eq!(
        state.tabs[0].preview_editor_path.as_deref(),
        Some("/etc/motd")
    );

    state.open_editor_at(&id, "/etc/issue", true, None);
    assert_eq!(state.tabs[0].editor_paths, ["/etc/hosts", "/etc/issue"]);
    assert_eq!(
        state.tabs[0].active_editor_path.as_deref(),
        Some("/etc/issue")
    );
    assert_eq!(
        state.tabs[0].preview_editor_path.as_deref(),
        Some("/etc/issue")
    );
}

#[test]
fn keeps_a_file_that_was_only_looked_at_once_it_is_kept_or_opened_for_good() {
    let mut state = store();
    let id = state.open(ssh("edge-router"), "Edge router");

    state.open_editor_at(&id, "/etc/motd", true, None);
    state.keep_editor(&id, "/etc/motd");
    state.open_editor_at(&id, "/etc/issue", true, None);
    state.open_editor(&id, "/etc/issue");
    state.open_editor_at(&id, "/etc/hosts", true, None);

    assert_eq!(
        state.tabs[0].editor_paths,
        ["/etc/motd", "/etc/issue", "/etc/hosts"]
    );
    assert_eq!(
        state.tabs[0].active_editor_path.as_deref(),
        Some("/etc/hosts")
    );
    assert_eq!(
        state.tabs[0].preview_editor_path.as_deref(),
        Some("/etc/hosts")
    );
}

#[test]
fn keeps_only_the_file_that_is_being_looked_at_and_leaves_the_tabs_as_they_are_otherwise() {
    let mut state = store();
    let id = state.open(ssh("edge-router"), "Edge router");
    state.open_editor(&id, "/etc/hosts");
    state.open_editor_at(&id, "/etc/motd", true, None);
    let before = state.tabs.clone();

    state.keep_editor(&id, "/etc/hosts");
    state.keep_editor("no-such-tab", "/etc/motd");

    assert_eq!(state.tabs, before);
}

#[test]
fn forgets_a_closed_file_was_only_looked_at() {
    let mut state = store();
    let id = state.open(ssh("edge-router"), "Edge router");

    state.open_editor(&id, "/etc/hosts");
    state.open_editor_at(&id, "/etc/motd", true, None);
    state.close_editor(&id, "/etc/motd");
    assert_eq!(state.tabs[0].editor_paths, ["/etc/hosts"]);
    assert_eq!(
        state.tabs[0].active_editor_path.as_deref(),
        Some("/etc/hosts")
    );
    assert_eq!(state.tabs[0].preview_editor_path, None);

    state.open_editor_at(&id, "/etc/issue", true, None);
    assert_eq!(state.tabs[0].editor_paths, ["/etc/hosts", "/etc/issue"]);
    assert_eq!(
        state.tabs[0].preview_editor_path.as_deref(),
        Some("/etc/issue")
    );
}

#[test]
fn brings_the_terminal_in_front_of_open_files_and_back_without_closing_them() {
    let mut state = store();
    let id = state.open(ssh("edge-router"), "Edge router");
    state.open_editor(&id, "/etc/hosts");
    state.open_editor(&id, "/etc/motd");

    state.show_terminal(&id);
    assert_eq!(state.tabs[0].editor_paths, ["/etc/hosts", "/etc/motd"]);
    assert_eq!(
        state.tabs[0].active_editor_path.as_deref(),
        Some("/etc/motd")
    );
    assert_eq!(state.tabs[0].terminal_shown, Some(true));

    // Closing a file from the strip leaves the terminal in front.
    state.close_editor(&id, "/etc/motd");
    assert_eq!(state.tabs[0].editor_paths, ["/etc/hosts"]);
    assert_eq!(
        state.tabs[0].active_editor_path.as_deref(),
        Some("/etc/hosts")
    );
    assert_eq!(state.tabs[0].terminal_shown, Some(true));

    state.activate_editor(&id, "/etc/hosts");
    assert_eq!(state.tabs[0].terminal_shown, Some(false));

    state.show_terminal(&id);
    state.open_editor(&id, "/etc/resolv.conf");
    assert_eq!(
        state.tabs[0].active_editor_path.as_deref(),
        Some("/etc/resolv.conf")
    );
    assert_eq!(state.tabs[0].terminal_shown, Some(false));

    state.show_terminal(&id);
    state.close_editor(&id, "/etc/hosts");
    state.close_editor(&id, "/etc/resolv.conf");
    assert!(state.tabs[0].editor_paths.is_empty());
    assert_eq!(state.tabs[0].terminal_shown, Some(false));
}

#[test]
fn ignores_a_terminal_request_when_no_file_is_in_front() {
    let mut state = store();
    let id = state.open(local(), "Local");
    let before = state.clone();

    assert!(!state.show_terminal(&id));

    assert_eq!(state, before);
}

#[test]
fn marks_terminal_output_unread_behind_a_file_and_clears_it_once_the_terminal_is_shown() {
    let mut state = store();
    let id = state.open(local(), "Local");
    state.open_editor(&id, "/tmp/notes.txt");

    state.notify_output(&id);
    assert_eq!(state.unread_output_ids, set(&[&id]));

    state.show_terminal(&id);
    assert_eq!(state.unread_output_ids, set(&[]));

    state.notify_output(&id);
    assert_eq!(state.unread_output_ids, set(&[]));
}

// describe: lost connections

#[test]
fn counts_a_dropped_connection_not_an_ended_shell_a_reconnect_or_a_closed_tab() {
    let mut state = store();
    let id = state.open(ssh("router"), "Router");

    state.update(
        &id,
        TabPatch {
            status: Some(TabStatus::Connected),
            conn_id: Some(Some("conn-1".into())),
            ..TabPatch::default()
        },
    );
    assert!(!tab_lost_connection(&state.tabs, &id));

    // Updated as the terminal does when the transport drops.
    state.update(
        &id,
        TabPatch {
            status: Some(TabStatus::Interrupted),
            conn_id: Some(None),
            disconnect_reason: Some(Some(DisconnectReason::Disconnected)),
            ..TabPatch::default()
        },
    );
    assert!(tab_lost_connection(&state.tabs, &id));
    state.update(
        &id,
        TabPatch {
            status: Some(TabStatus::Closed),
            disconnect_reason: Some(Some(DisconnectReason::Failed)),
            ..TabPatch::default()
        },
    );
    assert!(tab_lost_connection(&state.tabs, &id));

    state.update(
        &id,
        TabPatch {
            disconnect_reason: Some(Some(DisconnectReason::Completed)),
            ..TabPatch::default()
        },
    );
    assert!(!tab_lost_connection(&state.tabs, &id));

    state.update(
        &id,
        TabPatch {
            disconnect_reason: Some(Some(DisconnectReason::Disconnected)),
            ..TabPatch::default()
        },
    );
    state.reconnect(&[&id], None);
    assert!(!tab_lost_connection(&state.tabs, &id));

    state.close(&id);
    assert!(!tab_lost_connection(&state.tabs, &id));
}

// describe: the host monitor tab

#[test]
fn opens_once_per_window_asking_again_goes_to_the_tab_that_is_there() {
    let mut state = store();
    let first = state.open_monitor();
    let session_id = state.open(local(), "Shell");
    assert_eq!(state.active_id.as_deref(), Some(session_id.as_str()));

    let second = state.open_monitor();

    assert_eq!(second, first);
    assert_eq!(
        state
            .tabs
            .iter()
            .filter(|tab| tab.view == Some(ViewKind::Monitor))
            .count(),
        1
    );
    assert_eq!(state.active_id.as_deref(), Some(first.as_str()));
    let monitor = &state.tabs[0];
    assert_eq!(monitor.title, "Host monitor");
    assert_eq!(monitor.profile, None);
    assert_eq!(monitor.status, TabStatus::Idle);
    assert_eq!(monitor.view, Some(ViewKind::Monitor));
}

#[test]
fn opens_the_hosts_as_a_tab_of_their_own_once_per_window_beside_the_monitor() {
    let mut state = store();
    let monitor_id = state.open_monitor();
    let hosts_id = state.open_hosts();
    assert_ne!(hosts_id, monitor_id);
    state.activate(&monitor_id);

    assert_eq!(state.open_hosts(), hosts_id);

    assert_eq!(state.active_id.as_deref(), Some(hosts_id.as_str()));
    assert_eq!(
        state.tabs.iter().map(|tab| tab.view).collect::<Vec<_>>(),
        [Some(ViewKind::Monitor), Some(ViewKind::Hosts)]
    );
    assert_eq!(state.tabs[1].title, "Hosts");
    assert_eq!(state.tabs[1].profile, None);
    assert_eq!(state.tabs[1].status, TabStatus::Idle);
    assert!(!is_empty_tab(&state.tabs[1]));
}

#[test]
fn takes_the_place_of_an_untouched_new_tab_in_front() {
    let mut state = store();
    let empty_id = state.open_empty();
    let monitor_id = state.open_monitor();
    assert_eq!(ids(&state), std::slice::from_ref(&monitor_id));
    assert!(!state.tabs.iter().any(|tab| tab.id == empty_id));
    assert_eq!(
        find_pane(&state.root, "pane-test").and_then(|pane| pane.active_tab_id.as_deref()),
        Some(monitor_id.as_str())
    );
}

#[test]
fn is_not_a_tab_still_choosing_its_session_a_host_opened_next_gets_a_tab_of_its_own() {
    let mut state = store();
    let monitor_id = state.open_monitor();
    assert!(!is_empty_tab(&state.tabs[0]));
    assert!(!state.replace_empty(&monitor_id, local(), "Shell"));

    let session_id = open_session_profile(
        &mut state,
        &mut LaunchGuard::default(),
        ssh("web-01"),
        "web-01",
        None,
        Instant::now(),
    );

    assert_ne!(session_id, monitor_id);
    let kinds: Vec<Option<&str>> = state
        .tabs
        .iter()
        .map(|tab| {
            tab.view
                .map(ViewKind::as_str)
                .or(tab.profile.as_ref().map(|profile| profile.kind().as_str()))
        })
        .collect();
    assert_eq!(kinds, [Some("monitor"), Some("ssh")]);
}

#[test]
fn comes_back_from_a_saved_layout_as_a_monitor_not_as_a_session() {
    let mut state = store();
    state.restore(
        &layout(json!({
            "version": 1,
            "activePaneId": "pane",
            "root": {
                "id": "pane",
                "type": "pane",
                "activeTabId": "monitor-tab",
                "tabs": [
                    {
                        "id": "monitor-tab",
                        "kind": "monitor",
                        "title": "Host monitor",
                        "pinned": true,
                    },
                    {
                        "id": "ssh-tab",
                        "kind": "terminal",
                        "title": "web-01",
                        "profile": { "kind": "ssh", "target": "web-01" },
                        "offerReconnect": true,
                    },
                ],
            },
        })),
        RestoreWorkspaceOptions::default(),
    );
    assert_eq!(state.active_id.as_deref(), Some("monitor-tab"));
    let monitor = &state.tabs[0];
    assert_eq!(monitor.id, "monitor-tab");
    assert_eq!(monitor.view, Some(ViewKind::Monitor));
    assert_eq!(monitor.profile, None);
    assert_eq!(monitor.status, TabStatus::Idle);
    assert!(monitor.pinned);
    let session = &state.tabs[1];
    assert_eq!(session.id, "ssh-tab");
    assert_eq!(session.status, TabStatus::Closed);
    assert!(session.restored);
    // Asking for the monitor afterwards finds the restored one.
    assert_eq!(state.open_monitor(), "monitor-tab");
}
