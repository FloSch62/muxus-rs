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

/// The chords a page never sees whatever the app's commands are, as [`WebPageKey::signature`]
/// names them: the window's own, closing the tab, and the browser's keys. An engine that can
/// only be told beforehand which keys to hold back (a script in the page) is told these and
/// the chords of the app's commands; [`page_key_action`] then says what each one does.
pub fn browser_chords(mac: bool) -> Vec<&'static str> {
    if mac {
        vec![
            "M:KeyW",
            "C:Tab",
            "CS:Tab",
            "SM:BracketLeft",
            "SM:BracketRight",
            "M:BracketLeft",
            "M:BracketRight",
            ":F5",
            "S:F5",
            "M:KeyR",
            "SM:KeyR",
        ]
    } else {
        vec![
            "C:KeyW",
            "C:Tab",
            "CS:Tab",
            "A:ArrowLeft",
            "A:ArrowRight",
            "C:BracketLeft",
            "C:BracketRight",
            ":F5",
            "S:F5",
            "C:KeyR",
            "CS:KeyR",
        ]
    }
}

/// The `code` a browser gives a key, from the number Linux gives it (an evdev key code; an
/// X11 key code is eight more). Empty for a key that has none here.
pub fn dom_code(evdev: u16) -> &'static str {
    const ROWS: &[(u16, &[&str])] = &[
        (
            1,
            &[
                "Escape",
                "Digit1",
                "Digit2",
                "Digit3",
                "Digit4",
                "Digit5",
                "Digit6",
                "Digit7",
                "Digit8",
                "Digit9",
                "Digit0",
                "Minus",
                "Equal",
                "Backspace",
                "Tab",
                "KeyQ",
                "KeyW",
                "KeyE",
                "KeyR",
                "KeyT",
                "KeyY",
                "KeyU",
                "KeyI",
                "KeyO",
                "KeyP",
                "BracketLeft",
                "BracketRight",
                "Enter",
                "ControlLeft",
                "KeyA",
                "KeyS",
                "KeyD",
                "KeyF",
                "KeyG",
                "KeyH",
                "KeyJ",
                "KeyK",
                "KeyL",
                "Semicolon",
                "Quote",
                "Backquote",
                "ShiftLeft",
                "Backslash",
                "KeyZ",
                "KeyX",
                "KeyC",
                "KeyV",
                "KeyB",
                "KeyN",
                "KeyM",
                "Comma",
                "Period",
                "Slash",
                "ShiftRight",
                "NumpadMultiply",
                "AltLeft",
                "Space",
                "CapsLock",
                "F1",
                "F2",
                "F3",
                "F4",
                "F5",
                "F6",
                "F7",
                "F8",
                "F9",
                "F10",
                "NumLock",
                "ScrollLock",
                "Numpad7",
                "Numpad8",
                "Numpad9",
                "NumpadSubtract",
                "Numpad4",
                "Numpad5",
                "Numpad6",
                "NumpadAdd",
                "Numpad1",
                "Numpad2",
                "Numpad3",
                "Numpad0",
                "NumpadDecimal",
            ],
        ),
        (86, &["IntlBackslash", "F11", "F12"]),
        (
            96,
            &[
                "NumpadEnter",
                "ControlRight",
                "NumpadDivide",
                "PrintScreen",
                "AltRight",
            ],
        ),
        (
            102,
            &[
                "Home",
                "ArrowUp",
                "PageUp",
                "ArrowLeft",
                "ArrowRight",
                "End",
                "ArrowDown",
                "PageDown",
                "Insert",
                "Delete",
            ],
        ),
        (125, &["MetaLeft", "MetaRight", "ContextMenu"]),
    ];
    ROWS.iter()
        .find_map(|(first, names)| {
            evdev
                .checked_sub(*first)
                .and_then(|index| names.get(usize::from(index)))
        })
        .copied()
        .unwrap_or("")
}

