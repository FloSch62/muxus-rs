//! Keeping a window above those of other programs (`electron/src/always-on-top.ts`; the
//! command `app.always-on-top` of `client/src/keymap/commands.ts` runs [`toggle`]).
//!
//! An app window (one that holds tabs) is put on top by itself and stays there until it
//! closes. The windows without a switch of their own, the settings window and what else
//! opens beside the app windows, are on top while any app window is, or they would open
//! behind it. GPUI has no call for a window's level; `muxus_os::window_level` asks the
//! window's system. Wayland has no request for it, so there the command is not offered
//! ([`can_stay_on_top`]) and the desktop's own window menu does it.
//!
//! # Wiring
//!
//! - [`watch`] for every app window once it is open (it starts on top when the one used
//!   last is), [`used`] when one gets the focus, [`closed`] when one is gone.
//! - [`toggle`] for the command, [`is_on_top`] for what the launcher says about it.
//! - [`menu_item`] is the state of the macOS Window menu's item, [`menu_click`] its click.

use std::collections::BTreeSet;
use std::rc::Rc;

use muxus_os::window_level;
use muxus_ui::gpui_kit::{AnyWindowHandle, App, BorrowAppContext, Global, Window};

use super::main_log::{MainLogLevel, main_log};

/// A window, by the number GPUI gives it (`WindowId::as_u64`).
pub type WindowKey = u64;

/// What the model needs of the windows (`AlwaysOnTopWindows` and Electron's own list).
pub trait OnTopWindows {
    /// The windows that hold tabs; each is put on top by itself.
    fn app_windows(&self) -> Vec<WindowKey>;
    /// Every open window, the ones without a switch of their own included.
    fn all_windows(&self) -> Vec<WindowKey>;
    /// The app window used last, which the menu item is about.
    fn current(&self) -> Option<WindowKey>;
    fn is_on_top(&self, window: WindowKey) -> bool;
    fn set_on_top(&mut self, window: WindowKey, on: bool);
}

/// The Window menu's item (`Always on Top`, a checkbox): about the app window used last.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MenuItemState {
    pub enabled: bool,
    pub checked: bool,
}

/// The label of the Window menu's item.
pub const MENU_ITEM_LABEL: &str = "Always on Top";

/// What the command says once the window stays on top, and once it no longer does.
pub fn toggled_message(on: bool) -> &'static str {
    if on {
        "This window now stays on top."
    } else {
        "This window no longer stays on top."
    }
}

/// `muxus:always-on-top`: what a window hears about itself. `None` where the system does
/// not let a program keep its window on top.
pub fn answer(can: bool, windows: &impl OnTopWindows, sender: WindowKey) -> Option<bool> {
    can.then(|| windows.is_on_top(sender))
}

/// `AlwaysOnTop.set`: put an app window on top or let it go; a window without a switch of
/// its own is left alone. The other windows and the menu follow.
pub fn set(
    can: bool,
    windows: &mut impl OnTopWindows,
    window: Option<WindowKey>,
    on: bool,
) -> Option<MenuItemState> {
    if let Some(window) = window
        && can
        && windows.app_windows().contains(&window)
    {
        windows.set_on_top(window, on);
    }
    settle(can, windows)
}

/// `AlwaysOnTop.forNewWindow`: a new app window starts on top when the one used last is,
/// or it would open behind it.
pub fn for_new_window(windows: &impl OnTopWindows) -> bool {
    windows
        .current()
        .is_some_and(|window| windows.is_on_top(window))
}

/// `AlwaysOnTop.settle`: bring the other windows and the menu in line with the app windows.
/// `None` where no window can stay on top, and the menu has no such item.
pub fn settle(can: bool, windows: &mut impl OnTopWindows) -> Option<MenuItemState> {
    if !can {
        return None;
    }
    let app_windows = windows.app_windows();
    let on = app_windows.iter().any(|window| windows.is_on_top(*window));
    for window in windows.all_windows() {
        if app_windows.contains(&window) || windows.is_on_top(window) == on {
            continue;
        }
        windows.set_on_top(window, on);
    }
    let current = windows.current();
    Some(MenuItemState {
        enabled: current.is_some(),
        checked: current.is_some_and(|window| windows.is_on_top(window)),
    })
}

/// The menu item's click: about the app window used last.
pub fn click(can: bool, windows: &mut impl OnTopWindows) -> Option<MenuItemState> {
    let window = windows.current();
    let on = window.is_some_and(|window| !windows.is_on_top(window));
    set(can, windows, window, on)
}

