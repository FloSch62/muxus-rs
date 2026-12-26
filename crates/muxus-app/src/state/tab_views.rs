//! The tab views of a window: rows of tabs side by side, each with the panes it shows
//! (port of `client/src/state/tab-views.ts`).

use std::collections::{HashMap, HashSet};

use indexmap::IndexMap;

use super::tab_groups::{
    GroupOptions, SplitRequest, StripCanvas, TabGroup, TabLabel, compose_groups, group_canvas,
    group_of, layout_of, reorder_strip, slot, tab_labels, tabs_in_strip, workspace_group_focus,
};
use super::tab_state::{Edge, IdGen, Patch, TerminalTab};
use super::workspace_layout::{
    GroupFocus, PaneNode, SavedTabView, SplitDirection, ViewSide, WorkspaceLayout, collapse_pane,
    find_pane, first_pane, panes_in_order, view_split_id,
};

/// A tab view: a row of tabs with the panes it shows, in a part of the window
/// of its own. A window with the one shared strip has one for its tabs, or
/// several side by side once the row of tabs was split, and none of them is the
/// main one. Each keeps what a strip keeps: its tabs in the order of its row,
/// its layouts, and what it has on screen. It has a tab at least, and closes
/// with its last.
#[derive(Clone, Debug, PartialEq)]
pub struct TabView {
    pub id: String,
    /// Its share of the canvas's width.
    pub share: f64,
    /// Its tabs, in the order of its row.
    pub groups: Vec<TabGroup>,
    /// Its multi-pane layouts, including the ones behind the tab in front. Each is a split.
    pub layouts: Vec<PaneNode>,
    /// Its panes on screen, as a tree of the slots of their tabs.
    pub stage: PaneNode,
    /// Its tab in focus, or the one that was when the focus left it.
    pub front: String,
}

/// More tab views than this leave no room to work in.
pub const MAX_TAB_VIEWS: usize = 4;
/// The least of the canvas's width a tab view keeps.
const MIN_SHARE: f64 = 0.1;

/// Where a new tab view stands: at an edge of the window, or on a side of another tab view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NewViewPlace {
    Edge(ViewSide),
    Beside { side: ViewSide, beside: String },
}

/// The same for a tab that moves to a tab view of its own: beside its own tab view, unless
/// another is named.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TabViewPlace {
    Edge(ViewSide),
    Beside {
        side: ViewSide,
        beside: Option<String>,
    },
}

/// What the tab views of a window are worked out from.
#[derive(Clone, Copy, Debug)]
pub struct ViewsState<'a> {
    pub tabs: &'a [TerminalTab],
    pub tab_views: &'a [TabView],
    /// The tab view in focus.
    pub view_id: &'a str,
    pub group_headers: bool,
    pub zoomed_pane_id: Option<&'a str>,
}

/// The tab views as a change leaves them, with every tab in the pane it then has.
#[derive(Clone, Debug, PartialEq)]
pub struct ViewsChange {
    pub tab_views: Vec<TabView>,
    pub view_id: String,
    pub tabs: Vec<TerminalTab>,
    /// The pane that fills its tab view from then on, where the change decides it.
    pub zoomed_pane_id: Option<Option<String>>,
}

impl From<ViewsChange> for Patch {
    fn from(change: ViewsChange) -> Self {
        Patch {
            tab_views: Some(change.tab_views),
            view_id: Some(change.view_id),
            tabs: Some(change.tabs),
            zoomed_pane_id: change.zoomed_pane_id,
            ..Patch::default()
        }
    }
}

/// What a tab view keeps of the canvas of its strip.
struct Strip {
    groups: Vec<TabGroup>,
    layouts: Vec<PaneNode>,
    stage: PaneNode,
    front: String,
}

impl Strip {
    fn of(canvas: StripCanvas) -> Strip {
        Strip {
            stage: canvas.stage.unwrap_or(canvas.root),
            front: canvas.active_id.unwrap_or_default(),
            groups: canvas.groups,
            layouts: canvas.layouts,
        }
    }

