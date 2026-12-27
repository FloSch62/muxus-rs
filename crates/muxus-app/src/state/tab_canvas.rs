//! The canvas of a window, worked out from its tabs and tab views
//! (port of `client/src/state/tab-canvas.ts`).

use std::collections::{HashMap, HashSet};

use indexmap::IndexMap;

use super::tab_groups::{
    StripCanvas, TabGroup, flipped, group_key, independent_strips, layout_of, slot, tabs_in_strip,
};
use super::tab_state::{Edge, IdGen, Patch, TabArrangement, TabsState, TerminalTab};
use super::tab_views::{
    TabView, can_fill, tabs_in_views, view_canvas, view_of_pane, view_of_tab, view_root,
    views_of_canvas,
};
use super::workspace_layout::{
    LayoutRect, PaneDirection, PaneLeaf, PaneNode, SplitDirection, WorkspaceLayout, find_pane,
    first_pane, flatten_pane_layout, is_view_split, panes_in_order, places_pane_first, split_axis,
    stays_beside_zoom, update_pane, visible_tab_ids,
};

pub fn initial_pane(ids: &IdGen) -> PaneLeaf {
    PaneLeaf {
        id: ids.next("pane"),
        active_tab_id: None,
    }
}

/// Split a pane in place, returning the tree plus the pane that was added.
pub fn insert_split(
    root: &PaneNode,
    pane_id: &str,
    direction: PaneDirection,
    ids: &IdGen,
) -> (PaneNode, PaneLeaf) {
    let pane = initial_pane(ids);
    let added = PaneNode::Pane(pane.clone());
    let root = update_pane(root, pane_id, |existing| {
        let existing = PaneNode::Pane(existing.clone());
        let (first, second) = if places_pane_first(direction) {
            (added, existing)
        } else {
            (existing, added)
        };
        PaneNode::split(ids.next("split"), split_axis(direction), 0.5, first, second)
    });
    (root, pane)
}

/// Whether a terminal, rather than one of its editors, is visible on the canvas.
pub fn terminal_is_visible(
    tab: &TerminalTab,
    root: &PaneNode,
    zoomed_pane_id: Option<&str>,
) -> bool {
    (tab.active_editor_path.as_deref().is_none_or(str::is_empty)
        || tab.terminal_shown == Some(true))
        && zoomed_pane_id.is_none_or(|zoomed| {
            zoomed == tab.pane_id || stays_beside_zoom(root, &tab.pane_id, zoomed)
        })
        && find_pane(root, &tab.pane_id).and_then(|pane| pane.active_tab_id.as_deref())
            == Some(tab.id.as_str())
}

/// Drop notifications for every terminal currently visible on the canvas.
pub fn clear_visible_output(
    unread: &mut HashSet<String>,
    tabs: &[TerminalTab],
    root: &PaneNode,
    zoomed_pane_id: Option<&str>,
) {
    if unread.is_empty() {
        return;
    }
    for tab in tabs {
        if unread.contains(&tab.id) && terminal_is_visible(tab, root, zoomed_pane_id) {
            unread.remove(&tab.id);
            if unread.is_empty() {
                break;
            }
        }
    }
}

/// Replace one pane's ordered tabs without disturbing the other panes' slots.
pub fn replace_pane_tabs(
    tabs: &[TerminalTab],
    pane_id: &str,
    pane_tabs: Vec<TerminalTab>,
) -> Vec<TerminalTab> {
    let mut replacements = pane_tabs.into_iter();
    tabs.iter()
        .map(|tab| {
            if tab.pane_id == pane_id {
                replacements.next().unwrap_or_else(|| tab.clone())
            } else {
                tab.clone()
            }
        })
        .collect()
}

