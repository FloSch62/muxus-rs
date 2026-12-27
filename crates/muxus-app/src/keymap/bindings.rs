//! Chord → command lookup with user overrides (port of `client/src/keymap/bindings.ts`).

use std::collections::{HashMap, HashSet};

use super::chords::{
    ChordEvent, IS_LINUX, IS_MAC, chord_signature, event_signature, parse_chord_on,
};
use super::commands::{KEY_COMMANDS, KeyCommand};

/// Command id → chords, replacing that command's defaults. An empty list
/// leaves the command unbound.
pub type KeybindingOverrides = HashMap<String, Vec<String>>;

/// The chords a command answers to, honoring the user's overrides.
pub fn command_chords<'a>(
    command: &'a KeyCommand,
    overrides: &'a KeybindingOverrides,
) -> &'a [String] {
    overrides
        .get(&command.id)
        .unwrap_or(&command.default_chords)
}

pub fn is_command_customized(command: &KeyCommand, overrides: &KeybindingOverrides) -> bool {
    overrides
        .get(&command.id)
        .is_some_and(|chords| !chords_are_default(command, chords))
}

/// Whether a chord list is exactly what the command ships with.
pub fn chords_are_default(command: &KeyCommand, chords: &[String]) -> bool {
    chords.len() == command.default_chords.len()
        && chords
            .iter()
            .zip(&command.default_chords)
            .all(|(left, right)| same_chord(left, right))
}

fn same_chord(left: &str, right: &str) -> bool {
    match (parse_chord_on(left, IS_MAC), parse_chord_on(right, IS_MAC)) {
        (Some(left), Some(right)) => chord_signature(&left) == chord_signature(&right),
        _ => left == right,
    }
}

/// The platform a keymap is read on: `Mod`, and whether AltGr arrives as Ctrl+Alt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeymapPlatform {
    pub is_mac: bool,
    pub is_linux: bool,
}

impl KeymapPlatform {
    pub const HERE: KeymapPlatform = KeymapPlatform {
        is_mac: IS_MAC,
        is_linux: IS_LINUX,
    };

    /// Windows can report AltGr as Ctrl+Alt. A symbol from a letter key, such as {
    /// from AltGr+B on a Hungarian keyboard, is typing and no shortcut
    /// (`typesWithAltGr`).
    pub fn types_with_alt_gr(self, event: &ChordEvent) -> bool {
        if self.is_mac || self.is_linux || !event.ctrl_key || !event.alt_key {
            return false;
        }
        let letter_key = event
            .code
            .strip_prefix("Key")
            .is_some_and(|rest| rest.len() == 1 && rest.as_bytes()[0].is_ascii_uppercase());
        let mut typed = event.key.chars();
        let symbol =
            matches!((typed.next(), typed.next()), (Some(only), None) if !only.is_alphabetic());
        letter_key && symbol
    }
}

/// Signature → commands: those whose chords the user chose, then the extra ones
/// (command buttons with a shortcut), then the defaults, so a new default never
/// takes a chord away from what it was given to. Several commands can share a
/// signature after rebinding; the dispatcher tries each until one applies and
/// the shortcut settings surface them as a conflict.
#[derive(Clone, Debug)]
pub struct BindingIndex<'a> {
    by_signature: HashMap<String, Vec<&'a KeyCommand>>,
    platform: KeymapPlatform,
}

impl BindingIndex<'static> {
    pub fn new(overrides: &KeybindingOverrides) -> Self {
        Self::for_catalog(&KEY_COMMANDS, &[], overrides, KeymapPlatform::HERE)
    }
}

impl<'a> BindingIndex<'a> {
    /// The index of the app's commands and `extra`, the command buttons with a shortcut.
    pub fn with_extra(overrides: &KeybindingOverrides, extra: &'a [KeyCommand]) -> Self {
        Self::for_catalog(&KEY_COMMANDS, extra, overrides, KeymapPlatform::HERE)
    }