    fn view(self, id: String, share: f64) -> TabView {
        TabView {
            id,
            share,
            groups: self.groups,
            layouts: self.layouts,
            stage: self.stage,
            front: self.front,
        }
    }
}

/// The tab view a tab is in.
pub fn view_of_tab<'a>(views: &'a [TabView], id: &str) -> Option<&'a TabView> {
    views
        .iter()
        .find(|view| view.groups.iter().any(|group| group.key == id))
}

/// The tab view a pane is in.
pub fn view_of_pane<'a>(views: &'a [TabView], pane_id: &str) -> Option<&'a TabView> {
    views
        .iter()
        .find(|view| group_of(&view.groups, pane_id).is_some())
}

/// The tabs of a tab view, as the window lists them.
fn tabs_of_view(view: &TabView, tabs: &[TerminalTab]) -> Vec<TerminalTab> {
    let own: HashSet<&str> = view.groups.iter().map(|group| group.key.as_str()).collect();
    tabs.iter()
        .filter(|tab| own.contains(tab.id.as_str()))
        .cloned()
        .collect()
}

/// Every tab of the window in the order of its rows of tabs, left to right.
pub fn tabs_in_views<'a>(
    views: &[TabView],
    tabs: &'a [TerminalTab],
    headers: bool,
) -> Vec<&'a TerminalTab> {
    views
        .iter()
        .flat_map(|view| tabs_in_strip(&view.groups, tabs, headers))
        .collect()
}

/// Whether the window can have one more tab view. Only a window with tab views splits into
/// more.
pub fn can_add_tab_view(views: &[TabView]) -> bool {
    !views.is_empty() && views.len() < MAX_TAB_VIEWS
}

/// Whether a tab can move to a tab view of its own there: the window has room
/// for one more, or the tab is alone in its tab view and takes the view along.
pub fn can_move_to_new_view(views: &[TabView], id: &str, place: &TabViewPlace) -> bool {
    let Some(at) = views
        .iter()
        .position(|view| view.groups.iter().any(|group| group.key == id))
    else {
        return false;
    };
    if views[at].groups.len() > 1 {
        return views.len() < MAX_TAB_VIEWS;
    }
    // Alone in its tab view, it has that already. The view can only stand somewhere else.
    match place {
        TabViewPlace::Edge(ViewSide::Left) => at > 0,
        TabViewPlace::Edge(ViewSide::Right) => at + 1 < views.len(),
        TabViewPlace::Beside { side, beside } => {
            let anchor = match beside {
                None => Some(at),
                Some(beside) => views.iter().position(|view| view.id == *beside),
            };
            let Some(anchor) = anchor.filter(|anchor| *anchor != at) else {
                return false;
            };
            match side {
                ViewSide::Left => anchor != at + 1,
                ViewSide::Right => anchor + 1 != at,
            }
        }
    }
}

/// Whether a pane can fill its tab view: it is one of several panes the view shows.
pub fn can_fill(views: &[TabView], pane_id: &str) -> bool {
    let Some(view) = view_of_pane(views, pane_id) else {
        return false;
    };
    let Some(group) = group_of(&view.groups, pane_id) else {
        return false;
    };
    !view.stage.is_pane() && find_pane(&view.stage, &group.key).is_some()
}

// Shares of the width

/// Shares that fill the width and leave every tab view its room. The same views where they do
/// already.
fn fit_shares(mut views: Vec<TabView>) -> Vec<TabView> {
    if views.is_empty() {
        return views;
    }
    let count = views.len() as f64;
    let spare: Vec<f64> = views
        .iter()
        .map(|view| (view.share - MIN_SHARE).max(0.0))
        .collect();
    let sum: f64 = spare.iter().sum();
    let room = 1.0 - count * MIN_SHARE;
    let fitted: Vec<f64> = spare
        .iter()
        .map(|share| {
            if sum > 0.0 {
                MIN_SHARE + (share * room) / sum
            } else {
                1.0 / count
            }
        })
        .collect();
    let fits = fitted
        .iter()
        .zip(&views)
        .all(|(share, view)| (share - view.share).abs() < 1e-9);
    if !fits {
        for (view, share) in views.iter_mut().zip(fitted) {
            view.share = share;
        }
    }
    views
}

