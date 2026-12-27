//! MUI `CircularProgress`: indeterminate, a 3.6/44-thick arc that grows,
//! shrinks and turns, 1.4 s per cycle; or `determinate`, an arc from the top,
//! clockwise, over `value` percent of the circle. `size` is the circle's
//! diameter in px (`size={15}`), `color` its ink (`color="inherit"` passes the
//! text color), `thickness` the stroke in the 44-unit box (MUI's default 3.6).
//!
//! [`WorkingRing`] is `components/WorkingRing.tsx`: the ring of a program
//! that works, which may turn for hours and so moves in steps
//! ([`crate::lasting_animation`]).

use std::f32::consts::TAU;
use std::time::Duration;

use crate::theme::ActiveTheme;
use crate::zoom::px;
use gpui_kit::{
    Animation, AnimationExt, App, ElementId, Hsla, IntoElement, ParentElement, PathBuilder, Pixels,
    Point, RenderOnce, Styled, Window, canvas, div, point,
};

#[derive(IntoElement)]
pub struct CircularProgress {
    id: ElementId,
    size: f32,
    color: Hsla,
    thickness: f32,
    /// `variant="determinate"` with this `value` (0–100).
    value: Option<f32>,
}

impl CircularProgress {
    pub fn new(id: impl Into<ElementId>, size: f32, color: Hsla) -> Self {
        Self {
            id: id.into(),
            size,
            color,
            thickness: 3.6,
            value: None,
        }
    }

    /// The stroke width in the 44-unit box (`thickness={6}`).
    pub fn thickness(mut self, thickness: f32) -> Self {
        self.thickness = thickness;
        self
    }

    /// `variant="determinate" value={value}`: a still arc over `value` percent.
    pub fn determinate(mut self, value: f32) -> Self {
        self.value = Some(value.clamp(0., 100.));
        self
    }
}

/// The circle in the 44-unit box: radius and stroke, scaled to `size`.
fn ring(size: f32, thickness: f32) -> (f32, f32) {
    let scale = size / 44.;
    ((44. - thickness) / 2. * scale, thickness * scale)
}

impl RenderOnce for CircularProgress {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let (size, color, thickness) = (self.size, self.color, self.thickness);
        if let Some(value) = self.value {
            return div()
                .size(px(size))
                .flex_none()
                .child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, window, _| {
                            let (radius, stroke) = ring(size, thickness);
                            let sweep = value / 100. * TAU;
                            if sweep > 0. {
                                paint_ring_arc(
                                    bounds.origin,
                                    size,
                                    radius,
                                    stroke,
                                    -TAU / 4.,
                                    sweep,
                                    color,
                                    window,
                                );
                            }
                        },
                    )
                    .size_full(),
                )
                .into_any_element();
        }
        div()
            .size(px(size))
            .flex_none()
            .with_animation(
                self.id,
                Animation::new(Duration::from_millis(1400)).repeat(),
                move |element, delta| {
                    element.child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, _, window, _| {
                                paint_arc(bounds.origin, size, thickness, delta, color, window)
                            },
                        )
                        .size_full(),
                    )
                },
            )
            .into_any_element()
    }
}

/// How long one turn of a [`WorkingRing`] takes.
pub const WORKING_RING_TURN_MS: u64 = 1400;
/// The arc of a ring that does not shrink (`disableShrink`): 80 of the
/// 44-unit circle's units, whatever its length is.
const STEADY_DASH: f32 = 80.;

/// The ring of a program that works, filled as far as it says it is
/// (`progress`, 0–100). Without a progress it turns, and may do so for hours:
/// its arc keeps one length and it moves once every 50 ms, at the same
/// moments as every other such mark.
#[derive(IntoElement)]
pub struct WorkingRing {
    size: f32,
    color: Hsla,
    thickness: f32,
    progress: Option<f32>,
    track: bool,
}

impl WorkingRing {
    pub fn new(size: f32, color: Hsla) -> Self {
        Self {
            size,
            color,
            thickness: 3.6,
            progress: None,
            track: false,
        }
    }

    /// The stroke width in the 44-unit box (`thickness={6}`).
    pub fn thickness(mut self, thickness: f32) -> Self {
        self.thickness = thickness;
        self
    }

    /// `enableTrackSlot`: the whole circle beneath the arc, in the ring's color at MUI's
    /// `action.activatedOpacity`, so that an arc says how much of the way is left.
    pub fn track(mut self, track: bool) -> Self {
        self.track = track;
        self
    }

    /// How far the program says it is, in percent; `None` turns.
    pub fn progress(mut self, progress: Option<f32>) -> Self {
        self.progress = progress.map(|value| value.clamp(0., 100.));
        self
    }
}

/// Where the arc of a turning ring starts and how far it reaches, in
/// radians, `turn` of the way through its turn.
pub fn working_arc(turn: f32, thickness: f32) -> (f32, f32) {
    let circumference = TAU * (44. - thickness) / 2.;
    (turn * TAU, STEADY_DASH / circumference * TAU)
}

