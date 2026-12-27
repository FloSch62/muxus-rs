//! A box that grows out of a strip of itself: what of it shows on the way, and that only
//! what shows takes the pointer.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    Bounds, Context, InteractiveElement, IntoElement, Modifiers, MouseButton, ParentElement,
    Render, Styled, TestAppContext, Window, div, point, px, size,
};
use muxus_ui::widgets::reveal::{RevealFrom, reveal, shown_strip};

/// `inset(0 calc(100% - 100px) 0 0)` on its way to `inset(0 0 0 0)`, and the same from the
/// right: the strip starts as wide as the box it grows out of, ends as the whole box, and
/// keeps to the side it grows from.
#[test]
fn the_strip_grows_from_its_side_to_the_whole_box() {
    let whole = Bounds::new(point(px(50.), px(10.)), size(px(600.), px(300.)));
    let strip = |from, share| shown_strip(whole, from, px(100.), share);
    let left = |share| strip(RevealFrom::Left, share);
    assert_eq!((left(0.).left(), left(0.).size.width), (px(50.), px(100.)));
    assert_eq!(
        (left(0.5).left(), left(0.5).size.width),
        (px(50.), px(350.))
    );
    assert_eq!(left(1.), whole);
    let right = |share| strip(RevealFrom::Right, share);
    assert_eq!(
        (right(0.).right(), right(0.).size.width),
        (px(650.), px(100.))
    );
    assert_eq!(
        (right(0.5).left(), right(0.5).size.width),
        (px(300.), px(350.))
    );
    assert_eq!(right(1.), whole);
    // Top and bottom are never cut, a share out of range is the nearest end, and a box
    // narrower than what it grows out of shows whole.
    assert_eq!((left(0.).top(), left(0.).size.height), (px(10.), px(300.)));
    assert_eq!(left(7.), whole);
    assert_eq!(left(-1.), left(0.));
    assert_eq!(shown_strip(whole, RevealFrom::Left, px(900.), 0.), whole);
}

struct Scene {
    from: RevealFrom,
    share: f32,
    near: Rc<Cell<bool>>,
    far: Rc<Cell<bool>>,
    under: Rc<Cell<bool>>,
}

impl Render for Scene {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let press = |flag: &Rc<Cell<bool>>| {
            let flag = flag.clone();
            move |_: &gpui::MouseDownEvent, _: &mut Window, _: &mut gpui::App| flag.set(true)
        };
        let spot = |id: &'static str, left: f32, flag: &Rc<Cell<bool>>| {
            div()
                .id(id)
                .absolute()
                .left(px(left))
                .top(px(20.))
                .w(px(60.))
                .h(px(30.))
                .on_mouse_down(MouseButton::Left, press(flag))
        };
        // A box of 600 by 300 at (0, 0) that covers what is under it, growing out of the 100
        // along one of its sides; "near" is 20 from its left edge, "far" 20 from its right.
        let grown = div()
            .id("box")
            .absolute()
            .left_0()
            .top_0()
            .w(px(600.))
            .h(px(300.))
            .occlude()
            .child(spot("near", 20., &self.near))
            .child(spot("far", 520., &self.far));
        div()
            .size_full()
            .child(spot("under", 300., &self.under))
            .child(reveal(grown, self.from, px(100.), self.share))
    }
}

/// What three presses reach: one 50 from the box's left edge, one 50 from its right edge
/// and one in its middle, as [near, far, what the box covers in the middle].
fn presses(from: RevealFrom, share: f32, cx: &mut TestAppContext) -> [bool; 3] {
    let flags: [Rc<Cell<bool>>; 3] = Default::default();
    let [near, far, under] = flags.clone();
    let (_, cx) = cx.add_window_view(|_, _| Scene {
        from,
        share,
        near,
        far,
        under,
    });
    cx.run_until_parked();
    for x in [50., 550., 330.] {
        cx.simulate_click(point(px(x), px(35.)), Modifiers::default());
    }
    flags.map(|flag| flag.get())
}

/// A box on its way takes the pointer where it shows and lets it through where it does
/// not yet: what it will cover is still reached, and what of it is not drawn is not.
#[gpui::test]
fn only_the_strip_that_shows_takes_the_pointer(cx: &mut TestAppContext) {
    assert_eq!(presses(RevealFrom::Left, 0., cx), [true, false, true]);
    assert_eq!(presses(RevealFrom::Right, 0., cx), [false, true, true]);
    // Half-way the middle is still open (the strip is 350 wide); at the end the box is
    // whole and covers it.
    assert_eq!(presses(RevealFrom::Left, 0.5, cx), [true, false, false]);
    assert_eq!(presses(RevealFrom::Left, 1., cx), [true, true, false]);
    assert_eq!(presses(RevealFrom::Right, 1., cx), [true, true, false]);
}
