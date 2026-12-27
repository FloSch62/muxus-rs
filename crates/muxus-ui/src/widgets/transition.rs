//! A CSS `transition` of one number: a value that eases to where it is sent instead of
//! jumping there (the fill of a meter, the opacity of a row's buttons).
//!
//! GPUI's `with_animation` plays an element in from its beginning; a transition starts from
//! what is shown now. So [`Eased`] keeps both ends and the time it was sent, and the view
//! that draws it reads [`Eased::value_at`] each frame and asks for the next one
//! (`window.request_animation_frame()`) until [`Eased::settled_at`]. The clock is the
//! executor's (`cx.background_executor().now()`), which a test drives.

use std::time::{Duration, Instant};

use crate::widgets::dialog::cubic_bezier;

/// CSS `ease`: `cubic-bezier(0.25, 0.1, 0.25, 1)`.
pub fn ease(x: f32) -> f32 {
    cubic_bezier(0.25, 0.1, 0.25, 1., x.clamp(0., 1.))
}

/// CSS `ease-out`: `cubic-bezier(0, 0, 0.58, 1)`.
pub fn ease_out(x: f32) -> f32 {
    cubic_bezier(0., 0., 0.58, 1., x.clamp(0., 1.))
}

/// One number under a CSS `transition`.
#[derive(Clone, Copy, Debug)]
pub struct Eased {
    from: f32,
    to: f32,
    sent_at: Option<Instant>,
    /// What the transition takes at full length, and what this run of it takes.
    duration: Duration,
    run: Duration,
    easing: fn(f32) -> f32,
    /// CSS's faster reversing of an interrupted transition: where the run before this one
    /// started, and how much shorter this one is for turning back to it.
    reversing_start: f32,
    shortening: f32,
}

impl Eased {
    /// At `value`, at rest (an element's first style has no transition).
    pub fn new(value: f32, duration: Duration, easing: fn(f32) -> f32) -> Self {
        Self {
            from: value,
            to: value,
            sent_at: None,
            duration,
            run: duration,
            easing,
            reversing_start: value,
            shortening: 1.,
        }
    }

    /// Where it is going.
    pub fn target(&self) -> f32 {
        self.to
    }

    /// How far along its run it is at `now`: 1 at rest.
    fn progress(&self, now: Instant) -> f32 {
        let Some(sent_at) = self.sent_at else {
            return 1.;
        };
        if self.run.is_zero() {
            return 1.;
        }
        (now.saturating_duration_since(sent_at).as_secs_f32() / self.run.as_secs_f32()).min(1.)
    }

    /// It has arrived.
    pub fn settled_at(&self, now: Instant) -> bool {
        self.progress(now) >= 1.
    }

    /// What is shown at `now`.
    pub fn value_at(&self, now: Instant) -> f32 {
        let progress = self.progress(now);
        if progress >= 1. {
            return self.to;
        }
        self.from + (self.to - self.from) * (self.easing)(progress)
    }

    /// Send it to `to`, from what is shown at `now`. Sent back to where an unfinished run
    /// started, it takes only as long as it had been under way, as a browser's does.
    /// Returns whether the target changed.
    pub fn aim(&mut self, to: f32, now: Instant) -> bool {
        if to == self.to {
            return false;
        }
        let progress = self.progress(now);
        let shown = self.value_at(now);
        if progress < 1. && to == self.reversing_start {
            let done = (self.easing)(progress);
            self.shortening = (self.shortening * done + (1. - self.shortening)).clamp(0., 1.);
        } else {
            self.shortening = 1.;
        }
        self.reversing_start = self.to;
        self.from = shown;
        self.to = to;
        self.run = self.duration.mul_f32(self.shortening);
        self.sent_at = Some(now);
        true
    }