/// The share of the width one more tab view takes: an even one, which the others make room for
/// in proportion.
pub fn new_view_share(views: &[TabView]) -> f64 {
    1.0 / (views.len() + 1) as f64
}

/// One more tab view at a place among the others.
fn with_view(
    views: Vec<TabView>,
    strip: Strip,
    index: usize,
    ids: &IdGen,
) -> (Vec<TabView>, TabView) {
    let share = new_view_share(&views);
    let arrived = strip.view(ids.next("view"), share);
    let mut all: Vec<TabView> = views
        .into_iter()
        .map(|view| TabView {
            share: view.share * (1.0 - share),
            ..view
        })
        .collect();
    all.insert(index.min(all.len()), arrived.clone());
    (all, arrived)
}

/// The place in the row of tab views that a new one is asked to stand at.
fn place_in(views: &[TabView], place: &NewViewPlace) -> Option<usize> {
    match place {
        NewViewPlace::Edge(ViewSide::Left) => Some(0),
        NewViewPlace::Edge(ViewSide::Right) => Some(views.len()),
        NewViewPlace::Beside { side, beside } => {
            let anchor = views.iter().position(|view| view.id == *beside)?;
            Some(anchor + usize::from(*side == ViewSide::Right))
        }
    }
}

/// The tab views once the split after one of them is dragged to `ratio` of the
/// room from that view on. The two beside the split share what they had, and
/// the others keep theirs. The same views where nothing changes.
pub fn resize_views(views: &[TabView], split_id: &str, ratio: f64) -> Vec<TabView> {
    let mut resized = views.to_vec();
    let Some(index) = views
        .iter()
        .position(|view| view_split_id(&view.id) == split_id)
    else {
        return resized;
    };
    if index + 1 >= views.len() {
        return resized;
    }
    let room: f64 = views[index..].iter().map(|view| view.share).sum();
    let both = views[index].share + views[index + 1].share;
    let share = MIN_SHARE.max((both - MIN_SHARE).min(ratio * room));
    if (share - views[index].share).abs() < 1e-9 {
        return resized;
    }
    resized[index].share = share;
    resized[index + 1].share = both - share;
    resized
}

/// The same tab views, each with an even share of the width.
pub fn even_views(views: &[TabView]) -> Vec<TabView> {
    let share = 1.0 / views.len().max(1) as f64;
    if views.iter().all(|view| (view.share - share).abs() < 1e-9) {
        return views.to_vec();
    }
    views
        .iter()
        .map(|view| TabView {
            share,
            ..view.clone()
        })
        .collect()
}

// The canvas

/// What a tab view shows: its stage, with each slot filled by the pane of its tab.
pub fn view_root(view: &TabView) -> PaneNode {
    compose_groups(&view.groups, &view.stage)
}

/// What the tab views show, side by side from left to right. `None` without tab views.
fn frame_of(views: &[TabView]) -> Option<PaneNode> {
    let (last, before) = views.split_last()?;
    let mut node = view_root(last);
    let mut width = last.share;
    for view in before.iter().rev() {
        let whole = width + view.share;
        node = PaneNode::split(
            view_split_id(&view.id),
            SplitDirection::Horizontal,
            view.share / whole,
            view_root(view),
            node,
        );
        width = whole;
    }
    Some(node)
}

/// The canvas of a window with tab views. `None` without tab views.
pub fn view_canvas(views: &[TabView]) -> Option<PaneNode> {
    frame_of(views)
}

/// The canvas as it would be with the split between two tab views dragged to `ratio`.
pub fn resized_canvas(views: &[TabView], split_id: &str, ratio: f64) -> Option<PaneNode> {
    frame_of(&resize_views(views, split_id, ratio))
}

