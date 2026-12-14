//! The themed scrollbar (`MuiCssBaseline`): 10px wide, a thumb with 8px
//! corners inset by a 2px transparent border, `scrollThumb` color
//! (`scrollThumbHover` under the pointer and while dragged).
//!
//! GPUI scroll containers draw no scrollbar of their own; [`vertical`] paints
//! the thumb for a [`ScrollHandle`] as an overlay along the container's right
//! edge, and works it as Chrome's scrollbar does: dragging the thumb scrolls
//! the content with it (the point grabbed stays under the pointer), a press
//! on the track above or below the thumb pages by 87.5% of the viewport
//! toward it. The wheel still reaches the content through the overlay.
//!
//! [`gutter`] is the classic scrollbar of an `overflow-y: auto` box instead: the
//! bar takes its 10px out of the content's width, only while the content
//! overflows.

use crate::zoom::{css, layout_px, px};
use gpui_kit::{
    AnyElement, App, AvailableSpace, Bounds, DefiniteLength, Div, Element, ElementId, EmptyView,
    EntityId, GlobalElementId, InspectorElementId, InteractiveElement, IntoElement, LayoutId,
    Length, MouseButton, ParentElement, Pixels, Refineable, RenderOnce, ScrollHandle,
    StatefulInteractiveElement, Style, StyleRefinement, Styled, Window, canvas, div, point,
    relative, size,
};

use crate::theme::{Theme, layout::SCROLLBAR_SIZE};

/// How much of the viewport a press on the track scrolls (Chromium's
/// `kMinFractionToStepWhenPaging`).
pub const PAGE_FRACTION: f32 = 0.875;

/// The thumb for a viewport `viewport` tall over content scrolled `scrolled` of
/// at most `max` (layout px): its length and its top, or `None` when the content
/// fits. The thumb is never shorter than `min_thumb`.
pub fn thumb_geometry(
    viewport: f32,
    max: f32,
    scrolled: f32,
    min_thumb: f32,
) -> Option<(f32, f32)> {
    if max <= 0.5 || viewport <= 0. {
        return None;
    }
    let content = viewport + max;
    let ratio = (viewport / content).clamp(0.05, 1.);
    let fraction = (scrolled / max).clamp(0., 1.);
    let thumb = (viewport * ratio).max(min_thumb).min(viewport);
    Some((thumb, (viewport - thumb) * fraction))
}

/// How far the content scrolls for the thumb's top at `top` (the inverse of
/// [`thumb_geometry`]).
pub fn scrolled_for_thumb_top(viewport: f32, max: f32, thumb: f32, top: f32) -> f32 {
    let travel = viewport - thumb;
    if travel <= 0. {
        return 0.;
    }
    (top / travel).clamp(0., 1.) * max
}

/// A press on the track at `press` (from the track's top): a page toward it, or no
/// change on the thumb itself.
pub fn page_toward(viewport: f32, max: f32, scrolled: f32, thumb: (f32, f32), press: f32) -> f32 {
    let (length, top) = thumb;
    let page = viewport * PAGE_FRACTION;
    if press < top {
        (scrolled - page).max(0.)
    } else if press > top + length {
        (scrolled + page).min(max)
    } else {
        scrolled
    }
}

/// The scrollbar's state between frames: where the thumb was grabbed.
struct ScrollbarState {
    /// The pointer's distance from the thumb's top when it was pressed.
    grab: f32,
    dragging: bool,
}

/// What a thumb drag carries: which scrollbar it belongs to.
struct ThumbDrag {
    owner: EntityId,
}

/// An absolutely positioned overlay; put it inside a `relative()` parent that
/// wraps the scroll container. Nothing is drawn when the content fits.
pub fn vertical(handle: &ScrollHandle, theme: &Theme) -> VerticalScrollbar {
    VerticalScrollbar {
        id: "scrollbar".into(),
        handle: handle.clone(),
        thumb: theme.components.scroll_thumb,
        thumb_hover: theme.components.scroll_thumb_hover,
        docked: false,
    }
}

