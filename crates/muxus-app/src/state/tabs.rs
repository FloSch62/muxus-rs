//! Tabs and panes of one window (port of `client/src/state/tabs.ts` and
//! `client/src/state/tab-session-actions.ts`).
//!
//! The zustand store is [`TabsState`]: its fields are the store's state and the methods here
//! the store's actions, with the same names in snake_case. A window has independent strips
//! (`groups` is `None`: every pane has a strip of its own, and hidden tabs stay in `tabs`
//! while panes only point at the one they show) or the one shared strip (every tab has a pane
//! of its own, and the window is made of its tab views).

use std::collections::HashSet;

use super::tab_canvas::{
    arrange_canvas, build_session_set_tree, clear_visible_output, has_split, initial_pane,
    insert_split, new_tab_pane, panes_of_views, part_of, replace_pane_tabs, strip_window,
    tabs_in_order_of, terminal_is_visible, window_of,
};
use super::tab_groups::{
    GroupLayout, GroupOptions, SplitRequest, TabGroup, arrange_panes, edge_split, edit_layouts,
    gather_tabs, group_canvas, group_key, group_of, keep_panes, kept_environment, layout_of,
    preview_split, reorder_strip, slot, tabs_in_strip, to_slots,
};
use super::tab_views::{
    HandTo, Home, NewViewPlace, StripPlace, TabListOptions, TabView, TabViewPlace, ViewsState,
    even_views, hand_over, resize_views, view_of_pane, view_of_tab, views_after_tabs,
    views_of_canvas,
};
use super::workspace_layout::{
    Branch, PaneDirection, PaneLeaf, PaneNode, PersistableContent, RestoreWorkspaceOptions,
    SplitDirection, WorkspaceLayout, collapse_pane, equalize_splits, find_pane, first_pane,
    is_view_split, neighbor_pane_id, panes_in_order, parent_split, remove_pane, restore_workspace,
    set_active_tab, update_pane, update_split_ratio,
};
use crate::model::{ProfileKind, SessionProfile};

pub use super::tab_canvas::{
    can_hide_pane, can_place_tab_beside, closable_tab_ids_to_right, insert_into_pane, is_on_screen,
    split_tab_ids, tab_layout, tab_view_of, tabs_in_order, window_tabs,
};
pub use super::tab_state::{
    DisconnectReason, Edge, EditorPosition, IdGen, LoginSequenceProgress, NewPane, Patch,
    ReattachMode, ReconnectOptions, SessionSetEntry, SessionSetLayout, SftpPlace, TabArrangement,
    TabPatch, TabStatus, TabsState, TerminalTab, WslHome,
};
pub use super::workspace_layout::{PaneTool, Tiling, ViewKind};

/// Keyboard resize step, as a fraction of the split's own extent.
pub const PANE_RESIZE_STEP: f64 = 0.04;

/// A tab still waiting for the user to choose a session.
pub fn is_empty_tab(tab: &TerminalTab) -> bool {
    tab.is_empty()
}

/// Session tabs that dial a transport: everything but local shells.
pub fn is_remote_session_tab(tab: &TerminalTab) -> bool {
    tab.profile
        .as_ref()
        .is_some_and(|profile| profile.kind() != ProfileKind::Local)
}

/// Connected terminal sessions, the tabs mirrored input can reach. Remote
/// desktops and management sessions are connected too, but have no terminal
/// to type into.
pub fn is_multi_exec_target(tab: &TerminalTab) -> bool {
    tab.tool.is_none()
        && tab.status == TabStatus::Connected
        && tab
            .profile
            .as_ref()
            .is_some_and(SessionProfile::is_terminal)
}

/// Whether the tab's session lost its connection or never had one.
pub fn tab_lost_connection(tabs: &[TerminalTab], tab_id: &str) -> bool {
    tabs.iter()
        .find(|tab| tab.id == tab_id)
        .and_then(|tab| tab.disconnect_reason)
        .is_some_and(|reason| reason != DisconnectReason::Completed)
}

/// Serial consoles own the device exclusively, so a second session on the same
/// port would only fail; everything else can be dialed again
/// (`canReopen` in `client/src/pane-actions.ts`).
pub fn can_reopen(profile: &SessionProfile) -> bool {
    profile.kind() != ProfileKind::Serial
}

/// Swap two leaves without changing the enclosing split ratios.
fn swap_leaves(node: &PaneNode, a: &PaneLeaf, b: &PaneLeaf) -> PaneNode {
    match node {
        PaneNode::Pane(pane) if pane.id == a.id => PaneNode::Pane(b.clone()),
        PaneNode::Pane(pane) if pane.id == b.id => PaneNode::Pane(a.clone()),
        PaneNode::Pane(_) => node.clone(),
        PaneNode::Split(split) => PaneNode::split(
            split.id.clone(),
            split.direction,
            split.ratio,
            swap_leaves(&split.children[0], a, b),
            swap_leaves(&split.children[1], a, b),
        ),
    }
}

/// The files open beside a session once `path` opens and comes to the front
/// (`openEditorTab` in `client/src/editor-tabs.ts`). With `preview`, it takes the tab of the
/// file that was only being looked at, where there is one.
fn open_editor_tab(tab: &mut TerminalTab, path: &str, preview: bool) {
    if tab.editor_paths.iter().any(|candidate| candidate == path) {
        if !preview && tab.preview_editor_path.as_deref() == Some(path) {
            tab.preview_editor_path = None;
        }
    } else {
        let replaced = if preview {
            tab.preview_editor_path
                .as_ref()
                .and_then(|looked_at| tab.editor_paths.iter().position(|open| open == looked_at))
        } else {
            None
        };
        match replaced {
            Some(index) => {
                tab.editor_paths[index] = path.to_owned();
                tab.preview_editor_path = Some(path.to_owned());
            }
            None => {
                tab.editor_paths.push(path.to_owned());
                if preview {
                    tab.preview_editor_path = Some(path.to_owned());
                }
            }
        }
    }
    tab.active_editor_path = Some(path.to_owned());
}

/// How [`TabsState::show_stage`] puts a stage on screen.
#[derive(Clone, Copy, Default)]
struct Show<'a> {
    /// Keeps one pane filling the view.
    zoom: bool,
    /// What the view had on screen before, where the stage was made from it.
    previous: Option<&'a PaneNode>,
    /// Leaves the focus where it is.
    quiet: bool,
    /// The stage was built anew, so it is none of the view's layouts even where it looks like
    /// one.
    fresh: bool,
}

impl TabsState {
    /// An empty window: one pane with a generated id and no tabs.
    pub fn new(ids: IdGen) -> Self {
        let pane_id = ids.next("pane");
        TabsState::with_pane(pane_id, ids)
    }

    /// An empty window whose single pane has a known id.
    pub fn with_pane(pane_id: impl Into<String>, ids: IdGen) -> Self {
        let pane_id = pane_id.into();
        TabsState {
            groups: None,
            group_headers: false,
            layouts: Vec::new(),
            stage: None,
            tab_views: Vec::new(),
            view_id: String::new(),
            tabs: Vec::new(),
            unread_output_ids: HashSet::new(),
            root: PaneNode::pane(pane_id.clone(), None),
            active_pane_id: pane_id,
            active_id: None,
            zoomed_pane_id: None,
            tiling: None,
            restore_count: 0,
            recent_ids: Vec::new(),
            ids,
        }
    }

    pub fn tab(&self, id: &str) -> Option<&TerminalTab> {
        self.tabs.iter().find(|tab| tab.id == id)
    }

    pub fn active_tab(&self) -> Option<&TerminalTab> {
        self.active_id.as_deref().and_then(|id| self.tab(id))
    }

    /// The tabs of one pane, in strip order.
    pub fn pane_tabs(&self, pane_id: &str) -> Vec<&TerminalTab> {
        self.tabs
            .iter()
            .filter(|tab| tab.pane_id == pane_id)
            .collect()
    }

    /// Whether the window has the one shared strip, rather than a strip on every pane.
    pub fn is_grouped(&self) -> bool {
        self.groups.is_some()
    }

    /// The tabs that were in front, the one in front now first (`recentTabIds`).
    pub fn recent_tab_ids(&self) -> &[String] {
        &self.recent_ids
    }

    fn tab_mut(&mut self, id: &str) -> Option<&mut TerminalTab> {
        self.tabs.iter_mut().find(|tab| tab.id == id)
    }

