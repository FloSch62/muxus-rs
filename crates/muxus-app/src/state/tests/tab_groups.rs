//! tests/unit/client/tab-groups.test.ts
//!
//! What upstream answers in a dialog is asserted on the question the model returns, and the
//! answer is the store action the upstream code runs after it. The preferences the upstream
//! tests set are the arguments the model takes them as.

use std::collections::HashSet;
use std::time::Instant;

use indexmap::IndexMap;
use muxus_core::environments::SessionServer;
use muxus_store::prefs::PrefsState;
use muxus_store::prefs::state::NewTerminalKind;
use serde_json::json;

use super::fixtures::*;
use super::{BLUE, RED};
use crate::features::environments::model::EnvironmentStatus;
use crate::features::launcher::sessions::{host_session_tabs, open_default_local_terminal};
use crate::features::tmux::records::TmuxHostRecord;
use crate::model::SessionProfile;
use crate::state::pane_actions::{
    KeptTabCloseAction, PaneSessionOptions, ToolSource, can_end_tab_terminal, choose_pane,
    close_button_label, connection_protocol, member_name, open_pane_targets, open_tool,
    pane_session_options, session_tab, split_session,
};
use crate::state::session_actions::{
    DontAskAgain, LaunchGuard, Question, close_tabs_title, ending_live_sessions,
};
use crate::state::tab_canvas::is_on_screen;
use crate::state::tab_groups::{Placement, SplitRequest, TabLabel, Tile, workspace_root};
use crate::state::tab_state::{Edge, SessionSetEntry, TabPatch, TabStatus, TabsState};
use crate::state::workspace_layout::{
    GroupFocus, PaneDirection, PaneNode, PaneTool, PersistableTab, RestoreWorkspaceOptions,
    SplitDirection, WorkspaceLayout, serialize_workspace,
};
use crate::state::workspace_snapshot::persistable_tab;

/// Tab ids as `order` lists them.
fn ids_of(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|id| (*id).to_owned()).collect()
}

/// Tab ids as `visible` lists them.
fn shown(ids: &[&str]) -> Vec<Option<String>> {
    ids.iter().map(|id| Some((*id).to_owned())).collect()
}

/// The `{ source, direction }` a pane is opened beside.
fn beside(source: &str, direction: PaneDirection) -> Option<SplitRequest> {
    Some(SplitRequest {
        source: source.to_owned(),
        direction,
    })
}

fn entry(profile: SessionProfile, title: &str) -> SessionSetEntry {
    SessionSetEntry {
        profile,
        title: title.to_owned(),
        color: None,
    }
}

fn connected() -> TabPatch {
    TabPatch {
        status: Some(TabStatus::Connected),
        ..TabPatch::default()
    }
}

/// `state().resizeSplit(state().root.id, ratio)`.
fn resize_root(state: &mut TabsState, ratio: f64) {
    let root = state.root.id().to_owned();
    state.resize_split(&root, ratio);
}

/// `state().restore(saved())`.
fn restore_saved(state: &mut TabsState) {
    let layout = saved(state);
    state.restore(&layout, RestoreWorkspaceOptions::default());
}

/// The direction and the ratio of a split.
fn split_of(node: &PaneNode) -> (SplitDirection, f64) {
    let split = node.as_split().expect("a split");
    (split.direction, split.ratio)
}

/// `marks.get(id)?.tile`.
fn tile_in<'a>(marks: &'a IndexMap<String, TabLabel>, id: &str) -> Option<&'a Tile> {
    marks.get(id).and_then(|label| label.tile.as_ref())
}

/// `labels().get(id)?.tile`.
fn tile_of(state: &TabsState, id: &str) -> Option<Tile> {
    tile_in(&labels(state), id).cloned()
}

fn active(state: &TabsState) -> String {
    state.active_id.clone().expect("a tab in focus")
}

/// The preferences `requestCloseTabs` reads.
struct ClosePrefs {
    confirm_close_connected: bool,
    confirm_disconnect_on_close: bool,
}

/// What `requestCloseTabs` asks before it closes these tabs, if it asks.
fn close_question(state: &TabsState, tab_ids: &[String], prefs: &ClosePrefs) -> Option<Question> {
    let targets: Vec<String> = tab_ids
        .iter()
        .filter(|id| state.tab(id).is_some())
        .cloned()
        .collect();
    ending_live_sessions(
        &state.tabs,
        &targets,
        &close_tabs_title(targets.len()),
        prefs.confirm_close_connected,
        prefs.confirm_disconnect_on_close,
    )
}

// describe: New tab session choices

#[test]
fn allows_an_explicit_rex_or_tmux_session_on_a_new_ssh_address_without_changing_its_default() {
    use SessionServer::{Rex, Tmux};
    let profile = ssh("build");
    assert_eq!(
        pane_session_options(Some(&profile), None, None, NewTerminalKind::Tmux),
        PaneSessionOptions {
            servers: vec![Rex, Tmux],
            default_server: None,
        }
    );
    let servers = |profile: &SessionProfile, status, preferred| {
        pane_session_options(Some(profile), None, status, preferred).servers
    };
    assert_eq!(
        servers(
            &profile,
            Some(EnvironmentStatus::Ready),
            NewTerminalKind::Tmux
        ),
        []
    );
    assert_eq!(
        servers(
            &profile,
            Some(EnvironmentStatus::Unsupported),
            NewTerminalKind::Rex
        ),
        []
    );
    assert_eq!(servers(&local(), None, NewTerminalKind::Rex), []);
}

