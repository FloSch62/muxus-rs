//! Tabs on the move (`TabStrip.tsx`, `useTabDrop.ts`, `useTabViewport.ts`, `tab-drag.ts`,
//! `tab-transfer.ts`, `electron/src/tab-detach.ts`): a dragged tab resorts a pane's own row
//! live and shows where it would land in another pane or in a row of the shared strip; let go
//! outside the window, it moves to the Muxus window under the pointer, or to a window of its
//! own; tabs slide to their new places when the order changes; and a row scrolls its active
//! tab into view.
//!
//! A drag never leaves the window it started in (the pointer stays grabbed
//! by it), so the window under the pointer is found from the window bounds.
//! Wayland does not tell a window where it is on the screen: there a tab let
//! go outside its window always gets a window of its own.

use std::collections::HashMap;
use std::time::Instant;

use muxus_app::features::notices::tab_strip::{
    SLIDE_SETTLE, ScreenRect, TabScrollState, TabSlides, point_inside_any_window, scroll_row_by,
    should_detach_tab_drag,
};
use muxus_app::state::tab_groups::group_key;
use muxus_app::state::tab_strip::{GROUP_PADDING, RowLayout, TAB_SCROLL_EDGE, reveal_scroll};
use muxus_app::state::tab_views::{view_of_pane, view_of_tab};
use muxus_app::state::tabs::{Edge, TabPatch, TerminalTab};
use muxus_app::state::workspace_layout::flatten_pane_layout;
use muxus_ui::gpui_kit::{
    AnyElement, Bounds, Context, DispatchPhase, Entity, IntoElement, MouseButton, MouseUpEvent,
    Pixels, Point, ScrollHandle, Styled, Window, canvas, point, px,
};

use crate::ui::shell::AppShell;
use crate::ui::strip::RowContext;

/// Where a dragged tab would land.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabDropIndicator {
    pub pane_id: String,
    /// Beside this tab, or past the row's last tab (`None`).
    pub target: Option<String>,
    pub edge: Edge,
    /// Beside the whole group `target` is in front of, rather than beside that tab.
    pub group: bool,
}

/// A tab between two others is close enough to either to mean the place between them.
const BETWEEN_TABS: f32 = 6.;
/// How far a row scrolls with each move of a tab dragged at one of its ends.
const DRAG_SCROLL: f32 = 18.;

/// The window's tabs in motion.
#[derive(Default)]
pub struct TabMotion {
    /// The tab being dragged, from the moment the drag starts until the button is let go.
    pub dragging: Option<String>,
    /// The drag started on the name of a group: it moves the group, not the tab in front of it.
    pub group: bool,
    /// The insertion line: where the dragged tab would land.
    pub drop: Option<TabDropIndicator>,
    /// The insertion line as it was when the button was let go, for the row that takes the drop.
    landing: Option<TabDropIndicator>,
    /// Each pane's slides (FLIP).
    pub slides: HashMap<String, TabSlides>,
    /// Live resorting waits for the slides to settle until then.
    pub settle_until: Option<Instant>,
    /// What each strip last scrolled into view: its active tab and order.
    revealed: HashMap<String, String>,
}

/// The window's width in CSS px, without the frame's shadow margin.
pub fn viewport_width(window: &Window) -> f32 {
    let inset = window.client_inset().map_or(0., f32::from);
    muxus_ui::zoom::unzoom(window.viewport_size().width) - 2. * inset
}

impl AppShell {
    /// Take a pane's order for this frame; tabs that moved start sliding.
    /// `true` while slides still run (the window asks for another frame).
    pub fn update_tab_slides(&mut self, pane_id: &str, order: Vec<(String, f32)>) -> bool {
        let now = Instant::now();
        let slides = self
            .tab_motion
            .slides
            .entry(pane_id.to_string())
            .or_default();
        if slides.update(order, now) {
            self.tab_motion.settle_until = Some(now + SLIDE_SETTLE);
        }
        slides.running(now)
    }

