//! tests/unit/client/tab-views.test.ts
//!
//! Every test starts with the one shared strip, as upstream's `beforeEach` leaves the window,
//! and ends with [`expect_whole`], which upstream runs in its `afterEach`.

use std::collections::HashSet;
use std::time::Instant;

use super::fixtures::*;
use crate::state::canvas_drop::{
    CanvasAim, CanvasDrag, RailDrag, aim_canvas_drop, canvas_zone_at, drop_on_canvas,
    new_view_rect, offers_tab_view,
};
use crate::state::pane_actions::{choose_in_tab_view, choose_pane, split_session_to_tab_view};
use crate::state::session_actions::LaunchGuard;
use crate::state::tab_canvas::{split_tab_ids, window_tabs};
use crate::state::tab_groups::{compose_groups, tabs_in_strip, workspace_root};
use crate::state::tab_state::{Edge, TabsState};
use crate::state::tab_views::{
    MAX_TAB_VIEWS, NewViewPlace, TabView, TabViewPlace, can_add_tab_view, can_move_to_new_view,
    view_labels, workspace_strip, workspace_tab_views,
};
use crate::state::workspace_layout::{
    DropMargin, DropZone, LayoutRect, PaneDirection, PaneNode, PaneTool, PersistableTab,
    RestoreWorkspaceOptions, SavedTabView, ViewKind, ViewSide, WorkspaceLayout, find_pane,
    is_view_split, panes_in_order, panes_in_view, serialize_workspace, stays_beside_zoom,
    view_parts, view_split_id, visible_tab_ids,
};
use crate::state::workspace_snapshot::persistable_tab;

/// Rows of tabs, as [`rows`] and [`strips`] give them.
macro_rules! tabs {
    ($([$($id:expr),* $(,)?]),* $(,)?) => {{
        let rows: Vec<Vec<String>> = vec![$(vec![$($id.to_string()),*]),*];
        rows
    }};
}

/// Tab ids, sorted.
macro_rules! sorted {
    ($($id:expr),* $(,)?) => {{
        let mut ids: Vec<String> = vec![$($id.to_string()),*];
        ids.sort();
        ids
    }};
}

/// The tabs of the panes of each tab view, as [`shown`] gives them.
macro_rules! panes {
    ($([$($id:expr),* $(,)?]),* $(,)?) => {{
        let rows: Vec<Vec<Option<String>>> = vec![$(vec![$(Some($id.to_string())),*]),*];
        rows
    }};
}

fn open(state: &mut TabsState, title: &str) -> String {
    state.open(ssh(title), title)
}

/// The tab views as they stand in the window, as the tabs of each row.
fn rows(state: &TabsState) -> Vec<Vec<String>> {
    state
        .tab_views
        .iter()
        .map(|view| {
            tabs_in_strip(&view.groups, &state.tabs, false)
                .into_iter()
                .map(|tab| tab.id.clone())
                .collect()
        })
        .collect()
}

/// What each tab view shows, as the tabs of its panes.
fn shown(state: &TabsState) -> Vec<Vec<Option<String>>> {
    view_parts(&state.root)
        .iter()
        .map(|part| {
            panes_in_order(part.node)
                .into_iter()
                .map(|pane| pane.active_tab_id.clone())
                .collect()
        })
        .collect()
}

fn shares(state: &TabsState) -> Vec<f64> {
    state.tab_views.iter().map(|view| view.share).collect()
}

/// The place in the window of the tab view in focus.
fn focus(state: &TabsState) -> Option<usize> {
    state
        .tab_views
        .iter()
        .position(|view| view.id == state.view_id)
}

fn view_of<'a>(state: &'a TabsState, id: &str) -> &'a TabView {
    state
        .tab_views
        .iter()
        .find(|view| view.groups.iter().any(|group| group.key == id))
        .expect("the tab view of the tab")
}

/// With a strip on every pane: the tabs of each pane on screen, from left to right.
fn strips(state: &TabsState) -> Vec<Vec<String>> {
    panes_in_order(&state.root)
        .into_iter()
        .map(|pane| {
            let mut ids: Vec<String> = state
                .tabs
                .iter()
                .filter(|tab| tab.pane_id == pane.id)
                .map(|tab| tab.id.clone())
                .collect();
            ids.sort();
            ids
        })
        .collect()
}

/// The tab of each pane of the canvas, from left to right.
fn canvas(state: &TabsState) -> Vec<Option<String>> {
    panes_in_order(&state.root)
        .into_iter()
        .map(|pane| pane.active_tab_id.clone())
        .collect()
}

/// The ids of every open tab, sorted.
fn open_ids(state: &TabsState) -> Vec<String> {
    let mut open = ids(state);
    open.sort();
    open
}

fn frames(node: &PaneNode) -> usize {
    match node {
        PaneNode::Pane(_) => 0,
        PaneNode::Split(split) => {
            usize::from(is_view_split(&split.id))
                + frames(&split.children[0])
                + frames(&split.children[1])
        }
    }
}

/// What is saved of the window, read back as a workspace is.
fn saved(state: &TabsState) -> WorkspaceLayout {
    let sessions: Vec<PersistableTab> = state
        .tabs
        .iter()
        .filter(|tab| tab.profile.is_some() && tab.tool != Some(PaneTool::New))
        .filter_map(persistable_tab)
        .collect();
    let strip = workspace_strip(&state.tab_views, &state.tabs);
    let root = workspace_root(&strip.groups, &state.root, None, Some(&strip.layouts));
    let mut layout = serialize_workspace(&root, &sessions, &state.active_pane_id, None);
    layout.group_focus = Some(strip.group_focus);
    let kept: HashSet<String> = sessions.iter().map(|tab| tab.id.clone()).collect();
    if let Some(views) = workspace_tab_views(&state.tab_views, &kept) {
        layout.tab_views = Some(views);
    }
    reread(&layout)
}

/// `restore({ version: 1, root: null })`: the window without a tab.
fn clear(state: &mut TabsState) {
    state.restore(
        &WorkspaceLayout::default(),
        RestoreWorkspaceOptions::default(),
    );
}

fn restore(state: &mut TabsState, layout: &WorkspaceLayout) {
    state.restore(layout, RestoreWorkspaceOptions::default());
}

/// A band of a twentieth along the borders, as wide as the one the window keeps.
const MARGIN: DropMargin = DropMargin { x: 0.05, y: 0.05 };

fn tab_drag(tab_id: &str) -> CanvasDrag {
    CanvasDrag::Tab {
        tab_id: tab_id.to_owned(),
        transfer_id: "t".to_owned(),
    }
}

/// The place a point of the canvas stands for while something is dragged over it.
fn zone_at(state: &TabsState, drag: &CanvasDrag, x: f64, y: f64) -> Option<DropZone> {
    let offered = |side: ViewSide| offers_tab_view(state, drag, side);
    let offered: &dyn Fn(ViewSide) -> bool = &offered;
    let tab_id = match drag {
        CanvasDrag::Tab { tab_id, .. } => Some(tab_id.as_str()),
        _ => None,
    };
    canvas_zone_at(state, x, y, Some(MARGIN), None, Some(offered), tab_id)
}

fn drop_on(state: &mut TabsState, drag: &CanvasDrag, zone: &DropZone) {
    drop_on_canvas(
        state,
        drag,
        zone,
        &[],
        &mut LaunchGuard::default(),
        Instant::now(),
        &|profile, _| profile,
    );
}

