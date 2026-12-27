//! The pane canvas (`layout/PaneCanvas.tsx`, `layout/SplitDivider.tsx`): with the one shared
//! strip a row of tab strips, one for each tab view, and under it the canvas on which every
//! pane is a sheet; what each sheet shows; and the dividers in the gaps between the sheets.
//!
//! Upstream keeps the panes, what the tabs show and the dividers as siblings of one layer, so
//! that reshaping the tree never unmounts a terminal. Here a terminal is an entity that
//! outlives the elements drawn for it, so what a pane shows is drawn inside its sheet, and
//! only for the tab each pane has in front. Where the boxes stand is worked out in
//! `muxus_app::state::pane_canvas`.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use muxus_app::features::sftp::editor::workspace::RemoteEditorWorkspace;
use muxus_app::state::pane_canvas::{
    CanvasPlan, DividerKey, HALF_GAP, PaneBox, PaneHeader, SessionContent, StripBox, TabContent,
    highlighted_panes, key_ratio, plan_canvas, previewed_canvas, ratio_at, tab_content,
    terminal_in_front,
};
use muxus_app::state::pane_surface::PaneSurfaces;
use muxus_app::state::tab_focus::Arrival;
use muxus_app::state::tab_groups::TabLabel;
use muxus_app::state::tab_titles::tab_title;
use muxus_app::state::tab_views::view_labels;
use muxus_app::state::tabs::TerminalTab;
use muxus_app::state::workspace_layout::{FlatDivider, LayoutRect, PaneTool, SplitDirection};
use muxus_ui::color::{ColorMove, alpha, over, try_hex};
use muxus_ui::gpui_kit::{
    AnyElement, AnyView, App, Bounds, Context, CursorStyle, DispatchPhase, Div, ElementId,
    FocusHandle, Hsla, InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, SharedString, StatefulInteractiveElement,
    StyleRefinement, Styled, Window, canvas, div, px, relative,
};
use muxus_ui::theme::{ActiveTheme, Theme, sheet};
use muxus_ui::widgets::focus::focus_visible;
use muxus_ui::widgets::layer::window_layer;

use crate::ui::shell::AppShell;

/// How far the ring that rounds a sheet's corners reaches beyond the sheet: far enough to
/// cover the square corners of what the sheet shows.
const CORNER_MASK: f32 = 5.;
/// Where a split drag's layer is drawn among the window's layers: under the dialogs.
const DRAG_LAYER: usize = 1;

// The sheets leave the gap the theme names, half of it each.
const _: () = assert!(sheet::GAP == 2. * HALF_GAP);

/// Bounds of the canvas and of each tab from the last paint, for drags.
#[derive(Default)]
pub struct PaneGeometry {
    pub canvas: Cell<Bounds<Pixels>>,
    pub tabs: RefCell<HashMap<String, Bounds<Pixels>>>,
}

/// A divider being dragged.
#[derive(Clone, Debug)]
pub struct SplitDrag {
    pub split_id: String,
    pub direction: SplitDirection,
    /// The room of the split on the canvas.
    pub bounds: LayoutRect,
    /// The ratio the pointer asks for (`pendingRatio`): the split's own until the pointer moves.
    pub ratio: f64,
    /// The pointer moved: the canvas shows the split at `ratio` before it is let go.
    pub previewing: bool,
}

/// What the pane canvas keeps between frames.
#[derive(Default)]
pub struct CanvasState {
    /// The divider being dragged.
    pub drag: Option<SplitDrag>,
    /// Each divider's stop in the window's Tab order, by its split.
    dividers: HashMap<String, FocusHandle>,
    /// The dividers the pointer is on.
    reached: HashSet<String>,
    /// The edge of each sheet in view and the line of each divider, by pane and by split,
    /// which take 120 ms to change their color.
    edges: HashMap<String, ColorMove>,
    lines: HashMap<String, ColorMove>,
    /// What each tab in front paints its pane with (`usePaneSurfaceStore`).
    pub surfaces: PaneSurfaces,
    /// The tool panes' connections and views (`ui::tool_pane`).
    pub tools: crate::ui::tool_pane::ToolPanes,
    /// The host monitors of the monitor tabs (`ui::monitor_tab`).
    pub monitor: crate::ui::monitor_tab::MonitorTabs,
    /// The tabs that close by themselves and are not gone yet, each with where its terminal
    /// takes the keyboard: closing waits for the questions about unsaved files.
    closing_by_itself: HashMap<String, Option<FocusHandle>>,
    /// How the tab in front came there, where that is no request for the keyboard
    /// (`arrival` of `tab-focus.ts`): asked by what shows the tab the next time the window is
    /// brought in line with its tabs, and spent with that.
    arrival: Option<Arrival>,
}

/// `transition: border-color 120ms` of a sheet, and `opacity 120ms, background-color 120ms` of
/// the line of a divider.
const EDGE_FADE: Duration = Duration::from_millis(120);

