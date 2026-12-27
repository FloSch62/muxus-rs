//! What the window takes of a drag apart from its rows of tabs (`layout/PaneCanvas.tsx`,
//! `canvas-drop.ts`, `host-drop.ts`, `PaneExitDrop` of `layout/AppShell.tsx`): whatever is
//! dragged over the canvas lands by one set of rules, on a side of a pane, in the pane's own
//! place or at a side of the whole window, and the place is drawn as the room it would take;
//! the heading of a pane let go outside the layout takes the pane out of its split; and the
//! button's release, wherever it happens, ends the drag and gives the keyboard back to the
//! tab in front.
//!
//! The rules are `muxus_app::state::canvas_drop`. A row of tabs takes what is dropped on it
//! by its own (`ui::tab_drag`), so the canvas aims at nothing there.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use muxus_app::features::environments::model::EnvironmentHost;
use muxus_app::features::hosts_tab::DraggedHosts;
use muxus_app::features::notices::tab_strip::{ScreenRect, should_detach_tab_drag};
use muxus_app::features::rex::tabs::rex_tabs;
use muxus_app::hosts::ManagedHost;
use muxus_app::hosts::drop::left_to_hosts_tab;
use muxus_app::hosts::session_row_actions::close_session_row;
use muxus_app::hosts::sidebar_sessions::{HostSessionRow, SessionNode};
use muxus_app::sidebar::tree_dnd::DragSource;
use muxus_app::state::canvas_drop::{
    CanvasAim, CanvasDrag, DropKind, DropOutcome, NewViewHolder, aim_canvas_drop, canvas_zone_at,
    drop_on_canvas, offers_tab_view, settle_new_view,
};
use muxus_app::state::pane_canvas::{EDGE_BAND, Insets, SheetPart, gutter_insets, plan_canvas};
use muxus_app::state::tab_canvas::is_on_screen;
use muxus_app::state::workspace_layout::{
    DropMargin, DropZone, LayoutRect, PaneDirection, ViewKind, ViewSide,
};
use muxus_core::rex::RexSession;
use muxus_ui::color::alpha;
use muxus_ui::gpui_kit::{
    AnyElement, App, AppContext, Bounds, Context, CursorStyle, DispatchPhase, Div, DragMoveEvent,
    InteractiveElement, IntoElement, MouseButton, MouseUpEvent, ParentElement, Pixels, Point,
    Render, SharedString, Stateful, StatefulInteractiveElement, Styled, Window, anchored, canvas,
    deferred, div, point, px, relative,
};
use muxus_ui::label::label;
use muxus_ui::theme::{ActiveTheme, Theme, layout, sheet};
use muxus_ui::widgets::button::elevation;
use muxus_ui::widgets::layer::TOAST_LAYER;
use muxus_ui::zoom::unzoom;

use crate::ui::features::shells;
use crate::ui::rail::DraggedRailItem;
use crate::ui::shell::AppShell;
use crate::ui::sidebar::SessionSidebar;
use crate::ui::sidebar_dnd::DraggedTreeRow;
use crate::ui::strip::DraggedTab;
use crate::ui::tab_drag::{StripAction, StripHint, window_under_pointer};

/// How long the box of the aim takes to its new room (`transition: left 90ms, top 90ms, width
/// 90ms, height 90ms`).
const AIM_MOVE: Duration = Duration::from_millis(90);

/// Above everything else of the window, as a tooltip is (`zIndex: 'tooltip'`).
const BADGE_LAYER: usize = TOAST_LAYER + 1;

/// The row of a session out of a list, on its way to a pane or to a row of tabs. One that has
/// a tab in this window acts as that tab once it leaves the list (`tabDragHandlers(tab)` in
/// `sidebar/SessionRow.tsx`); one that has none is a listed session (`beginSessionDrag` and
/// `draggedSession` of `canvas-drop.ts`): where it is let go it opens as a press on its row
/// opens it, and what opened is put there.
#[derive(Clone, Debug, PartialEq)]
pub struct DraggedSession {
    pub node: Arc<SessionNode>,
}

