//! The keyboard command catalog (port of `client/src/keymap/commands.ts`).
//!
//! The TypeScript commands carry their own `run` closures. Here a command is
//! data, and running one is a dispatch on its id: [`super::run`] performs the
//! ones that only touch the tabs store, and the UI performs the rest
//! (dialogs, the terminal, preferences).

use std::collections::HashMap;
use std::sync::LazyLock;

use super::chords::IS_MAC;
use crate::state::workspace_layout::PaneDirection;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CommandCategory {
    Panes,
    Tabs,
    Terminal,
    App,
    /// Command buttons with a shortcut of their own.
    Buttons,
}

impl CommandCategory {
    pub fn label(self) -> &'static str {
        match self {
            CommandCategory::Panes => "Panes",
            CommandCategory::Tabs => "Tabs",
            CommandCategory::Terminal => "Terminal",
            CommandCategory::App => "Application",
            CommandCategory::Buttons => "Command buttons",
        }
    }
}

/// Category order for the shortcut list.
pub const COMMAND_CATEGORIES: [CommandCategory; 5] = [
    CommandCategory::Panes,
    CommandCategory::Tabs,
    CommandCategory::Terminal,
    CommandCategory::App,
    CommandCategory::Buttons,
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyCommand {
    pub id: String,
    pub title: String,
    pub category: CommandCategory,
    /// Chords applied when the user has not rebound the command.
    pub default_chords: Vec<String>,
    /// Extra words the command palette should match on.
    pub keywords: Vec<String>,
    /// False for commands too numerous or too situational to list in the palette.
    pub palette: bool,
    /// Also answers while the file editor has focus, where other bindings stay quiet.
    pub in_editor: bool,
    /// Types into the active session, so its chords only answer while a terminal has focus.
    pub types_into_session: bool,
}

/// Chords only offered where Command is the modifier: Ctrl belongs to the shell.
fn mac_only(is_mac: bool, chord: String) -> Vec<String> {
    if is_mac { vec![chord] } else { Vec::new() }
}

/// Chords on Alt alone over a character key. On macOS that is Option, which types with it:
/// # is Option+3 on a British keyboard, { } | are Option+8, 9 and 7 on a German one. A
/// default there would take the character away.
fn except_mac(is_mac: bool, chord: &str) -> Vec<String> {
    if is_mac {
        Vec::new()
    } else {
        vec![chord.into()]
    }
}

fn arrow(direction: PaneDirection) -> &'static str {
    match direction {
        PaneDirection::Left => "ArrowLeft",
        PaneDirection::Right => "ArrowRight",
        PaneDirection::Up => "ArrowUp",
        PaneDirection::Down => "ArrowDown",
    }
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

fn command(
    id: &str,
    title: &str,
    category: CommandCategory,
    chords: &[&str],
    keywords: &[&str],
) -> KeyCommand {
    KeyCommand {
        id: id.into(),
        title: title.into(),
        category,
        default_chords: strings(chords),
        keywords: strings(keywords),
        palette: true,
        in_editor: false,
        types_into_session: false,
    }
}

fn hidden(mut command: KeyCommand) -> KeyCommand {
    command.palette = false;
    command
}

fn split_command(direction: PaneDirection, extra_chords: Vec<String>) -> KeyCommand {
    let name = direction.as_str();
    let mut chords = vec![format!("Mod+Shift+{}", arrow(direction))];
    chords.extend(extra_chords);
    KeyCommand {
        id: format!("pane.split.{name}"),
        title: format!("Split pane {name}"),
        category: CommandCategory::Panes,
        default_chords: chords,
        keywords: strings(&["split", "divide", "new pane", name]),
        palette: true,
        in_editor: false,
        types_into_session: false,
    }
}

fn focus_command(direction: PaneDirection, is_mac: bool) -> KeyCommand {
    let name = direction.as_str();
    // Option+←/→ jumps by word on macOS, in every pane, so panes take
    // Command+Option+arrow there, as in iTerm2.
    let chord = if is_mac {
        format!("Mod+Alt+{}", arrow(direction))
    } else {
        format!("Alt+{}", arrow(direction))
    };
    KeyCommand {
        id: format!("pane.focus.{name}"),
        title: format!("Focus pane {name}"),
        category: CommandCategory::Panes,
        default_chords: vec![chord],
        keywords: strings(&["focus", "move", "navigate", name]),
        palette: true,
        in_editor: false,
        types_into_session: false,
    }
}

fn move_tab_command(direction: PaneDirection) -> KeyCommand {
    let name = direction.as_str();
    KeyCommand {
        id: format!("tab.to-pane.{name}"),
        title: format!("Move tab to pane {name}"),
        category: CommandCategory::Tabs,
        default_chords: vec![format!("Alt+Shift+{}", arrow(direction))],
        keywords: strings(&["move", "send", "detach", "split off", name]),
        palette: true,
        in_editor: false,
        types_into_session: false,
    }
}

fn select_tab_command(position: usize, id: Option<&str>, is_mac: bool) -> KeyCommand {
    let id = id.map_or_else(|| position.to_string(), str::to_owned);
    // Ctrl+2…Ctrl+8 are control characters (Ctrl+3 is Escape); leave them
    // to the terminal and take the Alt row that every terminal app uses.
    // macOS has Command free for the row, and Option types characters there.
    let mut chords = except_mac(is_mac, &format!("Alt+Digit{position}"));
    chords.extend(mac_only(is_mac, format!("Mod+Digit{position}")));
    KeyCommand {
        id: format!("tab.select.{id}"),
        title: format!("Go to tab {position}"),
        category: CommandCategory::Tabs,
        default_chords: chords,
        keywords: vec![
            "switch".into(),
            "jump".into(),
            "numbered tab".into(),
            format!("tab {position}"),
        ],
        palette: false,
        in_editor: false,
        types_into_session: false,
    }
}

/// A command that types this key into the active session (`typeKeystroke`).
fn line_jump(id: &str, title: &str, chord: &str, keywords: &[&str], is_mac: bool) -> KeyCommand {
    let mut command = command(id, title, CommandCategory::Terminal, &[], keywords);
    command.default_chords = mac_only(is_mac, chord.into());
    command.types_into_session = true;
    command
}

/// The catalog as one platform sees it: `Mod` and the macOS-only chords follow `is_mac`.
pub(crate) fn build_commands_for(is_mac: bool) -> Vec<KeyCommand> {
    use CommandCategory::{App, Panes, Tabs, Terminal};
    use PaneDirection::{Down, Left, Right, Up};

    let mut commands = vec![
        // Panes
        split_command(Right, except_mac(is_mac, "Alt+Shift+Equal")),
        split_command(Down, except_mac(is_mac, "Alt+Shift+Minus")),
        split_command(Left, Vec::new()),
        split_command(Up, Vec::new()),
        focus_command(Left, is_mac),
        focus_command(Right, is_mac),
        focus_command(Up, is_mac),
        focus_command(Down, is_mac),
        command(
            "pane.focus.next",
            "Focus next pane",
            Panes,
            &["Mod+Shift+O"],
            &["cycle", "rotate", "other pane"],
        ),
        command(
            "pane.focus.previous",
            "Focus previous pane",
            Panes,
            &[],
            &["cycle", "rotate"],
        ),
        command(
            "pane.zoom",
            "Zoom pane / restore layout",
            Panes,
            &["Mod+Shift+Z"],
            &["maximize", "fullscreen", "expand", "tmux"],
        ),
        command(
            "pane.grow",
            "Grow pane",
            Panes,
            &["Mod+Shift+Period"],
            &["resize", "wider", "taller"],
        ),
        command(
            "pane.shrink",
            "Shrink pane",
            Panes,
            &["Mod+Shift+Comma"],
            &["resize", "narrower", "shorter"],
        ),
        command(
            "pane.equalize",
            "Even out panes",
            Panes,
            &[],
            &["balance", "reset", "equal", "layout"],
        ),
        command(
            "pane.tile.vertical",
            "Tile tabs vertically",
            Panes,
            &[],
            &[
                "arrange",
                "layout",
                "side by side",
                "columns",
                "left to right",
                "grid",
            ],
        ),
        command(
            "pane.tile.horizontal",
            "Tile tabs horizontally",
            Panes,
            &[],
            &[
                "arrange",
                "layout",
                "stack",
                "rows",
                "top to bottom",
                "grid",
            ],
        ),
        command(
            "pane.tabs",
            "Tabs",
            Panes,
            &[],
            &[
                "arrange",
                "layout",
                "gather",
                "merge",
                "join",
                "untile",
                "single pane",
                "one pane",
            ],
        ),
        command(
            "pane.close",
            "Close pane",
            Panes,
            &["Mod+Shift+X"],
            &["remove", "kill"],
        ),
        // Tabs
        command(
            "tab.new",
            "New tab",
            Tabs,
            &["Mod+Shift+T"],
            &["open", "session"],
        ),
        command(
            "tab.duplicate",
            "Duplicate tab",
            Tabs,
            &["Mod+Shift+D"],
            &["clone", "second session"],
        ),
    ];
    // Ctrl+W deletes a word in every shell, so only Command takes it.
    let mut close = command(
        "tab.close",
        "Close tab",
        Tabs,
        &["Mod+Shift+W"],
        &["end session"],
    );
    close
        .default_chords
        .extend(mac_only(is_mac, "Mod+W".into()));
    commands.push(close);
    commands.extend([
        command(
            "tab.next",
            "Next tab",
            Tabs,
            &["Ctrl+PageDown", "Mod+Shift+BracketRight"],
            &["cycle", "switch"],
        ),
        command(
            "tab.previous",
            "Previous tab",
            Tabs,
            &["Ctrl+PageUp", "Mod+Shift+BracketLeft"],
            &["cycle", "switch"],
        ),
        command(
            "tab.move.previous",
            "Move tab left in the strip",
            Tabs,
            &["Ctrl+Shift+PageUp"],
            &["reorder", "rearrange"],
        ),
        command(
            "tab.move.next",
            "Move tab right in the strip",
            Tabs,
            &["Ctrl+Shift+PageDown"],
            &["reorder", "rearrange"],
        ),
        move_tab_command(Left),
        move_tab_command(Right),
        move_tab_command(Up),
        move_tab_command(Down),
    ]);
    for position in 1..=8 {
        commands.push(select_tab_command(position, None, is_mac));
    }
    // Keep the legacy command id so existing custom bindings survive, while
    // making 9 select the tab visibly labelled 9 instead of an unrelated last tab.
    commands.push(select_tab_command(9, Some("last"), is_mac));

    // Terminal
    commands.extend([
        hidden(command(
            "terminal.copy",
            "Copy selection",
            Terminal,
            &["Mod+Shift+C"],
            &[],
        )),
        hidden(command(
            "terminal.paste",
            "Paste into terminal",
            Terminal,
            &["Mod+Shift+V"],
            &[],
        )),
        // Ctrl+A, as Command+Left sends in VS Code and Ghostty; elsewhere Home already does this.
        line_jump(
            "terminal.line-start",
            "Jump to line start",
            "Mod+ArrowLeft",
            &["beginning of line", "home", "cursor"],
            is_mac,
        ),
        line_jump(
            "terminal.line-end",
            "Jump to line end",
            "Mod+ArrowRight",
            &["end of line", "cursor"],
            is_mac,
        ),
        // Ctrl+Space deliberately takes NUL from the shell: it matches the
        // MobaXterm macro picker and remains Control (not Command) on macOS.
        command(
            "terminal.command-menu",
            "Show saved command menu",
            Terminal,
            &["Ctrl+Space"],
            &["command buttons", "commands", "macros", "MobaXterm"],
        ),
        command(
            "terminal.send-secret",
            "Send secret…",
            Terminal,
            &["Mod+Shift+P"],
            &[
                "password",
                "vault",
                "enable",
                "sudo",
                "pin",
                "type secret",
                "credential",
            ],
        ),
    ]);
    // VS Code's terminal toggle. It only claims the key while the session has
    // files open, so the shell keeps it otherwise.
    let mut toggle_editor = command(
        "terminal.toggle-editor",
        "Switch between terminal and open files",
        Terminal,
        &["Ctrl+Backquote"],
        &["editor", "monaco", "files", "show terminal"],
    );
    toggle_editor.in_editor = true;
    commands.push(toggle_editor);
    commands.extend([
        command(
            "terminal.find",
            "Find in terminal",
            Terminal,
            &["Mod+Shift+F"],
            &["search", "scrollback"],
        ),
        hidden(command(
            "terminal.select-all",
            "Select all terminal output",
            Terminal,
            &["Mod+Shift+A"],
            &[],
        )),
        command(
            "terminal.clear",
            "Clear scrollback",
            Terminal,
            &["Mod+Shift+K"],
            &["erase", "reset"],
        ),
        command(
            "terminal.save-output",
            "Save terminal output as text…",
            Terminal,
            &[],
            &[
                "export",
                "file",
                "scrollback",
                "buffer",
                "download",
                "txt",
                "log",
            ],
        ),
        command(
            "terminal.save-output-html",
            "Save terminal output as HTML…",
            Terminal,
            &[],
            &[
                "export",
                "file",
                "scrollback",
                "buffer",
                "download",
                "colors",
                "colours",
            ],
        ),
        command(
            "terminal.multi-exec",
            "Toggle multi-execution",
            Terminal,
            &["Mod+Shift+M"],
            &[
                "multi-exec",
                "mirror",
                "broadcast",
                "sync input",
                "all sessions",
            ],
        ),
        command(
            "terminal.force-reconnect-all",
            "Force reconnect all remote sessions",
            Terminal,
            &[],
            &[
                "ssh", "telnet", "serial", "restart", "replace", "stuck", "hung",
            ],
        ),
        command(
            "terminal.send-break",
            "Send BREAK",
            Terminal,
            &[],
            &[
                "break", "serial", "telnet", "console", "rommon", "sysrq", "openboot",
            ],
        ),
        command(
            "terminal.send-text-file",
            "Send text file…",
            Terminal,
            &[],
            &[
                "file",
                "config",
                "configuration",
                "upload",
                "type",
                "serial",
                "telnet",
                "ssh",
                "console",
            ],
        ),
        command(
            "terminal.cancel-login-sequence",
            "Cancel login sequence",
            Terminal,
            &[],
            &["login", "sequence", "expect", "stop", "abort"],
        ),
        command(
            "terminal.zoom-in",
            "Increase terminal font size",
            Terminal,
            &["Mod+Shift+Equal", "Mod+Equal"],
            &["zoom", "bigger"],
        ),
        command(
            "terminal.zoom-out",
            "Decrease terminal font size",
            Terminal,
            &["Mod+Shift+Minus", "Mod+Minus"],
            &["zoom", "smaller"],
        ),
        command(
            "terminal.zoom-reset",
            "Reset terminal font size",
            Terminal,
            &["Mod+Shift+Digit0", "Mod+Digit0"],
            &["zoom", "default"],
        ),
        // Application
        hidden(command(
            "app.quick-launcher",
            "Open quick launcher",
            App,
            &["Mod+K"],
            &[],
        )),
        command(
            "app.sidebar",
            "Toggle sidebar",
            App,
            &["Mod+B"],
            &["hosts", "sessions", "sidebar", "hide", "show"],
        ),
        command(
            "app.status-bar",
            "Toggle status bar",
            App,
            &[],
            &[
                "status",
                "statistics",
                "cpu",
                "memory",
                "disk",
                "uptime",
                "hide",
                "show",
            ],
        ),
        command(
            "app.hosts-tab",
            "Open hosts tab",
            App,
            &[],
            &[
                "hosts",
                "inventory",
                "cards",
                "table",
                "all hosts",
                "arrange",
                "folders",
            ],
        ),
        command(
            "app.host-monitor",
            "Open host monitor",
            App,
            &[],
            &[
                "monitor",
                "statistics",
                "cpu",
                "memory",
                "disk",
                "network",
                "latency",
                "load",
                "gpu",
                "hosts",
                "fleet",
            ],
        ),
        command(
            "app.focus-mode",
            "Toggle focus mode",
            App,
            &["Mod+Shift+B"],
            &["distraction free", "zen", "fullscreen", "hide chrome"],
        ),
        command(
            "app.scripts",
            "Run a script on hosts…",
            App,
            &[],
            &[
                "script",
                "batch",
                "bulk",
                "run",
                "many hosts",
                "parallel",
                "ansible",
            ],
        ),
        hidden(command(
            "app.settings",
            "Open settings",
            App,
            &["Mod+Comma"],
            &[],
        )),
        command(
            "app.shortcuts",
            "Show keyboard shortcuts",
            App,
            &["Mod+Shift+Slash"],
            &["keys", "bindings", "help", "cheat sheet"],
        ),
    ]);
    commands
}

/// Every command, in catalog order.
pub static KEY_COMMANDS: LazyLock<Vec<KeyCommand>> = LazyLock::new(|| build_commands_for(IS_MAC));

static BY_ID: LazyLock<HashMap<&'static str, &'static KeyCommand>> = LazyLock::new(|| {
    KEY_COMMANDS
        .iter()
        .map(|command| (command.id.as_str(), command))
        .collect()
});

pub fn key_commands() -> &'static [KeyCommand] {
    &KEY_COMMANDS
}

