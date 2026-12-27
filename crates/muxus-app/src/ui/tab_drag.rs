//! Tabs on the move (`TabStrip.tsx`, `useTabDrop.ts`, `useTabViewport.ts`, `tab-drag.ts`,
//! `tab-transfer.ts`, `electron/src/tab-detach.ts`): a dragged tab resorts a pane's own row
//! live and shows where it would land in another pane or in a row of the shared strip, where
//! the middle of another tab is that tab's split and the empty end of the row is the way out
//! of a split; hosts, a listed session and the tools of the rail open in the row they are
//! let go on; let go outside the window, a tab moves to the Muxus window under the pointer,
//! or to a window of its own; tabs slide to their new places when the order changes; and a
//! row scrolls its active tab into view. What the canvas under the rows takes is
//! `ui::canvas_drop`.
//!
//! A drag never leaves the window it started in (the pointer stays grabbed
//! by it), so the window under the pointer is found from the window bounds.
//! Wayland does not tell a window where it is on the screen: there a tab let
//! go outside its window always gets a window of its own.

use std::collections::HashMap;
use std::time::Instant;

use muxus_app::features::hosts_tab::DraggedHosts;
use muxus_app::features::notices::tab_strip::{
    SLIDE_SETTLE, ScreenRect, TabScrollState, TabSlides, point_inside_any_window, scroll_row_by,
};
use muxus_app::state::canvas_drop::{
    CanvasDrag, DropOutcome, RailDrag, drop_on_canvas, rail_tab_action,
};
use muxus_app::state::tab_drag::in_tile_zone;
use muxus_app::state::tab_groups::group_key;
use muxus_app::state::tab_strip::{
    GROUP_PADDING, RowLayout, RowLineFade, TAB_SCROLL_EDGE, reveal_inset, reveal_scroll,
    row_line_height, separate_hint_width,
};
use muxus_app::state::tab_transfer::{TransferPlacement, adopt_transferred_tab, incoming_tab};
use muxus_app::state::tab_views::{view_labels, view_of_pane, view_of_tab};
use muxus_app::state::tabs::{Edge, TerminalTab};
use muxus_app::state::workspace_layout::{DropZone, PaneDirection};
use muxus_ui::color::alpha;
use muxus_ui::gpui_kit::{
    AnyElement, Bounds, Context, Div, DragMoveEvent, Entity, InteractiveElement, IntoElement,
    ParentElement, Pixels, Point, ScrollHandle, Stateful, Styled, Subscription, Window, div, point,
    px,
};
use muxus_ui::icon::icon;
use muxus_ui::label::label;
use muxus_ui::theme::{ActiveTheme, Status, Theme};
use muxus_ui::widgets::dialog::ease_in_out;

use crate::ui::canvas_drop::{DraggedSession, DropState};
use crate::ui::rail::DraggedRailItem;
use crate::ui::shell::AppShell;
use crate::ui::sidebar_dnd::DraggedTreeRow;
use crate::ui::strip::{DraggedTab, RowContext};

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

/// What letting go on a tab, on the name of a group or at the end of a row does where that
/// is no place along the row (`StripDropAction` of `GroupControls.tsx`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StripAction {
    /// Shown at the right of the tab it is let go on, in that tab's split.
    Join,
    /// The two tabs of one split change places.
    Swap,
    /// Out of its split, with its tab kept.
    Separate,
    /// A tool of the tab's host opens in a tab.
    Open,
}

impl StripAction {
    /// What it is called where a test looks for its hint.
    fn key(self) -> &'static str {
        match self {
            StripAction::Join => "join",
            StripAction::Swap => "swap",
            StripAction::Separate => "separate",
            StripAction::Open => "open",
        }
    }

    /// `DROP_HINTS`: the icon and the words that name it.
    pub fn hint(self) -> (&'static str, &'static str) {
        match self {
            StripAction::Join => ("VerticalSplitOutlined", "Place right"),
            StripAction::Swap => ("SwapHorizRounded", "Swap"),
            StripAction::Separate => ("CropSquareOutlined", "Separate"),
            StripAction::Open => ("TabOutlined", "Open tab"),
        }
    }
}

/// What letting go would do, named on what it is aimed at (`TileDropHint`). A row shows
/// either this or the insertion line: the two are `dropIndicator` of `useTabDrop`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StripHint {
    pub pane_id: String,
    /// The tab it is named on, or the tab in front of the group (`group`); the row's end
    /// has none.
    pub target: Option<String>,
    pub group: bool,
    pub action: StripAction,
}