/// The labels of every tab of the window: each tab view names its own tabs and
/// layouts, and the numbers run on from one tab view to the next.
pub fn view_labels(
    views: &[TabView],
    tabs: &[TerminalTab],
    headers: bool,
) -> IndexMap<String, TabLabel> {
    let mut labels = IndexMap::new();
    let mut tabs_before = 0;
    let mut layouts_before = 0;
    for view in views {
        let ordered = tabs_in_strip(&view.groups, tabs, headers);
        // The tabs of one layout go on sharing one tile, which is how they are told to belong
        // together.
        for (id, mut label) in tab_labels(&ordered, &view.layouts, Some(&view.stage)) {
            label.number += tabs_before;
            if let Some(tile) = label.tile.as_mut() {
                tile.index += layouts_before;
            }
            labels.insert(id, label);
        }
        tabs_before += ordered.len();
        layouts_before += view.layouts.len();
    }
    labels
}

// Changes

/// What a tab view shows once tabs left it: a neighbour in its split, else the tab's neighbour
/// in its row.
fn heir_of(
    view: &TabView,
    tabs: &[TerminalTab],
    headers: bool,
    gone: &HashSet<String>,
) -> Option<String> {
    let front = &view.front;
    if !gone.contains(front) {
        return Some(front.clone());
    }
    if !view.stage.is_pane()
        && find_pane(&view.stage, front).is_some()
        && let Some((_, focus)) = collapse_pane(&view.stage, front)
        && !gone.contains(&focus.id)
    {
        return Some(focus.id);
    }
    let strip = tabs_in_strip(&view.groups, tabs, headers);
    let index = strip.iter().position(|tab| tab.id == *front);
    let after = index.map_or(0, |index| index + 1);
    strip[after..]
        .iter()
        .find(|tab| !gone.contains(&tab.id))
        .or_else(|| {
            strip[..index.unwrap_or(0)]
                .iter()
                .rev()
                .find(|tab| !gone.contains(&tab.id))
        })
        .map(|tab| tab.id.clone())
}

/// Where what opened goes: the tab view in focus, unless another is named, or a new one is
/// asked for at a place.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Home {
    #[default]
    Focused,
    View(String),
    Place(NewViewPlace),
}

/// What a change to the tab list asks of the tab views.
#[derive(Clone, Debug, Default)]
pub struct TabListOptions {
    pub previous: Option<Vec<TabGroup>>,
    pub split: Option<SplitRequest>,
    pub home: Home,
    /// False where a pane that fills its tab view gives way to what opened.
    pub keep_zoom: Option<bool>,
}