/// Drop at a point of the canvas what is dragged, where it has a place there.
fn drop_at(state: &mut TabsState, drag: &CanvasDrag, x: f64, y: f64) -> Option<CanvasAim> {
    let zone = zone_at(state, drag, x, y);
    let aim = aim_canvas_drop(state, drag, zone.as_ref());
    if let Some(aim) = &aim {
        drop_on(state, drag, &aim.zone);
    }
    aim
}

/// `toBeCloseTo`, to the two decimals it compares by default.
fn close_to(value: f64, expected: f64) -> bool {
    (value - expected).abs() < 0.005
}

#[track_caller]
fn assert_close(value: f64, expected: f64) {
    assert!(
        close_to(value, expected),
        "{value} is not close to {expected}"
    );
}

fn pane_ids(node: &PaneNode) -> Vec<&str> {
    panes_in_order(node)
        .into_iter()
        .map(|pane| pane.id.as_str())
        .collect()
}

/// What holds whatever was done: every tab in one row, the canvas made of what
/// the rows show, and the strip and the focus those of the tab view in focus.
fn expect_whole(state: &TabsState) {
    if state.tabs.is_empty() {
        // A window without tabs has no tab view, and one empty pane.
        assert_eq!(state.tab_views, Vec::<TabView>::new());
        assert_eq!(state.view_id, "");
        assert_eq!(state.groups, Some(Vec::new()));
        assert_eq!(state.layouts, Vec::<PaneNode>::new());
        assert_eq!(state.stage, None);
        assert_eq!(state.active_id, None);
        assert_eq!(state.zoomed_pane_id, None);
        assert_eq!(
            state.root,
            PaneNode::pane(state.active_pane_id.clone(), None)
        );
        return;
    }
    let live = state
        .tab_views
        .iter()
        .find(|view| view.id == state.view_id)
        .expect("the tab view in focus");
    assert_eq!(Some(&live.groups), state.groups.as_ref());
    assert_eq!(live.layouts, state.layouts);
    assert_eq!(Some(&live.stage), state.stage.as_ref());
    assert_eq!(Some(&live.front), state.active_id.as_ref());
    let mut owned: Vec<&str> = state
        .tab_views
        .iter()
        .flat_map(|view| view.groups.iter().map(|group| group.key.as_str()))
        .collect();
    owned.sort();
    let mut open: Vec<&str> = state.tabs.iter().map(|tab| tab.id.as_str()).collect();
    open.sort();
    assert_eq!(owned, open);
    for view in &state.tab_views {
        assert!(!view.groups.is_empty());
    }
    assert_close(
        state.tab_views.iter().map(|view| view.share).sum::<f64>(),
        1.0,
    );
    let parts = view_parts(&state.root);
    assert_eq!(parts.len(), state.tab_views.len());
    assert_eq!(frames(&state.root), state.tab_views.len() - 1);
    for (index, view) in state.tab_views.iter().enumerate() {
        assert!(find_pane(&view.stage, &view.front).is_some());
        assert_eq!(
            pane_ids(parts[index].node),
            pane_ids(&compose_groups(&view.groups, &view.stage))
        );
        assert_close(parts[index].rect.width, view.share);
        for layout in &view.layouts {
            for leaf in panes_in_order(layout) {
                assert!(view.groups.iter().any(|group| group.key == leaf.id));
            }
        }
    }
    let active_id = state.active_id.as_deref().expect("a tab in focus");
    assert_eq!(state.active_pane_id, pane_of(state, active_id));
    assert!(find_pane(&state.root, &state.active_pane_id).is_some());
    let panes: HashSet<&str> = state.tabs.iter().map(|tab| tab.pane_id.as_str()).collect();
    assert_eq!(panes.len(), state.tabs.len());
    if let Some(zoomed) = &state.zoomed_pane_id {
        assert!(find_pane(&state.root, zoomed).is_some());
    }
}

fn beside(side: ViewSide) -> TabViewPlace {
    TabViewPlace::Beside { side, beside: None }
}

fn beside_view(side: ViewSide, view: &str) -> TabViewPlace {
    TabViewPlace::Beside {
        side,
        beside: Some(view.to_owned()),
    }
}

fn at_edge(side: ViewSide) -> TabViewPlace {
    TabViewPlace::Edge(side)
}

// describe: the one row of tabs

#[test]
fn is_one_tab_view_which_is_the_whole_window() {
    let mut state = grouped();
    let a = open(&mut state, "a");
    let b = open(&mut state, "b");
    assert_eq!(rows(&state), tabs![[a, b]]);
    assert_eq!(shown(&state), panes![[b]]);
    assert_eq!(frames(&state.root), 0);
    assert_eq!(shares(&state), vec![1.0]);
    expect_whole(&state);
}

#[test]
fn has_none_where_every_pane_has_a_strip_of_its_own() {
    let mut state = grouped();
    open(&mut state, "a");
    state.set_grouped(false);
    assert_eq!(state.tab_views, Vec::<TabView>::new());
    assert!(!can_add_tab_view(&state.tab_views));
    state.set_grouped(true);
    assert_eq!(state.tab_views.len(), 1);
    expect_whole(&state);
}

// describe: splitting the row of tabs

#[test]
fn gives_a_tab_a_tab_view_of_its_own_and_the_row_it_leaves_shows_a_neighbour() {
    let mut state = grouped();
    let a = open(&mut state, "a");
    let b = open(&mut state, "b");
    let c = open(&mut state, "c");
    assert!(state.move_tab_to_new_view(&c, &beside(ViewSide::Right)));
    assert_eq!(rows(&state), tabs![[a, b], [c]]);
    assert_eq!(shown(&state), panes![[b], [c]]);
    assert_eq!(shares(&state), vec![0.5, 0.5]);
    assert_eq!(focus(&state), Some(1));
    assert_eq!(state.active_id.as_ref(), Some(&c));
    expect_whole(&state);
}

#[test]
fn leaves_the_row_as_it_was_when_a_tab_opens_in_a_tab_view_of_its_own() {
    let mut state = grouped();
    let a = open(&mut state, "a");
    let b = open(&mut state, "b");
    state.activate(&a);
    let c = state.open_empty_at(Some(NewViewPlace::Beside {
        side: ViewSide::Right,
        beside: state.view_id.clone(),
    }));
    assert_eq!(rows(&state), tabs![[a, b], [c]]);
    assert_eq!(shown(&state), panes![[a], [c]]);
    assert_eq!(state.active_id.as_ref(), Some(&c));
    expect_whole(&state);
}

#[test]
fn puts_the_new_tab_view_on_the_side_that_was_asked_for() {
    let mut state = grouped();
    let a = open(&mut state, "a");
    let b = open(&mut state, "b");
    let c = open(&mut state, "c");
    state.move_tab_to_new_view(&c, &beside(ViewSide::Left));
    assert_eq!(rows(&state), tabs![[c], [a, b]]);
    state.move_tab_to_new_view(&b, &at_edge(ViewSide::Left));
    assert_eq!(rows(&state), tabs![[b], [c], [a]]);
    let d = open(&mut state, "d");
    let place = beside_view(ViewSide::Right, &view_of(&state, &c).id);
    state.move_tab_to_new_view(&d, &place);
    assert_eq!(rows(&state), tabs![[b], [c], [d], [a]]);
    expect_whole(&state);
}

