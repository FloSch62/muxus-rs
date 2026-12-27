//! MUI `Tooltip` (`MuiTooltip` override: #2e2e34, 12px, 6px 10px padding,
//! 6px corners, arrow on).
//!
//! MUI centres the bubble on the control it describes: 14px below it (or
//! above, beside) with a 12×6 arrow pointing back at it. GPUI lays a tooltip
//! out at the pointer, so controls record their bounds while painting
//! ([`bounds_probe`]) and the tooltip view offsets the bubble from the pointer
//! to where MUI would put it.
//!
//! The pointer passes through a tooltip (`disableInteractive`, the theme's
//! default since 0.18): the bubble has no hit area of its own, so it goes
//! away as the pointer leaves its control and never takes a click meant for
//! what is under it.
//!
//! [`Tooltip::truncated`] is `TruncationTooltip.tsx`: the whole text of a
//! label, under its start, only while the label is cut.

use std::cell::Cell;
use std::rc::Rc;

use crate::zoom::{css, layout_px, px};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyView, App, AppContext, Bounds, Context, FontWeight, IntoElement, ParentElement, Pixels,
    Point, Render, SharedString, Styled, Window, canvas, div,
};

use crate::icon::icon;
use crate::label::{label, paragraph};
use crate::theme::{ActiveTheme, fonts};

/// Where the bubble sits relative to its control (`placement`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Placement {
    #[default]
    Bottom,
    Top,
    Left,
    Right,
    /// Under the control, the bubble's left edge on the control's
    /// (`bottom-start`).
    BottomStart,
    /// Above the control, the bubble's left edge on the control's (`top-start`).
    TopStart,
}

/// How far the arrow of a bubble aligned with its control's edge stays from
/// the bubble's corners (Popper's arrow padding).
const ARROW_INSET: f32 = 4.;

/// Where the arrow of a `-start` bubble sits, from the bubble's left edge:
/// under the control's middle, within the bubble.
pub fn start_arrow_left(
    control_width: f32,
    bubble_width: f32,
    arrow_width: f32,
    inset: f32,
) -> f32 {
    let most = (bubble_width - arrow_width - inset).max(inset);
    (control_width / 2. - arrow_width / 2.).clamp(inset, most)
}

/// Shared slot a control writes its painted bounds into.
pub type AnchorBounds = Rc<Cell<Option<Bounds<Pixels>>>>;