/// What `stripDrop` finds under the pointer.
#[derive(Clone, Debug, PartialEq, Eq)]
enum StripPlace {
    /// A place along the row: beside a tab or a group, or past the last tab.
    Line {
        target: Option<String>,
        edge: Edge,
        group: bool,
    },
    Act {
        target: Option<String>,
        group: bool,
        action: StripAction,
    },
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
    /// The drag started on the heading of a pane: let go outside the layout, the pane leaves
    /// its split (`PaneExitDrop`).
    pub heading: bool,
    /// The drag started on the row of a session in a list, which stands for the tab.
    pub(crate) listed: bool,
    /// The insertion line: where the dragged tab would land.
    pub drop: Option<TabDropIndicator>,
    /// The insertion line as it was when the button was let go, for the row that takes the drop.
    landing: Option<TabDropIndicator>,
    /// What letting go would do where that is no place along the row.
    pub hint: Option<StripHint>,
    /// The hint as it was when the button was let go.
    landing_hint: Option<StripHint>,
    /// The tab whose drag the button's release just ended, for a row that hears of the drop
    /// next and is not told the tab by what was dragged (the row of a session in a list).
    pub(crate) let_go: Option<String>,
    /// The pane whose row hosts, a listed session or a tool of the rail would open in, with
    /// no tab of the row aimed at (`hostDropOver`).
    pub open_in: Option<String>,
    /// The accent's line under such a row on its way in or out, by pane, and when it set off.
    open_in_lines: HashMap<String, (RowLineFade, Instant)>,
    /// What the canvas under the rows shows of the drag (`ui::canvas_drop`).
    pub canvas: DropState,
    /// Escape calls a drag off: the window listens for it from its first frame on.
    pub(crate) escape: Option<Subscription>,
    /// Each pane's slides (FLIP).
    pub slides: HashMap<String, TabSlides>,
    /// Live resorting waits for the slides to settle until then.
    pub settle_until: Option<Instant>,
    /// What each strip last scrolled into view: its active tab and order.
    revealed: HashMap<String, String>,
}

impl TabMotion {
    /// Whether the tab is in the air by itself or by the heading of its pane. It keeps what the
    /// pointer on it shows, its close button among it, for as long as the drag lasts: a
    /// page's `:hover` stays where the button went down until it is let go.
    pub(crate) fn holds(&self, tab_id: &str) -> bool {
        !self.group && !self.listed && self.dragging.as_deref() == Some(tab_id)
    }
}

/// The window's width in CSS px, without the frame's shadow margin.
pub fn viewport_width(window: &Window) -> f32 {
    let inset = window.client_inset().map_or(0., f32::from);
    muxus_ui::zoom::unzoom(window.viewport_size().width) - 2. * inset
}

impl AppShell {
    /// Take a pane's order for the frame drawn at `now` (`muxus_ui::clock::now`); tabs
    /// that moved start sliding. `true` while slides still run (the window asks for
    /// another frame).
    pub fn update_tab_slides(
        &mut self,
        pane_id: &str,
        order: Vec<(String, f32)>,
        now: Instant,
    ) -> bool {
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

    /// A tab's offset from its slot at `now`, while it slides.
    pub fn tab_slide_offset(&self, pane_id: &str, tab_id: &str, now: Instant) -> f32 {
        self.tab_motion
            .slides
            .get(pane_id)
            .map_or(0., |slides| slides.offset(tab_id, now))
    }

    /// `revealTab`: when a row's active tab, its order or its room changed, scroll the row so
    /// the active tab shows with room to spare. While that tab's group has its tabs folded away
    /// the name of the group is what is kept in view (`groupHeaderRef`). `available` is the
    /// row without its buttons, as the page reads it (`reveal_room`).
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
                    .map_or(0., |group| reveal_inset(group.header));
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
        self.tab_motion.heading = false;
        self.tab_motion.listed = false;
        self.tab_motion.landing = None;
        self.tab_motion.landing_hint = None;
        self.tab_motion.let_go = None;
        cx.notify();
    }

    /// The drag of a group started, by its name: the tab it has in front stands for it
    /// (`tabDragHandlers(front, { group })`).
    pub(crate) fn group_drag_started(&mut self, front: &str, cx: &mut Context<Self>) {
        self.tab_drag_started(front, cx);
        self.tab_motion.group = true;
    }

