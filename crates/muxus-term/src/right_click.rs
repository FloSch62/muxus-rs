//! Right-click behaviour (port of `client/src/terminal/right-click.ts`).

use serde::{Deserialize, Serialize};

/// The right-click preference: the terminal-emulator convention (copy the selection when there is
/// one, otherwise paste), always paste, or a context menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RightClickAction {
    #[default]
    CopyPaste,
    Paste,
    Menu,
}

/// Keep the platform convention (word selection on macOS) only when it is useful to Muxus's
/// context menu; every other path must leave the selection alone.
pub fn right_click_selects_word(
    platform_default: bool,
    action: RightClickAction,
    has_selection: bool,
    program_owns_click: bool,
) -> bool {
    platform_default && action == RightClickAction::Menu && !has_selection && !program_owns_click
}

/// A right click and what the terminal is doing with the mouse.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RightClickContext {
    /// A program turned on mouse reporting (any tracking mode but none).
    pub mouse_tracking: bool,
    pub shift: bool,
    pub alt: bool,
    pub is_mac: bool,
    pub mac_option_click_forces_selection: bool,
}

/// A program that turned on mouse reporting (a full-screen TUI, tmux with mouse on, vim with
/// mouse=a) gets the right click from the terminal itself. Acting on it here as well would paste
/// twice or open two menus, so the click is the program's unless the modifier that makes the
/// terminal keep the click to itself is held: Shift, or on macOS Option when Option-click forces
/// selection.
pub fn right_click_owned_by_program(click: RightClickContext) -> bool {
    if !click.mouse_tracking {
        return false;
    }
    let forced = if click.is_mac {
        click.alt && click.mac_option_click_forces_selection
    } else {
        click.shift
    };
    !forced
}

/// What one right click does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RightClickIntent {
    Copy { selection: String },
    Paste,
    Menu { selection: String },
}

/// Resolve one right click from the selection that existed when it occurred.
pub fn terminal_right_click_intent(action: RightClickAction, selection: &str) -> RightClickIntent {
    match action {
        RightClickAction::Menu => RightClickIntent::Menu {
            selection: selection.into(),
        },
        RightClickAction::CopyPaste if !selection.is_empty() => RightClickIntent::Copy {
            selection: selection.into(),
        },
        _ => RightClickIntent::Paste,
    }
}

/// A program that reads the mouse and pastes on a right click reads the clipboard as text, so it
/// finds nothing in a copied picture. When the click would paste and the clipboard holds a
/// picture and no text, it is kept from the program and Muxus pastes the picture's path instead,
/// the way Shift with the right click does.
pub fn right_click_taken_from_program(
    program_owns_click: bool,
    intent: &RightClickIntent,
    clipboard_holds_only_image: bool,
) -> bool {
    program_owns_click && *intent == RightClickIntent::Paste && clipboard_holds_only_image
}

#[cfg(test)]
mod tests {
    use super::*;
    use RightClickAction::*;

    #[test]
    fn preserves_the_macos_word_selection_convention_only_for_an_empty_context_menu() {
        assert!(right_click_selects_word(true, Menu, false, false));
        assert!(!right_click_selects_word(true, Menu, true, false));
        assert!(!right_click_selects_word(true, CopyPaste, false, false));
        assert!(!right_click_selects_word(true, Paste, false, false));
    }

    #[test]
    fn keeps_word_selection_disabled_on_linux_and_windows() {
        assert!(!right_click_selects_word(false, Menu, false, false));
        assert!(!right_click_selects_word(false, Menu, true, false));
        assert!(!right_click_selects_word(false, CopyPaste, false, false));
        assert!(!right_click_selects_word(false, Paste, false, false));
    }

    #[test]
    fn copies_the_same_existing_selection_regardless_of_the_click_position() {
        let selection = "the original\nselection";
        assert_eq!(
            terminal_right_click_intent(CopyPaste, selection),
            RightClickIntent::Copy {
                selection: selection.into()
            }
        );
    }

    #[test]
    fn pastes_when_copy_paste_mode_starts_without_a_selection() {
        assert_eq!(
            terminal_right_click_intent(CopyPaste, ""),
            RightClickIntent::Paste
        );
    }

    #[test]
    fn always_pastes_in_paste_mode_even_when_text_is_selected() {
        assert_eq!(
            terminal_right_click_intent(Paste, "leave this selected"),
            RightClickIntent::Paste
        );
    }

    #[test]
    fn snapshots_the_selection_for_context_menu_copy() {
        assert_eq!(
            terminal_right_click_intent(Menu, "selected when opened"),
            RightClickIntent::Menu {
                selection: "selected when opened".into()
            }
        );
        assert_eq!(
            terminal_right_click_intent(Menu, ""),
            RightClickIntent::Menu {
                selection: String::new()
            }
        );
    }

    #[test]
    fn never_selects_a_word_for_a_click_the_program_owns() {
        assert!(!right_click_selects_word(true, Menu, false, true));
    }

    const CLICK: RightClickContext = RightClickContext {
        mouse_tracking: true,
        shift: false,
        alt: false,
        is_mac: false,
        mac_option_click_forces_selection: false,
    };

    #[test]
    fn leaves_the_click_to_muxus_when_no_program_asked_for_the_mouse() {
        assert!(!right_click_owned_by_program(RightClickContext {
            mouse_tracking: false,
            ..CLICK
        }));
    }

    #[test]
    fn gives_a_plain_right_click_to_the_program_in_every_tracking_mode() {
        assert!(right_click_owned_by_program(CLICK));
    }

    #[test]
    fn takes_the_click_back_with_shift_on_linux_and_windows() {
        assert!(!right_click_owned_by_program(RightClickContext {
            shift: true,
            ..CLICK
        }));
    }

    #[test]
    fn takes_it_back_on_macos_only_with_option_when_option_click_forces_selection() {
        let mac = RightClickContext {
            is_mac: true,
            ..CLICK
        };
        assert!(right_click_owned_by_program(RightClickContext {
            shift: true,
            ..mac
        }));
        assert!(right_click_owned_by_program(RightClickContext {
            alt: true,
            ..mac
        }));
        assert!(!right_click_owned_by_program(RightClickContext {
            alt: true,
            mac_option_click_forces_selection: true,
            ..mac
        }));
    }

    #[test]
    fn takes_a_pasting_click_from_the_program_when_the_clipboard_holds_only_a_picture() {
        let paste = terminal_right_click_intent(Paste, "");
        assert!(right_click_taken_from_program(true, &paste, true));
        assert!(right_click_taken_from_program(
            true,
            &terminal_right_click_intent(CopyPaste, ""),
            true
        ));
    }

    #[test]
    fn leaves_text_menus_and_copies_to_the_program() {
        let paste = terminal_right_click_intent(Paste, "");
        assert!(!right_click_taken_from_program(true, &paste, false));
        assert!(!right_click_taken_from_program(
            true,
            &terminal_right_click_intent(Menu, ""),
            true
        ));
        assert!(!right_click_taken_from_program(
            true,
            &terminal_right_click_intent(CopyPaste, "selected"),
            true
        ));
    }

    #[test]
    fn has_nothing_to_take_when_the_click_is_muxus_s_already() {
        assert!(!right_click_taken_from_program(
            false,
            &terminal_right_click_intent(Paste, ""),
            true
        ));
    }

    #[test]
    fn reads_the_stored_preference() {
        assert_eq!(
            serde_json::from_str::<RightClickAction>("\"copy-paste\"").unwrap(),
            CopyPaste
        );
        assert_eq!(serde_json::to_string(&Menu).unwrap(), "\"menu\"");
    }
}
