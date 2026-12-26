//! The desktop shell's part in the windows: which of them stay on top, and the question
//! about files with unsaved edits before the app quits (`electron/src/main.ts`,
//! `always-on-top.ts`, `unsaved-files.ts`). The models have their own tests beside them;
//! here they run over GPUI's windows.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gpui::{AnyWindowHandle, AppContext, Empty, TestAppContext};
use muxus_app::features::desktop::always_on_top::{self, MenuItemState};
use muxus_app::features::desktop::unsaved_files::{self, WindowQuestions};
use muxus_app::features::sftp::editor::registry::note_unsaved_files;

type Levels = Rc<RefCell<Vec<(u64, bool)>>>;

/// A system that can, or cannot, keep a window on top, and writes down what it was asked.
fn system(can: bool, refuses: bool, cx: &mut TestAppContext) -> Levels {
    let levels = Levels::default();
    let asked = levels.clone();
    cx.update(|cx| {
        always_on_top::init_with(
            can,
            Rc::new(move |window, on| {
                asked
                    .borrow_mut()
                    .push((window.window_handle().window_id().as_u64(), on));
                if refuses {
                    Err("the window manager said no".into())
                } else {
                    Ok(())
                }
            }),
            cx,
        );
        cx.on_window_closed(|cx, window| always_on_top::closed(window.as_u64(), cx))
            .detach();
    });
    levels
}

fn open(cx: &mut TestAppContext) -> (AnyWindowHandle, u64) {
    let window: AnyWindowHandle = cx.add_window(|_, _| Empty).into();
    (window, window.window_id().as_u64())
}

