//! A window with a body, the place that takes the keys when what had them is no longer
//! drawn: a menu or a dialog that closes still gives the keys back to what had them before
//! it opened, and the body takes them only where they are with nobody after that.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    Context, FocusHandle, InteractiveElement, IntoElement, KeyUpEvent, Keystroke, Modifiers,
    ParentElement, Render, Styled, Subscription, TestAppContext, VisualTestContext, Window, div,
    point, px,
};
use muxus_ui::theme::{ActiveTheme, Mode};
use muxus_ui::widgets::dialog::modal;
use muxus_ui::widgets::focus::{keys_fall_back_to, tab_order};
use muxus_ui::widgets::menu::{paper, popup};
use muxus_ui::widgets::{Button, MenuItem};

type Log = Rc<RefCell<Vec<&'static str>>>;

#[derive(Clone, Copy, PartialEq)]
enum Menu {
    Closed,
    Open,
    /// Closed and fading out: the picture of it is still drawn.
    Leaving,
}

struct Page {
    /// The body of the window.
    body: FocusHandle,
    /// What has the keys when a layer opens, and whether it is drawn.
    thing: FocusHandle,
    thing_shown: bool,
    /// Something a choice may give the keys to.
    other: FocusHandle,
    menu: Menu,
    /// Whether a menu that closes fades out, as the menus of the window do.
    fades: bool,
    dialog: bool,
    log: Log,
    _body: Subscription,
}