    /// A tab's offset from its slot while it slides.
    pub fn tab_slide_offset(&self, pane_id: &str, tab_id: &str) -> f32 {
        self.tab_motion
            .slides
            .get(pane_id)
            .map_or(0., |slides| slides.offset(tab_id, Instant::now()))
    }

    /// `revealTab`: when a row's active tab, its order or its room changed, scroll the row so
    /// the active tab shows with room to spare. While that tab's group has its tabs folded away
    /// the name of the group is what is kept in view (`groupHeaderRef`). `available` is the
    /// row without its buttons.
    pub(crate) fn reveal_active_tab(
        &mut self,
        ctx: &RowContext,
        row: &RowLayout,
        current_group: Option<&str>,
        available: f32,
        scroll: &ScrollHandle,
    ) {
        let Some(active) = ctx.active_id.as_deref() else {
            return;
        };
        let (left, width, inset) = match row.tab(active) {
            Some(slot) => {
                // A name that stays in sight covers the start of its group's tabs.
                let inset = row
                    .group_of(active)
                    .filter(|group| group.sticky)
                    .map_or(0., |group| group.header + 4.);
                (slot.left, slot.width, inset)
            }
            None => {
                let group = current_group
                    .and_then(|front| row.groups.iter().find(|group| group.front == front));
                let Some(group) = group else {
                    return;
                };
                (group.left + GROUP_PADDING, group.header, 0.)
            }
        };
        let order: Vec<&str> = row.tabs.iter().map(|slot| slot.id.as_str()).collect();
        let key = format!(
            "{active}\n{left}\n{width}\n{available}\n{}",
            order.join("\n")
        );
        if self.tab_motion.revealed.get(&ctx.key) == Some(&key) {
            return;
        }
        // Not laid out yet: try again next frame.
        if muxus_ui::zoom::unzoom(scroll.bounds().size.width) <= 0. {
            return;
        }
        self.tab_motion.revealed.insert(ctx.key.clone(), key);
        let scroll_left = -muxus_ui::zoom::unzoom(scroll.offset().x);
        if let Some(next) = reveal_scroll(scroll_left, available, left, width, inset) {
            // GPUI clamps the offset to the row once it is laid out.
            let offset = scroll.offset();
            scroll.set_offset(point(px(-next.max(0.)), offset.y));
        }
    }

    /// The drag of a tab started.
    pub fn tab_drag_started(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        self.tab_motion.dragging = Some(tab_id.to_string());
        self.tab_motion.group = false;
        self.tab_motion.landing = None;
        cx.notify();
    }

    /// The drag of a group started, by its name: the tab it has in front stands for it
    /// (`tabDragHandlers(front, { group })`).
    pub(crate) fn group_drag_started(&mut self, front: &str, cx: &mut Context<Self>) {
        self.tab_drag_started(front, cx);
        self.tab_motion.group = true;
    }

    /// The row a pane's tabs stand in, as its scroll, its slides and its layout are kept: its
    /// tab view with the one shared strip, else the pane.
    pub(crate) fn row_of_pane(&self, pane_id: &str) -> String {
        if self.tabs.is_grouped()
            && let Some(view) = view_of_pane(&self.tabs.tab_views, pane_id)
        {
            return view.id.clone();
        }
        pane_id.to_owned()
    }

    /// The tabs a row shows, in order, as it was laid out last.
    fn row_tabs(&self, row: &str, pane_id: &str) -> Vec<String> {
        match self.strip.rows.get(row) {
            Some(layout) => layout.tabs.iter().map(|slot| slot.id.clone()).collect(),
            None => self
                .tabs
                .pane_tabs(pane_id)
                .into_iter()
                .map(|tab| tab.id.clone())
                .collect(),
        }
    }