/// Tabs in deterministic window-wide order: panes first, then each strip left-to-right.
pub fn tabs_in_order<'a>(root: &PaneNode, tabs: &'a [TerminalTab]) -> Vec<&'a TerminalTab> {
    let mut by_pane: IndexMap<&str, Vec<&TerminalTab>> = IndexMap::new();
    for tab in tabs {
        by_pane.entry(tab.pane_id.as_str()).or_default().push(tab);
    }
    let mut ordered = Vec::with_capacity(tabs.len());
    for pane in panes_in_order(root) {
        if let Some(pane_tabs) = by_pane.shift_remove(pane.id.as_str()) {
            ordered.extend(pane_tabs);
        }
    }
    ordered.extend(by_pane.into_values().flatten());
    ordered
}

/// The same, or the order of the one shared strip where the window has one (`tabsInOrder`
/// with its `groups`).
pub fn tabs_in_order_of<'a>(
    root: &PaneNode,
    tabs: &'a [TerminalTab],
    groups: Option<&[TabGroup]>,
    group_headers: bool,
) -> Vec<&'a TerminalTab> {
    match groups {
        Some(groups) => tabs_in_strip(groups, tabs, group_headers),
        None => tabs_in_order(root, tabs),
    }
}

/// Every tab in window-wide order, which Alt+N counts by: each row of tabs in
/// turn with the one shared strip, else panes first, then each strip.
pub fn window_tabs(state: &TabsState) -> Vec<&TerminalTab> {
    if state.groups.is_some() {
        tabs_in_views(&state.tab_views, &state.tabs, state.group_headers)
    } else {
        tabs_in_order(&state.root, &state.tabs)
    }
}

/// The tab view a tab is in, with one shared strip.
pub fn tab_view_of<'a>(state: &'a TabsState, id: &str) -> Option<&'a TabView> {
    view_of_tab(&state.tab_views, id)
}

/// Whether a tab's pane is on screen, with one shared strip: among the panes its tab view
/// shows.
pub fn is_on_screen(tab_views: &[TabView], id: &str) -> bool {
    view_of_tab(tab_views, id).is_some_and(|view| find_pane(&view.stage, id).is_some())
}

/// Whether a tab's pane can leave the screen: it is in view, and something else of its tab
/// view stays.
pub fn can_hide_pane(tab_views: &[TabView], id: &str) -> bool {
    view_of_tab(tab_views, id).is_some_and(|view| !view.stage.is_pane())
        && is_on_screen(tab_views, id)
}

/// The tabs of the split in focus: what its tab view has on screen or, with independent
/// strips, all of the pane.
pub fn split_tab_ids(state: &TabsState) -> Vec<String> {
    match view_of_pane(&state.tab_views, &state.active_pane_id) {
        Some(view) => visible_tab_ids(&view_root(view), state.zoomed_pane_id.as_deref()),
        None => state
            .tabs
            .iter()
            .filter(|tab| tab.pane_id == state.active_pane_id)
            .map(|tab| tab.id.clone())
            .collect(),
    }
}

/// The layout a tab is tiled in.
pub fn tab_layout<'a>(tab_views: &'a [TabView], id: &str) -> Option<&'a PaneNode> {
    layout_of(&view_of_tab(tab_views, id)?.layouts, id)
}

/// The panes a pane shares its tab view with: the whole canvas, with independent strips.
pub fn part_of(state: &TabsState, pane_id: &str) -> PaneNode {
    match view_of_pane(&state.tab_views, pane_id) {
        Some(view) => view_root(view),
        None => state.root.clone(),
    }
}

pub fn has_split(node: &PaneNode, split_id: &str) -> bool {
    match node {
        PaneNode::Pane(_) => false,
        PaneNode::Split(split) => {
            split.id == split_id
                || split
                    .children
                    .iter()
                    .any(|child| has_split(child, split_id))
        }
    }
}

/// The splits between the tab views become ordinary ones once each pane has a strip of its
/// own.
fn without_frame(root: &PaneNode, ids: &IdGen) -> PaneNode {
    match root {
        PaneNode::Split(split) if is_view_split(&split.id) => PaneNode::split(
            ids.next("split"),
            split.direction,
            split.ratio,
            without_frame(&split.children[0], ids),
            without_frame(&split.children[1], ids),
        ),
        _ => root.clone(),
    }
}