/// The `key` a browser gives a key: the character it types, or its name. `name` is what X
/// calls the key (`Left`, `Page_Down`, `ISO_Left_Tab`).
pub fn dom_key(typed: Option<char>, name: &str) -> String {
    let named = match name {
        "Left" | "KP_Left" => "ArrowLeft",
        "Right" | "KP_Right" => "ArrowRight",
        "Up" | "KP_Up" => "ArrowUp",
        "Down" | "KP_Down" => "ArrowDown",
        "Page_Up" | "KP_Page_Up" => "PageUp",
        "Page_Down" | "KP_Page_Down" => "PageDown",
        "Return" | "KP_Enter" | "ISO_Enter" => "Enter",
        "Tab" | "ISO_Left_Tab" | "KP_Tab" => "Tab",
        "BackSpace" => "Backspace",
        "Escape" => "Escape",
        "Delete" | "KP_Delete" => "Delete",
        "Insert" | "KP_Insert" => "Insert",
        "Home" | "KP_Home" => "Home",
        "End" | "KP_End" => "End",
        "Control_L" | "Control_R" => "Control",
        "Shift_L" | "Shift_R" => "Shift",
        "Alt_L" | "Alt_R" => "Alt",
        "Super_L" | "Super_R" | "Meta_L" | "Meta_R" => "Meta",
        "ISO_Level3_Shift" => "AltGraph",
        "Caps_Lock" => "CapsLock",
        "Menu" => "ContextMenu",
        _ => "",
    };
    if !named.is_empty() {
        return named.to_owned();
    }
    match typed {
        Some(typed) if !typed.is_control() => typed.to_string(),
        // The function keys are called what the page calls them: F1 … F24.
        _ => name.to_owned(),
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
    fn names_the_keys_of_linux_as_a_browser_names_them() {
        // KEY_W is 17, KEY_LEFT 105, KEY_F5 63, KEY_PAGEDOWN 109, KEY_LEFTBRACE 26.
        assert_eq!(dom_code(17), "KeyW");
        assert_eq!(dom_code(105), "ArrowLeft");
        assert_eq!(dom_code(63), "F5");
        assert_eq!(dom_code(109), "PageDown");
        assert_eq!(dom_code(26), "BracketLeft");
        assert_eq!(dom_code(15), "Tab");
        assert_eq!(dom_code(88), "F12");
        assert_eq!(dom_code(111), "Delete");
        assert_eq!(dom_code(0), "");
        assert_eq!(dom_code(300), "");
        assert_eq!(dom_key(Some('w'), "w"), "w");
        assert_eq!(dom_key(Some('T'), "T"), "T");
        assert_eq!(dom_key(Some('['), "bracketleft"), "[");
        assert_eq!(dom_key(None, "Left"), "ArrowLeft");
        assert_eq!(dom_key(None, "Page_Down"), "PageDown");
        assert_eq!(dom_key(Some('\t'), "ISO_Left_Tab"), "Tab");
        assert_eq!(dom_key(Some('\r'), "Return"), "Enter");
        assert_eq!(dom_key(None, "F5"), "F5");
        // Ctrl+Shift+T as Linux reports it is the chord the app's keymap knows.
        let pressed = WebPageKey {
            key: dom_key(Some('T'), "T"),
            code: dom_code(20).into(),
            ctrl_key: true,
            shift_key: true,
            ..Default::default()
        };
        assert_eq!(pressed.signature(), "CS:KeyT");
        let pressed = WebPageKey {
            key: dom_key(None, "Page_Down"),
            code: dom_code(109).into(),
            ctrl_key: true,
            ..Default::default()
        };
        assert_eq!(pressed.signature(), "C:PageDown");
    }

    #[test]
    fn the_chords_held_back_for_the_browser_are_the_ones_it_acts_on() {
        let none = HashSet::new();
        for mac in [false, true] {
            for chord in browser_chords(mac) {
                let (modifiers, code) = chord.split_once(':').unwrap();
                let name = match code {
                    "BracketLeft" => "[".to_owned(),
                    "BracketRight" => "]".to_owned(),
                    code => code
                        .strip_prefix("Key")
                        .map(str::to_lowercase)
                        .unwrap_or_else(|| code.to_owned()),
                };
                let pressed = key(&name, code, modifiers);
                assert_eq!(pressed.signature(), chord);
                assert_ne!(
                    page_key_action(&pressed, &none, mac),
                    PageKeyAction::Page,
                    "{chord} (mac: {mac})"
                );
            }
        }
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
