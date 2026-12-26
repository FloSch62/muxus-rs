//! `client/src/lasting-animation.ts`: some marks move for hours, the ring of
//! a program at work, the pulse of one that waits for an answer. A smooth
//! endless animation makes the window draw again at the full frame rate all
//! that time, so these move in small steps instead, 50 ms long, and all of
//! them at the same moments: ten marks cost the window no more frames than
//! one.
//!
//! A mark reads where it is from the one clock all of them share
//! ([`progress`]) and asks for the window's next step ([`request_step`]),
//! which draws it again once, however many marks asked.

use std::collections::HashSet;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui_kit::{AnyWindowHandle, App, Global, Window};

/// How long one step lasts.
pub const STEP_MS: u64 = 50;

/// The steps of an animation, or of the part between two keyframes, that
/// takes `ms` (`inSteps`: CSS `steps(n)`).
pub fn steps(ms: u64) -> u64 {
    ((ms as f64 / STEP_MS as f64).round() as u64).max(1)
}

/// The clock every such animation runs on, whenever its mark appeared
/// (`inStep` starts them all at time zero).
pub fn clock() -> Duration {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
}

/// How far through its run an animation `ms` long is at `at` on the clock: a
/// fraction below one that only changes from step to step (`steps(n)` jumps
/// at the end of each).
pub fn progress_at(at: Duration, ms: u64) -> f32 {
    let steps = steps(ms);
    let step = (at.as_millis() / u128::from(STEP_MS)) % u128::from(steps);
    step as f32 / steps as f32
}

/// [`progress_at`] now.
pub fn progress(ms: u64) -> f32 {
    progress_at(clock(), ms)
}

/// How long until the next step begins.
pub fn until_next_step(at: Duration) -> Duration {
    let step = u128::from(STEP_MS) * 1_000_000;
    let into = at.as_nanos() % step;
    Duration::from_nanos((step - into) as u64)
}

/// The windows that already wait for their next step.
#[derive(Default)]
struct Waiting(HashSet<AnyWindowHandle>);

impl Global for Waiting {}

/// Draw `window` again when the next step begins. Call it while rendering a
/// mark that moves; any number of marks cost one redraw per step.
pub fn request_step(window: &mut Window, cx: &mut App) {
    let handle = window.window_handle();
    if !cx.default_global::<Waiting>().0.insert(handle) {
        return;
    }
    let wait = until_next_step(clock());
    cx.spawn(async move |cx| {
        cx.background_executor().timer(wait).await;
        cx.update(|cx| {
            cx.default_global::<Waiting>().0.remove(&handle);
            let _ = handle.update(cx, |_, window, _| window.refresh());
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn move_once_every_50_ms() {
        assert_eq!(steps(1400), 28);
        assert_eq!(steps(600), 12);
    }

    #[test]
    fn run_on_one_clock_whenever_their_marks_appeared() {
        // Two marks that read the clock at the same moment are at the same step.
        let at = Duration::from_millis(1_234_567);
        assert_eq!(progress_at(at, 1400), progress_at(at, 1400));
        // Within a step nothing moves; the next step is one 28th further.
        let start = Duration::from_millis(1400 * 10);
        assert_eq!(progress_at(start, 1400), 0.);
        assert_eq!(progress_at(start + Duration::from_millis(49), 1400), 0.);
        assert_eq!(
            progress_at(start + Duration::from_millis(50), 1400),
            1. / 28.
        );
        assert_eq!(
            progress_at(start + Duration::from_millis(1399), 1400),
            27. / 28.
        );
        assert_eq!(progress_at(start + Duration::from_millis(1400), 1400), 0.);
    }

    #[test]
    fn the_next_step_is_at_most_50_ms_away() {
        assert_eq!(
            until_next_step(Duration::from_millis(100)),
            Duration::from_millis(50)
        );
        assert_eq!(
            until_next_step(Duration::from_millis(149)),
            Duration::from_millis(1)
        );
        assert_eq!(
            until_next_step(Duration::from_millis(125)),
            Duration::from_millis(25)
        );
    }
}