/// The tab views after the tab list changed. Each goes on with its own tabs.
/// What opened joins the one in focus, and has the first tab view of a window
/// to itself. A view whose last tab closed is gone, and the focus it had goes
/// to a view beside it. `active_id` is the tab asked to be in front.
pub fn views_after_tabs(
    state: ViewsState<'_>,
    tabs: &[TerminalTab],
    active_id: Option<&str>,
    options: TabListOptions,
    ids: &IdGen,
) -> ViewsChange {
    let asked_view: Option<&str> = match &options.home {
        Home::Focused => Some(state.view_id),
        Home::View(id) => Some(id),
        Home::Place(_) => None,
    };
    let place: Option<&NewViewPlace> = match &options.home {
        Home::Place(place)
            if can_add_tab_view(state.tab_views) && place_in(state.tab_views, place).is_some() =>
        {
            Some(place)
        }
        _ => None,
    };
    let focused = state
        .tab_views
        .iter()
        .find(|view| view.id == state.view_id)
        .or(state.tab_views.first());
    let home: Option<&TabView> = if place.is_some() {
        None
    } else {
        asked_view
            .and_then(|asked| state.tab_views.iter().find(|view| view.id == asked))
            .or(focused)
    };
    let home_id = home.map(|view| view.id.as_str());
    let open: HashSet<&str> = tabs.iter().map(|tab| tab.id.as_str()).collect();
    let gone: HashSet<String> = state
        .tabs
        .iter()
        .filter(|tab| !open.contains(tab.id.as_str()))
        .map(|tab| tab.id.clone())
        .collect();
    let before: HashMap<&str, &TerminalTab> = state
        .tabs
        .iter()
        .map(|tab| (tab.id.as_str(), tab))
        .collect();
    let owner: HashMap<&str, &str> = state
        .tab_views
        .iter()
        .flat_map(|view| {
            view.groups
                .iter()
                .map(move |group| (group.key.as_str(), view.id.as_str()))
        })
        .collect();
    let mut placed: HashMap<String, TerminalTab> = HashMap::new();
    let mut settled = |canvas: StripCanvas| -> Strip {
        for tab in &canvas.tabs {
            placed.insert(tab.id.clone(), tab.clone());
        }
        Strip::of(canvas)
    };
    // A pane that fills its tab view follows what the view shows. One that fills another goes
    // on doing so.
    let zoomed_home = home.is_some_and(|home| {
        state
            .zoomed_pane_id
            .is_some_and(|zoomed| group_of(&home.groups, zoomed).is_some())
    });
    let mut zoomed_pane_id = state.zoomed_pane_id.map(str::to_owned);
    let mut views: Vec<TabView> = Vec::new();
    for view in state.tab_views {
        let is_home = home_id == Some(view.id.as_str());
        let mine: Vec<TerminalTab> = tabs
            .iter()
            .filter(|tab| owner.get(tab.id.as_str()).copied().or(home_id) == Some(view.id.as_str()))
            .cloned()
            .collect();
        if mine.is_empty() {
            continue;
        }
        let front = if is_home && mine.iter().any(|tab| Some(tab.id.as_str()) == active_id) {
            active_id.map(str::to_owned)
        } else {
            heir_of(view, state.tabs, state.group_headers, &gone)
        };
        let as_was = mine.len() == view.groups.len()
            && mine.iter().all(|tab| {
                before
                    .get(tab.id.as_str())
                    .is_some_and(|old| old.profile == tab.profile)
            });
        let previous = if is_home {
            options.previous.as_deref()
        } else {
            None
        };
        let split = if is_home { options.split.clone() } else { None };
        if as_was
            && front.as_deref() == Some(view.front.as_str())
            && previous.is_none()
            && split.is_none()
        {
            views.push(view.clone());
            continue;
        }
        let canvas = group_canvas(
            mine,
            front.as_deref(),
            GroupOptions {
                previous: Some(previous.unwrap_or(&view.groups)),
                layouts: Some(&view.layouts),
                split,
                zoomed: is_home && zoomed_home && options.keep_zoom != Some(false),
                ..GroupOptions::default()
            },
            ids,
        );
        if is_home && zoomed_home {
            zoomed_pane_id = canvas.zoomed_pane_id.clone();
        }
        views.push(settled(canvas).view(view.id.clone(), view.share));
    }
    let mut view_id: Option<String> = home_id
        .filter(|home| views.iter().any(|view| view.id == *home))
        .map(str::to_owned);
    // No pane of what opens in a tab view of its own may be one that another tab view has.
    let taken: HashSet<&str> = views
        .iter()
        .flat_map(|view| view.groups.iter().map(|group| group.root.id.as_str()))
        .collect();
    let fresh: Vec<TerminalTab> = if home.is_some() {
        Vec::new()
    } else {
        tabs.iter()
            .filter(|tab| !owner.contains_key(tab.id.as_str()))
            .map(|tab| {
                if taken.contains(tab.pane_id.as_str()) {
                    TerminalTab {
                        pane_id: ids.next("view-pane"),
                        ..tab.clone()
                    }
                } else {
                    tab.clone()
                }
            })
            .collect()
    };
    if !fresh.is_empty() {
        // What opened has a tab view of its own: the first of the window, or one more at the
        // place asked for.
        let strip = settled(group_canvas(
            fresh,
            active_id,
            GroupOptions {
                previous: options.previous.as_deref(),
                split: options.split.clone(),
                ..GroupOptions::default()
            },
            ids,
        ));
        let index = place
            .and_then(|place| place_in(state.tab_views, place))
            .map_or(0, |index| index.min(views.len()));
        let (all, arrived) = with_view(views, strip, index, ids);
        views = all;
        view_id = Some(arrived.id);
    }
    let view_id = view_id.unwrap_or_else(|| {
        // The tab view that had the focus closed with its last tab.
        let at = state
            .tab_views
            .iter()
            .position(|view| view.id == state.view_id)
            .unwrap_or(0);
        let wanted = active_id.and_then(|id| owner.get(id).copied());
        views
            .iter()
            .find(|view| Some(view.id.as_str()) == wanted)
            .or_else(|| {
                state.tab_views[..at]
                    .iter()
                    .rev()
                    .find_map(|view| views.iter().find(|other| other.id == view.id))
            })
            .or(views.first())
            .map(|view| view.id.clone())
            .unwrap_or_default()
    });
    ViewsChange {
        tab_views: fit_shares(views),
        view_id,
        // Every tab keeps its place in the list.
        tabs: tabs
            .iter()
            .map(|tab| placed.remove(&tab.id).unwrap_or_else(|| tab.clone()))
            .collect(),
        zoomed_pane_id: Some(zoomed_pane_id),
    }
}

