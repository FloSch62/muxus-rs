//! What a middle click in a terminal comes to (port of `client/src/terminal/middle-click.ts`).

use serde::{Deserialize, Serialize};

/// The middle-click preference (`middleClickAction`): paste, or nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MiddleClickAction {
    #[default]
    Paste,
    None,
}

/// What a middle click in a terminal comes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalMiddleClick {
    /// Muxus pastes the clipboard.
    Paste,
    /// The click is left alone, and Linux pastes the text that was last selected.
    Selection,
    /// No paste, and Linux is kept from pasting its selection.
    Nothing,
}

/// Resolve one middle click. A program that reads the mouse gets the click from the terminal, as
/// it gets a right click, so a paste here as well would act twice.
pub fn terminal_middle_click(
    action: MiddleClickAction,
    program_owns_click: bool,
    // Linux pastes its selection on a middle click without being asked.
    pastes_selection_itself: bool,
) -> TerminalMiddleClick {
    if program_owns_click || action == MiddleClickAction::None {
        TerminalMiddleClick::Nothing
    } else if pastes_selection_itself {
        TerminalMiddleClick::Selection
    } else {
        TerminalMiddleClick::Paste
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use MiddleClickAction as Action;

    #[test]
    fn pastes_the_clipboard_on_macos_and_windows() {
        assert_eq!(
            terminal_middle_click(Action::Paste, false, false),
            TerminalMiddleClick::Paste
        );
    }

    #[test]
    fn leaves_the_paste_of_the_selection_to_linux() {
        assert_eq!(
            terminal_middle_click(Action::Paste, false, true),
            TerminalMiddleClick::Selection
        );
    }

    #[test]
    fn pastes_nothing_when_the_setting_says_so_and_holds_linux_back_as_well() {
        assert_eq!(
            terminal_middle_click(Action::None, false, false),
            TerminalMiddleClick::Nothing
        );
        assert_eq!(
            terminal_middle_click(Action::None, false, true),
            TerminalMiddleClick::Nothing
        );
    }

    #[test]
    fn leaves_the_click_to_a_program_that_reads_the_mouse() {
        assert_eq!(
            terminal_middle_click(Action::Paste, true, false),
            TerminalMiddleClick::Nothing
        );
        assert_eq!(
            terminal_middle_click(Action::Paste, true, true),
            TerminalMiddleClick::Nothing
        );
    }

    #[test]
    fn reads_the_stored_preference() {
        assert_eq!(
            serde_json::from_str::<MiddleClickAction>("\"none\"").unwrap(),
            Action::None
        );
        assert_eq!(serde_json::to_string(&Action::Paste).unwrap(), "\"paste\"");
    }
}