#[test]
fn offers_only_usable_servers_after_discovery_and_honors_the_preferred_one() {
    use SessionServer::{Rex, Tmux};
    let profile = ssh("build");
    let record = |extra: serde_json::Value| -> TmuxHostRecord {
        let mut both = json!({
            "key": "ssh:build", "label": "build", "profile": { "kind": "ssh", "target": "build" },
            "running": false, "sessions": [], "seenAt": 1, "servers": ["rex", "tmux"],
        });
        if let (Some(both), Some(extra)) = (both.as_object_mut(), extra.as_object()) {
            both.extend(extra.clone());
        }
        serde_json::from_value(both).expect("a record")
    };
    let ready = Some(EnvironmentStatus::Ready);
    assert_eq!(
        pane_session_options(
            Some(&profile),
            Some(&record(json!({}))),
            ready,
            NewTerminalKind::Tmux
        ),
        PaneSessionOptions {
            servers: vec![Rex, Tmux],
            default_server: Some(Tmux),
        }
    );
    let old = record(json!({ "tmux": { "unsupported": "too old" } }));
    assert_eq!(
        pane_session_options(Some(&profile), Some(&old), ready, NewTerminalKind::Tmux),
        PaneSessionOptions {
            servers: vec![Rex],
            default_server: None,
        }
    );
    let hidden = record(json!({ "hidden": true }));
    assert_eq!(
        pane_session_options(Some(&profile), Some(&hidden), ready, NewTerminalKind::Rex).servers,
        []
    );
    // `newKeptSession('rex')`: a tab that is a session of a server already has no choice.
    let kept = super::fixtures::profile(json!({
        "kind": "ssh", "target": "build", "environment": { "kind": "rex", "startNew": true },
    }));
    assert_eq!(
        pane_session_options(
            Some(&kept),
            Some(&record(json!({}))),
            ready,
            NewTerminalKind::Tmux
        )
        .servers,
        []
    );
}

// describe: desktop, management and console panes

#[test]
fn identifies_each_connection_and_offers_a_disconnect_without_ending_a_terminal() {
    for (profile, protocol, view) in connections() {
        let mut state = grouped();
        let mut prefs = ClosePrefs {
            confirm_close_connected: true,
            confirm_disconnect_on_close: true,
        };
        let id = state.open(profile.clone(), "lab");
        state.update(&id, connected());
        let lab = state.tabs[0].clone();
        assert_eq!(connection_protocol(Some(&profile)), Some(protocol));
        assert_eq!(member_name(&lab, None), view);
        assert_eq!(
            close_button_label(&lab, KeptTabCloseAction::End, std::slice::from_ref(&lab)),
            format!("Disconnect {protocol} and close “lab”")
        );

        // Not a terminal a server keeps: its × is `requestCloseTabs`.
        assert!(!can_end_tab_terminal(&lab));
        let question =
            close_question(&state, std::slice::from_ref(&lab.id), &prefs).expect("a question");
        assert_eq!(question.confirm_label, "Disconnect");
        assert!(!question.destructive);
        assert!(question.description.contains(protocol));
        // Answered with no.
        assert_eq!(state.active_id.as_ref(), Some(&id));
        let question = close_question(&state, std::slice::from_ref(&lab.id), &prefs)
            .expect("Missing disconnect confirmation");
        // Ticked, "Don’t ask again" switches the question about disconnecting off, and only it.
        assert_eq!(
            question.dont_ask_again,
            Some(DontAskAgain::DisconnectOnClose)
        );
        prefs.confirm_disconnect_on_close = false;
        state.close(&lab.id);
        assert!(!prefs.confirm_disconnect_on_close);
        assert!(prefs.confirm_close_connected);
        let another = state.open(profile, "second");
        state.update(&another, connected());
        let second = state.tabs[0].clone();
        assert!(!can_end_tab_terminal(&second));
        assert_eq!(
            close_question(&state, std::slice::from_ref(&second.id), &prefs),
            None
        );
        state.close(&second.id);
        assert_eq!(state.tabs.len(), 0);
    }
}

#[test]
fn splits_each_connection_into_a_fresh_connection_except_for_exclusive_serial_ports() {
    for (profile, _, view) in connections() {
        let mut state = grouped();
        let id = state.open(profile.clone(), "lab");
        let first = state.tabs[0].id.clone();
        split_session(&mut state, &first, None, PaneDirection::Right, None);
        if matches!(profile, SessionProfile::Serial(_)) {
            assert_eq!(state.tabs.len(), 1);
            assert_eq!(visible(&state), shown(&[&id]));
            continue;
        }
        assert_eq!(visible(&state), shown(&[&id, &state.tabs[1].id]));
        assert_eq!(state.tabs[1].profile, Some(profile));
        let names: Vec<String> = state
            .tabs
            .iter()
            .map(|tab| member_name(tab, Some(&state.tabs)))
            .collect();
        assert_eq!(names, [format!("{view} 1"), format!("{view} 2")]);
    }
}

#[test]
fn still_asks_before_ending_a_terminal_in_a_mixed_selection_when_disconnects_are_silent() {
    let mut state = grouped();
    let prefs = ClosePrefs {
        confirm_close_connected: true,
        confirm_disconnect_on_close: false,
    };
    let ids = vec![
        state.open(local(), "Local"),
        state.open(
            profile(json!({"kind": "vnc", "host": "lab", "port": 5900})),
            "lab",
        ),
        state.open(
            profile(json!({"kind": "gnmi", "host": "lab", "port": 57400})),
            "lab",
        ),
        state.open(
            profile(json!({
                "kind": "local",
                "environment": {"kind": "tmux", "block": "a", "session": "b"},
            })),
            "work",
        ),
    ];
    for id in &ids {
        state.update(id, connected());
    }
    let question = close_question(&state, &ids, &prefs).expect("a question");
    assert_eq!(
        question.description,
        "This will end 1 terminal and disconnect 2 sessions."
    );
    assert!(question.destructive);
    assert_eq!(question.dont_ask_again, None);
    for id in &ids {
        state.close(id);
    }
    assert_eq!(state.tabs.len(), 0);
}

// describe: one pane per tab

#[test]
fn opens_a_standalone_tab_on_its_own_and_restores_the_entire_split_from_either_member() {
    let mut state = grouped();
    let a = state.open_pane(host("a"), None, None, None);
    let b = state.open_pane(host("b"), None, beside(&a, PaneDirection::Right), None);
    resize_root(&mut state, 0.63);
    let split = state.root.clone();
    let c = state.open_pane(host("a"), None, None, None);
    assert_eq!(visible(&state), shown(&[&c]));
    assert_eq!(tile_of(&state, &c), None);
    let tile = tile_of(&state, &a).expect("a tile");
    assert_eq!(tile.members, ids_of(&[&a, &b]));
    assert!(!tile.visible);
    assert!(!is_on_screen(&state.tab_views, &b));
    state.activate(&b);
    assert_eq!(visible(&state), shown(&[&a, &b]));
    assert_eq!(state.root, split);
    state.activate(&a);
    assert_eq!(state.active_id.as_ref(), Some(&a));
    state.activate(&c);
    assert_eq!(visible(&state), shown(&[&c]));
    state.activate(&a);
    assert_eq!(state.root, split);
    assert_eq!(order(&state), ids_of(&[&a, &b, &c]));
}