    fn views_state(&self) -> ViewsState<'_> {
        ViewsState {
            tabs: &self.tabs,
            tab_views: &self.tab_views,
            view_id: &self.view_id,
            group_headers: self.group_headers,
            zoomed_pane_id: self.zoomed_pane_id.as_deref(),
        }
    }

    /// Take a change as it is.
    fn commit(&mut self, patch: Patch) {
        let front = self.active_id.clone();
        let open = self.tabs.len();
        macro_rules! take {
            ($($field:ident),*) => {
                $(if let Some(value) = patch.$field {
                    self.$field = value;
                })*
            };
        }
        take!(
            groups,
            group_headers,
            layouts,
            stage,
            tab_views,
            view_id,
            tabs,
            unread_output_ids,
            root,
            active_pane_id,
            active_id,
            zoomed_pane_id,
            tiling,
            restore_count
        );
        if self.active_id != front || self.tabs.len() != open {
            let mut recent: Vec<String> = Vec::new();
            for id in self.active_id.iter().chain(&self.recent_ids) {
                if !recent.contains(id) && self.tabs.iter().any(|tab| tab.id == *id) {
                    recent.push(id.clone());
                }
            }
            self.recent_ids = recent;
        }
    }

    /// Take a change the way the store does (`set`). The one shared strip is made of the tab
    /// views. Existing open/close/attach operations update the tab list: the tab views follow
    /// it in the same commit, and the canvas and what is in focus follow the tab views, so
    /// nothing ever sees dangling pane ids.
    fn apply(&mut self, mut patch: Patch) {
        // Independent strips have no tab views.
        if patch.groups == Some(None) {
            patch.tab_views = Some(Vec::new());
            patch.view_id = Some(String::new());
            return self.commit(patch);
        }
        if self.groups.is_none() && patch.tab_views.is_none() {
            return self.commit(patch);
        }
        if patch.tab_views.is_none()
            && let Some(tabs) = &patch.tabs
            && (tabs.len() != self.tabs.len()
                || tabs.iter().zip(&self.tabs).any(|(tab, before)| {
                    tab.id != before.id
                        || (tab.profile != before.profile && group_key(tab) != group_key(before))
                }))
        {
            let active_id = match &patch.active_id {
                Some(active_id) => active_id.clone(),
                None => self.active_id.clone(),
            };
            let change = views_after_tabs(
                self.views_state(),
                tabs,
                active_id.as_deref(),
                TabListOptions::default(),
                &self.ids,
            );
            patch = Patch {
                tiling: Some(None),
                ..Patch::from(change).over(patch)
            };
        }
        let window = window_of(self, patch);
        self.commit(window);
    }

    /// The tab view of a tab, or the one in focus where none is named.
    fn view_for(&self, id: Option<&str>) -> Option<TabView> {
        id.filter(|id| !id.is_empty())
            .and_then(|id| view_of_tab(&self.tab_views, id))
            .or_else(|| self.tab_views.iter().find(|view| view.id == self.view_id))
            .cloned()
    }

    /// The pane that fills a tab view, if one does.
    fn zoom_in(&self, view: &TabView) -> Option<String> {
        self.zoomed_pane_id
            .clone()
            .filter(|zoomed| group_of(&view.groups, zoomed).is_some())
    }

    /// Leave a tab view as an action made it, with the focus in it unless that is
    /// to stay where it is. `zoom` is the pane that fills the view from then on:
    /// `Some(None)` for none, and `None` where what fills it goes on doing so.
    fn commit_view(&mut self, next: TabView, zoom: Option<Option<String>>, focus: bool) {
        // A pane that fills another tab view goes on doing so.
        let zoomed_pane_id = zoom.map(|zoom| {
            zoom.or_else(|| {
                if self.zoom_in(&next).is_some() {
                    None
                } else {
                    self.zoomed_pane_id.clone()
                }
            })
        });
        let view_id = focus.then(|| next.id.clone());
        let tab_views = self
            .tab_views
            .iter()
            .map(|view| {
                if view.id == next.id {
                    next.clone()
                } else {
                    view.clone()
                }
            })
            .collect();
        self.apply(Patch {
            tab_views: Some(tab_views),
            view_id,
            zoomed_pane_id,
            ..Patch::default()
        });
    }

    /// The tab view an action shows a tab in: that of the tab it is put beside,
    /// else the one in focus. A tab of another tab view joins its row first.
    fn host_for(&mut self, id: &str, beside: Option<&str>) -> Option<TabView> {
        let host = match beside.filter(|beside| !beside.is_empty()) {
            Some(beside) => view_of_tab(&self.tab_views, beside).cloned(),
            None => self.view_for(None),
        }?;
        if view_of_tab(&self.tab_views, id).is_some_and(|own| own.id == host.id) {
            return Some(host);
        }
        let joined = hand_over(
            self.views_state(),
            id,
            &HandTo::View(host.id.clone()),
            None,
            true,
            &self.ids,
        )?;
        self.apply(joined.into());
        self.tab_views
            .iter()
            .find(|view| view.id == host.id)
            .cloned()
    }

    /// Put a stage on screen in a tab view, with one of its tabs in focus.
    fn show_stage(&mut self, view: &TabView, stage: PaneNode, id: &str, show: Show<'_>) {
        let Some(tab) = self.tab(id) else { return };
        if find_pane(&stage, id).is_none() {
            return;
        }
        let pane_id = tab.pane_id.clone();
        let previous = show.previous;
        let mut groups = view.groups.clone();
        let selecting = (!show.fresh && view.layouts.contains(&stage))
            || (stage.is_pane() && previous.is_none() && layout_of(&view.layouts, id).is_none());
        let layouts = if selecting {
            view.layouts.clone()
        } else {
            edit_layouts(&view.layouts, &stage, previous, &self.ids)
        };
        if !selecting && !self.group_headers {
            for layout in &layouts {
                if view.layouts.contains(layout) {
                    continue;
                }
                let members = panes_in_order(layout);
                let unmoved =
                    layout_of(&view.layouts, &first_pane(layout).id).is_some_and(|before| {
                        let old = panes_in_order(before);
                        old.len() == members.len()
                            && old.iter().zip(&members).all(|(was, is)| was.id == is.id)
                    });
                if unmoved {
                    continue;
                }
                let moving = (*layout == stage
                    && previous.is_some_and(|previous| find_pane(previous, id).is_none()))
                .then_some(id);
                groups = gather_tabs(&groups, layout, moving);
            }
        }
        let zoom = (show.zoom && !stage.is_pane()).then_some(pane_id);
        self.commit_view(
            TabView {
                groups,
                layouts,
                stage,
                front: id.to_owned(),
                ..view.clone()
            },
            Some(zoom),
            !show.quiet,
        );
    }

    /// Change what a tab view has on screen. The focus stays where it is.
    fn change_stage(&mut self, view: &TabView, change: impl FnOnce(&PaneNode) -> PaneNode) {
        let stage = change(&view.stage);
        self.show_stage(
            view,
            stage,
            &view.front,
            Show {
                previous: Some(&view.stage),
                quiet: true,
                ..Show::default()
            },
        );
    }

    /// While the window tiles, lay its tabs out again once one opens or closes.
    fn retile(&mut self) {
        let Some(tiling) = self.tiling else { return };
        // A zoom stays while the grid does, if it still shows the focused pane.
        let zoomed_pane_id = self
            .zoomed_pane_id
            .clone()
            .filter(|zoomed| *zoomed != self.active_pane_id);
        if let Some(arranged) = arrange_canvas(self, zoomed_pane_id.as_deref(), tiling.into()) {
            self.apply(arranged);
        }
    }

    pub fn toggle_group_headers(&mut self) {
        self.group_headers = !self.group_headers;
    }

    /// Put the focus in a tab view, on the tab that had it there.
    pub fn focus_tab_view(&mut self, view_id: &str) {
        if view_id != self.view_id && self.tab_views.iter().any(|view| view.id == view_id) {
            self.apply(Patch {
                view_id: Some(view_id.to_owned()),
                ..Patch::default()
            });
        }
    }

    /// Give a tab a tab view of its own: at an edge of the window, or on a side
    /// of the tab view `beside`, its own by default. A tab alone in its tab view
    /// takes the view there instead.
    pub fn move_tab_to_new_view(&mut self, id: &str, place: &TabViewPlace) -> bool {
        let Some(own) = view_of_tab(&self.tab_views, id) else {
            return false;
        };
        let place = match place {
            TabViewPlace::Edge(side) => NewViewPlace::Edge(*side),
            TabViewPlace::Beside { side, beside } => NewViewPlace::Beside {
                side: *side,
                beside: beside.clone().unwrap_or_else(|| own.id.clone()),
            },
        };
        let moved = hand_over(
            self.views_state(),
            id,
            &HandTo::Place(place),
            None,
            false,
            &self.ids,
        );
        match moved {
            Some(moved) => {
                self.apply(moved.into());
                true
            }
            None => false,
        }
    }

    /// Move a tab to the row of another tab view, to a place in it, and show it there.
    pub fn move_tab_to_view(&mut self, id: &str, view_id: &str, at: Option<&StripPlace>) -> bool {
        let Some(own) = view_of_tab(&self.tab_views, id) else {
            return false;
        };
        if own.id == view_id {
            // In its own row it only changes places.
            if let Some(at) = at
                && let Some(target) = at.target.as_deref().filter(|target| !target.is_empty())
                && target != id
            {
                self.reorder_tab(id, target, at.edge.unwrap_or(Edge::After));
            }
            self.activate(id);
            return true;
        }
        let moved = hand_over(
            self.views_state(),
            id,
            &HandTo::View(view_id.to_owned()),
            at,
            false,
            &self.ids,
        );
        match moved {
            Some(moved) => {
                self.apply(moved.into());
                true
            }
            None => false,
        }
    }

    /// Bring a tab into view on a side of the tab `source`, the one in focus by default.
    pub fn show_beside(
        &mut self,
        id: &str,
        direction: PaneDirection,
        source: Option<&str>,
        previous_stage: Option<&PaneNode>,
    ) {
        let Some(host) = self.host_for(id, source) else {
            return;
        };
        let source = source.filter(|source| !source.is_empty());
        let origin = host
            .groups
            .iter()
            .find(|group| group.key == source.unwrap_or(&host.front));
        let target = host.groups.iter().find(|group| group.key == id);
        let (Some(origin), Some(target)) = (origin, target) else {
            return;
        };
        if origin.key == target.key {
            return;
        }
        let base = previous_stage
            .or(layout_of(&host.layouts, &origin.key))
            .cloned()
            .unwrap_or_else(|| slot(origin));
        let others = remove_pane(&base, id).unwrap_or_else(|| slot(origin));
        let stage = preview_split(&others, &origin.key, direction, slot(target), &self.ids);
        self.show_stage(
            &host,
            stage,
            id,
            Show {
                previous: Some(&base),
                ..Show::default()
            },
        );
    }

    /// Show a tab along a whole side of the window, beside everything else on
    /// screen. `previous_stage` is what was on screen before the tab opened, for one that
    /// has just taken a pane's place.
    pub fn show_at_edge(
        &mut self,
        id: &str,
        direction: PaneDirection,
        previous_stage: Option<&PaneNode>,
    ) {
        let Some(host) = self.host_for(id, None) else {
            return;
        };
        let Some(target) = host.groups.iter().find(|group| group.key == id) else {
            return;
        };
        let base = previous_stage.unwrap_or(&host.stage).clone();
        let kept: HashSet<String> = host
            .groups
            .iter()
            .map(|group| group.key.clone())
            .filter(|key| key != id)
            .collect();
        let stage = match keep_panes(&base, &kept, &self.ids) {
            Some(others) => edge_split(&others, direction, slot(target), &self.ids),
            None => slot(target),
        };
        self.show_stage(
            &host,
            stage,
            id,
            Show {
                previous: Some(&base),
                ..Show::default()
            },
        );
    }

    /// Show a tab where another one is on screen. Out of sight, it takes that
    /// place and the other goes out of sight. On screen itself, the two trade places.
    pub fn show_in_place(&mut self, id: &str, place_of: &str) {
        let Some(host) = self.host_for(id, Some(place_of)) else {
            return;
        };
        let target = host.groups.iter().find(|group| group.key == id);
        let Some(stage) = layout_of(&host.layouts, place_of) else {
            self.activate(id);
            return;
        };
        let place = find_pane(stage, place_of);
        let (Some(target), Some(place)) = (target, place) else {
            return;
        };
        if id == place_of {
            return;
        }
        if let Some(own) = find_pane(stage, id) {
            let swapped = swap_leaves(stage, own, place);
            self.show_stage(
                &host,
                swapped,
                id,
                Show {
                    previous: Some(stage),
                    ..Show::default()
                },
            );
            return;
        }
        // A pane that fills its tab view keeps doing so when what it shows is replaced.
        let zoom = self.zoomed_pane_id.is_some()
            && self.zoomed_pane_id.as_deref() == self.tab(place_of).map(|tab| tab.pane_id.as_str());
        let replaced = update_pane(stage, place_of, |_| slot(target));
        self.show_stage(
            &host,
            replaced,
            id,
            Show {
                zoom,
                previous: Some(stage),
                ..Show::default()
            },
        );
    }

    /// Leave the panes of these tabs on screen, arranged as they are. Everything else stays
    /// open as tabs.
    pub fn show_alone(&mut self, ids: &[&str]) {
        let Some(view) = self.view_for(ids.first().copied()) else {
            return;
        };
        let open: Vec<&str> = ids
            .iter()
            .copied()
            .filter(|id| view.groups.iter().any(|group| group.key == *id))
            .collect();
        let Some(first) = open.first() else { return };
        // Those in view keep their arrangement. Out of sight, the first of them takes the view.
        let kept: HashSet<String> = open.iter().map(|id| (*id).to_owned()).collect();
        let next = match keep_panes(&view.stage, &kept, &self.ids) {
            Some(next) => next,
            None => match view.groups.iter().find(|group| group.key == *first) {
                Some(group) => slot(group),
                None => return,
            },
        };
        let front = if find_pane(&next, &view.front).is_some() {
            view.front.clone()
        } else {
            first_pane(&next).id.clone()
        };
        self.show_stage(&view, next, &front, Show::default());
    }

    /// Take the panes of these tabs off the screen and keep the tabs. False when nothing would
    /// remain in view.
    pub fn hide_panes(&mut self, ids: &[&str]) -> bool {
        let Some(view) = self.view_for(ids.first().copied()) else {
            return false;
        };
        let stage = &view.stage;
        let front = &view.front;
        let leaving: HashSet<&str> = ids
            .iter()
            .copied()
            .filter(|id| find_pane(stage, id).is_some())
            .collect();
        let staying: HashSet<String> = panes_in_order(stage)
            .into_iter()
            .map(|pane| pane.id.clone())
            .filter(|id| !leaving.contains(id.as_str()))
            .collect();
        let rest = keep_panes(stage, &staying, &self.ids);
        let Some(rest) = rest.filter(|_| !leaving.is_empty()) else {
            return false;
        };
        // The focus stays where it is, or goes to the pane that takes the room.
        let heir = if leaving.contains(front.as_str()) {
            collapse_pane(stage, front).map(|(_, focus)| focus.id)
        } else {
            Some(front.clone())
        };
        let front = heir
            .filter(|heir| find_pane(&rest, heir).is_some())
            .unwrap_or_else(|| first_pane(&rest).id.clone());
        self.show_stage(
            &view,
            rest,
            &front,
            Show {
                previous: Some(stage),
                ..Show::default()
            },
        );
        true
    }

    /// Untile a tab, leaving the rest of the selected layout in view.
    pub fn separate_tab(&mut self, id: &str) {
        if self.hide_panes(&[id]) {
            return;
        }
        let Some(view) = view_of_tab(&self.tab_views, id).cloned() else {
            return;
        };
        let Some(group) = view.groups.iter().find(|item| item.key == id) else {
            return;
        };
        if layout_of(&view.layouts, id).is_some() {
            let layouts = edit_layouts(&view.layouts, &slot(group), None, &self.ids);
            self.commit_view(
                TabView {
                    layouts,
                    ..view.clone()
                },
                None,
                true,
            );
        }
    }

    /// The one shared strip, or a strip on every pane.
    pub fn set_grouped(&mut self, on: bool) {
        if on == self.groups.is_some() {
            return;
        }
        let patch = if on {
            let canvas = group_canvas(
                self.tabs.clone(),
                self.active_id.as_deref(),
                GroupOptions {
                    initial_root: Some(&self.root),
                    ..GroupOptions::default()
                },
                &self.ids,
            );
            strip_window(canvas, None, &self.ids)
        } else {
            // Each pane on screen gets a strip of its own, with the other tabs of its tab view.
            panes_of_views(
                &self.root,
                &self.tabs,
                &self.tab_views,
                &self.active_pane_id,
                self.zoomed_pane_id.as_deref(),
                &self.ids,
            )
        };
        self.apply(patch);
    }

    /// Lay the panes on screen out again.
    pub fn layout_panes(&mut self, mode: GroupLayout) {
        if let Some(view) = self.view_for(None) {
            let stage = arrange_panes(&view.stage, &view.front, mode, &self.ids);
            self.show_stage(
                &view,
                stage,
                &view.front,
                Show {
                    previous: Some(&view.stage),
                    ..Show::default()
                },
            );
        }
    }

    /// Open a multi-terminal window in its own split.
    pub fn show_together(&mut self, root: &PaneNode) {
        let ids: Vec<Option<&str>> = panes_in_order(root)
            .into_iter()
            .map(|leaf| leaf.active_tab_id.as_deref().filter(|id| !id.is_empty()))
            .collect();
        let Some(view) = self.view_for(ids.first().copied().flatten()) else {
            return;
        };
        let Some(ids) = ids.into_iter().collect::<Option<Vec<&str>>>() else {
            return;
        };
        if ids
            .iter()
            .any(|id| !view.groups.iter().any(|group| group.key == *id))
        {
            return;
        }
        let Some(first) = ids.first() else { return };
        let front = if ids.contains(&view.front.as_str()) {
            view.front.clone()
        } else {
            (*first).to_owned()
        };
        self.show_stage(
            &view,
            to_slots(root),
            &front,
            Show {
                fresh: true,
                ..Show::default()
            },
        );
    }

    /// Place a newly resumed session, keeping its split intact.
    pub fn fill_pane(
        &mut self,
        id: &str,
        place_of: &str,
        direction: Option<PaneDirection>,
        edge: bool,
    ) {
        let Some(host) = self.host_for(id, Some(place_of)) else {
            return;
        };
        let target = host.groups.iter().find(|group| group.key == place_of);
        let opened = host.groups.iter().find(|group| group.key == id);
        let (Some(target), Some(opened)) = (target, opened) else {
            return;
        };
        if target.key == opened.key {
            return;
        }
        let destination = layout_of(&host.layouts, place_of)
            .cloned()
            .unwrap_or_else(|| slot(target));
        let source = layout_of(&host.layouts, id)
            .cloned()
            .unwrap_or_else(|| slot(opened));
        if source == destination {
            return self.show_in_place(id, place_of);
        }
        let next = match direction {
            None => update_pane(&destination, place_of, |_| source),
            Some(direction) if edge => edge_split(&destination, direction, source, &self.ids),
            Some(direction) => preview_split(&destination, place_of, direction, source, &self.ids),
        };
        self.show_stage(
            &host,
            next,
            id,
            Show {
                previous: Some(&destination),
                ..Show::default()
            },
        );
    }

    /// Trade the places of two panes on screen. From another tab view, a pane takes the place
    /// of the one it is put on.
    pub fn swap_panes(&mut self, first: &str, second: &str) -> bool {
        let from = view_of_pane(&self.tab_views, first).cloned();
        let to = view_of_pane(&self.tab_views, second).cloned();
        let (Some(from), Some(to)) = (from, to) else {
            return false;
        };
        if first == second {
            return false;
        }
        let (Some(one), Some(other)) =
            (group_of(&from.groups, first), group_of(&to.groups, second))
        else {
            return false;
        };
        if from.id != to.id {
            let (one, other) = (one.key.clone(), other.key.clone());
            self.show_in_place(&one, &other);
            return self.active_id.as_deref() == Some(one.as_str());
        }
        let (Some(a), Some(b)) = (
            find_pane(&from.stage, &one.key),
            find_pane(&from.stage, &other.key),
        ) else {
            return false;
        };
        let swapped = swap_leaves(&from.stage, a, b);
        self.show_stage(
            &from,
            swapped,
            &from.front,
            Show {
                previous: Some(&from.stage),
                ..Show::default()
            },
        );
        true
    }

    /// Show a tab. In view, its pane takes the focus. Out of sight, it takes the
    /// place of the pane in focus. The arrangement stays as it is either way.
    pub fn activate(&mut self, id: &str) {
        if self.groups.is_some() {
            let Some(view) = view_of_tab(&self.tab_views, id).cloned() else {
                return;
            };
            let Some(group) = view.groups.iter().find(|item| item.key == id) else {
                return;
            };
            let stage = layout_of(&view.layouts, id)
                .cloned()
                .unwrap_or_else(|| slot(group));
            let zoom = stage == view.stage && self.zoom_in(&view).is_some();
            self.show_stage(
                &view,
                stage,
                id,
                Show {
                    zoom,
                    ..Show::default()
                },
            );
            return;
        }
        let Some(tab) = self.tab(id) else { return };
        let pane_id = tab.pane_id.clone();
        let root = set_active_tab(&self.root, &pane_id, Some(id.to_owned()));
        let zoomed_pane_id = self
            .zoomed_pane_id
            .clone()
            .filter(|zoomed| *zoomed == pane_id);
        let mut unread = self.unread_output_ids.clone();
        clear_visible_output(&mut unread, &self.tabs, &root, zoomed_pane_id.as_deref());
        self.apply(Patch {
            unread_output_ids: Some(unread),
            root: Some(root),
            active_pane_id: Some(pane_id),
            active_id: Some(Some(id.to_owned())),
            zoomed_pane_id: Some(zoomed_pane_id),
            ..Patch::default()
        });
    }

    pub fn focus_pane(&mut self, pane_id: &str) {
        if self.groups.is_some() {
            let tab = self.tabs.iter().find(|item| item.pane_id == pane_id);
            if let Some(tab) = tab
                && Some(tab.id.as_str()) != self.active_id.as_deref()
            {
                let id = tab.id.clone();
                self.activate(&id);
            }
            return;
        }
        let Some(pane) = find_pane(&self.root, pane_id) else {
            return;
        };
        let active_id = pane.active_tab_id.clone();
        let zoomed_pane_id = self
            .zoomed_pane_id
            .clone()
            .filter(|zoomed| zoomed == pane_id);
        let mut unread = self.unread_output_ids.clone();
        clear_visible_output(
            &mut unread,
            &self.tabs,
            &self.root,
            zoomed_pane_id.as_deref(),
        );
        self.apply(Patch {
            unread_output_ids: Some(unread),
            active_pane_id: Some(pane_id.to_owned()),
            active_id: Some(active_id),
            zoomed_pane_id: Some(zoomed_pane_id),
            ..Patch::default()
        });
    }

    pub fn cycle(&mut self, backwards: bool) {
        let step: i64 = if backwards { -1 } else { 1 };
        if self.groups.is_some() {
            let ordered = tabs_in_order_of(
                &self.root,
                &self.tabs,
                self.groups.as_deref(),
                self.group_headers,
            );
            if ordered.is_empty() {
                return;
            }
            let index = ordered
                .iter()
                .position(|tab| Some(tab.id.as_str()) == self.active_id.as_deref())
                .map_or(-1, |index| index as i64);
            let count = ordered.len() as i64;
            let next = ordered[(index + step + count).rem_euclid(count) as usize]
                .id
                .clone();
            self.activate(&next);
            return;
        }
        let pane_tabs = self.pane_tabs(&self.active_pane_id);
        if pane_tabs.len() < 2 {
            return;
        }
        let index = pane_tabs
            .iter()
            .position(|tab| Some(tab.id.as_str()) == self.active_id.as_deref())
            .map_or(-1, |index| index as i64);
        let count = pane_tabs.len() as i64;
        let active_id = pane_tabs[(index + step + count).rem_euclid(count) as usize]
            .id
            .clone();
        let mut unread = self.unread_output_ids.clone();
        unread.remove(&active_id);
        let root = set_active_tab(&self.root, &self.active_pane_id, Some(active_id.clone()));
        self.apply(Patch {
            unread_output_ids: Some(unread),
            active_id: Some(Some(active_id)),
            root: Some(root),
            ..Patch::default()
        });
    }

    /// Activate the nth tab across the whole window in pane/strip order.
    pub fn activate_tab_index(&mut self, index: usize) -> bool {
        let Some(target) = window_tabs(self).get(index).map(|tab| tab.id.clone()) else {
            return false;
        };
        if Some(target.as_str()) != self.active_id.as_deref() {
            self.activate(&target);
        }
        true
    }

    /// Reorder the active tab inside its own pane, or in the one shared strip.
    pub fn move_tab_within_pane(&mut self, offset: isize) -> bool {
        let edge = if offset < 0 {
            Edge::Before
        } else {
            Edge::After
        };
        if let Some(groups) = &self.groups {
            let Some(active) = self.active_tab() else {
                return false;
            };
            let ordered = tabs_in_strip(groups, &self.tabs, self.group_headers);
            let position = ordered
                .iter()
                .position(|tab| tab.id == active.id)
                .map_or(-1, |index| index as isize);
            let Some(next) = usize::try_from(position + offset)
                .ok()
                .and_then(|index| ordered.get(index))
            else {
                return false;
            };
            let (id, next) = (active.id.clone(), next.id.clone());
            return self.reorder_tab(&id, &next, edge);
        }
        let pane_tabs = self.pane_tabs(&self.active_pane_id);
        let Some(position) = pane_tabs
            .iter()
            .position(|tab| Some(tab.id.as_str()) == self.active_id.as_deref())
        else {
            return false;
        };
        let Some(swap_with) = usize::try_from(position as isize + offset)
            .ok()
            .and_then(|index| pane_tabs.get(index))
        else {
            return false;
        };
        if swap_with.pinned != pane_tabs[position].pinned {
            return false;
        }
        let (id, target) = (pane_tabs[position].id.clone(), swap_with.id.clone());
        self.reorder_tab(&id, &target, edge)
    }

    /// Place one tab before or after another tab in the same pane and pin group. With the one
    /// shared strip, in the strip: onto a tab of another row, a tab changes rows.
    pub fn reorder_tab(&mut self, id: &str, target_id: &str, edge: Edge) -> bool {
        let (Some(tab), Some(target)) = (self.tab(id), self.tab(target_id)) else {
            return false;
        };
        if tab.id == target.id {
            return false;
        }
        if self.groups.is_some() {
            let own = view_of_tab(&self.tab_views, id);
            let onto = view_of_tab(&self.tab_views, target_id);
            let (Some(own), Some(onto)) = (own, onto) else {
                return false;
            };
            // Onto a tab of another row, a tab changes rows and stands at that place.
            if onto.id != own.id {
                let view_id = onto.id.clone();
                let at = StripPlace {
                    target: Some(target_id.to_owned()),
                    edge: Some(edge),
                };
                return self.move_tab_to_view(id, &view_id, Some(&at));
            }
            let groups = reorder_strip(
                &own.groups,
                &self.tabs,
                self.group_headers,
                tab,
                target,
                edge,
            );
            if groups == own.groups {
                return false;
            }
            let next = TabView {
                groups,
                ..own.clone()
            };
            self.commit_view(next, None, false);
            return true;
        }
        if tab.pane_id != target.pane_id || tab.pinned != target.pinned {
            return false;
        }
        let pane_id = target.pane_id.clone();
        self.move_tab_to_pane(id, &pane_id, Some(target_id), edge)
    }

    /// Move a tab to an exact position in another split pane.
    pub fn move_tab_to_pane(
        &mut self,
        id: &str,
        pane_id: &str,
        target_id: Option<&str>,
        edge: Edge,
    ) -> bool {
        let Some(tab) = self.tab(id).cloned() else {
            return false;
        };
        if find_pane(&self.root, pane_id).is_none() || target_id == Some(id) {
            return false;
        }
        if self.groups.is_some() {
            return self.swap_panes(&tab.pane_id, pane_id);
        }
        let target_id = target_id.filter(|target| !target.is_empty());
        if let Some(target_id) = target_id
            && !self
                .tabs
                .iter()
                .any(|candidate| candidate.id == target_id && candidate.pane_id == pane_id)
        {
            return false;
        }
        let source_id = tab.pane_id.clone();
        let source_index = self
            .tabs
            .iter()
            .filter(|candidate| candidate.pane_id == source_id)
            .position(|candidate| candidate.id == id);
        let others: Vec<TerminalTab> = self
            .tabs
            .iter()
            .filter(|candidate| candidate.id != id)
            .cloned()
            .collect();
        let tabs = insert_into_pane(&others, &tab, pane_id, target_id, edge);
        if self.tabs.len() == tabs.len()
            && self
                .tabs
                .iter()
                .zip(&tabs)
                .all(|(before, after)| before.id == after.id && before.pane_id == after.pane_id)
        {
            return false;
        }
        if source_id == pane_id {
            self.apply(Patch {
                tabs: Some(tabs),
                ..Patch::default()
            });
            return true;
        }

        let remaining: Vec<&TerminalTab> = tabs
            .iter()
            .filter(|candidate| candidate.pane_id == source_id)
            .collect();
        let previous_source_active =
            find_pane(&self.root, &source_id).and_then(|pane| pane.active_tab_id.clone());
        let source_active_id = if previous_source_active.as_deref() == Some(id) {
            remaining
                .len()
                .checked_sub(1)
                .map(|last| remaining[source_index.unwrap_or(0).min(last)].id.clone())
        } else {
            previous_source_active
        };
        let mut root = set_active_tab(&self.root, &source_id, source_active_id);
        root = set_active_tab(&root, pane_id, Some(id.to_owned()));
        let mut zoomed_pane_id = self.zoomed_pane_id.clone();
        if remaining.is_empty()
            && let Some((collapsed, _)) = collapse_pane(&root, &source_id)
        {
            root = collapsed;
            if zoomed_pane_id.as_deref() == Some(source_id.as_str()) {
                zoomed_pane_id = None;
            }
        }
        let zoomed_pane_id = zoomed_pane_id.filter(|zoomed| zoomed == pane_id);
        let mut unread = self.unread_output_ids.clone();
        clear_visible_output(&mut unread, &tabs, &root, zoomed_pane_id.as_deref());
        self.apply(Patch {
            tabs: Some(tabs),
            root: Some(root),
            unread_output_ids: Some(unread),
            active_pane_id: Some(pane_id.to_owned()),
            active_id: Some(Some(id.to_owned())),
            zoomed_pane_id: Some(zoomed_pane_id),
            tiling: Some(None),
            ..Patch::default()
        });
        true
    }

    /// Pin or unpin a tab and move it to the corresponding strip boundary.
    pub fn set_pinned(&mut self, id: &str, pinned: bool) -> bool {
        let Some(tab) = self.tab(id).filter(|tab| tab.pinned != pinned).cloned() else {
            return false;
        };
        let mut reordered: Vec<TerminalTab> = self
            .tabs
            .iter()
            .filter(|candidate| candidate.pane_id == tab.pane_id && candidate.id != id)
            .cloned()
            .collect();
        let index = reordered
            .iter()
            .position(|candidate| !candidate.pinned)
            .unwrap_or(reordered.len());
        let pane_id = tab.pane_id.clone();
        reordered.insert(index, TerminalTab { pinned, ..tab });
        let tabs = replace_pane_tabs(&self.tabs, &pane_id, reordered);
        self.apply(Patch {
            tabs: Some(tabs),
            ..Patch::default()
        });
        true
    }

    /// Split a pane, returning the id of the pane that was added. Independent strips only.
    pub fn split(&mut self, pane_id: &str, direction: PaneDirection) -> Option<String> {
        if self.groups.is_some() {
            return None;
        }
        find_pane(&self.root, pane_id)?;
        let (root, pane) = insert_split(&self.root, pane_id, direction, &self.ids);
        let mut unread = self.unread_output_ids.clone();
        clear_visible_output(&mut unread, &self.tabs, &root, None);
        self.apply(Patch {
            root: Some(root),
            unread_output_ids: Some(unread),
            active_pane_id: Some(pane.id.clone()),
            active_id: Some(None),
            zoomed_pane_id: Some(None),
            tiling: Some(None),
            ..Patch::default()
        });
        Some(pane.id)
    }

    /// Split the focused pane (`splitActivePane` in `client/src/session-actions.ts`, for a
    /// window with independent strips). The new pane starts a second session of the focused
    /// tab when `inherit_session` is set and its profile can be opened twice; otherwise it
    /// stays empty.
    pub fn split_active_pane(&mut self, direction: PaneDirection, inherit_session: bool) -> bool {
        let source = self.active_tab().cloned();
        let pane_id = self.active_pane_id.clone();
        if self.split(&pane_id, direction).is_none() {
            return false;
        }
        if inherit_session
            && let Some(source) = source
            && let Some(profile) = source.profile.filter(can_reopen)
        {
            let id = self.open(profile, source.title);
            if let Some(color) = source.color {
                self.update(
                    &id,
                    TabPatch {
                        color: Some(Some(color)),
                        ..TabPatch::default()
                    },
                );
            }
        }
        true
    }

    /// Open a second session of a tab beside it (`duplicateTab` in
    /// `client/src/session-actions.ts`).
    pub fn duplicate_tab(&mut self, tab_id: &str) -> bool {
        let Some(tab) = self.tab(tab_id).cloned() else {
            return false;
        };
        let Some(profile) = tab.profile else {
            return false;
        };
        let id = self.open(profile, tab.title);
        if let Some(color) = tab.color {
            self.update(
                &id,
                TabPatch {
                    color: Some(Some(color)),
                    ..TabPatch::default()
                },
            );
        }
        true
    }

    /// Close a pane and every tab in it; the last pane of the canvas stays.
    pub fn close_pane(&mut self, pane_id: &str) {
        let Some((root, focus)) = collapse_pane(&part_of(self, pane_id), pane_id) else {
            return;
        };
        let focused = self.active_pane_id == pane_id;
        let zoomed_pane_id = self
            .zoomed_pane_id
            .clone()
            .filter(|zoomed| zoomed != pane_id);
        let mut unread = self.unread_output_ids.clone();
        for tab in self.tabs.iter().filter(|tab| tab.pane_id == pane_id) {
            unread.remove(&tab.id);
        }
        let tabs: Vec<TerminalTab> = self
            .tabs
            .iter()
            .filter(|tab| tab.pane_id != pane_id)
            .cloned()
            .collect();
        clear_visible_output(&mut unread, &tabs, &root, zoomed_pane_id.as_deref());
        self.apply(Patch {
            tabs: Some(tabs),
            root: Some(root),
            unread_output_ids: Some(unread),
            zoomed_pane_id: Some(zoomed_pane_id),
            active_pane_id: focused.then(|| focus.id.clone()),
            active_id: focused.then(|| focus.active_tab_id.clone()),
            ..Patch::default()
        });
        self.retile();
    }

    /// Focus the pane that borders the active one in a direction.
    pub fn focus_pane_direction(&mut self, direction: PaneDirection) -> bool {
        let Some(target) = neighbor_pane_id(&self.root, &self.active_pane_id, direction) else {
            return false;
        };
        self.focus_pane(&target);
        true
    }

    /// Focus the next/previous pane in reading order.
    pub fn cycle_pane(&mut self, backwards: bool) -> bool {
        let panes = panes_in_order(&self.root);
        if panes.len() < 2 {
            return false;
        }
        let index = panes
            .iter()
            .position(|pane| pane.id == self.active_pane_id)
            .map_or(-1, |index| index as i64);
        let count = panes.len() as i64;
        let step: i64 = if backwards { -1 } else { 1 };
        let next = panes[(index + step + count).rem_euclid(count) as usize]
            .id
            .clone();
        self.focus_pane(&next);
        true
    }

    /// Move the active tab to the bordering pane, splitting off a new one when there is none.
    pub fn move_tab_to_direction(&mut self, direction: PaneDirection) -> bool {
        let Some(tab) = self.active_tab() else {
            return false;
        };
        let id = tab.id.clone();
        let source_id = tab.pane_id.clone();
        let source_tabs = self.pane_tabs(&source_id).len();
        let neighbor = neighbor_pane_id(&self.root, &source_id, direction);
        // Past the edge of its own tab view, a tab joins the row of the next one.
        let next = neighbor
            .as_deref()
            .and_then(|neighbor| view_of_pane(&self.tab_views, neighbor))
            .filter(|next| next.id != self.view_id)
            .map(|next| next.id.clone());
        if let Some(next) = next {
            return self.move_tab_to_view(&id, &next, None);
        }
        // Splitting off the only tab of a pane would just move the pane around.
        if neighbor.is_none() && source_tabs < 2 {
            return false;
        }
        match neighbor.or_else(|| self.split(&source_id, direction)) {
            Some(target) => self.move_tab_to_pane(&id, &target, None, Edge::After),
            None => false,
        }
    }

    /// Split a specific tab into a newly created neighbouring pane.
    pub fn move_tab_to_new_pane(&mut self, id: &str, direction: PaneDirection) -> bool {
        let Some(tab) = self.tab(id) else {
            return false;
        };
        let pane_id = tab.pane_id.clone();
        // Splitting away the only tab would leave an empty source pane and merely
        // relocate the session, rather than turning a tabbed pair into two panes.
        if self.pane_tabs(&pane_id).len() < 2 {
            return false;
        }
        match self.split(&pane_id, direction) {
            Some(target) => self.move_tab_to_pane(id, &target, None, Edge::After),
            None => false,
        }
    }

    /// Show a tab on a side of a pane that is on screen. With one strip its own
    /// pane comes there. With independent strips it moves into a new pane split
    /// off there.
    pub fn place_tab_beside(&mut self, id: &str, pane_id: &str, direction: PaneDirection) -> bool {
        if self.tab(id).is_none() || !can_place_tab_beside(self, id, pane_id) {
            return false;
        }
        if self.groups.is_none() {
            return match self.split(pane_id, direction) {
                Some(created) => self.move_tab_to_pane(id, &created, None, Edge::After),
                None => false,
            };
        }
        let Some(beside) = self
            .tabs
            .iter()
            .find(|candidate| candidate.pane_id == pane_id)
            .map(|beside| beside.id.clone())
            .filter(|beside| is_on_screen(&self.tab_views, beside))
        else {
            return false;
        };
        self.show_beside(id, direction, Some(&beside), None);
        self.active_id.as_deref() == Some(id)
    }

    /// Fill the canvas with one pane (tmux-style zoom), or restore the layout. `None` zooms the
    /// focused pane. With the one shared strip a pane fills its own tab view: the others stay
    /// beside it.
    pub fn toggle_zoom(&mut self, pane_id: Option<&str>) -> bool {
        let target = pane_id.unwrap_or(&self.active_pane_id).to_owned();
        if self.groups.is_some() {
            let Some(view) = view_of_pane(&self.tab_views, &target) else {
                return false;
            };
            let Some(group) = group_of(&view.groups, &target) else {
                return false;
            };
            if view.stage.is_pane() || find_pane(&view.stage, &group.key).is_none() {
                return false;
            }
            let next = TabView {
                front: group.key.clone(),
                ..view.clone()
            };
            let zoom = (self.zoomed_pane_id.as_deref() != Some(target.as_str())).then_some(target);
            self.commit_view(next, Some(zoom), true);
            return true;
        }
        if self.root.is_pane() && self.zoomed_pane_id.is_none() {
            return false;
        }
        let Some(pane) = find_pane(&self.root, &target) else {
            return false;
        };
        let active_id = pane.active_tab_id.clone();
        let zoomed_pane_id =
            (self.zoomed_pane_id.as_deref() != Some(target.as_str())).then(|| target.clone());
        let mut unread = self.unread_output_ids.clone();
        clear_visible_output(
            &mut unread,
            &self.tabs,
            &self.root,
            zoomed_pane_id.as_deref(),
        );
        self.apply(Patch {
            unread_output_ids: Some(unread),
            zoomed_pane_id: Some(zoomed_pane_id),
            active_pane_id: Some(target),
            active_id: Some(active_id),
            ..Patch::default()
        });
        true
    }

    pub fn resize_split(&mut self, split_id: &str, ratio: f64) {
        if self.groups.is_some() {
            if is_view_split(split_id) {
                // The tab views on either side of the split share what it gives them, as the
                // panes of a split do.
                let resized = resize_views(&self.tab_views, split_id, ratio);
                if resized != self.tab_views {
                    self.apply(Patch {
                        tab_views: Some(resized),
                        ..Patch::default()
                    });
                }
                return;
            }
            // A split is resized in the tab view it belongs to, which leaves the focus where it
            // is.
            let owner = self
                .tab_views
                .iter()
                .find(|view| has_split(&view.stage, split_id))
                .cloned();
            if let Some(owner) = owner {
                self.change_stage(&owner, |node| update_split_ratio(node, split_id, ratio));
            }
            return;
        }
        let root = update_split_ratio(&self.root, split_id, ratio);
        if root != self.root {
            self.apply(Patch {
                root: Some(root),
                tiling: Some(None),
                ..Patch::default()
            });
        }
    }

    /// Grow or shrink the focused pane inside its nearest split.
    pub fn resize_active_pane(&mut self, delta: f64) -> bool {
        let Some((split, branch)) = parent_split(&self.root, &self.active_pane_id) else {
            return false;
        };
        let ratio = split.ratio
            + if branch == Branch::First {
                delta
            } else {
                -delta
            };
        let split_id = split.id.clone();
        let root = update_split_ratio(&self.root, &split_id, ratio);
        if root != self.root {
            if self.groups.is_some() {
                self.resize_split(&split_id, ratio);
            } else {
                self.apply(Patch {
                    root: Some(root),
                    tiling: Some(None),
                    ..Patch::default()
                });
            }
        }
        true
    }

    /// Give every pane an equal share of the canvas.
    pub fn equalize_panes(&mut self) -> bool {
        if self.root.is_pane() {
            return false;
        }
        if self.groups.is_some() {
            if let Some(view) = self.view_for(None) {
                self.change_stage(&view, equalize_splits);
            }
            // The tab views share the window evenly too.
            let even = even_views(&self.tab_views);
            if even != self.tab_views {
                self.apply(Patch {
                    tab_views: Some(even),
                    ..Patch::default()
                });
            }
        } else {
            self.apply(Patch {
                root: Some(equalize_splits(&self.root)),
                tiling: Some(None),
                ..Patch::default()
            });
        }
        true
    }

    /// Tile the open tabs in tab order and keep them tiled, or gather them in one pane.
    pub fn arrange_tabs(&mut self, layout: TabArrangement) -> bool {
        if self.groups.is_some() {
            let view = self.view_for(None);
            match layout {
                TabArrangement::Columns => self.layout_panes(GroupLayout::Columns),
                TabArrangement::Rows => self.layout_panes(GroupLayout::Rows),
                TabArrangement::Tabs => {
                    let Some(view) = view.filter(|view| !view.stage.is_pane()) else {
                        return false;
                    };
                    let Some(front) = view.groups.iter().find(|group| group.key == view.front)
                    else {
                        return false;
                    };
                    self.show_stage(
                        &view,
                        slot(front),
                        &view.front,
                        Show {
                            previous: Some(&view.stage),
                            ..Show::default()
                        },
                    );
                }
            }
            return true;
        }
        let tiling = layout.tiling();
        let arranged = arrange_canvas(self, self.zoomed_pane_id.as_deref(), layout);
        if arranged.is_none() && self.tiling == tiling {
            return false;
        }
        self.apply(Patch {
            tiling: Some(tiling),
            ..arranged.unwrap_or_default()
        });
        true
    }

    /// Keep the layout as it is: new tabs join the focused pane again.
    pub fn stop_tiling(&mut self) {
        self.tiling = None;
    }

    // Sessions (`client/src/state/tab-session-actions.ts`)

    fn reconnect_closed(&mut self, options: ReconnectOptions, requested: Option<&[&str]>) {
        for tab in &mut self.tabs {
            if tab.profile.is_some()
                && tab.status == TabStatus::Closed
                && requested.is_none_or(|ids| ids.contains(&tab.id.as_str()))
            {
                tab.apply_reconnect(options.reattach, None, options.unattended);
            }
        }
    }

    /// One token per gesture. SSH tabs in the same gesture share a replacement transport.
    fn force_reconnect_tabs(&mut self, id: Option<&str>) {
        let fresh_transport = self.ids.next("fresh");
        for tab in &mut self.tabs {
            if id.is_none_or(|id| tab.id == id) && is_remote_session_tab(tab) {
                let ssh = tab
                    .profile
                    .as_ref()
                    .is_some_and(|profile| profile.kind() == ProfileKind::Ssh);
                tab.apply_reconnect(None, ssh.then(|| fresh_transport.clone()), false);
            }
        }
    }

    /// A view can occupy an untouched chooser. A new session always gets its own tab.
    fn open_tab(&mut self, mut tab: TerminalTab, place: Option<NewViewPlace>) -> String {
        let id = tab.id.clone();
        let pane = new_tab_pane(self).clone();
        tab.pane_id = pane.id.clone();
        let chooser = tab
            .view
            .and(pane.active_tab_id.as_deref())
            .and_then(|active| self.tab(active))
            .filter(|active| active.is_empty());
        let tabs: Vec<TerminalTab> = match chooser {
            Some(chooser) => self
                .tabs
                .iter()
                .map(|item| {
                    if item.id == chooser.id {
                        TerminalTab {
                            pinned: item.pinned,
                            ..tab.clone()
                        }
                    } else {
                        item.clone()
                    }
                })
                .collect(),
            None => self.tabs.iter().cloned().chain([tab]).collect(),
        };
        let patch = match place.filter(|_| self.groups.is_some()) {
            Some(place) => views_after_tabs(
                self.views_state(),
                &tabs,
                Some(&id),
                TabListOptions {
                    home: Home::Place(place),
                    ..TabListOptions::default()
                },
                &self.ids,
            )
            .into(),
            None => Patch {
                tabs: Some(tabs),
                root: Some(set_active_tab(&self.root, &pane.id, Some(id.clone()))),
                active_pane_id: Some(pane.id),
                active_id: Some(Some(id.clone())),
                ..Patch::default()
            },
        };
        self.apply(patch);
        self.retile();
        id
    }

    fn open_view_tab(&mut self, view: ViewKind) -> String {
        if let Some(existing) = self.tabs.iter().find(|tab| tab.view == Some(view)) {
            let id = existing.id.clone();
            self.activate(&id);
            return id;
        }
        let mut tab = TerminalTab::fresh(self.ids.next("tab"), "", view.title(), None);
        tab.view = Some(view);
        self.open_tab(tab, None)
    }

    /// Take in a tab that came from another window, and show it. With the one
    /// shared strip it joins the tab view in focus, unless another is named or a
    /// new one is asked for at a place.
    pub fn adopt_tab(&mut self, tabs: Vec<TerminalTab>, id: &str, home: Option<Home>) {
        let patch = match home.filter(|_| self.groups.is_some()) {
            Some(home) => Patch {
                tiling: Some(None),
                ..views_after_tabs(
                    self.views_state(),
                    &tabs,
                    Some(id),
                    TabListOptions {
                        home,
                        ..TabListOptions::default()
                    },
                    &self.ids,
                )
                .into()
            },
            None => Patch {
                tabs: Some(tabs),
                active_id: Some(Some(id.to_owned())),
                tiling: Some(None),
                ..Patch::default()
            },
        };
        self.apply(patch);
        self.activate(id);
    }

    /// Open a session in a pane: beside the tab `split` names, in place of the chooser or
    /// asking pane `replace_id`, or as a tab. `tool` is what the pane shows in place of a
    /// terminal.
    pub fn open_pane(
        &mut self,
        entry: SessionSetEntry,
        tool: Option<PaneTool>,
        split: Option<SplitRequest>,
        replace_id: Option<&str>,
    ) -> String {
        let id = self.ids.next("tab");
        let mut tab = TerminalTab::fresh(
            id.clone(),
            self.active_pane_id.clone(),
            entry.title,
            Some(entry.profile),
        );
        tab.color = entry.color;
        tab.tool = tool;
        let replaced = replace_id
            .and_then(|replace_id| self.tab(replace_id))
            .filter(|candidate| candidate.is_empty() || candidate.tool == Some(PaneTool::New))
            .cloned();
        let mut tabs: Vec<TerminalTab> = self
            .tabs
            .iter()
            .filter(|candidate| {
                replaced
                    .as_ref()
                    .is_none_or(|replaced| replaced.id != candidate.id)
            })
            .cloned()
            .collect();
        if self.groups.is_some() {
            tabs.push(tab);
            // It opens in the tab view of what it stands beside, or of what it replaces.
            let home =
                self.view_for(replace_id.or(split.as_ref().map(|split| split.source.as_str())));
            // The chooser may have been resized or dragged away from its original
            // neighbour. Fill its current slot, even when changing hosts or sessions.
            let in_place = replaced
                .as_ref()
                .filter(|replaced| !replaced.is_empty() || split.is_none());
            let previous: Option<Vec<TabGroup>> = in_place.and_then(|replaced| {
                home.as_ref().map(|home| {
                    home.groups
                        .iter()
                        .map(|group| {
                            if group.focused == replaced.id {
                                TabGroup {
                                    key: group.key.clone(),
                                    root: PaneLeaf {
                                        id: group.root.id.clone(),
                                        active_tab_id: Some(id.clone()),
                                    },
                                    focused: id.clone(),
                                }
                            } else {
                                group.clone()
                            }
                        })
                        .collect()
                })
            });
            // A pane added to a side is asked to be seen. Anything else leaves a pane that fills
            // its tab view as it is.
            let keep_zoom = in_place.is_some() || split.is_none();
            let change = views_after_tabs(
                self.views_state(),
                &tabs,
                Some(&id),
                TabListOptions {
                    home: home.map_or(Home::Focused, |home| Home::View(home.id)),
                    previous,
                    split: if in_place.is_some() { None } else { split },
                    keep_zoom: Some(keep_zoom),
                },
                &self.ids,
            );
            self.apply(change.into());
        } else {
            let active_pane_id = self.active_pane_id.clone();
            let pane_id = match &split {
                Some(split) => self.split(&active_pane_id, split.direction),
                None => Some(active_pane_id.clone()),
            };
            tab.pane_id = pane_id.unwrap_or(active_pane_id);
            tabs.push(tab);
            self.apply(Patch {
                tabs: Some(tabs),
                ..Patch::default()
            });
            self.activate(&id);
        }
        id
    }

    /// Add a pane beside `source` that asks what it should show. One shared strip only.
    pub fn open_new_pane(
        &mut self,
        entry: SessionSetEntry,
        source: &str,
        direction: PaneDirection,
    ) -> Option<String> {
        let from = self.tab(source)?;
        let home = view_of_tab(&self.tab_views, source)?.id.clone();
        let id = self.ids.next("tab");
        // It connects to nothing: it only keeps a place beside the tab it was added to.
        let mut tab = TerminalTab::fresh(
            id.clone(),
            self.active_pane_id.clone(),
            entry.title,
            Some(entry.profile),
        );
        tab.color = entry.color;
        tab.tool = Some(PaneTool::New);
        tab.status = TabStatus::Connected;
        tab.connect_on_mount = false;
        tab.new_pane = Some(NewPane {
            group: group_key(from),
            source: source.to_owned(),
            direction,
        });
        let tabs: Vec<TerminalTab> = self.tabs.iter().cloned().chain([tab]).collect();
        let change = views_after_tabs(
            self.views_state(),
            &tabs,
            Some(&id),
            TabListOptions {
                home: Home::View(home),
                split: Some(SplitRequest {
                    source: source.to_owned(),
                    direction,
                }),
                keep_zoom: Some(false),
                ..TabListOptions::default()
            },
            &self.ids,
        );
        self.apply(change.into());
        Some(id)
    }

    pub fn open(&mut self, profile: SessionProfile, title: impl Into<String>) -> String {
        let tab = TerminalTab::fresh(self.ids.next("tab"), "", title, Some(profile));
        self.open_tab(tab, None)
    }

    /// Open a "New tab" in the tab view in focus.
    pub fn open_empty(&mut self) -> String {
        self.open_empty_at(None)
    }

    /// Open a "New tab": in the tab view in focus, or in a new tab view at `place` if the
    /// window has room for one.
    pub fn open_empty_at(&mut self, place: Option<NewViewPlace>) -> String {
        let tab = TerminalTab::fresh(self.ids.next("tab"), "", "New tab", None);
        self.open_tab(tab, place)
    }

    /// Show the host monitor: the window's one monitor tab, opened if there is none.
    pub fn open_monitor(&mut self) -> String {
        self.open_view_tab(ViewKind::Monitor)
    }

    /// Open the hosts as a tab, or bring the one this window has to the front.
    pub fn open_hosts(&mut self) -> String {
        self.open_view_tab(ViewKind::Hosts)
    }

    pub fn replace_empty(
        &mut self,
        id: &str,
        profile: SessionProfile,
        title: impl Into<String>,
    ) -> bool {
        let Some(index) = self
            .tabs
            .iter()
            .position(|tab| tab.id == id && tab.is_empty())
        else {
            return false;
        };
        let mut tabs = self.tabs.clone();
        let tab = &mut tabs[index];
        tab.title = title.into();
        tab.auto_title = None;
        tab.program_title = None;
        tab.profile = Some(profile);
        tab.status = TabStatus::Connecting;
        tab.connect_on_mount = true;
        tab.conn_id = None;
        tab.reset_session();
        self.apply(Patch {
            tabs: Some(tabs),
            ..Patch::default()
        });
        true
    }

    pub fn close(&mut self, id: &str) {
        let Some(closing) = self.tab(id) else { return };
        let closing_pane = closing.pane_id.clone();
        let without: Vec<TerminalTab> = self
            .tabs
            .iter()
            .filter(|tab| tab.id != id)
            .cloned()
            .collect();
        let mut unread = self.unread_output_ids.clone();
        unread.remove(id);
        if let Some(groups) = &self.groups
            && self.active_id.as_deref() == Some(id)
            && self.stage.as_ref().is_some_and(PaneNode::is_pane)
        {
            // The only pane on screen: the next tab of the strip takes its place, as in a
            // browser.
            let strip = tabs_in_strip(groups, &self.tabs, self.group_headers);
            let index = strip.iter().position(|tab| tab.id == id);
            let next = match index {
                Some(index) => strip
                    .get(index + 1)
                    .or_else(|| index.checked_sub(1).and_then(|before| strip.get(before))),
                None => strip.first(),
            };
            if let Some(next) = next {
                let patch = Patch {
                    active_id: Some(Some(next.id.clone())),
                    tabs: Some(without),
                    unread_output_ids: Some(unread),
                    ..Patch::default()
                };
                self.apply(patch);
                self.retile();
                return;
            }
        }
        let pane_tabs = self.pane_tabs(&closing_pane);
        let index = pane_tabs.iter().position(|tab| tab.id == id).unwrap_or(0);
        let replacement = pane_tabs
            .get(index + 1)
            .or_else(|| {
                index
                    .checked_sub(1)
                    .and_then(|before| pane_tabs.get(before))
            })
            .map(|tab| tab.id.clone());
        // The last tab of a split pane takes the pane with it, the way closing
        // the last program in a tmux pane does.
        let collapsed = if replacement.is_none() {
            collapse_pane(&part_of(self, &closing_pane), &closing_pane)
        } else {
            None
        };
        let patch = if let Some((root, focus)) = collapsed {
            let focused = self.active_pane_id == closing_pane;
            let zoomed_pane_id = self
                .zoomed_pane_id
                .clone()
                .filter(|zoomed| *zoomed != closing_pane);
            clear_visible_output(&mut unread, &without, &root, zoomed_pane_id.as_deref());
            Patch {
                tabs: Some(without),
                root: Some(root),
                unread_output_ids: Some(unread),
                zoomed_pane_id: Some(zoomed_pane_id),
                active_pane_id: focused.then(|| focus.id.clone()),
                active_id: focused.then(|| focus.active_tab_id.clone()),
                ..Patch::default()
            }
        } else {
            let shown =
                find_pane(&self.root, &closing_pane).and_then(|pane| pane.active_tab_id.clone());
            let pane_active_id = if shown.as_deref() == Some(id) {
                replacement
            } else {
                shown
            };
            let root = set_active_tab(&self.root, &closing_pane, pane_active_id.clone());
            clear_visible_output(&mut unread, &without, &root, self.zoomed_pane_id.as_deref());
            Patch {
                tabs: Some(without),
                root: Some(root),
                unread_output_ids: Some(unread),
                active_id: (self.active_id.as_deref() == Some(id)).then_some(pane_active_id),
                ..Patch::default()
            }
        };
        self.apply(patch);
        self.retile();
    }

    pub fn request_search(&mut self) {
        if let Some(id) = self.active_id.clone()
            && let Some(tab) = self.tab_mut(&id)
        {
            tab.search_request += 1;
        }
    }

    /// Open a file beside the session and bring it to the front.
    pub fn open_editor(&mut self, tab_id: &str, path: &str) {
        self.open_editor_at(tab_id, path, false, None);
    }

    /// Open a file beside the session; as a `preview`, in the tab of the file last opened that
    /// way.
    pub fn open_editor_at(
        &mut self,
        tab_id: &str,
        path: &str,
        preview: bool,
        position: Option<EditorPosition>,
    ) {
        if let Some(tab) = self.tab_mut(tab_id).filter(|tab| tab.profile.is_some()) {
            open_editor_tab(tab, path, preview);
            tab.editor_position = position;
            tab.terminal_shown = Some(false);
        }
    }

    /// Keep the file that is only being looked at, as an edit or a double-click does.
    pub fn keep_editor(&mut self, tab_id: &str, path: &str) {
        if let Some(tab) = self
            .tab_mut(tab_id)
            .filter(|tab| tab.preview_editor_path.as_deref() == Some(path))
        {
            tab.preview_editor_path = None;
        }
    }

    pub fn activate_editor(&mut self, tab_id: &str, path: &str) {
        if let Some(tab) = self
            .tab_mut(tab_id)
            .filter(|tab| tab.editor_paths.iter().any(|candidate| candidate == path))
        {
            tab.active_editor_path = Some(path.to_owned());
            tab.editor_position = None;
            tab.terminal_shown = Some(false);
        }
    }

    /// Close a file; the file beside it comes to the front in its place.
    pub fn close_editor(&mut self, tab_id: &str, path: &str) {
        if let Some(tab) = self.tab_mut(tab_id)
            && let Some(index) = tab
                .editor_paths
                .iter()
                .position(|candidate| candidate == path)
        {
            tab.editor_paths.remove(index);
            if tab.active_editor_path.as_deref() == Some(path) {
                tab.active_editor_path = tab
                    .editor_paths
                    .len()
                    .checked_sub(1)
                    .map(|last| tab.editor_paths[index.min(last)].clone());
                tab.editor_position = None;
            }
            if tab.preview_editor_path.as_deref() == Some(path) {
                tab.preview_editor_path = None;
            }
            if tab.editor_paths.is_empty() {
                tab.terminal_shown = Some(false);
            }
        }
        clear_visible_output(
            &mut self.unread_output_ids,
            &self.tabs,
            &self.root,
            self.zoomed_pane_id.as_deref(),
        );
    }

    /// Bring a session's terminal in front of its open files without closing
    /// them. Returns false, changing nothing, when no file is in front.
    pub fn show_terminal(&mut self, tab_id: &str) -> bool {
        let Some(tab) = self.tab_mut(tab_id).filter(|tab| {
            tab.active_editor_path
                .as_deref()
                .is_some_and(|path| !path.is_empty())
                && tab.terminal_shown != Some(true)
        }) else {
            return false;
        };
        tab.terminal_shown = Some(true);
        tab.editor_position = None;
        clear_visible_output(
            &mut self.unread_output_ids,
            &self.tabs,
            &self.root,
            self.zoomed_pane_id.as_deref(),
        );
        true
    }

    /// Switch the active session between its terminal and its open files
    /// (the `terminal.toggle-editor` command). False when it has no files open.
    pub fn toggle_editor(&mut self) -> bool {
        let Some(tab) = self.active_tab().cloned() else {
            return false;
        };
        let Some(path) = tab.active_editor_path else {
            return false;
        };
        if tab.terminal_shown == Some(true) {
            self.activate_editor(&tab.id, &path);
        } else {
            self.show_terminal(&tab.id);
        }
        true
    }

    /// Replace the canvas with a saved workspace layout.
    pub fn restore(&mut self, layout: &WorkspaceLayout, options: RestoreWorkspaceOptions) {
        if layout.root.is_none() {
            let pane = initial_pane(&self.ids);
            let patch = Patch {
                tab_views: self.groups.is_some().then(Vec::new),
                tabs: Some(Vec::new()),
                unread_output_ids: Some(HashSet::new()),
                active_pane_id: Some(pane.id.clone()),
                root: Some(PaneNode::Pane(pane)),
                active_id: Some(None),
                zoomed_pane_id: Some(None),
                tiling: Some(None),
                ..Patch::default()
            };
            return self.apply(patch);
        }
        let Some(restored) = restore_workspace(layout, options) else {
            return;
        };
        let tabs: Vec<TerminalTab> = restored
            .tabs
            .into_iter()
            .map(|saved| {
                let mut tab = TerminalTab::fresh(saved.id, saved.pane_id, saved.title, None);
                tab.auto_title = saved.auto_title;
                tab.color = saved.color;
                tab.pinned = saved.pinned;
                match saved.content {
                    PersistableContent::View(view) => tab.view = Some(view),
                    PersistableContent::Session { profile, tool } => {
                        tab.profile = Some(*profile);
                        tab.tool = tool;
                        tab.restored = true;
                        tab.connect_on_mount = saved.connect_on_mount;
                        tab.status = if saved.connect_on_mount {
                            TabStatus::Connecting
                        } else {
                            TabStatus::Closed
                        };
                    }
                }
                tab
            })
            .collect();
        let patch = Patch {
            root: Some(restored.root),
            active_pane_id: Some(restored.active_pane_id),
            active_id: Some(restored.active_id),
            tiling: Some(restored.tiling),
            restore_count: Some(self.restore_count + 1),
            zoomed_pane_id: Some(None),
            unread_output_ids: Some(HashSet::new()),
            tabs: Some(tabs),
            ..Patch::default()
        };
        if self.groups.is_none() && layout.group_focus.is_none() {
            return self.apply(patch);
        }
        let canvas = group_canvas(
            patch.tabs.clone().unwrap_or_default(),
            patch
                .active_id
                .as_ref()
                .and_then(|active| active.as_deref()),
            GroupOptions {
                initial_root: patch.root.as_ref(),
                focus: layout.group_focus.as_deref(),
                ..GroupOptions::default()
            },
            &self.ids,
        );
        let window = if self.groups.is_some() {
            strip_window(canvas, Some(layout), &self.ids)
        } else {
            // A strip on every pane: the tab views of the workspace open as the panes they
            // showed.
            let tab_views = views_of_canvas(&canvas, Some(layout), &self.ids);
            panes_of_views(
                &canvas.root,
                &canvas.tabs,
                &tab_views,
                &canvas.active_pane_id,
                canvas.zoomed_pane_id.as_deref(),
                &self.ids,
            )
        };
        self.apply(window.over(patch));
    }

    /// Replace the pane canvas with a freshly connected, arranged session set.
    pub fn launch_set(
        &mut self,
        entries: &[SessionSetEntry],
        layout: SessionSetLayout,
    ) -> Vec<String> {
        if entries.is_empty() {
            return Vec::new();
        }
        let in_tabs = layout == SessionSetLayout::Tabs;
        let ids: Vec<String> = entries.iter().map(|_| self.ids.next("tab")).collect();
        let pane_ids: Vec<String> = if in_tabs {
            vec![self.ids.next("pane")]
        } else {
            entries.iter().map(|_| self.ids.next("pane")).collect()
        };
        let tabs: Vec<TerminalTab> = entries
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let pane_id = if in_tabs {
                    &pane_ids[0]
                } else {
                    &pane_ids[index]
                };
                let mut tab = TerminalTab::fresh(
                    ids[index].clone(),
                    pane_id.clone(),
                    entry.title.clone(),
                    Some(entry.profile.clone()),
                );
                tab.color = entry.color.clone();
                tab
            })
            .collect();
        let leaves: Vec<PaneNode> = pane_ids
            .iter()
            .enumerate()
            .map(|(index, id)| {
                let active = if in_tabs { ids.last() } else { ids.get(index) };
                PaneNode::pane(id.clone(), active.map(String::as_str))
            })
            .collect();
        let root = if in_tabs {
            leaves
                .into_iter()
                .next()
                .unwrap_or_else(|| PaneNode::pane(pane_ids[0].clone(), None))
        } else {
            build_session_set_tree(
                leaves,
                if layout == SessionSetLayout::Rows {
                    SplitDirection::Vertical
                } else {
                    SplitDirection::Horizontal
                },
                layout == SessionSetLayout::Grid,
                0,
                &self.ids,
            )
        };
        let active_pane = first_pane(&root).clone();
        let strip = self.groups.is_some().then(|| {
            let canvas = group_canvas(
                tabs.clone(),
                active_pane.active_tab_id.as_deref(),
                GroupOptions {
                    initial_root: Some(&root),
                    ..GroupOptions::default()
                },
                &self.ids,
            );
            strip_window(canvas, None, &self.ids)
        });
        let patch = Patch {
            tabs: Some(tabs),
            root: Some(root),
            unread_output_ids: Some(HashSet::new()),
            active_pane_id: Some(active_pane.id),
            active_id: Some(active_pane.active_tab_id),
            zoomed_pane_id: Some(None),
            tiling: Some(None),
            ..Patch::default()
        };
        self.apply(match strip {
            Some(strip) => strip.over(patch),
            None => patch,
        });
        ids
    }

    /// Start fresh connections for selected ended/restored sessions.
    pub fn reconnect(&mut self, tab_ids: &[&str], options: impl Into<ReconnectOptions>) {
        self.reconnect_closed(options.into(), Some(tab_ids));
    }

    /// Reconnect every ended/restored session in the current workspace.
    pub fn reconnect_all(&mut self, options: impl Into<ReconnectOptions>) {
        self.reconnect_closed(options.into(), None);
    }

    /// Replace every remote session in the current workspace, including live ones.
    pub fn force_reconnect_all(&mut self) {
        self.force_reconnect_tabs(None);
    }

    /// Replace one remote session's connection, even while it is live.
    pub fn force_reconnect(&mut self, id: &str) {
        self.force_reconnect_tabs(Some(id));
    }

    /// Record terminal output, notifying only while the tab is hidden. Returns
    /// whether the unread set changed.
    pub fn notify_output(&mut self, id: &str) -> bool {
        let Some(tab) = self.tab(id).filter(|tab| tab.profile.is_some()) else {
            return false;
        };
        let visible = terminal_is_visible(tab, &self.root, self.zoomed_pane_id.as_deref());
        let unread = self.unread_output_ids.contains(id);
        if unread == !visible {
            return false;
        }
        if visible {
            self.unread_output_ids.remove(id);
        } else {
            self.unread_output_ids.insert(id.to_owned());
        }
        true
    }

    /// Remember which terminal of a Rex server or of tmux a tab attached to, so
    /// that reconnecting or restoring the tab returns to that terminal.
    pub fn set_rex_terminal(&mut self, id: &str, session: &str, block: &str, name: Option<&str>) {
        let Some(index) = self.tabs.iter().position(|candidate| candidate.id == id) else {
            return;
        };
        let Some(profile) = &self.tabs[index].profile else {
            return;
        };
        let Some(mut target) = kept_environment(profile) else {
            return;
        };
        let text = |key: &str| {
            target
                .get(key)
                .and_then(|field| field.as_str())
                .map(str::to_owned)
        };
        let name = name.map(str::to_owned).or_else(|| text("name"));
        if text("session").as_deref() == Some(session)
            && text("block").as_deref() == Some(block)
            && text("name") == name
        {
            return;
        }
        // A tab that asked for a session of its own has it now, and comes back to it.
        let Some(fields) = target.as_object_mut() else {
            return;
        };
        fields.remove("startNew");
        fields.insert("session".into(), session.into());
        fields.insert("block".into(), block.into());
        if let Some(name) = name.filter(|name| !name.is_empty()) {
            fields.insert("name".into(), name.into());
        }
        let Ok(environment) = serde_json::from_value(target) else {
            return;
        };
        let mut next = profile.clone();
        match &mut next {
            SessionProfile::Local(local) => local.environment = Some(environment),
            SessionProfile::Ssh(ssh) => ssh.environment = Some(environment),
            _ => return,
        }
        let mut tabs = self.tabs.clone();
        tabs[index].profile = Some(next);
        self.apply(Patch {
            tabs: Some(tabs),
            ..Patch::default()
        });
    }

    /// Take what a session reports of itself. Whether anything changed.
    pub fn update(&mut self, id: &str, patch: TabPatch) -> bool {
        self.tab_mut(id).is_some_and(|tab| patch.apply(tab))
    }
}

