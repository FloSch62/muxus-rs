//! tests/unit/client/tab-group-splits.test.ts
//!
//! The `splitInheritsSession` preference is the `inherits` argument of the split actions, and
//! what a Rex server or tmux would answer is their `sibling`: none of the sessions split here
//! is kept by one.

use std::time::Instant;

use serde_json::json;

use super::RED;
use super::fixtures::*;
use crate::state::canvas_drop::{
    CanvasDrag, RailDrag, aim_canvas_drop, drop_on_canvas, rail_tab_action,
};
use crate::state::session_actions::{
    LaunchGuard, split_beside, split_copies_session, split_tab_pane,
};
use crate::state::tab_canvas::{can_hide_pane, can_place_tab_beside, is_on_screen};
use crate::state::tab_groups::SplitRequest;
use crate::state::tab_state::{SessionSetEntry, TabPatch, TabsState};
use crate::state::workspace_layout::{
    DropMargin, DropZone, LayoutRect, PaneDirection, PaneNode, PaneTool, SplitDirection, ViewKind,
    drop_zone_at, flatten_pane_layout,
};

/// Tab ids as a list.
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

fn entry(profile: crate::model::SessionProfile, title: &str) -> SessionSetEntry {
    SessionSetEntry {
        profile,
        title: title.to_owned(),
        color: None,
    }
}

fn active(state: &TabsState) -> String {
    state.active_id.clone().expect("a tab in focus")
}