/// `canStayOnTop` for the display the windows of this process are shown through: true on
/// Windows and macOS, and on Linux under X11. The command table leaves the command out
/// where it is false, and so does the launcher.
pub fn can_stay_on_top() -> bool {
    crate::keymap::commands::can_stay_on_top()
}

/// How a window's level is changed: the system call, or a recording in tests.
pub type SetLevel = Rc<dyn Fn(&mut Window, bool) -> Result<(), String>>;

/// The windows that stay on top, for the whole app.
pub struct AlwaysOnTop {
    can: bool,
    /// The app windows, oldest first.
    app: Vec<AnyWindowHandle>,
    on_top: BTreeSet<WindowKey>,
    /// The app window used last.
    current: Option<WindowKey>,
    item: Option<MenuItemState>,
    set_level: SetLevel,
    /// Told when the menu item's state changed (the macOS menu is set anew).
    on_item_changed: Option<ItemChanged>,
}

/// What is told when the menu item's state changed.
type ItemChanged = Rc<dyn Fn(&mut App)>;

impl Global for AlwaysOnTop {}

impl AlwaysOnTop {
    fn new(can: bool, set_level: SetLevel) -> Self {
        Self {
            can,
            app: Vec::new(),
            on_top: BTreeSet::new(),
            current: None,
            item: None,
            set_level,
            on_item_changed: None,
        }
    }
}

/// The model's view of GPUI's windows; the levels it changes are applied afterwards.
struct Windows<'a> {
    state: &'a mut AlwaysOnTop,
    all: Vec<WindowKey>,
    changed: Vec<(WindowKey, bool)>,
}

impl OnTopWindows for Windows<'_> {
    fn app_windows(&self) -> Vec<WindowKey> {
        self.state.app.iter().map(|window| key(*window)).collect()
    }

    fn all_windows(&self) -> Vec<WindowKey> {
        self.all.clone()
    }

    fn current(&self) -> Option<WindowKey> {
        self.state.current
    }

    fn is_on_top(&self, window: WindowKey) -> bool {
        self.state.on_top.contains(&window)
    }

    fn set_on_top(&mut self, window: WindowKey, on: bool) {
        let changed = if on {
            self.state.on_top.insert(window)
        } else {
            self.state.on_top.remove(&window)
        };
        if changed {
            self.changed.push((window, on));
        }
    }
}

fn key(window: AnyWindowHandle) -> WindowKey {
    window.window_id().as_u64()
}

/// Start keeping track, with the system's own call. Asking twice keeps what is there.
pub fn init(cx: &mut App) {
    init_with(
        can_stay_on_top(),
        Rc::new(|window, on| {
            window_level::set_always_on_top(&*window, on).map_err(|error| error.to_string())
        }),
        cx,
    );
}

/// [`init`] for a system that can or cannot keep a window on top, with its way to do so.
pub fn init_with(can: bool, set_level: SetLevel, cx: &mut App) {
    if !cx.has_global::<AlwaysOnTop>() {
        cx.set_global(AlwaysOnTop::new(can, set_level));
    }
}

/// Hear when the menu item's state changed.
pub fn on_menu_item_changed(listener: impl Fn(&mut App) + 'static, cx: &mut App) {
    if cx.has_global::<AlwaysOnTop>() {
        cx.global_mut::<AlwaysOnTop>().on_item_changed = Some(Rc::new(listener));
    }
}