/// The row of a session starts a drag (`onDragStart` of `sidebar/SessionRow.tsx`): what a
/// list of sessions puts on each of its rows. It is the row's one drag: the list hears of
/// it for the order of its sessions, the window for where else it may land.
pub(crate) fn session_row_drag(
    row: Stateful<Div>,
    node: &Arc<SessionNode>,
    cx: &mut Context<SessionSidebar>,
) -> Stateful<Div> {
    let list = cx.entity_id();
    let sidebar = cx.entity().downgrade();
    let dragged = DraggedSession { node: node.clone() };
    row.on_drag(dragged, move |dragged, _, _, cx: &mut App| {
        let _ = sidebar.update(cx, |sidebar, cx| {
            sidebar.session_row_picked_up(&dragged.node, cx)
        });
        // The window the list is in hears of it.
        let shell = shells(cx)
            .into_iter()
            .find(|shell| shell.read(cx).sidebar.entity_id() == list);
        if let Some(shell) = shell {
            shell.update(cx, |shell, cx| {
                shell.session_drag_started(&dragged.node, cx)
            });
        }
        let name: SharedString = dragged.node.label.clone().into();
        cx.new(|_| DraggedSessionView(name))
    })
}

/// What follows the pointer while the row of a session is dragged: its name.
pub struct DraggedSessionView(pub SharedString);

impl Render for DraggedSessionView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let p = theme.palette;
        div()
            .px(px(10.))
            .py(px(3.))
            .rounded(px(6.))
            .bg(p.background_paper)
            .border_1()
            .border_color(p.divider)
            .child(
                label(self.0.clone())
                    .size(theme.typography.body2.size)
                    .color(p.text.primary)
                    .no_truncate(),
            )
    }
}

/// The room the aim is drawn in: a share of the canvas, less the gaps toward what is beside it
/// (`boxStyle(aim.zone.rect, gutterInsets(aim.zone.rect))`).
#[derive(Clone, Copy, Debug, PartialEq)]
struct AimBox {
    rect: LayoutRect,
    insets: Insets,
}

impl AimBox {
    fn of(aim: &CanvasAim) -> Self {
        let rect = aim.zone.rect();
        Self {
            rect,
            insets: gutter_insets(&rect),
        }
    }

    /// The box `t` of the way from here to `to`: each share and each gap on its own, as a
    /// transition of `calc(x% + n px)` runs.
    fn toward(self, to: AimBox, t: f32) -> AimBox {
        let share = |from: f64, to: f64| from + (to - from) * f64::from(t);
        let gap = |from: f32, to: f32| from + (to - from) * t;
        AimBox {
            rect: LayoutRect {
                x: share(self.rect.x, to.rect.x),
                y: share(self.rect.y, to.rect.y),
                width: share(self.rect.width, to.rect.width),
                height: share(self.rect.height, to.rect.height),
            },
            insets: Insets {
                top: gap(self.insets.top, to.insets.top),
                right: gap(self.insets.right, to.insets.right),
                bottom: gap(self.insets.bottom, to.insets.bottom),
                left: gap(self.insets.left, to.insets.left),
            },
        }
    }
}

/// The box of the aim on its way: where it set out from, and when.
#[derive(Clone, Copy, Debug)]
struct AimTravel {
    from: AimBox,
    started: Instant,
}

/// The pointer over an aim: a hand that holds what a drop there moves, and the mark of a copy
/// for what it leaves where it was (`dropEffect` of `move` and of `copy`).
pub(crate) fn aim_cursor(effect: DropKind) -> CursorStyle {
    match effect {
        DropKind::Move => CursorStyle::ClosedHand,
        DropKind::Copy => CursorStyle::DragCopy,
    }
}

/// CSS `ease`, which a transition without a timing function runs on:
/// `cubic-bezier(0.25, 0.1, 0.25, 1)` at `x` of its time.
fn ease(x: f32) -> f32 {
    let at = |a: f32, b: f32, t: f32| {
        3. * (1. - t) * (1. - t) * t * a + 3. * (1. - t) * t * t * b + t * t * t
    };
    if x <= 0. {
        return 0.;
    }
    if x >= 1. {
        return 1.;
    }
    let (mut low, mut high) = (0_f32, 1_f32);
    for _ in 0..24 {
        let middle = (low + high) / 2.;
        if at(0.25, 0.25, middle) < x {
            low = middle;
        } else {
            high = middle;
        }
    }
    at(0.1, 1., (low + high) / 2.)
}

/// What the canvas shows of a drag.
#[derive(Default)]
pub struct DropState {
    /// What is in the air over the canvas, and the place it would land at (`aim` of
    /// `PaneCanvas`).
    pub aim: Option<(CanvasDrag, CanvasAim)>,
    /// The listed session in the air, which a drop resumes.
    session: Option<DraggedSession>,
    /// The box of the aim on its way from where it was shown last.
    travel: Option<AimTravel>,
    /// What the pointer says letting go does, while the canvas aims, and the shape the
    /// pointer had of the drag before that.
    pointer: Option<(DropKind, Option<CursorStyle>)>,
    /// Where the pointer is while the heading of a pane is dragged outside the layout: the
    /// badge that says what letting go does there stands beside it (`PaneExitDrop`).
    pub exit: Option<Point<Pixels>>,
    /// The rows of tabs as what is dragged found them at its last move, by pane.
    strips: HashMap<String, Bounds<Pixels>>,
    /// A drag is on, as its moves told. Once it is gone without the window having heard the
    /// button's release, nothing of it stays on screen.
    live: bool,
}