    /// The index over another catalog, read as `platform` says (the keymap of another
    /// platform, for tests).
    pub fn for_catalog(
        commands: &'a [KeyCommand],
        extra: &'a [KeyCommand],
        overrides: &KeybindingOverrides,
        platform: KeymapPlatform,
    ) -> Self {
        let chosen = |command: &&KeyCommand| overrides.contains_key(&command.id);
        let by_choice = commands
            .iter()
            .filter(chosen)
            .chain(extra)
            .chain(commands.iter().filter(|command| !chosen(command)));
        let mut by_signature: HashMap<String, Vec<&'a KeyCommand>> = HashMap::new();
        for command in by_choice {
            for text in command_chords(command, overrides) {
                let Some(chord) = parse_chord_on(text, platform.is_mac) else {
                    continue;
                };
                by_signature
                    .entry(chord_signature(&chord))
                    .or_default()
                    .push(command);
            }
        }
        BindingIndex {
            by_signature,
            platform,
        }
    }

    /// Commands bound to a chord signature, most relevant first.
    pub fn get(&self, signature: &str) -> &[&'a KeyCommand] {
        self.by_signature
            .get(signature)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// The hot keydown path: commands a key press would trigger. Keep one
    /// index per preference change rather than building it per key.
    pub fn commands_for_event(&self, event: &ChordEvent) -> &[&'a KeyCommand] {
        if self.platform.types_with_alt_gr(event) {
            return &[];
        }
        self.get(&event_signature(event))
    }

    pub fn signatures(&self) -> impl Iterator<Item = (&String, &Vec<&'a KeyCommand>)> {
        self.by_signature.iter()
    }
}

pub fn build_binding_index(overrides: &KeybindingOverrides) -> BindingIndex<'static> {
    BindingIndex::new(overrides)
}

/// Commands that a chord would trigger, most relevant first.
pub fn commands_for_chord(text: &str, overrides: &KeybindingOverrides) -> Vec<&'static KeyCommand> {
    commands_for_chord_with(text, overrides, &[])
}

/// `commandsForChord` with the command buttons that carry a shortcut.
pub fn commands_for_chord_with<'a>(
    text: &str,
    overrides: &KeybindingOverrides,
    extra: &'a [KeyCommand],
) -> Vec<&'a KeyCommand> {
    let Some(chord) = parse_chord_on(text, IS_MAC) else {
        return Vec::new();
    };
    BindingIndex::with_extra(overrides, extra)
        .get(&chord_signature(&chord))
        .to_vec()
}

/// The other commands that answer to one of a command's chords (`commandsSharingChords`).
pub fn commands_sharing_chords<'a>(
    command: &KeyCommand,
    overrides: &KeybindingOverrides,
    extra: &'a [KeyCommand],
) -> Vec<&'a KeyCommand> {
    let index = BindingIndex::with_extra(overrides, extra);
    let chords = if command.category == super::commands::CommandCategory::Buttons {
        command.default_chords.as_slice()
    } else {
        command_chords(command, overrides)
    };
    let mut sharing: Vec<&'a KeyCommand> = Vec::new();
    for text in chords {
        let Some(chord) = parse_chord_on(text, IS_MAC) else {
            continue;
        };
        for other in index.get(&chord_signature(&chord)) {
            if other.id != command.id && !sharing.iter().any(|seen| seen.id == other.id) {
                sharing.push(other);
            }
        }
    }
    sharing
}

/// Command ids that share at least one chord with another command.
pub fn conflicting_command_ids(overrides: &KeybindingOverrides) -> HashSet<String> {
    conflicting_command_ids_with(overrides, &[])
}

/// `conflictingCommandIds` with the command buttons that carry a shortcut.
pub fn conflicting_command_ids_with(
    overrides: &KeybindingOverrides,
    extra: &[KeyCommand],
) -> HashSet<String> {
    let mut conflicts = HashSet::new();
    for (_, commands) in BindingIndex::with_extra(overrides, extra).signatures() {
        if commands.len() < 2 {
            continue;
        }
        for command in commands {
            conflicts.insert(command.id.clone());
        }
    }
    conflicts
}

/// Commands a key press would trigger. Builds the index on every call; the UI
/// keeps a [`BindingIndex`] instead.
pub fn commands_for_event(
    event: &ChordEvent,
    overrides: &KeybindingOverrides,
) -> Vec<&'static KeyCommand> {
    BindingIndex::new(overrides)
        .commands_for_event(event)
        .to_vec()
}

#[cfg(all(test, not(target_os = "macos")))]
mod tests {
    use super::super::chords::{key_event, parse_chord};
    use super::super::commands::key_command;
    use super::*;

    fn none() -> KeybindingOverrides {
        KeybindingOverrides::new()
    }

