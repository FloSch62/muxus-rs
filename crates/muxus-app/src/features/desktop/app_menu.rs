//! The macOS menu bar (`buildMenu` in `electron/src/main.ts`).
//!
//! The app menu holds the stock items, except that About opens Settings →
//! About. The native About panel can't carry a link back to the repository,
//! docs or issue tracker; the settings page links to GitHub, the docs,
//! release notes and the issue tracker.
//!
//! Edit, View and Window follow Electron's `editMenu`, `togglefullscreen`
//! and `windowMenu` roles. View has no reload or developer tools, which only
//! a web page has, and File stays out: its role is empty on macOS.
//!
//! Other platforms have no menu bar; [`install`] only sets it on macOS.

// The `Action` derive names its crate `gpui`.
use muxus_ui::gpui_kit as gpui;

use gpui::{App, KeyBinding, Keystroke, Menu, MenuItem, OsAction, SystemMenuType, actions};
use muxus_ui::TERMINAL_KEY_CONTEXT;

use crate::features::settings::{SettingsSection, SettingsTarget, show_settings_window};

actions!(
    muxus_app_menu,
    [
        /// "About Muxus": Settings → About.
        AboutMuxus,
        Hide,
        HideOthers,
        ShowAll,
        Quit,
        Undo,
        Redo,
        Cut,
        Copy,
        Paste,
        SelectAll,
        ToggleFullScreen,
        Minimize,
        Zoom,
        BringAllToFront
    ]
);

/// A key context no element sets. The Edit, View and Window shortcuts are
/// bound in it only so the menu shows them: the keys go to the focused
/// terminal or field first, as they went to the page in Electron.
const MENU_ONLY_CONTEXT: &str = "MuxusMenuOnly";

/// The application's name in the menu bar (`app.name`).
pub const APP_NAME: &str = "Muxus";

/// The app menu: About first, then Services and the hide and quit items of
/// Electron's `appMenu` role.
pub fn app_menu() -> Menu {
    Menu::new(APP_NAME).items([
        MenuItem::action(format!("About {APP_NAME}"), AboutMuxus),
        MenuItem::separator(),
        MenuItem::os_submenu("Services", SystemMenuType::Services),
        MenuItem::separator(),
        MenuItem::action(format!("Hide {APP_NAME}"), Hide),
        MenuItem::action("Hide Others", HideOthers),
        MenuItem::action("Show All", ShowAll),
        MenuItem::separator(),
        MenuItem::action(format!("Quit {APP_NAME}"), Quit),
    ])
}

/// Electron's `editMenu` role without its speech items. The OS actions also
/// give native panels (file dialogs) their copy and paste.
pub fn edit_menu() -> Menu {
    Menu::new("Edit").items([
        MenuItem::os_action("Undo", Undo, OsAction::Undo),
        MenuItem::os_action("Redo", Redo, OsAction::Redo),
        MenuItem::separator(),
        MenuItem::os_action("Cut", Cut, OsAction::Cut),
        MenuItem::os_action("Copy", Copy, OsAction::Copy),
        MenuItem::os_action("Paste", Paste, OsAction::Paste),
        MenuItem::os_action("Select All", SelectAll, OsAction::SelectAll),
    ])
}

/// Full screen only; Electron's View menu also reloads the page and opens
/// the developer tools.
pub fn view_menu() -> Menu {
    Menu::new("View").items([MenuItem::action("Toggle Full Screen", ToggleFullScreen)])
}

/// Electron's `windowMenu` role. The name "Window" makes it the system's
/// window menu, which lists the open windows.
pub fn window_menu() -> Menu {
    Menu::new("Window").items([
        MenuItem::action("Minimize", Minimize),
        MenuItem::action("Zoom", Zoom),
        MenuItem::separator(),
        MenuItem::action("Bring All to Front", BringAllToFront),
    ])
}

/// The menu bar, left to right.
pub fn menu_bar() -> Vec<Menu> {
    vec![app_menu(), edit_menu(), view_menu(), window_menu()]
}

/// The labels of a menu's items, separators as `None` (tests).
pub fn app_menu_labels(menu: &Menu) -> Vec<Option<String>> {
    menu.items
        .iter()
        .map(|item| match item {
            MenuItem::Action { name, .. } => Some(name.to_string()),
            MenuItem::SystemMenu(menu) => Some(menu.name.to_string()),
            MenuItem::Submenu(menu) => Some(menu.name.to_string()),
            MenuItem::Separator => None,
        })
        .collect()
}

/// Replay `keystroke` in the active window. Deferred: the menu dispatches
/// its action while that window is being updated.
fn replay_in_active_window(keystroke: &'static str, cx: &mut App) {
    let Some(window) = cx.active_window() else {
        return;
    };
    let Ok(keystroke) = Keystroke::parse(keystroke) else {
        return;
    };
    cx.defer(move |cx| {
        let _ = window.update(cx, |_, window, cx| window.dispatch_keystroke(keystroke, cx));
    });
}

/// Run `f` on the active window, deferred as in [`replay_in_active_window`].
fn with_active_window(cx: &mut App, f: impl FnOnce(&mut gpui::Window) + 'static) {
    let Some(window) = cx.active_window() else {
        return;
    };
    cx.defer(move |cx| {
        let _ = window.update(cx, |_, window, _| f(window));
    });
}