    /// The drag of a pane started, by its heading: a handle for the same tab, which let go
    /// outside the layout leaves its split (`beginTabDrag(tab.id, transferId, heading)`).
    pub(crate) fn heading_drag_started(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        self.tab_drag_started(tab_id, cx);
        self.tab_motion.heading = true;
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

    /// `stripDrop`: what a row of the shared strip takes at `position`. The ends of a tab are
    /// places along the row. Its middle is that tab's split, also while the tab is behind the
    /// one on screen or under another host's name; and the empty end of the row is where a tab
    /// of the row leaves its split. Among the tabs of its own host a tab stands beside a tab;
    /// over another host's group, the whole group moves beside that one.
    ///
    /// `dragged` is the tab of this window in the air, where it is one. `opening` is for what
    /// opens a tab of its own (hosts, a listed session): only the middle of a tab places that.
    fn strip_drop(
        &self,
        row: &str,
        pane_id: &str,
        dragged: Option<&TerminalTab>,
        position: Point<Pixels>,
        opening: bool,
    ) -> Option<StripPlace> {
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
        let foreign = dragged.is_some_and(|dragged| {
            view_of_tab(&self.tabs.tab_views, &dragged.id).map(|view| view.id.as_str()) != Some(row)
        });
        let group_drag = dragged.is_some() && self.tab_motion.group;
        let labels = view_labels(&self.tabs.tab_views, &self.tabs.tabs, headers);
        let tile = |id: &str| labels.get(id).and_then(|label| label.tile.as_ref());
        // The middle third of a tab, or of the name of a group for the tab it has in front.
        let aimed = match (item, header) {
            (Some(id), _) => bounds.get(id).map(|area| (id.clone(), *area, false)),
            (None, Some(spot)) => spot
                .header
                .get()
                .map(|area| (spot.front.clone(), area, true)),
            (None, None) => None,
        };
        if let Some((target, area, group)) = aimed
            && dragged.is_none_or(|dragged| dragged.id != target)
            && in_tile_zone(
                f64::from(f32::from(position.x)),
                f64::from(f32::from(area.left())),
                f64::from(f32::from(area.size.width)),
            )
        {
            let same = dragged
                .and_then(|dragged| tile(&dragged.id))
                .is_some_and(|own| tile(&target) == Some(own));
            return Some(StripPlace::Act {
                target: Some(target),
                group,
                action: if same {
                    StripAction::Swap
                } else {
                    StripAction::Join
                },
            });
        }
        // A tab of this row leaves its split there. One of another row comes to this one.
        if let Some(dragged) = dragged
            && !foreign
            && !group_drag
            && field.is_none()
            && item.is_none()
            && tile(&dragged.id).is_some()
        {
            return Some(StripPlace::Act {
                target: None,
                group: false,
                action: StripAction::Separate,
            });
        }
        if opening {
            return None;
        }
        if let Some(spot) = field
            && dragged.is_none_or(|dragged| spot.key != group_key(dragged))
        {
            let area = header
                .and_then(|spot| spot.header.get())
                .or_else(|| spot.field.get())?;
            return Some(StripPlace::Line {
                target: Some(spot.front.clone()),
                edge: side(&area),
                group: true,
            });
        }
        // A group dragged by its name has no place among its own tabs, nor after itself.
        if group_drag
            && (field.is_some()
                || (item.is_none()
                    && spots.last().map(|spot| spot.front.as_str())
                        == dragged.map(|dragged| dragged.id.as_str())))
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
        if let Some(dragged) = dragged
            && !foreign
        {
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
        Some(StripPlace::Line {
            target,
            edge,
            group: false,
        })
    }

    /// Show what the row of `pane_id` would do with what is over it: the insertion line, the
    /// hint that names another outcome, or neither.
    fn set_strip_place(
        &mut self,
        pane_id: &str,
        place: Option<StripPlace>,
        cx: &mut Context<Self>,
    ) {
        let (drop, hint) = match place {
            Some(StripPlace::Line {
                target,
                edge,
                group,
            }) => (
                Some(TabDropIndicator {
                    pane_id: pane_id.to_owned(),
                    target,
                    edge,
                    group,
                }),
                None,
            ),
            Some(StripPlace::Act {
                target,
                group,
                action,
            }) => (
                None,
                Some(StripHint {
                    pane_id: pane_id.to_owned(),
                    target,
                    group,
                    action,
                }),
            ),
            None => (None, None),
        };
        if self.tab_motion.drop != drop || self.tab_motion.hint != hint {
            self.tab_motion.drop = drop;
            self.tab_motion.hint = hint;
            cx.notify();
        }
    }

    fn set_tab_drop(&mut self, drop: Option<TabDropIndicator>, cx: &mut Context<Self>) {
        if self.tab_motion.drop != drop || self.tab_motion.hint.is_some() {
            self.tab_motion.drop = drop;
            self.tab_motion.hint = None;
            cx.notify();
        }
    }

    /// The row of `pane_id` lights up as the place hosts, a session or a tool would open in,
    /// or stops doing so (`setHostDropOver`).
    fn set_open_in(&mut self, pane_id: &str, open: bool, cx: &mut Context<Self>) {
        let lit = self.tab_motion.open_in.as_deref() == Some(pane_id);
        if open && !lit {
            self.tab_motion.open_in = Some(pane_id.to_owned());
            cx.notify();
        } else if !open && lit {
            self.tab_motion.open_in = None;
            cx.notify();
        }
    }

    /// `onDragLeave`: what is dragged is not over the row of `pane_id`.
    fn strip_left(&mut self, pane_id: &str, cx: &mut Context<Self>) {
        let motion = &mut self.tab_motion;
        let mut changed = false;
        if motion
            .drop
            .as_ref()
            .is_some_and(|drop| drop.pane_id == pane_id)
        {
            motion.drop = None;
            changed = true;
        }
        if motion
            .hint
            .as_ref()
            .is_some_and(|hint| hint.pane_id == pane_id)
        {
            motion.hint = None;
            changed = true;
        }
        if motion.open_in.as_deref() == Some(pane_id) {
            motion.open_in = None;
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    /// No row shows a place any more: what was dragged was let go elsewhere, or not at all.
    pub(crate) fn clear_strip_aim(&mut self, cx: &mut Context<Self>) {
        let motion = &mut self.tab_motion;
        if motion.drop.is_some() || motion.hint.is_some() || motion.open_in.is_some() {
            cx.notify();
        }
        motion.drop = None;
        motion.hint = None;
        motion.open_in = None;
        motion.landing = None;
        motion.landing_hint = None;
        motion.let_go = None;
    }

    /// The button was let go: the rows show no place any more, and the row under the pointer,
    /// which hears of the drop after this, lands the tab where its line or its hint was.
    pub(crate) fn strips_let_go(&mut self, cx: &mut Context<Self>) {
        let motion = &mut self.tab_motion;
        motion.landing = motion.drop.take();
        motion.landing_hint = motion.hint.take();
        motion.open_in = None;
        cx.notify();
    }

    /// A row too full for its tabs scrolls under what is held at one of its ends.
    fn scroll_row_under(&mut self, row: &str, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(scroll) = self.tab_scroll.get(row) else {
            return;
        };
        if !TabScrollState::of(scroll).overflow {
            return;
        }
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

    /// A dragged tab moved over a row of tabs (`onDragOver` of `useTabDrop`). In a pane's own
    /// row a tab of that pane resorts the row live, browser style, the moving tab being its own
    /// indicator; everywhere else the insertion line shows where it would land, or a hint
    /// names what letting go would do instead.
    pub fn tab_dragged_over(
        &mut self,
        pane_id: &str,
        dragged_id: &str,
        position: Point<Pixels>,
        strip: Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.tab_motion.canvas.note_strip(pane_id, strip);
        if !strip.contains(&position) {
            self.strip_left(pane_id, cx);
            return;
        }
        let Some(dragged) = self.tabs.tab(dragged_id).cloned() else {
            return;
        };
        let row = self.row_of_pane(pane_id);
        self.scroll_row_under(&row, position, cx);
        if self.tabs.is_grouped() {
            let place = self.strip_drop(&row, pane_id, Some(&dragged), position, false);
            self.set_strip_place(pane_id, place, cx);
            return;
        }
        let same_pane = dragged.pane_id == pane_id;
        let now = muxus_ui::clock::now(cx);
        let settled = self
            .tab_motion
            .settle_until
            .is_none_or(|until| now >= until);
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

    /// `stripDrop(event, undefined, true)`: where something that opens a tab of its own would
    /// be placed by a row. Only the shared strip places it, on the middle of a tab.
    fn opening_place(&self, pane_id: &str, position: Point<Pixels>) -> Option<StripPlace> {
        if !self.tabs.is_grouped() {
            return None;
        }
        let row = self.row_of_pane(pane_id);
        self.strip_drop(&row, pane_id, None, position, true)
    }

    /// The tab what opens is shown beside: the one whose middle it is let go on.
    fn opening_target(&self, pane_id: &str, position: Point<Pixels>) -> Option<String> {
        match self.opening_place(pane_id, position) {
            Some(StripPlace::Act { target, .. }) => target,
            _ => None,
        }
    }

    /// Hosts or a listed session over a row (`onDragOver` with `hostDragging || session`): the
    /// middle of a tab of the shared strip is the place at that tab's right; anywhere else they
    /// open in the row's pane, and the row lights up.
    pub(crate) fn opening_dragged_over(
        &mut self,
        pane_id: &str,
        position: Point<Pixels>,
        strip: Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.tab_motion.canvas.note_strip(pane_id, strip);
        if !strip.contains(&position) {
            self.strip_left(pane_id, cx);
            return;
        }
        let place = self.opening_place(pane_id, position);
        let open = place.is_none();
        self.set_strip_place(pane_id, place, cx);
        self.set_open_in(pane_id, open, cx);
    }

    /// Hosts let go on a row (`onDrop`: `openDraggedHosts(paneId, hosts, target)`). `from_tab`
    /// is what a hosts tab's drag carries; the Hosts panel's carries nothing the drop reads.
    pub(crate) fn drop_hosts_on_strip(
        &mut self,
        pane_id: &str,
        from_tab: Option<&DraggedHosts>,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let beside = self.opening_target(pane_id, position);
        self.clear_strip_aim(cx);
        match from_tab {
            Some(dragged) => self.drop_tab_hosts(dragged, pane_id, beside.as_deref(), cx),
            None => self.drop_sidebar_hosts(pane_id, beside.as_deref(), cx),
        }
    }

    /// A listed session let go on a row (`onDrop`: `resumeDroppedSession(session, target,
    /// target ? 'right' : undefined)`).
    pub(crate) fn drop_session_on_strip(
        &mut self,
        pane_id: &str,
        session: &DraggedSession,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let target = self.opening_target(pane_id, position);
        self.clear_strip_aim(cx);
        if !self.tabs.is_grouped() {
            self.tabs.focus_pane(pane_id);
        }
        let direction = target.is_some().then_some(PaneDirection::Right);
        let resume = DropOutcome::Resume {
            target,
            direction,
            edge: false,
            holder: None,
        };
        self.resume_dropped_session(session, resume, cx);
    }

    /// What of a row a tool of the rail is over (`closest('[data-muxus-tab],
    /// [data-muxus-group]')`): a tab, or a group by the tab it has in front. The whole of a
    /// tab counts, and a folded group's name.
    fn rail_target(
        &self,
        row: &str,
        pane_id: &str,
        position: Point<Pixels>,
    ) -> Option<(String, bool)> {
        let empty = Vec::new();
        let spots = self.strip.spots.get(row).unwrap_or(&empty);
        let over = |area: Option<Bounds<Pixels>>| area.is_some_and(|area| area.contains(&position));
        // A name that stays in sight lies over the tabs that scroll under it.
        if let Some(spot) = spots.iter().find(|spot| over(spot.header.get())) {
            return Some((spot.front.clone(), true));
        }
        let bounds = self.geometry.tabs.borrow();
        if let Some(id) = self
            .row_tabs(row, pane_id)
            .into_iter()
            .find(|id| over(bounds.get(id).copied()))
        {
            return Some((id, false));
        }
        spots
            .iter()
            .find(|spot| over(spot.field.get()))
            .map(|spot| (spot.front.clone(), true))
    }

    /// `handleRailDrag`: a tool of the rail over a row. A tab or a group under the pointer
    /// picks the host whose tool opens, even one in the background, and is told so by a hint;
    /// the empty row stands for the tab its pane shows, and lights up. A view of Muxus itself
    /// (the host monitor, the hosts) opens whatever it is over.
    pub(crate) fn rail_dragged_over(
        &mut self,
        pane_id: &str,
        item: RailDrag,
        position: Point<Pixels>,
        strip: Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.tab_motion.canvas.note_strip(pane_id, strip);
        if !strip.contains(&position) {
            self.strip_left(pane_id, cx);
            return;
        }
        let row = self.row_of_pane(pane_id);
        self.scroll_row_under(&row, position, cx);
        let target = self.rail_target(&row, pane_id, position);
        let target_id = target.as_ref().map(|(id, _)| id.as_str());
        let open = rail_tab_action(&self.tabs, item, pane_id, target_id).is_some();
        let specific = !matches!(item, RailDrag::Monitor | RailDrag::Pane) && target.is_some();
        let place = match target {
            Some((id, group)) if open && specific => Some(StripPlace::Act {
                target: Some(id),
                group,
                action: StripAction::Open,
            }),
            _ => None,
        };
        self.set_strip_place(pane_id, place, cx);
        self.set_open_in(pane_id, open && !specific, cx);
    }

    /// A tool of the rail let go on a row: it opens in a tab (`railTabAction`).
    pub(crate) fn drop_rail_on_strip(
        &mut self,
        pane_id: &str,
        item: RailDrag,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let row = self.row_of_pane(pane_id);
        let target = self.rail_target(&row, pane_id, position);
        let target_id = target.as_ref().map(|(id, _)| id.as_str());
        let action = rail_tab_action(&self.tabs, item, pane_id, target_id);
        self.clear_strip_aim(cx);
        if let Some(action) = action {
            action.run(&mut self.tabs);
            self.tabs_changed(cx);
        }
    }

    /// A tab was dropped on a row: beside `target`, or at the row's end. A row of the shared
    /// strip takes it where its insertion line was, or does what its hint named (`dropTab`).
    pub fn drop_tab(
        &mut self,
        tab_id: &str,
        pane_id: &str,
        target: Option<&str>,
        edge: Edge,
        cx: &mut Context<Self>,
    ) {
        let motion = &mut self.tab_motion;
        let hint = motion.hint.take().or(motion.landing_hint.take());
        let landing = motion.drop.take().or(motion.landing.take());
        motion.open_in = None;
        if self.tabs.is_grouped() {
            if let Some(hint) = hint.filter(|hint| hint.pane_id == pane_id) {
                match (hint.action, hint.target.as_deref()) {
                    (StripAction::Separate, _) => self.tabs.separate_tab(tab_id),
                    (StripAction::Join, Some(target)) => {
                        self.tabs
                            .show_beside(tab_id, PaneDirection::Right, Some(target), None);
                    }
                    (StripAction::Swap, Some(target)) => self.tabs.show_in_place(tab_id, target),
                    _ => {}
                }
                self.tabs_changed(cx);
                return;
            }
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

    /// The tab of a pane's own row under `position`, and the side of it the pointer is nearer.
    fn beside_at(&self, pane_id: &str, position: Point<Pixels>) -> Option<(String, Edge)> {
        let bounds = self.geometry.tabs.borrow();
        self.tabs.pane_tabs(pane_id).into_iter().find_map(|tab| {
            let area = bounds.get(&tab.id)?;
            area.contains(&position).then(|| {
                let edge = if position.x < area.center().x {
                    Edge::Before
                } else {
                    Edge::After
                };
                (tab.id.clone(), edge)
            })
        })
    }

    /// A tab let go on a row at `position`, by something that does not say which tab of the
    /// row it was let go on: a pane's own row takes it beside the tab under the pointer.
    fn drop_tab_at(
        &mut self,
        tab_id: &str,
        pane_id: &str,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let beside = match self.tabs.is_grouped() {
            true => None,
            false => self.beside_at(pane_id, position),
        };
        match beside {
            Some((target, edge)) => self.drop_tab(tab_id, pane_id, Some(&target), edge, cx),
            None => self.drop_tab(tab_id, pane_id, None, Edge::After, cx),
        }
    }

    /// What a row of tabs takes of what is dragged (`dropHandlers` of `useTabDrop`, and
    /// `data-host-drop`): the row follows a tab, hosts, a listed session and the tools of the
    /// rail while they are over it and takes them when they are let go; while it would open
    /// what is dragged in its pane it wears the accent's wash and a line along its bottom.
    /// `own_line` says that the row has a line of its own there, which the accent's grows
    /// out of.
    pub(crate) fn strip_drops(
        &mut self,
        mut strip: Stateful<Div>,
        pane_id: &str,
        own_line: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let lit = self.tab_motion.open_in.as_deref() == Some(pane_id);
        let primary = cx.theme().palette.primary.main;
        if lit {
            strip = strip.bg(alpha(primary, 0.14));
        }
        // The wash is there at once; the line comes and goes in 150 ms
        // (`transition: box-shadow` of the row), out of the row's own line where it has one.
        let now = muxus_ui::clock::now(cx);
        let since = |from: Instant| now.duration_since(from).as_secs_f32() * 1000.;
        let lines = &mut self.tab_motion.open_in_lines;
        let before = lines.get(pane_id).copied();
        let shown = before.map_or(0., |(fade, from)| fade.amount(since(from), ease_in_out));
        if before.map_or(lit, |(fade, _)| fade.lit() != lit) {
            lines.insert(pane_id.to_owned(), (RowLineFade::toward(lit, shown), now));
        }
        if let Some((fade, from)) = lines.get(pane_id).copied() {
            let amount = fade.amount(since(from), ease_in_out);
            if !fade.over(since(from)) {
                window.request_animation_frame();
            } else if !lit {
                lines.remove(pane_id);
            }
            if lit || amount > 0. {
                // Over the row's own line, which shows through what is not there yet.
                let rest = if own_line { 1. } else { 0. };
                strip = strip.child(
                    div()
                        .debug_selector(move || {
                            if lit {
                                "strip-open-in".into()
                            } else {
                                "strip-open-in-leaving".into()
                            }
                        })
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .h(px(row_line_height(rest, amount)))
                        .bg(alpha(primary, amount)),
                );
            }
        }
        let pane = || pane_id.to_owned();
        let (over_tab, on_tab) = (pane(), pane());
        let (over_tool, on_tool) = (pane(), pane());
        let (over_row, on_row) = (pane(), pane());
        let (over_card, on_card) = (pane(), pane());
        let (over_session, on_session) = (pane(), pane());
        strip
            .on_drag_move(
                cx.listener(move |this, event: &DragMoveEvent<DraggedTab>, _, cx| {
                    let dragged = event.drag(cx).tab_id.clone();
                    let (position, bounds) = (event.event.position, event.bounds);
                    this.tab_dragged_over(&over_tab, &dragged, position, bounds, cx);
                }),
            )
            // A drop past the last tab goes last.
            .on_drop(cx.listener(move |this, dragged: &DraggedTab, _, cx| {
                this.drop_tab(&dragged.tab_id, &on_tab, None, Edge::After, cx);
            }))
            .on_drag_move(cx.listener(
                move |this, event: &DragMoveEvent<DraggedRailItem>, _, cx| {
                    let item = event.drag(cx).drag;
                    let (position, bounds) = (event.event.position, event.bounds);
                    this.rail_dragged_over(&over_tool, item, position, bounds, cx);
                },
            ))
            .on_drop(
                cx.listener(move |this, dragged: &DraggedRailItem, window, cx| {
                    this.drop_rail_on_strip(&on_tool, dragged.drag, window.mouse_position(), cx);
                }),
            )
            // Hosts out of the Hosts panel, and out of a hosts tab.
            .on_drag_move(
                cx.listener(move |this, event: &DragMoveEvent<DraggedTreeRow>, _, cx| {
                    if this.hosts_in_the_air(cx) {
                        let (position, bounds) = (event.event.position, event.bounds);
                        this.opening_dragged_over(&over_row, position, bounds, cx);
                    }
                }),
            )
            .on_drop(cx.listener(move |this, _: &DraggedTreeRow, window, cx| {
                this.drop_hosts_on_strip(&on_row, None, window.mouse_position(), cx);
            }))
            .on_drag_move(
                cx.listener(move |this, event: &DragMoveEvent<DraggedHosts>, _, cx| {
                    if this.hosts_in_the_air(cx) {
                        let (position, bounds) = (event.event.position, event.bounds);
                        this.opening_dragged_over(&over_card, position, bounds, cx);
                    }
                }),
            )
            .on_drop(
                cx.listener(move |this, dragged: &DraggedHosts, window, cx| {
                    let position = window.mouse_position();
                    this.drop_hosts_on_strip(&on_card, Some(dragged), position, cx);
                }),
            )
            // The row of a session out of a list: one with a tab here acts as that tab.
            .on_drag_move(
                cx.listener(move |this, event: &DragMoveEvent<DraggedSession>, _, cx| {
                    let (position, bounds) = (event.event.position, event.bounds);
                    match this.tab_motion.dragging.clone() {
                        Some(tab) => {
                            this.tab_dragged_over(&over_session, &tab, position, bounds, cx)
                        }
                        None => this.opening_dragged_over(&over_session, position, bounds, cx),
                    }
                }),
            )
            .on_drop(
                cx.listener(move |this, dragged: &DraggedSession, window, cx| {
                    let position = window.mouse_position();
                    match this.tab_motion.let_go.take() {
                        Some(tab) => this.drop_tab_at(&tab, &on_session, position, cx),
                        None => {
                            this.drop_session_on_strip(&on_session, dragged, position, cx);
                        }
                    }
                }),
            )
    }

    /// `TileDropHint` over a tab (`group` false) or over the name of the group `id` is in
    /// front of: what letting go there would do.
    pub(crate) fn strip_hint_on(&self, id: &str, group: bool, theme: &Theme) -> Option<AnyElement> {
        let hint = self
            .tab_motion
            .hint
            .as_ref()
            .filter(|hint| hint.group == group && hint.target.as_deref() == Some(id))?;
        let action = hint.action;
        Some(
            tile_drop_hint(action, true, theme)
                .debug_selector(move || format!("strip-hint-{}", action.key()))
                .absolute()
                .inset_0()
                .into_any_element(),
        )
    }

    /// `canSeparate`: only the row a tab is in offers to take it out of its split, over the
    /// buttons at the row's end and for as long as the tab is dragged; it fills with the accent
    /// once letting go would do it. `actions_width` is how wide those buttons are in all.
    pub(crate) fn separate_hint(
        &self,
        ctx: &RowContext,
        actions_width: f32,
        theme: &Theme,
    ) -> Option<AnyElement> {
        if !self.tabs.is_grouped() || self.tab_motion.group {
            return None;
        }
        let dragging = self.tab_motion.dragging.as_deref()?;
        ctx.labels.get(dragging)?.tile.as_ref()?;
        let own = view_of_tab(&self.tabs.tab_views, dragging)?;
        if Some(own.id.as_str()) != ctx.view_id.as_deref() {
            return None;
        }
        let ready = self.tab_motion.hint.as_ref().is_some_and(|hint| {
            hint.action == StripAction::Separate && hint.pane_id == ctx.pane_id
        });
        Some(
            tile_drop_hint(StripAction::Separate, ready, theme)
                .debug_selector(|| "strip-hint-separate".into())
                .absolute()
                // `inset: '4px 2px', minWidth: 94, left: 'auto', width: 'calc(100% - 4px)'`.
                .top(px(4.))
                .bottom(px(4.))
                .right(px(2.))
                .w(px(separate_hint_width(actions_width)))
                .into_any_element(),
        )
    }

    /// A tab dragged out of the window: a window of its own, the live session moving along.
    pub(crate) fn detach_tab(&mut self, tab: &TerminalTab, cx: &mut Context<Self>) {
        self.open_tab_in_new_window(tab, true, cx);
    }

    /// A tab let go over another Muxus window: it moves there (`receiveTabTransfer`), the
    /// live session along with it. Where that window has no place for it, the tab stays.
    pub(crate) fn move_tab_to_window(
        &mut self,
        tab: &TerminalTab,
        target: &Entity<AppShell>,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let transfer = self.detach_terminal(&tab.id, cx);
        let (moved, session) = (tab.clone(), transfer.clone());
        let adopted = target.update(cx, |shell, cx| {
            let adopted = shell.adopt_tab(moved, session, position, cx);
            if !adopted {
                shell.show_toast(
                    Status::Warning,
                    "A tab with the same identity already exists in this window.",
                    cx,
                );
            }
            adopted
        });
        if !adopted {
            // The terminal of the tab takes its session up again.
            if let Some(transfer) = transfer {
                self.transfers.insert(tab.id.clone(), transfer);
            }
            self.tabs_changed(cx);
            return;
        }
        self.tabs.close(&tab.id);
        self.tabs_changed(cx);
        if let Some(handle) = target.read(cx).window_handle {
            let _ = handle.update(cx, |_, window, _| window.activate_window());
        }
    }

    /// `receiveTabTransfer` and `adoptTransferredTab`: a tab from another window arrives as it
    /// is, where it was let go: a row of tabs places it by its own rules (beside the tab under
    /// `position`, or at the right of a tab it is let go on the middle of), the canvas by the
    /// place aimed at, and anywhere else it joins the pane in focus. `transfer` is its live
    /// session: the terminal to attach to and what it showed. False where the tab has no
    /// place here.
    pub fn adopt_tab(
        &mut self,
        tab: TerminalTab,
        transfer: Option<(String, String)>,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> bool {
        let id = tab.id.clone();
        let (mut incoming, _) = incoming_tab(tab, &format!("transfer-{id}"));
        // What the terminal showed comes along with its session: nothing is read back from
        // what was stored of it.
        if transfer.is_some() {
            incoming.restored = false;
        }
        let (pane_id, target, placement) = self.transfer_place(position);
        if !adopt_transferred_tab(
            &mut self.tabs,
            incoming,
            &pane_id,
            target.as_deref(),
            placement,
        ) {
            return false;
        }
        // A view of Muxus that is here already came to the front instead: nothing arrived.
        if let Some(transfer) = transfer
            && self.tabs.tab(&id).is_some()
        {
            self.transfers.insert(id, transfer);
        }
        self.tabs_changed(cx);
        true
    }

    /// The row of tabs at `position`, as it was painted last, and the pane it is the row of.
    fn row_at(&self, position: Point<Pixels>) -> Option<(String, String)> {
        let row = self
            .tab_scroll
            .iter()
            .find(|(_, scroll)| scroll.bounds().contains(&position))
            .map(|(row, _)| row.clone())?;
        if !self.tabs.is_grouped() {
            return Some((row.clone(), row));
        }
        let view = self.tabs.tab_views.iter().find(|view| view.id == row)?;
        let pane = self.tabs.tab(&view.front)?.pane_id.clone();
        Some((row, pane))
    }

    /// Where a tab of another window let go at `position` is put: the pane, the tab it stands
    /// beside, and how (`onDrop` of `useTabDrop` and of `PaneCanvas`, for a tab that is not of
    /// this window).
    fn transfer_place(
        &mut self,
        position: Point<Pixels>,
    ) -> (String, Option<String>, TransferPlacement) {
        let along = |edge: Edge| match edge {
            Edge::Before => TransferPlacement::Before,
            Edge::After => TransferPlacement::After,
        };
        if let Some((row, pane_id)) = self.row_at(position) {
            if self.tabs.is_grouped() {
                return match self.strip_drop(&row, &pane_id, None, position, false) {
                    Some(StripPlace::Act { target, .. }) => (
                        pane_id,
                        target,
                        TransferPlacement::Side(PaneDirection::Right),
                    ),
                    Some(StripPlace::Line { target, edge, .. }) => (pane_id, target, along(edge)),
                    None => (pane_id, None, TransferPlacement::After),
                };
            }
            return match self.beside_at(&pane_id, position) {
                Some((target, edge)) => (pane_id, Some(target), along(edge)),
                None => (pane_id, None, TransferPlacement::After),
            };
        }
        let drag = CanvasDrag::External {
            transfer_id: Some(String::new()),
        };
        if let Some(aim) = self.canvas_aim_at(&drag, position) {
            let placement = match &aim.zone {
                DropZone::Center { .. } => TransferPlacement::Center,
                DropZone::Side { direction, .. } => TransferPlacement::Side(*direction),
                DropZone::Edge { direction, .. } => TransferPlacement::Edge(*direction),
                DropZone::View { side, .. } => TransferPlacement::View(*side),
            };
            // The rules say which pane takes it: at a side of a tab view, the one of what that
            // view has in front.
            let outcome = drop_on_canvas(
                &mut self.tabs,
                &drag,
                &aim.zone,
                &[],
                &mut self.launch_guard,
                Instant::now(),
                // No host is dropped here: a tab of another window is taken in.
                &|profile, _| profile,
            );
            if let DropOutcome::Receive { pane_id, .. } = outcome {
                return (pane_id, None, placement);
            }
        }
        (
            self.tabs.active_pane_id.clone(),
            None,
            TransferPlacement::After,
        )
    }
}

/// `TileDropHint`: the icon and the words of what letting go would do, filling what it is laid
/// over. Not `ready`, it is an offer: dashed, on the strip's own color.
fn tile_drop_hint(action: StripAction, ready: bool, theme: &Theme) -> Div {
    let p = theme.palette;
    let (glyph, words) = action.hint();
    let ink = if ready {
        p.primary.contrast_text
    } else {
        p.text.secondary
    };
    let mut hint = div()
        .flex()
        .items_center()
        .justify_center()
        .gap(px(4.))
        .rounded(px(6.))
        .bg(if ready { p.primary.main } else { p.sidebar });
    if !ready {
        hint = hint.border_1().border_dashed().border_color(ink);
    }
    hint.child(icon(glyph, 15., ink))
        .child(label(words).size(12.).weight(550.).color(ink).no_truncate())
}

/// The other Muxus window under a pointer at `position` in `window`, and the
/// pointer's place in it. `None` where window positions are unknown (Wayland).
pub(crate) fn window_under_pointer(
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