    fn ids(commands: &[&KeyCommand]) -> Vec<String> {
        commands.iter().map(|command| command.id.clone()).collect()
    }

    fn for_chord(text: &str) -> Vec<String> {
        ids(&commands_for_chord(text, &none()))
    }

    fn overrides(entries: &[(&str, &[&str])]) -> KeybindingOverrides {
        entries
            .iter()
            .map(|(id, chords)| {
                (
                    (*id).to_owned(),
                    chords.iter().map(|chord| (*chord).to_owned()).collect(),
                )
            })
            .collect()
    }

    // default bindings

    #[test]
    fn parses_every_default_chord() {
        for command in KEY_COMMANDS.iter() {
            for chord in &command.default_chords {
                assert!(parse_chord(chord).is_some(), "{} → {chord}", command.id);
            }
        }
    }

    #[test]
    fn ships_without_a_single_chord_collision() {
        assert!(conflicting_command_ids(&none()).is_empty());
    }

    #[test]
    fn leaves_the_shell_the_keys_it_owns() {
        // Ctrl+2…Ctrl+8 are control characters (Ctrl+3 is Escape), Ctrl+W deletes
        // a word and Ctrl+B is tmux's prefix, so away from macOS none can be a shortcut.
        assert!(for_chord("Ctrl+Digit3").is_empty());
        assert!(for_chord("Ctrl+KeyW").is_empty());
        assert!(for_chord("Ctrl+KeyB").is_empty());
        assert_eq!(for_chord("Ctrl+Alt+KeyB"), vec!["app.sidebar"]);
        assert_eq!(for_chord("Alt+Digit3"), vec!["tab.select.3"]);
        assert_eq!(for_chord("Ctrl+Shift+KeyW"), vec!["tab.close"]);
    }

    #[test]
    fn binds_multi_execution_to_a_chord_of_its_own() {
        assert_eq!(for_chord("Mod+Shift+M"), vec!["terminal.multi-exec"]);
    }

    #[test]
    fn opens_the_saved_command_menu_with_control_space() {
        assert_eq!(for_chord("Ctrl+Space"), vec!["terminal.command-menu"]);
    }

    #[test]
    fn opens_the_send_secret_picker_with_its_own_chord() {
        let commands = commands_for_chord("Mod+Shift+P", &none());
        assert_eq!(ids(&commands), vec!["terminal.send-secret"]);
        assert_eq!(commands[0].title, "Send secret…");
    }

    #[test]
    fn switches_between_the_terminal_and_open_files_with_control_backquote() {
        let commands = commands_for_chord("Ctrl+Backquote", &none());
        assert_eq!(ids(&commands), vec!["terminal.toggle-editor"]);
        assert!(commands[0].in_editor);
    }

    #[test]
    fn toggles_focus_mode_with_its_default_chord() {
        assert_eq!(for_chord("Mod+Shift+B"), vec!["app.focus-mode"]);
    }

    #[test]
    fn gives_every_direction_its_own_split_focus_and_move_tab_chord() {
        for direction in ["left", "right", "up", "down"] {
            for prefix in ["pane.split", "pane.focus", "tab.to-pane"] {
                let command = key_command(&format!("{prefix}.{direction}")).unwrap();
                assert!(!command_chords(command, &none()).is_empty());
            }
        }
        assert_eq!(for_chord("Mod+Shift+ArrowRight"), vec!["pane.split.right"]);
        assert_eq!(for_chord("Alt+ArrowRight"), vec!["pane.focus.right"]);
        assert_eq!(for_chord("Alt+Shift+ArrowRight"), vec!["tab.to-pane.right"]);
    }

    #[test]
    fn keeps_numbered_tab_selection_on_the_alt_row() {
        assert_eq!(for_chord("Alt+Digit3"), vec!["tab.select.3"]);
        assert_eq!(for_chord("Alt+Digit9"), vec!["tab.select.last"]);
        assert!(for_chord("Alt+Shift+Digit3").is_empty());
    }

    // user overrides

    fn user() -> KeybindingOverrides {
        overrides(&[("pane.zoom", &["Ctrl+Shift+KeyJ"]), ("pane.equalize", &[])])
    }

