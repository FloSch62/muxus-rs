//! The hosts tab (`components/hosts/HostsViewImpl.tsx`, `useHostsDnd.ts`):
//! every saved host as cards filed under their folders, or one table that
//! sorts by any column. It is the sidebar's list with room to spread out —
//! the same hosts, the same clicks, the same menus — and the place to arrange
//! them: drag a host to another folder or another spot, alone or as a
//! selection, here or across to the sidebar or a tab strip.
//!
//! The rules are `muxus_app::features::hosts_tab`; the hosts, folders and live
//! counts are the sidebar's, read as it changes; what the tab asks for goes to
//! the window as [`SidebarEvent`]s.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use muxus_app::features::hosts_tab::dnd::{
    HostsLayout, SCROLL_EDGE, SCROLL_STEP, SectionBoxes, hit_test,
};
use muxus_app::features::hosts_tab::navigation::{ItemRect, NavKey, neighbour_key, range_of};
use muxus_app::features::hosts_tab::sections::{
    HostSection, HostsFilter, SectionDropTarget, ShownSection, arranged_host_keys,
    can_drop_on_section, host_kind_counts, host_sections, matching_host_keys,
    normalize_hosts_query, plan_section_drop, rendered_sections, settled_kind_filter,
    shown_sections,
};
use muxus_app::features::hosts_tab::sort::{
    DEFAULT_HOSTS_TABLE_SORT, HostsTabView, HostsTableSort, is_arranged_by_folder,
};
use muxus_app::features::hosts_tab::table::{
    HostKind, HostsTableRow, hosts_table_row, sort_hosts_table_rows,
};
use muxus_app::hosts::ManagedHost;
use muxus_app::hosts::managed::{best_managed_host_match, group_managed_hosts};
use muxus_app::hosts::tree::{BuildOptions, HostTree, RowNode, VisibleNode, build_host_tree};
use muxus_app::sidebar::row_clicks::{
    HostActivation, HostClickOutcome, SidebarOpenGesture, host_click_outcome,
};
use muxus_app::sidebar::tree_dnd::{DragSource, drag_source_for_row};
use muxus_app::sidebar::tree_selection::Selection;
use muxus_app::state::session_actions::is_quick_connect_target;
use muxus_ui::gpui_kit::base::input::{InputEvent, InputState};
use muxus_ui::gpui_kit::{
    AnyElement, App, AppContext, Bounds, ClickEvent, Context, DragMoveEvent, Entity, EventEmitter,
    FocusHandle, Focusable, InteractiveElement, IntoElement, KeyDownEvent, MouseDownEvent,
    ParentElement, Pixels, Point, Render, ScrollHandle, StatefulInteractiveElement, Styled,
    Subscription, Window, canvas, div, point, px,
};
use muxus_ui::icon::icon;
use muxus_ui::label::paragraph;
use muxus_ui::theme::{ActiveTheme, Theme};
use muxus_ui::widgets::form_field::FormField;
use muxus_ui::widgets::{Button, scrollbar};

use crate::ui::hosts_view_items::{
    DropHint, HostItem, kind_chip, layout_toggle, section_heading, table_columns, table_header,
};
use crate::ui::sidebar::{SessionSidebar, SidebarAction, SidebarEvent};
use crate::ui::sidebar_dnd::{DragPreview, DraggedTreeRow, HostDrop, SharedHostDrag};
use crate::ui::sidebar_menus::{HostMenuOwner, HostMenuSpec, host_menu_paper};
use crate::ui::sidebar_selection::selection_bar;

/// The table's minimum width (`minWidth: 860`): narrower panes scroll it sideways.
pub(crate) const TABLE_MIN_WIDTH: f32 = 860.;

/// The tab changed how it lays the hosts out; the window keeps it in the
/// preferences (`hostsTabView`, `hostsTabSort`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HostsLayoutChanged {
    pub view: HostsTabView,
    pub sort: HostsTableSort,
}

/// The boxes painted last frame, in CSS pixels: what a drag and the arrow keys
/// read the screen from.
#[derive(Default)]
pub(crate) struct PaintedBoxes {
    pub content: Cell<Option<ItemRect>>,
    pub sections: RefCell<HashMap<String, ItemRect>>,
    pub items: RefCell<HashMap<String, ItemRect>>,
}

pub(crate) fn css_rect(bounds: Bounds<Pixels>) -> ItemRect {
    let unzoom = muxus_ui::zoom::unzoom;
    ItemRect {
        left: unzoom(bounds.origin.x),
        top: unzoom(bounds.origin.y),
        width: unzoom(bounds.size.width),
        height: unzoom(bounds.size.height),
    }
}