/// The color `key` shows at `now` on its way to `target`: one that is new is there at
/// once, one that changes takes [`EDGE_FADE`] to do so.
fn on_its_way(
    colors: &mut HashMap<String, ColorMove>,
    key: &str,
    target: Hsla,
    now: Instant,
    window: &mut Window,
) -> Hsla {
    let color = colors
        .entry(key.to_owned())
        .or_insert_with(|| ColorMove::at(target, now));
    color.toward(target, now, EDGE_FADE);
    if color.moving(now, EDGE_FADE) {
        window.request_animation_frame();
    }
    color.shown(now, EDGE_FADE)
}

#[cfg(test)]
impl CanvasState {
    /// The color the edge of a sheet shows at `now`, and whether it is on its way to
    /// another.
    pub(crate) fn edge_of(&self, pane_id: &str, now: Instant) -> Option<(Hsla, bool)> {
        let edge = self.edges.get(pane_id)?;
        Some((edge.shown(now, EDGE_FADE), edge.moving(now, EDGE_FADE)))
    }

    /// The same for the line of a divider, by its split.
    pub(crate) fn line_of(&self, split_id: &str, now: Instant) -> Option<(Hsla, bool)> {
        let line = self.lines.get(split_id)?;
        Some((line.shown(now, EDGE_FADE), line.moving(now, EDGE_FADE)))
    }
}

/// What every sheet of one frame is drawn with.
struct SheetFrame {
    /// The panes input goes to (`highlightedPaneIds`).
    highlighted: HashSet<String>,
    /// They wear the accent outline (`outlineHighlighted`).
    outline: bool,
    /// The focus mode: no chrome, panes edge to edge (`hideChrome`).
    hide_chrome: bool,
    /// The canvas's width at the last paint, in CSS pixels.
    width: f32,
}

/// What the canvas tells what a tab shows about its place.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TabShown {
    /// The width it is given, in CSS pixels at the last paint (for what lays itself out by
    /// its container's width).
    pub width: f32,
}

impl AppShell {
    /// The one shared strip follows its preference (`useLayoutEffect(() => setGrouped(groupTabs))`
    /// of `AppShell.tsx`): called where the window is made and where its preferences change.
    pub(crate) fn sync_tab_grouping(&mut self, cx: &mut Context<Self>) {
        let grouped = muxus_app::state::window_prefs::group_tabs(&self.prefs);
        if self.tabs.is_grouped() == grouped {
            return;
        }
        self.tabs.set_grouped(grouped);
        // A window still being made has no tabs to tell anyone about.
        if !self.tabs.tabs.is_empty() {
            self.tabs_changed(cx);
        }
    }

    /// `comeToFront('unattended', …)`: `tab_id` closes by itself, and the tab that comes to
    /// the front for it leaves the keyboard with whoever types elsewhere. Call it right
    /// before the tab is asked to close: the tab goes once the questions about its unsaved
    /// files are answered, and the arrival is counted from then.
    pub(crate) fn tab_closes_by_itself(
        &mut self,
        tab_id: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A tab that is gone already brings nothing to the front.
        if self.tabs.tab(tab_id).is_none() {
            return;
        }
        let keyboard = self
            .terminal_of(tab_id)
            .map(|view| view.read(cx).focus_handle().clone());
        self.canvas
            .closing_by_itself
            .insert(tab_id.to_owned(), keyboard);
    }

    /// The close of `ids` was called off at a question: they stay, and one of them that is
    /// closed by hand later goes like any other tab (`requestCloseTabs` returns at a
    /// question answered with no, before it gets to `comeToFront('unattended', …)`).
    pub(crate) fn close_called_off(&mut self, ids: &[String]) {
        self.canvas
            .closing_by_itself
            .retain(|id, _| !ids.contains(id));
    }

    /// Whether `tab_id` is still expected to close by itself, for a test.
    #[cfg(test)]
    pub(crate) fn closes_by_itself(&self, tab_id: &str) -> bool {
        self.canvas.closing_by_itself.contains_key(tab_id)
    }

    /// The tabs that closed by themselves since the last frame are an unattended arrival of
    /// the tab now in front. Where the keyboard was in one of them nobody types elsewhere:
    /// it is given up, as a page's body has it once what had it is gone.
    fn settle_tab_arrival(&mut self, window: &mut Window, cx: &mut App) {
        if self.canvas.closing_by_itself.is_empty() {
            return;
        }
        let tabs = &self.tabs;
        let gone: Vec<String> = self
            .canvas
            .closing_by_itself
            .keys()
            .filter(|id| tabs.tab(id).is_none())
            .cloned()
            .collect();
        for id in gone {
            let typed_in = self
                .canvas
                .closing_by_itself
                .remove(&id)
                .flatten()
                .is_some_and(|keyboard| keyboard.contains_focused(window, cx));
            if typed_in {
                window.blur(cx);
            }
            self.canvas.arrival = Some(Arrival::Unattended);
        }
    }

