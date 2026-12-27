//! `components/usage-meter.tsx`: a small usage bar, as the status bar, the
//! host monitor and a host's statistics pane draw it. 32 × 4px with 2px
//! corners; neutral until usage gets high, then amber, then red.

use std::time::Duration;

use crate::zoom::px;
use gpui_kit::{Div, Hsla, ParentElement, Styled, div, relative};

use crate::color::alpha;
use crate::theme::{Status, Theme};
use crate::widgets::transition::{Eased, ease_out};

/// The width and height of a meter.
pub const METER_WIDTH: f32 = 32.;
pub const METER_HEIGHT: f32 = 4.;

/// How long the fill of a meter takes to reach a new value.
pub const METER_EASE_MS: u64 = 300;

/// The fill of a meter between readings (`transition: 'transform 300ms ease-out'`): at
/// `fraction` to begin with, then eased to each value it is sent to. Draw
/// [`usage_meter`] with what it shows now and the level of where it is going.
pub fn meter_fill(fraction: f32) -> Eased {
    Eased::new(
        clamped(fraction),
        Duration::from_millis(METER_EASE_MS),
        ease_out,
    )
}

/// A fraction as a meter draws it: within 0–1, and nothing for what is not a number.
pub fn clamped(fraction: f32) -> f32 {
    if fraction.is_finite() {
        fraction.clamp(0., 1.)
    } else {
        0.
    }
}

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

/// `<UsageMeter fraction=… />`: the bar filled over `fraction` (0–1) of its
/// width from the left.
pub fn usage_meter(theme: &Theme, fraction: f32, level: UsageLevel) -> Div {
    let fraction = clamped(fraction);
    div()
        .w(px(METER_WIDTH))
        .h(px(METER_HEIGHT))
        .rounded(px(2.))
        .overflow_hidden()
        .flex_none()
        .bg(meter_track(theme))
        .child(
            div()
                .h_full()
                .w(relative(fraction))
                .bg(meter_color(theme, level)),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Mode;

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

    #[test]
    fn the_fill_of_a_meter_takes_300_ms_to_reach_a_new_value() {
        let start = std::time::Instant::now();
        let ms = Duration::from_millis(1);
        // Out of range, as the bar draws it.
        assert_eq!(meter_fill(1.7).value_at(start), 1.);
        assert_eq!(meter_fill(f32::NAN).value_at(start), 0.);
        let mut fill = meter_fill(0.25);
        assert!(fill.settled_at(start));
        fill.aim(0.75, start);
        assert_eq!(fill.value_at(start), 0.25);
        let halfway = fill.value_at(start + 150 * ms);
        assert!((halfway - (0.25 + 0.5 * ease_out(0.5))).abs() < 1e-5);
        assert!(!fill.settled_at(start + 299 * ms));
        assert_eq!(fill.value_at(start + 300 * ms), 0.75);
    }
}