/// Where a tab goes when it changes hands: to another tab view, or to one of its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HandTo {
    View(String),
    Place(NewViewPlace),
}

/// The place in a row of tabs a tab is put at.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StripPlace {
    pub target: Option<String>,
    pub edge: Option<Edge>,
}

/// The window once a tab changed hands: to another tab view, or to one of its
/// own. The view it leaves goes on with a neighbour of the tab, and is gone
/// with its last one: a tab alone in its view takes the view along instead.
/// Quietly, the tab only joins the row it goes to, and the focus stays where
/// it is. `None` where the tab has no such place to go.
pub fn hand_over(
    state: ViewsState<'_>,
    id: &str,
    to: &HandTo,
    at: Option<&StripPlace>,
    quiet: bool,
    ids: &IdGen,
) -> Option<ViewsChange> {
    let from = view_of_tab(state.tab_views, id)?;
    let group = from.groups.iter().find(|item| item.key == id)?;
    let tab = state.tabs.iter().find(|item| item.id == id)?;
    let target = match to {
        HandTo::View(view_id) => {
            let target = state.tab_views.iter().find(|view| view.id == *view_id)?;
            if target.id == from.id {
                return None;
            }
            Some(target)
        }
        HandTo::Place(_) => None,
    };
    let mut placed: HashMap<String, TerminalTab> = HashMap::new();
    let mut settled = |canvas: StripCanvas| -> Strip {
        for item in &canvas.tabs {
            placed.insert(item.id.clone(), item.clone());
        }
        Strip::of(canvas)
    };
    // The view it leaves shows a neighbour of the tab, where the tab was in front.
    let rest: Vec<TerminalTab> = tabs_of_view(from, state.tabs)
        .into_iter()
        .filter(|item| item.id != id)
        .collect();
    let gone: HashSet<String> = HashSet::from([id.to_owned()]);
    let front = heir_of(from, state.tabs, state.group_headers, &gone);
    let left: Option<TabView> = (!rest.is_empty()).then(|| {
        settled(group_canvas(
            rest,
            front.as_deref(),
            GroupOptions {
                previous: Some(&from.groups),
                layouts: Some(&from.layouts),
                ..GroupOptions::default()
            },
            ids,
        ))
        .view(from.id.clone(), from.share)
    });
    let others: Vec<TabView> = state
        .tab_views
        .iter()
        .filter_map(|view| {
            if view.id == from.id {
                left.clone()
            } else {
                Some(view.clone())
            }
        })
        .collect();
    let views: Vec<TabView>;
    let arrived_id: String;
    match (target, to) {
        (Some(target), _) => {
            let mut joining = tabs_of_view(target, state.tabs);
            joining.push(tab.clone());
            let mut previous = target.groups.clone();
            previous.push(group.clone());
            let canvas = group_canvas(
                joining,
                Some(if quiet { target.front.as_str() } else { id }),
                GroupOptions {
                    previous: Some(&previous),
                    layouts: Some(&target.layouts),
                    ..GroupOptions::default()
                },
                ids,
            );
            let anchor = at
                .and_then(|at| at.target.as_deref())
                .filter(|target| !target.is_empty())
                .and_then(|target| canvas.tabs.iter().find(|item| item.id == target))
                .cloned();
            let moved = canvas.tabs.iter().find(|item| item.id == id).cloned();
            let listed = canvas.tabs.clone();
            let mut strip = settled(canvas);
            if let (Some(anchor), Some(moved)) = (anchor, moved)
                && anchor.id != moved.id
            {
                strip.groups = reorder_strip(
                    &strip.groups,
                    &listed,
                    state.group_headers,
                    &moved,
                    &anchor,
                    at.and_then(|at| at.edge).unwrap_or(Edge::After),
                );
            }
            let arrived = strip.view(target.id.clone(), target.share);
            arrived_id = arrived.id.clone();
            views = others
                .into_iter()
                .map(|view| {
                    if view.id == arrived.id {
                        arrived.clone()
                    } else {
                        view
                    }
                })
                .collect();
        }
        (None, HandTo::Place(place)) => {
            let index = place_in(&others, place)?;
            if left.is_some() {
                if state.tab_views.len() >= MAX_TAB_VIEWS {
                    return None;
                }
                let strip = Strip {
                    groups: vec![group.clone()],
                    layouts: Vec::new(),
                    stage: slot(group),
                    front: id.to_owned(),
                };
                let (all, arrived) = with_view(others, strip, index, ids);
                views = all;
                arrived_id = arrived.id;
            } else {
                // Alone in its tab view, the tab takes the view along.
                if state
                    .tab_views
                    .get(index)
                    .is_some_and(|view| view.id == from.id)
                {
                    return None;
                }
                let mut all = others;
                all.insert(index.min(all.len()), from.clone());
                views = all;
                arrived_id = from.id.clone();
            }
        }
        (None, HandTo::View(_)) => return None,
    }
    let fitted = fit_shares(views);
    let view_id = if quiet && fitted.iter().any(|view| view.id == state.view_id) {
        state.view_id.to_owned()
    } else {
        arrived_id
    };
    Some(ViewsChange {
        tab_views: fitted,
        view_id,
        tabs: state
            .tabs
            .iter()
            .map(|item| placed.remove(&item.id).unwrap_or_else(|| item.clone()))
            .collect(),
        zoomed_pane_id: None,
    })
}