    #[test]
    fn replaces_the_defaults_of_the_rebound_command_only() {
        assert_eq!(
            ids(&commands_for_chord("Ctrl+Shift+KeyJ", &user())),
            vec!["pane.zoom"]
        );
        assert!(commands_for_chord("Mod+Shift+Z", &user()).is_empty());
        assert_eq!(
            ids(&commands_for_chord("Mod+Shift+ArrowDown", &user())),
            vec!["pane.split.down"]
        );
    }

    #[test]
    fn treats_an_empty_chord_list_as_unbound() {
        let index = build_binding_index(&user());
        assert!(
            !index
                .signatures()
                .flat_map(|(_, commands)| commands.iter())
                .any(|command| command.id == "pane.equalize")
        );
    }

    #[test]
    fn reports_a_chord_shared_with_another_command() {
        let clashing = overrides(&[("pane.zoom", &["Mod+Shift+T"])]);
        let mut conflicts: Vec<_> = conflicting_command_ids(&clashing).into_iter().collect();
        conflicts.sort();
        assert_eq!(conflicts, vec!["pane.zoom", "tab.new"]);
    }

    #[test]
    fn asks_what_the_person_gave_a_chord_to_before_what_has_it_by_default() {
        let chord = key_command("app.sidebar").unwrap().default_chords[0].clone();
        let mut button = key_command("pane.zoom").unwrap().clone();
        button.id = "button.deploy".into();
        button.default_chords = vec![chord.clone()];
        let buttons = [button];
        let first = |overrides: &KeybindingOverrides, extra: &[KeyCommand]| {
            commands_for_chord_with(&chord, overrides, extra)[0]
                .id
                .clone()
        };
        assert_eq!(first(&none(), &[]), "app.sidebar");
        assert_eq!(
            first(
                &overrides(&[("terminal.send-break", &[chord.as_str()])]),
                &[]
            ),
            "terminal.send-break"
        );
        assert_eq!(first(&none(), &buttons), "button.deploy");
        // Still a clash that the settings point out.
        let mut conflicts: Vec<_> = conflicting_command_ids_with(&none(), &buttons)
            .into_iter()
            .collect();
        conflicts.sort();
        assert_eq!(conflicts, vec!["app.sidebar", "button.deploy"]);
    }

    // shortcut sheet

    #[test]
    fn names_every_other_command_a_shortcut_is_shared_with() {
        let overrides = overrides(&[("pane.focus.previous", &["Mod+Shift+F", "Mod+Shift+T"])]);
        let shared = |id: &str| -> Vec<String> {
            commands_sharing_chords(key_command(id).unwrap(), &overrides, &[])
                .iter()
                .map(|command| command.title.clone())
                .collect()
        };
        assert_eq!(
            shared("pane.focus.previous"),
            ["Find in terminal", "New tab"]
        );
        assert_eq!(shared("terminal.find"), ["Focus previous pane"]);
        assert!(shared("pane.zoom").is_empty());
    }

    #[test]
    fn leaves_send_break_unbound_until_a_chord_is_recorded_for_it() {
        assert!(
            key_command("terminal.send-break")
                .unwrap()
                .default_chords
                .is_empty()
        );
        let bound = overrides(&[("terminal.send-break", &["Ctrl+Alt+KeyK"])]);
        assert_eq!(
            ids(&commands_for_chord("Ctrl+Alt+KeyK", &bound)),
            vec!["terminal.send-break"]
        );
        assert!(!conflicting_command_ids(&bound).contains("terminal.send-break"));
    }

    #[test]
    fn recognizes_an_override_that_only_restates_the_default() {
        let zoom = key_command("pane.zoom").unwrap();
        assert!(chords_are_default(zoom, &["Ctrl+Shift+KeyZ".to_owned()]));
        assert!(!is_command_customized(
            zoom,
            &overrides(&[("pane.zoom", &["Ctrl+Shift+KeyZ"])])
        ));
        assert!(is_command_customized(zoom, &user()));
    }

    // keyboard layouts

    fn event_ids(event: ChordEvent) -> Vec<String> {
        ids(&commands_for_event(&event, &none()))
    }

    fn ctrl(key: &str, code: &str) -> ChordEvent {
        key_event(key, code, true, false, false, false)
    }

    fn ctrl_shift(key: &str, code: &str) -> ChordEvent {
        key_event(key, code, true, false, true, false)
    }

    fn alt(key: &str, code: &str) -> ChordEvent {
        key_event(key, code, false, true, false, false)
    }