#[test]
fn makes_each_tab_view_a_whole_row_of_tabs_with_panes_of_its_own() {
    let mut state = grouped();
    let a = open(&mut state, "a");
    let b = open(&mut state, "b");
    let c = open(&mut state, "c");
    state.move_tab_to_new_view(&c, &beside(ViewSide::Right));
    // What opens joins the tab view in focus.
    let d = open(&mut state, "d");
    assert_eq!(rows(&state), tabs![[a, b], [c, d]]);
    state.show_beside(&c, PaneDirection::Right, Some(&d), None);
    assert_eq!(shown(&state), panes![[b], [d, c]]);
    // The other tab view goes on as it was, and changes on its own.
    state.activate(&a);
    assert_eq!(focus(&state), Some(0));
    assert_eq!(shown(&state), panes![[a], [d, c]]);
    state.show_beside(&b, PaneDirection::Down, Some(&a), None);
    assert_eq!(shown(&state), panes![[a, b], [d, c]]);
    assert_eq!(
        state
            .tab_views
            .iter()
            .map(|view| view.layouts.len())
            .collect::<Vec<_>>(),
        vec![1, 1]
    );
    expect_whole(&state);
}

#[test]
fn holds_four_tab_views_at_most() {
    let mut state = grouped();
    let ids = ["a", "b", "c", "d", "e", "f"].map(|title| open(&mut state, title));
    for id in &ids[1..MAX_TAB_VIEWS] {
        assert!(state.move_tab_to_new_view(id, &at_edge(ViewSide::Right)));
    }
    assert_eq!(state.tab_views.len(), MAX_TAB_VIEWS);
    assert!(!can_add_tab_view(&state.tab_views));
    // The first row still has three tabs: none of them gets one more tab view.
    assert!(!can_move_to_new_view(
        &state.tab_views,
        &ids[0],
        &at_edge(ViewSide::Right)
    ));
    assert!(!state.move_tab_to_new_view(&ids[0], &at_edge(ViewSide::Right)));
    assert_eq!(state.tab_views.len(), MAX_TAB_VIEWS);
    assert!(
        shares(&state)
            .iter()
            .all(|share| (share - 0.25).abs() < 1e-9)
    );
    expect_whole(&state);
}

#[test]
fn takes_the_tab_view_along_with_a_tab_that_is_alone_in_it() {
    let mut state = grouped();
    let a = open(&mut state, "a");
    let b = open(&mut state, "b");
    let c = open(&mut state, "c");
    state.move_tab_to_new_view(&b, &at_edge(ViewSide::Right));
    state.move_tab_to_new_view(&c, &at_edge(ViewSide::Right));
    assert_eq!(rows(&state), tabs![[a], [b], [c]]);
    let moved = view_of(&state, &c).id.clone();
    assert!(!can_move_to_new_view(
        &state.tab_views,
        &c,
        &at_edge(ViewSide::Right)
    ));
    assert!(!state.move_tab_to_new_view(&c, &at_edge(ViewSide::Right)));
    assert!(!can_move_to_new_view(
        &state.tab_views,
        &c,
        &beside(ViewSide::Right)
    ));
    assert!(can_move_to_new_view(
        &state.tab_views,
        &c,
        &at_edge(ViewSide::Left)
    ));
    assert!(state.move_tab_to_new_view(&c, &at_edge(ViewSide::Left)));
    assert_eq!(rows(&state), tabs![[c], [a], [b]]);
    assert_eq!(view_of(&state, &c).id, moved);
    assert_eq!(state.tab_views.len(), 3);
    expect_whole(&state);
}

// describe: the focus among tab views

#[test]
fn follows_the_tab_or_the_pane_that_is_shown() {
    let mut state = grouped();
    let a = open(&mut state, "a");
    let b = open(&mut state, "b");
    state.move_tab_to_new_view(&b, &beside(ViewSide::Right));
    assert_eq!(focus(&state), Some(1));
    state.focus_pane(&pane_of(&state, &a));
    assert_eq!(focus(&state), Some(0));
    assert_eq!(state.active_id.as_ref(), Some(&a));
    let view = view_of(&state, &b).id.clone();
    state.focus_tab_view(&view);
    assert_eq!(state.active_id.as_ref(), Some(&b));
    assert_eq!(state.active_pane_id, pane_of(&state, &b));
    expect_whole(&state);
}

#[test]
fn leaves_the_canvas_as_it_is_when_it_only_moves() {
    let mut state = grouped();
    let a = open(&mut state, "a");
    let b = open(&mut state, "b");
    state.move_tab_to_new_view(&b, &beside(ViewSide::Right));
    let root = state.root.clone();
    state.activate(&a);
    assert_eq!(state.root, root);
    expect_whole(&state);
}

#[test]
fn goes_through_the_tabs_of_the_row_in_focus_and_counts_the_tabs_across_the_window() {
    let mut state = grouped();
    let a = open(&mut state, "a");
    let b = open(&mut state, "b");
    let c = open(&mut state, "c");
    let d = open(&mut state, "d");
    state.move_tab_to_new_view(&c, &beside(ViewSide::Right));
    let view = view_of(&state, &c).id.clone();
    state.move_tab_to_view(&d, &view, None);
    assert_eq!(rows(&state), tabs![[a, b], [c, d]]);
    state.cycle(false);
    assert_eq!(state.active_id.as_ref(), Some(&c));
    state.cycle(false);
    assert_eq!(state.active_id.as_ref(), Some(&d));
    let order: Vec<String> = window_tabs(&state)
        .into_iter()
        .map(|tab| tab.id.clone())
        .collect();
    assert_eq!(order, vec![a.clone(), b.clone(), c.clone(), d.clone()]);
    state.activate_tab_index(0);
    assert_eq!(state.active_id.as_ref(), Some(&a));
    assert_eq!(focus(&state), Some(0));
    let labels = view_labels(&state.tab_views, &state.tabs, false);
    assert_eq!(
        [&a, &b, &c, &d].map(|id| labels.get(id).expect("the label of the tab").number),
        [1, 2, 3, 4]
    );
    expect_whole(&state);
}

#[test]
fn reaches_the_panes_of_every_tab_view_by_direction() {
    let mut state = grouped();
    let a = open(&mut state, "a");
    let b = open(&mut state, "b");
    state.move_tab_to_new_view(&b, &beside(ViewSide::Right));
    state.focus_pane_direction(PaneDirection::Left);
    assert_eq!(state.active_id.as_ref(), Some(&a));
    state.cycle_pane(false);
    assert_eq!(state.active_id.as_ref(), Some(&b));
    expect_whole(&state);
}

// describe: moving tabs between tab views

#[test]
fn moves_a_tab_to_another_row_and_shows_it_there() {
    let mut state = grouped();
    let a = open(&mut state, "a");
    let b = open(&mut state, "b");
    let c = open(&mut state, "c");
    state.move_tab_to_new_view(&c, &beside(ViewSide::Right));
    let view = view_of(&state, &c).id.clone();
    assert!(state.move_tab_to_view(&b, &view, None));
    assert_eq!(rows(&state), tabs![[a], [c, b]]);
    assert_eq!(shown(&state), panes![[a], [b]]);
    assert_eq!(focus(&state), Some(1));
    expect_whole(&state);
}

#[test]
fn puts_a_tab_at_the_place_it_is_dropped_in_the_other_row() {
    let mut state = grouped();
    let a = open(&mut state, "a");
    let b = open(&mut state, "b");
    let c = open(&mut state, "c");
    let d = open(&mut state, "d");
    state.move_tab_to_new_view(&c, &beside(ViewSide::Right));
    let view = view_of(&state, &c).id.clone();
    state.move_tab_to_view(&d, &view, None);
    assert!(state.reorder_tab(&a, &d, Edge::Before));
    assert_eq!(rows(&state), tabs![[b], [c, a, d]]);
    assert_eq!(state.active_id.as_ref(), Some(&a));
    expect_whole(&state);
}