/// An invisible child that records its parent's box under `key`.
pub(crate) fn probe(
    boxes: &Rc<PaintedBoxes>,
    key: String,
    section: bool,
) -> impl IntoElement + use<> {
    let boxes = boxes.clone();
    canvas(
        move |bounds, _, _| {
            let map = if section {
                &boxes.sections
            } else {
                &boxes.items
            };
            map.borrow_mut().insert(key, css_rect(bounds));
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// What the sidebar's data comes to once read for the tab.
#[derive(Default)]
struct Hosts {
    /// The whole tree, never filtered: a drag has to know every host of a
    /// folder to settle the order of the ones that stay.
    tree: HostTree,
    sections: Vec<HostSection>,
    all: Vec<ManagedHost>,
    by_key: HashMap<String, ManagedHost>,
    rows: HashMap<String, HostsTableRow>,
}

pub struct HostsView {
    sidebar: Entity<SessionSidebar>,
    search: Entity<InputState>,
    query: String,
    kind: Option<HostKind>,
    hosts: Hosts,
    matching: Option<HashSet<String>>,
    selection: Selection,
    anchor: Option<String>,
    focused_key: Option<String>,
    menu: Option<(ManagedHost, Point<Pixels>)>,
    view: HostsTabView,
    sort: HostsTableSort,
    /// "Today" in the last-used column, settled when the hosts are read.
    now: i64,
    list_focus: FocusHandle,
    scroll: ScrollHandle,
    boxes: Rc<PaintedBoxes>,
    /// The hosts in the order on screen, as last rendered.
    ordered_keys: Vec<String>,
    /// The sections drawn last frame and their hosts, for hit-testing a drag.
    drawn: Vec<(String, Vec<String>)>,
    droppable: bool,
    target: Option<SectionDropTarget>,
    indicator: Option<ItemRect>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<SidebarEvent> for HostsView {}
impl EventEmitter<HostsLayoutChanged> for HostsView {}

impl HostMenuOwner for HostsView {
    fn dismiss_host_menu(&mut self) {
        self.menu = None;
    }
}

impl Focusable for HostsView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.list_focus.clone()
    }
}

impl HostsView {
    pub fn new(
        sidebar: Entity<SessionSidebar>,
        view: HostsTabView,
        sort: HostsTableSort,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search or user@host ⏎"));
        cx.default_global::<SharedHostDrag>();
        let subscriptions = vec![
            cx.subscribe_in(&search, window, Self::on_search_event),
            cx.observe(&sidebar, |this, _, cx| {
                this.read_hosts(cx);
                cx.notify();
            }),
            cx.observe_global::<SharedHostDrag>(|this, cx| {
                if SharedHostDrag::source(cx).is_none() {
                    this.clear_target();
                }
                cx.notify();
            }),
        ];
        let mut this = Self {
            sidebar,
            search,
            query: String::new(),
            kind: None,
            hosts: Hosts::default(),
            matching: None,
            selection: Selection::new(),
            anchor: None,
            focused_key: None,
            menu: None,
            view,
            sort,
            now: 0,
            list_focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            boxes: Rc::default(),
            ordered_keys: Vec::new(),
            drawn: Vec::new(),
            droppable: false,
            target: None,
            indicator: None,
            _subscriptions: subscriptions,
        };
        this.read_hosts(cx);
        this
    }

    /// The preferences changed elsewhere (another window, a restored backup).
    pub fn set_layout(&mut self, view: HostsTabView, sort: HostsTableSort, cx: &mut Context<Self>) {
        if (self.view, self.sort) != (view, sort) {
            self.view = view;
            self.sort = sort;
            cx.notify();
        }
    }

    fn change_layout(&mut self, view: HostsTabView, sort: HostsTableSort, cx: &mut Context<Self>) {
        if (self.view, self.sort) == (view, sort) {
            return;
        }
        self.view = view;
        self.sort = sort;
        cx.emit(HostsLayoutChanged { view, sort });
        cx.notify();
    }

    fn read_hosts(&mut self, cx: &mut Context<Self>) {
        let sidebar = self.sidebar.read(cx);
        let catalog = &sidebar.catalog;
        let ssh = &catalog.ssh;
        let groups = group_managed_hosts(
            &ssh.hosts,
            &catalog.profiles,
            &ssh.files,
            Some(&ssh.path),
            "",
        );
        let folders = &sidebar.folders;
        let order = |key: &str| folders.folder_order(key);
        let tree = build_host_tree(
            &groups,
            &BuildOptions {
                known_folders: &folders.empty_folders,
                folder_order: Some(&order),
            },
        );
        let all: Vec<ManagedHost> = groups.into_iter().flat_map(|group| group.hosts).collect();
        let by_key: HashMap<String, ManagedHost> =
            all.iter().map(|host| (host.key(), host.clone())).collect();
        let rows = all
            .iter()
            .map(|host| (host.key(), hosts_table_row(host, Some(&catalog.profiles))))
            .collect();
        self.hosts = Hosts {
            sections: host_sections(&tree),
            tree,
            all,
            by_key,
            rows,
        };
        self.now = chrono::Utc::now().timestamp_millis();
        // A kind whose last host is gone must not keep hiding everything.
        self.kind = settled_kind_filter(self.kind, &host_kind_counts(&self.hosts.all));
        // A deleted host simply drops out of the selection.
        let by_key = &self.hosts.by_key;
        self.selection.retain(|key| by_key.contains_key(key));
        self.match_query(cx);
    }

    fn match_query(&mut self, cx: &App) {
        let catalog = &self.sidebar.read(cx).catalog;
        let ssh = &catalog.ssh;
        self.matching = matching_host_keys(
            &ssh.hosts,
            &catalog.profiles,
            &ssh.files,
            Some(&ssh.path),
            &normalize_hosts_query(&self.query),
        );
    }

    fn on_search_event(
        &mut self,
        _: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Change => {
                let text = self.search.read(cx).value().to_string();
                if text != self.query {
                    self.query = text;
                    self.match_query(cx);
                    cx.notify();
                }
            }
            InputEvent::PressEnter { .. } => self.on_search_enter(window, cx),
            _ => {}
        }
    }

    fn set_query(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |state, cx| {
            state.set_value(text.to_string(), window, cx)
        });
        self.query = text.to_string();
        self.match_query(cx);
        cx.notify();
    }

    /// Enter in the search box: the best match, else a quick-connect target.
    fn on_search_enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let needle = normalize_hosts_query(&self.query);
        if let Some(host) = best_managed_host_match(&self.hosts.all, &needle) {
            cx.emit(SidebarEvent::OpenHost {
                host: host.clone(),
                new_session: false,
                repeat: false,
                anchor: None,
            });
        } else if is_quick_connect_target(&self.query) {
            cx.emit(SidebarEvent::QuickConnect(self.query.trim().to_string()));
        } else {
            return;
        }
        self.set_query("", window, cx);
    }

    fn clear_selection(&mut self, cx: &mut Context<Self>) {
        if !self.selection.is_empty() || self.anchor.is_some() {
            self.selection.clear();
            self.anchor = None;
            cx.notify();
        }
    }

    fn selected_hosts(&self) -> Vec<ManagedHost> {
        self.selection
            .iter()
            .filter_map(|key| self.hosts.by_key.get(key).cloned())
            .collect()
    }

    /// The roving tab stop: the focused host while it is shown, else the first.
    fn tab_stop(&self) -> Option<String> {
        self.focused_key
            .clone()
            .filter(|key| self.ordered_keys.contains(key))
            .or_else(|| self.ordered_keys.first().cloned())
    }

    /// The sidebar's click rules: Ctrl/Cmd-click toggles, Shift-click selects a
    /// range, and a plain click connects — or selects, where hosts open on a
    /// double-click. A host with tabs in this window lists them first.
    pub(crate) fn activate(
        &mut self,
        host: &ManagedHost,
        gesture: HostActivation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = host.key();
        let open_gesture = self.sidebar.read(cx).open_gesture;
        self.focused_key = Some(key.clone());
        window.focus(&self.list_focus, cx);
        match host_click_outcome(gesture, open_gesture, !self.selection.is_empty()) {
            HostClickOutcome::Toggle => {
                if !self.selection.remove(&key) {
                    self.selection.insert(key.clone());
                }
                self.anchor = Some(key);
            }
            HostClickOutcome::Extend => {
                let from = self.anchor.get_or_insert_with(|| key.clone()).clone();
                self.selection = range_of(&self.ordered_keys, &from, &key);
            }
            HostClickOutcome::Select => {
                self.anchor = Some(key.clone());
                self.selection = Selection::from([key]);
            }
            HostClickOutcome::Open => {
                if gesture.clicks.unwrap_or(0) > 0 {
                    self.anchor = Some(key.clone());
                }
                // The sessions menu opens beside the host (`placement="right"`).
                let anchor = self
                    .boxes
                    .items
                    .borrow()
                    .get(&key)
                    .map(|rect| point(px(rect.right()), px(rect.top)));
                cx.emit(SidebarEvent::OpenHost {
                    host: host.clone(),
                    new_session: gesture.new_session,
                    repeat: gesture.repeat && open_gesture == SidebarOpenGesture::Click,
                    anchor,
                });
            }
            HostClickOutcome::Ignore => {}
        }
        cx.notify();
    }

    /// The header's checkbox: select every host shown, or let go of them all.
    pub(crate) fn toggle_all(&mut self, cx: &mut Context<Self>) {
        let all = self
            .ordered_keys
            .iter()
            .all(|key| self.selection.contains(key));
        self.selection = if all {
            Selection::new()
        } else {
            self.ordered_keys.iter().cloned().collect()
        };
        cx.notify();
    }

    pub(crate) fn sort_by(&mut self, sort: HostsTableSort, cx: &mut Context<Self>) {
        self.change_layout(self.view, sort, cx);
    }

    pub(crate) fn toggle_selected(&mut self, key: &str, cx: &mut Context<Self>) {
        if !self.selection.remove(key) {
            self.selection.insert(key.to_string());
        }
        self.anchor = Some(key.to_string());
        cx.notify();
    }

    pub(crate) fn open_menu(
        &mut self,
        host: &ManagedHost,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.menu = Some((host.clone(), position));
        cx.notify();
    }

    fn focus_key(&mut self, key: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = key else {
            return;
        };
        self.scroll_into_view(&key);
        self.focused_key = Some(key);
        window.focus(&self.list_focus, cx);
        cx.notify();
    }

    /// Scroll just enough to show a host painted last frame.
    fn scroll_into_view(&self, key: &str) {
        let Some(rect) = self.boxes.items.borrow().get(key).copied() else {
            return;
        };
        let viewport = css_rect(self.scroll.bounds());
        let offset = self.scroll.offset();
        let mut y = muxus_ui::zoom::unzoom(offset.y);
        if rect.top < viewport.top {
            y += viewport.top - rect.top;
        } else if rect.bottom() > viewport.bottom() {
            y -= rect.bottom() - viewport.bottom();
        } else {
            return;
        }
        self.scroll.set_offset(point(offset.x, px(y.min(0.))));
    }

    fn on_list_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        let command = modifiers.control || modifiers.platform;
        let key = keystroke.key.as_str();
        if command && !modifiers.alt && !modifiers.shift && key == "a" {
            self.selection = self.ordered_keys.iter().cloned().collect();
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if key == "escape" {
            if self.selection.is_empty() {
                return;
            }
            cx.stop_propagation();
            self.clear_selection(cx);
            return;
        }
        let tab_stop = self.tab_stop();
        if key == "delete" && !command {
            let targets = if self.selection.is_empty() {
                tab_stop
                    .and_then(|key| self.hosts.by_key.get(&key).cloned())
                    .into_iter()
                    .collect()
            } else {
                self.selected_hosts()
            };
            if targets.is_empty() {
                return;
            }
            cx.stop_propagation();
            cx.emit(SidebarEvent::Action(SidebarAction::DeleteHosts(targets)));
            return;
        }
        if command || modifiers.alt {
            return;
        }
        let Some(current) = tab_stop else {
            return;
        };
        if matches!(key, "enter" | "space") {
            // A focused card is a button: Enter and Space click it, with no click count.
            let Some(host) = self.hosts.by_key.get(&current).cloned() else {
                return;
            };
            cx.stop_propagation();
            self.activate(
                &host,
                HostActivation {
                    new_session: modifiers.shift,
                    repeat: false,
                    clicks: Some(0),
                    toggle_selection: false,
                    extend_selection: modifiers.shift,
                },
                window,
                cx,
            );
            return;
        }
        let Some(pressed) = NavKey::from_key(key) else {
            return;
        };
        let items = self.boxes.items.borrow().clone();
        let Some(next) = neighbour_key(
            pressed,
            &current,
            &self.ordered_keys,
            |key| items.get(key).copied(),
            self.view,
        ) else {
            return;
        };
        cx.stop_propagation();
        if modifiers.shift {
            let from = self.anchor.get_or_insert(current).clone();
            self.selection = range_of(&self.ordered_keys, &from, &next);
        }
        self.focus_key(Some(next), window, cx);
    }

    /// The drag starts: what it picks up (the grabbed host, or the selection it
    /// is part of); returns the preview's text.
    pub(crate) fn start_drag(&mut self, key: &str, cx: &mut Context<Self>) -> Option<String> {
        let section = self
            .hosts
            .sections
            .iter()
            .find(|section| section.hosts.iter().any(|host| host.key() == key))?;
        let host = section.hosts.iter().find(|host| host.key() == key)?.clone();
        let label = host.display_name().to_string();
        let row = VisibleNode {
            node: RowNode::Host {
                host,
                parent_key: section.key.clone(),
            },
            key: key.to_string(),
            depth: 0,
            level: 1,
            pos_in_set: 1,
            set_size: 1,
            expanded: None,
            rail_color: None,
            ancestors: Arc::from([]),
        };
        let source = drag_source_for_row(&row, &self.hosts.tree, &self.selection)?;
        let text = match &source {
            DragSource::Host { hosts } if hosts.len() > 1 => format!("{} hosts", hosts.len()),
            _ => label,
        };
        SharedHostDrag::set(Some(source), cx);
        cx.notify();
        Some(text)
    }

    fn clear_target(&mut self) {
        self.target = None;
        self.indicator = None;
    }

    fn drag_over(&mut self, event: &DragMoveEvent<DraggedTreeRow>, cx: &mut Context<Self>) {
        let source = SharedHostDrag::source(cx);
        let hosts_dragged = matches!(source, Some(DragSource::Host { .. }));
        let position = event.event.position;
        if !hosts_dragged || !self.droppable || !event.bounds.contains(&position) {
            if self.target.is_some() {
                self.clear_target();
                cx.notify();
            }
            return;
        }
        let source = source.expect("checked above");
        let (x, y) = (
            muxus_ui::zoom::unzoom(position.x),
            muxus_ui::zoom::unzoom(position.y),
        );
        // A drag does not scroll the list it is over by itself.
        let bounds = css_rect(event.bounds);
        let offset = self.scroll.offset();
        let step = if y < bounds.top + SCROLL_EDGE {
            SCROLL_STEP
        } else if y > bounds.bottom() - SCROLL_EDGE {
            -SCROLL_STEP
        } else {
            0.
        };
        if step != 0. {
            let max = muxus_ui::zoom::unzoom(self.scroll.max_offset().y);
            let next = (muxus_ui::zoom::unzoom(offset.y) + step).clamp(-max, 0.);
            self.scroll.set_offset(point(offset.x, px(next)));
        }
        let Some(content) = self.boxes.content.get() else {
            return;
        };
        let sections_rects = self.boxes.sections.borrow();
        let item_rects = self.boxes.items.borrow();
        let boxes: Vec<SectionBoxes> = self
            .drawn
            .iter()
            .filter_map(|(key, hosts)| {
                Some(SectionBoxes {
                    key: key.clone(),
                    rect: *sections_rects.get(key)?,
                    items: hosts
                        .iter()
                        .filter_map(|host| Some((host.clone(), *item_rects.get(host)?)))
                        .collect(),
                })
            })
            .collect();
        drop((sections_rects, item_rects));
        let layout = match self.view {
            HostsTabView::Cards => HostsLayout::Cards,
            HostsTabView::Table => HostsLayout::Rows,
        };
        let hit = hit_test(&boxes, (content.left, content.top), x, y, layout);
        let section = hit.as_ref().and_then(|hit| {
            self.hosts
                .sections
                .iter()
                .find(|section| section.key == hit.target.section_key)
        });
        let (Some(hit), Some(section)) = (hit, section) else {
            if self.target.is_some() {
                self.clear_target();
                cx.notify();
            }
            return;
        };
        if !can_drop_on_section(&source, section) {
            if self.target.is_some() {
                self.clear_target();
                cx.notify();
            }
            return;
        }
        if self.target.as_ref() == Some(&hit.target) {
            return;
        }
        // Where the hosts already are there is nothing to announce.
        self.indicator = plan_section_drop(&source, section, &hit.target)
            .is_some()
            .then_some(hit.indicator)
            .flatten();
        self.target = Some(hit.target);
        cx.notify();
    }

    fn finish_drop(&mut self, cx: &mut Context<Self>) {
        let source = SharedHostDrag::source(cx);
        let target = self.target.take();
        self.indicator = None;
        SharedHostDrag::set(None, cx);
        cx.notify();
        let (Some(source), Some(target)) = (source, target) else {
            return;
        };
        let Some(section) = self
            .hosts
            .sections
            .iter()
            .find(|section| section.key == target.section_key)
        else {
            return;
        };
        if let Some(plan) = plan_section_drop(&source, section, &target) {
            cx.emit(SidebarEvent::Action(SidebarAction::DropHosts(HostDrop {
                host_keys: plan.host_keys,
                path: plan.path,
                order: plan.order,
            })));
        }
    }

    fn render_menu(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (host, position) = self.menu.clone()?;
        let key = host.key();
        let (profiles, live_environments) = {
            let sidebar = self.sidebar.read(cx);
            (
                sidebar.catalog.profiles.clone(),
                sidebar.environment_marks.live.clone(),
            )
        };
        // Moving up or down swaps the host with its neighbour in its folder.
        let section = self
            .hosts
            .sections
            .iter()
            .find(|section| section.hosts.iter().any(|candidate| candidate.key() == key));
        let move_by = |delta: isize| -> Option<SidebarAction> {
            if !self.droppable {
                return None;
            }
            let mut keys: Vec<String> = section?.hosts.iter().map(ManagedHost::key).collect();
            let from = keys.iter().position(|candidate| candidate == &key)?;
            let to = usize::try_from(from as isize + delta).ok()?;
            if to >= keys.len() {
                return None;
            }
            keys.swap(from, to);
            Some(SidebarAction::DropHosts(HostDrop {
                host_keys: Vec::new(),
                path: None,
                order: keys,
            }))
        };
        let selected = if self.selection.contains(&key) {
            self.selected_hosts().len()
        } else {
            0
        };
        let targets = if selected > 1 {
            self.selected_hosts()
        } else {
            vec![host.clone()]
        };
        let spec = HostMenuSpec {
            move_up: move_by(-1),
            move_down: move_by(1),
            host,
            selected,
            targets,
            profiles: &profiles,
            live_environments: &live_environments,
        };
        let paper = host_menu_paper(spec, theme, cx);
        let view = cx.entity().downgrade();
        let dismiss = move |_: &mut Window, cx: &mut App| {
            let _ = view.update(cx, |this, cx| {
                this.menu = None;
                cx.notify();
            });
        };
        Some(muxus_ui::widgets::menu::popup(position, dismiss, paper).into_any_element())
    }
}