#[test]
fn keeps_separate_mixed_host_layouts_and_moves_only_the_dragged_tab_between_them() {
    let mut state = grouped();
    let a = state.open_pane(host("a"), None, None, None);
    let files = state.open_pane(
        host("a"),
        Some(PaneTool::Files),
        beside(&a, PaneDirection::Down),
        None,
    );
    let b = state.open_pane(host("b"), None, None, None);
    let ports = state.open_pane(
        host("c"),
        Some(PaneTool::Ports),
        beside(&b, PaneDirection::Right),
        None,
    );
    assert_eq!(visible(&state), shown(&[&b, &ports]));
    state.activate(&files);
    assert_eq!(visible(&state), shown(&[&a, &files]));
    state.show_beside(&files, PaneDirection::Left, Some(&ports), None);
    assert_eq!(visible(&state), shown(&[&b, &files, &ports]));
    assert_eq!(order(&state), ids_of(&[&a, &b, &files, &ports]));
    state.activate(&a);
    assert_eq!(visible(&state), shown(&[&a]));
    state.activate(&ports);
    assert_eq!(visible(&state), shown(&[&b, &files, &ports]));
    state.show_alone(&[&files]);
    assert_eq!(visible(&state), shown(&[&files]));
    assert_eq!(tile_of(&state, &files), None);
    state.activate(&b);
    assert_eq!(visible(&state), shown(&[&b, &ports]));
    assert_eq!(state.layouts.len(), 1);
}

#[test]
fn places_a_resumed_session_as_a_unit_at_the_edge_and_keeps_its_split_ratios() {
    let mut state = grouped();
    let a = state.open_pane(host("a"), None, None, None);
    let b = state.open_pane(host("b"), None, beside(&a, PaneDirection::Right), None);
    let one = state.open_pane(host("kept"), None, None, None);
    let two = state.open_pane(host("kept"), None, beside(&one, PaneDirection::Down), None);
    resize_root(&mut state, 0.62);
    state.fill_pane(&one, &b, Some(PaneDirection::Left), true);
    assert_eq!(visible(&state), shown(&[&one, &two, &a, &b]));
    assert_eq!(
        split_of(branch(&state.root, 0)),
        (SplitDirection::Vertical, 0.62)
    );
    assert_eq!(state.layouts.len(), 1);
    restore_saved(&mut state);
    assert_eq!(visible(&state), shown(&[&one, &two, &a, &b]));
    assert_eq!(state.active_id.as_ref(), Some(&one));
}

#[test]
fn lets_a_pane_leave_a_visible_or_background_split_while_keeping_the_other_panes_and_tabs_open() {
    let mut state = grouped();
    let a = state.open_pane(host("a"), None, None, None);
    let b = state.open_pane(host("b"), None, beside(&a, PaneDirection::Right), None);
    let c = state.open_pane(host("c"), None, beside(&b, PaneDirection::Down), None);
    state.separate_tab(&b);
    assert_eq!(visible(&state), shown(&[&a, &c]));
    assert_eq!(state.active_id.as_ref(), Some(&c));
    assert_eq!(tile_of(&state, &b), None);
    state.activate(&b);
    assert_eq!(visible(&state), shown(&[&b]));
    state.separate_tab(&a);
    assert_eq!(visible(&state), shown(&[&b]));
    assert_eq!(state.layouts.len(), 0);
    assert_eq!(ids(&state), ids_of(&[&a, &b, &c]));
    state.activate(&c);
    assert_eq!(visible(&state), shown(&[&c]));
}

#[test]
fn allows_focus_changes_while_zoomed_and_restores_the_layout_after_a_standalone_tab() {
    let mut state = grouped();
    let shell = state.open_pane(host("a"), None, None, None);
    let files = state.open_pane(
        host("a"),
        Some(PaneTool::Files),
        beside(&shell, PaneDirection::Down),
        None,
    );
    resize_root(&mut state, 0.65);
    let root = state.root.clone();
    state.toggle_zoom(None);
    state.notify_output(&shell);
    assert_eq!(visible(&state), shown(&[&files]));
    assert!(state.unread_output_ids.contains(&shell));

    // A click is never what brings the others back: the tab clicked fills the window instead.
    state.activate(&shell);
    assert_eq!(visible(&state), shown(&[&shell]));
    assert!(!state.unread_output_ids.contains(&shell));
    let b = state.open_pane(host("b"), None, None, None);
    assert_eq!(visible(&state), shown(&[&b]));
    state.activate(&shell);
    assert_eq!(visible(&state), shown(&[&shell, &files]));
    assert_eq!(state.root, root);
    assert_eq!(state.zoomed_pane_id, None);
}

#[test]
fn maps_adjacent_tabs_by_split_membership_across_hosts_and_preserves_both_layouts_on_restore() {
    let mut state = grouped();
    let background = state.open_pane(host("c"), Some(PaneTool::Files), None, None);
    let first = state.open_pane(host("a"), None, None, None);
    let files = state.open_pane(
        host("a"),
        Some(PaneTool::Files),
        beside(&first, PaneDirection::Right),
        None,
    );
    resize_root(&mut state, 0.34);
    let second = state.open_pane(host("a"), None, None, None);
    let b = state.open_pane(host("b"), None, beside(&second, PaneDirection::Down), None);
    resize_root(&mut state, 0.61);
    assert_eq!(visible(&state), shown(&[&second, &b]));
    let key = strip(&state, &[])[1].key.clone();
    let folded: Vec<bool> = strip(&state, &[&key])
        .iter()
        .map(|group| group.expanded)
        .collect();
    assert_eq!(
        order(&state),
        ids_of(&[&background, &first, &files, &second, &b])
    );
    let marks = labels(&state);
    let mark = marks.get(&first).expect("a label");
    assert_eq!(
        (mark.number, mark.joined_left, mark.joined_right),
        (2, false, true)
    );
    assert!(!mark.tile.as_ref().expect("a tile").visible);
    let mark = marks.get(&second).expect("a label");
    assert_eq!(
        (mark.number, mark.joined_left, mark.joined_right),
        (4, false, true)
    );
    assert!(mark.tile.as_ref().expect("a tile").visible);
    assert_eq!(tile_in(&marks, &files), tile_in(&marks, &first));
    assert_eq!(tile_in(&marks, &b), tile_in(&marks, &second));
    assert_ne!(tile_in(&marks, &files), tile_in(&marks, &second));
    assert_eq!(folded, [false, false, true]);
    state.activate(&background);
    restore_saved(&mut state);
    assert_eq!(visible(&state), shown(&[&background]));
    state.activate(&files);
    assert_eq!(visible(&state), shown(&[&first, &files]));
    assert_eq!(split_of(&state.root), (SplitDirection::Horizontal, 0.34));
    state.activate(&b);
    assert_eq!(visible(&state), shown(&[&second, &b]));
    assert_eq!(labels(&state), marks);
}

