//! tests/unit/client/tab-arrangement.test.ts
//!
//! Each `it.each` is one test that goes through its cases, each case in a window of its own.

use std::collections::HashSet;

use super::fixtures::*;
use crate::state::session_actions::open_empty_tab;
use crate::state::tabs::{
    Edge, SessionSetEntry, SessionSetLayout, TabArrangement, TabsState, TerminalTab, Tiling,
    is_empty_tab,
};
use crate::state::workspace_layout::{
    LayoutRect, PaneDirection, PaneNode, PersistableTab, RestoreWorkspaceOptions, SplitDirection,
    flatten_pane_layout, panes_in_order, serialize_workspace,
};
use crate::state::workspace_snapshot::persistable_tab;

/// Tabs 1 and 2 on the left, tab 3 on the right above an empty pane. They are opened in the
/// order 1, 3, 2, and tab 2 has the focus.
fn open_split_layout(state: &mut TabsState) -> Vec<String> {
    let first = state.open(local(), "First");
    let right_pane = state.split("pane-test", PaneDirection::Right).unwrap();
    let third = state.open(ssh("router"), "Third");
    state.split(&right_pane, PaneDirection::Down);
    state.focus_pane("pane-test");
    let second = state.open(local(), "Second");
    vec![first, second, third]
}

/// The tabs without the pane each is in.
fn without_pane<'a>(tabs: impl IntoIterator<Item = &'a TerminalTab>) -> Vec<TerminalTab> {
    tabs.into_iter()
        .map(|tab| TerminalTab {
            pane_id: String::new(),
            ..tab.clone()
        })
        .collect()
}

/// Tab count, then the column sizes tiled as columns (vertically) and as rows (horizontally).
fn grids() -> Vec<(usize, Vec<usize>, Vec<usize>)> {
    vec![
        (2, vec![1, 1], vec![2]),
        (3, vec![1, 1, 1], vec![3]),
        (4, vec![2, 2], vec![2, 2]),
        (5, vec![2, 3], vec![2, 3]),
        (6, vec![2, 2, 2], vec![3, 3]),
        (7, vec![2, 2, 3], vec![3, 4]),
        (8, vec![2, 2, 2, 2], vec![4, 4]),
        (9, vec![3, 3, 3], vec![3, 3, 3]),
        (10, vec![3, 3, 4], vec![3, 3, 4]),
        (11, vec![3, 4, 4], vec![3, 4, 4]),
        (12, vec![3, 3, 3, 3], vec![4, 4, 4]),
    ]
}

/// Panes per column, left to right.
fn column_sizes(state: &TabsState) -> Vec<usize> {
    let mut sizes: Vec<(f64, usize)> = Vec::new();
    for flat in flatten_pane_layout(&state.root).panes {
        match sizes.iter_mut().find(|(x, _)| *x == flat.rect.x) {
            Some((_, count)) => *count += 1,
            None => sizes.push((flat.rect.x, 1)),
        }
    }
    sizes.into_iter().map(|(_, count)| count).collect()
}

fn open_tabs(state: &mut TabsState, count: usize) -> Vec<String> {
    (1..=count)
        .map(|number| state.open(local(), format!("Tab {number}")))
        .collect()
}

/// The tab each pane shows, in reading order.
fn shown(root: &PaneNode) -> Vec<Option<String>> {
    panes_in_order(root)
        .into_iter()
        .map(|pane| pane.active_tab_id.clone())
        .collect()
}

fn some(ids: &[String]) -> Vec<Option<String>> {
    ids.iter().cloned().map(Some).collect()
}

/// `toBeCloseTo`: equal to two decimal places.
fn close_to(actual: f64, expected: f64) -> bool {
    (actual - expected).abs() < 0.005
}

// describe: arranging open tabs