impl Render for HostsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        SharedHostDrag::settle(cx);
        let theme = *cx.theme();
        let p = theme.palette;
        let (writing, live) = {
            let sidebar = self.sidebar.read(cx);
            (sidebar.writing(), sidebar.live.clone())
        };

        let filter = HostsFilter {
            kind: self.kind,
            matching: self.matching.as_ref(),
        };
        let filtering = filter.is_filtering();
        let arranged = is_arranged_by_folder(self.view, self.sort);
        // Only the hosts' own order, whole, can take a drop that says where to go.
        self.droppable = !filtering && arranged && !writing;
        let shown = shown_sections(&self.hosts.sections, &filter);
        let sorted: Vec<HostsTableRow> = if arranged {
            Vec::new()
        } else {
            let rows: Vec<HostsTableRow> = self
                .hosts
                .all
                .iter()
                .filter(|host| filter.shows(host))
                .filter_map(|host| self.hosts.rows.get(&host.key()).cloned())
                .collect();
            sort_hosts_table_rows(&rows, self.sort)
        };
        let ordered_keys = if arranged {
            arranged_host_keys(&shown)
        } else {
            sorted.iter().map(|row| row.key.clone()).collect()
        };
        let source = SharedHostDrag::source(cx);
        let dragged: HashSet<String> = match &source {
            Some(DragSource::Host { hosts }) => {
                hosts.iter().map(|host| host.host_key.clone()).collect()
            }
            _ => HashSet::new(),
        };
        let dragging_here = !dragged.is_empty() && self.droppable;
        let rendered: Vec<&ShownSection<'_>> = rendered_sections(&shown, dragging_here);
        let drawn: Vec<(String, Vec<String>)> = rendered
            .iter()
            .map(|entry| {
                (
                    entry.section.key.clone(),
                    entry.hosts.iter().map(|host| host.key()).collect(),
                )
            })
            .collect();
        let total = self.hosts.all.len();
        let shown_count = ordered_keys.len();
        let all_selected =
            shown_count > 0 && ordered_keys.iter().all(|key| self.selection.contains(key));
        let some_selected = !self.selection.is_empty();
        let kind_counts = host_kind_counts(&self.hosts.all);
        let menu = self.render_menu(&theme, cx);
        let tab_stop = self
            .focused_key
            .clone()
            .filter(|key| ordered_keys.contains(key))
            .or_else(|| ordered_keys.first().cloned());
        let list_focused = self.list_focus.is_focused(window);

        let content_width = self.boxes.content.get().map_or(0., |rect| rect.width);
        let table = self.view == HostsTabView::Table;
        let columns = table_columns(content_width.max(TABLE_MIN_WIDTH));
        let item = |host: &ManagedHost, key: &str| HostItem {
            key: key.to_string(),
            host: host.clone(),
            live: live.get(key).copied(),
            selected: self.selection.contains(key),
            focused: list_focused && tab_stop.as_deref() == Some(key),
            dragging: dragged.contains(key),
        };

        // The toolbar.
        let search = div()
            .flex_grow(1.)
            .flex_shrink(1.)
            .flex_basis(px(240.))
            .max_w(px(360.))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "escape" if !this.query.is_empty() => {
                        cx.stop_propagation();
                        this.set_query("", window, cx);
                    }
                    "down" => {
                        cx.stop_propagation();
                        let first = this.ordered_keys.first().cloned();
                        this.focus_key(first, window, cx);
                    }
                    _ => {}
                }
            }))
            .child(
                FormField::input("hosts-search", &self.search)
                    .keep_placeholder()
                    .start(icon("Search", 20., p.action.active)),
            );
        let mut chips = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .min_w_0()
            .child(kind_chip(
                "kind-all",
                "All",
                total,
                self.kind.is_none(),
                &theme,
                cx.listener(|this, _, _, cx| {
                    this.kind = None;
                    cx.notify();
                }),
            ));
        for (kind, count) in &kind_counts {
            let kind = *kind;
            chips = chips.child(kind_chip(
                format!(
                    "kind-{}",
                    muxus_app::features::hosts_tab::table::host_kind_label(kind)
                ),
                muxus_app::features::hosts_tab::table::host_kind_label(kind),
                *count,
                self.kind == Some(kind),
                &theme,
                cx.listener(move |this, _, _, cx| {
                    this.kind = muxus_app::features::hosts_tab::sections::toggle_kind_filter(
                        this.kind, kind,
                    );
                    cx.notify();
                }),
            ));
        }
        let mut toolbar = div()
            .flex()
            .flex_none()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .px(px(20.))
            .pt(px(14.))
            .pb(px(10.))
            .child(search)
            .child(chips)
            .child(div().flex_1());
        if table && self.sort.column.is_some() {
            toolbar = toolbar.child(
                Button::new("hosts-arrange", "Arrange by folder")
                    .color(muxus_ui::widgets::ButtonColor::Inherit)
                    .tooltip(
                        "Back to the folders, in the sidebar's order, where rows can be dragged",
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.change_layout(this.view, DEFAULT_HOSTS_TABLE_SORT, cx)
                    })),
            );
        }
        toolbar = toolbar
            .child(
                div()
                    .flex()
                    .rounded(px(7.))
                    .border_1()
                    .border_color(p.divider)
                    .overflow_hidden()
                    .child(layout_toggle(
                        "hosts-cards",
                        "GridViewOutlined",
                        "Cards",
                        !table,
                        &theme,
                        cx.listener(|this, _, _, cx| {
                            this.change_layout(HostsTabView::Cards, this.sort, cx)
                        }),
                    ))
                    .child(layout_toggle(
                        "hosts-table",
                        "TableRowsOutlined",
                        "Table",
                        table,
                        &theme,
                        cx.listener(|this, _, _, cx| {
                            this.change_layout(HostsTabView::Table, this.sort, cx)
                        }),
                    )),
            )
            .child(
                Button::new("hosts-add", "Add host")
                    .outlined()
                    .start_icon("Add")
                    .on_click(
                        cx.listener(|_, _, _, cx| cx.emit(SidebarEvent::AddHost { prefill: None })),
                    ),
            );

        // The list.
        let boxes = self.boxes.clone();
        boxes.sections.borrow_mut().clear();
        boxes.items.borrow_mut().clear();
        let content_probe = {
            let boxes = boxes.clone();
            canvas(
                move |bounds, _, _| boxes.content.set(Some(css_rect(bounds))),
                |_, _, _, _| {},
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full()
        };
        let mut content = div().relative().flex().flex_col().child(content_probe);
        if table {
            content = content.min_w(px(TABLE_MIN_WIDTH)).child(table_header(
                self.sort,
                all_selected,
                some_selected,
                &columns,
                &theme,
                cx,
            ));
        }
        if arranged {
            let card_columns = card_columns(content_width);
            for entry in &rendered {
                let section = entry.section;
                let accepting = dragging_here
                    && self.target.as_ref().map(|t| &t.section_key) == Some(&section.key);
                let style = self
                    .sidebar
                    .read(cx)
                    .folders
                    .folder_style(&section.key)
                    .cloned();
                let mut block = div()
                    .relative()
                    .flex()
                    .flex_col()
                    .child(probe(&boxes, section.key.clone(), true))
                    .child(section_heading(
                        section,
                        entry.hosts.len(),
                        style.as_ref(),
                        accepting,
                        table,
                        &theme,
                    ));
                if table {
                    for host in &entry.hosts {
                        let key = host.key();
                        if let Some(row) = self.hosts.rows.get(&key) {
                            block = block.child(
                                item(host, &key)
                                    .table_row(row, self.now, &columns, &boxes, &theme, cx),
                            );
                        }
                    }
                    if entry.hosts.is_empty() {
                        block = block.child(DropHint { accepting }.render(&theme));
                    }
                } else {
                    block = block.pt(px(8.)).pb(px(4.));
                    let mut grid = div().grid().grid_cols(card_columns as u16).gap(px(8.));
                    for host in &entry.hosts {
                        let key = host.key();
                        grid = grid.child(item(host, &key).card(&boxes, &theme, cx));
                    }
                    if entry.hosts.is_empty() {
                        grid = div().child(DropHint { accepting }.render(&theme));
                    }
                    block = block.child(grid);
                }
                content = content.child(block);
            }
        } else {
            for row in &sorted {
                content = content.child(
                    item(&row.host, &row.key)
                        .table_row(row, self.now, &columns, &boxes, &theme, cx),
                );
            }
        }
        if let Some(indicator) = self.indicator.filter(|_| dragging_here) {
            let primary = p.primary.main;
            content = content.child(
                div()
                    .absolute()
                    .left(px(indicator.left))
                    .top(px(indicator.top))
                    .w(px(indicator.width))
                    .h(px(indicator.height))
                    .rounded(px(2.))
                    .bg(primary)
                    .shadow(vec![muxus_ui::gpui_kit::BoxShadow {
                        color: muxus_ui::color::alpha(primary, 0.55),
                        offset: point(px(0.), px(0.)),
                        blur_radius: px(8.),
                        spread_radius: px(0.),
                        inset: false,
                    }]),
            );
        }
        if total == 0 {
            content = content.child(empty_state(
                "No saved hosts yet.",
                Some("Add your first host".into()),
                None,
                &theme,
                cx,
            ));
        } else if shown_count == 0 {
            let typed = self.query.trim().to_string();
            content = content.child(empty_state(
                "No hosts match.",
                (!typed.is_empty()).then(|| format!("Add “{typed}”")),
                Some(typed),
                &theme,
                cx,
            ));
        }

        self.ordered_keys = ordered_keys;
        self.drawn = drawn;

        let scroller = div()
            .id("hosts-tab-scroll")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .track_focus(&self.list_focus)
            .on_key_down(cx.listener(Self::on_list_key))
            // A click beside the hosts lets go of a selection, as in a file manager.
            .on_click(cx.listener(|this, _, _, cx| this.clear_selection(cx)))
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<DraggedTreeRow>, _, cx| {
                    this.drag_over(event, cx)
                }),
            )
            .on_drop(cx.listener(|this, _: &DraggedTreeRow, _, cx| this.finish_drop(cx)))
            .px(px(20.))
            .pb(px(20.))
            .child(content);

        let mut root = div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.background_default)
            .child(toolbar)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(scroller)
                    .child(scrollbar::vertical(&self.scroll, &theme)),
            );
        let selected = self.selected_hosts();
        if let Some(bar) = selection_bar(selected, &theme, cx, |this, cx| this.clear_selection(cx))
        {
            root = root.child(div().flex_none().bg(p.sidebar).child(bar));
        }
        root.children(menu)
    }
}