    /// `leavesKeyboard`: the tab in front came there by itself while someone types
    /// elsewhere, so what it shows does not take the keyboard. Nobody types while the body
    /// has it (`document.activeElement !== document.body`).
    pub(crate) fn leaves_keyboard(&mut self, window: &mut Window, cx: &mut App) -> bool {
        self.settle_tab_arrival(window, cx);
        self.canvas.arrival == Some(Arrival::Unattended)
            && window
                .focused(cx)
                .is_some_and(|focused| focused != self.body_focus)
    }

    /// `tabArrival`, for the views that are told once that their tab came to the front
    /// (`ui::session_views`, the last to ask in a frame): the arrival is spent with it.
    pub(crate) fn take_tab_arrival(
        &mut self,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Arrival> {
        self.settle_tab_arrival(window, cx);
        self.canvas.arrival.take()
    }

    /// `PaneCanvas`.
    pub fn render_pane_canvas(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let hide_chrome = self.focus_mode;
        let preview = self
            .canvas
            .drag
            .as_ref()
            .filter(|drag| drag.previewing)
            .map(|drag| previewed_canvas(&self.tabs, &drag.split_id, drag.ratio));
        let plan = plan_canvas(&self.tabs, preview.as_ref(), hide_chrome);
        // What is not a terminal reads only while its tab is on screen.
        let in_view = plan.tabs_in_view();
        self.sync_tool_panes(&in_view, window, cx);
        self.sync_monitor_tabs(&in_view, window, cx);
        self.sync_pane_surfaces(&plan, cx);
        self.canvas.dividers.retain(|split_id, _| {
            plan.dividers
                .iter()
                .any(|divider| &divider.split_id == split_id)
        });
        // The pane headings wear the color of the layout their tab is in.
        let labels = if self.tabs.is_grouped() {
            view_labels(
                &self.tabs.tab_views,
                &self.tabs.tabs,
                self.tabs.group_headers,
            )
        } else {
            Default::default()
        };
        let frame = SheetFrame {
            highlighted: highlighted_panes(
                &self.tabs.active_pane_id,
                self.multi_exec.read(cx).pane_ids(&self.tabs),
            ),
            outline: self.prefs.active_pane_border && plan.panes_in_view() > 1,
            hide_chrome,
            width: muxus_ui::zoom::unzoom(self.geometry.canvas.get().size.width),
        };

        let mut column = div().size_full().flex().flex_col().overflow_hidden();
        if !plan.strips.is_empty() {
            column = column.child(self.render_tab_views(&plan.strips, frame.width, window, cx));
        }
        let geometry = self.geometry.clone();
        let mut surface = div()
            .id("pane-canvas")
            .debug_selector(|| "pane-canvas".into())
            .relative()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .child(
                canvas(
                    move |bounds, _, _| geometry.canvas.set(bounds),
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            );
        // What is dragged over the canvas lands by the drops' rules (`ui::canvas_drop`).
        surface = self.canvas_drops(surface, cx);
        // A pane that fills its tab view lies over the others of that view: they are not
        // drawn, and it is drawn last.
        let (above, under): (Vec<&PaneBox>, Vec<&PaneBox>) = plan
            .panes
            .iter()
            .filter(|pane| pane.in_view)
            .partition(|pane| pane.zoomed);
        // A sheet or a divider that comes into view has its color at once.
        let in_view = |pane: &&PaneBox| pane.in_view;
        let shown: HashSet<&str> = plan
            .panes
            .iter()
            .filter(in_view)
            .map(|pane| pane.pane.id.as_str())
            .collect();
        self.canvas
            .edges
            .retain(|pane, _| shown.contains(pane.as_str()));
        let parted: HashSet<&str> = plan
            .dividers
            .iter()
            .map(|divider| divider.split_id.as_str())
            .collect();
        self.canvas
            .lines
            .retain(|split, _| parted.contains(split.as_str()));
        self.canvas
            .reached
            .retain(|split| parted.contains(split.as_str()));
        for pane in under.into_iter().chain(above) {
            let label = pane
                .pane
                .active_tab_id
                .as_deref()
                .and_then(|id| labels.get(id));
            surface = surface.child(self.render_pane(pane, label, &frame, window, cx));
        }
        for divider in &plan.dividers {
            surface = surface.child(self.render_divider(divider, hide_chrome, window, cx));
        }
        // Where what is dragged would land, over the sheets and the dividers.
        surface = surface.children(self.render_canvas_aim(window, cx));
        surface = surface.children(self.render_split_drag(window, cx));
        column.child(surface).into_any_element()
    }

    /// The rows of tabs over the canvas (`data-muxus-tab-views`): one for each tab view, as
    /// wide as the part of the canvas the view has.
    fn render_tab_views(
        &mut self,
        strips: &[StripBox],
        canvas_width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let zoomed = self.tabs.zoomed_pane_id.is_some();
        let mut row = div()
            .id("tab-views")
            .debug_selector(|| "tab-views".into())
            .flex()
            .flex_none()
            .min_w_0();
        for strip in strips {
            let width =
                (canvas_width * strip.share as f32 - strip.pad_left - strip.pad_right).max(0.);
            row = row.child(
                div()
                    .id(ElementId::Name(
                        format!("tab-view-{}", strip.view_id).into(),
                    ))
                    .debug_selector(|| format!("tab-view-{}", strip.view_id))
                    .flex_none()
                    .min_w_0()
                    .flex_basis(relative(strip.share as f32))
                    .pl(px(strip.pad_left))
                    .pr(px(strip.pad_right))
                    .child(self.render_tab_strip(
                        &strip.pane_id,
                        Some(&strip.view_id),
                        strip.focused,
                        zoomed,
                        width,
                        window,
                        cx,
                    )),
            );
        }
        row.into_any_element()
    }

    /// One pane (`PaneChrome` and the tab panel of the tab it has in front): its sheet with
    /// the hairline around it, the heading or the row of tabs on top, and what it shows.
    fn render_pane(
        &mut self,
        pane: &PaneBox,
        label: Option<&TabLabel>,
        frame: &SheetFrame,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let pane_id = pane.pane.id.clone();
        let active_tab = pane
            .pane
            .active_tab_id
            .as_deref()
            .and_then(|id| self.tabs.tab(id))
            .filter(|tab| tab.pane_id == pane_id)
            .cloned();
        let empty = !self.tabs.tabs.iter().any(|tab| tab.pane_id == pane_id);
        let focused = pane_id == self.tabs.active_pane_id;
        let highlighted = frame.highlighted.contains(&pane_id);
        let outlined = frame.outline && highlighted;
        let strength = crate::ui::prefs::pane_opacity(&self.prefs, highlighted);
        let chrome = !frame.hide_chrome;
        let hairline = if chrome { 1. } else { 0. };
        let width = (frame.width * pane.within.width as f32
            - pane.gutter.left
            - pane.gutter.right
            - 2. * hairline)
            .max(0.);
        // Under a terminal the sheet takes the terminal's background, so no other color shows
        // at its rounded corners.
        let surface = active_tab
            .as_ref()
            .filter(|tab| terminal_in_front(Some(tab)))
            .and_then(|tab| self.canvas.surfaces.color(&tab.id))
            .and_then(try_hex)
            .unwrap_or(p.sidebar_sheet);
        let edge = if outlined {
            over(alpha(p.primary.main, 0.85), surface)
        } else {
            p.sidebar_edge
        };
        // `transition: border-color 120ms`.
        let now = muxus_ui::clock::now(cx);
        let edge = on_its_way(&mut self.canvas.edges, &pane_id, edge, now, window);

        let header = match pane.header {
            PaneHeader::None => None,
            PaneHeader::Heading => active_tab
                .as_ref()
                .map(|tab| self.render_pane_heading(tab, label, width, window, cx)),
            PaneHeader::Strip => {
                Some(self.render_tab_strip(&pane_id, None, focused, pane.zoomed, width, window, cx))
            }
        };
        let shown = TabShown { width };
        let content = match &active_tab {
            _ if empty => self.render_new_tab_page(&pane_id, None, width, window, cx),
            Some(tab) => self.render_tab_content(tab, shown, window, cx),
            None => div().into_any_element(),
        };

        // The sheet and what it shows fade as one over the canvas (`opacity` of the pane and
        // of its tab panel): a veil of what is behind them, as strong as they are faint.
        let veil = |behind: Hsla| {
            (strength < 1.).then(|| div().absolute().inset_0().bg(alpha(behind, 1. - strength)))
        };
        let mut sheet = div()
            .debug_selector(|| format!("pane-sheet-{pane_id}"))
            .relative()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(surface);
        if chrome {
            // The hairline's room: what the sheet holds stands inside it.
            sheet = sheet.p(px(1.));
        }
        if let Some(header) = header {
            sheet = sheet.child(
                div()
                    .relative()
                    .flex_none()
                    .child(header)
                    .children(veil(p.sidebar)),
            );
        }
        sheet = sheet.child(
            div()
                .relative()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .overflow_hidden()
                .child(content)
                .children(veil(over(alpha(surface, strength), p.sidebar))),
        );
        if chrome {
            sheet = sheet.children(sheet_frame(
                over(alpha(edge, strength), p.sidebar),
                p.sidebar,
            ));
            // `tabLinksSx`: a pane of a layout wears the accent's hairline while the pointer
            // is over its heading or over its tab in the row of tabs, and while either is in
            // the air by it (`TabMotion::holds`). Both tell the strip's
            // state (`StripState::hover`): a hover group reaches no further than what the
            // element that names it holds, and neither holds the sheet.
            if pane.header == PaneHeader::Heading
                && let Some(tab) = &active_tab
                && label
                    .and_then(|label| label.tile.as_ref())
                    .is_some_and(|tile| tile.visible)
                && (self.strip.is_hovered(&tab.id) || self.tab_motion.holds(&tab.id))
            {
                sheet = sheet.child(
                    linked_hairline(p.primary.main)
                        .debug_selector(|| format!("pane-linked-{pane_id}")),
                );
            }
        }

        let pressed = pane_id.clone();
        let mut place = div()
            .id(ElementId::Name(format!("pane-{pane_id}").into()))
            .debug_selector(|| format!("pane-{pane_id}"))
            .absolute()
            .left(relative(pane.within.x as f32))
            .top(relative(pane.within.y as f32))
            .w(relative(pane.within.width as f32))
            .h(relative(pane.within.height as f32))
            .pt(px(pane.gutter.top))
            .pr(px(pane.gutter.right))
            .pb(px(pane.gutter.bottom))
            .pl(px(pane.gutter.left))
            .flex()
            .flex_col()
            // Ahead of what the pane shows: a terminal takes the press for itself.
            .capture_any_mouse_down(
                cx.listener(move |this, _: &MouseDownEvent, _, cx| this.pane_pressed(&pressed, cx)),
            );
        if pane.zoomed {
            // A zoomed pane covers the others, gaps included.
            place = place.bg(p.sidebar);
        }
        place.child(sheet).into_any_element()
    }

    /// The stop of a divider in the window's Tab order, once it was drawn.
    #[cfg(test)]
    pub(crate) fn divider_focus(&self, split_id: &str) -> Option<FocusHandle> {
        self.canvas.dividers.get(split_id).cloned()
    }

    /// A press anywhere on a pane brings it to the front (`bringToFront` and `comeToFront`
    /// with `focusPane`): the tab it shows is the focused one, and the press gives the
    /// keyboard to what was pressed.
    fn pane_pressed(&mut self, pane_id: &str, cx: &mut Context<Self>) {
        if self.tabs.active_pane_id != pane_id {
            self.tabs.focus_pane(pane_id);
            self.tabs_changed(cx);
        }
    }

    /// Note what each tab in front paints its pane with (`usePaneSurfaceStore`): a terminal
    /// its scheme's background, also before it has started, so the sheet does not change
    /// color under it (`useDefaultTerminalBackground`).
    fn sync_pane_surfaces(&mut self, plan: &CanvasPlan, cx: &mut Context<Self>) {
        let dark = cx.theme().mode.is_dark();
        let mut surfaces = PaneSurfaces::default();
        for pane in plan.panes.iter().filter(|pane| pane.in_view) {
            let Some(tab) = pane
                .pane
                .active_tab_id
                .as_deref()
                .and_then(|id| self.tabs.tab(id))
                .filter(|tab| terminal_in_front(Some(tab)))
            else {
                continue;
            };
            let background = match (self.terminals.get(&tab.id), &tab.profile) {
                (Some(terminal), _) => terminal.view.read(cx).settings().theme.background.clone(),
                (None, Some(profile)) => {
                    self.terminal_settings(&tab.id, profile, dark)
                        .theme
                        .background
                }
                (None, None) => continue,
            };
            surfaces.set(&tab.id, Some(&background));
        }
        self.canvas.surfaces = surfaces;
    }

    /// `SplitDivider`: the gap between two sheets is the handle that resizes their split. It
    /// shows only when reached for; without chrome it is the hairline that parts the panes.
    fn render_divider(
        &mut self,
        divider: &FlatDivider,
        flush: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = *cx.theme();
        let primary = theme.palette.primary.main;
        let focus = self
            .canvas
            .dividers
            .entry(divider.split_id.clone())
            .or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone();
        let dragged = self
            .canvas
            .drag
            .as_ref()
            .is_some_and(|drag| drag.split_id == divider.split_id);
        let reached = dragged
            || focus_visible(&focus, window)
            || self.canvas.reached.contains(&divider.split_id);
        let horizontal = divider.direction == SplitDirection::Horizontal;

        // `::after`: the line of the handle, which takes 120 ms to show and to go
        // (`transition: opacity 120ms, background-color 120ms`).
        let rest = if flush {
            theme.palette.sidebar_edge
        } else {
            alpha(primary, 0.)
        };
        let color = on_its_way(
            &mut self.canvas.lines,
            &divider.split_id,
            if reached { primary } else { rest },
            muxus_ui::clock::now(cx),
            window,
        );
        let line = div()
            .debug_selector(|| format!("split-line-{}", divider.split_id))
            .absolute()
            .bg(color);
        let line = match (flush, horizontal) {
            (true, true) => line.top_0().bottom_0().left(px(HALF_GAP)).w(px(1.)),
            (true, false) => line.left_0().right_0().top(px(HALF_GAP)).h(px(1.)),
            (false, true) => line
                .top(px(sheet::RADIUS))
                .bottom(px(sheet::RADIUS))
                .left(px(HALF_GAP - 1.))
                .w(px(2.))
                .rounded(px(1.)),
            (false, false) => line
                .left(px(sheet::RADIUS))
                .right(px(sheet::RADIUS))
                .top(px(HALF_GAP - 1.))
                .h(px(2.))
                .rounded(px(1.)),
        };

        let bounds = divider.bounds;
        let start = SplitDrag {
            split_id: divider.split_id.clone(),
            direction: divider.direction,
            bounds,
            ratio: divider.ratio,
            previewing: false,
        };
        let (split_id, direction, ratio) =
            (divider.split_id.clone(), divider.direction, divider.ratio);
        let handle = div()
            .id(ElementId::Name(
                format!("split-divider-{}", divider.split_id).into(),
            ))
            .debug_selector(|| format!("split-divider-{}", divider.split_id))
            .absolute()
            // Over the gutters of the panes beside it, which do not hear its presses.
            .occlude()
            .track_focus(&focus)
            .child(line)
            // The pointer on the handle shows its line (`:hover::after`).
            .on_hover(cx.listener({
                let split = divider.split_id.clone();
                move |this, over: &bool, _, cx| {
                    let changed = if *over {
                        this.canvas.reached.insert(split.clone())
                    } else {
                        this.canvas.reached.remove(&split)
                    };
                    if changed {
                        cx.notify();
                    }
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    // The press leaves the keyboard where it is; the Tab key reaches the handle.
                    window.prevent_default();
                    cx.stop_propagation();
                    if event.click_count >= 2 {
                        // A double click evens the split out.
                        this.canvas.drag = None;
                        this.tabs.resize_split(&start.split_id, 0.5);
                        this.tabs_changed(cx);
                    } else {
                        // Only moving resizes, so a plain click leaves the split, and
                        // tiling, as they are.
                        this.canvas.drag = Some(start.clone());
                        cx.notify();
                    }
                }),
            )
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                let key = match event.keystroke.key.as_str() {
                    "left" => DividerKey::Left,
                    "right" => DividerKey::Right,
                    "up" => DividerKey::Up,
                    "down" => DividerKey::Down,
                    "home" => DividerKey::Home,
                    _ => return,
                };
                let Some(next) = key_ratio(direction, ratio, key) else {
                    return;
                };
                cx.stop_propagation();
                this.tabs.resize_split(&split_id, next);
                this.tabs_changed(cx);
            }));
        let handle = if horizontal {
            handle
                .left(relative((bounds.x + bounds.width * divider.ratio) as f32))
                .ml(px(-HALF_GAP))
                .top(relative(bounds.y as f32))
                .w(px(sheet::GAP))
                .h(relative(bounds.height as f32))
                .cursor(CursorStyle::ResizeColumn)
        } else {
            handle
                .top(relative((bounds.y + bounds.height * divider.ratio) as f32))
                .mt(px(-HALF_GAP))
                .left(relative(bounds.x as f32))
                .h(px(sheet::GAP))
                .w(relative(bounds.width as f32))
                .cursor(CursorStyle::ResizeRow)
        };
        handle.into_any_element()
    }