/// The direction of a split: none for a pane.
fn direction_of(node: &PaneNode) -> Option<SplitDirection> {
    node.as_split().map(|split| split.direction)
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> LayoutRect {
    LayoutRect {
        x,
        y,
        width,
        height,
    }
}

// describe: splitting a tab with the mouse

/// `connections[5]![0]`.
fn serial() -> crate::model::SessionProfile {
    connections().swap_remove(5).0
}

/// `usePrefsStore.setState({ splitInheritsSession: true })`, as every test here starts.
const INHERITS: bool = true;

#[test]
fn opens_the_session_again_on_the_side_asked_for_with_nothing_to_answer() {
    let mut state = grouped();
    let shell = state.open_pane(host("a"), None, None, None);
    state.update(
        &shell,
        TabPatch {
            color: Some(Some(RED.to_owned())),
            ..TabPatch::default()
        },
    );
    split_beside(
        &mut state,
        Some(&shell),
        PaneDirection::Right,
        INHERITS,
        None,
    );
    let right = active(&state);
    assert_eq!(tab(&state, &right).profile, Some(ssh("a")));
    assert_eq!(tab(&state, &right).color.as_deref(), Some(RED));
    assert_eq!(tab(&state, &right).tool, None);
    assert_eq!(visible(&state), shown(&[&shell, &right]));
    assert_eq!(direction_of(&state.root), Some(SplitDirection::Horizontal));

    split_beside(
        &mut state,
        Some(&right),
        PaneDirection::Down,
        INHERITS,
        None,
    );
    let below = active(&state);
    assert_eq!(visible(&state), shown(&[&shell, &right, &below]));
    assert_eq!(
        direction_of(branch(&state.root, 1)),
        Some(SplitDirection::Vertical)
    );
    assert!(state.tabs.iter().all(|item| item.tool.is_none()));
}

#[test]
fn splits_the_tab_whose_menu_asked_not_the_one_that_has_the_keyboard() {
    let mut state = grouped();
    let left = state.open_pane(host("a"), None, None, None);
    let right = state.open_pane(host("b"), None, beside(&left, PaneDirection::Right), None);
    assert_eq!(state.active_id.as_ref(), Some(&right));
    assert!(split_tab_pane(
        &mut state,
        &left,
        PaneDirection::Down,
        INHERITS,
        None
    ));
    let below = active(&state);
    assert_eq!(tab(&state, &below).profile, Some(ssh("a")));
    assert_eq!(visible(&state), shown(&[&left, &below, &right]));
    assert!(!split_tab_pane(
        &mut state,
        "gone",
        PaneDirection::Right,
        INHERITS,
        None
    ));
}

#[test]
fn asks_what_to_show_where_there_is_no_session_to_open_again() {
    let mut state = grouped();
    let shell = state.open_pane(host("a"), None, None, None);
    assert!(split_copies_session(Some(tab(&state, &shell)), true));
    assert!(!split_copies_session(Some(tab(&state, &shell)), false));
    assert!(!split_copies_session(None, true));

    let files = state.open_pane(
        host("a"),
        Some(PaneTool::Files),
        beside(&shell, PaneDirection::Right),
        None,
    );
    assert!(!split_copies_session(Some(tab(&state, &files)), true));
    split_beside(
        &mut state,
        Some(&files),
        PaneDirection::Down,
        INHERITS,
        None,
    );
    let asking = active(&state);
    assert_eq!(tab(&state, &asking).tool, Some(PaneTool::New));
    let new_pane = tab(&state, &asking).new_pane.as_ref().expect("a new pane");
    assert_eq!(
        (new_pane.source.as_str(), new_pane.direction),
        (files.as_str(), PaneDirection::Down)
    );
    state.close(&asking);

    let console = state.open_pane(entry(serial(), "Console"), None, None, None);
    assert!(!split_copies_session(Some(tab(&state, &console)), true));
    split_beside(
        &mut state,
        Some(&console),
        PaneDirection::Right,
        INHERITS,
        None,
    );
    assert_eq!(tab(&state, &active(&state)).tool, Some(PaneTool::New));
}

#[test]
fn asks_every_time_once_new_splits_no_longer_continue_the_session() {
    let mut state = grouped();
    // `usePrefsStore.setState({ splitInheritsSession: false })`
    let inherits = false;
    let shell = state.open_pane(host("a"), None, None, None);
    split_tab_pane(&mut state, &shell, PaneDirection::Right, inherits, None);
    assert_eq!(state.tabs.len(), 2);
    let asking = tab(&state, &active(&state));
    assert_eq!(asking.tool, Some(PaneTool::New));
    let new_pane = asking.new_pane.as_ref().expect("a new pane");
    assert_eq!(
        (new_pane.source.as_str(), new_pane.direction),
        (shell.as_str(), PaneDirection::Right)
    );
}

#[test]
fn splits_around_the_tab_in_a_pane_that_has_a_strip_of_its_own() {
    let mut state = grouped();
    state.set_grouped(false);
    let first = state.open(ssh("a"), "a");
    let second = state.open(ssh("b"), "b");
    assert_eq!(state.active_id.as_ref(), Some(&second));
    assert!(split_tab_pane(
        &mut state,
        &first,
        PaneDirection::Right,
        INHERITS,
        None
    ));
    assert_eq!(direction_of(&state.root), Some(SplitDirection::Horizontal));
    let added = state.tabs.last().expect("a tab");
    assert_eq!(added.profile, Some(ssh("a")));
    assert_eq!(added.pane_id, state.active_pane_id);
    assert_ne!(added.pane_id, tab(&state, &first).pane_id);
    state.set_grouped(true);
}

// describe: dropping sidebar icons on the tab strip

#[test]
fn uses_the_tab_under_the_pointer_and_leaves_its_split_intact() {
    let mut state = grouped();
    let a = state.open_pane(host("a"), None, None, None);
    let b = state.open_pane(host("b"), None, beside(&a, PaneDirection::Right), None);
    let pane = state.active_pane_id.clone();
    let open = rail_tab_action(&state, RailDrag::Workloads, &pane, Some(&a));
    assert_eq!(visible(&state), shown(&[&a, &b]));
    assert_eq!(state.active_id.as_ref(), Some(&b));
    open.expect("an action").run(&mut state);
    let tool = active(&state);
    assert_eq!(visible(&state), shown(&[&tool]));
    assert_eq!(tab(&state, &tool).profile, Some(ssh("a")));
    assert_eq!(tab(&state, &tool).tool, Some(PaneTool::Workloads));
    state.activate(&b);
    assert_eq!(visible(&state), shown(&[&a, &b]));
    rail_tab_action(&state, RailDrag::Workloads, &pane, Some(&a))
        .expect("an action")
        .run(&mut state);
    assert_eq!(state.active_id.as_ref(), Some(&tool));
    assert_eq!(state.tabs.len(), 3);
}

#[test]
fn uses_the_current_session_on_empty_space_and_respects_the_chosen_sessions_capabilities() {
    let mut state = grouped();
    let local_id = state.open_pane(entry(local(), "Local"), None, None, None);
    let ssh_id = state.open_pane(host("a"), None, None, None);
    let pane = state.active_pane_id.clone();
    assert_eq!(
        rail_tab_action(&state, RailDrag::Ports, &pane, Some(&local_id)),
        None
    );
    assert_eq!(
        rail_tab_action(&state, RailDrag::Files, &pane, Some("missing")),
        None
    );
    state.update(
        &ssh_id,
        TabPatch {
            sftp_available: Some(Some(false)),
            ..TabPatch::default()
        },
    );
    assert_eq!(rail_tab_action(&state, RailDrag::Git, &pane, None), None);
    assert_eq!(
        rail_tab_action(&state, RailDrag::Workloads, &pane, None),
        None
    );
    rail_tab_action(&state, RailDrag::Ports, &pane, None)
        .expect("an action")
        .run(&mut state);
    let last = state.tabs.last().expect("a tab");
    assert_eq!(last.profile, Some(ssh("a")));
    assert_eq!(last.tool, Some(PaneTool::Ports));
}

#[test]
fn opens_files_in_the_chosen_terminals_directory_including_on_an_independent_strip() {
    let mut state = grouped();
    let cwd = |path: &str| TabPatch {
        terminal_cwd: Some(Some(path.to_owned())),
        ..TabPatch::default()
    };
    state.set_grouped(false);
    let first = state.open_pane(host("a"), None, None, None);
    state.update(&first, cwd("/first"));
    let other = state.open_pane(host("a"), None, None, None);
    state.update(&other, cwd("/other"));
    let pane = state.active_pane_id.clone();
    state.open_pane(host("b"), None, beside(&other, PaneDirection::Right), None);
    rail_tab_action(&state, RailDrag::Files, &pane, Some(&other))
        .expect("an action")
        .run(&mut state);
    assert_eq!(state.active_pane_id, pane);
    let last = state.tabs.last().expect("a tab");
    assert_eq!(last.pane_id, pane);
    assert_eq!(last.tool, Some(PaneTool::Files));
    assert_eq!(last.terminal_cwd.as_deref(), Some("/other"));
}

#[test]
fn opens_the_sessions_and_host_monitor_tabs_without_a_host() {
    let mut state = grouped();
    state.open_empty();
    let pane = state.active_pane_id.clone();
    rail_tab_action(&state, RailDrag::Pane, &pane, None)
        .expect("an action")
        .run(&mut state);
    let pane = state.active_pane_id.clone();
    rail_tab_action(&state, RailDrag::Monitor, &pane, None)
        .expect("an action")
        .run(&mut state);
    let views: Vec<Option<ViewKind>> = state.tabs.iter().map(|tab| tab.view).collect();
    assert_eq!(views, [Some(ViewKind::Hosts), Some(ViewKind::Monitor)]);
}

// describe: placing a tab beside a pane

fn drag(tab_id: &str) -> CanvasDrag {
    CanvasDrag::Tab {
        tab_id: tab_id.to_owned(),
        transfer_id: "local".to_owned(),
    }
}

fn rect_of(state: &TabsState, id: &str) -> LayoutRect {
    flatten_pane_layout(&state.root)
        .panes
        .into_iter()
        .find(|entry| entry.pane.active_tab_id.as_deref() == Some(id))
        .expect("the pane of the tab")
        .rect
}

fn preview_right(state: &TabsState, id: &str, beside: &str) -> Option<LayoutRect> {
    let LayoutRect {
        x,
        y,
        width,
        height,
    } = rect_of(state, beside);
    let zone = drop_zone_at(&state.root, x + width * 0.9, y + height / 2.0, None, None);
    aim_canvas_drop(state, &drag(id), zone.as_ref()).map(|aim| aim.zone.rect())
}

/// `dropOnCanvas(drag, zone, [])`.
fn drop_tab(state: &mut TabsState, id: &str, zone: &DropZone) {
    drop_on_canvas(
        state,
        &drag(id),
        zone,
        &[],
        &mut LaunchGuard::default(),
        Instant::now(),
        &|profile, _| profile,
    );
}

/// `zone.kind`.
fn kind_of(zone: &DropZone) -> &'static str {
    match zone {
        DropZone::Edge { .. } => "edge",
        DropZone::Side { .. } => "side",
        DropZone::Center { .. } => "center",
        DropZone::View { .. } => "view",
    }
}

