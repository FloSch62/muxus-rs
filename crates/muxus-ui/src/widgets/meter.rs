//! `components/usage-meter.tsx`: a small usage bar, as the status bar, the
//! host monitor and a host's statistics pane draw it. 32 × 4px with 2px
//! corners; neutral until usage gets high, then amber, then red. The fill
//! follows a new value over 300 ms ([`UsageMeter`]).

use std::time::{Duration, Instant};

use crate::zoom::px;
use gpui_kit::{
    App, Div, ElementId, Hsla, InteractiveElement, IntoElement, ParentElement, Refineable,
    RenderOnce, StyleRefinement, Styled, Window, div, relative,
};

use crate::color::alpha;
use crate::theme::{ActiveTheme, Status, Theme};

/// The width and height of a meter.
pub const METER_WIDTH: f32 = 32.;
pub const METER_HEIGHT: f32 = 4.;

/// How full a meter is, as its color tells it (`meterLevel` of
/// `host-stats.ts` decides which from the fraction).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UsageLevel {
    #[default]
    Normal,
    Warning,
    Critical,
}

/// The fill of a meter at `level`: the secondary ink at 0.75, or the
/// warning's or the error's text color.
pub fn meter_color(theme: &Theme, level: UsageLevel) -> Hsla {
    match level {
        UsageLevel::Normal => alpha(theme.palette.text.secondary, 0.75),
        UsageLevel::Warning => theme.status_text_color(Status::Warning),
        UsageLevel::Critical => theme.status_text_color(Status::Error),
    }
}

/// The track of a meter: the secondary ink at 0.2.
pub fn meter_track(theme: &Theme) -> Hsla {
    alpha(theme.palette.text.secondary, 0.2)
}

/// How long the fill takes to follow a new value (`transition: transform 300ms ease-out`).
pub const METER_EASE: Duration = Duration::from_millis(300);

/// CSS `ease-out`: `cubic-bezier(0, 0, 0.58, 1)`.
fn ease_out(x: f32) -> f32 {
    crate::widgets::dialog::cubic_bezier(0., 0., 0.58, 1., x.clamp(0., 1.))
}

fn whole(fraction: f32) -> f32 {
    if fraction.is_finite() {
        fraction.clamp(0., 1.)
    } else {
        0.
    }
}

/// The fill of a meter on its way to a new value, as the transition of the client's moves
/// it: from where it stands when the value changes, over [`METER_EASE`], fast at first.
/// It is told the time ([`crate::clock::now`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FillMove {
    from: f32,
    to: f32,
    since: Instant,
}

impl FillMove {
    /// A fill that stands at `fraction`: a meter that is new shows its value at once.
    pub fn at(fraction: f32, now: Instant) -> Self {
        let fraction = whole(fraction);
        Self {
            from: fraction,
            to: fraction,
            since: now,
        }
    }

    /// Head for `fraction` from where the fill stands at `now`.
    pub fn toward(&mut self, fraction: f32, now: Instant) {
        let fraction = whole(fraction);
        if fraction != self.to {
            *self = Self {
                from: self.shown(now),
                to: fraction,
                since: now,
            };
        }
    }

    /// Whether the fill is still on its way at `now`.
    pub fn moving(&self, now: Instant) -> bool {
        self.from != self.to && now.saturating_duration_since(self.since) < METER_EASE
    }

    /// How much of the meter is filled at `now`.
    pub fn shown(&self, now: Instant) -> f32 {
        if !self.moving(now) {
            return self.to;
        }
        let gone = now.saturating_duration_since(self.since).as_secs_f32();
        let along = ease_out(gone / METER_EASE.as_secs_f32());
        self.from + (self.to - self.from) * along
    }
}

/// `<UsageMeter fraction=… />` as it is in a window: the fill follows a value that
/// changes over 300 ms, and the color changes at once (only the `transform` has a
/// transition). `id` names the meter among its siblings, from one frame to the next.
/// Sized like any element: `.w(…)`, `.w_full()`, a margin.
#[derive(IntoElement)]
pub struct UsageMeter {
    id: ElementId,
    fraction: f32,
    level: UsageLevel,
    style: StyleRefinement,
}