impl DropState {
    /// Whether the box of the aim is on its way to a new place.
    #[cfg(test)]
    pub(crate) fn travels(&self) -> bool {
        self.travel.is_some()
    }

    /// A row of tabs says where it is, as what is dragged moves.
    pub(crate) fn note_strip(&mut self, pane_id: &str, bounds: Bounds<Pixels>) {
        self.strips.insert(pane_id.to_owned(), bounds);
    }

    /// Where the box of the aim is drawn at `now`.
    fn shown(&self, now: Instant) -> Option<AimBox> {
        let (_, aim) = self.aim.as_ref()?;
        let to = AimBox::of(aim);
        let Some(travel) = &self.travel else {
            return Some(to);
        };
        let t = now.duration_since(travel.started).as_secs_f32() / AIM_MOVE.as_secs_f32();
        Some(if t >= 1. {
            to
        } else {
            travel.from.toward(to, ease(t))
        })
    }
}

impl AppShell {
    /// Whether what the Hosts panel or a hosts tab has in the air is hosts
    /// (`useHostDragStore.getState().source?.kind === 'host'`): a folder opens nothing.
    pub(crate) fn hosts_in_the_air(&self, cx: &App) -> bool {
        matches!(
            self.sidebar.read(cx).drag.source,
            Some(DragSource::Host { .. })
        )
    }

    /// The drag of the row of a session started. An open row acts as its tab: the one in
    /// front, else one on screen, else the first of those that show it.
    pub(crate) fn session_drag_started(&mut self, node: &SessionNode, cx: &mut Context<Self>) {
        let shows = close_session_row(node);
        let state = &self.tabs;
        let tab = shows
            .iter()
            .find(|id| state.active_id.as_deref() == Some(id.as_str()))
            .or_else(|| shows.iter().find(|id| is_on_screen(&state.tab_views, id)))
            .or(shows.first())
            .filter(|id| state.tab(id).is_some())
            .cloned();
        match tab {
            Some(tab) => {
                self.tab_drag_started(&tab, cx);
                self.tab_motion.listed = true;
            }
            None => {
                self.tab_motion.dragging = None;
                self.tab_motion.let_go = None;
            }
        }
    }