#[test]
fn moves_a_tab_anywhere_in_a_flat_strip_leaving_its_host_names_and_panes_intact() {
    let mut state = grouped();
    let first = state.open_pane(host("a"), None, None, None);
    let second = state.open_pane(host("a"), None, None, None);
    let b = state.open_pane(host("b"), None, None, None);
    assert_eq!(order(&state), ids_of(&[&first, &second, &b]));
    assert!(state.reorder_tab(&second, &first, Edge::Before));
    assert_eq!(order(&state), ids_of(&[&second, &first, &b]));
    assert!(!state.reorder_tab(&second, &first, Edge::Before));
    assert!(state.reorder_tab(&b, &first, Edge::Before));
    assert_eq!(order(&state), ids_of(&[&second, &b, &first]));
    let marks = labels(&state);
    let mark = marks.get(&first).expect("a label");
    assert_eq!(
        (mark.number, mark.joined_left, mark.joined_right),
        (3, false, false)
    );
    assert_eq!(tile_in(&marks, &second), None);
    assert_eq!(tile_in(&marks, &first), None);
    let sizes: Vec<usize> = strip(&state, &[])
        .iter()
        .map(|group| group.members.len())
        .collect();
    assert_eq!(sizes, [2, 1]);
    state.activate(&second);
    assert!(state.move_tab_within_pane(1));
    assert_eq!(order(&state), ids_of(&[&b, &second, &first]));
    // The strip's order is not the panes'.
    assert_eq!(visible(&state), shown(&[&second]));
}

#[test]
fn reorders_rex_and_tmux_terminals_other_sessions_and_whole_groups_without_disturbing_splits() {
    for kind in ["rex", "tmux"] {
        let mut state = grouped();
        let kept = |block: &str| {
            entry(
                profile(json!({
                    "kind": "ssh",
                    "target": "host",
                    "environment": {"kind": kind, "session": "build", "block": block},
                })),
                "build",
            )
        };
        let a = state.open_pane(kept("1"), None, None, None);
        let b = state.open_pane(kept("2"), None, beside(&a, PaneDirection::Down), None);
        let plain = state.open_pane(host("host"), None, beside(&b, PaneDirection::Right), None);
        let other = state.open_pane(host("other"), None, None, None);
        state.activate(&plain);
        let root = state.root.clone();
        state.reorder_tab(&plain, &b, Edge::Before);
        assert_eq!(order(&state), ids_of(&[&a, &plain, &b, &other]));
        state.toggle_group_headers();
        assert_eq!(order(&state), ids_of(&[&a, &b, &plain, &other]));
        state.activate_tab_index(1);
        assert_eq!(state.active_id.as_ref(), Some(&b));
        state.toggle_group_headers();
        assert_eq!(order(&state), ids_of(&[&a, &plain, &b, &other]));
        state.toggle_group_headers();
        state.reorder_tab(&b, &a, Edge::Before);
        state.reorder_tab(&a, &other, Edge::After);
        assert_eq!(order(&state), ids_of(&[&plain, &other, &b, &a]));
        assert_eq!(state.root, root);
        state.toggle_group_headers();
        state.reorder_tab(&b, &plain, Edge::Before);
        let before = labels(&state);
        restore_saved(&mut state);
        assert_eq!(order(&state), ids_of(&[&b, &plain, &other, &a]));
        assert_eq!(visible(&state), shown(&[&a, &b, &plain]));
        assert_eq!(labels(&state), before);
    }
}

#[test]
fn preserves_unrelated_tab_positions_when_moving_a_group_and_when_dropping_it_back_in_its_place() {
    let mut state = grouped();
    let first = state.open_pane(host("a"), None, None, None);
    let second = state.open_pane(host("a"), None, None, None);
    let b = state.open_pane(host("b"), None, None, None);
    let c = state.open_pane(host("c"), None, None, None);
    state.reorder_tab(&b, &second, Edge::Before);
    assert_eq!(order(&state), ids_of(&[&first, &b, &second, &c]));
    state.toggle_group_headers();
    assert!(!state.reorder_tab(&c, &b, Edge::After));
    state.reorder_tab(&c, &first, Edge::Before);
    assert_eq!(order(&state), ids_of(&[&c, &first, &second, &b]));
    state.toggle_group_headers();
    assert_eq!(order(&state), ids_of(&[&c, &first, &b, &second]));
}

#[test]
fn keeps_pins_first_and_gives_equal_named_rex_and_tmux_sessions_different_marks() {
    let mut state = grouped();
    let open = |state: &mut TabsState, kind: &str, block: &str| {
        state.open(
            profile(json!({
                "kind": "local",
                "environment": {"kind": kind, "session": "same", "block": block},
            })),
            "same",
        )
    };
    let r = open(&mut state, "rex", "1");
    let t = open(&mut state, "tmux", "1");
    let r2 = open(&mut state, "rex", "2");
    let t2 = open(&mut state, "tmux", "2");
    assert_eq!(order(&state), ids_of(&[&r, &t, &r2, &t2]));
    assert_eq!(tile_of(&state, &r), None);
    state.show_beside(&r2, PaneDirection::Right, Some(&r), None);
    state.show_beside(&t2, PaneDirection::Right, Some(&t), None);
    assert_eq!(order(&state), ids_of(&[&r, &r2, &t, &t2]));
    assert_ne!(
        tile_of(&state, &r).map(|tile| tile.index),
        tile_of(&state, &t).map(|tile| tile.index)
    );
    state.set_pinned(&t2, true);
    assert_eq!(order(&state), ids_of(&[&t2, &r, &r2, &t]));
    assert!(!state.reorder_tab(&r, &t2, Edge::Before));
    assert!(state.reorder_tab(&t, &r2, Edge::Before));
    assert_eq!(order(&state), ids_of(&[&t2, &r, &t, &r2]));
}

