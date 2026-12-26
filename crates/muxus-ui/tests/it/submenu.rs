//! A submenu from the keyboard (`NestedMenu.tsx`): Right opens the list off
//! its row and moves into it, the arrows walk that list alone, Escape and
//! Left close it and give the row the keyboard back, and Tab closes the whole
//! menu.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    Context, FocusHandle, InteractiveElement, IntoElement, KeyUpEvent, Keystroke, ParentElement,
    Render, Styled, TestAppContext, VisualTestContext, Window, div, point, px,
};
use muxus_ui::theme::{ActiveTheme, Mode};
use muxus_ui::widgets::menu::{paper, popup};
use muxus_ui::widgets::{MenuItem, Submenu};

type Log = Rc<RefCell<Vec<String>>>;

struct Scene {
    open: bool,
    log: Log,
    outside: FocusHandle,
}

impl Render for Scene {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let mut root = div().size_full().child(
            div()
                .id("outside-field")
                .track_focus(&self.outside)
                .w(px(40.))
                .h(px(20.)),
        );
        if self.open {
            let item = |name: &'static str| {
                let log = self.log.clone();
                MenuItem::new(name, name)
                    .on_click(move |_, _, _| log.borrow_mut().push(name.to_string()))
            };
            let menu = paper(&theme)
                .child(item("Open"))
                .child(
                    Submenu::new("move", "Move to")
                        .icon("ChevronRight")
                        .child(item("Left"))
                        .child(item("Right")),
                )
                .child(item("Close"));
            let log = self.log.clone();
            let this = cx.entity().downgrade();
            root = root.child(popup(
                point(px(100.), px(100.)),
                move |_, cx| {
                    log.borrow_mut().push("dismissed".into());
                    let _ = this.update(cx, |scene, cx| {
                        scene.open = false;
                        cx.notify();
                    });
                },
                menu,
            ));
        }
        root
    }
}

/// Tests have no frame loop: deliver the frame after the one that drew.
fn frame(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();
}

fn press(cx: &mut VisualTestContext, keys: &'static str) {
    for key in keys.split(' ') {
        cx.simulate_keystrokes(key);
        cx.simulate_event(KeyUpEvent {
            keystroke: Keystroke::parse(key).unwrap(),
        });
        // A list that opened takes the keyboard on the frame after it was drawn.
        frame(cx);
        frame(cx);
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
    let outside = view.read_with(cx, |scene, _| scene.outside.clone());
    cx.update(|window, cx| window.focus(&outside, cx));
    view.update(cx, |scene, cx| {
        scene.open = true;
        cx.notify();
    });
    frame(cx);
    (view, cx, log)
}

#[gpui::test]
fn right_opens_a_submenu_and_the_arrows_walk_its_list_alone(cx: &mut TestAppContext) {
    let (_view, cx, log) = scene(cx);
    // From "Open" down to the row of the submenu; Right opens its list and
    // moves to "Left"; down to "Right", and down again wraps within the list.
    press(cx, "down right down down enter");
    assert_eq!(log.borrow().as_slice(), ["Left"]);
    press(cx, "down enter");
    assert_eq!(log.borrow().as_slice(), ["Left", "Right"]);
}

#[gpui::test]
fn escape_and_left_close_the_list_and_the_row_has_the_keyboard_again(cx: &mut TestAppContext) {
    let (_view, cx, log) = scene(cx);
    press(cx, "down right escape");
    // Only the list closed: the menu is still open, on the submenu's row.
    assert!(log.borrow().is_empty());
    press(cx, "down enter");
    assert_eq!(log.borrow().as_slice(), ["Close"]);
    // Left closes the list too; Enter on the row opens it again.
    press(cx, "up right left enter enter");
    assert_eq!(log.borrow().as_slice(), ["Close", "Left"]);
    // With the list closed, Escape is the menu's.
    press(cx, "left escape");
    assert_eq!(log.borrow().as_slice(), ["Close", "Left", "dismissed"]);
}

#[gpui::test]
fn tab_closes_the_whole_menu_from_a_submenu(cx: &mut TestAppContext) {
    let (view, cx, log) = scene(cx);
    let outside = view.read_with(cx, |scene, _| scene.outside.clone());
    press(cx, "down right tab");
    assert_eq!(log.borrow().as_slice(), ["dismissed"]);
    frame(cx);
    cx.update(|_, _| {});
    cx.run_until_parked();
    assert!(cx.update(|window, _| outside.is_focused(window)));
}

#[gpui::test]
fn another_key_on_the_row_closes_its_list_and_moves_on(cx: &mut TestAppContext) {
    let (_view, cx, log) = scene(cx);
    // Right, then Left: the list is closed and the row has the keyboard. Enter
    // opens the list again and moves into it; Left goes back; Down leaves the
    // row for "Close".
    press(cx, "down right left down enter");
    assert_eq!(log.borrow().as_slice(), ["Close"]);
}