pub fn key_command(id: &str) -> Option<&'static KeyCommand> {
    BY_ID.get(id).copied()
}

#[cfg(test)]
mod tests {
    use muxus_ui::gpui_kit::{Keystroke, Modifiers};

    use super::super::bindings::{BindingIndex, KeybindingOverrides};
    use super::super::chords::{ChordEvent, chord_signature, key_event, parse_chord_on};
    use super::super::keystroke::chord_event;
    use super::*;

    #[test]
    fn ids_are_unique() {
        assert_eq!(BY_ID.len(), KEY_COMMANDS.len());
    }

    #[test]
    fn catalog_matches_the_typescript_table() {
        assert_eq!(KEY_COMMANDS.len(), 67);
        let linux = build_commands_for(false);
        let first = &linux[0];
        assert_eq!(first.id, "pane.split.right");
        assert_eq!(first.title, "Split pane right");
        assert_eq!(
            first.default_chords,
            vec!["Mod+Shift+ArrowRight", "Alt+Shift+Equal"]
        );
        let last = key_command("tab.select.last").unwrap();
        assert_eq!(last.title, "Go to tab 9");
        assert!(!last.palette);
        assert_eq!(
            key_command("app.shortcuts").unwrap().category.label(),
            "Application"
        );
    }

    // ---- Option on macOS (keymap.test.ts) ----