#[test]
fn says_where_the_tabs_of_each_host_are_all_of_the_screen_part_of_it_or_out_of_sight() {
    let mut state = grouped();
    let colored = |title: &str, color: &str| SessionSetEntry {
        color: Some(color.to_owned()),
        ..host(title)
    };
    let a = state.open_pane(colored("a", RED), None, None, None);
    let files = state.open_pane(
        host("a"),
        Some(PaneTool::Files),
        beside(&a, PaneDirection::Down),
        None,
    );
    state.open_pane(colored("b", BLUE), None, None, None);
    let other = state.open_pane(host("b"), None, None, None);
    state.show_in_place(&other, &files);
    assert_eq!(visible(&state), shown(&[&a, &other]));
    let placed = |state: &TabsState| -> Vec<Placement> {
        strip(state, &[])
            .iter()
            .map(|entry| entry.placement)
            .collect()
    };
    let front = |state: &TabsState| -> Vec<String> {
        strip(state, &[])
            .iter()
            .map(|entry| entry.front.id.clone())
            .collect()
    };

    assert_eq!(placed(&state), [Placement::Split, Placement::Split]);
    let colors: Vec<Option<String>> = strip(&state, &[])
        .iter()
        .map(|entry| entry.color.clone())
        .collect();
    assert_eq!(colors, [Some(RED.to_owned()), Some(BLUE.to_owned())]);
    assert_eq!(front(&state), ids_of(&[&a, &other]));
    state.show_alone(&[&other]);
    assert_eq!(placed(&state), [Placement::Background, Placement::Single]);
    let expanded: Vec<bool> = strip(&state, &[])
        .iter()
        .map(|entry| entry.expanded)
        .collect();
    assert_eq!(expanded, [false, true]);
    state.show_beside(&files, PaneDirection::Right, None, None);
    assert_eq!(visible(&state), shown(&[&other, &files]));
    assert_eq!(front(&state), ids_of(&[&files, &other]));
    // A host's panes leave together from its name.
    let members: Vec<String> = strip(&state, &[])[1]
        .members
        .iter()
        .map(|tab| tab.id.clone())
        .collect();
    let members: Vec<&str> = members.iter().map(String::as_str).collect();
    assert!(state.hide_panes(&members));
    assert_eq!(placed(&state), [Placement::Single, Placement::Background]);
    assert_eq!(visible(&state), shown(&[&files]));
}

#[test]
fn folds_only_the_groups_whose_tabs_were_explicitly_hidden() {
    let mut state = grouped();
    state.open_pane(host("a"), None, None, None);
    let a = state.open_pane(host("a"), None, None, None);
    let b = state.open_pane(host("b"), None, beside(&a, PaneDirection::Right), None);
    let files = state.open_pane(
        host("b"),
        Some(PaneTool::Files),
        beside(&b, PaneDirection::Down),
        None,
    );
    let keys: Vec<String> = strip(&state, &[])
        .iter()
        .map(|entry| entry.key.clone())
        .collect();
    let (first, second) = (keys[0].as_str(), keys[1].as_str());
    let expanded = |state: &TabsState, keys: &[&str]| -> Vec<bool> {
        strip(state, keys)
            .iter()
            .map(|entry| entry.expanded)
            .collect()
    };
    assert_eq!(expanded(&state, &[first]), [false, true]);
    assert_eq!(expanded(&state, &[first, second]), [false, false]);
    state.activate(&a);
    assert_eq!(expanded(&state, &[second]), [true, false]);
    state.close(&files);
    assert_eq!(expanded(&state, &[second]), [true, true]);
}

#[test]
fn distinguishes_login_targets_and_kept_sessions_even_when_labels_and_session_ids_match() {
    let mut state = grouped();
    let mut open = |profile: SessionProfile| state.open(profile, "same");
    open(local());
    open(profile(json!({"kind": "local", "shell": "/bin/bash"})));
    open(ssh("prod"));
    open(ssh("prod"));
    open(profile(
        json!({"kind": "ssh", "target": "prod", "user": "other"}),
    ));
    for kind in ["rex", "tmux"] {
        for block in ["one", "two"] {
            open(profile(json!({
                "kind": "ssh",
                "target": "prod",
                "environment": {"kind": kind, "session": "same", "block": block},
            })));
        }
        open(profile(json!({
            "kind": "ssh",
            "target": "other",
            "environment": {"kind": kind, "session": "same", "block": "one"},
        })));
    }
    let sizes: Vec<usize> = strip(&state, &[])
        .iter()
        .map(|entry| entry.members.len())
        .collect();
    assert_eq!(sizes, [2, 2, 1, 2, 1, 2, 1]);
    assert_eq!(state.groups.as_ref().map(Vec::len), Some(11));
}

/// `sessionTab` of `GroupControls.tsx`: "End session…" asks through the tab the menu is of,
/// or through the first of its mates that is connected.
#[test]
fn ends_the_session_of_a_group_through_a_tab_of_it_that_is_connected() {
    let mut state = grouped();
    let mut open = |block: &str| {
        let id = state.open(
            profile(json!({
                "kind": "local",
                "environment": {"kind": "tmux", "session": "same", "block": block},
            })),
            "work",
        );
        state.update(&id, connected());
        id
    };
    let (first, second) = (open("one"), open("two"));
    state.update(
        &first,
        TabPatch {
            status: Some(TabStatus::Closed),
            ..TabPatch::default()
        },
    );
    let (first, second) = (tab(&state, &first), tab(&state, &second));
    let members = [first, second];
    let ender = |of, members: &[&_]| session_tab(of, members).map(|tab| tab.id.clone());
    assert_eq!(ender(first, &members), Some(second.id.clone()));
    assert_eq!(ender(second, &members), Some(second.id.clone()));
    assert_eq!(ender(first, &[first]), None);
    // A tab that shows no session a server keeps has none to end, whatever its mates show.
    let mut other = grouped();
    let shell = other.open(local(), "zsh");
    other.update(&shell, connected());
    assert_eq!(ender(tab(&other, &shell), &[second]), None);
}