// Workspaces

/// The one strip a workspace saves for the tab views of a window: every tab
/// and layout of theirs, row after row, and for each tab its place in that
/// order and whether it is on screen.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkspaceStrip {
    pub groups: Vec<TabGroup>,
    pub layouts: Vec<PaneNode>,
    pub group_focus: Vec<GroupFocus>,
}

pub fn workspace_strip(views: &[TabView], tabs: &[TerminalTab]) -> WorkspaceStrip {
    let groups: Vec<TabGroup> = views
        .iter()
        .flat_map(|view| view.groups.iter().cloned())
        .collect();
    // A tab is in view where its own tab view shows it.
    let shown: HashSet<&str> = views
        .iter()
        .flat_map(|view| {
            panes_in_order(&view.stage)
                .into_iter()
                .map(|leaf| leaf.id.as_str())
        })
        .collect();
    let group_focus = workspace_group_focus(&groups, None, Some(tabs))
        .into_iter()
        .map(|item| GroupFocus {
            visible: Some(shown.contains(item.tab_id.as_str())),
            ..item
        })
        .collect();
    WorkspaceStrip {
        layouts: views
            .iter()
            .flat_map(|view| view.layouts.iter().cloned())
            .collect(),
        groups,
        group_focus,
    }
}

/// What a workspace keeps of the tab views: the tabs of each, its share of the
/// width and the tab it had in front. Nothing for one tab view, which is the
/// whole strip. `kept` are the tabs the workspace saves.
pub fn workspace_tab_views(views: &[TabView], kept: &HashSet<String>) -> Option<Vec<SavedTabView>> {
    let saved: Vec<SavedTabView> = views
        .iter()
        .map(|view| SavedTabView {
            tab_ids: view
                .groups
                .iter()
                .map(|group| group.key.clone())
                .filter(|id| kept.contains(id))
                .collect(),
            share: view.share,
            front: kept.contains(&view.front).then(|| view.front.clone()),
        })
        .filter(|view| !view.tab_ids.is_empty())
        .collect();
    (saved.len() > 1).then_some(saved)
}