    /// While a divider is dragged: the pointer is followed over the whole window, which
    /// wears the resize cursor, and nothing else hears it (the pointer capture and the
    /// `body` cursor of `SplitDivider`).
    fn render_split_drag(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let drag = self.canvas.drag.as_ref()?;
        let cursor = match drag.direction {
            SplitDirection::Horizontal => CursorStyle::ResizeColumn,
            SplitDirection::Vertical => CursorStyle::ResizeRow,
        };
        let moved = cx.entity().downgrade();
        let ended = moved.clone();
        let listeners = canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        let _ = moved.update(cx, |shell, cx| shell.split_drag_moved(event, cx));
                    }
                });
                // The button is let go wherever the pointer is, in the window or not.
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                        let _ = ended.update(cx, |shell, cx| shell.split_drag_ended(cx));
                    }
                });
            },
        )
        .absolute()
        .size_0();
        Some(window_layer(
            window,
            DRAG_LAYER,
            div()
                .id("split-drag")
                .size_full()
                .occlude()
                .cursor(cursor)
                .child(listeners),
        ))
    }

    /// The pointer moved with a divider held: the canvas shows the split as it would be
    /// (`onPreview`). Nothing of the window changes before the button is let go.
    fn split_drag_moved(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(drag) = self.canvas.drag.as_mut() else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            // The button was let go where the window did not hear of it: the split stays as
            // it was (`onLostPointerCapture`).
            self.canvas.drag = None;
            cx.notify();
            return;
        }
        let canvas = self.geometry.canvas.get();
        let fraction = match drag.direction {
            SplitDirection::Horizontal => (event.position.x - canvas.origin.x) / canvas.size.width,
            SplitDirection::Vertical => (event.position.y - canvas.origin.y) / canvas.size.height,
        };
        if !fraction.is_finite() {
            return;
        }
        let Some(ratio) = ratio_at(drag.direction, &drag.bounds, f64::from(fraction)) else {
            return;
        };
        if !drag.previewing || drag.ratio != ratio {
            drag.ratio = ratio;
            drag.previewing = true;
            cx.notify();
        }
    }

    /// The divider was let go (`onCommit`): the split takes the ratio the pointer asked for.
    /// A press that did not move asks for the ratio the split has, which changes nothing.
    fn split_drag_ended(&mut self, cx: &mut Context<Self>) {
        let Some(drag) = self.canvas.drag.take() else {
            return;
        };
        if drag.previewing {
            self.tabs.resize_split(&drag.split_id, drag.ratio);
            self.tabs_changed(cx);
        } else {
            cx.notify();
        }
    }

    /// What a tab shows in its pane (the tab panels of `PaneCanvas`). Each kind is drawn by a
    /// function of its own below, which is where the package of that kind plugs its view in.
    /// Only a tab that is in front of its pane, in a pane that is on screen, is drawn.
    fn render_tab_content(
        &mut self,
        tab: &TerminalTab,
        shown: TabShown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match tab_content(tab) {
            TabContent::Pending => self.render_pending_pane(tab, shown, window, cx),
            TabContent::Desktop => self.render_remote_desktop(tab, shown, cx),
            TabContent::Management => self.render_management_session(tab, shown, cx),
            TabContent::Web => self.render_web_page(tab, shown, cx),
            TabContent::Session(session) => match session.tool {
                Some(tool) => self.render_tool_session(tab, tool, session, shown, window, cx),
                None => self.render_terminal_session(tab, shown, cx),
            },
            TabContent::Monitor => self.render_host_monitor_tab(tab, shown, cx),
            // The hosts tab (`HostsView`, `ViewKind::Hosts`): the hosts package's view
            // (`ui/hosts_tab.rs`); until it is there, what upstream shows while it loads.
            TabContent::Hosts => self
                .render_hosts_tab(&tab.id, cx)
                .unwrap_or_else(|| view_fallback(cx.theme())),
            TabContent::NewTab => self.render_new_tab_page(
                &tab.pane_id,
                Some(tab.id.clone()),
                shown.width,
                window,
                cx,
            ),
        }
    }

    /// The new tab page (`EmptyPane`, `ui::new_tab`): in a pane without tabs, and in a tab
    /// that has no session yet, which what is picked there replaces (`replace`).
    fn render_new_tab_page(
        &mut self,
        pane_id: &str,
        replace: Option<String>,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.render_empty_pane(pane_id, replace, width, window, cx)
    }

    /// A pane that still asks what it should show of its host (`EmptyPane pending`): the
    /// page that offers the host's own terminal and tools first (`ui::new_tab`), and what is
    /// picked there takes the tab's place.
    fn render_pending_pane(
        &mut self,
        tab: &TerminalTab,
        shown: TabShown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.render_pending_pane_page(tab, shown.width, window, cx)
    }

    /// A session with a terminal (`TerminalView` under `RemoteEditorWorkspace`): a local
    /// shell, SSH, Telnet or a serial line. `ui::terminal` keeps the terminal of every such
    /// tab in `self.terminals`, and `ui::sftp` puts the tab's open files above it. A terminal
    /// that a Rex server or tmux keeps is a session of this kind too: its profile says which
    /// terminal it attaches to, and nothing differs here.
    fn render_terminal_session(
        &mut self,
        tab: &TerminalTab,
        _shown: TabShown,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(terminal) = self.terminals.get(&tab.id) else {
            // The frame before the terminal is made: the bare sheet.
            return div().size_full().into_any_element();
        };
        // Cached: a terminal that did not change is not rendered again when another one (or
        // the chrome) redraws, as when a cursor blinks.
        let view = AnyView::from(terminal.view.clone())
            .cached(StyleRefinement::default().size_full())
            .into_any_element();
        self.render_session_body(tab, view, cx)
    }

    /// A tool in the place of a terminal (`ToolPane`, `ui::tool_pane`), under the open files
    /// of its session (`RemoteEditorWorkspace`, kept by `ui::sftp`), whose strip stays above
    /// the tool while none of them is in front.
    fn render_tool_session(
        &mut self,
        tab: &TerminalTab,
        tool: PaneTool,
        session: SessionContent,
        shown: TabShown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut column = div().size_full().flex().flex_col();
        if session.editor
            && let Some(editor) = self.editor_workspace(&tab.id)
        {
            // `paneLabel`: no terminal is behind the files here, so the entry that leads
            // their strip is called what the pane shows.
            if let Ok(workspace) = editor.clone().downcast::<RemoteEditorWorkspace>() {
                let name = tab_title(tab).to_owned();
                workspace.update(cx, |workspace, cx| {
                    workspace.set_pane_label(Some(name), cx);
                });
            }
            let slot = div().min_h_0().child(editor);
            column = column.child(if session.editor_shown {
                slot.flex_1()
            } else {
                slot.flex_none()
            });
        }
        let mut body = div().flex_1().min_h_0();
        if session.editor_shown {
            body = body.hidden();
        }
        let visible = !session.editor_shown;
        column
            .child(body.child(self.render_tool_pane(tab, tool, visible, shown, window, cx)))
            .into_any_element()
    }

    /// A remote desktop (`RemoteDesktopView`): RDP or VNC. `ui::session_views` keeps the view
    /// of every such tab in `self.session_views`.
    fn render_remote_desktop(
        &mut self,
        tab: &TerminalTab,
        _shown: TabShown,
        _cx: &mut Context<Self>,
    ) -> AnyElement {
        self.render_session_view(tab)
    }

    /// A management session (`ManagementView`): gNMI or NETCONF. `ui::session_views` keeps
    /// the view of every such tab in `self.session_views`.
    fn render_management_session(
        &mut self,
        tab: &TerminalTab,
        _shown: TabShown,
        _cx: &mut Context<Self>,
    ) -> AnyElement {
        self.render_session_view(tab)
    }

    fn render_session_view(&self, tab: &TerminalTab) -> AnyElement {
        match self.session_views.get(&tab.id) {
            Some(view) => div().size_full().child(view.any_view()).into_any_element(),
            // The frame before the view is made: the bare sheet.
            None => div().size_full().into_any_element(),
        }
    }

    /// A saved web page shown in a tab (`WebPageView`): the page that `ui::web_pages` keeps
    /// for the tab. Until it has one the pane is empty.
    fn render_web_page(
        &mut self,
        tab: &TerminalTab,
        _shown: TabShown,
        _cx: &mut Context<Self>,
    ) -> AnyElement {
        match self.web_page_element(&tab.id) {
            Some(page) => div().size_full().child(page).into_any_element(),
            None => div().size_full().into_any_element(),
        }
    }

    /// The host monitor's tab (`HostMonitorView`, `ViewKind::Monitor`): the view of
    /// `features::host_monitor`, which `ui::monitor_tab` keeps for the tab and feeds with
    /// what it reads of its window. Without a backend (the scenes of the documentation) what
    /// upstream shows while the monitor loads stands in.
    fn render_host_monitor_tab(
        &mut self,
        tab: &TerminalTab,
        _shown: TabShown,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match self.monitor_tab_view(&tab.id) {
            Some(view) => div().size_full().child(view).into_any_element(),
            None => view_fallback(cx.theme()),
        }
    }

    /// Give the keyboard to what a tab shows (`focusTab`): its terminal, where it has one,
    /// the search field of a tab that is still to be filled, or the list of its files.
    pub(crate) fn focus_tab_content(
        &mut self,
        tab_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.focus_web_page(tab_id, window, cx) {
            return;
        }
        if self.focus_new_tab_page(tab_id, window, cx) || self.focus_files_pane(tab_id, window, cx)
        {
            return;
        }
        self.focus_terminal(tab_id, window, cx);
    }
}