#[test]
fn keeps_focus_and_numbering_when_one_pane_is_replaced_two_are_swapped_or_one_is_closed() {
    let mut state = grouped();
    let a = state.open_pane(host("a"), None, None, None);
    let files = state.open_pane(
        host("a"),
        Some(PaneTool::Files),
        beside(&a, PaneDirection::Down),
        None,
    );
    let b = state.open_pane(host("b"), None, beside(&files, PaneDirection::Right), None);
    assert_eq!(visible(&state), shown(&[&a, &files, &b]));
    let c = state.open_pane(host("c"), None, None, None);
    assert_eq!(visible(&state), shown(&[&c]));
    state.show_in_place(&c, &b);
    assert_eq!(visible(&state), shown(&[&a, &files, &c]));
    state.show_in_place(&b, &c);
    assert_eq!(visible(&state), shown(&[&a, &files, &b]));
    assert_eq!(order(&state), ids_of(&[&a, &files, &b, &c]));
    let (focused, first) = (state.active_pane_id.clone(), state.tabs[0].pane_id.clone());
    state.swap_panes(&focused, &first);
    assert_eq!(visible(&state), shown(&[&b, &files, &a]));
    assert_eq!(order(&state), ids_of(&[&b, &files, &a, &c]));
    state.close(&b);
    assert_eq!(visible(&state), shown(&[&files, &a]));
    state.close(&c);
    assert_eq!(visible(&state), shown(&[&files, &a]));
    state.close(&a);
    state.close(&files);
    assert_eq!(state.active_id, None);
    assert_eq!(state.groups, Some(Vec::new()));
}

#[test]
fn takes_the_pane_of_a_closed_tab_away_and_gives_the_only_pane_on_screen_to_the_next_tab() {
    let mut state = grouped();
    let first = state.open_pane(host("a"), None, None, None);
    let second = state.open_pane(host("a"), None, None, None);
    let third = state.open_pane(host("b"), None, beside(&second, PaneDirection::Right), None);
    assert_eq!(visible(&state), shown(&[&second, &third]));
    state.activate(&second);
    state.close(&second);
    assert_eq!(visible(&state), shown(&[&third]));
    assert_eq!(state.active_id.as_ref(), Some(&third));
    state.close(&third);
    assert_eq!(visible(&state), shown(&[&first]));
    assert_eq!(state.active_id.as_ref(), Some(&first));
}

#[test]
fn preserves_the_layout_when_the_server_assigns_a_permanent_session_id() {
    let mut state = grouped();
    let a = state.open_pane(host("a"), None, None, None);
    let id = state.open_pane(
        entry(
            profile(json!({
                "kind": "local",
                "environment": {"kind": "rex", "startNew": true},
            })),
            "work",
        ),
        None,
        beside(&a, PaneDirection::Left),
        None,
    );
    let pane = state.active_pane_id.clone();
    state.set_rex_terminal(&id, "assigned", "one", None);
    assert_eq!(state.active_pane_id, pane);
    assert_eq!(visible(&state), shown(&[&id, &a]));
}

#[test]
fn shows_an_already_open_tool_beside_another_server_without_duplicating_it() {
    let mut state = grouped();
    open_tool(
        &mut state,
        &ssh("b"),
        PaneTool::Ports,
        "b",
        None,
        None,
        None,
    );
    let ports = state.active_id.clone();
    let source = state.open_pane(host("a"), None, None, None);
    let from = |direction: PaneDirection| ToolSource {
        source: source.clone(),
        direction: Some(direction),
    };
    open_tool(
        &mut state,
        &ssh("b"),
        PaneTool::Ports,
        "b",
        None,
        Some(&from(PaneDirection::Left)),
        None,
    );
    assert_eq!(visible(&state), vec![ports.clone(), Some(source.clone())]);
    assert_eq!(state.tabs.len(), 2);
    // In view already, it only takes the focus.
    state.activate(&source);
    open_tool(
        &mut state,
        &ssh("b"),
        PaneTool::Ports,
        "b",
        None,
        Some(&from(PaneDirection::Down)),
        None,
    );
    assert_eq!(visible(&state), vec![ports.clone(), Some(source.clone())]);
    assert_eq!(state.active_id, ports);
}

#[test]
fn lays_the_terminals_of_a_kept_session_out_together_where_the_pane_in_focus_is() {
    let mut state = grouped();
    let other = state.open_pane(host("z"), None, None, None);
    choose_pane(&mut state, Some(&other), PaneDirection::Right);
    let asking = active(&state);
    let first = state.open_pane(host("a"), None, None, None);
    let second = state.open_pane(host("a"), None, None, None);
    let third = state.open_pane(host("a"), None, None, None);
    assert_eq!(visible(&state), shown(&[&third]));
    let leaf = |id: &str| PaneNode::pane(pane_of(&state, id), Some(id));
    let together = PaneNode::split(
        "kept-1",
        SplitDirection::Horizontal,
        0.3,
        leaf(&first),
        PaneNode::split(
            "kept-2",
            SplitDirection::Vertical,
            0.6,
            leaf(&second),
            leaf(&third),
        ),
    );
    state.show_together(&together);
    assert_eq!(visible(&state), shown(&[&first, &second, &third]));
    state.fill_pane(&third, &asking, None, false);
    state.close(&asking);
    assert_eq!(visible(&state), shown(&[&other, &first, &second, &third]));
    let kept = branch(&state.root, 1).as_split().expect("a split");
    assert_eq!(kept.ratio, 0.3);
    assert_eq!(split_of(&kept.children[1]), (SplitDirection::Vertical, 0.6));
    assert_eq!(state.active_id.as_ref(), Some(&third));
    // Each is a pane like any other afterwards.
    assert!(state.hide_panes(&[&second]));
    assert_eq!(visible(&state), shown(&[&other, &first, &third]));
}

#[test]
fn restores_what_was_in_view_with_its_geometry_tools_and_selection() {
    let mut state = grouped();
    let parked = state.open_pane(host("c"), None, None, None);
    let shell = state.open_pane(host("a"), None, None, None);
    let files = state.open_pane(
        host("a"),
        Some(PaneTool::Files),
        beside(&shell, PaneDirection::Down),
        None,
    );
    resize_root(&mut state, 0.62);
    let ports = state.open_pane(
        host("b"),
        Some(PaneTool::Ports),
        beside(&files, PaneDirection::Left),
        None,
    );
    let lower = branch(&state.root, 1).id().to_owned();
    state.resize_split(&lower, 0.35);
    assert_eq!(visible(&state), shown(&[&shell, &ports, &files]));

    restore_saved(&mut state);
    assert_eq!(order(&state), ids_of(&[&parked, &shell, &ports, &files]));
    assert_eq!(visible(&state), shown(&[&shell, &ports, &files]));
    assert_eq!(state.active_id.as_ref(), Some(&ports));
    assert_eq!(
        state.tab(&ports).and_then(|item| item.tool),
        Some(PaneTool::Ports)
    );
    assert_eq!(split_of(&state.root), (SplitDirection::Vertical, 0.62));
    assert_eq!(
        split_of(branch(&state.root, 1)),
        (SplitDirection::Horizontal, 0.35)
    );
    state.activate(&parked);
    assert_eq!(visible(&state), shown(&[&parked]));
    state.activate(&shell);
    assert_eq!(visible(&state), shown(&[&shell, &ports, &files]));
}