impl Page {
    fn close_menu(&mut self, cx: &mut Context<Self>) {
        self.menu = if self.fades {
            Menu::Leaving
        } else {
            Menu::Closed
        };
        cx.notify();
    }
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let place = |id: &'static str, focus: &FocusHandle, left: f32| {
            div()
                .id(id)
                .track_focus(focus)
                .absolute()
                .left(px(left))
                .top(px(10.))
                .w(px(40.))
                .h(px(20.))
        };
        let mut root = tab_order(div().id("page"))
            .size_full()
            .child(div().id("body").track_focus(&self.body).size_0())
            .child(place("other", &self.other, 100.));
        if self.thing_shown {
            root = root.child(place("thing", &self.thing, 10.));
        }
        if self.menu != Menu::Closed {
            let this = cx.entity().downgrade();
            let choice = |name: &'static str, give_away: bool| {
                let (this, log) = (this.clone(), self.log.clone());
                MenuItem::new(name, name).on_click(move |_, window, cx| {
                    log.borrow_mut().push(name);
                    let _ = this.update(cx, |page, cx| {
                        if give_away {
                            window.focus(&page.other, cx);
                        }
                        page.close_menu(cx);
                    });
                })
            };
            let menu = paper(&theme)
                .child(choice("Plain", false))
                .child(choice("Elsewhere", true));
            let (this, log) = (this.clone(), self.log.clone());
            let mut layer = popup(
                point(px(200.), px(100.)),
                move |_, cx| {
                    log.borrow_mut().push("dismissed");
                    let _ = this.update(cx, |page, cx| page.close_menu(cx));
                },
                menu,
            );
            if self.menu == Menu::Leaving {
                layer = layer.leaving(0.5);
            }
            root = root.child(layer);
        }
        if self.dialog {
            let this = cx.entity().downgrade();
            root = root.child(modal(
                div().child(Button::new("close", "Close").on_click(move |_, _, cx| {
                    let _ = this.update(cx, |page, cx| {
                        page.dialog = false;
                        cx.notify();
                    });
                })),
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

/// A few frames, as a window draws them: the frame that no longer draws a layer, the turn
/// of the layer after it, and the frame after that.
fn frames(cx: &mut VisualTestContext) {
    for _ in 0..4 {
        cx.update(|window, cx| {
            window.refresh();
            window.simulate_next_frame(cx);
        });
        cx.run_until_parked();
    }
}

fn page(fades: bool, cx: &mut TestAppContext) -> (gpui::Entity<Page>, &mut VisualTestContext, Log) {
    cx.update(|cx| muxus_ui::init(Mode::Light, cx));
    let log: Log = Rc::default();
    let page_log = log.clone();
    let (view, cx) = cx.add_window_view(move |window, cx| {
        let body = cx.focus_handle();
        Page {
            _body: keys_fall_back_to(&body, window, cx),
            body,
            thing: cx.focus_handle(),
            thing_shown: true,
            other: cx.focus_handle(),
            menu: Menu::Closed,
            fades,
            dialog: false,
            log: page_log,
        }
    });
    cx.run_until_parked();
    let thing = view.read_with(cx, |page, _| page.thing.clone());
    cx.update(|window, cx| window.focus(&thing, cx));
    frames(cx);
    (view, cx, log)
}

/// Where the keys are: on the thing, on the body, on the other place, or somewhere else (in
/// a layer).
fn keys(view: &gpui::Entity<Page>, cx: &mut VisualTestContext) -> &'static str {
    let (thing, body, other) = view.read_with(cx, |page, _| {
        (page.thing.clone(), page.body.clone(), page.other.clone())
    });
    cx.update(|window, _| {
        if thing.is_focused(window) {
            "thing"
        } else if body.is_focused(window) {
            "body"
        } else if other.is_focused(window) {
            "other"
        } else {
            "layer"
        }
    })
}

fn open_menu(view: &gpui::Entity<Page>, cx: &mut VisualTestContext) {
    view.update(cx, |page, cx| {
        page.menu = Menu::Open;
        cx.notify();
    });
    frames(cx);
    assert_eq!(
        keys(view, cx),
        "layer",
        "the menu took the keys as it opened"
    );
}

/// The picture of a menu that fades out is taken away, as its owner does when the fade is
/// through.
fn end_fade(view: &gpui::Entity<Page>, cx: &mut VisualTestContext) {
    view.update(cx, |page, cx| {
        if page.menu == Menu::Leaving {
            page.menu = Menu::Closed;
            cx.notify();
        }
    });
    frames(cx);
}

/// MUI's `Menu` gives the focus back to what had it when it closes, however it closes. In
/// a window with a body the frame that no longer draws the menu is the one in which the
/// body takes the keys, and the menu, whose turn comes after that frame, found the keys
/// taken and left them there: no key reached what had them before the menu (the arrows of a
/// list of cards did nothing after Escape). Closed with Escape, by a choice and by a press
/// beside it, a menu gives the keys back; and where a choice gave them to something else,
/// they stay there.
fn a_menu_gives_the_keys_back(fades: bool, cx: &mut TestAppContext) {
    let (view, cx, log) = page(fades, cx);
    assert_eq!(keys(&view, cx), "thing");

    open_menu(&view, cx);
    press(cx, "escape");
    frames(cx);
    assert_eq!(keys(&view, cx), "thing", "after Escape");
    end_fade(&view, cx);
    assert_eq!(keys(&view, cx), "thing");

    open_menu(&view, cx);
    press(cx, "enter");
    frames(cx);
    assert_eq!(keys(&view, cx), "thing", "after a choice");
    end_fade(&view, cx);

    open_menu(&view, cx);
    cx.simulate_click(point(px(600.), px(400.)), Modifiers::default());
    frames(cx);
    assert_eq!(keys(&view, cx), "thing", "after a press beside the menu");
    end_fade(&view, cx);
    assert_eq!(log.borrow().as_slice(), ["dismissed", "Plain", "dismissed"]);

    // A choice that gives the keys to something else: they stay there.
    open_menu(&view, cx);
    press(cx, "down enter");
    frames(cx);
    assert_eq!(keys(&view, cx), "other");
    end_fade(&view, cx);
    assert_eq!(keys(&view, cx), "other");
}

#[gpui::test]
fn a_menu_that_closes_gives_the_keys_back_in_a_window_with_a_body(cx: &mut TestAppContext) {
    a_menu_gives_the_keys_back(false, cx);
}

#[gpui::test]
fn a_menu_that_fades_out_gives_the_keys_back_in_a_window_with_a_body(cx: &mut TestAppContext) {
    a_menu_gives_the_keys_back(true, cx);
}

/// MUI's `FocusTrap` of a dialog gives the focus back when the dialog closes: in a window
/// with a body too.
#[gpui::test]
fn a_dialog_that_closes_gives_the_keys_back_in_a_window_with_a_body(cx: &mut TestAppContext) {
    let (view, cx, _) = page(false, cx);
    view.update(cx, |page, cx| {
        page.dialog = true;
        cx.notify();
    });
    frames(cx);
    assert_eq!(
        keys(&view, cx),
        "layer",
        "the dialog took the keys as it opened"
    );
    // Its one button closes it.
    press(cx, "tab enter");
    frames(cx);
    assert!(!view.read_with(cx, |page, _| page.dialog));
    assert_eq!(keys(&view, cx), "thing");
}

/// What the body is for: what had the keys is no longer drawn, and the body has them, so
/// the window goes on hearing its keys. Also where a menu was open meanwhile: the menu
/// gives the keys back to what is gone, and they fall to the body in the next frame.
#[gpui::test]
fn the_body_takes_the_keys_of_what_is_no_longer_drawn(cx: &mut TestAppContext) {
    let (view, cx, _) = page(true, cx);
    let hide = |view: &gpui::Entity<Page>, cx: &mut VisualTestContext| {
        view.update(cx, |page, cx| {
            page.thing_shown = false;
            cx.notify();
        });
        frames(cx);
    };
    hide(&view, cx);
    assert_eq!(keys(&view, cx), "body");

    // Drawn again, with the keys, and gone while a menu opened from it is open.
    view.update(cx, |page, cx| {
        page.thing_shown = true;
        cx.notify();
    });
    let thing = view.read_with(cx, |page, _| page.thing.clone());
    cx.update(|window, cx| window.focus(&thing, cx));
    frames(cx);
    assert_eq!(keys(&view, cx), "thing");
    open_menu(&view, cx);
    hide(&view, cx);
    assert_eq!(
        keys(&view, cx),
        "layer",
        "the menu has them while it is open"
    );
    press(cx, "escape");
    frames(cx);
    end_fade(&view, cx);
    assert_eq!(keys(&view, cx), "body");
}