    /// Put it at `value` at once, as where motion is to be reduced.
    pub fn set(&mut self, value: f32) {
        *self = Self::new(value, self.duration, self.easing);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn the_named_curves_are_the_browsers() {
        for curve in [ease as fn(f32) -> f32, ease_out] {
            assert!(curve(0.).abs() < 1e-4);
            assert!((curve(1.) - 1.).abs() < 1e-4);
        }
        // cubic-bezier(0.25, 0.1, 0.25, 1) and cubic-bezier(0, 0, 0.58, 1) as Chrome draws them.
        assert!((ease(0.25) - 0.4085).abs() < 2e-3);
        assert!((ease(0.5) - 0.8024).abs() < 2e-3);
        assert!((ease(0.75) - 0.9605).abs() < 2e-3);
        assert!((ease_out(0.25) - 0.3781).abs() < 2e-3);
        assert!((ease_out(0.5) - 0.6846).abs() < 2e-3);
        assert!((ease_out(0.75) - 0.9065).abs() < 2e-3);
    }

    #[test]
    fn a_value_starts_at_rest_and_eases_to_where_it_is_sent() {
        let start = Instant::now();
        let mut fill = Eased::new(0.2, 300 * MS, ease_out);
        assert!(fill.settled_at(start));
        assert_eq!(fill.value_at(start), 0.2);
        // Sent to where it is: nothing moves.
        assert!(!fill.aim(0.2, start));
        assert!(fill.settled_at(start));

        assert!(fill.aim(0.8, start));
        assert_eq!(fill.target(), 0.8);
        assert_eq!(fill.value_at(start), 0.2);
        assert!(!fill.settled_at(start + 299 * MS));
        let halfway = fill.value_at(start + 150 * MS);
        assert!((halfway - (0.2 + 0.6 * ease_out(0.5))).abs() < 1e-5);
        // Ease-out is ahead of the clock.
        assert!(halfway > 0.5);
        assert!(fill.settled_at(start + 300 * MS));
        assert_eq!(fill.value_at(start + 300 * MS), 0.8);
        assert_eq!(fill.value_at(start + 10_000 * MS), 0.8);
    }

    #[test]
    fn a_value_sent_elsewhere_on_its_way_leaves_from_what_is_shown() {
        let start = Instant::now();
        let mut fill = Eased::new(0., 300 * MS, ease_out);
        fill.aim(1., start);
        let shown = fill.value_at(start + 100 * MS);
        fill.aim(0.5, start + 100 * MS);
        assert_eq!(fill.value_at(start + 100 * MS), shown);
        // Not back to its start: the whole duration again.
        assert!(!fill.settled_at(start + 399 * MS));
        assert!(fill.settled_at(start + 400 * MS));
        assert_eq!(fill.value_at(start + 400 * MS), 0.5);
    }

    #[test]
    fn a_value_turned_back_takes_as_long_as_it_had_been_under_way() {
        let start = Instant::now();
        let mut opacity = Eased::new(0.55, 120 * MS, ease);
        opacity.aim(1., start);
        let turned = start + 30 * MS;
        let shown = opacity.value_at(turned);
        assert!(shown > 0.55 && shown < 1.);
        opacity.aim(0.55, turned);
        assert_eq!(opacity.value_at(turned), shown);
        // The share of the way it had come, of the duration.
        let back = (120. * ease(0.25)).round() as u32;
        assert!(!opacity.settled_at(turned + (back - 2) * MS));
        assert!(opacity.settled_at(turned + (back + 2) * MS));
        assert_eq!(opacity.value_at(turned + 120 * MS), 0.55);

        // Arrived, and sent back: the whole duration.
        let later = turned + 500 * MS;
        opacity.aim(1., later);
        assert!(!opacity.settled_at(later + 119 * MS));
        assert!(opacity.settled_at(later + 120 * MS));
    }

    #[test]
    fn a_value_can_be_put_somewhere_at_once() {
        let start = Instant::now();
        let mut fill = Eased::new(0., 300 * MS, ease_out);
        fill.aim(1., start);
        fill.set(0.4);
        assert!(fill.settled_at(start));
        assert_eq!(fill.value_at(start), 0.4);
        assert_eq!(fill.target(), 0.4);
    }
}
