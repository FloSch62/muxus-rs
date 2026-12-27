//! The time fades and motions are measured against: the application's clock. On a machine
//! that is the time that passes. A test sets it
//! (`TestAppContext::executor().advance_clock`), so that nothing that moves has to be
//! waited for and nothing depends on how long a frame took: until a test moves the clock, no
//! time passes at all.

use std::time::Instant;

use gpui_kit::App;

/// Now, for whatever changes over time: stamp a change with it, and ask with it how far the
/// change has come.
pub fn now(cx: &App) -> Instant {
    cx.background_executor().now()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gpui_kit::TestAppContext;

    use super::now;

    /// In a test no time passes by itself, however long the test takes, and exactly as
    /// much passes as the test lets pass.
    #[gpui_kit::test]
    fn a_test_sets_the_time(cx: &mut TestAppContext) {
        let start = cx.update(|cx| now(cx));
        std::thread::sleep(Duration::from_millis(3));
        assert_eq!(cx.update(|cx| now(cx)), start);
        cx.executor().advance_clock(Duration::from_millis(120));
        assert_eq!(cx.update(|cx| now(cx)), start + Duration::from_millis(120));
    }
}
