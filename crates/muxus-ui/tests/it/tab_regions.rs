//! The parts of a window in the order Tab walks them: a part painted after the others can
//! come before them, as it does in a page whose document has it first.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    Context, FocusHandle, InteractiveElement, IntoElement, KeyUpEvent, Keystroke, Modifiers,
    ParentElement, Render, Styled, TestAppContext, VisualTestContext, Window, div, point, px,
};
use muxus_ui::theme::Mode;
use muxus_ui::widgets::Button;
use muxus_ui::widgets::focus::{tab_order, tab_region};

type Log = Rc<RefCell<Vec<&'static str>>>;

struct Scene {
    log: Log,
    outside: FocusHandle,
}

impl Render for Scene {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let button = |name: &'static str| {
            let log = self.log.clone();
            Button::new(name, name).on_click(move |_, _, _| log.borrow_mut().push(name))
        };
        let part = |left: f32, names: [&'static str; 2]| {
            div()
                .absolute()
                .left(px(left))
                .top(px(40.))
                .w(px(180.))
                .h(px(200.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .children(names.map(button))
        };
        tab_order(div().id("window"))
            .size_full()
            .child(
                div()
                    .id("outside-field")
                    .track_focus(&self.outside)
                    .w(px(40.))
                    .h(px(20.)),
            )
            // A bar, then the panes, then a notice over the window, and last the rail, which
            // lies over the panes: the document has it right after the bar.
            .child(tab_region(-3, part(200., ["bar 1", "bar 2"])))
            .child(tab_region(-1, part(400., ["pane 1", "pane 2"])))
            .child(part(600., ["notice", "notice 2"]))
            .child(tab_region(-2, part(0., ["rail 1", "rail 2"])))
    }
}

fn press(cx: &mut VisualTestContext, keys: &'static str) {
    for key in keys.split(' ') {
        cx.simulate_keystrokes(key);
        cx.simulate_event(KeyUpEvent {
            keystroke: Keystroke::parse(key).unwrap(),
        });
        cx.run_until_parked();
    }
}

fn scene(cx: &mut TestAppContext) -> (gpui::Entity<Scene>, &mut VisualTestContext, Log) {
    cx.update(|cx| {
        muxus_ui::init(Mode::Light, cx);
    });
    let log: Log = Rc::default();
    let scene_log = log.clone();
    let (view, cx) = cx.add_window_view(move |_, cx| Scene {
        log: scene_log,
        outside: cx.focus_handle(),
    });
    cx.run_until_parked();
    (view, cx, log)
}

#[gpui::test]
fn tab_walks_the_parts_by_their_place_and_what_has_none_after_them(cx: &mut TestAppContext) {
    let (view, cx, log) = scene(cx);
    let outside = view.read_with(cx, |scene, _| scene.outside.clone());
    cx.update(|window, cx| window.focus(&outside, cx));
    cx.run_until_parked();
    // From what has no place of its own (painted first, so before the notice) the walk
    // goes on to the notice, and around to the parts in the order of their places.
    for _ in 0..9 {
        press(cx, "tab enter");
    }
    assert_eq!(
        log.borrow().as_slice(),
        [
            "notice", "notice 2", "bar 1", "bar 2", "rail 1", "rail 2", "pane 1", "pane 2",
            "notice",
        ]
    );
    // And back the same way.
    log.borrow_mut().clear();
    for _ in 0..4 {
        press(cx, "shift-tab enter");
    }
    assert_eq!(
        log.borrow().as_slice(),
        ["pane 2", "pane 1", "rail 2", "rail 1"]
    );
}

#[gpui::test]
fn a_part_is_laid_out_as_its_content_and_takes_no_keyboard(cx: &mut TestAppContext) {
    let (view, cx, log) = scene(cx);
    let outside = view.read_with(cx, |scene, _| scene.outside.clone());
    cx.update(|window, cx| window.focus(&outside, cx));
    cx.run_until_parked();
    // The rail's first button is where the part was placed: a press there reaches it.
    cx.simulate_click(point(px(20.), px(50.)), Modifiers::default());
    assert_eq!(log.borrow().as_slice(), ["rail 1"]);
    // A press on the empty room of a part leaves the keyboard where it was.
    cx.simulate_click(point(px(90.), px(220.)), Modifiers::default());
    let kept = cx.update(|window, _| outside.is_focused(window));
    assert!(kept);
    assert_eq!(log.borrow().len(), 1);
}