// it.each: tiles %s: an equal pane for each tab, in tab order
#[test]
fn tiles_an_equal_pane_for_each_tab_in_tab_order() {
    for (layout, direction) in [
        (TabArrangement::Rows, SplitDirection::Vertical),
        (TabArrangement::Columns, SplitDirection::Horizontal),
    ] {
        let mut state = store();
        let opened = open_split_layout(&mut state);

        assert!(state.arrange_tabs(layout), "{layout:?}");

        let flat = flatten_pane_layout(&state.root);
        let tiled: Vec<Option<String>> = flat
            .panes
            .iter()
            .map(|flat| flat.pane.active_tab_id.clone())
            .collect();
        assert_eq!(tiled, some(&opened), "{layout:?}");
        for tile in &flat.panes {
            let in_pane: Vec<Option<String>> = state
                .pane_tabs(&tile.pane.id)
                .iter()
                .map(|tab| Some(tab.id.clone()))
                .collect();
            assert_eq!(
                in_pane,
                std::slice::from_ref(&tile.pane.active_tab_id),
                "{layout:?}"
            );
            let (shared, full) = if layout == TabArrangement::Rows {
                (tile.rect.height, tile.rect.width)
            } else {
                (tile.rect.width, tile.rect.height)
            };
            assert!(close_to(shared, 1.0 / 3.0), "{layout:?}: {shared}");
            assert_eq!(full, 1.0, "{layout:?}");
        }
        let dividers: Vec<SplitDirection> = flat
            .dividers
            .iter()
            .map(|divider| divider.direction)
            .collect();
        assert_eq!(dividers, [direction, direction], "{layout:?}");
        assert_eq!(state.active_pane_id, flat.panes[1].pane.id, "{layout:?}");
        assert_eq!(state.active_id.as_ref(), Some(&opened[1]), "{layout:?}");
        assert_eq!(state.zoomed_pane_id, None, "{layout:?}");
    }
}

// it.each: tiles %s of %i tabs as columns of %j, column by column
#[test]
fn tiles_tabs_as_columns_column_by_column() {
    for (count, columns, rows) in grids() {
        for (layout, sizes) in [
            (TabArrangement::Columns, &columns),
            (TabArrangement::Rows, &rows),
        ] {
            let case = format!("{layout:?} of {count} tabs as columns of {sizes:?}");
            let mut state = store();
            let opened = open_tabs(&mut state, count);

            assert!(state.arrange_tabs(layout), "{case}");

            let mut expected: Vec<LayoutRect> = Vec::new();
            for (column, size) in sizes.iter().enumerate() {
                for row in 0..*size {
                    expected.push(LayoutRect {
                        x: column as f64 / sizes.len() as f64,
                        y: row as f64 / *size as f64,
                        width: 1.0 / sizes.len() as f64,
                        height: 1.0 / *size as f64,
                    });
                }
            }
            let panes = flatten_pane_layout(&state.root).panes;
            let tiled: Vec<Option<String>> = panes
                .iter()
                .map(|flat| flat.pane.active_tab_id.clone())
                .collect();
            assert_eq!(tiled, some(&opened), "{case}");
            assert_eq!(panes.len(), expected.len(), "{case}");
            for (index, (flat, expected)) in panes.iter().zip(&expected).enumerate() {
                for (key, actual, wanted) in [
                    ("x", flat.rect.x, expected.x),
                    ("y", flat.rect.y, expected.y),
                    ("width", flat.rect.width, expected.width),
                    ("height", flat.rect.height, expected.height),
                ] {
                    assert!(
                        close_to(actual, wanted),
                        "{case}: tab {} {key}: {actual} is not {wanted}",
                        index + 1
                    );
                }
            }
            assert_eq!(order(&state), opened, "{case}");
            assert!(!state.arrange_tabs(layout), "{case}");
        }
    }
}

