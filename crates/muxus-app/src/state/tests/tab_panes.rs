//! tests/unit/client/tab-panes.test.ts
//!
//! The dialog of `requestClosePane` is the `Question` it would put; answering it is calling
//! `close_pane` or not. Ticking "Don’t ask again" is the preference the question names.

use serde_json::json;

use super::RED;
use super::fixtures::*;
use crate::state::session_actions::{
    CLOSE_PANE_TITLE, DontAskAgain, Question, ending_live_sessions, pane_close_targets,
    split_active_pane,
};
use crate::state::tabs::{
    Edge, TabPatch, TabStatus, TabsState, TerminalTab, closable_tab_ids_to_right,
};
use crate::state::workspace_layout::{
    PaneDirection, PaneNode, SplitDirection, SplitNode, find_pane, panes_in_order,
};

fn split_of(node: &PaneNode) -> &SplitNode {
    node.as_split().expect("a split")
}

fn active_of(node: &PaneNode) -> Option<&str> {
    node.as_pane()
        .and_then(|pane| pane.active_tab_id.as_deref())
}

/// Each tab with the pane it is in.
fn tab_panes(state: &TabsState) -> Vec<(String, String)> {
    state
        .tabs
        .iter()
        .map(|tab| (tab.id.clone(), tab.pane_id.clone()))
        .collect()
}

/// Each of the tabs, with whether it is pinned.
fn pins<'a>(tabs: impl IntoIterator<Item = &'a TerminalTab>) -> Vec<(String, bool)> {
    tabs.into_iter()
        .map(|tab| (tab.id.clone(), tab.pinned))
        .collect()
}

/// Splits off a second pane holding one connected SSH tab.
fn pane_with_live_tab(state: &mut TabsState) -> (String, String) {
    state.open(local(), "Local");
    state.split("pane-test", PaneDirection::Right);
    let pane_id = state.active_pane_id.clone();
    let tab_id = state.open(ssh("router"), "Router");
    state.update(
        &tab_id,
        TabPatch {
            status: Some(TabStatus::Connected),
            ..TabPatch::default()
        },
    );
    (pane_id, tab_id)
}

/// `requestClosePane` up to its dialog: the question it puts, or the pane closed where it has
/// nothing to ask.
fn request_close_pane(
    state: &mut TabsState,
    pane_id: &str,
    confirm_close_connected: bool,
) -> Option<Question> {
    let targets = pane_close_targets(state, pane_id)?;
    let question = ending_live_sessions(
        &state.tabs,
        &targets,
        CLOSE_PANE_TITLE,
        confirm_close_connected,
        true,
    );
    if question.is_none() {
        state.close_pane(pane_id);
    }
    question
}

/// Answer the dialog the way a click on Confirm/Cancel would.
fn answer_dialog(state: &mut TabsState, pane_id: &str, confirmed: bool) {
    if confirmed {
        state.close_pane(pane_id);
    }
}

// describe: pane closing

#[test]
fn closes_a_non_empty_pane_and_its_tabs() {
    let mut state = store();
    let surviving_tab = state.open(local(), "Local");
    state.split("pane-test", PaneDirection::Right);
    let closing_pane = state.active_pane_id.clone();
    let closing_tab = state.open(ssh("router"), "Router");

    state.close_pane(&closing_pane);

    assert_eq!(state.root.id(), "pane-test");
    assert!(state.root.is_pane());
    assert_eq!(ids(&state), std::slice::from_ref(&surviving_tab));
    assert!(!state.tabs.iter().any(|tab| tab.id == closing_tab));
    assert_eq!(state.active_pane_id, "pane-test");
    assert_eq!(state.active_id, Some(surviving_tab));
}

#[test]
fn gates_a_pane_containing_live_tabs_behind_the_close_confirmation() {
    let mut state = store();
    let (pane_id, _) = pane_with_live_tab(&mut state);

    let question = request_close_pane(&mut state, &pane_id, true).expect("a confirmation");

    assert_eq!(question.title, "Close this pane?");
    assert!(question.destructive);
    assert!(!state.root.is_pane());
}