/// See [`vertical`].
#[derive(IntoElement)]
pub struct VerticalScrollbar {
    id: ElementId,
    handle: ScrollHandle,
    thumb: gpui_kit::Hsla,
    thumb_hover: gpui_kit::Hsla,
    /// Laid out in a gutter of its own ([`gutter`]) rather than over the content.
    docked: bool,
}

impl VerticalScrollbar {
    /// An id of its own, for two scrollbars under one parent.
    pub fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = id.into();
        self
    }
}

/// The handle's geometry in layout px: (viewport, max, scrolled).
fn measure(handle: &ScrollHandle) -> (f32, f32, f32) {
    (
        f32::from(handle.bounds().size.height),
        f32::from(handle.max_offset().y),
        -f32::from(handle.offset().y),
    )
}

/// The handle is measured while the scroll container lays out, after this overlay was
/// built from the previous frame's numbers: content that grew or shrank (another page,
/// a section opening) would leave the thumb missing or standing over content that fits
/// until something else redraws. Painted after the container, this probe sees the new
/// numbers and asks for the frame that draws them.
fn remeasure(handle: &ScrollHandle, used: (f32, f32, f32)) -> impl IntoElement {
    let handle = handle.clone();
    canvas(
        move |_, window, _| {
            if measure(&handle) != used {
                window.request_animation_frame();
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size(px(0.))
}

fn scroll_to(handle: &ScrollHandle, scrolled: f32) {
    let offset = handle.offset();
    handle.set_offset(point(offset.x, layout_px(-scrolled)));
}

impl RenderOnce for VerticalScrollbar {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let overlay = if self.docked {
            div().relative().h_full()
        } else {
            div().absolute().top(px(0.)).right(px(0.)).bottom(px(0.))
        }
        .w(px(SCROLLBAR_SIZE));
        let (viewport, max, scrolled) = measure(&self.handle);
        let overlay = overlay.child(remeasure(&self.handle, (viewport, max, scrolled)));
        // In layout space (the viewport is measured), the minimum scaled.
        let min_thumb = css(20.);
        let Some((length, top)) = thumb_geometry(viewport, max, scrolled, min_thumb) else {
            return overlay.into_any_element();
        };
        let state = window.use_keyed_state(self.id.clone(), cx, |_, _| ScrollbarState {
            grab: 0.,
            dragging: false,
        });
        let owner = state.entity_id();
        let dragging = state.read(cx).dragging;
        let thumb_color = if dragging {
            self.thumb_hover
        } else {
            self.thumb
        };
        let hover = self.thumb_hover;
        let thumb = div()
            .id("scrollbar-thumb")
            .absolute()
            .top(layout_px(top))
            .left(px(2.))
            .w(px(SCROLLBAR_SIZE - 4.))
            .h(layout_px(length))
            .rounded(px(8.))
            .bg(thumb_color)
            .hover(move |s| s.bg(hover))
            .on_drag(ThumbDrag { owner }, |_, _, _, cx| {
                gpui_kit::AppContext::new(cx, |_| EmptyView)
            })
            .on_drag_move::<ThumbDrag>({
                let handle = self.handle.clone();
                let state = state.clone();
                move |event, window, cx| {
                    if event.drag(cx).owner != owner {
                        return;
                    }
                    let (viewport, max, scrolled) = measure(&handle);
                    let Some((length, _)) = thumb_geometry(viewport, max, scrolled, min_thumb)
                    else {
                        return;
                    };
                    let grab = state.read(cx).grab;
                    let track_top = f32::from(handle.bounds().origin.y);
                    let top = f32::from(event.event.position.y) - track_top - grab;
                    scroll_to(&handle, scrolled_for_thumb_top(viewport, max, length, top));
                    window.refresh();
                }
            });
        let press_handle = self.handle.clone();
        let press_state = state.clone();
        let release_state = state.clone();
        let release_out_state = state.clone();
        let end_drag = |state: &gpui_kit::Entity<ScrollbarState>, cx: &mut App| {
            state.update(cx, |state, cx| {
                if state.dragging {
                    state.dragging = false;
                    cx.notify();
                }
            });
        };
        overlay
            .id(self.id)
            // Presses belong to the scrollbar; the wheel still scrolls the content.
            .block_mouse_except_scroll()
            .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                cx.stop_propagation();
                let (viewport, max, scrolled) = measure(&press_handle);
                let Some(thumb) = thumb_geometry(viewport, max, scrolled, min_thumb) else {
                    return;
                };
                let press = f32::from(event.position.y) - f32::from(press_handle.bounds().origin.y);
                if press >= thumb.1 && press <= thumb.1 + thumb.0 {
                    press_state.update(cx, |state, cx| {
                        state.grab = press - thumb.1;
                        state.dragging = true;
                        cx.notify();
                    });
                } else {
                    scroll_to(
                        &press_handle,
                        page_toward(viewport, max, scrolled, thumb, press),
                    );
                    window.refresh();
                }
            })
            .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                end_drag(&release_state, cx)
            })
            .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
                end_drag(&release_out_state, cx)
            })
            .child(thumb)
            .into_any_element()
    }
}

