//! What the window-wide key listener decides before a command runs (the pure half of
//! `client/src/shortcuts.ts` and `client/src/typing-target.ts`).

use super::bindings::{BindingIndex, KeybindingOverrides};
use super::chords::{ChordEvent, IS_MAC, chord_from_event};
use super::commands::{CommandCategory, KeyCommand};

/// The key context of a search field that keeps only the chords that edit its text
/// (`data-app-shortcuts`): the keyboard comes there by itself, in a new tab or with a tab
/// that comes back to the front, and no shortcut would work until it is clicked away.
pub const SEARCH_SHORTCUTS_KEY_CONTEXT: &str = "AppShortcuts";

/// Where a key press is typed (`typingTarget`). The terminal is no typing target: it is
/// where terminal chords are supposed to work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypingTarget {
    /// A text field: bindings never fire.
    Text,
    /// A search field marked with [`SEARCH_SHORTCUTS_KEY_CONTEXT`].
    Search,
    /// The file editor, which only passes the commands marked `in_editor`.
    Editor,
}

/// Keys that move the caret or change the text in every text field.
const TEXT_KEYS: [&str; 8] = [
    "ArrowLeft",
    "ArrowRight",
    "ArrowUp",
    "ArrowDown",
    "Home",
    "End",
    "Backspace",
    "Delete",
];

fn letter_key(code: &str, letters: &str) -> bool {
    code.strip_prefix("Key")
        .is_some_and(|rest| rest.len() == 1 && letters.contains(rest))
}

/// Chords that edit the text of a search field: caret keys, select all, copy,
/// cut, paste, undo and redo. On macOS, Option alone moves by word and types
/// characters.
pub fn search_field_keeps_chord(event: &ChordEvent) -> bool {
    search_field_keeps_chord_on(event, IS_MAC)
}

pub fn search_field_keeps_chord_on(event: &ChordEvent, is_mac: bool) -> bool {
    let chord = chord_from_event(event);
    if is_mac && chord.alt && !chord.ctrl && !chord.meta {
        return true;
    }
    if TEXT_KEYS.contains(&chord.code.as_str()) {
        return !chord.alt;
    }
    (chord.ctrl || chord.meta)
        && !chord.alt
        && letter_key(&chord.code, if chord.shift { "VZ" } else { "ACVXYZ" })
}

/// Chords a web page keeps even when an app command is bound to them, because
/// every page uses them to edit text: a caret key without Alt (Ctrl+Shift+→
/// selects a word), a letter with Ctrl or Command alone (copy, find, bold, the
/// page's own shortcuts), and redo on Ctrl/Cmd+Shift+Z. Digits and the rest
/// stay the app's, as a browser keeps them from its pages.
fn page_keeps_chord(signature: &str) -> bool {
    let (modifiers, code) = signature.split_once(':').unwrap_or(("", signature));
    let alt = modifiers.contains('A');
    let shift = modifiers.contains('S');
    let primary = modifiers.contains('C') || modifiers.contains('M');
    if TEXT_KEYS.contains(&code) {
        return !alt;
    }
    if !primary || alt {
        return false;
    }
    if shift {
        code == "KeyZ"
    } else {
        letter_key(code, "ABCDEFGHIJKLMNOPQRSTUVWXYZ")
    }
}

/// The chords a web page must leave to the app while it has the keyboard:
/// those of the commands for panes, tabs and the application, less the ones
/// a page needs for its text. Terminal commands and command buttons need a
/// terminal, so their keys stay the page's.
pub fn web_page_reserved_chords(keybindings: &KeybindingOverrides) -> Vec<String> {
    let index = BindingIndex::new(keybindings);
    let mut reserved: Vec<String> = index
        .signatures()
        .filter(|(signature, commands)| {
            !page_keeps_chord(signature)
                && commands.iter().any(|command| {
                    !matches!(
                        command.category,
                        CommandCategory::Terminal | CommandCategory::Buttons
                    )
                })
        })
        .map(|(signature, _)| signature.clone())
        .collect();
    reserved.sort();
    reserved
}

/// Whether a command answers a key pressed with the keyboard where it is.
pub fn command_answers(
    command: &KeyCommand,
    typing: Option<TypingTarget>,
    in_terminal: bool,
) -> bool {
    if typing == Some(TypingTarget::Text) {
        return false;
    }
    if typing == Some(TypingTarget::Editor) && !command.in_editor {
        return false;
    }
    // A button, like any command that types into the active session, only answers keys the
    // terminal itself would have taken, never one aimed at a dialog or the sidebar.
    let button = command.category == CommandCategory::Buttons;
    if (button || command.types_into_session) && !in_terminal {
        return false;
    }
    !(typing == Some(TypingTarget::Search) && command.category == CommandCategory::Terminal)
}

/// One press runs a button or sends a special key once. Repeating Ctrl+D, for example,
/// could also log out of the parent shell.
pub fn runs_once_per_press(command: &KeyCommand) -> bool {
    command.category == CommandCategory::Buttons || command.special_key().is_some()
}