#[cfg(test)]
mod tests {
    use super::super::tab_state::to_base36;
    use super::super::workspace_layout::{WorkspaceNode, WorkspaceTabLayout};
    use super::*;

    fn store() -> TabsState {
        TabsState::with_pane("pane-test", IdGen::sequential())
    }

    fn local() -> SessionProfile {
        crate::model::local_profile()
    }

    fn ssh(target: &str) -> SessionProfile {
        crate::model::ssh_profile(target)
    }

    fn set(ids: &[&str]) -> HashSet<String> {
        ids.iter().map(|id| (*id).to_owned()).collect()
    }

    fn ids(state: &TabsState) -> Vec<String> {
        state.tabs.iter().map(|tab| tab.id.clone()).collect()
    }

    fn tab_panes(state: &TabsState) -> Vec<(String, String)> {
        state
            .tabs
            .iter()
            .map(|tab| (tab.id.clone(), tab.pane_id.clone()))
            .collect()
    }

    fn split_of(node: &PaneNode) -> &super::super::workspace_layout::SplitNode {
        node.as_split().expect("a split")
    }

    fn active_of(node: &PaneNode) -> Option<&str> {
        node.as_pane()
            .and_then(|pane| pane.active_tab_id.as_deref())
    }

    // terminal output notifications