    /// `stripDrop` for a tab of this window over a row of the shared strip: the tab or the
    /// group it would stand beside, and on which side. Among the tabs of its own host it stands
    /// beside a tab; over another host's group, the whole group moves beside that one. The
    /// middle of a tab, which places a tab in that tab's split, is not offered yet.
    fn strip_drop(
        &self,
        row: &str,
        pane_id: &str,
        dragged: &TerminalTab,
        position: Point<Pixels>,
    ) -> Option<(Option<String>, Edge, bool)> {
        let headers = self.tabs.group_headers;
        let listed = self.row_tabs(row, pane_id);
        let bounds = self.geometry.tabs.borrow();
        let slack = px(BETWEEN_TABS);
        let near = |area: &Bounds<Pixels>, slack: Pixels| {
            position.x >= area.left() - slack && position.x <= area.right() + slack
        };
        let side = |area: &Bounds<Pixels>| {
            if position.x < area.center().x {
                Edge::Before
            } else {
                Edge::After
            }
        };
        let empty = Vec::new();
        let spots = self.strip.spots.get(row).unwrap_or(&empty);
        let header = spots
            .iter()
            .find(|spot| spot.header.get().is_some_and(|area| near(&area, px(0.))));
        let mut field = spots
            .iter()
            .find(|spot| spot.field.get().is_some_and(|area| near(&area, px(0.))));
        // A name that stays in sight lies over the tabs that scroll under it.
        let mut item = match header {
            Some(_) => None,
            None => listed
                .iter()
                .find(|id| bounds.get(*id).is_some_and(|area| near(area, px(0.)))),
        };
        // The few pixels between tabs are a natural place to drop: the nearest boundary
        // counts there, rather than the end of the row.
        if item.is_none() && header.is_none() {
            let in_group =
                |id: &String, key: &str| self.tabs.tab(id).is_some_and(|tab| group_key(tab) == key);
            match field {
                Some(spot) => {
                    item = listed.iter().find(|id| {
                        in_group(id, &spot.key)
                            && bounds.get(*id).is_some_and(|area| near(area, slack))
                    });
                }
                None => {
                    field = spots
                        .iter()
                        .find(|spot| spot.field.get().is_some_and(|area| near(&area, slack)));
                    if field.is_none() {
                        item = listed.iter().find(|id| {
                            !spots.iter().any(|spot| in_group(id, &spot.key))
                                && bounds.get(*id).is_some_and(|area| near(area, slack))
                        });
                    }
                }
            }
        }
        // A tab of another tab view: dropped here, it changes rows.
        let own = view_of_tab(&self.tabs.tab_views, &dragged.id).map(|view| view.id.as_str());
        let foreign = own != Some(row);
        if let Some(spot) = field
            && spot.key != group_key(dragged)
        {
            let area = header
                .and_then(|spot| spot.header.get())
                .or_else(|| spot.field.get())?;
            return Some((Some(spot.front.clone()), side(&area), true));
        }
        // A group dragged by its name has no place among its own tabs, nor after itself.
        if self.tab_motion.group
            && (field.is_some()
                || (item.is_none() && spots.last().is_some_and(|spot| spot.front == dragged.id)))
        {
            return None;
        }
        let mut edge = item.and_then(|id| bounds.get(id)).map_or(Edge::After, side);
        let mut target = item.cloned();
        if target.is_none()
            && let Some(spot) = field
        {
            target = Some(spot.first.clone());
            edge = Edge::Before;
        }
        if !foreign {
            if target.as_deref() == Some(dragged.id.as_str()) {
                return None;
            }
            let onto = target.as_deref().and_then(|id| self.tabs.tab(id));
            // A pinned tab stays among the pinned ones, and the others among theirs.
            if let Some(onto) = onto
                && !(headers && group_key(dragged) != group_key(onto))
                && dragged.pinned != onto.pinned
            {
                return None;
            }
            if onto.is_none() && dragged.pinned && !headers {
                let last_pinned = listed
                    .iter()
                    .rev()
                    .find(|id| self.tabs.tab(id).is_some_and(|tab| tab.pinned))?;
                if *last_pinned == dragged.id {
                    return None;
                }
                target = Some(last_pinned.clone());
            }
        }
        Some((target, edge, false))
    }

    fn set_tab_drop(&mut self, drop: Option<TabDropIndicator>, cx: &mut Context<Self>) {
        if self.tab_motion.drop != drop {
            self.tab_motion.drop = drop;
            cx.notify();
        }
    }