/// The modifier the tab numbers show under: the one that selects a numbered tab by default.
pub fn tab_number_modifier_held(alt: bool, meta: bool) -> bool {
    if IS_MAC { meta } else { alt }
}

#[cfg(all(test, not(target_os = "macos")))]
mod tests {
    use super::super::chords::key_event;
    use super::super::commands::key_command;
    use super::*;

    fn ctrl(key: &str, code: &str) -> ChordEvent {
        key_event(key, code, true, false, false, false)
    }

    /// command-button-shortcuts.test.ts: "runs pane, tab and app shortcuts from a search
    /// field, except those that edit its text".
    #[test]
    fn a_search_field_keeps_the_chords_that_edit_its_text() {
        assert!(!search_field_keeps_chord(&ctrl("k", "KeyK")));
        assert!(!search_field_keeps_chord(&key_event(
            "1", "Digit1", false, true, false, false
        )));
        assert!(search_field_keeps_chord(&ctrl("a", "KeyA")));
        assert!(search_field_keeps_chord(&key_event(
            "Z", "KeyZ", true, false, true, false
        )));
        assert!(search_field_keeps_chord(&key_event(
            "ArrowRight",
            "ArrowRight",
            true,
            false,
            true,
            false
        )));
        // Copy with Shift is the terminal's, so it is no text chord.
        assert!(!search_field_keeps_chord(&key_event(
            "C", "KeyC", true, false, true, false
        )));
        // Alt with a caret key moves a tab, not the caret.
        assert!(!search_field_keeps_chord(&key_event(
            "ArrowLeft",
            "ArrowLeft",
            false,
            true,
            false,
            false
        )));
        // On macOS, Option alone moves by word and types characters.
        let option = key_event("∫", "KeyB", false, true, false, false);
        assert!(search_field_keeps_chord_on(&option, true));
        assert!(!search_field_keeps_chord_on(&option, false));
    }

    #[test]
    fn terminal_commands_and_buttons_need_the_terminal() {
        let launcher = key_command("app.quick-launcher").unwrap();
        let menu = key_command("terminal.command-menu").unwrap();
        let line_start = key_command("terminal.line-start").unwrap();
        let toggle = key_command("terminal.toggle-editor").unwrap();
        let search = Some(TypingTarget::Search);
        assert!(!command_answers(launcher, Some(TypingTarget::Text), false));
        assert!(command_answers(launcher, search, false));
        assert!(command_answers(launcher, None, false));
        assert!(!command_answers(menu, search, false));
        assert!(command_answers(menu, None, false));
        assert!(!command_answers(line_start, None, false));
        assert!(command_answers(line_start, None, true));
        assert!(!command_answers(
            launcher,
            Some(TypingTarget::Editor),
            false
        ));
        assert!(command_answers(toggle, Some(TypingTarget::Editor), false));
    }

    #[test]
    fn a_special_key_runs_once_per_press() {
        assert!(runs_once_per_press(
            key_command("terminal.send-ctrl-d").unwrap()
        ));
        assert!(!runs_once_per_press(key_command("tab.next").unwrap()));
        assert!(!runs_once_per_press(
            key_command("terminal.line-start").unwrap()
        ));
    }

    /// web-page-tabs.test.ts: the chords a page leaves to the app.
    #[test]
    fn a_web_page_leaves_the_chords_of_tabs_panes_and_the_application() {
        let reserved = web_page_reserved_chords(&KeybindingOverrides::new());
        // New tab, close tab, next and previous tab, zoom the pane, settings.
        for chord in [
            "CS:KeyT",
            "CS:KeyW",
            "C:PageDown",
            "C:PageUp",
            "CS:KeyO",
            "C:Comma",
        ] {
            assert!(reserved.iter().any(|other| other == chord), "{chord}");
        }
        // The quick launcher is on Ctrl+K, which pages use themselves, as they do Ctrl+B.
        assert!(!reserved.iter().any(|chord| chord == "C:KeyK"));
        assert!(!reserved.iter().any(|chord| chord == "C:KeyB"));
        // Splitting is on Ctrl+Shift+arrow, which selects words in every text field.
        assert!(!reserved.iter().any(|chord| chord == "CS:ArrowRight"));
        // Terminal commands keep their keys for the page.
        assert!(!reserved.iter().any(|chord| chord == "CS:KeyF"));

        let custom: KeybindingOverrides = [
            (
                "app.quick-launcher".to_owned(),
                vec!["Ctrl+Shift+KeyP".to_owned()],
            ),
            ("tab.new".to_owned(), Vec::new()),
        ]
        .into();
        let custom = web_page_reserved_chords(&custom);
        assert!(custom.iter().any(|chord| chord == "CS:KeyP"));
        assert!(!custom.iter().any(|chord| chord == "CS:KeyT"));
    }
}