#[test]
fn previews_and_tiles_a_tab_dropped_on_the_middle_of_a_standalone_terminal() {
    let mut state = grouped();
    let a = state.open_pane(host("a"), None, None, None);
    let b = state.open_pane(host("b"), None, None, None);
    let aim = aim_canvas_drop(
        &state,
        &drag(&a),
        drop_zone_at(&state.root, 0.5, 0.5, None, None).as_ref(),
    )
    .expect("an aim");
    let DropZone::Side {
        direction, rect, ..
    } = &aim.zone
    else {
        panic!("not the side of a pane: {:?}", aim.zone);
    };
    assert_eq!(
        (*direction, rect.x, rect.width),
        (PaneDirection::Right, 0.5, 0.5)
    );
    drop_tab(&mut state, &a, &aim.zone);
    assert_eq!(visible(&state), shown(&[&b, &a]));
}

#[test]
fn shows_a_tab_that_is_out_of_sight_on_the_chosen_side_of_the_one_in_view() {
    let mut state = grouped();
    let a = state.open_pane(host("a"), None, None, None);
    let b = state.open_pane(host("b"), None, None, None);
    assert_eq!(visible(&state), shown(&[&b]));

    let pane = pane_of(&state, &b);
    assert!(state.place_tab_beside(&a, &pane, PaneDirection::Left));
    assert_eq!(visible(&state), shown(&[&a, &b]));
    assert_eq!(
        state.stage.as_ref().and_then(direction_of),
        Some(SplitDirection::Horizontal)
    );
    assert_eq!(state.active_id.as_ref(), Some(&a));

    // Dropped again, it only changes sides.
    let pane = pane_of(&state, &b);
    assert!(state.place_tab_beside(&a, &pane, PaneDirection::Down));
    assert_eq!(visible(&state), shown(&[&b, &a]));
    assert_eq!(
        state.stage.as_ref().and_then(direction_of),
        Some(SplitDirection::Vertical)
    );
    assert_eq!(state.tabs.len(), 2);
}