/// An invisible, absolutely positioned element that records its parent's
/// bounds every frame. Put it inside the control as the last child. It is
/// pinned to the parent's top-left corner: in a parent that is not a flex
/// container, an absolute child without offsets would sit at its static
/// position, below the control's content.
pub fn bounds_probe(anchor: &AnchorBounds) -> impl IntoElement {
    let anchor = anchor.clone();
    canvas(
        move |bounds, _, _| anchor.set(Some(bounds)),
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// A popup placed from `anchor`'s bounds as they were painted last frame: when
/// the control has moved since (a window settling at its size, a list loading
/// above it), the view renders once more, so the popup never stays where the
/// control was. Call it from the render that placed the popup at `used`.
pub fn follow_anchor<V: 'static>(
    anchor: &AnchorBounds,
    used: Bounds<Pixels>,
    window: &mut gpui_kit::Window,
    cx: &mut gpui_kit::Context<V>,
) {
    let anchor = anchor.clone();
    cx.on_next_frame(window, move |_, _, cx| {
        if anchor.get() != Some(used) {
            cx.notify();
        }
    });
}

/// MUI's gap between control and bubble, arrow included.
const GAP: f32 = 14.;
/// How far a bubble stays from the window's edges: the 2px margin MUI's tooltip has
/// inside the box Popper keeps in the window.
const WINDOW_MARGIN: f32 = 2.;
const ARROW_W: f32 = 12.;
const ARROW_H: f32 = 6.;
/// Wide enough for any bubble (MUI caps them at 300px), so it can centre itself.
const SLOT: f32 = 640.;

/// How far a bubble `width` wide that would be centred on `center` moves sideways to stay
/// `margin` inside a window `window` wide (Popper's `preventOverflow`). Its arrow stays
/// on the control.
pub fn window_shift(center: f32, width: f32, window: f32, margin: f32) -> f32 {
    let left = center - width / 2.;
    let most = (window - margin - width).max(margin);
    left.clamp(margin, most) - left
}

/// A plain text tooltip view.
pub struct Tooltip {
    text: SharedString,
    lines: Vec<SharedString>,
    anchor: Option<Bounds<Pixels>>,
    pointer: Point<Pixels>,
    placement: Placement,
    /// Nothing to say: the label it would spell out is not cut.
    hidden: bool,
    /// A small line above the title of a card: where the thing is filed.
    overline: Option<SharedString>,
    /// What a card says below its lines, set a little apart from them.
    details: Vec<SharedString>,
}

impl Tooltip {
    /// `TruncationTooltip`: all of `text` under the start of the control that
    /// recorded `anchor`, only while the label that writes to `cut`
    /// ([`crate::label::Label::truncation`]) does not show all of it.
    pub fn truncated(
        text: impl Into<SharedString>,
        cut: &crate::label::Truncation,
        anchor: AnchorBounds,
    ) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
        Self::build(
            text.into(),
            Vec::new(),
            Some(anchor),
            Placement::BottomStart,
            Some(cut.clone()),
        )
    }

    /// Builder for `.tooltip(...)`: bubble at the pointer (no recorded anchor).
    pub fn text(
        text: impl Into<SharedString>,
    ) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
        Self::build(text.into(), Vec::new(), None, Placement::Bottom, None)
    }

    /// Builder for a control that records its bounds into `anchor`.
    pub fn anchored(
        text: impl Into<SharedString>,
        anchor: AnchorBounds,
        placement: Placement,
    ) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
        Self::build(text.into(), Vec::new(), Some(anchor), placement, None)
    }

    /// A multi-line card: a bold first line, then dimmer detail lines (the host hover card).
    pub fn card(
        title: impl Into<SharedString>,
        lines: Vec<SharedString>,
        anchor: Option<AnchorBounds>,
        placement: Placement,
    ) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
        Self::build(title.into(), lines, anchor, placement, None)
    }

    /// A card that speaks only while the label that writes to `cut` does not show all of
    /// its text (a line that explains itself only when it is cut off).
    pub fn card_when_cut(
        title: impl Into<SharedString>,
        lines: Vec<SharedString>,
        cut: &crate::label::Truncation,
        placement: Placement,
    ) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
        Self::build(title.into(), lines, None, placement, Some(cut.clone()))
    }

    /// A card that says where the thing is filed above its bold title, what it is
    /// beneath it, and then the rest a little apart (the hover card of a host).
    pub fn filed_card(
        overline: Option<SharedString>,
        title: impl Into<SharedString>,
        lines: Vec<SharedString>,
        details: Vec<SharedString>,
        anchor: Option<AnchorBounds>,
        placement: Placement,
    ) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
        let title = title.into();
        move |window, cx| {
            let pointer = window.mouse_position();
            let anchor = anchor.as_ref().and_then(|cell| cell.get());
            let (text, lines) = (title.clone(), lines.clone());
            let (overline, details) = (overline.clone(), details.clone());
            cx.new(|_| Tooltip {
                text,
                lines,
                anchor,
                pointer,
                placement,
                hidden: false,
                overline,
                details,
            })
            .into()
        }
    }

    fn build(
        text: SharedString,
        lines: Vec<SharedString>,
        anchor: Option<AnchorBounds>,
        placement: Placement,
        only_when: Option<crate::label::Truncation>,
    ) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
        move |window, cx| {
            let pointer = window.mouse_position();
            let anchor = anchor.as_ref().and_then(|cell| cell.get());
            let (text, lines) = (text.clone(), lines.clone());
            let hidden = only_when.as_ref().is_some_and(|cut| !cut.get());
            cx.new(|_| Tooltip {
                text,
                lines,
                anchor,
                pointer,
                placement,
                hidden,
                overline: None,
                details: Vec::new(),
            })
            .into()
        }
    }

    /// The width of the bubble, as far as its text decides it: the widest
    /// line at the bubble's type, up to MUI's 300px, with the 10px beside it.
    fn bubble_width(&self, window: &Window) -> f32 {
        self.widest_line(window).min(css(300. - 20.)) + css(20.)
    }

    /// The widest of the bubble's lines at the bubble's type, however long.
    fn widest_line(&self, window: &Window) -> f32 {
        let font = gpui_kit::Font {
            family: fonts::UI.into(),
            features: gpui_kit::FontFeatures::default(),
            fallbacks: None,
            weight: FontWeight(500.),
            style: gpui_kit::FontStyle::Normal,
        };
        std::iter::once(&self.text)
            .chain(&self.lines)
            .chain(&self.overline)
            .chain(&self.details)
            .map(|line| {
                let run = gpui_kit::TextRun {
                    len: line.len(),
                    font: font.clone(),
                    color: gpui_kit::Hsla::default(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let shaped = window
                    .text_system()
                    .layout_line(line, px(12.), &[run], None);
                f32::from(shaped.width)
            })
            .fold(0., f32::max)
    }
}

impl Render for Tooltip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.hidden {
            return div();
        }
        let start_arrow = self.anchor.map(|anchor| {
            start_arrow_left(
                f32::from(anchor.size.width),
                self.bubble_width(window),
                css(ARROW_W),
                css(ARROW_INSET),
            )
        });
        // A bubble centred on a control beside the window's edge moves in from it.
        let shift = self.anchor.map_or(0., |anchor| {
            window_shift(
                f32::from(anchor.center().x),
                self.bubble_width(window),
                f32::from(window.viewport_size().width),
                css(WINDOW_MARGIN),
            )
        });
        let theme = cx.theme();
        let bg = theme.components.tooltip_bg;
        let mut bubble = div()
            .max_w(px(300.))
            .px(px(10.))
            .py(px(6.))
            .rounded(px(6.))
            .bg(bg)
            .text_color(theme.palette.common_white)
            .font_family(fonts::UI)
            .text_size(px(12.))
            .font_weight(FontWeight(500.))
            .line_height(px(18.));
        // A line longer than MUI's 300px wraps, and the bubble is that wide.
        let wraps = self.lines.is_empty() && self.widest_line(window) > css(300. - 20.);
        let filed = self.overline.is_some() || !self.details.is_empty();
        bubble =
            if filed {
                // `Stack spacing={0.25} sx={{ py: 0.25 }}`: the line above the title is smaller
                // and paler, and what follows the address stands 4px further down. Each is a
                // line of the page's 1.5 at its own size, set on Chromium's line model.
                let white = theme.palette.common_white;
                let line = |text: &SharedString, size: f32, weight: f32, opacity: f32| {
                    paragraph(text.clone())
                        .size(size)
                        .weight(weight)
                        .line_height(size * 1.5)
                        .color(white.opacity(opacity))
                };
                bubble.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .py(px(2.))
                        .children(self.overline.iter().map(|text| line(text, 11., 500., 0.6)))
                        .child(line(&self.text, 12., 600., 1.))
                        .children(self.lines.iter().map(|text| line(text, 12., 500., 0.7)))
                        .when(!self.details.is_empty(), |card| {
                            card.child(div().flex().flex_col().gap(px(2.)).pt(px(4.)).children(
                                self.details.iter().map(|text| line(text, 12., 500., 0.7)),
                            ))
                        }),
                )
            } else if wraps {
                bubble.w(px(300.)).child(self.text.clone())
            } else if self.lines.is_empty() {
                bubble.child(
                    label(self.text.clone())
                        .size(12.)
                        .weight(500.)
                        .line_height(18.)
                        .color(theme.palette.common_white)
                        .no_truncate(),
                )
            } else {
                bubble
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(div().font_weight(FontWeight(600.)).child(self.text.clone()))
                    .children(
                        self.lines
                            .iter()
                            .map(|line| div().opacity(0.7).child(line.clone())),
                    )
            };
        let bubble = bubble.child(crate::widgets::occlusion::occluder());
        let Some(anchor) = self.anchor else {
            return div().mt(px(GAP)).child(bubble);
        };
        let shifted = matches!(self.placement, Placement::Bottom | Placement::Top) && shift != 0.;
        let bubble = if shifted {
            div().relative().left(layout_px(shift)).child(bubble)
        } else {
            bubble
        };
        // GPUI puts this view's origin 1px right of and below the pointer.
        let origin = self.pointer + gpui_kit::point(layout_px(1.), layout_px(1.));
        let center_x = f32::from(anchor.center().x - origin.x);
        let center_y = f32::from(anchor.center().y - origin.y);
        let arrow = |rotation: f32| {
            icon("TooltipArrow", ARROW_W, bg)
                .h(px(ARROW_H))
                .with_transformation(gpui_kit::Transformation::rotate(gpui_kit::radians(
                    rotation,
                )))
        };
        let slot = match self.placement {
            Placement::Bottom => div()
                .absolute()
                .left(layout_px(center_x - css(SLOT) / 2.))
                .top(layout_px(
                    f32::from(anchor.bottom() - origin.y) + css(GAP - ARROW_H),
                ))
                .w(px(SLOT))
                .flex()
                .flex_col()
                .items_center()
                .child(arrow(0.))
                .child(bubble),
            Placement::Top => div()
                .absolute()
                .left(layout_px(center_x - css(SLOT) / 2.))
                .bottom(layout_px(
                    f32::from(origin.y - anchor.top()) + css(GAP - ARROW_H),
                ))
                .w(px(SLOT))
                .flex()
                .flex_col()
                .items_center()
                .child(bubble)
                .child(arrow(std::f32::consts::PI)),
            Placement::BottomStart => div()
                .absolute()
                .left(layout_px(f32::from(anchor.left() - origin.x)))
                .top(layout_px(
                    f32::from(anchor.bottom() - origin.y) + css(GAP - ARROW_H),
                ))
                .w(px(SLOT))
                .flex()
                .flex_col()
                .items_start()
                .child(
                    div()
                        .ml(layout_px(start_arrow.unwrap_or_default()))
                        .child(arrow(0.)),
                )
                .child(bubble),
            Placement::TopStart => div()
                .absolute()
                .left(layout_px(f32::from(anchor.left() - origin.x)))
                .bottom(layout_px(
                    f32::from(origin.y - anchor.top()) + css(GAP - ARROW_H),
                ))
                .w(px(SLOT))
                .flex()
                .flex_col()
                .items_start()
                .child(bubble)
                .child(
                    div()
                        .ml(layout_px(start_arrow.unwrap_or_default()))
                        .child(arrow(std::f32::consts::PI)),
                ),
            Placement::Right => div()
                .absolute()
                .left(layout_px(
                    f32::from(anchor.right() - origin.x) + css(GAP - ARROW_H),
                ))
                .top(layout_px(center_y - css(SLOT) / 2.))
                .h(px(SLOT))
                .flex()
                .items_center()
                .child(
                    div()
                        .w(px(ARROW_H))
                        .flex()
                        .justify_center()
                        .child(arrow(-std::f32::consts::FRAC_PI_2)),
                )
                .child(bubble),
            Placement::Left => div()
                .absolute()
                .right(layout_px(
                    f32::from(origin.x - anchor.left()) + css(GAP - ARROW_H),
                ))
                .top(layout_px(center_y - css(SLOT) / 2.))
                .h(px(SLOT))
                .flex()
                .items_center()
                .child(bubble)
                .child(
                    div()
                        .w(px(ARROW_H))
                        .flex()
                        .justify_center()
                        .child(arrow(std::f32::consts::FRAC_PI_2)),
                ),
        };
        div().size(px(0.)).child(slot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bubble_beside_the_windows_edge_moves_in_from_it() {
        // Room on both sides: where it is.
        assert_eq!(window_shift(700., 160., 1420., 2.), 0.);
        // A button 24px wide at the right edge: the bubble ends 2px from the edge.
        assert_eq!(
            window_shift(1349., 159., 1420., 2.),
            1418. - 159. - (1349. - 79.5)
        );
        assert_eq!(window_shift(1397., 200., 1420., 2.), -79.);
        // And at the left edge it starts 2px in.
        assert_eq!(window_shift(20., 100., 1420., 2.), 32.);
        // A window narrower than the bubble: from its left edge.
        assert_eq!(window_shift(50., 200., 120., 2.), 52.);
    }

    #[test]
    fn the_arrow_of_a_start_bubble_points_at_the_controls_middle_within_the_bubble() {
        // A wide bubble under a narrow control: under the control's middle.
        assert_eq!(start_arrow_left(60., 200., 12., 4.), 24.);
        // A control wider than the bubble: as far right as the bubble goes.
        assert_eq!(start_arrow_left(400., 100., 12., 4.), 84.);
        // A control narrower than the arrow: 4px from the bubble's corner.
        assert_eq!(start_arrow_left(10., 100., 12., 4.), 4.);
    }
}