impl UsageMeter {
    pub fn new(id: impl Into<ElementId>, fraction: f32, level: UsageLevel) -> Self {
        Self {
            id: id.into(),
            fraction,
            level,
            style: StyleRefinement::default(),
        }
    }
}

impl Styled for UsageMeter {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for UsageMeter {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let now = crate::clock::now(cx);
        let fraction = self.fraction;
        let fill = window.use_keyed_state(self.id, cx, |_, _| FillMove::at(fraction, now));
        let (shown, moving) = fill.update(cx, |fill, _| {
            fill.toward(fraction, now);
            (fill.shown(now), fill.moving(now))
        });
        if moving {
            window.request_animation_frame();
        }
        let mut meter = usage_meter(cx.theme(), shown, self.level);
        meter.style().refine(&self.style);
        meter
    }
}

/// `<UsageMeter fraction=… />` at rest: the bar filled over `fraction` (0–1) of its
/// width from the left.
pub fn usage_meter(theme: &Theme, fraction: f32, level: UsageLevel) -> Div {
    let fraction = whole(fraction);
    div()
        .w(px(METER_WIDTH))
        .h(px(METER_HEIGHT))
        .rounded(px(2.))
        .overflow_hidden()
        .flex_none()
        .bg(meter_track(theme))
        .child(
            div()
                .debug_selector(|| "usage-meter-fill".into())
                .h_full()
                .w(relative(fraction))
                .bg(meter_color(theme, level)),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Mode;

    /// `transition: transform 300ms ease-out`: a new value is reached over 300 ms, most of
    /// the way early; a value that changes on the way is headed for from where the fill
    /// stands; and a value that is not a number fills nothing.
    #[test]
    fn the_fill_follows_a_new_value_over_300_ms() {
        let start = Instant::now();
        let after = |ms: u64| start + Duration::from_millis(ms);
        let mut fill = FillMove::at(0.2, start);
        assert!(!fill.moving(start));
        assert_eq!(fill.shown(after(1000)), 0.2);

        fill.toward(0.8, start);
        assert!(fill.moving(start));
        assert!((fill.shown(start) - 0.2).abs() < 1e-4);
        let half = fill.shown(after(150));
        assert!(half > 0.5 + 0.05 && half < 0.8, "ease-out is ahead: {half}");
        assert!(fill.moving(after(299)) && fill.shown(after(299)) < 0.8);
        assert!(!fill.moving(after(300)));
        assert_eq!(fill.shown(after(300)), 0.8);
        // The same value again changes nothing on the way.
        let mut same = fill;
        same.toward(0.8, after(100));
        assert_eq!(same, fill);

        // Turned around on its way: from where it stands, over another 300 ms.
        let at = fill.shown(after(100));
        fill.toward(0.1, after(100));
        assert!((fill.shown(after(100)) - at).abs() < 1e-4);
        assert!(fill.moving(after(399)));
        assert_eq!(fill.shown(after(400)), 0.1);

        assert_eq!(FillMove::at(f32::NAN, start).shown(start), 0.);
        assert_eq!(FillMove::at(7., start).shown(start), 1.);
    }

    #[test]
    fn a_meter_is_neutral_until_usage_gets_high_then_amber_then_red() {
        for mode in [Mode::Light, Mode::Dark] {
            let theme = Theme::new(mode);
            assert_eq!(
                meter_color(&theme, UsageLevel::Normal),
                alpha(theme.palette.text.secondary, 0.75)
            );
            assert_eq!(
                meter_color(&theme, UsageLevel::Warning),
                theme.status_text_color(Status::Warning)
            );
            assert_eq!(
                meter_color(&theme, UsageLevel::Critical),
                theme.status_text_color(Status::Error)
            );
            assert_eq!(
                meter_track(&theme),
                alpha(theme.palette.text.secondary, 0.2)
            );
        }
    }
}