/// A scroll container (`overflow_y_scroll` and `track_scroll(handle)`, sized to fill this
/// element) whose scrollbar takes [`SCROLLBAR_SIZE`] from its width while the content
/// overflows, as Chrome lays out a classic scrollbar. Size it as the container would be
/// sized (`size_full`, `flex_1`), or give it a fixed width and an optional `max_h` to make
/// it as tall as its content; give it the container's background, which shows through
/// the track.
///
/// Chrome decides in one layout pass; so does this: in prepaint it lays the container
/// out at the full width with an unbounded height to see whether the content overflows,
/// then again at its final size, before anything of the frame is drawn. The thumb is
/// built after the container's prepaint has measured the handle, in the same frame.
pub fn gutter(handle: &ScrollHandle, theme: &Theme, container: impl IntoElement) -> Gutter {
    let mut scrollbar = vertical(handle, theme);
    scrollbar.docked = true;
    Gutter {
        style: StyleRefinement::default(),
        container: Some(container.into_any_element()),
        scrollbar: Some(scrollbar),
    }
}

/// See [`gutter`].
pub struct Gutter {
    style: StyleRefinement,
    container: Option<AnyElement>,
    scrollbar: Option<VerticalScrollbar>,
}

impl Gutter {
    /// An id of its own for the scrollbar, for two of them under one parent.
    pub fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.scrollbar = self.scrollbar.map(|scrollbar| scrollbar.id(id));
        self
    }
}