    fn keymap_on(is_mac: bool) -> BindingIndex {
        let commands = Box::leak(build_commands_for(is_mac).into_boxed_slice());
        BindingIndex::for_catalog(commands, &KeybindingOverrides::new(), is_mac)
    }

    fn command_ids(index: &BindingIndex, event: &ChordEvent) -> Vec<String> {
        index
            .commands_for_event(event)
            .iter()
            .map(|command| command.id.clone())
            .collect()
    }

    fn option(key: &str, code: &str) -> ChordEvent {
        key_event(key, code, false, true, false, false)
    }

    fn option_shift(key: &str, code: &str) -> ChordEvent {
        key_event(key, code, false, true, true, false)
    }

    /// The keystroke GPUI reports for an Option chord: the key and the character typed.
    fn option_keystroke(key: &str, key_char: &str, shift: bool) -> Keystroke {
        Keystroke {
            modifiers: Modifiers {
                alt: true,
                shift,
                ..Modifiers::default()
            },
            key: key.into(),
            key_char: Some(key_char.into()),
        }
    }

    #[test]
    fn option_types_the_character_of_the_keyboard_layout_instead_of_selecting_a_tab() {
        let mac = keymap_on(true);
        // British: # is Option+3, € is Option+2.
        assert!(command_ids(&mac, &option("#", "Digit3")).is_empty());
        assert!(command_ids(&mac, &option("€", "Digit2")).is_empty());
        // German: | { } are Option+7, 8 and 9.
        assert!(command_ids(&mac, &option("|", "Digit7")).is_empty());
        assert!(command_ids(&mac, &option("{", "Digit8")).is_empty());
        assert!(command_ids(&mac, &option("}", "Digit9")).is_empty());
        // French: { is Option+( on the 5 key.
        assert!(command_ids(&mac, &option("{", "Digit5")).is_empty());
        // US: ± and — are Option+Shift on = and -.
        assert!(command_ids(&mac, &option_shift("±", "Equal")).is_empty());
        assert!(command_ids(&mac, &option_shift("—", "Minus")).is_empty());
    }