/// Run the model over the windows as they are now, then give the windows whose level it
/// changed that level. Their own code may be running, so that waits for the end of this turn.
fn with_windows<R>(
    cx: &mut App,
    run: impl FnOnce(bool, &mut Windows<'_>) -> (R, Option<MenuItemState>),
) -> Option<R> {
    if !cx.has_global::<AlwaysOnTop>() {
        return None;
    }
    let mut all: Vec<WindowKey> = cx.windows().into_iter().map(key).collect();
    let (result, changed, item_changed) = cx.update_global::<AlwaysOnTop, _>(|state, _| {
        // A window that is being opened is not among GPUI's yet.
        for window in &state.app {
            if !all.contains(&key(*window)) {
                all.push(key(*window));
            }
        }
        let can = state.can;
        let mut windows = Windows {
            state,
            all,
            changed: Vec::new(),
        };
        let (result, item) = run(can, &mut windows);
        let changed = std::mem::take(&mut windows.changed);
        let item_changed = state.item != item;
        state.item = item;
        (result, changed, item_changed)
    });
    if !changed.is_empty() {
        cx.defer(move |cx| apply(changed, cx));
    }
    if item_changed {
        let listener = cx.global::<AlwaysOnTop>().on_item_changed.clone();
        if let Some(listener) = listener {
            listener(cx);
        }
    }
    Some(result)
}

/// Give each window its level. One that would not take it is not on top after all.
fn apply(changed: Vec<(WindowKey, bool)>, cx: &mut App) {
    let set_level = cx.global::<AlwaysOnTop>().set_level.clone();
    let mut refused = Vec::new();
    for (window, on) in changed {
        let Some(handle) = cx.windows().into_iter().find(|open| key(*open) == window) else {
            // Closed meanwhile.
            continue;
        };
        let set_level = set_level.clone();
        match handle.update(cx, |_, window, _| set_level(window, on)) {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                main_log(
                    MainLogLevel::Warn,
                    "could not change whether a window stays on top",
                    Some(&error),
                );
                refused.push((window, on));
            }
            // The window closed meanwhile.
            Err(_) => {}
        }
    }
    if !refused.is_empty() {
        cx.update_global::<AlwaysOnTop, _>(|state, _| {
            for (window, on) in refused {
                if on {
                    state.on_top.remove(&window);
                } else {
                    state.on_top.insert(window);
                }
            }
        });
    }
    // What says whether the window is on top (the launcher's row) reads it anew.
    cx.refresh_windows();
}

/// An app window is open: it has a switch of its own from now on, and starts on top when
/// the app window used last is.
pub fn watch(window: &mut Window, cx: &mut App) {
    let handle = window.window_handle();
    with_windows(cx, |can, windows| {
        let start_on_top = can && for_new_window(windows);
        if !windows.state.app.contains(&handle) {
            windows.state.app.push(handle);
        }
        if start_on_top {
            windows.set_on_top(key(handle), true);
        }
        ((), settle(can, windows))
    });
}

/// An app window got the focus: the menu item is about it now.
pub fn used(window: &Window, cx: &mut App) {
    let handle = window.window_handle();
    with_windows(cx, |can, windows| {
        if windows.state.app.contains(&handle) {
            windows.state.current = Some(key(handle));
        }
        ((), settle(can, windows))
    });
}

/// A window is gone; the windows without a switch of their own follow those that are left.
pub fn closed(window: WindowKey, cx: &mut App) {
    with_windows(cx, |can, windows| {
        windows.state.app.retain(|open| key(*open) != window);
        windows.state.on_top.remove(&window);
        windows.all.retain(|open| *open != window);
        if windows.state.current == Some(window) {
            windows.state.current = None;
        }
        ((), settle(can, windows))
    });
}

/// Bring the other windows and the menu in line (a window without a switch of its own opened).
pub fn settle_now(cx: &mut App) {
    with_windows(cx, |can, windows| ((), settle(can, windows)));
}

/// Whether `window` stays on top; `None` where the system does not let a program keep its
/// window there (`isAlwaysOnTop` is absent then).
pub fn is_on_top(window: &Window, cx: &App) -> Option<bool> {
    let state = cx.try_global::<AlwaysOnTop>()?;
    state
        .can
        .then(|| state.on_top.contains(&key(window.window_handle())))
}

/// `setAlwaysOnTop`: keep an app window on top until it closes, or let it go.
pub fn set_on_top(window: &Window, on: bool, cx: &mut App) {
    let target = key(window.window_handle());
    with_windows(cx, |can, windows| ((), set(can, windows, Some(target), on)));
}

/// The command `app.always-on-top`: the other of the two. What the window is now, for the
/// words that say so ([`toggled_message`]); `None` where it cannot be done, and the command
/// did not run.
pub fn toggle(window: &Window, cx: &mut App) -> Option<bool> {
    let on = !is_on_top(window, cx)?;
    set_on_top(window, on, cx);
    Some(on)
}

/// The state of the Window menu's item; `None` where the menu has none.
pub fn menu_item(cx: &App) -> Option<MenuItemState> {
    cx.try_global::<AlwaysOnTop>().and_then(|state| state.item)
}

