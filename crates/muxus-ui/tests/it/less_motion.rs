//! The system's wish for less motion, which the kit reads at start-up and when asked again.

use gpui::TestAppContext;
use muxus_ui::theme::Mode;

/// A test is never answered by the system, whatever the machine it runs on is set to: the
/// tests of what moves measure time, and would give other results on a machine that asks
/// for less motion. And asking again leaves alone what the application chose itself.
#[gpui::test]
fn a_test_is_not_told_what_the_system_wants_and_a_choice_of_the_application_stays(
    cx: &mut TestAppContext,
) {
    cx.update(|cx| {
        muxus_ui::init(Mode::Light, cx);
        muxus_ui::follow_system_motion(cx);
    });
    cx.run_until_parked();
    cx.update(|cx| {
        assert!(!cx.reduce_motion());
        cx.set_reduce_motion(true);
        muxus_ui::follow_system_motion(cx);
    });
    cx.run_until_parked();
    cx.update(|cx| assert!(cx.reduce_motion()));
}