#[test]
fn reads_a_workspace_saved_when_each_host_kept_a_layout_of_its_own() {
    let mut state = grouped();
    let first = state.open_pane(host("a"), None, None, None);
    let second = state.open_pane(host("a"), None, beside(&first, PaneDirection::Down), None);
    let b = state.open_pane(host("b"), None, beside(&second, PaneDirection::Right), None);
    let c = state.open_pane(host("c"), None, beside(&b, PaneDirection::Right), None);
    let layout = saved(&state);
    // One entry per host: `a` showed both of its panes, `b` was out of sight, `c` was in view.
    let older = |tabs_only: bool| WorkspaceLayout {
        group_focus: Some(vec![
            GroupFocus {
                tab_id: second.clone(),
                tabs_only,
                order: Some(0),
                visible: Some(true),
            },
            GroupFocus {
                tab_id: b.clone(),
                tabs_only: false,
                order: Some(1),
                visible: Some(false),
            },
            GroupFocus {
                tab_id: c.clone(),
                tabs_only: false,
                order: Some(2),
                visible: Some(true),
            },
        ]),
        ..layout.clone()
    };
    state.restore(&older(false), RestoreWorkspaceOptions::default());
    assert_eq!(visible(&state), shown(&[&first, &second, &c]));
    assert_eq!(order(&state), ids_of(&[&first, &second, &b, &c]));
    // A host that showed its panes as tabs had only the one in front in view.
    state.restore(&older(true), RestoreWorkspaceOptions::default());
    assert_eq!(visible(&state), shown(&[&second, &c]));
    assert_eq!(order(&state), ids_of(&[&first, &second, &b, &c]));
}

#[test]
fn folds_tabs_out_of_sight_into_a_strip_when_the_shared_strip_is_switched_off() {
    let mut state = grouped();
    let first = state.open_pane(host("a"), None, None, None);
    let second = state.open_pane(host("b"), None, None, None);
    let third = state.open_pane(host("b"), None, None, None);
    state.set_grouped(false);
    assert_eq!(visible(&state), shown(&[&third]));
    assert_eq!(order(&state), ids_of(&[&first, &second, &third]));
    state.activate(&first);
    assert_eq!(visible(&state), shown(&[&first]));
}

#[test]
fn adds_a_pane_that_asks_what_to_show_beside_a_tab_and_fills_it_where_it_is() {
    let mut state = grouped();
    let shell = state.open_pane(host("a"), None, None, None);
    let other = state.open_pane(host("b"), None, beside(&shell, PaneDirection::Right), None);
    state.activate(&shell);
    choose_pane(&mut state, Some(&shell), PaneDirection::Down);
    let asking = active(&state);
    let pane = tab(&state, &asking);
    assert_eq!(pane.tool, Some(PaneTool::New));
    assert_eq!(pane.title, "a");
    assert_eq!(
        member_name(tab(&state, &asking), Some(&state.tabs)),
        "New pane"
    );
    assert_eq!(visible(&state), shown(&[&shell, &asking, &other]));
    // In the strip it is one of its host's tabs.
    let sizes: Vec<usize> = strip(&state, &[])
        .iter()
        .map(|entry| entry.members.len())
        .collect();
    assert_eq!(sizes, [2, 1]);

    // A host asks one question at a time.
    state.activate(&shell);
    choose_pane(&mut state, Some(&shell), PaneDirection::Right);
    assert_eq!(state.active_id.as_ref(), Some(&asking));
    assert_eq!(state.tabs.len(), 3);
    // Out of sight, the pane that is asking comes to the side asked for.
    assert!(state.hide_panes(&[&asking]));
    choose_pane(&mut state, Some(&shell), PaneDirection::Down);
    assert_eq!(visible(&state), shown(&[&shell, &asking, &other]));
    assert_eq!(state.tabs.len(), 3);

    let active_pane_id = state.active_pane_id.clone();
    let upper = branch(&state.root, 0).id().to_owned();
    state.resize_split(&upper, 0.7);
    let files = state.open_pane(
        host("a"),
        Some(PaneTool::Files),
        beside(&shell, PaneDirection::Right),
        Some(&asking),
    );
    assert_eq!(visible(&state), shown(&[&shell, &files, &other]));
    assert_eq!(state.active_pane_id, active_pane_id);
    assert_eq!(
        split_of(branch(&state.root, 0)),
        (SplitDirection::Vertical, 0.7)
    );
    assert!(!state.tabs.iter().any(|tab| tab.id == asking));
}

#[test]
fn opens_a_different_host_where_the_chooser_was_dragged_and_keeps_the_new_arrangement_on_restore() {
    let mut state = grouped();
    let shell = state.open_pane(host("a"), None, None, None);
    let files = state.open_pane(
        host("a"),
        Some(PaneTool::Files),
        beside(&shell, PaneDirection::Down),
        None,
    );
    choose_pane(&mut state, Some(&shell), PaneDirection::Right);
    let asking = active(&state);
    assert_eq!(visible(&state), shown(&[&shell, &asking, &files]));
    state.show_at_edge(&asking, PaneDirection::Up, None);
    resize_root(&mut state, 0.3);
    let pane = state.active_pane_id.clone();
    // `openLocalTerminal(asking, { plain: true })`, with the preferences as they start.
    let other = open_default_local_terminal(
        &mut state,
        &mut LaunchGuard::default(),
        &PrefsState::default(),
        Some(&asking),
        Instant::now(),
    );
    assert_eq!(visible(&state), shown(&[&other, &shell, &files]));
    assert_eq!(state.active_pane_id, pane);
    assert!(!state.tabs.iter().any(|tab| tab.id == asking));
    restore_saved(&mut state);
    assert_eq!(visible(&state), shown(&[&other, &shell, &files]));
    assert_eq!(split_of(&state.root), (SplitDirection::Vertical, 0.3));
}