    #[test]
    fn marks_output_on_a_hidden_tab_and_clears_it_when_the_tab_is_activated() {
        let mut state = store();
        let background = state.open(local(), "Background");
        let active = state.open(local(), "Active");
        state.notify_output(&background);
        state.notify_output(&active);
        assert_eq!(state.unread_output_ids, set(&[&background]));
        state.activate(&background);
        assert!(state.unread_output_ids.is_empty());
    }

    #[test]
    fn does_not_update_state_again_for_subsequent_output_while_a_notification_is_unread() {
        let mut state = store();
        let background = state.open(local(), "Background");
        state.open(local(), "Active");
        assert!(state.notify_output(&background));
        let before = state.clone();
        assert!(!state.notify_output(&background));
        assert_eq!(state, before);
    }

    #[test]
    fn clears_notifications_when_cycling_to_or_closing_a_background_tab() {
        let mut state = store();
        let first = state.open(local(), "First");
        let second = state.open(local(), "Second");
        state.notify_output(&first);
        state.cycle(true);
        assert!(state.unread_output_ids.is_empty());
        state.notify_output(&second);
        state.close(&second);
        assert!(state.unread_output_ids.is_empty());
    }

    #[test]
    fn treats_the_selected_tab_in_every_split_pane_as_visible() {
        let mut state = store();
        let left = state.open(local(), "Left");
        state.split("pane-test", PaneDirection::Right);
        state.open(local(), "Right");
        state.notify_output(&left);
        assert!(state.unread_output_ids.is_empty());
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
        assert!(state.unread_output_ids.is_empty());
    }