    /// A dragged tab moved over a row of tabs (`onDragOver` of `useTabDrop`). In a pane's own
    /// row a tab of that pane resorts the row live, browser style, the moving tab being its own
    /// indicator; everywhere else the insertion line shows where it would land.
    pub fn tab_dragged_over(
        &mut self,
        pane_id: &str,
        dragged_id: &str,
        position: Point<Pixels>,
        strip: Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if !strip.contains(&position) {
            if self
                .tab_motion
                .drop
                .as_ref()
                .is_some_and(|drop| drop.pane_id == pane_id)
            {
                self.set_tab_drop(None, cx);
            }
            return;
        }
        let Some(dragged) = self.tabs.tab(dragged_id).cloned() else {
            return;
        };
        let row = self.row_of_pane(pane_id);
        // A row too full for its tabs scrolls under a tab held at one of its ends.
        if let Some(scroll) = self.tab_scroll.get(&row)
            && TabScrollState::of(scroll).overflow
        {
            let shown = scroll.bounds();
            let edge = px(TAB_SCROLL_EDGE);
            if position.x < shown.left() + edge {
                scroll_row_by(scroll, -DRAG_SCROLL);
                cx.notify();
            } else if position.x > shown.right() - edge {
                scroll_row_by(scroll, DRAG_SCROLL);
                cx.notify();
            }
        }
        if self.tabs.is_grouped() {
            let drop =
                self.strip_drop(&row, pane_id, &dragged, position)
                    .map(|(target, edge, group)| TabDropIndicator {
                        pane_id: pane_id.to_string(),
                        target,
                        edge,
                        group,
                    });
            self.set_tab_drop(drop, cx);
            return;
        }
        let same_pane = dragged.pane_id == pane_id;
        let settled = self
            .tab_motion
            .settle_until
            .is_none_or(|until| Instant::now() >= until);
        let hovered = {
            let bounds = self.geometry.tabs.borrow();
            self.tabs.pane_tabs(pane_id).into_iter().find_map(|tab| {
                let tab_bounds = bounds.get(&tab.id)?;
                tab_bounds.contains(&position).then(|| {
                    let edge = if position.x < tab_bounds.center().x {
                        Edge::Before
                    } else {
                        Edge::After
                    };
                    (tab.id.clone(), tab.pinned, edge)
                })
            })
        };
        match hovered {
            Some((target, pinned, edge)) => {
                if same_pane {
                    // A pinned tab stays among the pinned ones, and the others among theirs.
                    if dragged.pinned != pinned {
                        return;
                    }
                    self.set_tab_drop(None, cx);
                    if target != dragged.id
                        && settled
                        && self.tabs.reorder_tab(&dragged.id, &target, edge)
                    {
                        self.tabs_changed(cx);
                    }
                } else {
                    self.set_tab_drop(
                        Some(TabDropIndicator {
                            pane_id: pane_id.to_string(),
                            target: Some(target),
                            edge,
                            group: false,
                        }),
                        cx,
                    );
                }
            }
            None if same_pane => {
                self.set_tab_drop(None, cx);
                // Hovering past the last tab sends a same-strip drag to the end of its group.
                let past_last = self
                    .tabs
                    .pane_tabs(pane_id)
                    .last()
                    .and_then(|tab| self.geometry.tabs.borrow().get(&tab.id).copied())
                    .is_some_and(|last| position.x >= last.right());
                if past_last
                    && settled
                    && self
                        .tabs
                        .move_tab_to_pane(&dragged.id, pane_id, None, Edge::After)
                {
                    self.tabs_changed(cx);
                }
            }
            None => self.set_tab_drop(
                Some(TabDropIndicator {
                    pane_id: pane_id.to_string(),
                    target: None,
                    edge: Edge::After,
                    group: false,
                }),
                cx,
            ),
        }
    }