#[test]
fn places_an_existing_tool_in_a_moved_chooser_without_changing_its_terminal_neighbours() {
    let mut state = grouped();
    let ports = state.open_pane(host("b"), Some(PaneTool::Ports), None, None);
    let shell = state.open_pane(host("a"), None, None, None);
    let other = state.open_pane(host("c"), None, beside(&shell, PaneDirection::Right), None);
    let split = ToolSource {
        source: shell.clone(),
        direction: Some(PaneDirection::Down),
    };
    choose_pane(&mut state, Some(&split.source), PaneDirection::Down);
    let asking = active(&state);
    state.show_in_place(&asking, &other);
    assert_eq!(visible(&state), shown(&[&shell, &other, &asking]));
    open_tool(
        &mut state,
        &ssh("b"),
        PaneTool::Ports,
        "b",
        None,
        Some(&split),
        Some(&asking),
    );
    assert_eq!(visible(&state), shown(&[&shell, &other, &ports]));
    assert_eq!(state.tabs.len(), 3);
}

#[test]
fn opens_the_choice_in_a_tab_of_its_own_when_there_is_no_session_to_add_a_pane_to() {
    let mut state = grouped();
    choose_pane(&mut state, None, PaneDirection::Right);
    let listed: Vec<(Option<&SessionProfile>, &str)> = state
        .tabs
        .iter()
        .map(|tab| (tab.profile.as_ref(), tab.title.as_str()))
        .collect();
    assert_eq!(listed, [(None::<&SessionProfile>, "New tab")]);
    choose_pane(&mut state, None, PaneDirection::Right);
    assert_eq!(state.tabs.len(), 1);
}

#[test]
fn starts_a_new_remote_rex_or_tmux_session_in_its_own_tab_beside_an_existing_layout() {
    for kind in ["rex", "tmux"] {
        let mut state = grouped();
        let first = state.open_pane(host("a"), None, None, None);
        let second = state.open_pane(host("b"), None, beside(&first, PaneDirection::Right), None);
        choose_pane(&mut state, None, PaneDirection::Right);
        let empty = active(&state);
        assert_eq!(visible(&state), shown(&[&empty]));
        // `newKeptSession(kind)` as the environment of the profile.
        let kept = profile(json!({
            "kind": "ssh",
            "target": "b",
            "environment": {"kind": kind, "startNew": true},
        }));
        let id = state.open_pane(entry(kept, "b"), None, None, Some(&empty));
        assert_eq!(visible(&state), shown(&[&id]));
        assert_eq!(ids(&state), ids_of(&[&first, &second, &id]));
        assert_eq!(strip(&state, &[]).len(), 3);
        state.set_rex_terminal(&id, "s1", "t1", None);
        assert_eq!(visible(&state), shown(&[&id]));
        state.activate(&first);
        assert_eq!(visible(&state), shown(&[&first, &second]));
    }
}

#[test]
fn keeps_a_pane_that_is_still_asking_out_of_the_sidebar_and_of_saved_workspaces() {
    let mut state = grouped();
    let shell = state.open_pane(host("a"), None, None, None);
    choose_pane(&mut state, Some(&shell), PaneDirection::Right);
    let of_host: Vec<String> = host_session_tabs(&state.root, &state.tabs, "ssh:a")
        .into_iter()
        .map(|tab| tab.id.clone())
        .collect();
    assert_eq!(of_host, ids_of(&[&shell]));
    let sessions: Vec<PersistableTab> = state
        .tabs
        .iter()
        .filter(|tab| tab.profile.is_some())
        .filter_map(persistable_tab)
        .collect();
    let kept = serialize_workspace(
        &workspace_root(
            state.groups.as_deref().expect("the one shared strip"),
            &state.root,
            state.stage.as_ref(),
            Some(&state.layouts),
        ),
        &sessions,
        &state.active_pane_id,
        None,
    );
    let written = serde_json::to_string(&kept).expect("JSON");
    assert!(!written.contains(r#""tool":"new""#));
    assert!(written.contains(&shell));
}

#[test]
fn converts_an_old_strip_with_a_tab_out_of_sight_without_reusing_the_active_pane_id() {
    let mut state = grouped();
    state.set_grouped(false);
    let a = state.open(ssh("a"), "a");
    let b = state.open(ssh("b"), "b");
    state.set_grouped(true);
    let panes: HashSet<&str> = state.tabs.iter().map(|tab| tab.pane_id.as_str()).collect();
    assert_eq!(panes.len(), 2);
    assert_eq!(visible(&state), shown(&[&b]));
    state.show_beside(&a, PaneDirection::Down, None, None);
    assert_eq!(visible(&state), shown(&[&b, &a]));
}

// describe: the new pane host list

#[test]
fn prefers_the_first_hidden_tab_then_the_first_visible_one_and_ignores_other_hosts() {
    let mut state = grouped();
    let first = state.open_pane(host("example"), None, None, None);
    let second = state.open_pane(host("example"), None, None, None);
    let third = state.open_pane(host("example"), None, None, None);
    state.activate(&first);
    let lookup = |state: &TabsState, profile: &SessionProfile| {
        open_pane_targets(&state.tabs, &state.tab_views, true)
            .of(profile)
            .map(str::to_owned)
    };
    assert_eq!(lookup(&state, &ssh("example")), Some(second.clone()));
    assert_eq!(lookup(&state, &ssh("other")), None);
    state.close(&second);
    state.close(&third);
    assert_eq!(lookup(&state, &ssh("example")), Some(first.clone()));
    assert_eq!(
        open_pane_targets(&state.tabs, &[], false).of(&ssh("example")),
        None
    );
}

#[test]
fn reuses_a_busy_serial_device_across_profiles_even_without_grouped_tabs() {
    let mut state = grouped();
    let serial = connections()
        .into_iter()
        .map(|(profile, _, _)| profile)
        .find(|profile| matches!(profile, SessionProfile::Serial(_)))
        .expect("Missing serial connection");
    let saved_as = |profile_id: &str| {
        let mut profile = serial.clone();
        let SessionProfile::Serial(port) = &mut profile else {
            panic!("Missing serial connection");
        };
        port.profile_id = Some(profile_id.to_owned());
        profile
    };
    let id = state.open(saved_as("original"), "Device");
    let lookup = |state: &TabsState| {
        open_pane_targets(&state.tabs, &[], false)
            .of(&saved_as("other"))
            .map(str::to_owned)
    };
    assert_eq!(lookup(&state), Some(id.clone()));
    state.update(
        &id,
        TabPatch {
            status: Some(TabStatus::Closed),
            ..TabPatch::default()
        },
    );
    assert_eq!(lookup(&state), None);
}