#[test]
fn closes_the_pane_once_the_confirmation_is_accepted() {
    let mut state = store();
    let (pane_id, _) = pane_with_live_tab(&mut state);

    request_close_pane(&mut state, &pane_id, true).expect("a confirmation");
    answer_dialog(&mut state, &pane_id, true);

    assert_eq!(state.root.id(), "pane-test");
    assert!(state.root.is_pane());
}

#[test]
fn keeps_the_pane_when_the_confirmation_is_declined() {
    let mut state = store();
    let (pane_id, tab_id) = pane_with_live_tab(&mut state);

    request_close_pane(&mut state, &pane_id, true).expect("a confirmation");
    answer_dialog(&mut state, &pane_id, false);

    assert!(!state.root.is_pane());
    assert!(state.tabs.iter().any(|tab| tab.id == tab_id));
}

#[test]
fn turns_the_preference_off_when_the_confirmation_is_accepted_with_dont_ask_again() {
    let mut state = store();
    let (pane_id, _) = pane_with_live_tab(&mut state);

    let question = request_close_pane(&mut state, &pane_id, true).expect("a confirmation");
    let ticked = question.dont_ask_again;
    answer_dialog(&mut state, &pane_id, true);

    // Ticking it switches `confirmCloseConnected` off.
    assert_eq!(ticked, Some(DontAskAgain::CloseConnected));
}

#[test]
fn closes_a_live_pane_immediately_when_confirmation_is_disabled() {
    let mut state = store();
    let (pane_id, _) = pane_with_live_tab(&mut state);

    let question = request_close_pane(&mut state, &pane_id, false);

    assert_eq!(question, None);
    assert_eq!(state.root.id(), "pane-test");
    assert!(state.root.is_pane());
}

// describe: directional splits

#[test]
fn places_the_new_pane_on_the_side_that_was_asked_for() {
    let mut state = store();
    state.open(local(), "Local");

    let created = state.split("pane-test", PaneDirection::Left).unwrap();

    let root = split_of(&state.root);
    assert_eq!(root.direction, SplitDirection::Horizontal);
    assert_eq!(root.children[0].id(), created);
    assert_eq!(root.children[1].id(), "pane-test");
    assert_eq!(state.active_pane_id, created);
    assert_eq!(state.active_id, None);
}

#[test]
fn stacks_vertically_when_splitting_up_or_down() {
    let mut state = store();
    let created = state.split("pane-test", PaneDirection::Down).unwrap();

    let root = split_of(&state.root);
    assert_eq!(root.direction, SplitDirection::Vertical);
    assert_eq!(root.children[0].id(), "pane-test");
    assert_eq!(root.children[1].id(), created);
}

#[test]
fn carries_the_current_session_and_its_color_into_the_new_pane() {
    let mut state = store();
    let id = state.open(ssh("router"), "Router");
    state.update(
        &id,
        TabPatch {
            color: Some(Some(RED.into())),
            ..TabPatch::default()
        },
    );

    assert!(split_active_pane(
        &mut state,
        PaneDirection::Right,
        true,
        None
    ));

    assert_eq!(split_of(&state.root).direction, SplitDirection::Horizontal);
    assert_eq!(state.tabs.len(), 2);
    let copy = &state.tabs[1];
    assert_eq!(copy.profile, Some(ssh("router")));
    assert_eq!(copy.title, "Router");
    assert_eq!(copy.color.as_deref(), Some(RED));
    assert_eq!(copy.pane_id, state.active_pane_id);
    assert_eq!(copy.status, TabStatus::Connecting);
    assert_eq!(state.active_id.as_ref(), Some(&copy.id));
}