    #[test]
    fn treats_a_terminal_covered_by_its_remote_editor_as_hidden() {
        let mut state = store();
        let id = state.open(ssh("router"), "Router");
        state.open_editor(&id, "/etc/hosts");
        state.notify_output(&id);
        assert_eq!(state.unread_output_ids, set(&[&id]));
        state.close_editor(&id, "/etc/hosts");
        assert!(state.unread_output_ids.is_empty());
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

    // blank session tabs

    #[test]
    fn opens_an_idle_chooser_instead_of_starting_a_local_process() {
        let mut state = store();
        let id = state.open_empty();
        assert_eq!(state.active_id.as_deref(), Some(id.as_str()));
        assert_eq!(state.tabs.len(), 1);
        let tab = &state.tabs[0];
        assert_eq!(tab.id, id);
        assert_eq!(tab.title, "New tab");
        assert!(tab.profile.is_none());
        assert_eq!(tab.status, TabStatus::Idle);
        assert!(!tab.connect_on_mount);
    }

    #[test]
    fn replaces_the_chooser_when_a_local_session_is_selected() {
        let mut state = store();
        let id = state.open_empty();
        assert!(state.replace_empty(&id, local(), "Local"));
        let tab = &state.tabs[0];
        assert_eq!(
            (tab.id.as_str(), tab.title.as_str()),
            (id.as_str(), "Local")
        );
        assert_eq!(
            tab.profile.as_ref().map(SessionProfile::kind),
            Some(ProfileKind::Local)
        );
        assert_eq!(tab.status, TabStatus::Connecting);
        assert!(tab.connect_on_mount);
    }

    #[test]
    fn replaces_the_chooser_when_an_ssh_target_is_selected() {
        let mut state = store();
        let id = state.open_empty();
        assert!(state.replace_empty(&id, ssh("edge-router"), "Edge router"));
        let tab = &state.tabs[0];
        assert_eq!(tab.title, "Edge router");
        assert_eq!(tab.profile, Some(ssh("edge-router")));
        assert_eq!(tab.status, TabStatus::Connecting);
        // A session tab is no longer a chooser, so it cannot be replaced again.
        assert!(!state.replace_empty(&id, local(), "Local"));
    }

    // workspace restoration

    fn terminal(id: &str, title: &str, profile: SessionProfile) -> WorkspaceTabLayout {
        WorkspaceTabLayout::Terminal {
            id: id.into(),
            tool: None,
            title: title.into(),
            auto_title: None,
            profile: Box::new(profile),
            cwd_hint: None,
            color: None,
            pinned: None,
            offer_reconnect: true,
        }
    }

    fn single_pane(tabs: Vec<WorkspaceTabLayout>, active: Option<&str>) -> WorkspaceLayout {
        WorkspaceLayout {
            root: Some(WorkspaceNode::Pane {
                id: "pane-restored".into(),
                tabs,
                active_tab_id: active.map(str::to_owned),
            }),
            active_pane_id: active.map(|_| "pane-restored".into()),
            ..WorkspaceLayout::default()
        }
    }

    #[test]
    fn starts_restored_local_shells_without_reconnecting_remote_sessions() {
        let mut state = store();
        let local_in = SessionProfile::Local(crate::model::LocalProfile {
            cwd: Some("/srv/app".into()),
            ..Default::default()
        });
        state.restore(
            &single_pane(
                vec![
                    terminal("local-tab", "Local", local_in),
                    terminal("ssh-tab", "Router", ssh("router")),
                ],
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
            vec![
                ("local-tab", TabStatus::Connecting, true, true),
                ("ssh-tab", TabStatus::Closed, false, true),
            ]
        );
    }

    #[test]
    fn dials_restored_remote_sessions_when_the_restore_opts_in() {
        let mut state = store();
        state.restore(
            &single_pane(
                vec![terminal("ssh-tab", "Router", ssh("router"))],
                Some("ssh-tab"),
            ),
            RestoreWorkspaceOptions {
                connect_remote: true,
            },
        );
        assert_eq!(state.tabs[0].status, TabStatus::Connecting);
        assert!(state.tabs[0].connect_on_mount);
    }

    #[test]
    fn reconnects_only_selected_ended_sessions() {
        let mut state = store();
        state.restore(
            &single_pane(
                vec![
                    terminal("ssh-a", "A", ssh("a")),
                    terminal("ssh-b", "B", ssh("b")),
                ],
                None,
            ),
            RestoreWorkspaceOptions::default(),
        );
        state.reconnect(&["ssh-b"], None);
        let tabs: Vec<_> = state
            .tabs
            .iter()
            .map(|tab| (tab.id.as_str(), tab.status, tab.reconnect_request))
            .collect();
        assert_eq!(
            tabs,
            vec![
                ("ssh-a", TabStatus::Closed, 0),
                ("ssh-b", TabStatus::Connecting, 1)
            ]
        );
    }

    #[test]
    fn reconnects_every_ended_workspace_session_with_optional_ssh_reattachment() {
        let mut state = store();
        state.restore(
            &single_pane(
                vec![
                    terminal("ssh-a", "A", ssh("a")),
                    terminal("telnet-b", "B", crate::model::telnet_profile("b", 23)),
                ],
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
            vec![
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
        let telnet_id = state.open(crate::model::telnet_profile("console", 23), "Console");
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

        let local_tab = state.tab(&local_id).unwrap();
        assert_eq!(
            (local_tab.status, local_tab.reconnect_request),
            (TabStatus::Connecting, 0)
        );
        let ssh_tab = state.tab(&ssh_id).unwrap();
        assert_eq!(ssh_tab.status, TabStatus::Connecting);
        assert_eq!(ssh_tab.conn_id, None);
        assert_eq!(ssh_tab.reconnect_request, 1);
        assert!(ssh_tab.fresh_transport.is_some());
        assert_eq!(ssh_tab.failure_reason, None);
        let telnet_tab = state.tab(&telnet_id).unwrap();
        assert_eq!(telnet_tab.status, TabStatus::Connecting);
        assert_eq!(telnet_tab.reconnect_request, 1);
        assert_eq!(telnet_tab.fresh_transport, None);
        assert_eq!(telnet_tab.failure_reason, None);
        assert_eq!(telnet_tab.disconnect_reason, None);
    }

    #[test]
    fn counts_a_dropped_connection_not_an_ended_shell_a_reconnect_or_a_closed_tab() {
        let mut state = store();
        let id = state.open(ssh("router"), "Router");
        let set = |state: &mut TabsState, patch: TabPatch| state.update(&id, patch);
        let lost = |state: &TabsState| tab_lost_connection(&state.tabs, &id);

        set(
            &mut state,
            TabPatch {
                status: Some(TabStatus::Connected),
                conn_id: Some(Some("conn-1".into())),
                ..TabPatch::default()
            },
        );
        assert!(!lost(&state));

        // Updated as the terminal does when the transport drops.
        set(
            &mut state,
            TabPatch {
                status: Some(TabStatus::Interrupted),
                conn_id: Some(None),
                disconnect_reason: Some(Some(DisconnectReason::Disconnected)),
                ..TabPatch::default()
            },
        );
        assert!(lost(&state));
        set(
            &mut state,
            TabPatch {
                status: Some(TabStatus::Closed),
                disconnect_reason: Some(Some(DisconnectReason::Failed)),
                ..TabPatch::default()
            },
        );
        assert!(lost(&state));

        set(
            &mut state,
            TabPatch {
                disconnect_reason: Some(Some(DisconnectReason::Completed)),
                ..TabPatch::default()
            },
        );
        assert!(!lost(&state));

        set(
            &mut state,
            TabPatch {
                disconnect_reason: Some(Some(DisconnectReason::Disconnected)),
                ..TabPatch::default()
            },
        );
        state.reconnect(&[id.as_str()], None);
        assert!(!lost(&state));

        set(
            &mut state,
            TabPatch {
                disconnect_reason: Some(Some(DisconnectReason::Disconnected)),
                ..TabPatch::default()
            },
        );
        state.close(&id);
        assert!(!lost(&state));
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

        let tab = state.tab(&ssh_id).unwrap();
        assert_eq!(
            (tab.status, tab.conn_id.as_deref(), tab.reconnect_request),
            (TabStatus::Connecting, None, 1)
        );
        assert!(tab.fresh_transport.is_some());
        let sibling = state.tab(&sibling_id).unwrap();
        assert_eq!(
            (
                sibling.status,
                sibling.conn_id.as_deref(),
                sibling.reconnect_request
            ),
            (TabStatus::Connected, Some("shared"), 0)
        );
        assert_eq!(sibling.fresh_transport, None);
    }

    #[test]
    fn keeps_an_unfulfilled_fresh_transport_request_across_retries_until_success() {
        let mut state = store();
        let ssh_id = state.open(ssh("router"), "Router");
        state.update(
            &ssh_id,
            TabPatch {
                status: Some(TabStatus::Connected),
                ..TabPatch::default()
            },
        );
        state.force_reconnect_all();
        let token = state.tabs[0].fresh_transport.clone();
        assert!(token.is_some());

        // A failed forced dial retries through reconnect() and must stay fresh:
        // never silently multiplex onto the transport it was meant to replace.
        state.update(
            &ssh_id,
            TabPatch {
                status: Some(TabStatus::Closed),
                ..TabPatch::default()
            },
        );
        state.reconnect(&[&ssh_id], None);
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
            &single_pane(vec![terminal("ssh-a", "A", ssh("a"))], None),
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
        let tab = &state.tabs[0];
        assert_eq!(tab.status, TabStatus::Connecting);
        assert_eq!(tab.reconnect_mode, Some(ReattachMode::Screen));
        assert_eq!(tab.failure_reason, None);
        assert_eq!(tab.disconnect_reason, None);
    }

    #[test]
    fn clears_the_canvas_when_opening_an_empty_workspace() {
        let mut state = store();
        state.open(ssh("router"), "Router");
        state.restore(
            &WorkspaceLayout::default(),
            RestoreWorkspaceOptions::default(),
        );
        assert!(state.tabs.is_empty());
        assert!(state.root.is_pane());
        assert_eq!(active_of(&state.root), None);
        assert_eq!(state.active_id, None);
    }

    // session-set layouts

    fn entries() -> Vec<SessionSetEntry> {
        ["a", "b", "c", "d"]
            .iter()
            .map(|target| SessionSetEntry {
                profile: ssh(target),
                title: target.to_uppercase(),
                color: None,
            })
            .collect()
    }

    #[test]
    fn launches_a_group_as_tabs_in_one_pane() {
        let mut state = store();
        state.launch_set(&entries(), SessionSetLayout::Tabs);
        assert!(state.root.is_pane());
        let panes: HashSet<_> = state.tabs.iter().map(|tab| tab.pane_id.clone()).collect();
        assert_eq!(panes.len(), 1);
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
        let root = split_of(&state.root);
        assert_eq!(root.direction, SplitDirection::Horizontal);
        assert_eq!(
            split_of(&root.children[0]).direction,
            SplitDirection::Vertical
        );
        assert_eq!(
            split_of(&root.children[1]).direction,
            SplitDirection::Vertical
        );
        let panes: HashSet<_> = state.tabs.iter().map(|tab| tab.pane_id.clone()).collect();
        assert_eq!(panes.len(), 4);
    }

    // remote editor tabs

    #[test]
    fn opens_activates_and_closes_remote_files_without_disturbing_the_terminal_tab() {
        let mut state = store();
        let id = state.open(ssh("edge-router"), "Edge router");
        state.open_editor(&id, "/etc/hosts");
        state.open_editor(&id, "/etc/ssh/sshd_config");
        assert_eq!(
            state.tabs[0].editor_paths,
            vec!["/etc/hosts", "/etc/ssh/sshd_config"]
        );
        assert_eq!(
            state.tabs[0].active_editor_path.as_deref(),
            Some("/etc/ssh/sshd_config")
        );

        state.activate_editor(&id, "/etc/hosts");
        state.close_editor(&id, "/etc/hosts");
        assert_eq!(state.tabs[0].profile, Some(ssh("edge-router")));
        assert_eq!(state.tabs[0].editor_paths, vec!["/etc/ssh/sshd_config"]);
        assert_eq!(
            state.tabs[0].active_editor_path.as_deref(),
            Some("/etc/ssh/sshd_config")
        );

        state.close_editor(&id, "/etc/ssh/sshd_config");
        assert!(state.tabs[0].editor_paths.is_empty());
        assert_eq!(state.tabs[0].active_editor_path, None);
    }

    #[test]
    fn brings_the_terminal_in_front_of_open_files_and_back_without_closing_them() {
        let mut state = store();
        let id = state.open(ssh("edge-router"), "Edge router");
        state.open_editor(&id, "/etc/hosts");
        state.open_editor(&id, "/etc/motd");

        state.show_terminal(&id);
        assert_eq!(state.tabs[0].editor_paths, vec!["/etc/hosts", "/etc/motd"]);
        assert_eq!(
            state.tabs[0].active_editor_path.as_deref(),
            Some("/etc/motd")
        );
        assert_eq!(state.tabs[0].terminal_shown, Some(true));

        // Closing a file from the strip leaves the terminal in front.
        state.close_editor(&id, "/etc/motd");
        assert_eq!(state.tabs[0].editor_paths, vec!["/etc/hosts"]);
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
        assert!(state.unread_output_ids.is_empty());
        state.notify_output(&id);
        assert!(state.unread_output_ids.is_empty());
    }

    /// From keymap.test.ts: Ctrl+` switches between the terminal and open files.
    #[test]
    fn switches_between_the_terminal_and_open_files() {
        let mut state = store();
        let id = state.open(local(), "Local");
        // Without open files the key stays with the shell.
        assert!(!state.toggle_editor());
        state.open_editor(&id, "/etc/hosts");
        assert!(state.toggle_editor());
        assert_eq!(
            state.tabs[0].active_editor_path.as_deref(),
            Some("/etc/hosts")
        );
        assert_eq!(state.tabs[0].terminal_shown, Some(true));
        assert!(state.toggle_editor());
        assert_eq!(state.tabs[0].terminal_shown, Some(false));
    }

    // pane closing

    #[test]
    fn closes_a_non_empty_pane_and_its_tabs() {
        let mut state = store();
        let surviving = state.open(local(), "Local");
        state.split("pane-test", PaneDirection::Right);
        let closing_pane = state.active_pane_id.clone();
        let closing_tab = state.open(ssh("router"), "Router");

        state.close_pane(&closing_pane);

        assert_eq!(state.root.id(), "pane-test");
        assert!(state.root.is_pane());
        assert_eq!(ids(&state), vec![surviving.clone()]);
        assert!(state.tab(&closing_tab).is_none());
        assert_eq!(state.active_pane_id, "pane-test");
        assert_eq!(state.active_id, Some(surviving));
    }

    // directional splits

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
                color: Some(Some("#ef5350".into())),
                ..TabPatch::default()
            },
        );

        assert!(state.split_active_pane(PaneDirection::Right, true));

        assert_eq!(split_of(&state.root).direction, SplitDirection::Horizontal);
        assert_eq!(state.tabs.len(), 2);
        let copy = &state.tabs[1];
        assert_eq!(copy.profile, Some(ssh("router")));
        assert_eq!(copy.title, "Router");
        assert_eq!(copy.color.as_deref(), Some("#ef5350"));
        assert_eq!(copy.pane_id, state.active_pane_id);
        assert_eq!(copy.status, TabStatus::Connecting);
        assert_eq!(state.active_id.as_ref(), Some(&copy.id));
    }

    #[test]
    fn leaves_the_session_chooser_for_serial_consoles_and_when_opted_out() {
        let mut state = store();
        state.open(
            SessionProfile::Serial(crate::model::SerialProfile::new("/dev/ttyUSB0")),
            "Console",
        );
        state.split_active_pane(PaneDirection::Right, true);
        assert_eq!(state.tabs.len(), 1);

        state.open(local(), "Local");
        state.split_active_pane(PaneDirection::Down, false);
        assert_eq!(state.tabs.len(), 2);
        assert_eq!(state.active_id, None);
    }

    // keyboard pane focus

    #[test]
    fn moves_focus_to_the_pane_on_that_side_and_reports_when_there_is_none() {
        let mut state = store();
        let local_id = state.open(local(), "Local");
        let right_pane = state.split("pane-test", PaneDirection::Right).unwrap();
        let remote_id = state.open(ssh("router"), "Router");

        assert!(state.focus_pane_direction(PaneDirection::Left));
        assert_eq!(
            (state.active_pane_id.as_str(), state.active_id.as_deref()),
            ("pane-test", Some(local_id.as_str()))
        );
        assert!(state.focus_pane_direction(PaneDirection::Right));
        assert_eq!(
            (state.active_pane_id.as_str(), state.active_id.as_deref()),
            (right_pane.as_str(), Some(remote_id.as_str()))
        );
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

    // moving tabs between panes

    #[test]
    fn drops_a_background_tab_at_an_exact_position_in_another_pane() {
        let mut state = store();
        let moving = state.open(local(), "Moving");
        let staying = state.open(local(), "Staying");
        let right_pane = state.split("pane-test", PaneDirection::Right).unwrap();
        let first_right = state.open(local(), "Right one");
        let second_right = state.open(local(), "Right two");

        assert!(state.move_tab_to_pane(&moving, &right_pane, Some(&second_right), Edge::Before));

        let right: Vec<_> = state
            .pane_tabs(&right_pane)
            .iter()
            .map(|tab| tab.id.clone())
            .collect();
        assert_eq!(right, vec![first_right, moving.clone(), second_right]);
        assert_eq!(
            find_pane(&state.root, "pane-test")
                .unwrap()
                .active_tab_id
                .as_deref(),
            Some(staying.as_str())
        );
        assert_eq!(state.active_pane_id, right_pane);
        assert_eq!(state.active_id, Some(moving));
    }

    #[test]
    fn collapses_a_split_after_its_last_tab_is_dropped_into_its_sibling() {
        let mut state = store();
        let left = state.open(local(), "Left");
        let right_pane = state.split("pane-test", PaneDirection::Right).unwrap();
        let moving = state.open(local(), "Right");

        assert!(state.move_tab_to_pane(&moving, "pane-test", Some(&left), Edge::After));

        assert_eq!(state.root.id(), "pane-test");
        assert_eq!(active_of(&state.root), Some(moving.as_str()));
        assert_eq!(
            tab_panes(&state),
            vec![(left, "pane-test".into()), (moving, "pane-test".into())]
        );
        assert_eq!(state.active_pane_id, "pane-test");
        assert_ne!(right_pane, "pane-test");
    }

    #[test]
    fn sends_the_active_tab_to_the_neighbouring_pane() {
        let mut state = store();
        let stay = state.open(local(), "Local");
        state.split("pane-test", PaneDirection::Right);
        let moving = state.open(ssh("router"), "Router");

        assert!(state.move_tab_to_direction(PaneDirection::Left));

        // The emptied pane collapses, leaving both tabs in the surviving pane.
        assert_eq!(state.root.id(), "pane-test");
        assert!(state.root.is_pane());
        assert_eq!(
            tab_panes(&state),
            vec![
                (stay, "pane-test".into()),
                (moving.clone(), "pane-test".into())
            ]
        );
        assert_eq!(state.active_pane_id, "pane-test");
        assert_eq!(state.active_id, Some(moving));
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
        assert_eq!(state.tab(&second).unwrap().pane_id, state.active_pane_id);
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
        assert_eq!(state.tab(&moving).unwrap().pane_id, state.active_pane_id);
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
        assert_eq!(ids(&state), vec![second, first]);
        assert!(!state.move_tab_within_pane(-1));
    }

    #[test]
    fn reorders_a_dragged_tab_relative_to_its_drop_target() {
        let mut state = store();
        let first = state.open(local(), "One");
        let second = state.open(local(), "Two");
        let third = state.open(local(), "Three");
        assert!(state.reorder_tab(&first, &third, Edge::After));
        assert_eq!(ids(&state), vec![second, third.clone(), first.clone()]);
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
        assert_eq!(
            ids(&state),
            vec![second.clone(), third.clone(), first.clone()]
        );
        assert!(!state.reorder_tab(&first, &second, Edge::Before));
        assert!(state.reorder_tab(&third, &second, Edge::Before));
        assert!(state.set_pinned(&third, false));
        let pins: Vec<_> = state
            .tabs
            .iter()
            .map(|tab| (tab.id.clone(), tab.pinned))
            .collect();
        assert_eq!(pins, vec![(second, true), (third, false), (first, false)]);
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
            vec![first.clone(), second.clone()]
        );
        assert_eq!(
            closable_tab_ids_to_right(tabs, &first),
            vec![second.clone()]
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
        let right: Vec<_> = state
            .pane_tabs(&right_pane)
            .iter()
            .map(|tab| (tab.id.clone(), tab.pinned))
            .collect();
        assert_eq!(
            right,
            vec![(pinned, true), (first_right, false), (second_right, false)]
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
        assert_eq!(
            (state.active_pane_id.as_str(), state.active_id.as_deref()),
            ("pane-test", Some(first.as_str()))
        );
        assert!(state.activate_tab_index(2));
        assert_eq!(
            (state.active_pane_id.as_str(), state.active_id.as_deref()),
            (right_pane.as_str(), Some(third.as_str()))
        );
        assert!(!state.activate_tab_index(4));
    }

    // pane zoom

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

    // pane and tab symbiosis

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

    #[test]
    fn closing_a_middle_tab_shows_its_right_neighbour() {
        let mut state = store();
        let first = state.open(local(), "One");
        let second = state.open(local(), "Two");
        let third = state.open(local(), "Three");
        state.activate(&second);
        state.close(&second);
        assert_eq!(state.active_id, Some(third.clone()));
        state.close(&third);
        assert_eq!(state.active_id, Some(first));
    }

    #[test]
    fn timestamped_ids_are_unique_and_prefixed() {
        let ids = IdGen::timestamped();
        let first = ids.next("tab");
        let second = ids.next("tab");
        assert!(first.starts_with("tab-") && first.ends_with("-1"));
        assert_ne!(first, second);
        assert_eq!(to_base36(0), "0");
        assert_eq!(to_base36(35), "z");
        assert_eq!(to_base36(36), "10");
    }
}