    #[test]
    fn option_digits_from_gpui_reach_the_terminal_on_british_and_german_layouts() {
        let mac = keymap_on(true);
        // Option+3, 5, 6, 7, 8, 9 on British and German Mac layouts.
        for (key, typed) in [
            ("3", "#"),
            ("5", "["),
            ("6", "]"),
            ("7", "|"),
            ("8", "{"),
            ("9", "}"),
        ] {
            let event = chord_event(&option_keystroke(key, typed, false)).unwrap();
            assert!(
                command_ids(&mac, &event).is_empty(),
                "Option+{key} → {typed}"
            );
        }
        // GPUI reports Option+Shift+= as "+" without Shift.
        let plus_minus = chord_event(&option_keystroke("+", "±", false)).unwrap();
        assert!(command_ids(&mac, &plus_minus).is_empty());
    }

    #[test]
    fn selects_numbered_tabs_with_command_on_macos() {
        let mac = keymap_on(true);
        let command = |digit: u8| {
            let code = format!("Digit{digit}");
            command_ids(
                &mac,
                &key_event(&digit.to_string(), &code, false, false, false, true),
            )
        };
        assert_eq!(command(3), ["tab.select.3"]);
        assert_eq!(command(9), ["tab.select.last"]);
        let commands = build_commands_for(true);
        let select_3 = commands
            .iter()
            .find(|command| command.id == "tab.select.3")
            .unwrap();
        assert_eq!(select_3.default_chords, ["Mod+Digit3"]);
    }