// it.each: keeps tiling %s as sessions open, each one last and the grid laid out by the same rule
#[test]
fn keeps_tiling_as_sessions_open_each_one_last_and_the_grid_laid_out_by_the_same_rule() {
    for layout in [TabArrangement::Columns, TabArrangement::Rows] {
        let mut state = store();
        let mut opened = open_tabs(&mut state, 1);
        assert!(state.arrange_tabs(layout), "{layout:?}");
        for (count, columns, rows) in grids() {
            opened.push(state.open(local(), format!("Tab {count}")));
            assert_eq!(
                column_sizes(&state),
                if layout == TabArrangement::Columns {
                    columns
                } else {
                    rows
                },
                "{layout:?}: {count} tabs"
            );
            assert_eq!(order(&state), opened, "{layout:?}: {count} tabs");
            assert_eq!(ids(&state), opened, "{layout:?}: {count} tabs");
            assert_eq!(state.active_id.as_ref(), opened.last(), "{layout:?}");
            assert_eq!(state.tiling, layout.tiling(), "{layout:?}");
        }
    }
}

#[test]
fn puts_a_new_session_last_even_while_an_earlier_tile_has_the_focus() {
    let mut state = store();
    let mut opened = open_tabs(&mut state, 3);
    state.arrange_tabs(TabArrangement::Rows);
    state.activate(&opened[0]);

    let later = state.open(local(), "Later");

    opened.push(later.clone());
    assert_eq!(order(&state), opened);
    assert_eq!(state.active_id, Some(later));
}

#[test]
fn closes_the_grid_up_by_the_same_rule_when_a_tab_or_its_pane_closes() {
    let mut state = store();
    let opened = open_tabs(&mut state, 7);
    state.arrange_tabs(TabArrangement::Columns);
    assert_eq!(column_sizes(&state), [2, 2, 3]);

    state.close(&opened[2]);
    assert_eq!(column_sizes(&state), [2, 2, 2]);
    let first_pane = state.tabs[0].pane_id.clone();
    state.close_pane(&first_pane);
    assert_eq!(column_sizes(&state), [2, 3]);

    let mut left = vec![opened[1].clone()];
    left.extend_from_slice(&opened[3..]);
    assert_eq!(order(&state), left);
    assert_eq!(state.tiling, Some(Tiling::Columns));
}

#[test]
fn gives_the_host_monitor_and_a_new_tab_a_tile_of_their_own_while_tiling() {
    let mut state = store();
    open_tabs(&mut state, 1);
    state.arrange_tabs(TabArrangement::Columns);
    let monitor_id = state.open_monitor();
    let empty_id = state.open_empty();

    assert_eq!(column_sizes(&state), [1, 1, 1]);
    assert_eq!(order(&state)[1..], [monitor_id, empty_id]);
}

#[test]
fn ends_tiling_when_a_panes_own_plus_adds_a_tab_there_which_keeps_the_layout() {
    let mut state = store();
    let opened = open_tabs(&mut state, 3);
    state.arrange_tabs(TabArrangement::Columns);
    let first_pane_id = pane_of(&state, &opened[0]);

    let added_id = open_empty_tab(&mut state, Some(&first_pane_id));
    state.open(local(), "Later");

    assert_eq!(state.tiling, None);
    assert_eq!(column_sizes(&state), [1, 1, 1]);
    let in_first_pane: Vec<Option<String>> = state
        .pane_tabs(&first_pane_id)
        .iter()
        .map(|tab| Some(tab.id.clone()))
        .collect();
    assert_eq!(
        in_first_pane,
        [
            Some(opened[0].clone()),
            Some(added_id),
            state.active_id.clone()
        ]
    );
}

#[test]
fn keeps_tiling_when_a_divider_is_let_go_where_it_was() {
    let mut state = store();
    open_tabs(&mut state, 3);
    state.arrange_tabs(TabArrangement::Columns);
    let root = state.root.clone();
    let split = root.as_split().expect("a split");

    state.resize_split(&split.id, split.ratio);

    assert_eq!(state.root, root);
    assert_eq!(state.tiling, Some(Tiling::Columns));
}

