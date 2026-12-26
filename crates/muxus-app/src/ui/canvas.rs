//! The pane canvas (`layout/PaneCanvas.tsx`, `layout/SplitDivider.tsx`): the panes of the
//! window as sheets on one canvas, what each of them shows, and the dividers between them.

use std::cell::Cell;
use std::collections::HashMap;

use muxus_app::state::tabs::TerminalTab;
use muxus_app::state::workspace_layout::{
    FlatDivider, LayoutRect, SplitDirection, flatten_pane_layout,
};
use muxus_ui::color::alpha;
use muxus_ui::gpui_kit::{
    AnyElement, Bounds, Context, CursorStyle, ElementId, InteractiveElement, IntoElement,
    MouseButton, MouseDownEvent, ParentElement, Pixels, SharedString, Styled, Window, canvas, div,
    px, relative,
};
use muxus_ui::theme::{ActiveTheme, Theme};

use crate::ui::shell::AppShell;

const MIN_SPLIT_RATIO: f64 = 0.1;
const MAX_SPLIT_RATIO: f64 = 0.9;

/// Bounds of the canvas and of each tab from the last paint, for drags.
#[derive(Default)]
pub struct PaneGeometry {
    pub canvas: Cell<Bounds<Pixels>>,
    pub tabs: std::cell::RefCell<HashMap<String, Bounds<Pixels>>>,
    /// Each empty pane's "Saved host" card, which the host picker hangs from.
    pub picker_cards: std::cell::RefCell<HashMap<String, Bounds<Pixels>>>,
}

/// A split being resized.
#[derive(Clone, Debug)]
pub struct SplitDrag {
    pub split_id: String,
    pub direction: SplitDirection,
    pub bounds: LayoutRect,
}