#[test]
fn closes_a_tab_view_whose_last_tab_moved_away() {
    let mut state = grouped();
    let a = open(&mut state, "a");
    let b = open(&mut state, "b");
    state.move_tab_to_new_view(&b, &beside(ViewSide::Right));
    let view = view_of(&state, &a).id.clone();
    state.move_tab_to_view(&b, &view, None);
    assert_eq!(rows(&state), tabs![[a, b]]);
    assert_eq!(shares(&state), vec![1.0]);
    assert_eq!(frames(&state.root), 0);
    expect_whole(&state);
}

#[test]
fn takes_a_tab_out_of_its_split_which_stays_with_the_rest() {
    let mut state = grouped();
    let a = open(&mut state, "a");
    let b = open(&mut state, "b");
    let c = open(&mut state, "c");
    state.show_beside(&b, PaneDirection::Right, Some(&c), None);
    state.show_beside(&a, PaneDirection::Down, Some(&c), None);
    assert_eq!(shown(&state), panes![[c, a, b]]);
    state.move_tab_to_new_view(&b, &beside(ViewSide::Right));
    assert_eq!(shown(&state), panes![[c, a], [b]]);
    assert_eq!(view_of(&state, &a).layouts.len(), 1);
    assert_eq!(view_of(&state, &b).layouts.len(), 0);
    expect_whole(&state);
}

#[test]
fn brings_a_tab_of_another_tab_view_beside_a_pane_into_the_row_of_that_pane() {
    let mut state = grouped();
    let a = open(&mut state, "a");
    let b = open(&mut state, "b");
    let c = open(&mut state, "c");
    state.move_tab_to_new_view(&c, &beside(ViewSide::Right));
    let pane = pane_of(&state, &c);
    assert!(state.place_tab_beside(&b, &pane, PaneDirection::Left));
    assert_eq!(rows(&state), tabs![[a], [b, c]]);
    assert_eq!(shown(&state), panes![[a], [b, c]]);
    assert_eq!(focus(&state), Some(1));
    // In the place of a pane of another tab view, a tab joins that row too.
    state.show_in_place(&c, &a);
    assert_eq!(rows(&state), tabs![[a, c], [b]]);
    assert_eq!(shown(&state), panes![[c], [b]]);
    expect_whole(&state);
}

#[test]
fn moves_the_tab_in_focus_to_the_row_of_the_next_tab_view() {
    let mut state = grouped();
    let a = open(&mut state, "a");
    let b = open(&mut state, "b");
    let c = open(&mut state, "c");
    state.move_tab_to_new_view(&c, &beside(ViewSide::Right));
    state.activate(&b);
    assert!(state.move_tab_to_direction(PaneDirection::Right));
    assert_eq!(rows(&state), tabs![[a], [c, b]]);
    expect_whole(&state);
}

// describe: closing tabs in tab views

#[test]
fn closes_a_tab_view_with_its_last_tab_and_gives_the_focus_to_the_one_beside_it() {
    let mut state = grouped();
    let a = open(&mut state, "a");
    let b = open(&mut state, "b");
    let c = open(&mut state, "c");
    state.move_tab_to_new_view(&b, &at_edge(ViewSide::Right));
    state.move_tab_to_new_view(&c, &at_edge(ViewSide::Right));
    assert_eq!(focus(&state), Some(2));
    state.close(&c);
    assert_eq!(rows(&state), tabs![[a], [b]]);
    assert_eq!(state.active_id.as_ref(), Some(&b));
    assert_eq!(shares(&state), vec![0.5, 0.5]);
    expect_whole(&state);
}

#[test]
fn leaves_the_focus_where_it_is_when_a_tab_of_another_tab_view_closes() {
    let mut state = grouped();
    let a = open(&mut state, "a");
    let b = open(&mut state, "b");
    let c = open(&mut state, "c");
    let d = open(&mut state, "d");
    state.move_tab_to_new_view(&d, &beside(ViewSide::Right));
    state.activate(&c);
    state.activate(&d);
    state.close(&c);
    assert_eq!(rows(&state), tabs![[a, b], [d]]);
    assert_eq!(shown(&state), panes![[b], [d]]);
    assert_eq!(state.active_id.as_ref(), Some(&d));
    state.close(&a);
    state.close(&b);
    assert_eq!(rows(&state), tabs![[d]]);
    assert_eq!(frames(&state.root), 0);
    expect_whole(&state);
}

#[test]
fn shows_the_next_tab_of_its_own_row_when_the_tab_in_front_closes() {
    let mut state = grouped();
    let a = open(&mut state, "a");
    let b = open(&mut state, "b");
    let c = open(&mut state, "c");
    state.move_tab_to_new_view(&c, &beside(ViewSide::Right));
    state.activate(&a);
    state.close(&a);
    assert_eq!(rows(&state), tabs![[b], [c]]);
    assert_eq!(state.active_id.as_ref(), Some(&b));
    assert_eq!(focus(&state), Some(0));
    expect_whole(&state);
}

#[test]
fn is_left_with_one_empty_window_when_everything_closes_and_opens_the_next_tab_in_it() {
    let mut state = grouped();
    let a = open(&mut state, "a");
    let b = open(&mut state, "b");
    state.move_tab_to_new_view(&b, &beside(ViewSide::Right));
    state.close(&a);
    state.close(&b);
    assert!(state.tabs.is_empty());
    assert_eq!(state.tab_views, Vec::<TabView>::new());
    assert!(state.root.is_pane());
    expect_whole(&state);
    let c = open(&mut state, "c");
    assert_eq!(rows(&state), tabs![[c]]);
    assert_eq!(shares(&state), vec![1.0]);
    assert_eq!(state.active_id.as_ref(), Some(&c));
    expect_whole(&state);
}

// describe: the room of the tab views

#[test]
fn is_shared_again_by_the_two_beside_an_edge_that_is_dragged() {
    let mut state = grouped();
    let a = open(&mut state, "a");
    let b = open(&mut state, "b");
    let c = open(&mut state, "c");
    state.move_tab_to_new_view(&b, &at_edge(ViewSide::Right));
    state.move_tab_to_new_view(&c, &at_edge(ViewSide::Right));
    let third = 1.0 / 3.0;
    assert!(
        shares(&state)
            .iter()
            .all(|share| (share - third).abs() < 1e-9)
    );
    // The split after the first tab view, at a quarter of the window.
    let split = view_split_id(&view_of(&state, &a).id);
    state.resize_split(&split, 0.25);
    assert_close(shares(&state)[0], 0.25);
    assert_close(shares(&state)[1], 2.0 * third - 0.25);
    assert_close(shares(&state)[2], third);
    // The split after the second: a ratio of the room from that view on.
    let split = view_split_id(&view_of(&state, &b).id);
    state.resize_split(&split, 0.99);
    assert_close(shares(&state)[2], 0.1);
    assert_close(shares(&state)[0], 0.25);
    expect_whole(&state);
}

#[test]
fn is_even_again_once_the_panes_are_made_equal() {
    let mut state = grouped();
    let a = open(&mut state, "a");
    let b = open(&mut state, "b");
    state.move_tab_to_new_view(&b, &beside(ViewSide::Right));
    let split = view_split_id(&view_of(&state, &a).id);
    state.resize_split(&split, 0.3);
    assert_close(shares(&state)[0], 0.3);
    state.equalize_panes();
    assert_eq!(shares(&state), vec![0.5, 0.5]);
    expect_whole(&state);
}