    #[test]
    fn no_macos_default_chord_shadows_a_typed_character() {
        // Keys Option cannot turn into a character.
        let characterless = regex::Regex::new(
            r"^(Arrow|Page|Home$|End$|Enter$|Tab$|Escape$|Backspace$|Delete$|Insert$|F\d)",
        )
        .unwrap();
        let shadowing: Vec<String> = build_commands_for(true)
            .iter()
            .flat_map(|command| command.default_chords.clone())
            .filter(|text| {
                let chord = parse_chord_on(text, true).unwrap();
                chord.alt && !chord.ctrl && !chord.meta && !characterless.is_match(&chord.code)
            })
            .collect();
        assert!(shadowing.is_empty(), "{shadowing:?}");
    }

    #[test]
    fn keeps_the_alt_row_and_the_alt_shift_splits_on_windows_and_linux() {
        let other = keymap_on(false);
        let command_ids = |text: &str| -> Vec<String> {
            let chord = parse_chord_on(text, false).unwrap();
            other
                .get(&chord_signature(&chord))
                .iter()
                .map(|command| command.id.clone())
                .collect()
        };
        assert_eq!(command_ids("Alt+Digit3"), ["tab.select.3"]);
        assert_eq!(command_ids("Alt+Shift+Equal"), ["pane.split.right"]);
        assert_eq!(command_ids("Alt+Shift+Minus"), ["pane.split.down"]);
    }

    /// `keymap.test.ts` (tab arrangement) and `save-output.test.ts`: unbound, and listed in
    /// the launcher.
    #[test]
    fn the_arrange_and_save_output_commands_are_unbound_and_listed() {
        for id in ["pane.tile.vertical", "pane.tile.horizontal", "pane.tabs"] {
            let command = key_command(id).unwrap();
            assert_eq!(command.category, CommandCategory::Panes, "{id}");
            assert!(command.default_chords.is_empty(), "{id}");
            assert!(command.palette, "{id}");
        }
        for id in ["terminal.save-output", "terminal.save-output-html"] {
            let command = key_command(id).unwrap();
            assert!(command.default_chords.is_empty(), "{id}");
            assert!(command.palette, "{id}");
            assert!(command.keywords.iter().any(|word| word == "export"), "{id}");
        }
    }
}