/// A window that holds tabs, in front.
fn open_app_window(cx: &mut TestAppContext) -> (AnyWindowHandle, u64) {
    let (window, id) = open(cx);
    window
        .update(cx, |_, window, cx| {
            always_on_top::watch(window, cx);
            always_on_top::used(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    (window, id)
}

fn on_top(window: AnyWindowHandle, cx: &mut TestAppContext) -> Option<bool> {
    window
        .update(cx, |_, window, cx| always_on_top::is_on_top(window, cx))
        .unwrap()
}

fn toggle(window: AnyWindowHandle, cx: &mut TestAppContext) -> Option<bool> {
    let now = window
        .update(cx, |_, window, cx| always_on_top::toggle(window, cx))
        .unwrap();
    cx.run_until_parked();
    now
}

fn taken(levels: &Levels) -> Vec<(u64, bool)> {
    let mut taken = std::mem::take(&mut *levels.borrow_mut());
    taken.sort();
    taken
}

#[gpui::test]
fn the_command_puts_its_window_on_top_and_the_windows_without_a_switch_follow(
    cx: &mut TestAppContext,
) {
    let levels = system(true, false, cx);
    let (first, first_id) = open_app_window(cx);
    let (settings, settings_id) = open(cx);
    cx.update(always_on_top::settle_now);
    cx.run_until_parked();
    assert_eq!(on_top(first, cx), Some(false));
    assert!(taken(&levels).is_empty());

    assert_eq!(toggle(first, cx), Some(true));
    let mut expected = vec![(first_id, true), (settings_id, true)];
    expected.sort();
    assert_eq!(taken(&levels), expected);
    assert_eq!(on_top(first, cx), Some(true));
    assert_eq!(on_top(settings, cx), Some(true));

    // A window opened from one that is on top starts there, or it would open behind it.
    let (second, second_id) = open_app_window(cx);
    assert_eq!(taken(&levels), [(second_id, true)]);
    assert_eq!(on_top(second, cx), Some(true));
    assert_eq!(
        cx.update(|cx| always_on_top::menu_item(cx)),
        Some(MenuItemState {
            enabled: true,
            checked: true
        })
    );

    // The settings window stays while any app window is on top.
    assert_eq!(toggle(first, cx), Some(false));
    assert_eq!(taken(&levels), [(first_id, false)]);
    assert_eq!(on_top(settings, cx), Some(true));

    // The menu item is about the window used last, and its click is the command.
    first
        .update(cx, |_, window, cx| always_on_top::used(window, cx))
        .unwrap();
    assert_eq!(
        cx.update(|cx| always_on_top::menu_item(cx)),
        Some(MenuItemState {
            enabled: true,
            checked: false
        })
    );
    cx.update(always_on_top::menu_click);
    cx.run_until_parked();
    assert_eq!(taken(&levels), [(first_id, true)]);
    assert_eq!(toggle(first, cx), Some(false));
    assert_eq!(taken(&levels), [(first_id, false)]);

    // The last window on top closes: the settings window is let go.
    second
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    assert_eq!(taken(&levels), [(settings_id, false)]);
    assert_eq!(on_top(settings, cx), Some(false));
}

#[gpui::test]
fn nothing_is_asked_of_a_system_that_keeps_no_window_on_top(cx: &mut TestAppContext) {
    let levels = system(false, false, cx);
    let (window, _) = open_app_window(cx);
    assert_eq!(on_top(window, cx), None);
    assert_eq!(toggle(window, cx), None);
    assert_eq!(cx.update(|cx| always_on_top::menu_item(cx)), None);
    assert!(taken(&levels).is_empty());
}

#[gpui::test]
fn a_window_the_system_would_not_raise_is_not_on_top_after_all(cx: &mut TestAppContext) {
    let levels = system(true, true, cx);
    let (window, id) = open_app_window(cx);
    assert_eq!(toggle(window, cx), Some(true));
    assert_eq!(taken(&levels), [(id, true)]);
    assert_eq!(on_top(window, cx), Some(false));
}

/// The windows' answers to the question, given by the test.
#[derive(Clone, Default)]
struct Asked {
    order: Rc<RefCell<Vec<u64>>>,
    focused: Rc<RefCell<Vec<u64>>>,
    answers: Rc<RefCell<HashMap<u64, async_channel::Sender<bool>>>>,
}

impl Asked {
    fn questions(&self, windows: Vec<u64>) -> WindowQuestions {
        let (asked, focused) = (self.clone(), self.focused.clone());
        WindowQuestions {
            app_windows: Rc::new(move |_| windows.clone()),
            focus: Rc::new(move |window, _| focused.borrow_mut().push(window)),
            ask: Rc::new(move |window, cx| {
                let (answer, answered) = async_channel::bounded(1);
                asked.answers.borrow_mut().insert(window, answer);
                asked.order.borrow_mut().push(window);
                cx.spawn(async move |_| answered.recv().await.unwrap_or(false))
            }),
        }
    }

    fn answer(&self, window: u64, leave: bool, cx: &mut TestAppContext) {
        let answer = self.answers.borrow_mut().remove(&window).unwrap();
        answer.send_blocking(leave).unwrap();
        cx.run_until_parked();
    }
}

#[gpui::test]
fn quitting_asks_the_windows_with_unsaved_files_and_the_first_to_stay_keeps_them_all(
    cx: &mut TestAppContext,
) {
    let (_, first) = open(cx);
    let (_, second) = open(cx);
    let (_, third) = open(cx);
    let asked = Asked::default();
    cx.update(|cx| {
        unsaved_files::set_window_questions(asked.questions(vec![first, second, third]), cx)
    });
    note_unsaved_files("first-tab", Some(first), true);
    note_unsaved_files("third-tab", Some(third), true);
    assert!(cx.update(|cx| unsaved_files::any_window_holds(cx)));

    cx.update(unsaved_files::quit);
    cx.run_until_parked();
    assert_eq!(*asked.order.borrow(), [first]);
    assert_eq!(*asked.focused.borrow(), [first]);
    // Asked to quit again: the question stays the one that is open.
    cx.update(unsaved_files::quit);
    cx.run_until_parked();
    assert_eq!(*asked.order.borrow(), [first]);
    assert_eq!(*asked.focused.borrow(), [first, first]);

    // The second window has nothing to lose, and is not asked.
    asked.answer(first, true, cx);
    assert_eq!(*asked.order.borrow(), [first, third]);
    asked.answer(third, false, cx);
    assert!(!cx.update(|cx| unsaved_files::quit_agreed(cx)));

    // Nothing closed, so the first one is asked anew.
    cx.update(unsaved_files::quit);
    cx.run_until_parked();
    assert_eq!(*asked.order.borrow(), [first, third, first]);
    asked.answer(first, true, cx);
    asked.answer(third, true, cx);
    assert!(cx.update(|cx| unsaved_files::quit_agreed(cx)));

    note_unsaved_files("first-tab", Some(first), false);
    note_unsaved_files("third-tab", Some(third), false);
}

#[gpui::test]
fn a_restart_goes_ahead_unasked_when_no_file_has_edits_and_waits_for_a_window_that_has(
    cx: &mut TestAppContext,
) {
    let (_, window) = open(cx);
    let asked = Asked::default();
    cx.update(|cx| unsaved_files::set_window_questions(asked.questions(vec![window]), cx));
    let leaving = |cx: &mut TestAppContext| {
        let answer = Rc::new(Cell::new(None));
        let told = answer.clone();
        cx.update(|cx| {
            let leave = unsaved_files::may_leave_all(cx);
            cx.spawn(async move |_| told.set(Some(leave.await)))
                .detach();
        });
        cx.run_until_parked();
        answer
    };
    assert_eq!(leaving(cx).get(), Some(true));
    assert!(asked.order.borrow().is_empty());

    note_unsaved_files("tab", Some(window), true);
    let answer = leaving(cx);
    assert_eq!(answer.get(), None);
    assert_eq!(*asked.order.borrow(), [window]);
    // The window closed with the question open: nothing may go on.
    cx.update(|cx| unsaved_files::forget(window, cx));
    cx.run_until_parked();
    assert_eq!(answer.get(), Some(false));
    note_unsaved_files("tab", Some(window), false);
}
