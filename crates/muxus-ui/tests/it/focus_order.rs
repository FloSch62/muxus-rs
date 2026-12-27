//! Keyboard focus between the kit's controls: Tab walks the controls of a
//! modal and wraps around inside it, Shift+Tab walks back, Enter presses the
//! focused control, and closing the modal hands the focus back.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    Context, FocusHandle, InteractiveElement, IntoElement, KeyUpEvent, Keystroke, ParentElement,
    Render, Styled, TestAppContext, VisualTestContext, Window, div,
};
use muxus_ui::theme::Mode;
use muxus_ui::widgets::dialog::modal;
use muxus_ui::widgets::focus::KeptStops;
use muxus_ui::widgets::table::TableSortLabel;
use muxus_ui::widgets::{Button, Checkbox, IconButton};

type Log = Rc<RefCell<Vec<&'static str>>>;

struct Scene {
    open: bool,
    log: Log,
    outside: FocusHandle,
}

fn pressed(
    log: &Log,
    name: &'static str,
) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + use<> {
    let log = log.clone();
    move |_, _, _| log.borrow_mut().push(name)
}

impl Render for Scene {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let log = &self.log;
        let mut root = div()
            .size_full()
            .child(
                div()
                    .id("outside-field")
                    .track_focus(&self.outside)
                    .w(gpui::px(40.))
                    .h(gpui::px(20.)),
            )
            .child(
                div()
                    .absolute()
                    .left(gpui::px(200.))
                    .top(gpui::px(200.))
                    .child(Button::new("outside", "Behind").on_click(pressed(log, "behind"))),
            );
        if self.open {
            root = root.child(modal(
                div()
                    .flex()
                    .gap(gpui::px(8.))
                    .child(Button::new("first", "First").on_click(pressed(log, "first")))
                    .child(Checkbox::new("check", false).on_click(pressed(log, "check")))
                    .child(Button::new("last", "Last").on_click(pressed(log, "last"))),
                None,
            ));
        }
        root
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
        open: false,
        log: scene_log,
        outside: cx.focus_handle(),
    });
    cx.run_until_parked();
    (view, cx, log)
}

#[gpui::test]
fn tab_walks_a_modals_controls_and_wraps_inside_it(cx: &mut TestAppContext) {
    let (view, cx, log) = scene(cx);
    // Something behind the modal has the keyboard when it opens.
    let outside = view.read_with(cx, |scene, _| scene.outside.clone());
    cx.update(|window, cx| window.focus(&outside, cx));
    view.update(cx, |scene, cx| {
        scene.open = true;
        cx.notify();
    });
    cx.run_until_parked();
    // Tests have no frame loop: deliver the frame after the one that drew the modal.
    cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();
    let inside = cx.update(|window, _| !outside.is_focused(window));
    assert!(inside, "the modal took the keyboard as it opened");
    // The modal took the keyboard: Tab goes to its first control.
    press(cx, "tab enter");
    press(cx, "tab space");
    press(cx, "tab enter");
    // Past the last control, Tab wraps to the first, never to what is behind.
    press(cx, "tab enter");
    // Shift+Tab walks back, wrapping to the last.
    press(cx, "shift-tab enter");
    assert_eq!(
        log.borrow().as_slice(),
        ["first", "check", "last", "first", "last"]
    );

    // Closing hands the keyboard back to what had it before.
    view.update(cx, |scene, cx| {
        scene.open = false;
        cx.notify();
    });
    // The frame without the modal is drawn on the next update; the restore follows it.
    cx.run_until_parked();
    cx.update(|_, _| {});
    cx.run_until_parked();
    let focused = cx.update(|window, _| outside.is_focused(window));
    assert!(focused, "the focus went back behind the closed modal");
}

#[gpui::test]
fn a_pointer_press_leaves_the_focus_where_it_was(cx: &mut TestAppContext) {
    let (view, cx, log) = scene(cx);
    let outside = view.read_with(cx, |scene, _| scene.outside.clone());
    cx.update(|window, cx| window.focus(&outside, cx));
    cx.run_until_parked();
    // A button pressed with the pointer runs its action without taking the focus.
    cx.simulate_click(
        gpui::point(gpui::px(215.), gpui::px(210.)),
        gpui::Modifiers::default(),
    );
    assert_eq!(log.borrow().as_slice(), ["behind"]);
    let focused = cx.update(|window, _| outside.is_focused(window));
    assert!(focused);
    // Enter does not press it either: it never had the keyboard.
    press(cx, "enter");
    assert_eq!(log.borrow().as_slice(), ["behind"]);
}