#[test]
fn brings_only_the_tab_that_was_placed_of_a_host_with_several() {
    let mut state = grouped();
    let a = state.open_pane(host("a"), None, None, None);
    let first = state.open_pane(host("b"), None, None, None);
    let second = state.open_pane(host("b"), None, None, None);
    state.activate(&a);
    assert_eq!(visible(&state), shown(&[&a]));

    let pane = pane_of(&state, &a);
    assert!(state.place_tab_beside(&first, &pane, PaneDirection::Right));
    assert_eq!(visible(&state), shown(&[&a, &first]));
    assert!(!is_on_screen(&state.tab_views, &second));
}

#[test]
fn lands_beside_the_pane_it_is_dropped_on_whatever_else_its_host_shows() {
    let mut state = grouped();
    let b = state.open_pane(host("b"), None, None, None);
    let a = state.open_pane(host("a"), None, None, None);
    let files = state.open_pane(
        host("a"),
        Some(PaneTool::Files),
        beside(&a, PaneDirection::Down),
        None,
    );
    assert_eq!(visible(&state), shown(&[&a, &files]));

    assert_eq!(
        preview_right(&state, &b, &a),
        Some(rect(0.5, 0.0, 0.5, 0.5))
    );
    let pane = pane_of(&state, &a);
    assert!(state.place_tab_beside(&b, &pane, PaneDirection::Right));
    assert_eq!(visible(&state), shown(&[&a, &b, &files]));
    assert_eq!(rect_of(&state, &b), rect(0.5, 0.0, 0.5, 0.5));
}

