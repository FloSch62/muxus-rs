//! Monaco's scrolling furniture, as the editors of a comparison have it: where the slider of
//! a scrollbar stands (`ScrollbarState`), when the sliders show and fade
//! (`ScrollableElement`), and where a changed stretch is marked on the overview ruler beside
//! the two texts (`OverviewZoneManager`). Lengths are CSS pixels.

use std::time::{Duration, Instant};

/// A slider is never shorter (`MINIMUM_SLIDER_SIZE`).
const MIN_SLIDER: f32 = 20.;
/// The sliders come in this fast, stay this long after the pointer left or the scrolling
/// ended, and take this long to go.
const FADE_IN: Duration = Duration::from_millis(100);
const HIDE_AFTER: Duration = Duration::from_millis(500);
const FADE_OUT: Duration = Duration::from_millis(800);
/// A slider dragged this far off its bar goes back to where it was
/// (`POINTER_DRAG_RESET_DISTANCE`).
pub const DRAG_RESET: f32 = 140.;
/// A mark on the overview ruler is never lower (`MINIMUM_HEIGHT`).
const MIN_ZONE: f32 = 4.;

/// The slider of a scrollbar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slider {
    pub size: f32,
    /// From the start of the bar.
    pub position: f32,
    /// How far the slider moves for a pixel the text is scrolled by.
    ratio: f32,
    /// How far the text can be scrolled.
    max: f32,
    /// There is more than fits.
    pub needed: bool,
}

/// The slider of a view that shows `visible` of `scroll_size`, scrolled by `scrolled`; the
/// bar is as long as the view less `opposite`, what the other bar takes of it.
pub fn slider(visible: f32, opposite: f32, scroll_size: f32, scrolled: f32) -> Slider {
    let available = (visible - opposite).max(0.);
    if scroll_size <= visible || scroll_size <= 0. {
        return Slider {
            size: available,
            position: 0.,
            ratio: 0.,
            max: 0.,
            needed: false,
        };
    }
    let size = (visible * available / scroll_size)
        .floor()
        .max(MIN_SLIDER)
        .round();
    let ratio = (available - size) / (scroll_size - visible);
    Slider {
        size,
        position: (scrolled * ratio).round(),
        ratio,
        max: scroll_size - visible,
        needed: true,
    }
}

impl Slider {
    /// How far the text is scrolled once the slider's middle is at `offset` of the bar: a
    /// press beside the slider brings it there (`getDesiredScrollPositionFromOffset`).
    pub fn scrolled_for_middle(&self, offset: f32) -> f32 {
        self.scrolled_at(offset - self.size / 2.)
    }

    /// How far the text is scrolled once the slider was dragged by `delta`
    /// (`getDesiredScrollPositionFromDelta`).
    pub fn scrolled_for_drag(&self, delta: f32) -> f32 {
        self.scrolled_at(self.position + delta)
    }

    /// The same slider once the text is scrolled by `scrolled`.
    pub fn moved_to(self, scrolled: f32) -> Self {
        Self {
            position: (scrolled * self.ratio).round(),
            ..self
        }
    }

    fn scrolled_at(&self, position: f32) -> f32 {
        if self.ratio > 0. {
            (position / self.ratio).round().clamp(0., self.max)
        } else {
            0.
        }
    }
}

/// When the sliders of an editor show: while the pointer is over it, while one is dragged,
/// and for a moment after it scrolled.
#[derive(Debug, Default)]
pub struct Reveal {
    opacity: f32,
    shown: bool,
    hide_at: Option<Instant>,
    last: Option<Instant>,
    hovered: bool,
    dragging: bool,
}

impl Reveal {
    /// The pointer came over the editor or left it. Returns whether that is news.
    pub fn pointer(&mut self, over: bool, now: Instant) -> bool {
        if over == self.hovered {
            return false;
        }
        self.hovered = over;
        if over {
            self.shown = true;
            self.hide_at = None;
        } else if !self.dragging {
            self.hide_at = Some(now + HIDE_AFTER);
        }
        true
    }

    pub fn scrolled(&mut self, now: Instant) {
        self.shown = true;
        if !self.hovered && !self.dragging {
            self.hide_at = Some(now + HIDE_AFTER);
        }
    }

    pub fn dragging(&mut self, dragging: bool, now: Instant) {
        self.dragging = dragging;
        if dragging {
            self.shown = true;
            self.hide_at = None;
        } else if !self.hovered {
            self.hide_at = Some(now + HIDE_AFTER);
        }
    }

    /// The sliders take the pointer only while they are asked to show.
    pub fn shown(&self) -> bool {
        self.shown
    }

    /// How opaque the sliders are at `now`, and whether that is still to change.
    pub fn step(&mut self, now: Instant) -> (f32, bool) {
        if let Some(at) = self.hide_at.filter(|&at| now >= at) {
            // They start to go when their time is up, not when this was last asked.
            self.shown = false;
            self.hide_at = None;
            self.last = Some(at);
        }
        let passed = self
            .last
            .map_or(Duration::ZERO, |last| now.saturating_duration_since(last));
        let (target, fade) = if self.shown {
            (1., FADE_IN)
        } else {
            (0., FADE_OUT)
        };
        let step = passed.as_secs_f32() / fade.as_secs_f32();
        self.opacity = if self.shown {
            (self.opacity + step).min(1.)
        } else {
            (self.opacity - step).max(0.)
        };
        let moving = self.opacity != target || self.hide_at.is_some();
        // At rest nothing is counted: the next change starts from when it happens.
        self.last = moving.then_some(now);
        (self.opacity, moving)
    }
}

