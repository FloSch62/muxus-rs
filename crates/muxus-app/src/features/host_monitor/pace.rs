//! When the monitor's tooltips appear, as MUI times them: each after a delay of its own
//! (`enterDelay`), and sooner (`enterNextDelay`: at once, where none is given) while a
//! tooltip is open or closed less than 800 ms ago.
//!
//! GPUI gives an element one delay and reads it when the element is drawn. So the view is
//! drawn again when a bubble opens, when it closes and when the 800 ms are over, and each
//! time its elements get the delay that counts then ([`TooltipPace::delay_at`]).
//!
//! GPUI does not say when it takes a tooltip away either, and keeps the bubble's view for
//! some frames after. What it does is paint an open bubble in every frame, so the pace
//! counts the view's frames ([`TooltipPace::frame`]) and looks after each one whether a
//! bubble was in it.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use muxus_ui::gpui_kit::{
    AnyView, App, AppContext, Context, EntityId, IntoElement, ParentElement, Render, Styled,
    Window, canvas, div,
};

/// How long after a tooltip closed the next one still comes sooner (MUI's hysteresis).
pub const TOOLTIP_HYSTERESIS_MS: u64 = 800;

/// `enterDelay` and `enterNextDelay` of a tooltip, in ms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooltipDelay {
    pub enter_ms: u64,
    pub next_ms: u64,
}

impl TooltipDelay {
    /// MUI's own: a row's buttons, the warning beside a host whose values are older.
    pub const DEFAULT: Self = Self::new(100, 0);
    /// A heading's hint, and where a host's name leads.
    pub const HEADING: Self = Self::new(600, 0);
    pub const NAME: Self = Self::new(600, 0);
    /// The amounts behind a cell, and what a note says in full.
    pub const CELL: Self = Self::new(400, 0);
    pub const NOTE: Self = Self::new(400, 0);
    /// An address that is cut (`TruncationTooltip`).
    pub const ADDRESS: Self = Self::new(300, 150);

    pub const fn new(enter_ms: u64, next_ms: u64) -> Self {
        Self { enter_ms, next_ms }
    }
}

#[derive(Default)]
struct State {
    /// How many frames the view has drawn.
    frame: Cell<u64>,
    /// The last of them a bubble was in.
    bubble_frame: Cell<Option<u64>>,
    open: Cell<bool>,
    closed_at: Cell<Option<Instant>>,
    /// The view, and when it drew its last frame.
    view: Cell<Option<EntityId>>,
    drawn_at: Cell<Option<Instant>>,
}

/// What the tooltips of one view share: whether one is open, and when the last one closed.
#[derive(Clone, Default)]
pub struct TooltipPace(Rc<State>);

impl TooltipPace {
    /// A tooltip of the view is open.
    pub fn open(&self) -> bool {
        self.0.open.get()
    }

    /// A tooltip is open or closed less than 800 ms before `now`: the next one comes sooner.
    pub fn warm_at(&self, now: Instant) -> bool {
        self.open()
            || self.0.closed_at.get().is_some_and(|closed| {
                now.saturating_duration_since(closed) < Duration::from_millis(TOOLTIP_HYSTERESIS_MS)
            })
    }

    /// How long the pointer rests on an element drawn at `now` before its tooltip opens.
    pub fn delay_at(&self, delay: TooltipDelay, now: Instant) -> Duration {
        Duration::from_millis(if self.warm_at(now) {
            delay.next_ms
        } else {
            delay.enter_ms
        })
    }

    /// How long the pointer rests on an element of the frame being drawn before its
    /// tooltip opens.
    pub fn delay(&self, delay: TooltipDelay) -> Duration {
        match self.0.drawn_at.get() {
            Some(now) => self.delay_at(delay, now),
            None => Duration::from_millis(delay.enter_ms),
        }
    }

    /// A bubble was made: it is open from here on, as far as the frame drawn last goes.
    fn opened(&self) {
        self.0.open.set(true);
        self.0.bubble_frame.set(Some(self.0.frame.get()));
    }

    /// A bubble is in the frame being drawn.
    fn drawn(&self) {
        self.0.bubble_frame.set(Some(self.0.frame.get()));
    }

    fn closed(&self, now: Instant) {
        self.0.open.set(false);
        self.0.closed_at.set(Some(now));
    }

    /// Whether the frame numbered `frame` was drawn without a bubble while one counted as
    /// open: the tooltip is gone.
    fn gone_after(&self, frame: u64) -> bool {
        self.open() && self.0.frame.get() == frame && self.0.bubble_frame.get() != Some(frame)
    }

    /// `view` draws a frame; call it once in each, before the elements are made. When
    /// the frame is drawn, a tooltip that was open and is in it no more has closed: the
    /// view is drawn again then, and once more when the next tooltip is slow again.
    pub fn frame(&self, view: EntityId, cx: &mut App) {
        let frame = self.0.frame.get() + 1;
        self.0.frame.set(frame);
        self.0.view.set(Some(view));
        self.0.drawn_at.set(Some(cx.background_executor().now()));
        if !self.open() {
            return;
        }
        let pace = self.clone();
        cx.defer(move |cx| {
            if !pace.gone_after(frame) {
                return;
            }
            pace.closed(cx.background_executor().now());
            cx.notify(view);
            let over = cx
                .background_executor()
                .timer(Duration::from_millis(TOOLTIP_HYSTERESIS_MS));
            cx.spawn(async move |cx| {
                over.await;
                cx.update(|cx| cx.notify(view));
            })
            .detach();
        });
    }