    /// The canvas follows what is dragged (`onDragOverCapture` of `PaneCanvas`): a tab, hosts,
    /// a listed session, a tool of the rail. The listeners stand on the canvas itself, so they
    /// hear of a move ahead of what the panes show, which reads where the canvas aims.
    pub(crate) fn canvas_drops(
        &self,
        surface: Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        surface
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<DraggedTab>, window, cx| {
                    this.tab_took_keyboard(window, cx);
                    let tab_id = event.drag(cx).tab_id.clone();
                    let drag = CanvasDrag::Tab {
                        transfer_id: tab_id.clone(),
                        tab_id,
                    };
                    this.dragged_to(Some(drag), None, event.event.position, window, cx);
                }),
            )
            .on_drag_move(cx.listener(
                |this, event: &DragMoveEvent<DraggedRailItem>, window, cx| {
                    let drag = CanvasDrag::Rail(event.drag(cx).drag);
                    this.dragged_to(Some(drag), None, event.event.position, window, cx);
                },
            ))
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<DraggedTreeRow>, window, cx| {
                    let drag = this.hosts_in_the_air(cx).then_some(CanvasDrag::Hosts);
                    this.dragged_to(drag, None, event.event.position, window, cx);
                }),
            )
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<DraggedHosts>, window, cx| {
                    let drag = this.hosts_in_the_air(cx).then_some(CanvasDrag::Hosts);
                    this.dragged_to(drag, None, event.event.position, window, cx);
                }),
            )
            // The row of a session out of a list: one with a tab here acts as that tab.
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<DraggedSession>, window, cx| {
                    let position = event.event.position;
                    let (drag, session) = match this.tab_motion.dragging.clone() {
                        Some(tab_id) => (
                            CanvasDrag::Tab {
                                transfer_id: tab_id.clone(),
                                tab_id,
                            },
                            None,
                        ),
                        None => (CanvasDrag::Session, Some(event.drag(cx).clone())),
                    };
                    this.dragged_to(Some(drag), session, position, window, cx);
                }),
            )
    }

    /// "The press that began the drag took the keyboard along" (`tabDragHandlers`): a tab, the
    /// name of a group and the heading of a pane can be dragged, and what can "needs the press
    /// of the main mouse button" (`keepFocusOnPress`). The caret of the terminal is hollow for
    /// as long as the tab is in the air, and the tab in front has the keyboard again after.
    fn tab_took_keyboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !std::mem::replace(&mut self.tab_motion.canvas.live, true) {
            window.blur(cx);
        }
    }

    /// What is dragged moved to `position` of the window: the canvas aims where it would
    /// land, or at nothing, and the heading of a pane outside the layout gets its badge.
    pub(crate) fn dragged_to(
        &mut self,
        drag: Option<CanvasDrag>,
        session: Option<DraggedSession>,
        position: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let aim = drag.and_then(|drag| {
            let aim = self.canvas_aim_at(&drag, position)?;
            Some((drag, aim))
        });
        let exit = self.leaves_layout_at(position, window).then_some(position);
        let state = &mut self.tab_motion.canvas;
        state.live = true;
        state.session = session;
        if state.exit != exit {
            state.exit = exit;
            cx.notify();
        }
        self.set_canvas_aim(aim, cx);
    }

    /// `outside` of `PaneExitDrop`: the heading of a pane is dragged, and the pointer is in
    /// the window but neither over the canvas nor over a row of tabs.
    fn leaves_layout_at(&self, position: Point<Pixels>, window: &Window) -> bool {
        if !self.tab_motion.heading || self.tab_motion.dragging.is_none() {
            return false;
        }
        let viewport = Bounds::new(point(px(0.), px(0.)), window.viewport_size());
        let strips = &self.tab_motion.canvas.strips;
        viewport.contains(&position)
            && !self.geometry.canvas.get().contains(&position)
            && !strips.values().any(|strip| strip.contains(&position))
    }

    /// The canvas aims at another place, or at none. The box moves to the room of a new aim;
    /// one that appears is there at once.
    pub(crate) fn set_canvas_aim(
        &mut self,
        aim: Option<(CanvasDrag, CanvasAim)>,
        cx: &mut Context<Self>,
    ) {
        let state = &mut self.tab_motion.canvas;
        if state.aim == aim {
            return;
        }
        let now = Instant::now();
        let travel = match (&state.aim, &aim) {
            // `'@media (prefers-reduced-motion: reduce)': { transition: 'none' }`.
            _ if cx.reduce_motion() => None,
            (Some((_, was)), Some((_, next))) if AimBox::of(was) != AimBox::of(next) => state
                .shown(now)
                .map(|from| AimTravel { from, started: now }),
            (Some(_), Some(_)) => state.travel,
            _ => None,
        };
        state.travel = travel;
        state.aim = aim;
        cx.notify();
    }

    /// `aimAt`: where what is dragged would land on the canvas at `position` of the window,
    /// and what letting go there is called. `None` where the canvas takes nothing: off the
    /// canvas, on a pane's own row of tabs, where a drop would change nothing, and over a
    /// hosts tab for hosts, which that tab files in its folders.
    pub(crate) fn canvas_aim_at(
        &self,
        drag: &CanvasDrag,
        position: Point<Pixels>,
    ) -> Option<CanvasAim> {
        let canvas = self.geometry.canvas.get();
        let (width, height) = (unzoom(canvas.size.width), unzoom(canvas.size.height));
        if width <= 0. || height <= 0. || !canvas.contains(&position) {
            return None;
        }
        let x = unzoom(position.x - canvas.origin.x);
        let y = unzoom(position.y - canvas.origin.y);
        let frame = if self.focus_mode { 0. } else { 1. };
        let plan = plan_canvas(&self.tabs, None, self.focus_mode);
        let over = plan.sheet_at(x, y, (width, height), layout::TAB_STRIP_HEIGHT, frame);
        // A row of tabs takes what is dropped on it by its own rules.
        if matches!(over, Some((_, SheetPart::Strip))) {
            return None;
        }
        // Keep a narrow band at the very top for a full-width row. The rest of a heading is a
        // large swap target, even on panes along the canvas border.
        let tab = matches!(drag, CanvasDrag::Tab { .. } | CanvasDrag::External { .. });
        let heading = match over {
            Some((pane, SheetPart::Heading)) if tab && y > sheet::GAP => {
                Some(pane.pane.id.as_str())
            }
            _ => None,
        };
        let margin = self.tabs.is_grouped().then(|| DropMargin {
            x: f64::from(EDGE_BAND / width),
            y: f64::from(EDGE_BAND / height),
        });
        // The left and the right side of the window are where one more tab view opens.
        let offered = |side: ViewSide| offers_tab_view(&self.tabs, drag, side);
        let tab_id = match drag {
            CanvasDrag::Tab { tab_id, .. } => Some(tab_id.as_str()),
            _ => None,
        };
        let zone = canvas_zone_at(
            &self.tabs,
            f64::from(x / width),
            f64::from(y / height),
            margin,
            heading,
            Some(&offered),
            tab_id,
        );
        let over_hosts_tab = matches!(over, Some((pane, SheetPart::Content))
            if pane.pane.active_tab_id.as_deref()
                .and_then(|id| self.tabs.tab(id))
                .is_some_and(|tab| tab.view == Some(ViewKind::Hosts)));
        if left_to_hosts_tab(drag, zone.as_ref(), over_hosts_tab) {
            return None;
        }
        aim_canvas_drop(&self.tabs, drag, zone.as_ref())
    }

    /// `event.dataTransfer.dropEffect = found.aim.effect`: while the canvas aims, the pointer
    /// says whether letting go moves what is dragged or leaves it where it was; away from an
    /// aim it has the shape the drag gave it.
    fn show_aim_in_pointer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = &mut self.tab_motion.canvas;
        let effect = state.aim.as_ref().map(|(_, aim)| aim.effect);
        if state.pointer.map(|(shown, _)| shown) == effect || !cx.has_active_drag() {
            return;
        }
        let own = match state.pointer {
            Some((_, own)) => own,
            None => cx.active_drag_cursor_style(),
        };
        let shape = match effect {
            Some(effect) => aim_cursor(effect),
            None => own.unwrap_or(CursorStyle::Arrow),
        };
        state.pointer = effect.map(|effect| (effect, own));
        cx.set_active_drag_cursor_style(shape, window);
    }

    /// The aim on the canvas (`aim` of `PaneCanvas`): the sheet that lands there, drawn where
    /// it will be, with the accent's hairline and wash and, where the place alone does not say
    /// it, the name of what letting go does. It lies over the sheets and the dividers.
    pub(crate) fn render_canvas_aim(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.show_aim_in_pointer(window, cx);
        let now = Instant::now();
        let state = &mut self.tab_motion.canvas;
        let shown = state.shown(now)?;
        let (_, aim) = state.aim.as_ref()?;
        let (to, name) = (AimBox::of(aim), aim.label.clone());
        let place = match &aim.zone {
            DropZone::Center { .. } => "center",
            DropZone::View { .. } => "view",
            DropZone::Side { .. } => "side",
            DropZone::Edge { .. } => "edge",
        };
        if state.travel.is_some() {
            if shown == to {
                state.travel = None;
            } else {
                window.request_animation_frame();
            }
        }
        let p = cx.theme().palette;
        let primary = p.primary.main;
        let pill = name.map(|name| {
            div()
                .debug_selector(|| "drop-aim-label".into())
                .flex_none()
                .px(px(10.))
                .py(px(4.))
                .rounded(px(999.))
                .bg(primary)
                .child(
                    label(name)
                        .size(12.5)
                        .weight(500.)
                        .color(p.primary.contrast_text)
                        .no_truncate(),
                )
        });
        Some(
            div()
                .debug_selector(move || format!("drop-aim-{place}"))
                .absolute()
                .left(relative(shown.rect.x as f32))
                .top(relative(shown.rect.y as f32))
                .w(relative(shown.rect.width as f32))
                .h(relative(shown.rect.height as f32))
                .pt(px(shown.insets.top))
                .pr(px(shown.insets.right))
                .pb(px(shown.insets.bottom))
                .pl(px(shown.insets.left))
                .child(
                    div()
                        .debug_selector(|| "drop-aim".into())
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(sheet::RADIUS))
                        .border_1()
                        .border_color(alpha(primary, 0.55))
                        .bg(alpha(primary, 0.14))
                        .children(pill),
                )
                .into_any_element(),
        )
    }

    /// What a drag needs of the whole window: the button's release wherever it happens,
    /// inside the window or not; Escape, which calls a drag off as it does on a page; and the
    /// badge beside the pointer while the heading of a pane is outside the layout.
    pub fn render_tab_drag_listener(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        // A drag that ended where the window did not hear of it leaves nothing behind.
        let gone = self.tab_motion.canvas.live && !cx.has_active_drag();
        let shell = cx.entity().downgrade();
        // Escape is heard ahead of whatever has the keyboard, a terminal as a rule, which
        // would take the key for its program.
        if self.tab_motion.escape.is_none() {
            let called_off = shell.clone();
            let keys = cx.intercept_keystrokes(move |event, window, cx| {
                if event.keystroke.key != "escape" || !cx.has_active_drag() {
                    return;
                }
                cx.stop_active_drag(window);
                cx.stop_propagation();
                let _ = called_off.update(cx, |shell, cx| shell.drag_ended(window, cx));
            });
            self.tab_motion.escape = Some(keys);
        }
        let listeners = canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                if gone {
                    let ended = shell.clone();
                    window.on_next_frame(move |window, cx| {
                        let _ = ended.update(cx, |shell, cx| shell.drag_ended(window, cx));
                    });
                }
                let let_go = shell.clone();
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture || event.button != MouseButton::Left {
                        return;
                    }
                    let position = event.position;
                    let _ = let_go.update(cx, |shell, cx| shell.drag_let_go(position, window, cx));
                });
            },
        )
        .absolute()
        .size_0();
        let theme = *cx.theme();
        let badge = self
            .tab_motion
            .canvas
            .exit
            .map(|position| exit_badge(position, &theme));
        Some(
            div()
                .absolute()
                .size_0()
                .child(listeners)
                .children(badge)
                .into_any_element(),
        )
    }

    /// Nothing is dragged any more: no row and no place on the canvas shows where it would
    /// have landed.
    fn drag_over(&mut self, cx: &mut Context<Self>) {
        let motion = &mut self.tab_motion;
        motion.dragging = None;
        motion.group = false;
        motion.heading = false;
        motion.canvas = DropState::default();
        self.clear_strip_aim(cx);
        cx.notify();
    }

    /// A drag ended with nothing let go: Escape called it off, or it ended where the window
    /// did not hear of it (`onDragEnd` of `tabDragHandlers`, which a page hears either way).
    fn drag_ended(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tab_motion.dragging.is_some() {
            self.give_keyboard_back(window, cx);
        }
        self.drag_over(cx);
    }

    /// The press that began the drag of a tab took the keyboard along: the tab in front has
    /// it again once what the drop changed is known (`focusActiveTab`).
    fn give_keyboard_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.defer_in(window, |this, window, cx| {
            if let Some(active) = this.tabs.active_id.clone() {
                this.focus_tab_content(&active, window, cx);
            }
        });
    }

    /// The button was let go. The canvas takes what it aimed at, and the heading of a pane
    /// outside the layout leaves its split; otherwise the row under the pointer, or what a
    /// pane shows, hears of the drop after this. A tab let go outside the window goes to the
    /// Muxus window under the pointer, or into a window of its own (`detachTabToNewWindow`).
    fn drag_let_go(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.tab_motion.dragging.is_none() && !cx.has_active_drag() {
            return;
        }
        let motion = &mut self.tab_motion;
        let dragged = motion.dragging.take();
        let heading = std::mem::take(&mut motion.heading);
        let state = std::mem::take(&mut motion.canvas);
        cx.notify();
        if dragged.is_some() {
            self.give_keyboard_back(window, cx);
        }
        if let Some((drag, aim)) = state.aim {
            // No row, and nothing a pane shows, hears of a drop the canvas takes.
            self.clear_strip_aim(cx);
            cx.stop_active_drag(window);
            self.drop_on_canvas_at(&drag, &aim, state.session.as_ref(), cx);
            return;
        }
        if let Some(tab_id) = dragged
            .as_deref()
            .filter(|_| heading && state.exit.is_some())
        {
            self.clear_strip_aim(cx);
            cx.stop_active_drag(window);
            self.tabs.separate_tab(tab_id);
            self.tabs_changed(cx);
            return;
        }
        self.strips_let_go(cx);
        self.tab_motion.let_go = dragged.clone();
        let Some(tab_id) = dragged else {
            return;
        };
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

    /// The hosts in the air, in the order they were picked up, their drag being over with
    /// this (`useHostDragStore`, and the hosts `dropOnCanvas` is given). A page opens in a
    /// window of its own next to the tabs: it has no tab to place.
    fn take_dragged_hosts(&mut self, cx: &mut Context<Self>) -> Vec<ManagedHost> {
        let drag = self.sidebar.update(cx, |sidebar, cx| sidebar.take_drag(cx));
        self.end_hosts_tab_drag(cx);
        let Some(DragSource::Host { hosts: dragged }) = &drag.source else {
            return Vec::new();
        };
        let all = self.all_managed_hosts();
        let dragged: Vec<ManagedHost> = dragged
            .iter()
            .filter_map(|dragged| all.iter().find(|host| host.key() == dragged.host_key))
            .cloned()
            .collect();
        self.open_web_hosts_of(&dragged, cx)
    }

    /// `dropOnCanvas`: do what was aimed.
    pub(crate) fn drop_on_canvas_at(
        &mut self,
        drag: &CanvasDrag,
        aim: &CanvasAim,
        session: Option<&DraggedSession>,
        cx: &mut Context<Self>,
    ) {
        let hosts = match drag {
            CanvasDrag::Hosts => self.take_dragged_hosts(cx),
            _ => Vec::new(),
        };
        // Each host opens what a press on its row opens: a session a server keeps, where
        // new terminals are those.
        let new = self.new_terminals(false, cx);
        let outcome = drop_on_canvas(
            &mut self.tabs,
            drag,
            &aim.zone,
            &hosts,
            &mut self.launch_guard,
            Instant::now(),
            &|profile, saved| new.profile(profile, saved),
        );
        match (outcome, session) {
            (resume @ DropOutcome::Resume { .. }, Some(session)) => {
                self.resume_dropped_session(session, resume, cx);
            }
            _ => self.tabs_changed(cx),
        }
    }

    /// `resumeDroppedSession`: the listed session opens as a press on its row opens it
    /// (`openListedRexSession`), and what opened has the tab view that was kept open for it,
    /// or fills the place of the tab it was dropped on. The window's Rex hub opens it, and
    /// may read the host first: where it was let go is kept until the hub is done.
    pub(crate) fn resume_dropped_session(
        &mut self,
        session: &DraggedSession,
        resume: DropOutcome,
        cx: &mut Context<Self>,
    ) {
        let DropOutcome::Resume {
            target,
            direction,
            edge,
            holder,
        } = resume
        else {
            return;
        };
        // A row with a tab in this window acts as that tab and never gets here
        // (`session_drag_started`): what is resumed is a session a server keeps, or one
        // terminal of it.
        let (key, kept, terminal) = match &session.node.row {
            HostSessionRow::KeptSession { host, session, .. } => (&host.key, session, None),
            HostSessionRow::KeptTerminal {
                host,
                session,
                terminal,
                ..
            } => (&host.key, session, Some(terminal)),
            HostSessionRow::Tab { .. } => return self.dropped_session_opened(None, holder, cx),
        };
        let Some((host, opened)) = self.open_kept_session(key, kept, terminal, cx) else {
            return self.dropped_session_opened(None, holder, cx);
        };
        let place = SessionPlace {
            host,
            session: kept.clone(),
            target,
            direction,
            edge,
        };
        self.tabs_changed(cx);
        // Also where the hub had nothing to read: the tabs it opens are in the window once
        // it has been heard (`RexHubEvent::Tabs`), which is after this.
        cx.spawn(async move |this, cx| {
            // Nothing came of it where the hub is gone: only the tab view goes back.
            let place = opened.wait().await.map(|()| place);
            let _ = this.update(cx, |this, cx| {
                this.dropped_session_opened(place, holder, cx);
            });
        })
        .detach();
    }

    /// The hub is done with the session that was let go: what opened goes where it was let
    /// go (the rest of `resumeDroppedSession`). `place` is `None` where nothing could open.
    fn dropped_session_opened(
        &mut self,
        place: Option<SessionPlace>,
        holder: Option<NewViewHolder>,
        cx: &mut Context<Self>,
    ) {
        if let Some(holder) = &holder {
            settle_new_view(&mut self.tabs, holder);
        } else if let Some(place) = place
            && let Some(target) = place.target
            && self.tabs.is_grouped()
            && let Some(front) = self.tabs.active_id.clone()
            // Login may have been cancelled, or the session may have ended while connecting:
            // only a tab of the session is put there.
            && rex_tabs(&self.tabs.tabs, &place.host, Some(&place.session))
                .iter()
                .any(|tab| tab.id == front)
            && front != target
        {
            self.tabs
                .fill_pane(&front, &target, place.direction, place.edge);
        }
        self.tabs_changed(cx);
    }
}