#[test]
fn resizes_a_split_of_a_tab_view_within_that_view() {
    let mut state = grouped();
    let a = open(&mut state, "a");
    let b = open(&mut state, "b");
    let c = open(&mut state, "c");
    state.show_beside(&b, PaneDirection::Right, Some(&c), None);
    state.move_tab_to_new_view(&a, &beside(ViewSide::Right));
    let split = view_of(&state, &b).stage.clone();
    assert!(!split.is_pane());
    state.resize_split(split.id(), 0.7);
    let resized = view_of(&state, &b).stage.clone();
    assert_close(resized.as_split().expect("a split").ratio, 0.7);
    assert_eq!(shares(&state), vec![0.5, 0.5]);
    expect_whole(&state);
}

// describe: the split in focus

#[test]
fn is_what_the_tab_view_in_focus_has_on_screen() {
    let mut state = grouped();
    let a = open(&mut state, "a");
    let b = open(&mut state, "b");
    let c = open(&mut state, "c");
    let hidden = open(&mut state, "d");
    state.show_beside(&b, PaneDirection::Right, Some(&c), None);
    state.move_tab_to_new_view(&a, &beside(ViewSide::Right));
    assert_eq!(shown(&state), panes![[c, b], [a]]);
    assert_eq!(split_tab_ids(&state), vec![a.clone()]);
    state.activate(&b);
    assert_eq!(split_tab_ids(&state), vec![c.clone(), b.clone()]);
    assert!(rows(&state).concat().contains(&hidden));
    // A pane that fills the tab view covers the others.
    state.toggle_zoom(Some(&pane_of(&state, &b)));
    assert_eq!(split_tab_ids(&state), vec![b.clone()]);
    expect_whole(&state);
}

#[test]
fn is_the_pane_where_every_pane_has_a_strip_of_its_own() {
    let mut state = grouped();
    state.set_grouped(false);
    let a = open(&mut state, "a");
    let b = open(&mut state, "b");
    let pane = state.active_pane_id.clone();
    state.split(&pane, PaneDirection::Right);
    let c = open(&mut state, "c");
    assert_eq!(split_tab_ids(&state), vec![c.clone()]);
    state.activate(&a);
    assert_eq!(split_tab_ids(&state), vec![a.clone(), b.clone()]);
    state.set_grouped(true);
    expect_whole(&state);
}

// describe: a pane that fills its tab view

#[test]
fn leaves_the_other_tab_views_beside_it() {
    let mut state = grouped();
    let a = open(&mut state, "a");
    let b = open(&mut state, "b");
    let c = open(&mut state, "c");
    state.show_beside(&b, PaneDirection::Right, Some(&c), None);
    state.move_tab_to_new_view(&a, &beside(ViewSide::Right));
    assert_eq!(shown(&state), panes![[c, b], [a]]);
    // The one pane of a tab view has nothing to fill.
    assert!(!state.toggle_zoom(Some(&pane_of(&state, &a))));
    assert!(state.toggle_zoom(Some(&pane_of(&state, &b))));
    let root = state.root.clone();
    let zoomed_pane_id = state.zoomed_pane_id.clone();
    assert_eq!(zoomed_pane_id, Some(pane_of(&state, &b)));
    let zoomed = zoomed_pane_id
        .as_deref()
        .expect("a pane that fills its tab view");
    assert!(stays_beside_zoom(&root, &pane_of(&state, &a), zoomed));
    assert!(!stays_beside_zoom(&root, &pane_of(&state, &c), zoomed));
    assert_eq!(
        panes_in_view(&root, zoomed_pane_id.as_deref())
            .into_iter()
            .map(|pane| pane.active_tab_id.clone())
            .collect::<Vec<_>>(),
        vec![Some(b.clone()), Some(a.clone())]
    );
    assert_eq!(
        visible_tab_ids(&root, zoomed_pane_id.as_deref()),
        vec![b.clone(), a.clone()]
    );
    // Working in another tab view leaves it filled.
    state.activate(&a);
    let d = open(&mut state, "d");
    assert_eq!(state.zoomed_pane_id, Some(pane_of(&state, &b)));
    state.close(&d);
    assert_eq!(state.zoomed_pane_id, Some(pane_of(&state, &b)));
    assert!(state.toggle_zoom(Some(&pane_of(&state, &b))));
    assert_eq!(state.zoomed_pane_id, None);
    expect_whole(&state);
}

// describe: tab views and independent strips

#[test]
fn turn_into_panes_with_a_strip_each_and_leave_no_trace_in_the_splits() {
    let mut state = grouped();
    let a = open(&mut state, "a");
    let b = open(&mut state, "b");
    let c = open(&mut state, "c");
    state.move_tab_to_new_view(&c, &beside(ViewSide::Right));
    state.set_grouped(false);
    assert_eq!(state.tab_views, Vec::<TabView>::new());
    assert_eq!(frames(&state.root), 0);
    assert_eq!(canvas(&state), vec![Some(b.clone()), Some(c.clone())]);
    assert_eq!(open_ids(&state), sorted![a, b, c]);
    state.set_grouped(true);
    expect_whole(&state);
}

#[test]
fn make_the_strip_of_a_pane_from_each_row_of_tabs() {
    let mut state = grouped();
    let a = open(&mut state, "a");
    let b = open(&mut state, "b");
    let c = open(&mut state, "c");
    let d = open(&mut state, "d");
    state.move_tab_to_new_view(&c, &beside(ViewSide::Right));
    let view = view_of(&state, &c).id.clone();
    state.move_tab_to_view(&d, &view, None);
    state.activate(&c);
    // The focus is on the right, yet the tab out of sight on the left stays on the left.
    state.set_grouped(false);
    assert_eq!(canvas(&state), vec![Some(b.clone()), Some(c.clone())]);
    assert_eq!(strips(&state), vec![sorted![a, b], sorted![c, d]]);
    state.set_grouped(true);
    expect_whole(&state);
}

#[test]
fn give_the_tabs_out_of_sight_to_the_pane_their_tab_view_had_in_front_beside_a_split() {
    let mut state = grouped();
    let a = open(&mut state, "a");
    let b = open(&mut state, "b");
    let c = open(&mut state, "c");
    let d = open(&mut state, "d");
    state.show_beside(&b, PaneDirection::Right, Some(&c), None);
    state.move_tab_to_new_view(&a, &beside(ViewSide::Right));
    let view = view_of(&state, &a).id.clone();
    state.move_tab_to_view(&d, &view, None);
    state.activate(&a);
    state.set_grouped(false);
    // The split of the left tab view stays as two panes, and d joins a on the right.
    assert_eq!(
        canvas(&state),
        vec![Some(c.clone()), Some(b.clone()), Some(a.clone())]
    );
    assert_eq!(
        strips(&state),
        vec![vec![c.clone()], vec![b.clone()], sorted![a, d]]
    );
    state.set_grouped(true);
    expect_whole(&state);
}

#[test]
fn keep_a_pane_that_filled_its_tab_view_with_the_tab_views_beside_it() {
    let mut state = grouped();
    let a = open(&mut state, "a");
    let b = open(&mut state, "b");
    let c = open(&mut state, "c");
    state.show_beside(&b, PaneDirection::Right, Some(&c), None);
    state.move_tab_to_new_view(&a, &beside(ViewSide::Right));
    state.toggle_zoom(Some(&pane_of(&state, &b)));
    state.set_grouped(false);
    assert_eq!(state.zoomed_pane_id, None);
    assert_eq!(canvas(&state), vec![Some(b.clone()), Some(a.clone())]);
    assert_eq!(strips(&state), vec![sorted![b, c], vec![a.clone()]]);
    state.set_grouped(true);
    expect_whole(&state);
}