    /// `build` as a tooltip that keeps the view's pace: the view is drawn again as the
    /// bubble opens.
    pub fn paced(
        &self,
        build: impl Fn(&mut Window, &mut App) -> AnyView + 'static,
    ) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
        self.paced_when(|| true, build)
    }

    /// [`paced`](Self::paced) for a bubble that has something in it only while `shows`
    /// says so (a label's whole text, while the label is cut).
    pub fn paced_when(
        &self,
        shows: impl Fn() -> bool + 'static,
        build: impl Fn(&mut Window, &mut App) -> AnyView + 'static,
    ) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
        let pace = self.clone();
        move |window, cx| {
            let bubble = build(window, cx);
            if !shows() {
                return bubble;
            }
            pace.opened();
            if let Some(view) = pace.0.view.get() {
                cx.notify(view);
            }
            let pace = pace.clone();
            cx.new(|_| Bubble { bubble, pace }).into()
        }
    }
}

/// A tooltip's bubble, which says in each frame it is in that it is still there.
struct Bubble {
    bubble: AnyView,
    pace: TooltipPace,
}

impl Render for Bubble {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        // A bubble that is being taken away is still laid out in that frame, and no
        // longer placed in it: what is placed says so.
        let pace = self.pace.clone();
        div().child(self.bubble.clone()).child(
            canvas(move |_, _, _| pace.drawn(), |_, _, _, _| {})
                .absolute()
                .size_0(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_delays_are_upstreams() {
        assert_eq!(TooltipDelay::DEFAULT, TooltipDelay::new(100, 0));
        assert_eq!(TooltipDelay::HEADING, TooltipDelay::new(600, 0));
        assert_eq!(TooltipDelay::NAME, TooltipDelay::new(600, 0));
        assert_eq!(TooltipDelay::CELL, TooltipDelay::new(400, 0));
        assert_eq!(TooltipDelay::NOTE, TooltipDelay::new(400, 0));
        assert_eq!(TooltipDelay::ADDRESS, TooltipDelay::new(300, 150));
        assert_eq!(TOOLTIP_HYSTERESIS_MS, 800);
    }

    #[test]
    fn the_next_tooltip_comes_sooner_until_800_ms_after_the_last_one_closed() {
        let ms = Duration::from_millis(1);
        let start = Instant::now();
        let pace = TooltipPace::default();
        assert!(!pace.warm_at(start));
        assert_eq!(pace.delay_at(TooltipDelay::HEADING, start), 600 * ms);
        assert_eq!(pace.delay_at(TooltipDelay::ADDRESS, start), 300 * ms);
        // A view that has drawn nothing yet has no tooltip behind it.
        assert_eq!(pace.delay(TooltipDelay::HEADING), 600 * ms);

        // While one is open, however long.
        pace.opened();
        assert!(pace.open());
        assert!(pace.warm_at(start + 60_000 * ms));
        assert_eq!(
            pace.delay_at(TooltipDelay::HEADING, start + 5 * ms),
            Duration::ZERO
        );
        assert_eq!(
            pace.delay_at(TooltipDelay::ADDRESS, start + 5 * ms),
            150 * ms
        );

        // And for 800 ms after it closed.
        let closed = start + 2_000 * ms;
        pace.closed(closed);
        assert!(!pace.open());
        assert_eq!(
            pace.delay_at(TooltipDelay::CELL, closed + 799 * ms),
            Duration::ZERO
        );
        assert_eq!(
            pace.delay_at(TooltipDelay::ADDRESS, closed + 799 * ms),
            150 * ms
        );
        assert_eq!(
            pace.delay_at(TooltipDelay::CELL, closed + 800 * ms),
            400 * ms
        );
        assert_eq!(
            pace.delay_at(TooltipDelay::DEFAULT, closed + 800 * ms),
            100 * ms
        );
        assert_eq!(
            pace.delay_at(TooltipDelay::ADDRESS, closed + 800 * ms),
            300 * ms
        );
    }

    #[test]
    fn a_tooltip_is_gone_after_a_frame_its_bubble_is_not_in() {
        let pace = TooltipPace::default();
        let draw = |bubble: bool| {
            let frame = pace.0.frame.get() + 1;
            pace.0.frame.set(frame);
            if bubble {
                pace.drawn();
            }
            frame
        };
        // Nothing open: no frame says that anything closed.
        let frame = draw(false);
        assert!(!pace.gone_after(frame));

        // Made between two frames, it counts as open before it was drawn once.
        pace.opened();
        assert!(pace.open());
        assert!(!pace.gone_after(frame));
        for _ in 0..3 {
            let frame = draw(true);
            assert!(!pace.gone_after(frame));
        }
        // The first frame without it says so, as long as it is the last one drawn.
        let without = draw(false);
        assert!(pace.gone_after(without));
        let later = draw(false);
        assert!(!pace.gone_after(without));
        assert!(pace.gone_after(later));
        pace.closed(Instant::now());
        assert!(!pace.gone_after(later));

        // One that is never drawn is gone after the next frame.
        pace.opened();
        let frame = draw(false);
        assert!(pace.gone_after(frame));
    }
}
