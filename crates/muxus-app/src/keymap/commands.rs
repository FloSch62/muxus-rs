//! The keyboard command catalog (port of `client/src/keymap/commands.ts`).
//!
//! The TypeScript commands carry their own `run` closures. Here a command is
//! data, and running one is a dispatch on its id: [`super::run`] performs the
//! ones that only touch the tabs store, and the UI performs the rest
//! (dialogs, the terminal, preferences).

use std::collections::HashMap;
use std::sync::LazyLock;

use muxus_term::special_keys::{SPECIAL_KEYS, SpecialKey, special_key};

use super::chords::IS_MAC;
use crate::state::workspace_layout::PaneDirection;

/// True where the windowing system lets a program keep its window on top (CAN_STAY_ON_TOP):
/// on Windows, on macOS and under X11. Wayland has no request for it, so there the command
/// is left out, as the client leaves it out. Decided once, for the display GPUI shows the
/// windows of this process through.
pub fn can_stay_on_top() -> bool {
    static CAN: LazyLock<bool> = LazyLock::new(|| {
        can_stay_on_top_on(
            cfg!(any(target_os = "linux", target_os = "freebsd")),
            &display_backend(),
        )
    });
    *CAN
}

/// [`can_stay_on_top`] for a system and its display backend (`canStayOnTop` of
/// `electron/src/always-on-top.ts`). A Linux process without a display has no window to
/// keep anywhere.
pub fn can_stay_on_top_on(linux: bool, display_backend: &str) -> bool {
    muxus_os::window_level::can_stay_on_top(linux, display_backend)
        && (!linux || display_backend == "x11")
}

/// The display backend GPUI chooses on Linux, in the words Electron has for it (`wayland`,
/// `x11`); `headless` without a display, and nothing on the other systems.
fn display_backend() -> String {
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    {
        muxus_ui::gpui_kit::guess_compositor().to_ascii_lowercase()
    }
    #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
    {
        String::new()
    }
}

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

impl KeyCommand {
    /// One literal control character, shared with the terminal's special key menu
    /// (specialKey): such a command runs once per key press.
    pub fn special_key(&self) -> Option<&'static SpecialKey> {
        special_key(&self.id)
    }
}

/// Chords only offered where Command is the modifier: Ctrl belongs to the shell.
fn mac_only(is_mac: bool, chord: String) -> Vec<String> {
    if is_mac { vec![chord] } else { Vec::new() }
}