/// What a view of Muxus itself shows until it has loaded (`fallback` of `HostMonitorView` and
/// `HostsView`): the window's background.
fn view_fallback(theme: &Theme) -> AnyElement {
    div()
        .size_full()
        .bg(theme.palette.background_default)
        .into_any_element()
}

/// The name of the hover group of a pane's heading (`ui::pane_heading`): its buttons show
/// while the pointer is over it.
pub(crate) fn heading_group(tab_id: &str) -> SharedString {
    format!("pane-heading-{tab_id}").into()
}

/// The hairline of a sheet in the accent's color: the sheet of a pane whose tab or heading
/// the pointer is on.
fn linked_hairline(accent: Hsla) -> Div {
    div()
        .absolute()
        .inset_0()
        .rounded(px(sheet::RADIUS))
        .border_1()
        .border_color(accent)
}

/// The rounded corners and the hairline of a sheet (`border` and `borderRadius` of
/// `data-pane-sheet`), drawn over what the sheet holds. Nothing here clips to a rounded
/// shape, so a ring in the color of the canvas covers the square corners of what the sheet
/// shows, and the hairline is drawn on it. The ring starts under the middle of the hairline,
/// so that none of what it covers shows through at the hairline's outer edge.
fn sheet_frame(edge: Hsla, canvas: Hsla) -> [Div; 2] {
    let reach = CORNER_MASK - 0.5;
    [
        div()
            .absolute()
            .top(px(-reach))
            .right(px(-reach))
            .bottom(px(-reach))
            .left(px(-reach))
            .rounded(px(sheet::RADIUS + reach))
            .border_5()
            .border_color(canvas),
        div()
            .absolute()
            .inset_0()
            .rounded(px(sheet::RADIUS))
            .border_1()
            .border_color(edge),
    ]
}