impl RenderOnce for WorkingRing {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (size, color, thickness) = (self.size, self.color, self.thickness);
        // MUI's `action.activatedOpacity`.
        let track = self.track.then(|| {
            let opacity = if cx.theme().mode.is_dark() {
                0.24
            } else {
                0.12
            };
            crate::color::alpha(color, opacity)
        });
        let (start, sweep) = match self.progress {
            // `determinate`: from the top, clockwise.
            Some(value) => (-TAU / 4., value / 100. * TAU),
            None => {
                crate::lasting_animation::request_step(window, cx);
                working_arc(
                    crate::lasting_animation::progress(WORKING_RING_TURN_MS),
                    thickness,
                )
            }
        };
        div().size(px(size)).flex_none().child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    let (radius, stroke) = ring(size, thickness);
                    if let Some(track) = track {
                        paint_ring_arc(bounds.origin, size, radius, stroke, 0., TAU, track, window);
                    }
                    if sweep > 0. {
                        paint_ring_arc(
                            bounds.origin,
                            size,
                            radius,
                            stroke,
                            start,
                            sweep,
                            color,
                            window,
                        );
                    }
                },
            )
            .size_full(),
        )
    }
}

fn paint_arc(
    origin: Point<Pixels>,
    size: f32,
    thickness: f32,
    delta: f32,
    color: Hsla,
    window: &mut Window,
) {
    // MUI's keyframes on a 44-unit circle (radius 20.2 at the default thickness): the dash
    // runs from 1 to 100 units and back while its offset moves -15 then -125.
    let (radius, stroke) = ring(size, thickness);
    let circumference = TAU * (44. - thickness) / 2.;
    let (dash, offset) = if delta < 0.5 {
        let t = delta / 0.5;
        (1. + 99. * t, -15. * t)
    } else {
        let t = (delta - 0.5) / 0.5;
        (100. - 99. * t, -15. - 110. * t)
    };
    let rotation = delta * TAU - TAU / 4.;
    let start = rotation - offset / circumference * TAU;
    let sweep = (dash / circumference * TAU).max(0.02);
    paint_ring_arc(origin, size, radius, stroke, start, sweep, color, window);
}

/// An arc of the ring from `start` over `sweep` radians, clockwise.
#[allow(clippy::too_many_arguments)]
fn paint_ring_arc(
    origin: Point<Pixels>,
    size: f32,
    radius: f32,
    stroke: f32,
    start: f32,
    sweep: f32,
    color: Hsla,
    window: &mut Window,
) {
    let center = point(origin.x + px(size / 2.), origin.y + px(size / 2.));
    let steps = 24;
    let mut builder = PathBuilder::stroke(px(stroke));
    for step in 0..=steps {
        let angle = start + sweep * step as f32 / steps as f32;
        let at = point(
            center.x + px(radius * angle.cos()),
            center.y + px(radius * angle.sin()),
        );
        if step == 0 {
            builder.move_to(at);
        } else {
            builder.line_to(at);
        }
    }
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

/// MUI's determinate `LinearProgress` in a palette color (`color="warning"`): a 4px track in
/// the color's shade (`getColorShade`: lightened by 0.62 in light mode, darkened by 0.5 in
/// dark mode) with the main color over `value` percent from the left, in `radius` corners
/// (`sx={{ borderRadius }}`).
pub fn linear_progress_determinate(
    theme: &crate::theme::Theme,
    main: Hsla,
    value: f32,
    radius: f32,
) -> gpui_kit::Div {
    let track = if theme.mode.is_dark() {
        crate::color::darken(main, 0.5)
    } else {
        crate::color::lighten(main, 0.62)
    };
    div()
        .h(px(4.))
        .w_full()
        .flex_none()
        .overflow_hidden()
        .rounded(px(radius))
        .bg(track)
        .child(
            div()
                .h_full()
                .w(gpui_kit::relative(value.clamp(0., 100.) / 100.))
                .bg(main),
        )
}

/// MUI's indeterminate `LinearProgress` at `height` px (the launcher's 2px
/// strip under its search box): the primary color at 0.25 for the track
/// with a primary segment, as the bar's first keyframe shows it.
pub fn linear_progress_indeterminate(theme: &crate::theme::Theme, height: f32) -> gpui_kit::Div {
    let primary = theme.palette.primary.main;
    div()
        .h(px(height))
        .w_full()
        .flex_none()
        .overflow_hidden()
        .bg(crate::color::alpha(primary, 0.25))
        .child(div().h_full().w(gpui_kit::relative(0.4)).bg(primary))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_working_ring_keeps_its_arc_and_turns_once_in_28_steps() {
        let (start, sweep) = working_arc(0., 3.6);
        assert_eq!(start, 0.);
        // 80 of the 126.9 units around: a little under two thirds of the ring.
        assert!((sweep / TAU - 80. / (TAU * 20.2)).abs() < 1e-6);
        let (next, same) = working_arc(1. / 28., 3.6);
        assert!((next - TAU / 28.).abs() < 1e-6);
        assert_eq!(same, sweep);
        assert_eq!(crate::lasting_animation::steps(WORKING_RING_TURN_MS), 28);
    }
}