#[test]
fn puts_two_tabs_of_one_host_side_by_side_like_any_two() {
    let mut state = grouped();
    let first = state.open_pane(host("a"), None, None, None);
    let second = state.open_pane(host("a"), None, None, None);
    assert_eq!(visible(&state), shown(&[&second]));
    assert_eq!(
        preview_right(&state, &first, &second),
        Some(rect(0.5, 0.0, 0.5, 1.0))
    );

    let pane = pane_of(&state, &second);
    assert!(state.place_tab_beside(&first, &pane, PaneDirection::Right));
    assert_eq!(visible(&state), shown(&[&second, &first]));
    assert_eq!(
        preview_right(&state, &first, &second),
        Some(rect_of(&state, &first))
    );
}

#[test]
fn refuses_a_tab_on_its_own_pane() {
    let mut state = grouped();
    let a = state.open_pane(host("a"), None, None, None);
    let b = state.open_pane(host("b"), None, None, None);
    let before = state.root.clone();
    let pane = pane_of(&state, &b);
    assert!(!can_place_tab_beside(&state, &b, &pane));
    assert_eq!(preview_right(&state, &b, &b), None);
    assert!(!state.place_tab_beside(&b, &pane, PaneDirection::Right));
    assert_eq!(state.root, before);
    assert!(can_place_tab_beside(&state, &a, &pane_of(&state, &b)));
}

#[test]
#[ignore = "needs the rex/tmux environment target in muxus_core"]
fn uses_the_heading_centre_side_and_outer_edge_for_a_tmux_or_rex_tab() {
    for kind in ["tmux", "rex"] {
        let mut state = grouped();
        let a = state.open_pane(host("a"), None, None, None);
        let b = state.open_pane(host("b"), None, beside(&a, PaneDirection::Right), None);
        let kept = state.open_pane(
            entry(
                profile(json!({
                    "kind": "ssh",
                    "target": "a",
                    "environment": {"kind": kind, "session": "s", "block": "t"},
                })),
                "s",
            ),
            None,
            None,
            None,
        );
        state.show_in_place(&kept, &b);
        let margin = DropMargin { x: 0.03, y: 0.03 };
        let drop_at = |state: &mut TabsState, id: &str, x: f64, y: f64, heading: Option<&str>| {
            let zone = drop_zone_at(&state.root, x, y, Some(margin), heading);
            let aim = aim_canvas_drop(state, &drag(id), zone.as_ref()).expect("an aim");
            drop_tab(state, id, &aim.zone);
            let (landed, aimed) = (rect_of(state, id), aim.zone.rect());
            for (landed, aimed) in [
                (landed.x, aimed.x),
                (landed.y, aimed.y),
                (landed.width, aimed.width),
                (landed.height, aimed.height),
            ] {
                // `toBeCloseTo(aimed, 10)`
                assert!((landed - aimed).abs() < 0.5e-10, "{landed} is not {aimed}");
            }
            kind_of(&aim.zone)
        };
        let heading = pane_of(&state, &a);
        assert_eq!(
            drop_at(&mut state, &kept, 0.2, 0.01, Some(&heading)),
            "center"
        );
        assert_eq!(visible(&state), shown(&[&kept, &a]));
        assert_eq!(drop_at(&mut state, &b, 0.25, 0.5, None), "center");
        assert_eq!(visible(&state), shown(&[&b, &a]));
        assert_eq!(drop_at(&mut state, &kept, 0.25, 0.9, None), "side");
        assert_eq!(visible(&state), shown(&[&b, &kept, &a]));
        assert_eq!(drop_at(&mut state, &kept, 0.99, 0.5, None), "edge");
        assert_eq!(visible(&state), shown(&[&b, &a, &kept]));
        assert_eq!(ids(&state), ids_of(&[&a, &b, &kept]));
    }
}

// describe: leaving a split