    /// A tab was dropped on a row: beside `target`, or at the row's end. A row of the shared
    /// strip takes it where its insertion line was (`dropTab`).
    pub fn drop_tab(
        &mut self,
        tab_id: &str,
        pane_id: &str,
        target: Option<&str>,
        edge: Edge,
        cx: &mut Context<Self>,
    ) {
        let shown = self.tab_motion.drop.take();
        let landing = shown.or_else(|| self.tab_motion.landing.take());
        if self.tabs.is_grouped() {
            let place = landing.filter(|place| place.pane_id == pane_id);
            // Past the last tab: after the last of the row.
            let target = place.as_ref().and_then(|place| {
                place.target.clone().or_else(|| {
                    let row = self.row_of_pane(pane_id);
                    match self.strip.spots.get(&row).and_then(|spots| spots.last()) {
                        Some(spot) if self.tabs.group_headers => Some(spot.last.clone()),
                        _ => self.row_tabs(&row, pane_id).pop(),
                    }
                })
            });
            let moved = match (&place, &target) {
                (Some(place), Some(target)) => self.tabs.reorder_tab(tab_id, target, place.edge),
                _ => false,
            };
            if moved {
                self.tabs_changed(cx);
            } else {
                cx.notify();
            }
            return;
        }
        if target == Some(tab_id) {
            cx.notify();
            return;
        }
        let same_pane = self.tabs.tab(tab_id).map(|tab| tab.pane_id.as_str()) == Some(pane_id);
        if same_pane
            && let Some(target) = target
            && self.tabs.tab(target).map(|tab| tab.pinned)
                != self.tabs.tab(tab_id).map(|tab| tab.pinned)
        {
            cx.notify();
            return;
        }
        if self.tabs.move_tab_to_pane(tab_id, pane_id, target, edge) {
            self.tabs_changed(cx);
        } else {
            cx.notify();
        }
    }