// describe: a new tab view from the row of tabs

#[test]
fn opens_on_the_right_with_a_tab_that_asks_what_to_open_and_leaves_the_row_it_came_from_as_it_was()
{
    let mut state = grouped();
    let a = open(&mut state, "a");
    let b = open(&mut state, "b");
    state.show_beside(&a, PaneDirection::Right, Some(&b), None);
    let asking = choose_in_tab_view(&mut state).expect("a tab that asks what to open");
    assert_eq!(rows(&state), tabs![[b, a], [asking]]);
    assert_eq!(shown(&state), panes![[b, a], [asking]]);
    assert_eq!(state.active_id.as_ref(), Some(&asking));
    assert_eq!(tab(&state, &asking).profile, None);
    expect_whole(&state);
}

#[test]
fn gives_each_tab_view_a_new_tab_of_its_own() {
    let mut state = grouped();
    let a = open(&mut state, "a");
    let asking = choose_in_tab_view(&mut state).expect("a tab that asks what to open");
    // In the tab view that is asking already, that tab answers.
    choose_pane(&mut state, None, PaneDirection::Right);
    assert_eq!(rows(&state), tabs![[a], [asking]]);
    state.activate(&a);
    choose_pane(&mut state, None, PaneDirection::Right);
    assert_eq!(rows(&state)[0].len(), 2);
    assert_eq!(rows(&state)[1], vec![asking.clone()]);
    assert_eq!(focus(&state), Some(0));
    expect_whole(&state);
}

#[test]
fn opens_none_once_the_window_is_full() {
    let mut state = grouped();
    open(&mut state, "a");
    for _ in 1..MAX_TAB_VIEWS {
        assert!(choose_in_tab_view(&mut state).is_some());
    }
    let tabs = state.tabs.clone();
    assert_eq!(choose_in_tab_view(&mut state), None);
    assert_eq!(state.tabs, tabs);
    expect_whole(&state);
}

#[test]
fn opens_the_session_of_a_tab_again_in_a_tab_view_beside_its_own() {
    let mut state = grouped();
    let a = open(&mut state, "a");
    let b = open(&mut state, "b");
    let c = open(&mut state, "c");
    state.move_tab_to_new_view(&c, &at_edge(ViewSide::Right));
    state.activate(&a);
    split_session_to_tab_view(&mut state, &a, None);
    let copy = state.active_id.clone().expect("a tab in focus");
    assert_eq!(rows(&state), tabs![[a, b], [copy], [c]]);
    assert_eq!(shown(&state), panes![[a], [copy], [c]]);
    assert_eq!(tab(&state, &copy).profile, Some(ssh("a")));
    expect_whole(&state);
}

// describe: tab views in a saved workspace

#[test]
fn come_back_with_their_tabs_their_panes_their_shares_and_the_focus() {
    let mut state = grouped();
    let a = open(&mut state, "a");
    let b = open(&mut state, "b");
    let c = open(&mut state, "c");
    let d = open(&mut state, "d");
    let e = open(&mut state, "e");
    state.move_tab_to_new_view(&c, &at_edge(ViewSide::Right));
    state.move_tab_to_new_view(&e, &at_edge(ViewSide::Right));
    let view = view_of(&state, &c).id.clone();
    state.move_tab_to_view(&d, &view, None);
    state.show_beside(&c, PaneDirection::Down, Some(&d), None);
    let split = view_split_id(&view_of(&state, &a).id);
    state.resize_split(&split, 0.2);
    state.activate(&a);
    state.activate(&d);
    let before_rows = rows(&state);
    let before_shown = shown(&state);
    let before_shares = shares(&state);
    let before_focus = focus(&state);
    let before_active = state.active_id.clone();
    // The two tabs of the split stand together in their row, in the order of their panes.
    assert_eq!(before_rows, tabs![[a, b], [d, c], [e]]);
    assert_eq!(before_shown, panes![[a], [d, c], [e]]);
    let layout = saved(&state);
    assert_eq!(layout.tab_views.as_ref().map(Vec::len), Some(3));
    clear(&mut state);
    restore(&mut state, &layout);
    assert_eq!(rows(&state), before_rows);
    assert_eq!(shown(&state), before_shown);
    for (index, share) in shares(&state).into_iter().enumerate() {
        assert_close(share, before_shares[index]);
    }
    assert_eq!(focus(&state), before_focus);
    assert_eq!(state.active_id, before_active);
    expect_whole(&state);
}

#[test]
fn is_saved_as_one_row_of_tabs_while_the_window_has_one() {
    let mut state = grouped();
    let a = open(&mut state, "a");
    let b = open(&mut state, "b");
    state.move_tab_to_new_view(&b, &beside(ViewSide::Right));
    let view = view_of(&state, &a).id.clone();
    state.move_tab_to_view(&b, &view, None);
    assert_eq!(saved(&state).tab_views, None);
    expect_whole(&state);
}

#[test]
fn reads_no_more_of_them_than_a_window_holds_and_none_without_a_tab() {
    let mut state = grouped();
    let ids = ["a", "b", "c"].map(|title| open(&mut state, title));
    let mut layout = saved(&state);
    let view = |tab_ids: &[&str], share: f64, front: Option<&String>| SavedTabView {
        tab_ids: tab_ids.iter().map(|id| (*id).to_owned()).collect(),
        share,
        front: front.cloned(),
    };
    layout.tab_views = Some(vec![
        view(&["gone"], 0.2, None),
        view(&[&ids[0]], 0.3, None),
        view(&[&ids[1], &ids[2]], 0.5, Some(&ids[2])),
        view(&[], 0.1, None),
        view(&[&ids[2]], 0.1, None),
        view(&[&ids[1]], 0.1, None),
    ]);
    clear(&mut state);
    restore(&mut state, &layout);
    // A tab no tab view names joins the first, and a tab is in the first that names it.
    assert_eq!(rows(&state), tabs![[ids[0]], [ids[1], ids[2]]]);
    assert_eq!(shown(&state), panes![[ids[0]], [ids[2]]]);
    // The two that are left share the whole width, the wider one still the wider.
    assert_close(shares(&state)[0] + shares(&state)[1], 1.0);
    assert!(shares(&state)[0] < shares(&state)[1]);
    expect_whole(&state);
}

#[test]
fn opens_as_panes_with_a_strip_each_where_every_pane_has_a_strip_of_its_own() {
    let mut state = grouped();
    let a = open(&mut state, "a");
    let b = open(&mut state, "b");
    state.move_tab_to_new_view(&b, &beside(ViewSide::Right));
    let layout = saved(&state);
    clear(&mut state);
    state.set_grouped(false);
    restore(&mut state, &layout);
    assert_eq!(state.tab_views, Vec::<TabView>::new());
    assert_eq!(open_ids(&state), sorted![a, b]);
    assert_eq!(frames(&state.root), 0);
    state.set_grouped(true);
    expect_whole(&state);
}

#[test]
fn opens_each_tab_view_as_a_pane_with_its_tabs_where_every_pane_has_a_strip_of_its_own() {
    let mut state = grouped();
    let a = open(&mut state, "a");
    let b = open(&mut state, "b");
    let c = open(&mut state, "c");
    let d = open(&mut state, "d");
    state.move_tab_to_new_view(&c, &beside(ViewSide::Right));
    let view = view_of(&state, &c).id.clone();
    state.move_tab_to_view(&d, &view, None);
    state.activate(&c);
    let layout = saved(&state);
    clear(&mut state);
    state.set_grouped(false);
    restore(&mut state, &layout);
    // Both tab views are on screen again, each as one pane with the tabs it had.
    assert_eq!(canvas(&state), vec![Some(b.clone()), Some(c.clone())]);
    assert_eq!(strips(&state), vec![sorted![a, b], sorted![c, d]]);
    assert_eq!(state.active_id.as_ref(), Some(&c));
    state.set_grouped(true);
    expect_whole(&state);
}