impl Styled for Gutter {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl IntoElement for Gutter {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for Gutter {
    type RequestLayoutState = ();
    type PrepaintState = (Option<AnyElement>, Option<AnyElement>);

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.refine(&self.style);
        // With a fixed width and no height, it is as tall as its content, up to its
        // `max-height`: measured here, before the parent lays out.
        if let (Length::Auto, Length::Definite(DefiniteLength::Absolute(width)), Some(container)) =
            (style.size.height, style.size.width, self.container.as_mut())
        {
            let rem_size = window.rem_size();
            let natural = container.layout_as_root(
                size(
                    AvailableSpace::Definite(width.to_pixels(rem_size)),
                    AvailableSpace::MaxContent,
                ),
                window,
                cx,
            );
            let height = match style.max_size.height {
                Length::Definite(DefiniteLength::Absolute(max)) => {
                    natural.height.min(max.to_pixels(rem_size))
                }
                _ => natural.height,
            };
            style.size.height = height.into();
        }
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let Some(mut container) = self.container.take() else {
            return (None, None);
        };
        let width = bounds.size.width;
        let height = bounds.size.height;
        // A height of `100%` resolves to `auto` against an unbounded height: the
        // container's own content height.
        let natural = container.layout_as_root(
            size(AvailableSpace::Definite(width), AvailableSpace::MaxContent),
            window,
            cx,
        );
        let gutter = px(SCROLLBAR_SIZE).min(width);
        let overflows = natural.height > height + layout_px(0.01);
        let content_width = if overflows { width - gutter } else { width };
        container.layout_as_root(
            size(
                AvailableSpace::Definite(content_width),
                AvailableSpace::Definite(height),
            ),
            window,
            cx,
        );
        container.prepaint_at(bounds.origin, window, cx);
        let scrollbar = self
            .scrollbar
            .take()
            .filter(|_| overflows)
            .map(|scrollbar| {
                let mut scrollbar = scrollbar.into_any_element();
                scrollbar.layout_as_root(
                    size(
                        AvailableSpace::Definite(gutter),
                        AvailableSpace::Definite(height),
                    ),
                    window,
                    cx,
                );
                scrollbar.prepaint_at(
                    point(bounds.origin.x + content_width, bounds.origin.y),
                    window,
                    cx,
                );
                scrollbar
            });
        (Some(container), scrollbar)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        (container, scrollbar): &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let mut style = Style::default();
        style.refine(&self.style);
        style.paint(bounds, window, cx, |window, cx| {
            if let Some(container) = container {
                container.paint(window, cx);
            }
            if let Some(scrollbar) = scrollbar {
                scrollbar.paint(window, cx);
            }
        });
    }
}

/// Keep the fraction helper available for horizontal strips too.
pub fn fraction_width(fraction: f32) -> Div {
    div().h(relative(1.)).w(relative(fraction))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_thumb_is_the_viewport_share_of_the_content() {
        // 200px showing 800px: a quarter of the track, at the top, then at the bottom.
        assert_eq!(thumb_geometry(200., 600., 0., 20.), Some((50., 0.)));
        assert_eq!(thumb_geometry(200., 600., 600., 20.), Some((50., 150.)));
        assert_eq!(thumb_geometry(200., 600., 300., 20.), Some((50., 75.)));
        // Content that fits has no thumb.
        assert_eq!(thumb_geometry(200., 0., 0., 20.), None);
        // A very long list keeps the minimum thumb.
        assert_eq!(thumb_geometry(200., 100_000., 0., 20.).unwrap().0, 20.);
    }

    #[test]
    fn dragging_the_thumb_maps_back_to_the_scroll_offset() {
        let (viewport, max) = (200., 600.);
        let (thumb, _) = thumb_geometry(viewport, max, 0., 20.).unwrap();
        assert_eq!(scrolled_for_thumb_top(viewport, max, thumb, 75.), 300.);
        assert_eq!(scrolled_for_thumb_top(viewport, max, thumb, -10.), 0.);
        assert_eq!(scrolled_for_thumb_top(viewport, max, thumb, 500.), 600.);
        // A thumb as long as the track cannot move.
        assert_eq!(scrolled_for_thumb_top(200., 600., 200., 50.), 0.);
        // Round trip.
        for scrolled in [0., 123., 450., 600.] {
            let (thumb, top) = thumb_geometry(viewport, max, scrolled, 20.).unwrap();
            let back = scrolled_for_thumb_top(viewport, max, thumb, top);
            assert!((back - scrolled).abs() < 1e-3, "{scrolled} → {back}");
        }
    }

    #[test]
    fn a_press_on_the_track_pages_toward_it() {
        let thumb = (50., 75.);
        assert_eq!(page_toward(200., 600., 300., thumb, 10.), 125.);
        assert_eq!(page_toward(200., 600., 300., thumb, 190.), 475.);
        assert_eq!(page_toward(200., 600., 300., thumb, 100.), 300.);
        assert_eq!(page_toward(200., 600., 100., thumb, 10.), 0.);
        assert_eq!(page_toward(200., 600., 550., thumb, 190.), 600.);
    }
}