/// The window with a strip on every pane. Each pane the tab views showed keeps
/// its place, and the tabs a tab view had out of sight join a pane of that tab
/// view: the one of their own host if it shows one, else the one it had in
/// front. So a row of tabs becomes the strip of a pane.
pub fn panes_of_views(
    root: &PaneNode,
    tabs: &[TerminalTab],
    tab_views: &[TabView],
    active_pane_id: &str,
    zoomed_pane_id: Option<&str>,
    ids: &IdGen,
) -> Patch {
    if tab_views.len() < 2 {
        return independent_strips(
            &without_frame(root, ids),
            tabs,
            active_pane_id,
            zoomed_pane_id,
        );
    }
    // A pane that filled its tab view is all that tab view showed.
    let views: Vec<TabView> = tab_views
        .iter()
        .map(|view| {
            let filled = view
                .groups
                .iter()
                .find(|group| Some(group.root.id.as_str()) == zoomed_pane_id);
            match filled {
                Some(filled) => TabView {
                    stage: slot(filled),
                    front: filled.key.clone(),
                    ..view.clone()
                },
                None => view.clone(),
            }
        })
        .collect();
    let tab_of: HashMap<&str, &TerminalTab> =
        tabs.iter().map(|tab| (tab.id.as_str(), tab)).collect();
    let mut home: HashMap<&str, String> = HashMap::new();
    for view in &views {
        let shown: HashSet<&str> = panes_in_order(&view.stage)
            .into_iter()
            .map(|leaf| leaf.id.as_str())
            .collect();
        let front = view
            .groups
            .iter()
            .find(|group| group.key == view.front)
            .map(|group| group.root.id.as_str());
        let mut hosts: HashMap<String, &str> = HashMap::new();
        for group in &view.groups {
            if let Some(tab) = tab_of.get(group.key.as_str())
                && shown.contains(group.key.as_str())
            {
                hosts
                    .entry(group_key(tab))
                    .or_insert(group.root.id.as_str());
            }
        }
        for group in &view.groups {
            let Some(tab) = tab_of.get(group.key.as_str()) else {
                continue;
            };
            let pane = hosts.get(&group_key(tab)).copied().or(front);
            if let Some(pane) = pane
                && !shown.contains(group.key.as_str())
            {
                home.insert(tab.id.as_str(), pane.to_owned());
            }
        }
    }
    let root = match view_canvas(&views) {
        Some(canvas) => without_frame(&canvas, ids),
        None => root.clone(),
    };
    let tabs: Vec<TerminalTab> = tabs
        .iter()
        .map(|tab| match home.get(tab.id.as_str()) {
            Some(pane_id) => TerminalTab {
                pane_id: pane_id.clone(),
                ..tab.clone()
            },
            None => tab.clone(),
        })
        .collect();
    let active_pane_id = if find_pane(&root, active_pane_id).is_some() {
        active_pane_id.to_owned()
    } else {
        first_pane(&root).id.clone()
    };
    independent_strips(&root, &tabs, &active_pane_id, None)
}

/// A window whose one strip was worked out anew, as its tab views: those a workspace was saved
/// with, else one.
pub fn strip_window(canvas: StripCanvas, layout: Option<&WorkspaceLayout>, ids: &IdGen) -> Patch {
    let tab_views = views_of_canvas(&canvas, layout, ids);
    let live = canvas
        .active_id
        .as_deref()
        .and_then(|active| view_of_tab(&tab_views, active))
        .or(tab_views.first());
    Patch {
        view_id: Some(live.map(|view| view.id.clone()).unwrap_or_default()),
        tabs: Some(canvas.tabs),
        tab_views: Some(tab_views),
        zoomed_pane_id: Some(None),
        tiling: Some(None),
        ..Patch::default()
    }
}