#[test]
fn keeps_tiling_when_growing_a_pane_changes_nothing_at_its_limit() {
    let mut state = store();
    open_tabs(&mut state, 1);
    state.split("pane-test", PaneDirection::Right);
    state.focus_pane("pane-test");
    state.resize_active_pane(0.5);
    state.arrange_tabs(TabArrangement::Rows);
    let root = state.root.clone();
    assert_eq!(root.as_split().expect("a split").ratio, 0.9);

    assert!(state.resize_active_pane(0.04));

    assert_eq!(state.root, root);
    assert_eq!(state.tiling, Some(Tiling::Rows));
}

#[test]
fn drops_a_zoom_on_another_tile_when_a_view_takes_the_focus_in_the_last_one() {
    let mut state = store();
    let opened = open_tabs(&mut state, 2);
    state.arrange_tabs(TabArrangement::Columns);
    state.open_empty();
    state.activate(&opened[0]);
    assert!(state.toggle_zoom(None));

    let monitor_id = state.open_monitor();

    assert_eq!(state.active_id, Some(monitor_id));
    assert_eq!(state.zoomed_pane_id, None);
    assert_eq!(state.tiling, Some(Tiling::Columns));
    assert_eq!(column_sizes(&state), [1, 1, 1]);
}

#[test]
fn keeps_a_zoom_when_a_session_opens_or_closes_without_changing_the_grid() {
    let mut state = store();
    open_tabs(&mut state, 2);
    state.open_empty();
    state.arrange_tabs(TabArrangement::Columns);
    assert!(state.toggle_zoom(None));
    let zoomed_pane_id = state.zoomed_pane_id.clone();

    // The host monitor takes the untouched new tab's place.
    state.open_monitor();
    state.close("missing-tab");

    assert_eq!(state.zoomed_pane_id, zoomed_pane_id);
    assert_eq!(state.tiling, Some(Tiling::Columns));
    assert_eq!(column_sizes(&state), [1, 1, 1]);
}

// it.each: ends tiling on %s
#[test]
fn ends_tiling_on_each_edit_of_the_layout() {
    type Edit = fn(&mut TabsState);
    let edits: [(&str, Edit); 6] = [
        ("a split", |state| {
            let active_pane_id = state.active_pane_id.clone();
            state.split(&active_pane_id, PaneDirection::Down);
        }),
        ("a tab moved to another pane", |state| {
            let first = state.tabs[0].id.clone();
            let pane_id = state.tabs[1].pane_id.clone();
            state.move_tab_to_pane(&first, &pane_id, None, Edge::After);
        }),
        ("a dragged divider", |state| {
            let root_id = state.root.id().to_owned();
            state.resize_split(&root_id, 0.3);
        }),
        ("a grown pane", |state| {
            state.resize_active_pane(0.1);
        }),
        ("evened-out panes", |state| {
            state.equalize_panes();
        }),
        ("a host group launch", |state| {
            let set = [SessionSetEntry {
                profile: local(),
                title: "Set".to_owned(),
                color: None,
            }];
            state.launch_set(&set, SessionSetLayout::Tabs);
        }),
    ];
    for (name, edit) in edits {
        let mut state = store();
        open_tabs(&mut state, 3);
        state.arrange_tabs(TabArrangement::Columns);

        edit(&mut state);

        assert_eq!(state.tiling, None, "{name}");
    }
}

#[test]
fn keeps_tiling_through_a_zoom_which_the_next_session_drops() {
    let mut state = store();
    open_tabs(&mut state, 3);
    state.arrange_tabs(TabArrangement::Columns);
    assert!(state.toggle_zoom(None));
    assert_eq!(state.tiling, Some(Tiling::Columns));

    state.open(local(), "Tab 4");

    assert_eq!(state.zoomed_pane_id, None);
    assert_eq!(state.tiling, Some(Tiling::Columns));
    assert_eq!(column_sizes(&state), [2, 2]);
}