#[test]
fn shows_one_tab_alone_and_keeps_the_others_open() {
    let mut state = grouped();
    let a = state.open_pane(host("a"), None, None, None);
    let b = state.open_pane(host("b"), None, None, None);
    state.show_beside(&a, PaneDirection::Right, None, None);
    assert_eq!(visible(&state), shown(&[&b, &a]));

    state.show_alone(&[&a]);
    assert_eq!(visible(&state), shown(&[&a]));
    assert!(state.stage.as_ref().is_some_and(PaneNode::is_pane));
    assert_eq!(state.active_id.as_ref(), Some(&a));
    assert_eq!(ids(&state), ids_of(&[&a, &b]));
    // A click on the other tab now shows that one, alone.
    state.activate(&b);
    assert_eq!(visible(&state), shown(&[&b]));
}

#[test]
fn hides_any_pane_while_another_stays_one_of_three_of_a_host_included() {
    let mut state = grouped();
    let first = state.open_pane(host("a"), None, None, None);
    let second = state.open_pane(host("a"), None, beside(&first, PaneDirection::Right), None);
    let third = state.open_pane(host("a"), None, beside(&second, PaneDirection::Right), None);
    assert_eq!(visible(&state), shown(&[&first, &second, &third]));
    let hidable: Vec<bool> = [&first, &second, &third]
        .into_iter()
        .map(|id| can_hide_pane(&state.tab_views, id))
        .collect();
    assert_eq!(hidable, [true, true, true]);

    assert!(state.hide_panes(&[&second]));
    assert_eq!(visible(&state), shown(&[&first, &third]));
    assert_eq!(ids(&state), ids_of(&[&first, &second, &third]));
    // A pane that left a layout stays separate until explicitly tiled.
    state.activate(&second);
    assert_eq!(visible(&state), shown(&[&second]));
    state.show_beside(&first, PaneDirection::Left, None, None);
    assert_eq!(visible(&state), shown(&[&first, &second]));

    assert!(state.hide_panes(&[&first]));
    assert_eq!(visible(&state), shown(&[&second]));
    // The last pane in view has nothing to leave the view to.
    assert!(!can_hide_pane(&state.tab_views, &second));
    assert!(!state.hide_panes(&[&second]));
    assert_eq!(visible(&state), shown(&[&second]));
    assert_eq!(ids(&state), ids_of(&[&first, &second, &third]));
}

#[test]
fn leaves_the_focus_where_it_is_or_gives_it_to_the_pane_that_takes_the_room() {
    let mut state = grouped();
    let a = state.open_pane(host("a"), None, None, None);
    let b = state.open_pane(host("b"), None, beside(&a, PaneDirection::Right), None);
    let c = state.open_pane(host("c"), None, beside(&b, PaneDirection::Down), None);
    assert_eq!(visible(&state), shown(&[&a, &b, &c]));
    assert!(state.hide_panes(&[&a]));
    assert_eq!(state.active_id.as_ref(), Some(&c));
    assert!(state.hide_panes(&[&c]));
    assert_eq!(visible(&state), shown(&[&b]));
    assert_eq!(state.active_id.as_ref(), Some(&b));
}

#[test]
fn leaves_the_panes_of_several_tabs_on_screen_as_they_are_laid_out() {
    let mut state = grouped();
    let shell = state.open_pane(host("a"), None, None, None);
    let files = state.open_pane(
        host("a"),
        Some(PaneTool::Files),
        beside(&shell, PaneDirection::Down),
        None,
    );
    let b = state.open_pane(host("b"), None, beside(&files, PaneDirection::Right), None);
    assert_eq!(visible(&state), shown(&[&shell, &files, &b]));

    state.show_alone(&[&shell, &files]);
    assert_eq!(visible(&state), shown(&[&shell, &files]));
    assert_eq!(
        state.stage.as_ref().and_then(direction_of),
        Some(SplitDirection::Vertical)
    );
    assert_eq!(state.active_id.as_ref(), Some(&shell));
    assert_eq!(ids(&state), ids_of(&[&shell, &files, &b]));
}