// describe: dropping on a canvas with tab views

#[test]
fn takes_the_places_of_a_pane_within_the_part_of_its_tab_view() {
    let mut state = grouped();
    let a = open(&mut state, "a");
    let b = open(&mut state, "b");
    state.move_tab_to_new_view(&b, &beside(ViewSide::Right));
    let drag = CanvasDrag::Hosts;
    assert_eq!(
        zone_at(&state, &drag, 0.75, 0.5),
        Some(DropZone::Center {
            pane_id: pane_of(&state, &b),
            rect: LayoutRect {
                x: 0.5,
                y: 0.0,
                width: 0.5,
                height: 1.0
            },
        })
    );
    let Some(DropZone::Side {
        pane_id,
        direction,
        rect,
    }) = zone_at(&state, &drag, 0.3, 0.9)
    else {
        panic!("a side of a pane");
    };
    assert_eq!(pane_id, pane_of(&state, &a));
    assert_eq!(direction, PaneDirection::Down);
    assert_eq!(
        rect,
        LayoutRect {
            x: 0.0,
            y: 0.5,
            width: 0.5,
            height: 0.5
        }
    );
    expect_whole(&state);
}

#[test]
fn offers_a_new_tab_view_at_the_left_and_the_right_side_of_the_window() {
    let mut state = grouped();
    let a = open(&mut state, "a");
    let b = open(&mut state, "b");
    let drag = tab_drag(&b);
    let zone = zone_at(&state, &drag, 0.99, 0.5).expect("a place");
    assert_eq!(
        zone,
        DropZone::View {
            side: ViewSide::Right,
            rect: LayoutRect {
                x: 0.5,
                y: 0.0,
                width: 0.5,
                height: 1.0
            },
        }
    );
    assert_eq!(
        aim_canvas_drop(&state, &drag, Some(&zone))
            .expect("an aim")
            .label
            .as_deref(),
        Some("New tab view on the right")
    );
    drop_on(&mut state, &drag, &zone);
    assert_eq!(rows(&state), tabs![[a], [b]]);
    // Alone in its tab view at that side, a tab has nothing to gain there.
    assert!(!matches!(
        zone_at(&state, &tab_drag(&b), 0.99, 0.5).expect("a place"),
        DropZone::View { .. }
    ));
    let across = zone_at(&state, &tab_drag(&b), 0.01, 0.5).expect("a place");
    assert!(matches!(across, DropZone::View { .. }));
    assert_eq!(
        across.rect(),
        new_view_rect(&state, ViewSide::Left, Some(&b))
    );
    assert_eq!(
        aim_canvas_drop(&state, &tab_drag(&b), Some(&across))
            .expect("an aim")
            .label
            .as_deref(),
        Some("Move tab view to the left")
    );
    drop_on(&mut state, &tab_drag(&b), &across);
    assert_eq!(rows(&state), tabs![[b], [a]]);
    expect_whole(&state);
}

#[test]
fn offers_none_once_the_window_is_full() {
    let mut state = grouped();
    let ids = ["a", "b", "c", "d", "e"].map(|title| open(&mut state, title));
    for id in &ids[1..MAX_TAB_VIEWS] {
        state.move_tab_to_new_view(id, &at_edge(ViewSide::Right));
    }
    assert!(!matches!(
        zone_at(&state, &tab_drag(&ids[4]), 0.99, 0.5).expect("a place"),
        DropZone::View { .. }
    ));
    assert!(!matches!(
        zone_at(&state, &CanvasDrag::Hosts, 0.01, 0.5).expect("a place"),
        DropZone::View { .. }
    ));
    expect_whole(&state);
}

#[test]
fn brings_a_tab_of_another_tab_view_beside_the_pane_it_is_dropped_on() {
    let mut state = grouped();
    let a = open(&mut state, "a");
    let b = open(&mut state, "b");
    let c = open(&mut state, "c");
    state.move_tab_to_new_view(&c, &beside(ViewSide::Right));
    // On the one pane of a tab view, a tab goes to its right.
    let aim = drop_at(&mut state, &tab_drag(&b), 0.75, 0.5).expect("an aim");
    assert_eq!(aim.label.as_deref(), Some("Place right"));
    assert_eq!(rows(&state), tabs![[a], [c, b]]);
    assert_eq!(shown(&state), panes![[a], [c, b]]);
    // In the place of a pane of several, it takes that pane's place.
    assert_eq!(
        drop_at(&mut state, &tab_drag(&a), 0.9, 0.5)
            .expect("an aim")
            .label
            .as_deref(),
        Some("Replace pane")
    );
    assert_eq!(rows(&state), tabs![[c, a, b]]);
    assert_eq!(shown(&state), panes![[c, a]]);
    expect_whole(&state);
}

#[test]
fn puts_a_tab_along_a_side_of_the_tab_view_it_is_dropped_in() {
    let mut state = grouped();
    let a = open(&mut state, "a");
    let b = open(&mut state, "b");
    let c = open(&mut state, "c");
    let d = open(&mut state, "d");
    state.move_tab_to_new_view(&c, &beside(ViewSide::Right));
    let view = view_of(&state, &c).id.clone();
    state.move_tab_to_view(&d, &view, None);
    state.show_beside(&c, PaneDirection::Right, Some(&d), None);
    assert_eq!(shown(&state), panes![[b], [d, c]]);
    // The band along the bottom of the second tab view.
    let drag = tab_drag(&a);
    let zone = zone_at(&state, &drag, 0.75, 0.99).expect("a place");
    let DropZone::Edge { view, .. } = &zone else {
        panic!("a side of a tab view");
    };
    assert_eq!(*view, Some(1));
    let aim = aim_canvas_drop(&state, &drag, Some(&zone)).expect("an aim");
    assert_close(aim.zone.rect().x, 0.5);
    assert_close(aim.zone.rect().width, 0.5);
    drop_on(&mut state, &drag, &aim.zone);
    assert_eq!(rows(&state), tabs![[b], [d, c, a]]);
    assert_eq!(shown(&state), panes![[b], [d, c, a]]);
    assert_eq!(focus(&state), Some(1));
    expect_whole(&state);
}

#[test]
fn opens_what_the_rail_gives_in_a_tab_view_of_its_own_at_a_side_of_the_window() {
    let mut state = grouped();
    let a = open(&mut state, "a");
    let drag = CanvasDrag::Rail(RailDrag::Monitor);
    let zone = zone_at(&state, &drag, 0.01, 0.5).expect("a place");
    assert_eq!(
        aim_canvas_drop(&state, &drag, Some(&zone))
            .expect("an aim")
            .label
            .as_deref(),
        Some("New tab view on the left")
    );
    drop_on(&mut state, &drag, &zone);
    let monitor = state
        .tabs
        .iter()
        .find(|tab| tab.view == Some(ViewKind::Monitor))
        .expect("the host monitor")
        .id
        .clone();
    assert_eq!(rows(&state), tabs![[monitor], [a]]);
    assert_eq!(state.tabs.len(), 2);
    // One that is open already moves there.
    let view = view_of(&state, &a).id.clone();
    state.move_tab_to_view(&monitor, &view, None);
    assert_eq!(rows(&state), tabs![[a, monitor]]);
    state.activate(&a);
    let zone = zone_at(&state, &drag, 0.99, 0.5).expect("a place");
    drop_on(&mut state, &drag, &zone);
    assert_eq!(rows(&state), tabs![[a], [monitor]]);
    assert_eq!(state.tabs.len(), 2);
    expect_whole(&state);
}