#[test]
fn puts_new_sessions_in_the_focused_pane_again_after_tabs() {
    let mut state = store();
    open_tabs(&mut state, 3);
    state.arrange_tabs(TabArrangement::Rows);
    state.arrange_tabs(TabArrangement::Tabs);
    state.open(local(), "Tab 4");

    assert!(state.root.is_pane());
    assert!(state.tabs.iter().all(|tab| tab.pane_id == state.root.id()));
    assert_eq!(state.tiling, None);
}

#[test]
fn lays_four_tabs_out_as_the_same_two_by_two_grid_either_way_switching_only_the_mode() {
    let mut state = store();
    open_tabs(&mut state, 4);

    assert!(state.arrange_tabs(TabArrangement::Rows));
    let grid = state.root.clone();
    assert!(state.arrange_tabs(TabArrangement::Columns));
    assert_eq!(state.root, grid);
    assert_eq!(state.tiling, Some(Tiling::Columns));
    assert!(!state.arrange_tabs(TabArrangement::Columns));
}

#[test]
fn moves_tabs_between_panes_only_same_tabs_sessions_numbers_and_array_slots() {
    let mut state = store();
    let opened = open_split_layout(&mut state);
    let before = state.tabs.clone();

    state.arrange_tabs(TabArrangement::Rows);

    assert_eq!(without_pane(&state.tabs), without_pane(&before));
    assert_eq!(order(&state), opened);
    // The first tab of a pane stays where it was.
    assert_eq!(state.tabs[0], before[0]);
}

#[test]
fn gathers_every_tab_into_the_focused_pane_in_tab_order() {
    let mut state = store();
    let opened = open_split_layout(&mut state);
    state.arrange_tabs(TabArrangement::Columns);
    let focused_pane_id = state.active_pane_id.clone();
    let tiled = state.tabs.clone();

    assert!(state.arrange_tabs(TabArrangement::Tabs));

    assert_eq!(
        state.root,
        PaneNode::pane(focused_pane_id.clone(), Some(&opened[1]))
    );
    let tab_panes: Vec<(String, String)> = state
        .tabs
        .iter()
        .map(|tab| (tab.id.clone(), tab.pane_id.clone()))
        .collect();
    let gathered: Vec<(String, String)> = opened
        .iter()
        .map(|id| (id.clone(), focused_pane_id.clone()))
        .collect();
    assert_eq!(tab_panes, gathered);
    let in_tab_order = opened
        .iter()
        .map(|id| tiled.iter().find(|tab| tab.id == *id).expect("the tab"));
    assert_eq!(without_pane(&state.tabs), without_pane(in_tab_order));
    assert_eq!(state.active_pane_id, focused_pane_id);
    assert_eq!(state.active_id.as_ref(), Some(&opened[1]));
}

#[test]
fn arranges_the_host_monitor_the_hosts_tab_and_a_new_tab_like_any_other_tab() {
    let mut state = store();
    let session_id = state.open(local(), "Local");
    let monitor_id = state.open_monitor();
    let hosts_id = state.open_hosts();
    let empty_id = state.open_empty();
    let opened = [session_id, monitor_id, hosts_id, empty_id.clone()];
    let before = state.tabs.clone();

    assert!(state.arrange_tabs(TabArrangement::Columns));
    assert_eq!(shown(&state.root), some(&opened));
    assert_eq!(state.active_id, Some(empty_id));

    assert!(state.arrange_tabs(TabArrangement::Tabs));
    assert_eq!(without_pane(&state.tabs), without_pane(&before));
    assert!(is_empty_tab(&state.tabs[3]));
}

#[test]
fn keeps_pinned_tabs_at_the_head_of_the_gathered_strip() {
    let mut state = store();
    let first_id = state.open(local(), "First");
    state.split("pane-test", PaneDirection::Right);
    let pinned_id = state.open(local(), "Pinned");
    state.set_pinned(&pinned_id, true);

    assert!(state.arrange_tabs(TabArrangement::Tabs));
    let pins: Vec<(String, bool)> = state
        .tabs
        .iter()
        .map(|tab| (tab.id.clone(), tab.pinned))
        .collect();
    assert_eq!(pins, [(pinned_id, true), (first_id, false)]);
}

