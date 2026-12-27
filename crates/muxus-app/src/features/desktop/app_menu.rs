//! The macOS app menu (`buildMenu` in `electron/src/main.ts`): the stock
//! items, except that About opens Settings → About. The native About panel
//! can't carry a link back to the repository, docs or issue tracker; the
//! settings page links to GitHub, the docs, release notes and the issue
//! tracker.
//!
//! Beside it the Window menu: the stock items and **Always on Top**, about the app window
//! used last (`AlwaysOnTop.menuItem`). Quit asks about files with unsaved edits first.
//!
//! Other platforms have no app menu; [`install`] only sets it on macOS.

// The `Action` derive names its crate `gpui`.
use muxus_ui::gpui_kit as gpui;

use gpui::{App, KeyBinding, Menu, MenuItem, SystemMenuType, actions};

use super::always_on_top::{self, MENU_ITEM_LABEL, MenuItemState};
use super::unsaved_files;
use crate::features::settings::{SettingsSection, SettingsTarget, open_settings_window};

actions!(
    muxus_app_menu,
    [
        /// "About Muxus": Settings → About.
        AboutMuxus,
        Hide,
        HideOthers,
        ShowAll,
        Quit,
        Minimize,
        Zoom,
        /// Keep the app window used last above other programs, or let it go.
        AlwaysOnTop,
        BringAllToFront
    ]
);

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

/// The Window menu: Electron's stock `windowMenu` and one item of Muxus's own, which is
/// about the app window used last.
pub fn window_menu(on_top: MenuItemState) -> Menu {
    Menu::new("Window").items([
        MenuItem::action("Minimize", Minimize),
        MenuItem::action("Zoom", Zoom),
        MenuItem::separator(),
        MenuItem::action(MENU_ITEM_LABEL, AlwaysOnTop)
            .checked(on_top.checked)
            .disabled(!on_top.enabled),
        MenuItem::separator(),
        MenuItem::action("Bring All to Front", BringAllToFront),
    ])
}

/// The menu bar as it is now.
pub fn menus(cx: &App) -> Vec<Menu> {
    vec![
        app_menu(),
        window_menu(always_on_top::menu_item(cx).unwrap_or_default()),
    ]
}

/// Set the menu bar anew: an item's state changed. Only macOS has one.
pub fn refresh(cx: &mut App) {
    if cfg!(target_os = "macos") {
        cx.set_menus(menus(cx));
    }
}

fn in_active_window(cx: &mut App, run: impl FnOnce(&mut gpui::Window)) {
    if let Some(window) = cx.active_window() {
        let _ = window.update(cx, |_, window, _| run(window));
    }
}

/// The labels of [`app_menu`]'s items, separators as `None` (tests).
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

/// Handle the menu's actions and, on macOS, set the menu with the roles'
/// accelerators (⌘H, ⌥⌘H, ⌘Q).
pub fn install(cx: &mut App) {
    cx.on_action(|_: &AboutMuxus, cx| {
        open_settings_window(Some(SettingsTarget::section(SettingsSection::About)), cx);
    });
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    // Asked while the backend still runs, which is what saves the files.
    cx.on_action(|_: &Quit, cx| unsaved_files::quit(cx));
    cx.on_action(|_: &Minimize, cx| in_active_window(cx, |window| window.minimize_window()));
    cx.on_action(|_: &Zoom, cx| in_active_window(cx, |window| window.zoom_window()));
    cx.on_action(|_: &AlwaysOnTop, cx| always_on_top::menu_click(cx));
    cx.on_action(|_: &BringAllToFront, cx| cx.activate(true));
    if cfg!(target_os = "macos") {
        cx.bind_keys([
            KeyBinding::new("cmd-h", Hide, None),
            KeyBinding::new("alt-cmd-h", HideOthers, None),
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("cmd-m", Minimize, None),
        ]);
        cx.set_menus(menus(cx));
    }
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

    /// `buildMenu`: the stock Window menu and one item, a checkbox about the app window
    /// used last.
    #[test]
    fn the_window_menu_has_always_on_top_between_the_stock_items() {
        let menu = window_menu(MenuItemState {
            enabled: true,
            checked: true,
        });
        assert_eq!(menu.name.as_ref(), "Window");
        assert_eq!(
            app_menu_labels(&menu),
            [
                Some("Minimize".into()),
                Some("Zoom".into()),
                None,
                Some("Always on Top".into()),
                None,
                Some("Bring All to Front".into()),
            ]
        );
        assert!(menu.items[3].is_checked());
        let without_a_window = window_menu(MenuItemState::default());
        let MenuItem::Action {
            checked, disabled, ..
        } = &without_a_window.items[3]
        else {
            panic!("Always on Top is an action");
        };
        assert!(!checked && *disabled);
    }
}