/// Handle the menus' actions and, on macOS, set the menu bar with the roles'
/// accelerators (⌘H, ⌥⌘H, ⌘Q, ⌃⌘F, ⌘M).
pub fn install(cx: &mut App) {
    cx.on_action(|_: &AboutMuxus, cx| {
        show_settings_window(Some(SettingsTarget::section(SettingsSection::About)), cx);
    });
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.on_action(|_: &Undo, cx| replay_in_active_window("cmd-z", cx));
    cx.on_action(|_: &Redo, cx| replay_in_active_window("cmd-shift-z", cx));
    cx.on_action(|_: &Cut, cx| replay_in_active_window("cmd-x", cx));
    cx.on_action(|_: &Copy, cx| replay_in_active_window("cmd-c", cx));
    cx.on_action(|_: &Paste, cx| replay_in_active_window("cmd-v", cx));
    cx.on_action(|_: &SelectAll, cx| replay_in_active_window("cmd-a", cx));
    cx.on_action(|_: &ToggleFullScreen, cx| {
        with_active_window(cx, |window| window.toggle_fullscreen());
    });
    cx.on_action(|_: &Minimize, cx| with_active_window(cx, |window| window.minimize_window()));
    cx.on_action(|_: &Zoom, cx| with_active_window(cx, |window| window.zoom_window()));
    cx.on_action(|_: &BringAllToFront, cx| bring_all_to_front(cx));
    if cfg!(target_os = "macos") {
        cx.bind_keys([
            KeyBinding::new("cmd-h", Hide, None),
            KeyBinding::new("alt-cmd-h", HideOthers, None),
            KeyBinding::new("cmd-q", Quit, None),
        ]);
        // Shown in the menu; the key itself reaches the menu only when the
        // focused terminal or field leaves it alone.
        let shown = Some(MENU_ONLY_CONTEXT);
        cx.bind_keys([
            KeyBinding::new("cmd-z", Undo, shown),
            KeyBinding::new("cmd-shift-z", Redo, shown),
            KeyBinding::new("cmd-x", Cut, shown),
            KeyBinding::new("cmd-c", Copy, shown),
            KeyBinding::new("cmd-v", Paste, shown),
            KeyBinding::new("cmd-a", SelectAll, shown),
            KeyBinding::new("ctrl-cmd-f", ToggleFullScreen, shown),
            KeyBinding::new("cmd-m", Minimize, shown),
        ]);
        // Electron's Edit roles copied and pasted in the terminal through the page; here the
        // terminal takes the keys the menu shows. Select All needs nothing: the terminal's own
        // keyboard handling selects on ⌘A.
        let terminal = Some(TERMINAL_KEY_CONTEXT);
        cx.bind_keys([
            KeyBinding::new("cmd-c", muxus_term_view::Copy, terminal),
            KeyBinding::new("cmd-v", muxus_term_view::Paste, terminal),
        ]);
        cx.set_menus(menu_bar());
    }
}

/// Every main and settings window forward, the active one last so it keeps
/// the focus.
fn bring_all_to_front(cx: &mut App) {
    let active = cx.active_window();
    let windows = cx.windows();
    cx.defer(move |cx| {
        for window in windows.iter().filter(|window| Some(**window) != active) {
            let _ = window.update(cx, |_, window, _| window.activate_window());
        }
        if let Some(active) = active {
            let _ = active.update(cx, |_, window, _| window.activate_window());
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn about_leads_the_stock_app_menu() {
        let menu = app_menu();
        assert_eq!(menu.name.as_ref(), "Muxus");
        assert_eq!(
            app_menu_labels(&menu),
            [
                Some("About Muxus".into()),
                None,
                Some("Services".into()),
                None,
                Some("Hide Muxus".into()),
                Some("Hide Others".into()),
                Some("Show All".into()),
                None,
                Some("Quit Muxus".into()),
            ]
        );
        let MenuItem::Action { action, .. } = &menu.items[0] else {
            panic!("About is an action");
        };
        assert!(action.partial_eq(&AboutMuxus));
    }

    #[test]
    fn edit_view_and_window_follow_the_menu_roles() {
        let names: Vec<_> = menu_bar()
            .iter()
            .map(|menu| menu.name.to_string())
            .collect();
        assert_eq!(names, ["Muxus", "Edit", "View", "Window"]);
        assert_eq!(
            app_menu_labels(&edit_menu()),
            [
                Some("Undo".into()),
                Some("Redo".into()),
                None,
                Some("Cut".into()),
                Some("Copy".into()),
                Some("Paste".into()),
                Some("Select All".into()),
            ]
        );
        assert_eq!(
            app_menu_labels(&view_menu()),
            [Some("Toggle Full Screen".into())]
        );
        assert_eq!(
            app_menu_labels(&window_menu()),
            [
                Some("Minimize".into()),
                Some("Zoom".into()),
                None,
                Some("Bring All to Front".into()),
            ]
        );
        // Native panels (file dialogs) copy and paste through these.
        let os_actions = edit_menu()
            .items
            .iter()
            .filter(|item| {
                matches!(
                    item,
                    MenuItem::Action {
                        os_action: Some(_),
                        ..
                    }
                )
            })
            .count();
        assert_eq!(os_actions, 6);
    }
}
