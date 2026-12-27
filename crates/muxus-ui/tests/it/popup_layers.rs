//! How popups stack over dialogs and what a press outside them does.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    Context, InteractiveElement, IntoElement, Modifiers, MouseButton, ParentElement, Render,
    Styled, TestAppContext, Window, div, point, px,
};
use muxus_ui::widgets::layer::DIALOG_LAYER;
use muxus_ui::widgets::menu::{MENU_LAYER, fade_left, popup};

/// GPUI paints deferred elements by priority but hit-tests a nested one above its parent:
/// a menu of lower priority than the dialog it opens from was drawn under the dialog yet
/// still took the next click.
const _: () = assert!(MENU_LAYER > DIALOG_LAYER);

struct Scene {
    non_modal: bool,
    clicked: Rc<Cell<bool>>,
    dismissed: Rc<Cell<bool>>,
}

impl Render for Scene {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let clicked = self.clicked.clone();
        let dismissed = self.dismissed.clone();
        let menu = popup(
            point(px(10.), px(10.)),
            move |_, _| dismissed.set(true),
            div().w(px(100.)).h(px(40.)),
        );
        let menu = if self.non_modal {
            menu.non_modal()
        } else {
            menu
        };
        div()
            .size_full()
            .child(
                div()
                    .id("target")
                    .absolute()
                    .left(px(300.))
                    .top(px(300.))
                    .w(px(80.))
                    .h(px(30.))
                    .on_mouse_down(MouseButton::Left, move |_, _, _| clicked.set(true)),
            )
            .child(menu)
    }
}

fn press_outside(non_modal: bool, cx: &mut TestAppContext) -> (bool, bool) {
    let clicked = Rc::new(Cell::new(false));
    let dismissed = Rc::new(Cell::new(false));
    let (_, cx) = cx.add_window_view(|_, _| Scene {
        non_modal,
        clicked: clicked.clone(),
        dismissed: dismissed.clone(),
    });
    cx.run_until_parked();
    cx.simulate_click(point(px(320.), px(310.)), Modifiers::default());
    (clicked.get(), dismissed.get())
}

/// A menu (MUI `Menu`) is modal: the press outside only dismisses it.
#[gpui::test]
fn a_press_outside_a_menu_only_dismisses_it(cx: &mut TestAppContext) {
    assert_eq!(press_outside(false, cx), (false, true));
}

/// An autocomplete's listbox (MUI `Popper`) is not: the press dismisses it and lands, so
/// the field the user clicks next takes the focus (the first click used to be lost).
#[gpui::test]
fn a_press_outside_a_listbox_dismisses_it_and_lands(cx: &mut TestAppContext) {
    assert_eq!(press_outside(true, cx), (true, true));
}

/// `Fade` on its way out: all of the menu shows as it closes, half of it half-way through,
/// and nothing is left when the time is up.
#[test]
fn a_menu_on_its_way_out_fades_over_its_whole_time() {
    let lasts = Duration::from_millis(120);
    let left = |ms: u64| fade_left(Duration::from_millis(ms), lasts);
    assert_eq!(left(0), Some(1.));
    let half = left(60).expect("half-way through");
    assert!((half - 0.5).abs() < 0.3, "{half}");
    let (early, late) = (left(20).unwrap(), left(100).unwrap());
    assert!(
        early > half && half > late && late > 0.,
        "{early} {half} {late}"
    );
    assert_eq!(left(120), None);
    assert_eq!(left(500), None);
}

struct Leaving {
    row: Rc<Cell<bool>>,
    under: Rc<Cell<bool>>,
    beside: Rc<Cell<bool>>,
    dismissed: Rc<Cell<bool>>,
}

impl Render for Leaving {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let press = |flag: &Rc<Cell<bool>>| {
            let flag = flag.clone();
            move |_: &gpui::MouseDownEvent, _: &mut Window, _: &mut gpui::App| flag.set(true)
        };
        let dismissed = self.dismissed.clone();
        // A row of 100 by 40 at (10, 10), as it was while the menu was open.
        let row = div()
            .id("row")
            .w(px(100.))
            .h(px(40.))
            .on_mouse_down(MouseButton::Left, press(&self.row));
        let menu = popup(
            point(px(10.), px(10.)),
            move |_, _| dismissed.set(true),
            row,
        )
        .leaving(0.5);
        let spot = |id: &'static str, left: f32, top: f32, flag: &Rc<Cell<bool>>| {
            div()
                .id(id)
                .absolute()
                .left(px(left))
                .top(px(top))
                .w(px(80.))
                .h(px(30.))
                .on_mouse_down(MouseButton::Left, press(flag))
        };
        div()
            .size_full()
            .child(spot("under", 20., 15., &self.under))
            .child(spot("beside", 300., 300., &self.beside))
            .child(menu)
    }
}

/// A menu that has closed still shows for as long as it fades, and is a picture only, over
/// the backdrop it had while it was open (MUI keeps both until the `Fade` is through;
/// measured in the client, where every point of the window answers with the backdrop for
/// those 120 ms): a press on one of its rows reaches neither the row nor what the menu
/// covers, a press beside it does not reach what it lands on, and there is nothing to
/// dismiss any more.
#[gpui::test]
fn a_menu_on_its_way_out_keeps_every_press_of_the_window(cx: &mut TestAppContext) {
    let flags: [Rc<Cell<bool>>; 4] = Default::default();
    let [row, under, beside, dismissed] = flags.clone();
    let (_, cx) = cx.add_window_view(|_, _| Leaving {
        row,
        under,
        beside,
        dismissed,
    });
    cx.run_until_parked();
    let state = |flags: &[Rc<Cell<bool>>; 4]| flags.clone().map(|flag| flag.get());

    cx.simulate_click(point(px(60.), px(30.)), Modifiers::default());
    assert_eq!(state(&flags), [false, false, false, false]);
    cx.simulate_click(point(px(320.), px(310.)), Modifiers::default());
    assert_eq!(state(&flags), [false, false, false, false]);
    // With the other button too, which would open a menu of what is under it.
    cx.simulate_mouse_down(
        point(px(320.), px(310.)),
        MouseButton::Right,
        Modifiers::default(),
    );
    assert_eq!(state(&flags), [false, false, false, false]);
}