/// The window as its tab views make it: the canvas with what each of them
/// shows, and the strip, the tab and the pane of the one in focus. Every
/// change to the one shared strip ends here.
pub fn window_of(state: &TabsState, mut patch: Patch) -> Patch {
    let tab_views = patch
        .tab_views
        .take()
        .unwrap_or_else(|| state.tab_views.clone());
    let mut unread = patch
        .unread_output_ids
        .take()
        .unwrap_or_else(|| state.unread_output_ids.clone());
    let view_id = patch.view_id.as_deref().unwrap_or(&state.view_id);
    let live = tab_views
        .iter()
        .find(|view| view.id == view_id)
        .or(tab_views.first());
    let Some(live) = live else {
        // A window without tabs has one empty pane, which is where the next tab opens.
        let given = patch.root.as_ref().unwrap_or(&state.root);
        let root = match given {
            PaneNode::Pane(pane) if pane.active_tab_id.as_deref().is_none_or(str::is_empty) => {
                given.clone()
            }
            _ => PaneNode::Pane(initial_pane(&state.ids)),
        };
        return Patch {
            tab_views: Some(tab_views),
            view_id: Some(String::new()),
            groups: Some(Some(Vec::new())),
            layouts: Some(Vec::new()),
            stage: Some(None),
            active_id: Some(None),
            active_pane_id: Some(root.id().to_owned()),
            root: Some(root),
            zoomed_pane_id: Some(None),
            unread_output_ids: Some(unread),
            ..patch
        };
    };
    let tabs = patch.tabs.as_deref().unwrap_or(&state.tabs);
    let root = view_canvas(&tab_views).unwrap_or_else(|| state.root.clone());
    let asked = match &patch.zoomed_pane_id {
        Some(asked) => asked.clone(),
        None => state.zoomed_pane_id.clone(),
    };
    let zoomed_pane_id = asked.filter(|pane_id| can_fill(&tab_views, pane_id));
    if root != state.root || zoomed_pane_id != state.zoomed_pane_id {
        clear_visible_output(&mut unread, tabs, &root, zoomed_pane_id.as_deref());
    }
    let active_pane_id = tabs
        .iter()
        .find(|tab| tab.id == live.front)
        .map(|tab| tab.pane_id.clone())
        .unwrap_or_else(|| first_pane(&view_root(live)).id.clone());
    Patch {
        view_id: Some(live.id.clone()),
        groups: Some(Some(live.groups.clone())),
        layouts: Some(live.layouts.clone()),
        stage: Some(Some(live.stage.clone())),
        active_id: Some(Some(live.front.clone())),
        active_pane_id: Some(active_pane_id),
        root: Some(root),
        zoomed_pane_id: Some(zoomed_pane_id),
        unread_output_ids: Some(unread),
        tab_views: Some(tab_views),
        ..patch
    }
}

/// Whether placing a tab beside a pane would change what is on screen.
pub fn can_place_tab_beside(state: &TabsState, id: &str, pane_id: &str) -> bool {
    let Some(tab) = state.tabs.iter().find(|candidate| candidate.id == id) else {
        return false;
    };
    if state.groups.is_some() {
        // A tab of another tab view joins the row of the pane it is put beside.
        return tab.pane_id != pane_id
            && view_of_pane(&state.tab_views, &tab.pane_id).is_some()
            && view_of_pane(&state.tab_views, pane_id).is_some();
    }
    // A pane's only tab would leave nothing behind to sit beside.
    tab.pane_id != pane_id
        || state
            .tabs
            .iter()
            .any(|other| other.pane_id == pane_id && other.id != id)
}

/// Browser-style bulk close target: unpinned tabs after one tab in its strip.
pub fn closable_tab_ids_to_right<'a>(
    pane_tabs: impl IntoIterator<Item = &'a TerminalTab>,
    tab_id: &str,
) -> Vec<String> {
    let pane_tabs: Vec<&TerminalTab> = pane_tabs.into_iter().collect();
    let Some(index) = pane_tabs.iter().position(|tab| tab.id == tab_id) else {
        return Vec::new();
    };
    pane_tabs[index + 1..]
        .iter()
        .filter(|tab| !tab.pinned)
        .map(|tab| tab.id.clone())
        .collect()
}