/// The tab views of a window whose strip was worked out anew, as when a
/// workspace opens: the ones the workspace was saved with, each with its own
/// tabs, layouts and what it showed, else one for all the tabs. None for a
/// window without tabs.
pub fn views_of_canvas(
    canvas: &StripCanvas,
    layout: Option<&WorkspaceLayout>,
    ids: &IdGen,
) -> Vec<TabView> {
    if canvas.groups.is_empty() {
        return Vec::new();
    }
    let whole = vec![Strip::of(canvas.clone()).view(ids.next("view"), 1.0)];
    let saved: &[SavedTabView] = layout
        .and_then(|layout| layout.tab_views.as_deref())
        .unwrap_or(&[]);
    let saved = &saved[..saved.len().min(MAX_TAB_VIEWS)];
    if saved.len() < 2 {
        return whole;
    }
    let open: HashSet<&str> = canvas
        .groups
        .iter()
        .map(|group| group.key.as_str())
        .collect();
    let mut owner: HashMap<&str, usize> = HashMap::new();
    for (index, view) in saved.iter().enumerate() {
        for id in &view.tab_ids {
            if open.contains(id.as_str()) && !owner.contains_key(id.as_str()) {
                owner.insert(id.as_str(), index);
            }
        }
    }
    // The tabs of one layout stay together, in the tab view of the first of them.
    for split in &canvas.layouts {
        let members: Vec<&str> = panes_in_order(split)
            .into_iter()
            .map(|leaf| leaf.id.as_str())
            .collect();
        let home = members
            .iter()
            .find_map(|id| owner.get(id).copied())
            .unwrap_or(0);
        for id in members {
            owner.insert(id, home);
        }
    }
    let visible: HashSet<&str> = layout
        .and_then(|layout| layout.group_focus.as_deref())
        .unwrap_or(&[])
        .iter()
        .filter(|item| item.visible == Some(true))
        .map(|item| item.tab_id.as_str())
        .collect();
    let views: Vec<TabView> = saved
        .iter()
        .enumerate()
        .filter_map(|(index, view)| {
            // A tab no tab view names joins the first.
            let groups: Vec<TabGroup> = canvas
                .groups
                .iter()
                .filter(|group| owner.get(group.key.as_str()).copied().unwrap_or(0) == index)
                .cloned()
                .collect();
            let layouts: Vec<PaneNode> = canvas
                .layouts
                .iter()
                .filter(|split| owner.get(first_pane(split).id.as_str()).copied() == Some(index))
                .cloned()
                .collect();
            let front = groups
                .iter()
                .find(|group| Some(&group.key) == view.front.as_ref())
                .or_else(|| {
                    groups
                        .iter()
                        .find(|group| visible.contains(group.key.as_str()))
                })
                .or(groups.first())?
                .clone();
            Some(TabView {
                id: ids.next("view"),
                share: view.share,
                stage: layout_of(&layouts, &front.key)
                    .cloned()
                    .unwrap_or_else(|| slot(&front)),
                front: front.key,
                groups,
                layouts,
            })
        })
        .collect();
    if views.len() < 2 {
        whole
    } else {
        fit_shares(views)
    }
}