    #[test]
    fn takes_letters_from_the_key_cap_so_qwertz_presses_the_key_printed_z() {
        // German layout: the cap printed Z sits where QWERTY has Y.
        assert_eq!(event_ids(ctrl_shift("z", "KeyY")), vec!["pane.zoom"]);
        // ...and the cap printed Y must not zoom just because it sits on KeyZ.
        assert!(event_ids(ctrl_shift("y", "KeyZ")).is_empty());
    }

    #[test]
    fn falls_back_to_the_physical_key_when_the_character_is_mangled() {
        // AZERTY types "&" where QWERTY has 1.
        assert_eq!(event_ids(alt("&", "Digit1")), vec!["tab.select.1"]);
        // Digits typed as digits resolve the same way.
        assert_eq!(event_ids(alt("1", "Digit1")), vec!["tab.select.1"]);
    }

    #[test]
    fn keeps_german_punctuation_on_the_printed_cap() {
        // Ctrl+Shift+? opens the sheet where the layout prints "?" (over ß)...
        assert_eq!(event_ids(ctrl_shift("?", "Minus")), vec!["app.shortcuts"]);
        // ...and the key printed "-" still zooms the terminal out.
        assert_eq!(
            event_ids(ctrl_shift("_", "Slash")),
            vec!["terminal.zoom-out"]
        );
        // Shrinking a pane rides the comma key, which German types as ";".
        assert_eq!(event_ids(ctrl_shift(";", "Comma")), vec!["pane.shrink"]);
    }

    #[test]
    fn zooms_from_the_printed_plus_and_minus_keys_of_either_layout() {
        // German types "+" unshifted on another key; US needs Shift on "=".
        assert_eq!(
            event_ids(ctrl("+", "BracketRight")),
            vec!["terminal.zoom-in"]
        );
        assert_eq!(
            event_ids(ctrl_shift("+", "Equal")),
            vec!["terminal.zoom-in"]
        );
        assert_eq!(event_ids(ctrl("=", "Equal")), vec!["terminal.zoom-in"]);
        assert_eq!(event_ids(ctrl("+", "NumpadAdd")), vec!["terminal.zoom-in"]);
        // German "-" sits on the slash key, US on its own.
        assert_eq!(event_ids(ctrl("-", "Slash")), vec!["terminal.zoom-out"]);
        assert_eq!(event_ids(ctrl("-", "Minus")), vec!["terminal.zoom-out"]);
        assert_eq!(
            event_ids(ctrl_shift("_", "Slash")),
            vec!["terminal.zoom-out"]
        );
    }

    #[test]
    fn leaves_keys_without_a_character_on_their_layout_independent_code() {
        assert_eq!(
            event_ids(ctrl_shift("ArrowRight", "ArrowRight")),
            vec!["pane.split.right"]
        );
        assert_eq!(
            event_ids(alt("ArrowLeft", "ArrowLeft")),
            vec!["pane.focus.left"]
        );
    }
}

/// The keymap as each platform builds it (`keymapOn` in keymap.test.ts): `Mod` and the
/// macOS-only chords are fixed when the catalog is built.
#[cfg(test)]
mod platform_tests {
    use super::super::chords::{key_event, parse_chord_on};
    use super::super::commands::build_commands_on;
    use super::*;

    const MAC: KeymapPlatform = KeymapPlatform {
        is_mac: true,
        is_linux: false,
    };
    const WINDOWS: KeymapPlatform = KeymapPlatform {
        is_mac: false,
        is_linux: false,
    };
    const LINUX: KeymapPlatform = KeymapPlatform {
        is_mac: false,
        is_linux: true,
    };