#[test]
fn leaves_the_session_chooser_for_serial_consoles_and_when_opted_out() {
    let mut state = store();
    state.open(
        profile(json!({
            "kind": "serial",
            "path": "/dev/ttyUSB0",
            "baudRate": 115_200,
            "dataBits": 8,
            "stopBits": 1,
            "parity": "none",
            "flowControl": "none",
        })),
        "Console",
    );

    split_active_pane(&mut state, PaneDirection::Right, true, None);
    assert_eq!(state.tabs.len(), 1);

    state.open(local(), "Local");
    split_active_pane(&mut state, PaneDirection::Down, false, None);
    assert_eq!(state.tabs.len(), 2);
    assert_eq!(state.active_id, None);
}

// describe: keyboard pane focus

#[test]
fn moves_focus_to_the_pane_on_that_side_and_reports_when_there_is_none() {
    let mut state = store();
    let local_id = state.open(local(), "Local");
    let right_pane = state.split("pane-test", PaneDirection::Right).unwrap();
    let remote_id = state.open(ssh("router"), "Router");

    assert!(state.focus_pane_direction(PaneDirection::Left));
    assert_eq!(state.active_pane_id, "pane-test");
    assert_eq!(state.active_id.as_ref(), Some(&local_id));

    assert!(state.focus_pane_direction(PaneDirection::Right));
    assert_eq!(state.active_pane_id, right_pane);
    assert_eq!(state.active_id.as_ref(), Some(&remote_id));

    // Nothing further right: the key is left to the terminal.
    assert!(!state.focus_pane_direction(PaneDirection::Right));
    assert!(!state.focus_pane_direction(PaneDirection::Up));
}

#[test]
fn cycles_panes_in_reading_order() {
    let mut state = store();
    let right_pane = state.split("pane-test", PaneDirection::Right).unwrap();
    state.focus_pane("pane-test");

    assert!(state.cycle_pane(false));
    assert_eq!(state.active_pane_id, right_pane);
    assert!(state.cycle_pane(false));
    assert_eq!(state.active_pane_id, "pane-test");
}

// describe: moving tabs between panes

#[test]
fn drops_a_background_tab_at_an_exact_position_in_another_pane() {
    let mut state = store();
    let moving = state.open(local(), "Moving");
    let staying = state.open(local(), "Staying");
    let right_pane = state.split("pane-test", PaneDirection::Right).unwrap();
    let first_right = state.open(local(), "Right one");
    let second_right = state.open(local(), "Right two");

    assert!(state.move_tab_to_pane(&moving, &right_pane, Some(&second_right), Edge::Before));

    let in_right: Vec<String> = state
        .pane_tabs(&right_pane)
        .iter()
        .map(|tab| tab.id.clone())
        .collect();
    assert_eq!(in_right, [first_right, moving.clone(), second_right]);
    assert_eq!(
        find_pane(&state.root, "pane-test").and_then(|pane| pane.active_tab_id.as_deref()),
        Some(staying.as_str())
    );
    assert_eq!(state.active_pane_id, right_pane);
    assert_eq!(state.active_id, Some(moving));
}

#[test]
fn splits_a_pane_off_for_a_tab_dropped_on_the_side_of_a_pane() {
    let mut state = store();
    let staying = state.open(local(), "Staying");
    let moving = state.open(local(), "Moving");

    assert!(state.place_tab_beside(&moving, "pane-test", PaneDirection::Left));

    let shown = |state: &TabsState| -> Vec<Option<String>> {
        panes_in_order(&state.root)
            .into_iter()
            .map(|pane| pane.active_tab_id.clone())
            .collect()
    };
    assert_eq!(shown(&state), [Some(moving.clone()), Some(staying.clone())]);
    assert_eq!(state.active_id.as_ref(), Some(&moving));

    // Alone in its pane, it has nothing to leave behind there.
    let own = pane_of(&state, &moving);
    let root = state.root.clone();
    assert!(!state.place_tab_beside(&moving, &own, PaneDirection::Down));
    assert_eq!(state.root, root);

    // On the other pane it moves, and the pane it left closes.
    assert!(state.place_tab_beside(&moving, "pane-test", PaneDirection::Down));
    assert_eq!(split_of(&state.root).direction, SplitDirection::Vertical);
    assert_eq!(shown(&state), [Some(staying), Some(moving)]);
}