/// Chords on Alt alone over a character key. On macOS that is Option, which
/// types with it: # is Option+3 on a British keyboard, { } | are Option+8, 9
/// and 7 on a German one. A default there would take the character away.
fn except_mac(is_mac: bool, chord: &str) -> Vec<String> {
    if is_mac {
        Vec::new()
    } else {
        vec![chord.to_owned()]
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

/// ALWAYS_ON_TOP_COMMAND: only in the catalog where the window can stay on top.
fn always_on_top_command() -> KeyCommand {
    command(
        "app.always-on-top",
        "Toggle always on top",
        CommandCategory::App,
        &[],
        &[
            "window",
            "pin",
            "float",
            "topmost",
            "above",
            "in front",
            "foreground",
        ],
    )
}

/// A command that sends one of the terminal's special keys.
fn special_key_command(key: &SpecialKey) -> KeyCommand {
    let mut keywords = vec!["send special key".to_owned(), key.description.to_owned()];
    keywords.extend(key.keywords.iter().map(|keyword| (*keyword).to_owned()));
    KeyCommand {
        id: key.id.into(),
        title: format!("Send {}", key.label),
        category: CommandCategory::Terminal,
        default_chords: Vec::new(),
        keywords,
        palette: true,
        in_editor: false,
        types_into_session: true,
    }
}

/// The catalog as one platform sees it: Mod and the macOS-only chords follow is_mac, and
/// the windows of the platform can, or cannot, stay on top.
pub(crate) fn build_commands_on(is_mac: bool, can_stay_on_top: bool) -> Vec<KeyCommand> {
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
            "Maximize pane / restore panes",
            Panes,
            &["Mod+Shift+Z"],
            &["zoom", "layout", "fullscreen", "expand", "tmux"],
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
            "Gather tabs into one pane",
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
            "tab-view.new",
            "New tab view",
            Tabs,
            &[],
            &[
                "split tabs",
                "row of tabs",
                "side by side",
                "column",
                "second strip",
            ],
        ),
        command(
            "tab-view.split",
            "Split tab view",
            Tabs,
            &[],
            &[
                "split tabs",
                "row of tabs",
                "side by side",
                "column",
                "same host",
            ],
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
                "send special key",
                "break",
                "serial",
                "telnet",
                "console",
                "rommon",
                "sysrq",
                "openboot",
            ],
        ),
    ]);
    commands.extend(SPECIAL_KEYS.iter().map(special_key_command));
    commands.extend([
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
        // Ctrl+B is tmux's prefix and moves back a character in every shell.
        command(
            "app.sidebar",
            "Toggle sidebar",
            App,
            &[if is_mac { "Mod+B" } else { "Ctrl+Alt+B" }],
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
                "sessions",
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
    ]);
    if can_stay_on_top {
        commands.push(always_on_top_command());
    }
    commands.extend([
        command(
            "app.scripts",
            "Run a script on hosts…",
            App,
            &[],
            &[
                "scripts",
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
pub static KEY_COMMANDS: LazyLock<Vec<KeyCommand>> =
    LazyLock::new(|| build_commands_on(IS_MAC, can_stay_on_top()));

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
    use super::*;

    #[test]
    fn ids_are_unique() {
        assert_eq!(BY_ID.len(), KEY_COMMANDS.len());
    }

    #[test]
    fn catalog_matches_the_typescript_table() {
        let commands = build_commands_on(false, false);
        assert_eq!(commands.len(), 75);
        let first = &commands[0];
        assert_eq!(first.id, "pane.split.right");
        assert_eq!(first.title, "Split pane right");
        assert_eq!(
            first.default_chords,
            vec!["Mod+Shift+ArrowRight", "Alt+Shift+Equal"]
        );
        let ids: Vec<&str> = commands.iter().map(|command| command.id.as_str()).collect();
        let after = |id: &str| ids[ids.iter().position(|other| *other == id).unwrap() + 1];
        assert_eq!(after("pane.equalize"), "pane.tile.vertical");
        assert_eq!(after("pane.tabs"), "pane.close");
        assert_eq!(after("tab.new"), "tab-view.new");
        assert_eq!(after("tab-view.split"), "tab.duplicate");
        assert_eq!(after("terminal.clear"), "terminal.save-output");
        assert_eq!(after("terminal.send-break"), "terminal.send-ctrl-c");
        assert_eq!(after("terminal.send-escape"), "terminal.send-text-file");
        assert_eq!(after("app.status-bar"), "app.hosts-tab");
        assert_eq!(after("app.host-monitor"), "app.focus-mode");
        assert_eq!(after("app.focus-mode"), "app.scripts");
        let last = key_command("tab.select.last").unwrap();
        assert_eq!(last.title, "Go to tab 9");
        assert!(!last.palette);
        assert_eq!(
            key_command("app.shortcuts").unwrap().category.label(),
            "Application"
        );
    }

    #[test]
    fn special_keys_are_commands_that_type_into_the_session() {
        let commands = build_commands_on(false, false);
        let interrupt = commands
            .iter()
            .find(|command| command.id == "terminal.send-ctrl-c")
            .unwrap();
        assert_eq!(interrupt.title, "Send Ctrl+C");
        assert_eq!(
            interrupt.keywords,
            ["send special key", "Interrupt", "^C", "cancel", "SIGINT"]
        );
        assert!(interrupt.types_into_session);
        assert!(interrupt.default_chords.is_empty());
        assert!(interrupt.special_key().is_some());
        let send_break = commands
            .iter()
            .find(|command| command.id == "terminal.send-break")
            .unwrap();
        assert!(send_break.special_key().is_none());
        assert_eq!(send_break.keywords[0], "send special key");
    }

    /// tests/unit/electron/always-on-top.test.ts: where a window can stay on top.
    #[test]
    fn a_window_can_stay_on_top_everywhere_but_on_wayland() {
        assert!(can_stay_on_top_on(false, ""));
        assert!(can_stay_on_top_on(true, "x11"));
        assert!(!can_stay_on_top_on(true, "wayland"));
        // Not in the TypeScript: without a display there is no window at all.
        assert!(!can_stay_on_top_on(true, "headless"));
        // The table follows the display of this process.
        assert_eq!(
            key_command("app.always-on-top").is_some(),
            can_stay_on_top()
        );
    }

    /// tests/unit/client/always-on-top.test.ts: the command half.
    #[test]
    fn always_on_top_is_left_out_where_the_window_cannot_stay_on_top() {
        let without = build_commands_on(false, false);
        assert!(
            !without
                .iter()
                .any(|command| command.id == "app.always-on-top")
        );
        let with = build_commands_on(false, true);
        let position = with
            .iter()
            .position(|command| command.id == "app.always-on-top")
            .unwrap();
        assert_eq!(with[position].title, "Toggle always on top");
        assert_eq!(with[position].category.label(), "Application");
        assert!(with[position].default_chords.is_empty());
        assert_eq!(with[position - 1].id, "app.focus-mode");
        assert_eq!(with[position + 1].id, "app.scripts");
    }

    #[test]
    fn tab_arrangement_is_unbound_and_listed_in_the_launcher() {
        for id in ["pane.tile.vertical", "pane.tile.horizontal", "pane.tabs"] {
            let command = key_command(id).unwrap();
            assert_eq!(command.category, CommandCategory::Panes, "{id}");
            assert!(command.default_chords.is_empty(), "{id}");
            assert!(command.palette, "{id}");
        }
    }
}