/// Insert a tab at an exact target, while keeping each pane's pinned group first.
pub fn insert_into_pane(
    tabs: &[TerminalTab],
    tab: &TerminalTab,
    pane_id: &str,
    target_id: Option<&str>,
    edge: Edge,
) -> Vec<TerminalTab> {
    let mut next = tabs.to_vec();
    let pane_tabs: Vec<&TerminalTab> = tabs
        .iter()
        .filter(|candidate| candidate.pane_id == pane_id)
        .collect();
    let target_index = pane_tabs.iter().position(|candidate| {
        Some(candidate.id.as_str()) == target_id && candidate.pinned == tab.pinned
    });
    let first_unpinned = pane_tabs.iter().position(|candidate| !candidate.pinned);
    let pane_index = match target_index {
        Some(index) => index + usize::from(edge == Edge::After),
        None if tab.pinned => first_unpinned.unwrap_or(pane_tabs.len()),
        None => pane_tabs.len(),
    };
    let anchor = pane_tabs.get(pane_index);
    let previous = pane_index
        .checked_sub(1)
        .and_then(|index| pane_tabs.get(index));
    let index = if let Some(anchor) = anchor {
        tabs.iter()
            .position(|candidate| candidate.id == anchor.id)
            .unwrap_or(tabs.len())
    } else if let Some(previous) = previous {
        tabs.iter()
            .position(|candidate| candidate.id == previous.id)
            .map_or(tabs.len(), |index| index + 1)
    } else {
        tabs.len()
    };
    let mut moved = tab.clone();
    moved.pane_id = pane_id.to_owned();
    next.insert(index, moved);
    next
}

pub fn build_session_set_tree(
    mut panes: Vec<PaneNode>,
    direction: SplitDirection,
    grid: bool,
    depth: usize,
    ids: &IdGen,
) -> PaneNode {
    if panes.len() == 1 {
        return panes.remove(0);
    }
    let total = panes.len();
    let midpoint = total.div_ceil(2);
    let second = panes.split_off(midpoint);
    let first = panes;
    let split_direction = if grid && depth % 2 == 1 {
        flipped(direction)
    } else {
        direction
    };
    let id = ids.next("split");
    let ratio = first.len() as f64 / total as f64;
    PaneNode::split(
        id,
        split_direction,
        ratio,
        build_session_set_tree(first, direction, grid, depth + 1, ids),
        build_session_set_tree(second, direction, grid, depth + 1, ids),
    )
}

/// A tab opened without a pane of its own joins the focused pane, or comes last while tiling.
pub fn new_tab_pane(state: &TabsState) -> &PaneLeaf {
    if state.tiling.is_some()
        && let Some(last) = panes_in_order(&state.root).pop()
    {
        return last;
    }
    find_pane(&state.root, &state.active_pane_id).unwrap_or_else(|| first_pane(&state.root))
}