#[test]
fn collapses_a_split_after_its_last_tab_is_dropped_into_its_sibling() {
    let mut state = store();
    let left = state.open(local(), "Left");
    let right_pane = state.split("pane-test", PaneDirection::Right).unwrap();
    let moving = state.open(local(), "Right");

    assert!(state.move_tab_to_pane(&moving, "pane-test", Some(&left), Edge::After));

    assert_eq!(state.root.id(), "pane-test");
    assert!(state.root.is_pane());
    assert_eq!(active_of(&state.root), Some(moving.as_str()));
    assert_eq!(
        tab_panes(&state),
        [
            (left, "pane-test".to_owned()),
            (moving, "pane-test".to_owned())
        ]
    );
    assert_eq!(state.active_pane_id, "pane-test");
    assert_ne!(right_pane, "pane-test");
}

#[test]
fn sends_the_active_tab_to_the_neighbouring_pane() {
    let mut state = store();
    let stay = state.open(local(), "Local");
    let right_pane = state.split("pane-test", PaneDirection::Right).unwrap();
    let moving = state.open(ssh("router"), "Router");

    assert!(state.move_tab_to_direction(PaneDirection::Left));

    // The emptied pane collapses, leaving both tabs in the surviving pane.
    assert_eq!(state.root.id(), "pane-test");
    assert!(state.root.is_pane());
    assert_eq!(
        tab_panes(&state),
        [
            (stay, "pane-test".to_owned()),
            (moving.clone(), "pane-test".to_owned())
        ]
    );
    assert_eq!(state.active_pane_id, "pane-test");
    assert_eq!(state.active_id, Some(moving));
    assert_ne!(right_pane, "pane-test");
}

#[test]
fn splits_off_a_new_pane_when_there_is_none_in_that_direction() {
    let mut state = store();
    let first = state.open(local(), "Local");
    let second = state.open(ssh("router"), "Router");

    assert!(state.move_tab_to_direction(PaneDirection::Down));

    let root = split_of(&state.root);
    assert_eq!(root.direction, SplitDirection::Vertical);
    assert_eq!(root.children[0].id(), "pane-test");
    assert_eq!(active_of(&root.children[0]), Some(first.as_str()));
    assert_eq!(active_of(&root.children[1]), Some(second.as_str()));
    assert_eq!(state.active_id.as_ref(), Some(&second));
    assert_eq!(pane_of(&state, &second), state.active_pane_id);
}

#[test]
fn splits_a_specific_background_tab_into_a_new_right_pane() {
    let mut state = store();
    let moving = state.open(local(), "Move me");
    let staying = state.open(ssh("router"), "Stay here");

    assert!(state.move_tab_to_new_pane(&moving, PaneDirection::Right));

    let root = split_of(&state.root);
    assert_eq!(root.direction, SplitDirection::Horizontal);
    assert_eq!(root.children[0].id(), "pane-test");
    assert_eq!(active_of(&root.children[0]), Some(staying.as_str()));
    assert_eq!(active_of(&root.children[1]), Some(moving.as_str()));
    assert_eq!(pane_of(&state, &moving), state.active_pane_id);
    assert_eq!(state.active_id, Some(moving));
}