/// `repeat(auto-fill, minmax(212px, 1fr))` with 8px gaps.
fn card_columns(width: f32) -> usize {
    if width <= 0. {
        return 1;
    }
    (((width + 8.) / (212. + 8.)).floor() as usize).max(1)
}

fn empty_state(
    title: &'static str,
    action: Option<String>,
    prefill: Option<String>,
    theme: &Theme,
    cx: &mut Context<HostsView>,
) -> AnyElement {
    let p = theme.palette;
    let body2 = theme.typography.body2;
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(12.))
        .py(px(48.))
        .child(icon("DnsOutlined", 36., p.text.disabled))
        .child(
            paragraph(title)
                .size(body2.size)
                .line_height(body2.line_height)
                .color(p.text.secondary)
                .center(),
        )
        .children(action.map(|action| {
            Button::new("hosts-empty-add", action)
                .outlined()
                .start_icon("Add")
                .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    cx.emit(SidebarEvent::AddHost {
                        prefill: prefill.clone(),
                    })
                }))
        }))
        .into_any_element()
}

/// A right-click opens the host's menu where it landed.
pub(crate) fn menu_on_right_click(
    host: ManagedHost,
    cx: &mut Context<HostsView>,
) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
    cx.listener(move |this, event: &MouseDownEvent, _, cx| {
        cx.stop_propagation();
        this.open_menu(&host, event.position, cx);
    })
}

