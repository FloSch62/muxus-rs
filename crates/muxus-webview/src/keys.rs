//! The keys pressed inside a page that are not the page's (`before-input-event` in
//! `electron/src/web-pages.ts`, and `electron/src/window-keys.ts`): chords the window claims
//! before anything else, the chords of the app's own commands, closing the tab, and what a
//! browser does on its own keys.

use std::collections::HashSet;

use muxus_core::web_pages::WebPageKey;

/// A chord the app's window takes before the page sees it (`forwardWindowChord`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowChord {
    /// `muxus:close-tab`.
    CloseTab,
    /// `muxus:cycle-tab`, to the tab before with `back`.
    CycleTab { back: bool },
}

/// Chords the OS or the browser engine would claim before the page sees them, handed to the
/// app's window instead: it closes the tab or cycles the tabs.
///
/// Cmd+W is the macOS "close window" accelerator: the window closes the focused tab first.
/// Ctrl+W is left alone here, where the shell uses it to delete a word; inside a page it
/// closes the tab all the same ([`closes_tab`]).
pub fn window_chord(key: &WebPageKey, mac: bool) -> Option<WindowChord> {
    let name = key.key.to_lowercase();
    if mac && name == "w" && !key.alt_key && !key.shift_key && key.meta_key && !key.ctrl_key {
        return Some(WindowChord::CloseTab);
    }
    if key.ctrl_key && !key.meta_key && !key.alt_key && name == "tab" {
        return Some(WindowChord::CycleTab {
            back: key.shift_key,
        });
    }
    if mac
        && key.meta_key
        && key.shift_key
        && !key.ctrl_key
        && !key.alt_key
        && (key.code == "BracketLeft" || key.code == "BracketRight")
    {
        return Some(WindowChord::CycleTab {
            back: key.code == "BracketLeft",
        });
    }
    None
}

/// Ctrl+W in a page closes its tab, as it does in a browser. Left to the window it would be
/// the menu's Close, which takes every tab with it. On macOS Command+W already goes to the
/// tab (see [`window_chord`]).
pub fn closes_tab(key: &WebPageKey, mac: bool) -> bool {
    !mac && key.ctrl_key
        && !key.alt_key
        && !key.shift_key
        && !key.meta_key
        && key.key.to_lowercase() == "w"
}

/// What a browser does on its own keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserKey {
    Back,
    Forward,
    Reload,
    /// With Shift the page is fetched again in full, as a browser's hard reload.
    ReloadIgnoringCache,
}

/// Back, forward and reload on the keys a browser gives them (`browserKey`).
pub fn browser_key(key: &WebPageKey, mac: bool) -> Option<BrowserKey> {
    let modifier = if mac { key.meta_key } else { key.ctrl_key };
    // Option+arrow moves by word in a text field on macOS, so it is no history key there.
    let arrows = !mac && key.alt_key && !key.shift_key;
    if (arrows && key.key == "ArrowLeft") || (modifier && key.key == "[") {
        Some(BrowserKey::Back)
    } else if (arrows && key.key == "ArrowRight") || (modifier && key.key == "]") {
        Some(BrowserKey::Forward)
    } else if key.key == "F5" || (modifier && key.key.to_lowercase() == "r") {
        Some(if key.shift_key {
            BrowserKey::ReloadIgnoringCache
        } else {
            BrowserKey::Reload
        })
    } else {
        None
    }
}

/// What becomes of a key pressed while a page has the keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageKeyAction {
    /// The window's own chord: the page never sees it.
    Window(WindowChord),
    /// A chord of one of the app's commands: the window runs the command, as it would from a
    /// terminal, and the page never sees the key. The window answers a key it has no use for
    /// (no pane on that side) with the page's own meaning of it.
    Reserved,
    /// Ctrl+W: the page's tab closes.
    CloseTab,
    /// The browser's own key.
    Browser(BrowserKey),
    /// The page's.
    Page,
}