impl AppShell {
    pub fn render_pane_canvas(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = *cx.theme();
        let flat = flatten_pane_layout(&self.tabs.root);
        let zoomed = self.tabs.zoomed_pane_id.clone();
        let active_pane = self.tabs.active_pane_id.clone();
        let geometry = self.geometry.clone();
        let multi = flat.panes.len() > 1;

        let mut container = div()
            .id("pane-canvas")
            .relative()
            .size_full()
            .overflow_hidden()
            .child(
                canvas(
                    move |bounds, _, _| geometry.canvas.set(bounds),
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            );
        for flat_pane in &flat.panes {
            let pane_id = flat_pane.pane.id.clone();
            let is_zoomed = zoomed.as_deref() == Some(pane_id.as_str());
            if zoomed.is_some() && !is_zoomed {
                continue;
            }
            let rect = if is_zoomed {
                LayoutRect {
                    x: 0.,
                    y: 0.,
                    width: 1.,
                    height: 1.,
                }
            } else {
                flat_pane.rect
            };
            let focused = pane_id == active_pane;
            let opacity = crate::ui::prefs::pane_opacity(&self.prefs, focused);
            // The pane's width last frame (CSS px), for its container queries.
            let pane_width =
                muxus_ui::zoom::unzoom(self.geometry.canvas.get().size.width) * rect.width as f32;
            let content = self.render_pane_content(
                &pane_id,
                flat_pane.pane.active_tab_id.as_deref(),
                pane_width,
                window,
                cx,
            );
            let focus_id = pane_id.clone();
            let mut pane = div()
                .id(ElementId::Name(format!("pane-{pane_id}").into()))
                .absolute()
                .left(relative(rect.x as f32))
                .top(relative(rect.y as f32))
                .w(relative(rect.width as f32))
                .h(relative(rect.height as f32))
                .flex()
                .flex_col()
                .overflow_hidden()
                .opacity(opacity)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        if this.tabs.active_pane_id != focus_id {
                            this.tabs.focus_pane(&focus_id);
                            cx.notify();
                        }
                    }),
                );
            if is_zoomed {
                pane = pane.bg(theme.palette.background_default);
            }
            if !self.focus_mode {
                pane =
                    pane.child(self.render_tab_strip(
                        &pane_id, None, focused, is_zoomed, pane_width, window, cx,
                    ));
            }
            pane = pane.child(div().flex_1().min_h_0().child(content));
            if self.prefs.active_pane_border && multi && zoomed.is_none() && focused {
                pane = pane.child(
                    div()
                        .absolute()
                        .inset_0()
                        .border_1()
                        .border_color(alpha(theme.palette.primary.main, 0.8)),
                );
            }
            container = container.child(pane);
        }
        if zoomed.is_none() {
            for divider in &flat.dividers {
                container = container.child(self.render_divider(divider, &theme, cx));
            }
        }
        container
            .on_mouse_move(cx.listener(
                |this, event: &muxus_ui::gpui_kit::MouseMoveEvent, _, cx| {
                    let Some(drag) = this.split_drag.clone() else {
                        return;
                    };
                    if !event.dragging() {
                        this.split_drag = None;
                        return;
                    }
                    let canvas = this.geometry.canvas.get();
                    let (fraction, start, size) = match drag.direction {
                        SplitDirection::Horizontal => (
                            f64::from(
                                muxus_ui::zoom::unzoom(event.position.x - canvas.origin.x)
                                    / muxus_ui::zoom::unzoom(canvas.size.width),
                            ),
                            drag.bounds.x,
                            drag.bounds.width,
                        ),
                        SplitDirection::Vertical => (
                            f64::from(
                                muxus_ui::zoom::unzoom(event.position.y - canvas.origin.y)
                                    / muxus_ui::zoom::unzoom(canvas.size.height),
                            ),
                            drag.bounds.y,
                            drag.bounds.height,
                        ),
                    };
                    if size <= 0. {
                        return;
                    }
                    let ratio = ((fraction - start) / size).clamp(MIN_SPLIT_RATIO, MAX_SPLIT_RATIO);
                    this.tabs.resize_split(&drag.split_id, ratio);
                    cx.notify();
                },
            ))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.split_drag.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .into_any_element()
    }

    fn render_divider(
        &self,
        divider: &FlatDivider,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let b = divider.bounds;
        let hover = theme.palette.primary.main;
        let line = theme.palette.divider;
        let group: SharedString = format!("divider-{}", divider.split_id).into();
        let drag = SplitDrag {
            split_id: divider.split_id.clone(),
            direction: divider.direction,
            bounds: b,
        };
        let reset_id = divider.split_id.clone();
        let el = div()
            .id(ElementId::Name(
                format!("divider-{}", divider.split_id).into(),
            ))
            .group(group.clone())
            .absolute()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    if event.click_count == 2 {
                        this.tabs.resize_split(&reset_id, 0.5);
                    } else {
                        this.split_drag = Some(drag.clone());
                    }
                    cx.notify();
                }),
            );
        let el = match divider.direction {
            SplitDirection::Horizontal => el
                .left(relative((b.x + b.width * divider.ratio) as f32))
                .ml(px(-3.))
                .top(relative(b.y as f32))
                .w(px(6.))
                .h(relative(b.height as f32))
                .cursor(CursorStyle::ResizeLeftRight)
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(px(3.))
                        .w(px(1.))
                        .bg(line)
                        .group_hover(group, move |s| s.bg(hover)),
                ),
            SplitDirection::Vertical => el
                .top(relative((b.y + b.height * divider.ratio) as f32))
                .mt(px(-3.))
                .left(relative(b.x as f32))
                .h(px(6.))
                .w(relative(b.width as f32))
                .cursor(CursorStyle::ResizeUpDown)
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .top(px(3.))
                        .h(px(1.))
                        .bg(line)
                        .group_hover(group, move |s| s.bg(hover)),
                ),
        };
        el.into_any_element()
    }

    fn render_pane_content(
        &mut self,
        pane_id: &str,
        active_tab_id: Option<&str>,
        pane_width: f32,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = *cx.theme();
        let tab = active_tab_id
            .and_then(|id| self.tabs.tab(id))
            .filter(|tab| tab.pane_id == pane_id)
            .cloned();
        match tab {
            None => self.render_empty_pane(pane_id, None, pane_width, &theme, cx),
            Some(tab) if tab.profile.is_none() => {
                self.render_empty_pane(pane_id, Some(tab.id.clone()), pane_width, &theme, cx)
            }
            Some(tab) => match self.terminals.get(&tab.id) {
                // Cached: a terminal that did not change is not rendered again
                // when another one (or the chrome) redraws, as when a cursor blinks.
                Some(terminal) => {
                    let view = muxus_ui::gpui_kit::AnyView::from(terminal.view.clone())
                        .cached(muxus_ui::gpui_kit::StyleRefinement::default().size_full())
                        .into_any_element();
                    self.render_session_body(&tab, view, cx)
                }
                None => match self.session_views.get(&tab.id) {
                    Some(view) => div().size_full().child(view.any_view()).into_any_element(),
                    None => session_placeholder(&tab, &theme),
                },
            },
        }
    }
}

/// The framed surface a session view stands on, empty, for the frame
/// before the tab's terminal or session view is created.
pub(crate) fn session_placeholder(tab: &TerminalTab, theme: &Theme) -> AnyElement {
    let p = theme.palette;
    let surface = theme.components.session_surface;
    let _ = tab;
    div()
        .size_full()
        .pt(px(6.))
        .px(px(8.))
        .pb(px(8.))
        .child(
            div()
                .size_full()
                .rounded(px(8.))
                .border_1()
                .border_color(p.divider)
                .bg(surface)
                .overflow_hidden(),
        )
        .into_any_element()
}
