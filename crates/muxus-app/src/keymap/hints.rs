//! Chord labels for tooltips and menus (port of `client/src/keymap/hints.ts`).

use muxus_term::special_keys::CONSOLE_ESCAPE;

use super::bindings::{KeybindingOverrides, command_chords, commands_for_chord};
use super::chords::format_chord_string;
use super::commands::key_command;

/// Every chord bound to a command, rendered for the current platform.
pub fn chord_labels(command_id: &str, overrides: &KeybindingOverrides) -> Vec<String> {
    key_command(command_id).map_or_else(Vec::new, |command| {
        command_chords(command, overrides)
            .iter()
            .map(|chord| format_chord_string(chord))
            .collect()
    })
}

/// The chord to show next to a button or menu item, if the command has one
/// (`useChordLabel` without the store subscription).
pub fn chord_label(command_id: &str, overrides: &KeybindingOverrides) -> Option<String> {
    chord_labels(command_id, overrides).into_iter().next()
}

/// `consoleEscapeLabels`: how to type ^], for the status bar's **Detach
/// console**. A recorded shortcut first, then the keys the terminal itself
/// still takes for it (Ctrl+] and Ctrl+5) unless a binding claims them; two
/// at most.
pub fn console_escape_labels(overrides: &KeybindingOverrides) -> Vec<String> {
    let native = ["Ctrl+BracketRight", "Ctrl+Digit5"]
        .into_iter()
        .filter(|chord| commands_for_chord(chord, overrides).is_empty())
        .map(format_chord_string);
    chord_labels(CONSOLE_ESCAPE.id, overrides)
        .into_iter()
        .chain(native)
        .take(2)
        .collect()
}

#[cfg(all(test, not(target_os = "macos")))]
mod tests {
    use super::*;

    /// `special-keys.test.ts`, "shows both native shortcuts unless a binding
    /// takes precedence".
    #[test]
    fn the_console_escape_shows_both_native_keys_unless_a_binding_takes_one() {
        let bracket = format_chord_string("Ctrl+BracketRight");
        let five = format_chord_string("Ctrl+Digit5");
        let bound = |command: &str, chord: &str| -> KeybindingOverrides {
            [(command.to_owned(), vec![chord.to_owned()])].into()
        };
        assert_eq!(
            console_escape_labels(&KeybindingOverrides::new()),
            vec![bracket.clone(), five.clone()]
        );
        // A chord bound to another command no longer reaches the terminal.
        assert_eq!(
            console_escape_labels(&bound("app.sidebar", "Ctrl+Digit5")),
            vec![bracket.clone()]
        );
        // The key's own shortcut comes first, once the catalog lists the
        // special keys as commands (`keymap/commands.ts` maps SPECIAL_KEYS).
        if key_command(CONSOLE_ESCAPE.id).is_some() {
            assert_eq!(
                console_escape_labels(&bound(CONSOLE_ESCAPE.id, "F8")),
                vec!["F8".to_owned(), bracket.clone()]
            );
            assert_eq!(
                console_escape_labels(&bound(CONSOLE_ESCAPE.id, "Ctrl+Digit5")),
                vec![five, bracket]
            );
        }
    }

    #[test]
    fn labels_follow_overrides_and_platform() {
        let none = KeybindingOverrides::new();
        assert_eq!(chord_label("app.sidebar", &none).as_deref(), Some("Ctrl+B"));
        assert_eq!(
            chord_labels("terminal.zoom-in", &none),
            vec!["Ctrl+Shift+=", "Ctrl+="]
        );
        assert_eq!(chord_label("pane.equalize", &none), None);
        assert_eq!(chord_label("no.such.command", &none), None);
        let rebound: KeybindingOverrides =
            [("app.sidebar".to_owned(), vec!["Alt+KeyS".to_owned()])].into();
        assert_eq!(
            chord_label("app.sidebar", &rebound).as_deref(),
            Some("Alt+S")
        );
    }
}