/// The canvas with its tabs laid out again in tab order, or `None` when nothing changes.
/// `zoomed_pane_id` is the pane that fills the canvas, as the caller sees it.
pub fn arrange_canvas(
    state: &TabsState,
    zoomed_pane_id: Option<&str>,
    layout: TabArrangement,
) -> Option<Patch> {
    let ordered = tabs_in_order(&state.root, &state.tabs);
    if ordered.len() < 2 {
        return None;
    }
    let root: PaneNode;
    let tabs: Vec<TerminalTab>;
    if layout == TabArrangement::Tabs {
        if state.root.is_pane() {
            return None;
        }
        let pane = find_pane(&state.root, &state.active_pane_id)
            .unwrap_or_else(|| first_pane(&state.root));
        // Appended in tab order; pinned tabs still lead the strip.
        let mut pinned: Vec<TerminalTab> = Vec::new();
        let mut others: Vec<TerminalTab> = Vec::new();
        for tab in ordered {
            let strip = if tab.pinned { &mut pinned } else { &mut others };
            strip.push(TerminalTab {
                pane_id: pane.id.clone(),
                ..tab.clone()
            });
        }
        pinned.extend(others);
        tabs = pinned;
        let active = state
            .active_id
            .clone()
            .or_else(|| tabs.first().map(|tab| tab.id.clone()));
        root = PaneNode::Pane(PaneLeaf {
            id: pane.id.clone(),
            active_tab_id: active,
        });
    } else {
        // A pane keeps its first tab; every other tab gets a pane of its own.
        let mut kept: HashSet<&str> = HashSet::new();
        let leaves: Vec<PaneLeaf> = ordered
            .iter()
            .map(|tab| {
                let id = if kept.contains(tab.pane_id.as_str()) {
                    state.ids.next("pane")
                } else {
                    tab.pane_id.clone()
                };
                kept.insert(tab.pane_id.as_str());
                PaneLeaf {
                    id,
                    active_tab_id: Some(tab.id.clone()),
                }
            })
            .collect();
        // With r = floor(sqrt(n)), rows wrap into r columns and columns into floor(n / r).
        let side = (leaves.len() as f64).sqrt().floor() as usize;
        let columns = if layout == TabArrangement::Rows {
            side
        } else {
            leaves.len() / side
        };
        root = build_tile_tree(&leaves, columns, &state.ids);
        let current = flatten_pane_layout(&state.root).panes;
        let target = flatten_pane_layout(&root).panes;
        // Already laid out this way: the same panes in the same places.
        let unchanged = zoomed_pane_id.is_none()
            && current.len() == target.len()
            && current
                .iter()
                .zip(&target)
                .all(|(now, then)| now.pane.id == then.pane.id && same_rect(now.rect, then.rect));
        if unchanged {
            return None;
        }
        let pane_ids: HashMap<&str, &str> = leaves
            .iter()
            .filter_map(|leaf| Some((leaf.active_tab_id.as_deref()?, leaf.id.as_str())))
            .collect();
        // Tabs keep their slots in the array, so no terminal moves within the page.
        tabs = state
            .tabs
            .iter()
            .map(|tab| match pane_ids.get(tab.id.as_str()) {
                Some(pane_id) if *pane_id != tab.pane_id => TerminalTab {
                    pane_id: (*pane_id).to_owned(),
                    ..tab.clone()
                },
                _ => tab.clone(),
            })
            .collect();
    }
    let active_pane = panes_in_order(&root)
        .into_iter()
        .find(|pane| pane.active_tab_id == state.active_id)
        .unwrap_or_else(|| first_pane(&root))
        .clone();
    let mut unread = state.unread_output_ids.clone();
    clear_visible_output(&mut unread, &tabs, &root, None);
    Some(Patch {
        tabs: Some(tabs),
        root: Some(root),
        unread_output_ids: Some(unread),
        active_pane_id: Some(active_pane.id),
        active_id: Some(active_pane.active_tab_id),
        zoomed_pane_id: Some(None),
        ..Patch::default()
    })
}

/// Equal columns of even stacks, filled column by column; the longer columns come last.
fn build_tile_tree(leaves: &[PaneLeaf], column_count: usize, ids: &IdGen) -> PaneNode {
    let shorter = leaves.len() / column_count;
    let longer = leaves.len() % column_count;
    let mut columns: Vec<PaneNode> = Vec::with_capacity(column_count);
    let mut start = 0;
    for column in 0..column_count {
        let size = if column < column_count - longer {
            shorter
        } else {
            shorter + 1
        };
        let stack = leaves[start..start + size]
            .iter()
            .map(|leaf| PaneNode::Pane(leaf.clone()))
            .collect();
        columns.push(build_session_set_tree(
            stack,
            SplitDirection::Vertical,
            false,
            0,
            ids,
        ));
        start += size;
    }
    build_session_set_tree(columns, SplitDirection::Horizontal, false, 0, ids)
}

fn same_rect(a: LayoutRect, b: LayoutRect) -> bool {
    (a.x - b.x).abs() < 1e-6
        && (a.y - b.y).abs() < 1e-6
        && (a.width - b.width).abs() < 1e-6
        && (a.height - b.height).abs() < 1e-6
}