/// The order a key press inside a page is looked at in (`before-input-event` of a page's
/// view): the window's chords, the app's commands, closing the tab, then the browser's keys.
pub fn page_key_action(key: &WebPageKey, reserved: &HashSet<String>, mac: bool) -> PageKeyAction {
    if let Some(chord) = window_chord(key, mac) {
        return PageKeyAction::Window(chord);
    }
    if reserved.contains(&key.signature()) {
        return PageKeyAction::Reserved;
    }
    if closes_tab(key, mac) {
        return PageKeyAction::CloseTab;
    }
    match browser_key(key, mac) {
        Some(action) => PageKeyAction::Browser(action),
        None => PageKeyAction::Page,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(name: &str, code: &str, modifiers: &str) -> WebPageKey {
        WebPageKey {
            key: name.into(),
            code: code.into(),
            ctrl_key: modifiers.contains('C'),
            alt_key: modifiers.contains('A'),
            shift_key: modifiers.contains('S'),
            meta_key: modifiers.contains('M'),
            ..Default::default()
        }
    }

    #[test]
    fn ctrl_w_closes_the_tab_except_on_macos() {
        assert!(closes_tab(&key("w", "KeyW", "C"), false));
        assert!(closes_tab(&key("W", "KeyW", "C"), false));
        assert!(!closes_tab(&key("w", "KeyW", "CS"), false));
        assert!(!closes_tab(&key("w", "KeyW", "CA"), false));
        assert!(!closes_tab(&key("w", "KeyW", "C"), true));
        assert_eq!(
            window_chord(&key("w", "KeyW", "M"), true),
            Some(WindowChord::CloseTab)
        );
        assert_eq!(window_chord(&key("w", "KeyW", "M"), false), None);
    }

    #[test]
    fn ctrl_tab_cycles_the_tabs_from_inside_a_page() {
        assert_eq!(
            window_chord(&key("Tab", "Tab", "C"), false),
            Some(WindowChord::CycleTab { back: false })
        );
        assert_eq!(
            window_chord(&key("Tab", "Tab", "CS"), false),
            Some(WindowChord::CycleTab { back: true })
        );
        assert_eq!(window_chord(&key("Tab", "Tab", ""), false), None);
        assert_eq!(
            window_chord(&key("{", "BracketLeft", "MS"), true),
            Some(WindowChord::CycleTab { back: true })
        );
        assert_eq!(window_chord(&key("{", "BracketLeft", "MS"), false), None);
    }

    #[test]
    fn a_browser_goes_back_forward_and_reloads_on_its_keys() {
        assert_eq!(
            browser_key(&key("ArrowLeft", "ArrowLeft", "A"), false),
            Some(BrowserKey::Back)
        );
        assert_eq!(
            browser_key(&key("ArrowRight", "ArrowRight", "A"), false),
            Some(BrowserKey::Forward)
        );
        assert_eq!(
            browser_key(&key("[", "BracketLeft", "C"), false),
            Some(BrowserKey::Back)
        );
        assert_eq!(
            browser_key(&key("]", "BracketRight", "M"), true),
            Some(BrowserKey::Forward)
        );
        assert_eq!(
            browser_key(&key("F5", "F5", ""), false),
            Some(BrowserKey::Reload)
        );
        assert_eq!(
            browser_key(&key("r", "KeyR", "C"), false),
            Some(BrowserKey::Reload)
        );
        assert_eq!(
            browser_key(&key("R", "KeyR", "CS"), false),
            Some(BrowserKey::ReloadIgnoringCache)
        );
        assert_eq!(
            browser_key(&key("F5", "F5", "S"), false),
            Some(BrowserKey::ReloadIgnoringCache)
        );
        // Option+arrow moves by word on macOS, and Ctrl+R is not its reload.
        assert_eq!(browser_key(&key("ArrowLeft", "ArrowLeft", "A"), true), None);
        assert_eq!(browser_key(&key("r", "KeyR", "C"), true), None);
        assert_eq!(
            browser_key(&key("ArrowLeft", "ArrowLeft", "AS"), false),
            None
        );
        assert_eq!(browser_key(&key("a", "KeyA", ""), false), None);
    }

    #[test]
    fn the_apps_commands_come_before_the_page_and_the_browser() {
        let reserved: HashSet<String> = ["CS:KeyT", "A:ArrowLeft", "C:PageDown"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let action =
            |name, code, modifiers| page_key_action(&key(name, code, modifiers), &reserved, false);
        assert_eq!(action("T", "KeyT", "CS"), PageKeyAction::Reserved);
        // Alt+Left moves to the pane on that side first; the window hands it back if there is none.
        assert_eq!(
            action("ArrowLeft", "ArrowLeft", "A"),
            PageKeyAction::Reserved
        );
        assert_eq!(
            action("ArrowRight", "ArrowRight", "A"),
            PageKeyAction::Browser(BrowserKey::Forward)
        );
        assert_eq!(action("w", "KeyW", "C"), PageKeyAction::CloseTab);
        assert_eq!(
            action("Tab", "Tab", "C"),
            PageKeyAction::Window(WindowChord::CycleTab { back: false })
        );
        assert_eq!(action("c", "KeyC", "C"), PageKeyAction::Page);
        assert_eq!(action("a", "KeyA", ""), PageKeyAction::Page);
    }
}