    /// While a tab is dragged: a window-wide listener for the button's release,
    /// wherever it happens (the pointer may have left the window).
    pub fn render_tab_drag_listener(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.tab_motion.dragging.as_ref()?;
        let shell = cx.entity().downgrade();
        Some(
            canvas(
                |_, _, _| {},
                move |_, _, window, _| {
                    let shell = shell.clone();
                    window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                        if phase != DispatchPhase::Capture || event.button != MouseButton::Left {
                            return;
                        }
                        let position = event.position;
                        let _ = shell
                            .update(cx, |shell, cx| shell.tab_drag_ended(position, window, cx));
                    });
                },
            )
            .absolute()
            .size_0()
            .into_any_element(),
        )
    }

    /// The button was let go. Inside the window the strips took the drop (or
    /// nothing did); outside, the tab goes to the Muxus window under the
    /// pointer, or into a window of its own (`detachTabToNewWindow`).
    fn tab_drag_ended(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab_id) = self.tab_motion.dragging.take() else {
            return;
        };
        // The row under the pointer hears of the drop after this, and lands the tab there.
        self.tab_motion.landing = self.tab_motion.drop.take();
        cx.notify();
        let viewport = window.viewport_size();
        let here = ScreenRect {
            x: 0.,
            y: 0.,
            width: f32::from(viewport.width),
            height: f32::from(viewport.height),
        };
        if !should_detach_tab_drag(false, f32::from(position.x), f32::from(position.y), here) {
            return;
        }
        let Some(tab) = self.tabs.tab(&tab_id).cloned() else {
            return;
        };
        match window_under_pointer(position, window, cx) {
            Some((target, local)) => self.move_tab_to_window(&tab, &target, local, cx),
            None => self.detach_tab(&tab, cx),
        }
    }

    /// A tab dragged out of the window: a window of its own, the live session moving along.
    fn detach_tab(&mut self, tab: &TerminalTab, cx: &mut Context<Self>) {
        if tab.profile.is_some() {
            self.open_tab_in_new_window(tab, true, cx);
        } else {
            crate::ui::open_main_window(crate::ui::MainWindowLaunch::Blank, cx);
            self.tabs.close(&tab.id);
            self.tabs_changed(cx);
        }
    }

    /// A tab let go over another Muxus window: it moves there (`receiveTabTransfer`),
    /// the live session along with it.
    fn move_tab_to_window(
        &mut self,
        tab: &TerminalTab,
        target: &Entity<AppShell>,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let transfer = self.detach_terminal(&tab.id, cx);
        let moved = tab.clone();
        target.update(cx, |shell, cx| {
            shell.adopt_tab(moved, transfer, position, cx)
        });
        self.tabs.close(&tab.id);
        self.tabs_changed(cx);
        if let Some(handle) = target.read(cx).window_handle {
            let _ = handle.update(cx, |_, window, _| window.activate_window());
        }
    }

    /// `adoptTransferredTab`: a tab from another window, placed where it was let
    /// go (beside the tab under `position`, else at the end of the strip or the
    /// pane under it, else the active pane), active.
    pub fn adopt_tab(
        &mut self,
        tab: TerminalTab,
        transfer: Option<(String, String)>,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let id = match tab.profile.clone() {
            Some(profile) => self.tabs.open(profile, tab.title.clone()),
            None => self.tabs.open_empty(),
        };
        if let Some(transfer) = transfer {
            self.transfers.insert(id.clone(), transfer);
        }
        self.tabs.update(
            &id,
            TabPatch {
                title: Some(tab.title.clone()),
                color: Some(tab.color.clone()),
                ..Default::default()
            },
        );
        if tab.pinned {
            self.tabs.set_pinned(&id, true);
        }
        let (pane, target, edge) = self.drop_place(position);
        if let Some(pane) = pane {
            self.tabs
                .move_tab_to_pane(&id, &pane, target.as_deref(), edge);
        }
        self.tabs.activate(&id);
        self.tabs_changed(cx);
    }

    /// The pane, and the tab beside which, a tab let go at `position` lands.
    fn drop_place(&self, position: Point<Pixels>) -> (Option<String>, Option<String>, Edge) {
        if let Some((id, bounds)) = self
            .geometry
            .tabs
            .borrow()
            .iter()
            .find(|(id, bounds)| bounds.contains(&position) && self.tabs.tab(id).is_some())
        {
            let edge = if position.x < bounds.center().x {
                Edge::Before
            } else {
                Edge::After
            };
            let pane = self.tabs.tab(id).map(|tab| tab.pane_id.clone());
            return (pane, Some(id.clone()), edge);
        }
        let canvas = self.geometry.canvas.get();
        if canvas.size.width > px(0.) && canvas.size.height > px(0.) {
            let x =
                f64::from(f32::from(position.x - canvas.origin.x) / f32::from(canvas.size.width));
            let y =
                f64::from(f32::from(position.y - canvas.origin.y) / f32::from(canvas.size.height));
            let flat = flatten_pane_layout(&self.tabs.root);
            if let Some(entry) = flat.panes.iter().find(|entry| {
                let rect = entry.rect;
                x >= rect.x && x < rect.x + rect.width && y >= rect.y && y < rect.y + rect.height
            }) {
                return (Some(entry.pane.id.clone()), None, Edge::After);
            }
        }
        (None, None, Edge::After)
    }
}

/// The other Muxus window under a pointer at `position` in `window`, and the
/// pointer's place in it. `None` where window positions are unknown (Wayland).
fn window_under_pointer(
    position: Point<Pixels>,
    window: &Window,
    cx: &mut Context<AppShell>,
) -> Option<(Entity<AppShell>, Point<Pixels>)> {
    if cx.compositor_name() == "Wayland" {
        return None;
    }
    let origin = window.bounds().origin;
    let screen = origin + position;
    let this = cx.entity_id();
    for shell in crate::ui::features::shells(cx) {
        if shell.entity_id() == this {
            continue;
        }
        let Some(handle) = shell.read(cx).window_handle else {
            continue;
        };
        if !shell.read(cx).window_visible {
            continue;
        }
        let Ok(bounds) = handle.update(cx, |_, window, _| window.bounds()) else {
            continue;
        };
        let rect = ScreenRect {
            x: f32::from(bounds.origin.x),
            y: f32::from(bounds.origin.y),
            width: f32::from(bounds.size.width),
            height: f32::from(bounds.size.height),
        };
        if point_inside_any_window(f32::from(screen.x), f32::from(screen.y), &[rect]) {
            return Some((shell, screen - bounds.origin));
        }
    }
    None
}