/// The menu item was clicked.
pub fn menu_click(cx: &mut App) {
    with_windows(cx, |can, windows| ((), click(can, windows)));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A window of the test: whether it is on top, and what its page heard.
    #[derive(Default)]
    struct FakeWindow {
        on_top: bool,
        heard: Vec<bool>,
    }

    #[derive(Default)]
    struct Fake {
        windows: Vec<FakeWindow>,
        app: Vec<WindowKey>,
        current: Option<WindowKey>,
    }

    impl Fake {
        /// `open('app')`, `open('other')`.
        fn open(&mut self, app: bool) -> WindowKey {
            self.windows.push(FakeWindow::default());
            let id = self.windows.len() as WindowKey - 1;
            if app {
                self.app.push(id);
                self.current = Some(id);
            }
            id
        }

        fn levels(&self) -> Vec<bool> {
            self.windows.iter().map(|window| window.on_top).collect()
        }
    }

    impl OnTopWindows for Fake {
        fn app_windows(&self) -> Vec<WindowKey> {
            self.app.clone()
        }
        fn all_windows(&self) -> Vec<WindowKey> {
            (0..self.windows.len() as WindowKey).collect()
        }
        fn current(&self) -> Option<WindowKey> {
            self.current
        }
        fn is_on_top(&self, window: WindowKey) -> bool {
            self.windows[window as usize].on_top
        }
        fn set_on_top(&mut self, window: WindowKey, on: bool) {
            let is_app = self.app.contains(&window);
            let window = &mut self.windows[window as usize];
            if window.on_top == on {
                return;
            }
            window.on_top = on;
            // Only an app window is followed, and its page told (`watch`).
            if is_app {
                window.heard.push(on);
            }
        }
    }

    // tests/unit/electron/always-on-top.test.ts

    #[test]
    fn tells_the_page_nothing_and_does_nothing_on_wayland() {
        let mut windows = Fake::default();
        let window = windows.open(true);
        assert_eq!(answer(false, &windows, window), None);
        assert_eq!(set(false, &mut windows, Some(window), true), None);
        assert!(!windows.windows[0].on_top);
    }

    #[test]
    fn a_window_that_stays_on_top_is_only_the_one_that_asked_and_its_page_hears_of_it() {
        let mut windows = Fake::default();
        let first = windows.open(true);
        let second = windows.open(true);
        assert_eq!(answer(true, &windows, first), Some(false));
        set(true, &mut windows, Some(first), true);
        assert_eq!(windows.levels(), [true, false]);
        assert_eq!(windows.windows[first as usize].heard, [true]);
        assert!(windows.windows[second as usize].heard.is_empty());
        assert_eq!(answer(true, &windows, first), Some(true));
    }

    #[test]
    fn ignores_windows_without_a_switch_of_their_own() {
        let mut windows = Fake::default();
        let app = windows.open(true);
        let settings = windows.open(false);
        // Anything but a yes or no cannot be said here: `on` is a bool.
        set(true, &mut windows, Some(settings), true);
        assert_eq!(windows.levels(), [false, false]);
        let _ = app;
    }

    #[test]
    fn takes_the_settings_window_along_until_no_app_window_is_on_top() {
        let mut windows = Fake::default();
        let settings = windows.open(false);
        let first = windows.open(true);
        let second = windows.open(true);
        set(true, &mut windows, Some(first), true);
        set(true, &mut windows, Some(second), true);
        assert!(windows.is_on_top(settings));
        set(true, &mut windows, Some(first), false);
        assert!(windows.is_on_top(settings));
        // The second one closed.
        windows.app = vec![first];
        settle(true, &mut windows);
        assert!(!windows.is_on_top(settings));
    }

    #[test]
    fn keeps_a_window_opened_later_from_opening_behind_it() {
        let mut windows = Fake::default();
        let app = windows.open(true);
        assert!(!for_new_window(&windows));
        set(true, &mut windows, Some(app), true);
        assert!(for_new_window(&windows));
        let popup = windows.open(false);
        settle(true, &mut windows);
        assert!(windows.is_on_top(popup));
    }

    #[test]
    fn the_menu_item_is_about_the_app_window_used_last() {
        let mut windows = Fake::default();
        let first = windows.open(true);
        let second = windows.open(true);
        let item = click(true, &mut windows);
        assert_eq!(windows.levels(), [false, true]);
        assert_eq!(
            item,
            Some(MenuItemState {
                enabled: true,
                checked: true
            })
        );
        windows.current = Some(first);
        assert!(!settle(true, &mut windows).unwrap().checked);
        windows.current = None;
        assert!(!settle(true, &mut windows).unwrap().enabled);
        click(true, &mut windows);
        assert!(windows.is_on_top(second));
    }

    // tests/unit/client/always-on-top.test.ts: what the command says.
    #[test]
    fn says_what_the_window_does_now() {
        assert_eq!(toggled_message(true), "This window now stays on top.");
        assert_eq!(
            toggled_message(false),
            "This window no longer stays on top."
        );
        assert_eq!(MENU_ITEM_LABEL, "Always on Top");
    }
}