/// Where a listed session was let go, kept until the window's Rex hub has opened it.
struct SessionPlace {
    host: EnvironmentHost,
    session: RexSession,
    /// The tab it was dropped on, whose place what opened fills.
    target: Option<String>,
    direction: Option<PaneDirection>,
    edge: bool,
}

impl AppShell {
    /// `MUXUS_SCENE=drop-…`: the first tab held in the air over the window, each the way the
    /// same drag is held in the demo sandbox of the original, for comparing the two side by
    /// side (`ui/scenes.rs` opens web-01, runs `status` there and brings web-02 in front).
    ///
    /// - `drop-side`: over the right side of the pane.
    /// - `drop-view`: over the left border of the window.
    /// - `drop-hint`: over the middle of the tab in front.
    /// - `drop-exit`: shown at the right of the tab in front, and the heading of its pane
    ///   held outside the layout, over the Hosts panel.
    /// - `drop-open-in`: the two side by side, and no tab but a host out of the Hosts panel
    ///   over the row of tabs.
    pub(crate) fn hold_in_the_air(&mut self, scene: &str, cx: &mut Context<Self>) {
        let (Some(dragged), Some(front)) = (
            self.tabs.tabs.first().map(|tab| tab.id.clone()),
            self.tabs.active_id.clone(),
        ) else {
            return;
        };
        // The two share the room first, as they do in the sandbox by then.
        if matches!(scene, "drop-exit" | "drop-open-in") {
            self.tabs
                .show_beside(&dragged, PaneDirection::Right, Some(&front), None);
            self.tabs_changed(cx);
        }
        // The press that picked it up took the keyboard (`tab_took_keyboard`), which the tab
        // in front has got by then for the change just made.
        cx.spawn(async move |_, cx| {
            let pause = cx.background_executor().timer(Duration::from_millis(300));
            pause.await;
            cx.update(|cx| {
                for window in cx.windows() {
                    let _ = window.update(cx, |_, window, cx| window.blur(cx));
                }
            });
        })
        .detach();
        cx.notify();
        if scene == "drop-open-in" {
            let active = self.tabs.active_id.as_deref();
            self.tab_motion.open_in = active
                .and_then(|id| self.tabs.tab(id))
                .map(|tab| tab.pane_id.clone());
            return;
        }
        self.tab_motion.dragging = Some(dragged.clone());
        match scene {
            "drop-hint" => {
                let Some(pane_id) = self.tabs.tab(&front).map(|tab| tab.pane_id.clone()) else {
                    return;
                };
                self.tab_motion.hint = Some(StripHint {
                    pane_id,
                    target: Some(front),
                    group: false,
                    action: StripAction::Join,
                });
            }
            "drop-exit" => {
                self.tab_motion.heading = true;
                self.tab_motion.canvas.exit = Some(point(px(151.), px(520.)));
            }
            _ => {
                let canvas = self.geometry.canvas.get();
                let x = if scene == "drop-view" {
                    canvas.left() + px(9.)
                } else {
                    canvas.left() + canvas.size.width * 0.9
                };
                let drag = CanvasDrag::Tab {
                    transfer_id: dragged.clone(),
                    tab_id: dragged,
                };
                let aim = self.canvas_aim_at(&drag, point(x, canvas.center().y));
                self.set_canvas_aim(aim.map(|aim| (drag, aim)), cx);
            }
        }
    }
}