/// A view whose controls are not always drawn, with the places of the keyboard kept by it.
struct Kept {
    stops: KeptStops,
    shown: bool,
    enabled: bool,
    log: Log,
    whole: FocusHandle,
}

impl Render for Kept {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.stops.start_frame();
        let mut root =
            muxus_ui::widgets::focus::tab_order(div().size_full().flex().track_focus(&self.whole));
        if self.shown {
            let log = &self.log;
            root = root
                .child(
                    IconButton::new("kept-button", "Refresh")
                        .focus_handle(&self.stops.stop("kept-button", self.enabled, cx))
                        .disabled(!self.enabled)
                        .on_click(pressed(log, "button")),
                )
                .child(
                    Checkbox::new("kept-check", false)
                        .focus_handle(&self.stops.stop("kept-check", true, cx))
                        .on_click(pressed(log, "check")),
                )
                .child(
                    TableSortLabel::new("kept-sort", "Name", None)
                        .focus_handle(&self.stops.stop("kept-sort", true, cx))
                        .on_click(pressed(log, "sort")),
                )
                // One that keeps its place by itself, from frame to frame only.
                .child(IconButton::new("plain-button", "Home").on_click(pressed(log, "plain")));
        }
        root
    }
}

/// `lastFocused` of the client's `tab-focus.ts`: a page keeps a button while its tab is
/// hidden, so the keyboard can be given back to it. A control here is a new place for the
/// keyboard once it was not drawn for a frame, unless its owner keeps the place
/// (`KeptStops`): then Tab reaches it as before, it is the same place when it is drawn
/// again, Enter presses it there, and the owner can tell whether it was drawn and can be
/// pressed.
#[gpui::test]
fn a_control_whose_place_is_kept_is_the_same_place_when_it_is_drawn_again(cx: &mut TestAppContext) {
    cx.update(|cx| muxus_ui::init(Mode::Light, cx));
    let log: Log = Rc::default();
    let scene_log = log.clone();
    let (view, cx) = cx.add_window_view(move |_, cx| Kept {
        stops: KeptStops::default(),
        shown: true,
        enabled: true,
        log: scene_log,
        whole: cx.focus_handle(),
    });
    cx.run_until_parked();
    let whole = view.read_with(cx, |kept, _| kept.whole.clone());
    cx.update(|window, cx| window.focus(&whole, cx));
    let stop = |id: &'static str, cx: &mut VisualTestContext| {
        view.update(cx, |kept, cx| kept.stops.stop(id, true, cx))
    };
    let set = |shown: bool, enabled: bool, cx: &mut VisualTestContext| {
        view.update(cx, |kept, cx| {
            (kept.shown, kept.enabled) = (shown, enabled);
            cx.notify();
        });
        cx.run_until_parked();
    };
    let drawn = |focus: &FocusHandle, cx: &mut VisualTestContext| {
        view.read_with(cx, |kept, _| kept.stops.drawn(focus))
    };
    let (button, check, sort) = (
        stop("kept-button", cx),
        stop("kept-check", cx),
        stop("kept-sort", cx),
    );
    set(true, true, cx);

    // Tab walks them in their order, as it walks controls that keep their own place.
    press(cx, "tab");
    assert!(cx.update(|window, _| button.is_focused(window)));
    press(cx, "enter tab");
    assert!(cx.update(|window, _| check.is_focused(window)));
    press(cx, "space tab");
    assert!(cx.update(|window, _| sort.is_focused(window)));
    press(cx, "enter tab enter");
    assert_eq!(
        log.borrow().as_slice(),
        ["button", "check", "sort", "plain"]
    );
    log.borrow_mut().clear();

    // Not drawn for a while, each is the same place when it is drawn again.
    for (focus, key, name) in [
        (&button, "enter", "button"),
        (&check, "space", "check"),
        (&sort, "enter", "sort"),
    ] {
        cx.update(|window, cx| window.focus(focus, cx));
        cx.run_until_parked();
        assert!(drawn(focus, cx));
        set(false, true, cx);
        assert!(!drawn(focus, cx), "{name} is not drawn");
        press(cx, key);
        assert!(log.borrow().is_empty(), "nothing is there to press");
        set(true, true, cx);
        assert!(drawn(focus, cx));
        assert!(cx.update(|window, _| focus.is_focused(window)));
        press(cx, key);
        assert_eq!(log.borrow().as_slice(), [name]);
        log.borrow_mut().clear();
    }

    // A control that cannot be pressed is no place for the keyboard, and a place that is
    // none of the owner's is not drawn by it.
    set(true, false, cx);
    assert!(!drawn(&button, cx) && drawn(&check, cx));
    let other = cx.update(|_, cx| cx.focus_handle());
    assert!(!drawn(&other, cx));
}