/// The rows a changed stretch is marked on, on an overview ruler `height` high beside a
/// text `scroll_height` high: the stretch starts `top` under the text's start and is `tall`
/// high. Monaco counts in device pixels (`scale` of them to a CSS pixel). Returns where the
/// mark starts and ends.
pub fn overview_zone(
    top: f32,
    tall: f32,
    height: f32,
    scroll_height: f32,
    scale: f32,
) -> (f32, f32) {
    let total = (height * scale).floor();
    let outer = scroll_height.floor().max(1.);
    let ratio = total / outer;
    let half_minimum = (MIN_ZONE * scale / 2.).floor();
    let (y1, y2) = ((ratio * top).floor(), (ratio * (top + tall)).floor());
    let mut center = ((y1 + y2) / 2.).floor();
    let half = (y2 - center).max(half_minimum);
    if center - half < 0. {
        center = half;
    }
    if center + half > total {
        center = total - half;
    }
    ((center - half) / scale, (center + half) / scale)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slider_stands_where_monacos_does() {
        // Measured on Monaco 0.58: a view 390 wide of a text 2089 wide, 150 to the right, the
        // other bar 14 wide.
        let bar = slider(390., 14., 2089., 150.);
        assert_eq!((bar.size, bar.position, bar.needed), (70., 27., true));
        let bar = slider(409., 14., 2089., 150.);
        assert_eq!((bar.size, bar.position), (77., 28.));
        // Down a text 276 high in a view 150 high.
        let bar = slider(150., 0., 276., 40.);
        assert_eq!((bar.size, bar.position), (81., 22.));
        // A slider is never shorter than 20, and all of a text that fits is its slider.
        assert_eq!(slider(100., 0., 100_000., 0.).size, 20.);
        let bar = slider(498., 0., 498., 0.);
        assert_eq!((bar.size, bar.position, bar.needed), (498., 0., false));
    }

    #[test]
    fn a_press_beside_the_slider_and_a_drag_scroll_the_text() {
        let bar = slider(150., 0., 276., 40.);
        // The slider's middle goes to the press; a drag moves the text by more than the
        // slider.
        assert_eq!(bar.scrolled_for_middle(100.), 109.);
        assert_eq!(bar.scrolled_for_drag(0.), 40.);
        assert_eq!(bar.scrolled_for_drag(23.), 82.);
        assert_eq!(slider(150., 0., 150., 0.).scrolled_for_drag(30.), 0.);
        // No further than the text goes.
        assert_eq!(bar.scrolled_for_drag(500.), 126.);
        assert_eq!(bar.scrolled_for_middle(0.), 0.);
        assert_eq!(bar.moved_to(126.).position, 69.);
    }

    #[test]
    fn sliders_show_while_they_are_of_use_and_fade_after() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut reveal = Reveal::default();
        assert_eq!(reveal.step(at(0)), (0., false));
        assert!(reveal.pointer(true, at(0)));
        assert!(!reveal.pointer(true, at(1)));
        // They come in over a tenth of a second.
        assert_eq!(reveal.step(at(0)), (0., true));
        let (half, moving) = reveal.step(at(50));
        assert!((half - 0.5).abs() < 0.01 && moving);
        assert_eq!(reveal.step(at(120)), (1., false));
        assert!(reveal.shown());
        // Half a second after the pointer left they start to go, for 0.8 seconds.
        reveal.pointer(false, at(1000));
        assert_eq!(reveal.step(at(1000)), (1., true));
        assert_eq!(reveal.step(at(1400)), (1., true));
        assert_eq!(reveal.step(at(1520)), (0.975, true));
        assert!(!reveal.shown());
        let (opacity, moving) = reveal.step(at(1900));
        assert!((opacity - 0.5).abs() < 0.01 && moving);
        assert_eq!(reveal.step(at(2400)), (0., false));
        // Scrolling shows them for a moment; a drag keeps them.
        reveal.scrolled(at(3000));
        reveal.step(at(3000));
        assert_eq!(reveal.step(at(3200)), (1., true));
        reveal.dragging(true, at(3300));
        assert_eq!(reveal.step(at(9000)), (1., false));
        reveal.dragging(false, at(9000));
        reveal.step(at(9000));
        reveal.step(at(9500));
        assert_eq!(reveal.step(at(10_400)), (0., false));
    }

    #[test]
    fn a_change_is_marked_beside_its_lines() {
        // Measured on Monaco 0.58: the third line of a text that fits a ruler 498 high,
        // lines 19 high under a padding of 6.
        assert_eq!(overview_zone(44., 19., 498., 498., 1.), (43., 63.));
        // A text twice as high as the ruler is marked at half the height.
        assert_eq!(overview_zone(440., 190., 498., 996., 1.), (219., 315.));
        // A mark is at least four pixels high, and stays on the ruler.
        assert_eq!(overview_zone(0., 1., 100., 10_000., 1.), (0., 4.));
        assert_eq!(overview_zone(9_999., 1., 100., 10_000., 1.), (96., 100.));
    }
}