/// The badge of `PaneExitDrop`: beside the pointer and kept inside the window, above it, or
/// under it near the window's top.
fn exit_badge(position: Point<Pixels>, theme: &Theme) -> impl IntoElement {
    let p = theme.palette;
    let top = if unzoom(position.y) < 48. {
        position.y + px(18.)
    } else {
        position.y - px(42.)
    };
    deferred(
        anchored()
            .position(point(position.x + px(14.), top))
            .snap_to_window_with_margin(px(4.))
            .child(
                div()
                    .debug_selector(|| "pane-exit-badge".into())
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .bg(p.primary.main)
                    .shadow(elevation(3, theme))
                    .child(
                        label("Remove from split · Keep tab open")
                            .size(13.)
                            .weight(550.)
                            .color(p.primary.contrast_text)
                            .no_truncate(),
                    ),
            ),
    )
    .with_priority(BADGE_LAYER)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_box_of_an_aim_eases_to_its_new_room() {
        assert_eq!(ease(0.), 0.);
        assert_eq!(ease(1.), 1.);
        // `ease` is ahead of the clock from the start.
        assert!(ease(0.25) > 0.35 && ease(0.25) < 0.45);
        assert!(ease(0.5) > 0.78 && ease(0.5) < 0.83);
        let left = AimBox {
            rect: LayoutRect {
                x: 0.,
                y: 0.,
                width: 0.5,
                height: 1.,
            },
            insets: Insets {
                right: 3.,
                ..Insets::NONE
            },
        };
        let right = AimBox {
            rect: LayoutRect {
                x: 0.5,
                y: 0.,
                width: 0.5,
                height: 1.,
            },
            insets: Insets {
                left: 3.,
                ..Insets::NONE
            },
        };
        let half = left.toward(right, 0.5);
        assert_eq!(half.rect.x, 0.25);
        assert_eq!(half.rect.width, 0.5);
        assert_eq!((half.insets.left, half.insets.right), (1.5, 1.5));
        assert_eq!(left.toward(right, 1.), right);
    }
}