#[test]
fn splits_a_specific_tab_into_a_new_lower_pane() {
    let mut state = store();
    let staying = state.open(local(), "Stay here");
    let moving = state.open(ssh("router"), "Move me");

    assert!(state.move_tab_to_new_pane(&moving, PaneDirection::Down));

    let root = split_of(&state.root);
    assert_eq!(root.direction, SplitDirection::Vertical);
    assert_eq!(root.children[0].id(), "pane-test");
    assert_eq!(active_of(&root.children[0]), Some(staying.as_str()));
    assert_eq!(active_of(&root.children[1]), Some(moving.as_str()));
}

#[test]
fn does_not_move_the_only_tab_into_a_new_pane() {
    let mut state = store();
    let id = state.open(local(), "Only tab");

    assert!(!state.move_tab_to_new_pane(&id, PaneDirection::Right));
    assert_eq!(state.root.id(), "pane-test");
    assert!(state.root.is_pane());
}

#[test]
fn declines_to_move_the_only_tab_of_a_pane_into_a_new_pane() {
    let mut state = store();
    state.open(local(), "Local");

    assert!(!state.move_tab_to_direction(PaneDirection::Right));
    assert!(state.root.is_pane());
}

#[test]
fn reorders_tabs_inside_the_strip() {
    let mut state = store();
    let first = state.open(local(), "One");
    let second = state.open(local(), "Two");

    assert!(state.move_tab_within_pane(-1));
    assert_eq!(ids(&state), [second, first]);
    assert!(!state.move_tab_within_pane(-1));
}

#[test]
fn reorders_a_dragged_tab_relative_to_its_drop_target() {
    let mut state = store();
    let first = state.open(local(), "One");
    let second = state.open(local(), "Two");
    let third = state.open(local(), "Three");

    assert!(state.reorder_tab(&first, &third, Edge::After));
    assert_eq!(ids(&state), [second, third.clone(), first.clone()]);
    assert!(!state.reorder_tab(&first, &third, Edge::After));
}

#[test]
fn groups_pinned_tabs_first_and_reorders_only_within_the_same_pin_group() {
    let mut state = store();
    let first = state.open(local(), "One");
    let second = state.open(local(), "Two");
    let third = state.open(local(), "Three");

    assert!(state.set_pinned(&second, true));
    assert!(state.set_pinned(&third, true));
    assert_eq!(ids(&state), [second.clone(), third.clone(), first.clone()]);
    assert!(!state.reorder_tab(&first, &second, Edge::Before));
    assert!(state.reorder_tab(&third, &second, Edge::Before));
    assert!(state.set_pinned(&third, false));
    assert_eq!(
        pins(&state.tabs),
        [(second, true), (third, false), (first, false)]
    );
}

#[test]
fn selects_only_unpinned_tabs_to_the_right_for_browser_style_bulk_close() {
    let mut state = store();
    let pinned_source = state.open(local(), "Pinned source");
    let pinned_neighbor = state.open(local(), "Pinned neighbor");
    let first = state.open(local(), "One");
    let second = state.open(local(), "Two");
    state.set_pinned(&pinned_source, true);
    state.set_pinned(&pinned_neighbor, true);
    let tabs = &state.tabs;

    assert_eq!(
        closable_tab_ids_to_right(tabs, &pinned_source),
        [first.clone(), second.clone()]
    );
    assert_eq!(
        closable_tab_ids_to_right(tabs, &first),
        std::slice::from_ref(&second)
    );
    assert!(closable_tab_ids_to_right(tabs, &second).is_empty());
    assert!(closable_tab_ids_to_right(tabs, "missing").is_empty());
}

#[test]
fn keeps_a_pinned_tab_ahead_of_unpinned_tabs_when_moving_it_to_another_pane() {
    let mut state = store();
    state.open(local(), "Stay");
    let pinned = state.open(local(), "Pinned");
    state.set_pinned(&pinned, true);
    let right_pane = state.split("pane-test", PaneDirection::Right).unwrap();
    let first_right = state.open(ssh("one"), "One");
    let second_right = state.open(ssh("two"), "Two");
    state.activate(&pinned);

    assert!(state.move_tab_to_direction(PaneDirection::Right));
    assert_eq!(
        pins(state.pane_tabs(&right_pane)),
        [(pinned, true), (first_right, false), (second_right, false)]
    );
}