/// A middle-click opens another session; it never lists the open ones.
pub(crate) fn open_on_middle_click(
    host: ManagedHost,
    cx: &mut Context<HostsView>,
) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
    cx.listener(move |this, _: &MouseDownEvent, window, cx| {
        cx.stop_propagation();
        this.activate(
            &host,
            HostActivation {
                new_session: true,
                ..Default::default()
            },
            window,
            cx,
        );
    })
}

/// A left click with the sidebar's rules.
pub(crate) fn activate_on_click(
    host: ManagedHost,
    cx: &mut Context<HostsView>,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    cx.listener(move |this, event: &ClickEvent, window, cx| {
        cx.stop_propagation();
        let modifiers = event.modifiers();
        let clicks = event.click_count() as u32;
        this.activate(
            &host,
            HostActivation {
                new_session: false,
                repeat: clicks > 1,
                clicks: Some(clicks),
                toggle_selection: modifiers.control || modifiers.platform,
                extend_selection: modifiers.shift,
            },
            window,
            cx,
        );
    })
}

/// A card or row can be picked up; it brings the selection it is part of.
pub(crate) fn draggable<E: StatefulInteractiveElement>(
    element: E,
    key: String,
    cx: &mut Context<HostsView>,
) -> E {
    let view = cx.entity().downgrade();
    element.on_drag(DraggedTreeRow { key }, move |row, _, _, cx: &mut App| {
        let text = view
            .update(cx, |this, cx| this.start_drag(&row.key, cx))
            .ok()
            .flatten()
            .unwrap_or_default();
        cx.new(|_| DragPreview::new(text))
    })
}