#[test]
fn with_a_single_tab_only_turns_the_mode_on_or_off() {
    let mut state = store();
    state.open(local(), "Only");
    state.split("pane-test", PaneDirection::Down);
    let root = state.root.clone();

    assert!(!state.arrange_tabs(TabArrangement::Tabs));
    assert!(state.arrange_tabs(TabArrangement::Rows));
    assert!(!state.arrange_tabs(TabArrangement::Rows));
    assert!(state.arrange_tabs(TabArrangement::Tabs));
    assert_eq!(state.root, root);
    assert_eq!(state.tiling, None);
}

#[test]
fn declines_when_the_tabs_are_already_laid_out_that_way() {
    let mut state = store();
    state.open(local(), "First");
    let second_id = state.open(local(), "Second");
    assert!(!state.arrange_tabs(TabArrangement::Tabs));

    // Two tabs stacked by hand already have the layout: only the mode turns on.
    assert!(state.move_tab_to_new_pane(&second_id, PaneDirection::Down));
    let stacked = state.root.clone();
    assert!(state.arrange_tabs(TabArrangement::Rows));
    assert_eq!(state.root, stacked);
    assert!(!state.arrange_tabs(TabArrangement::Rows));

    assert!(state.arrange_tabs(TabArrangement::Columns));
    let tiled = state.root.clone();
    assert!(!state.arrange_tabs(TabArrangement::Columns));
    assert_eq!(state.root, tiled);

    // A dragged divider ends tiling; tiling again evens the panes out.
    state.resize_split(tiled.id(), 0.3);
    assert_eq!(state.tiling, None);
    assert!(state.arrange_tabs(TabArrangement::Columns));
    let root = state.root.as_split().expect("a split");
    assert_eq!(root.direction, SplitDirection::Horizontal);
    assert_eq!(root.ratio, 0.5);
    assert_eq!(state.active_id, Some(second_id));
}

#[test]
fn drops_a_zoom_even_on_tabs_that_are_already_tiled() {
    let mut state = store();
    open_split_layout(&mut state);
    state.toggle_zoom(None);

    assert!(state.arrange_tabs(TabArrangement::Rows));
    assert_eq!(state.zoomed_pane_id, None);

    state.toggle_zoom(None);
    assert!(state.arrange_tabs(TabArrangement::Rows));
    assert_eq!(state.zoomed_pane_id, None);
}

#[test]
fn clears_the_unread_mark_of_a_tab_it_brings_into_view() {
    let mut state = store();
    let opened = open_split_layout(&mut state);
    state.notify_output(&opened[0]);
    assert_eq!(state.unread_output_ids, HashSet::from([opened[0].clone()]));

    state.arrange_tabs(TabArrangement::Columns);

    assert_eq!(state.unread_output_ids, HashSet::new());
}

#[test]
fn saves_a_tiled_layout_and_restores_it_as_it_was_still_tiling() {
    let mut state = store();
    let opened = open_split_layout(&mut state);
    state.arrange_tabs(TabArrangement::Rows);
    let root = state.root.clone();
    let active_pane_id = state.active_pane_id.clone();
    let sessions: Vec<PersistableTab> = state
        .tabs
        .iter()
        .filter(|tab| tab.profile.is_some())
        .filter_map(persistable_tab)
        .collect();
    let layout = serialize_workspace(&root, &sessions, &active_pane_id, state.tiling);
    state.stop_tiling();

    state.restore(&layout, RestoreWorkspaceOptions::default());

    assert_eq!(state.root, root);
    assert_eq!(order(&state), opened);
    assert_eq!(state.active_pane_id, active_pane_id);
    assert_eq!(state.active_id.as_ref(), Some(&opened[1]));
    assert_eq!(state.tiling, Some(Tiling::Rows));
}