#[test]
fn covers_only_the_panes_of_its_own_tab_view_with_a_pane_that_fills_it() {
    let mut state = grouped();
    let a = open(&mut state, "a");
    let b = open(&mut state, "b");
    let c = open(&mut state, "c");
    state.show_beside(&b, PaneDirection::Right, Some(&c), None);
    state.move_tab_to_new_view(&a, &beside(ViewSide::Right));
    state.toggle_zoom(Some(&pane_of(&state, &b)));
    let drag = CanvasDrag::Hosts;
    // The pane that fills the left tab view is all there is to drop on there.
    let Some(DropZone::Center { pane_id, rect }) = zone_at(&state, &drag, 0.25, 0.5) else {
        panic!("the place of a pane");
    };
    assert_eq!(pane_id, pane_of(&state, &b));
    assert_eq!(rect.x, 0.0);
    assert_eq!(rect.width, 0.5);
    let Some(DropZone::Center { pane_id, .. }) = zone_at(&state, &drag, 0.75, 0.5) else {
        panic!("the place of a pane");
    };
    assert_eq!(pane_id, pane_of(&state, &a));
    expect_whole(&state);
}

/// A host dropped on the canvas opens what new terminals are set to be, as it does from its
/// row: whoever drops it says what that is, for each host.
#[test]
fn opens_each_dropped_host_as_new_terminals_are_set_to_be() {
    use crate::features::rex::tabs::{is_rex_tab, new_kept_session};
    use crate::hosts::ManagedHost;
    use crate::hosts::test_support::ssh_host;
    use muxus_core::protocol::SessionProfile;
    use muxus_core::rex::SessionServer;

    let mut state = grouped();
    let a = open(&mut state, "a");
    let zone = zone_at(&state, &CanvasDrag::Hosts, 0.5, 0.5).expect("a place");
    let hosts = [
        ManagedHost::ssh(ssh_host("web", None)),
        ManagedHost::ssh(ssh_host("db", None)),
    ];
    let kept = |profile: SessionProfile, _: Option<&str>| match profile {
        SessionProfile::Ssh(mut ssh) => {
            ssh.environment = Some(new_kept_session(SessionServer::Rex));
            SessionProfile::Ssh(ssh)
        }
        other => other,
    };
    drop_on_canvas(
        &mut state,
        &CanvasDrag::Hosts,
        &zone,
        &hosts,
        &mut LaunchGuard::default(),
        Instant::now(),
        &kept,
    );
    let opened: Vec<_> = state.tabs.iter().filter(|tab| tab.id != a).collect();
    let titles: Vec<&str> = opened.iter().map(|tab| tab.title.as_str()).collect();
    assert_eq!(titles, ["web", "db"]);
    assert!(opened.iter().all(|tab| is_rex_tab(tab)));
    expect_whole(&state);
}

// describe: any sequence of actions among tab views

/// The generator of the upstream test: `seed = (seed * 1103515245 + 12345) % 2147483648`, counted
/// in the doubles JavaScript counts in. The product is past 2^53, so it is rounded the same way.
struct Random(f64);

impl Random {
    /// The next number below `below`: none below zero, though the seed moves on.
    fn below(&mut self, below: usize) -> Option<usize> {
        self.0 = (self.0 * 1103515245.0 + 12345.0) % 2147483648.0;
        (below > 0).then(|| (self.0 % below as f64) as usize)
    }

    fn pick<T: Clone>(&mut self, items: &[T]) -> Option<T> {
        self.below(items.len()).map(|index| items[index].clone())
    }

    /// `random(100) / 100`
    fn hundredth(&mut self) -> f64 {
        self.below(100).expect("a number below a hundred") as f64 / 100.0
    }
}

#[test]
fn keeps_every_tab_in_one_row_and_the_canvas_whole() {
    let mut state = grouped();
    let mut random = Random(7.0);
    for round in 0..6 {
        clear(&mut state);
        for step in 0..220 {
            let tabs = state.tabs.clone();
            let id = random.pick(&tabs).map(|tab| tab.id);
            let other = random.pick(&tabs).map(|tab| tab.id);
            let view = random.pick(&state.tab_views);
            let side = random
                .pick(&[ViewSide::Left, ViewSide::Right])
                .expect("a side");
            let direction = random
                .pick(&[
                    PaneDirection::Left,
                    PaneDirection::Right,
                    PaneDirection::Up,
                    PaneDirection::Down,
                ])
                .expect("a direction");
            let action = random.below(19).expect("an action");
            match (action, id, other, view) {
                (0, ..) => {
                    open(&mut state, &format!("t{round}-{step}"));
                }
                _ if tabs.len() < 2 => {
                    open(&mut state, &format!("t{round}-{step}"));
                }
                (1, Some(id), ..) => {
                    state.move_tab_to_new_view(&id, &beside(side));
                }
                (2, Some(id), ..) => {
                    state.move_tab_to_new_view(&id, &at_edge(side));
                }
                (3, Some(id), _, Some(view)) => {
                    state.move_tab_to_view(&id, &view.id, None);
                }
                (4, Some(id), Some(other), _) => {
                    state.show_beside(&id, direction, Some(&other), None);
                }
                (5, Some(id), ..) => state.close(&id),
                (6, Some(id), ..) => state.activate(&id),
                (7, Some(id), Some(other), _) => {
                    state.reorder_tab(&id, &other, Edge::After);
                }
                (8, Some(id), ..) => {
                    state.toggle_zoom(Some(&pane_of(&state, &id)));
                }
                (9, Some(id), Some(other), _) => state.show_in_place(&id, &other),
                (10, Some(id), ..) => state.show_at_edge(&id, direction, None),
                (11, Some(id), ..) => {
                    state.hide_panes(&[&id]);
                }
                (12, _, _, Some(view)) => {
                    let ratio = random.hundredth();
                    state.resize_split(&view_split_id(&view.id), ratio);
                }
                (13, Some(id), Some(other), _) => {
                    state.place_tab_beside(&id, &pane_of(&state, &other), direction);
                }
                (14, Some(id), ..) => state.separate_tab(&id),
                (15, Some(id), Some(other), _) => {
                    state.swap_panes(&pane_of(&state, &id), &pane_of(&state, &other));
                }
                (16, Some(id), ..) => {
                    let x = random.hundredth();
                    let y = random.hundredth();
                    drop_at(&mut state, &tab_drag(&id), x, y);
                }
                (17, ..) => {
                    choose_in_tab_view(&mut state);
                }
                (18, ..) if step % 40 == 0 => {
                    let layout = saved(&state);
                    let before = rows(&state);
                    restore(&mut state, &layout);
                    // A tab that still asks what to open is not saved, and neither is a tab
                    // view of only such tabs.
                    let kept: HashSet<String> = ids(&state).into_iter().collect();
                    let rest: Vec<Vec<String>> = before
                        .into_iter()
                        .map(|row| {
                            row.into_iter()
                                .filter(|tab| kept.contains(tab))
                                .collect::<Vec<_>>()
                        })
                        .filter(|row| !row.is_empty())
                        .collect();
                    assert_eq!(rows(&state), rest);
                }
                _ => {}
            }
            expect_whole(&state);
        }
    }
    expect_whole(&state);
}
