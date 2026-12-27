//! The usage meter in a window: its fill follows a value that changes over 300 ms.

use std::time::Duration;

use gpui::{
    Context, IntoElement, ParentElement, Pixels, Render, Styled, TestAppContext, VisualTestContext,
    Window, div, px,
};
use muxus_ui::widgets::{UsageLevel, UsageMeter};

struct Scene {
    fraction: f32,
    level: UsageLevel,
}

impl Render for Scene {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        // 100 wide, so a share of the meter is as many pixels.
        div()
            .size_full()
            .child(UsageMeter::new("meter", self.fraction, self.level).w(px(100.)))
    }
}

fn filled(cx: &mut VisualTestContext) -> Pixels {
    cx.debug_bounds("usage-meter-fill")
        .expect("the meter's fill")
        .size
        .width
}

/// `transition: transform 300ms ease-out` of the client's meter. A meter that is new shows
/// its value at once; a value that changes is reached over 300 ms of the application's
/// clock, most of the way early; and no time passes by itself in a test, however many
/// frames are drawn. Here the fill jumped.
#[gpui::test]
fn the_fill_of_a_meter_follows_its_value_over_300_ms(cx: &mut TestAppContext) {
    cx.update(|cx| muxus_ui::init(muxus_ui::theme::Mode::Light, cx));
    let (view, cx) = cx.add_window_view(|_, _| Scene {
        fraction: 0.2,
        level: UsageLevel::Normal,
    });
    let frame = |cx: &mut VisualTestContext| {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    };
    let pass = |ms: u64, cx: &mut VisualTestContext| {
        cx.executor().advance_clock(Duration::from_millis(ms));
        frame(cx);
    };
    frame(cx);
    assert_eq!(filled(cx), px(20.));

    view.update(cx, |scene, cx| {
        scene.fraction = 0.8;
        // The color is the new value's at once; only the fill takes its time.
        scene.level = UsageLevel::Warning;
        cx.notify();
    });
    frame(cx);
    assert_eq!(filled(cx), px(20.), "it sets off from where it stood");
    frame(cx);
    frame(cx);
    assert_eq!(filled(cx), px(20.), "no time passes by itself");
    pass(150, cx);
    let half_way = filled(cx);
    assert!(half_way > px(55.) && half_way < px(80.), "{half_way:?}");
    pass(150, cx);
    assert_eq!(filled(cx), px(80.));

    // A value that changes on the way is headed for from where the fill stands.
    view.update(cx, |scene, cx| {
        scene.fraction = 0.;
        cx.notify();
    });
    pass(100, cx);
    let turning = filled(cx);
    assert!(turning > px(0.) && turning < px(80.), "{turning:?}");
    view.update(cx, |scene, cx| {
        scene.fraction = 1.;
        cx.notify();
    });
    frame(cx);
    assert_eq!(filled(cx), turning);
    pass(300, cx);
    assert_eq!(filled(cx), px(100.));
}