#[test]
fn activates_tabs_by_their_window_wide_pane_and_strip_order() {
    let mut state = store();
    let first = state.open(local(), "Left one");
    state.open(local(), "Left two");
    let right_pane = state.split("pane-test", PaneDirection::Right).unwrap();
    let third = state.open(local(), "Right one");
    state.open(local(), "Right two");

    assert!(state.activate_tab_index(0));
    assert_eq!(state.active_pane_id, "pane-test");
    assert_eq!(state.active_id.as_ref(), Some(&first));
    assert!(state.activate_tab_index(2));
    assert_eq!(state.active_pane_id, right_pane);
    assert_eq!(state.active_id.as_ref(), Some(&third));
    assert!(!state.activate_tab_index(4));
}

// describe: pane zoom

#[test]
fn fills_the_canvas_with_one_pane_and_restores_it_on_the_next_press() {
    let mut state = store();
    state.open(local(), "Local");
    let right_pane = state.split("pane-test", PaneDirection::Right).unwrap();

    assert!(state.toggle_zoom(None));
    assert_eq!(state.zoomed_pane_id, Some(right_pane));
    assert!(state.toggle_zoom(None));
    assert_eq!(state.zoomed_pane_id, None);
}

#[test]
fn does_not_zoom_a_canvas_that_has_a_single_pane() {
    let mut state = store();
    assert!(!state.toggle_zoom(None));
    assert_eq!(state.zoomed_pane_id, None);
}

#[test]
fn drops_the_zoom_as_soon_as_another_pane_takes_focus() {
    let mut state = store();
    state.split("pane-test", PaneDirection::Right);
    state.toggle_zoom(None);

    state.focus_pane("pane-test");
    assert_eq!(state.zoomed_pane_id, None);
}

#[test]
fn drops_the_zoom_when_the_zoomed_pane_closes() {
    let mut state = store();
    state.open(local(), "Local");
    let right_pane = state.split("pane-test", PaneDirection::Right).unwrap();
    state.toggle_zoom(None);

    state.close_pane(&right_pane);
    assert_eq!(state.zoomed_pane_id, None);
    assert_eq!(state.active_pane_id, "pane-test");
}

// describe: pane and tab symbiosis

#[test]
fn closes_the_pane_along_with_its_last_tab() {
    let mut state = store();
    let kept = state.open(local(), "Local");
    state.split("pane-test", PaneDirection::Right);
    let closing = state.open(ssh("router"), "Router");

    state.close(&closing);

    assert_eq!(state.root.id(), "pane-test");
    assert!(state.root.is_pane());
    assert_eq!(state.active_pane_id, "pane-test");
    assert_eq!(state.active_id, Some(kept));
}

#[test]
fn keeps_the_canvas_when_the_last_tab_of_the_only_pane_closes() {
    let mut state = store();
    let id = state.open(local(), "Local");

    state.close(&id);

    assert_eq!(state.root, PaneNode::pane("pane-test", None));
    assert!(state.tabs.is_empty());
    assert_eq!(state.active_id, None);
}

#[test]
fn resizes_the_focused_pane_inside_its_own_split_and_evens_panes_out_again() {
    let mut state = store();
    state.split("pane-test", PaneDirection::Right);
    state.focus_pane("pane-test");

    assert!(state.resize_active_pane(0.1));
    assert_eq!(split_of(&state.root).ratio, 0.6);

    // The second child grows in the other direction.
    assert!(state.cycle_pane(false));
    assert!(state.resize_active_pane(0.1));
    assert_eq!(split_of(&state.root).ratio, 0.5);

    state.resize_active_pane(0.2);
    assert!(state.equalize_panes());
    assert_eq!(split_of(&state.root).ratio, 0.5);
}