    fn catalog(is_mac: bool) -> &'static [KeyCommand] {
        Box::leak(build_commands_on(is_mac, false).into_boxed_slice())
    }

    struct Keymap {
        platform: KeymapPlatform,
        commands: &'static [KeyCommand],
        index: BindingIndex<'static>,
    }

    fn keymap_on(platform: KeymapPlatform) -> Keymap {
        let commands = catalog(platform.is_mac);
        Keymap {
            platform,
            commands,
            index: BindingIndex::for_catalog(commands, &[], &KeybindingOverrides::new(), platform),
        }
    }

    impl Keymap {
        fn event_ids(&self, event: &ChordEvent) -> Vec<&str> {
            self.index
                .commands_for_event(event)
                .iter()
                .map(|command| command.id.as_str())
                .collect()
        }

        fn command_ids(
            &self,
            code: &str,
            ctrl: bool,
            alt: bool,
            shift: bool,
            meta: bool,
        ) -> Vec<&str> {
            self.event_ids(&key_event(code, code, ctrl, alt, shift, meta))
        }

        fn chord_ids(&self, text: &str) -> Vec<&str> {
            let chord = parse_chord_on(text, self.platform.is_mac).unwrap();
            self.index
                .get(&chord_signature(&chord))
                .iter()
                .map(|command| command.id.as_str())
                .collect()
        }

        fn conflicts(&self) -> Vec<&str> {
            self.index
                .signatures()
                .filter(|(_, commands)| commands.len() > 1)
                .flat_map(|(_, commands)| commands.iter().map(|command| command.id.as_str()))
                .collect()
        }

        fn command(&self, id: &str) -> &KeyCommand {
            self.commands
                .iter()
                .find(|command| command.id == id)
                .unwrap()
        }
    }

    // ---- the sidebar shortcut ----

    fn sidebar_answers(platform: KeymapPlatform, event: &ChordEvent) -> bool {
        keymap_on(platform)
            .event_ids(event)
            .contains(&"app.sidebar")
    }

    #[test]
    fn the_sidebar_is_command_b_on_macos_and_ctrl_alt_b_elsewhere() {
        let mac = keymap_on(MAC);
        assert_eq!(mac.chord_ids("Meta+KeyB"), ["app.sidebar"]);
        assert!(mac.chord_ids("Ctrl+Alt+KeyB").is_empty());
        assert!(mac.conflicts().is_empty());

        let pressed = key_event("b", "KeyB", true, true, false, false);
        assert!(sidebar_answers(WINDOWS, &pressed));
        assert!(sidebar_answers(LINUX, &pressed));
        // A Greek keyboard has another letter there, and no Latin one at all.
        let greek = key_event("β", "KeyB", true, true, false, false);
        assert!(sidebar_answers(WINDOWS, &greek));
    }

    #[test]
    fn the_sidebar_leaves_a_character_typed_with_altgr_b_alone() {
        // Windows reports AltGr as Ctrl+Alt; it types { on a Hungarian keyboard.
        let alt_gr = key_event("{", "KeyB", true, true, false, false);
        assert!(!sidebar_answers(WINDOWS, &alt_gr));
        // Linux reports it as a modifier of its own.
        let own = key_event("{", "KeyB", false, false, false, false);
        assert!(!sidebar_answers(LINUX, &own));
    }

    // ---- line jumps ----

    #[test]
    fn line_jumps_take_exactly_command_left_and_right_on_macos() {
        let mac = keymap_on(MAC);
        assert_eq!(
            mac.command_ids("ArrowLeft", false, false, false, true),
            ["terminal.line-start"]
        );
        assert_eq!(
            mac.command_ids("ArrowRight", false, false, false, true),
            ["terminal.line-end"]
        );
        assert_eq!(
            mac.command_ids("ArrowLeft", false, false, true, true),
            ["pane.split.left"]
        );
        assert_eq!(
            mac.command_ids("ArrowLeft", false, true, false, true),
            ["pane.focus.left"]
        );
        assert!(
            mac.command_ids("ArrowLeft", true, false, false, false)
                .is_empty()
        );
        assert!(mac.conflicts().is_empty(), "{:?}", mac.conflicts());
    }

    #[test]
    fn line_jumps_have_no_default_chord_on_windows_and_linux() {
        for platform in [WINDOWS, LINUX] {
            let other = keymap_on(platform);
            assert!(
                other
                    .command("terminal.line-start")
                    .default_chords
                    .is_empty()
            );
            assert!(other.command("terminal.line-end").default_chords.is_empty());
            assert!(
                other
                    .command_ids("ArrowLeft", true, false, false, false)
                    .is_empty()
            );
        }
    }

    #[test]
    fn line_jumps_only_answer_chords_pressed_in_a_focused_terminal() {
        for platform in [MAC, WINDOWS, LINUX] {
            let keymap = keymap_on(platform);
            assert!(keymap.command("terminal.line-start").types_into_session);
            assert!(keymap.command("terminal.line-end").types_into_session);
            assert!(!keymap.command("terminal.copy").types_into_session);
        }
    }

    // ---- pane focus keys ----

    #[test]
    fn pane_focus_leaves_option_arrow_to_word_jumps_on_macos() {
        let mac = keymap_on(MAC);
        // Two panes side by side must not turn the word jump into a focus change.
        assert!(
            mac.command_ids("ArrowLeft", false, true, false, false)
                .is_empty()
        );
        assert!(
            mac.command_ids("ArrowRight", false, true, false, false)
                .is_empty()
        );
        for direction in ["Left", "Right", "Up", "Down"] {
            assert_eq!(
                mac.command_ids(&format!("Arrow{direction}"), false, true, false, true),
                [format!("pane.focus.{}", direction.to_lowercase())]
            );
        }
        assert!(mac.conflicts().is_empty());
    }

    #[test]
    fn pane_focus_stays_on_alt_arrow_on_windows_and_linux() {
        for platform in [WINDOWS, LINUX] {
            let other = keymap_on(platform);
            assert_eq!(
                other.command_ids("ArrowLeft", false, true, false, false),
                ["pane.focus.left"]
            );
            assert!(other.conflicts().is_empty());
        }
    }

    // ---- Option on macOS ----

    #[test]
    fn option_types_the_character_of_the_keyboard_layout_instead_of_selecting_a_tab() {
        let mac = keymap_on(MAC);
        let option = |key: &str, code: &str| key_event(key, code, false, true, false, false);
        let option_shift = |key: &str, code: &str| key_event(key, code, false, true, true, false);
        // British: # is Option+3, € is Option+2.
        assert!(mac.event_ids(&option("#", "Digit3")).is_empty());
        assert!(mac.event_ids(&option("€", "Digit2")).is_empty());
        // German: | { } are Option+7, 8 and 9.
        assert!(mac.event_ids(&option("|", "Digit7")).is_empty());
        assert!(mac.event_ids(&option("{", "Digit8")).is_empty());
        assert!(mac.event_ids(&option("}", "Digit9")).is_empty());
        // French: { is Option+( on the 5 key.
        assert!(mac.event_ids(&option("{", "Digit5")).is_empty());
        // US: ± and — are Option+Shift on = and -.
        assert!(mac.event_ids(&option_shift("±", "Equal")).is_empty());
        assert!(mac.event_ids(&option_shift("—", "Minus")).is_empty());
    }

    #[test]
    fn numbered_tabs_are_selected_with_command_on_macos() {
        let mac = keymap_on(MAC);
        let command = |digit: u32| {
            let key = digit.to_string();
            key_event(&key, &format!("Digit{digit}"), false, false, false, true)
        };
        assert_eq!(mac.event_ids(&command(3)), ["tab.select.3"]);
        assert_eq!(mac.event_ids(&command(9)), ["tab.select.last"]);
        assert_eq!(mac.command("tab.select.3").default_chords, ["Mod+Digit3"]);
    }

    #[test]
    fn option_is_in_no_default_chord_that_would_shadow_a_typed_character() {
        // Keys Option cannot turn into a character.
        let characterless = |code: &str| {
            code.starts_with("Arrow")
                || code.starts_with("Page")
                || matches!(
                    code,
                    "Home" | "End" | "Enter" | "Tab" | "Escape" | "Backspace" | "Delete" | "Insert"
                )
                || (code.starts_with('F')
                    && code[1..].chars().next().is_some_and(|c| c.is_ascii_digit()))
        };
        let shadowing: Vec<&String> = catalog(true)
            .iter()
            .flat_map(|command| command.default_chords.iter())
            .filter(|text| {
                let chord = parse_chord_on(text, true).unwrap();
                chord.alt && !chord.ctrl && !chord.meta && !characterless(&chord.code)
            })
            .collect();
        assert!(shadowing.is_empty(), "{shadowing:?}");
    }

    #[test]
    fn the_alt_row_and_the_alt_shift_splits_stay_on_windows_and_linux() {
        for platform in [WINDOWS, LINUX] {
            let keymap = keymap_on(platform);
            assert_eq!(keymap.chord_ids("Alt+Digit3"), ["tab.select.3"]);
            assert_eq!(keymap.chord_ids("Alt+Shift+Equal"), ["pane.split.right"]);
            assert_eq!(keymap.chord_ids("Alt+Shift+Minus"), ["pane.split.down"]);
        }
    }
}
