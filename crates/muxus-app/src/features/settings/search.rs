//! Settings search (`client/src/settings-search.ts`): an index of every
//! setting row and every group that holds a list or a form, with extra words
//! to find them by, and the ranking that searches it.
//!
//! The labels match what the sections show, so choosing a result can scroll
//! to it and outline it; a test reads the settings views and fails when a row
//! or group is missing from the index.

use std::sync::LazyLock;

use regex::Regex;
use unicode_normalization::UnicodeNormalization;

use super::section::SettingsSection;
use crate::keymap::commands::key_commands;

/// Whether a result is a row or the group itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum EntryKind {
    #[default]
    Row,
    Group,
}

/// Settings that only exist in the desktop app, on Windows, or on a Mac keyboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Only {
    Desktop,
    Windows,
    Mac,
}

/// One searchable setting: a row in a Settings section, or a group whose
/// content is a list or a form rather than rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SettingsSearchEntry {
    pub section: SettingsSection,
    /// The row's label, or the group's title (without its "· count" suffix).
    pub label: &'static str,
    /// The group the row sits in, shown beside the result.
    pub group: Option<&'static str>,
    pub kind: EntryKind,
    /// The row's own label where the result needs more context than it gives, e.g. "Items".
    pub row: Option<&'static str>,
    /// Other words people look for it by.
    pub keywords: &'static [&'static str],
    pub only: Option<Only>,
}

impl SettingsSearchEntry {
    /// The label the section shows, which a pick outlines (`entry.row ?? entry.label`).
    pub fn focus_label(&self) -> &'static str {
        self.row.unwrap_or(self.label)
    }

    /// `entryKey`: unique among everything search looks through.
    pub fn key(&self) -> String {
        let kind = match self.kind {
            EntryKind::Row => "row",
            EntryKind::Group => "group",
        };
        format!("{}:{kind}:{}", self.section.id(), self.label)
    }
}

const fn row(
    section: SettingsSection,
    group: &'static str,
    label: &'static str,
    keywords: &'static [&'static str],
) -> SettingsSearchEntry {
    SettingsSearchEntry {
        section,
        label,
        group: Some(group),
        kind: EntryKind::Row,
        row: None,
        keywords,
        only: None,
    }
}

const fn group(
    section: SettingsSection,
    label: &'static str,
    keywords: &'static [&'static str],
) -> SettingsSearchEntry {
    SettingsSearchEntry {
        section,
        label,
        group: None,
        kind: EntryKind::Group,
        row: None,
        keywords,
        only: None,
    }
}

const fn only(entry: SettingsSearchEntry, only: Only) -> SettingsSearchEntry {
    SettingsSearchEntry {
        only: Some(only),
        ..entry
    }
}

use SettingsSection::{
    About, Appearance, Data, Highlighting, Input, Keyboard, LocalShells, Logging, Passwords, Rex,
    Sidebar, Ssh, Tabs, Terminal,
};

/// `SETTINGS_SEARCH_INDEX`, in Settings order. The Theme row is also found by the names of
/// the window themes (`ALL_APP_THEMES`).
///
/// One difference from the TypeScript index, because the page differs: Display has no
/// "GPU renderer (WebGL)" row (its group is "Buffer").
pub static SETTINGS_SEARCH_INDEX: &[SettingsSearchEntry] = &[
    // Appearance
    row(
        Appearance,
        "Window",
        "Theme",
        &[
            "dark mode",
            "light mode",
            "system",
            "appearance",
            "Light",
            "Cloud",
            "Linen",
            "Latte",
            "Dark",
            "Fjord",
            "Dracula",
            "Nord",
        ],
    ),
    row(
        Appearance,
        "Window",
        "Interface scale",
        &["zoom", "ui size", "scaling", "bigger", "smaller"],
    ),
    row(
        Appearance,
        "Layout",
        "Sidebar",
        &[
            "left",
            "right",
            "position",
            "dock",
            "rail",
            "hosts",
            "file browser",
        ],
    ),
    row(
        Appearance,
        "Layout",
        "Command bar",
        &["command buttons", "top", "bottom", "position"],
    ),
    row(
        Appearance,
        "Status bar",
        "Show status bar",
        &["cpu", "memory", "disk", "uptime", "statistics"],
    ),
    SettingsSearchEntry {
        row: Some("Items"),
        ..row(
            Appearance,
            "Status bar",
            "Status bar items",
            &[
                "cpu", "memory", "disk", "load", "network", "uptime", "users",
            ],
        )
    },
    // Tabs & panes
    row(
        Tabs,
        "Tabs",
        "Use one tab strip for all panes",
        &[
            "group tabs",
            "host",
            "target",
            "session",
            "groups",
            "layout",
            "rex",
            "tmux",
        ],
    ),
    row(
        Tabs,
        "Tabs",
        "Confirm before closing a live terminal",
        &[
            "close tab",
            "live session",
            "warning",
            "prompt",
            "shell",
            "ssh",
        ],
    ),
    row(
        Tabs,
        "Tabs",
        "Confirm before closing a desktop or device connection",
        &[
            "close tab",
            "warning",
            "prompt",
            "disconnect",
            "rdp",
            "vnc",
            "gnmi",
            "netconf",
            "serial",
            "telnet",
            "desktop",
        ],
    ),
    row(
        Tabs,
        "Tabs",
        "Close the tab when its shell exits",
        &["exit", "logout", "ctrl+d", "close tab", "session ended"],
    ),
    row(
        Tabs,
        "Tabs",
        "Show program status on tabs",
        &["osc 7501", "agent", "working", "waiting", "done", "busy"],
    ),
    row(Tabs, "Tabs", "Show tab numbers", &["numbered tabs", "alt"]),
    row(
        Tabs,
        "Split panes",
        "New splits continue the current session",
        &["split", "pane", "same host"],
    ),
    row(
        Tabs,
        "Split panes",
        "Dim inactive panes",
        &["fade", "focus", "unfocused"],
    ),
    row(
        Tabs,
        "Split panes",
        "Dimming strength",
        &["fade", "opacity"],
    ),
    row(
        Tabs,
        "Split panes",
        "Outline the focused pane",
        &["border", "highlight", "active pane"],
    ),
    // Sidebar & files
    row(
        Sidebar,
        "Hosts",
        "Open hosts with",
        &["single click", "double-click", "sidebar", "sessions"],
    ),
    row(
        Sidebar,
        "Hosts",
        "Find containers, clusters and VMs",
        &[
            "docker",
            "podman",
            "kubernetes",
            "containerlab",
            "proxmox",
            "libvirt",
            "virsh",
            "discover",
            "badges",
        ],
    ),
    row(
        Sidebar,
        "Hosts",
        "Refresh containers, clusters and VMs",
        &[
            "docker",
            "kubernetes",
            "containerlab",
            "interval",
            "poll",
            "update",
        ],
    ),
    row(
        Sidebar,
        "File browser",
        "Open files and folders with",
        &[
            "single click",
            "double-click",
            "sftp",
            "files",
            "editor",
            "preview",
        ],
    ),
    row(
        Sidebar,
        "Nokia SR configs",
        "Check SR OS and SR Linux configs",
        &[
            "nokia",
            "sros",
            "sr linux",
            "srlinux",
            "md-cli",
            "yang",
            "srpls",
            "language server",
            "lsp",
            "completion",
            "config",
            "validate",
        ],
    ),
    row(
        Sidebar,
        "Nokia SR configs",
        "Downloaded for checking",
        &[
            "nokia",
            "yang models",
            "srpls",
            "download",
            "disk space",
            "remove",
        ],
    ),
    row(
        Sidebar,
        "Source control",
        "Show source control",
        &[
            "git",
            "repository",
            "changes",
            "diff",
            "branch",
            "scm",
            "vcs",
        ],
    ),
    row(
        Sidebar,
        "Source control",
        "Read repositories on SSH hosts",
        &["git", "remote", "ssh", "repository"],
    ),
    row(
        Sidebar,
        "Source control",
        "Refresh source control",
        &["git", "interval", "poll", "update", "status"],
    ),
    row(
        Sidebar,
        "Source control",
        "Hosts without source control",
        &["git", "turn off", "disable", "host"],
    ),
    // Keyboard
    only(
        row(
            Keyboard,
            "Terminal input",
            "Option key",
            &[
                "meta",
                "alt",
                "option as meta",
                "escape",
                "readline",
                "word",
                "special characters",
                "keyboard layout",
            ],
        ),
        Only::Mac,
    ),
    // Display
    row(
        Terminal,
        "Terminal colors",
        "Light terminal theme",
        &["color scheme", "palette", "colours"],
    ),
    row(
        Terminal,
        "Terminal colors",
        "Dark terminal theme",
        &["color scheme", "palette", "colours"],
    ),
    row(
        Terminal,
        "Terminal colors",
        "Text color",
        &["foreground", "font color", "colour"],
    ),
    row(Terminal, "Terminal colors", "Background color", &["colour"]),
    group(
        Terminal,
        "Custom color schemes",
        &[
            "import",
            "iterm2",
            "itermcolors",
            "windows terminal",
            "palette",
            "colours",
        ],
    ),
    row(
        Terminal,
        "Terminal font",
        "Font family",
        &["typeface", "monospace", "jetbrains mono"],
    ),
    row(
        Terminal,
        "Terminal font",
        "Font size",
        &["text size", "zoom", "bigger", "smaller"],
    ),
    row(
        Terminal,
        "Terminal font",
        "Line height",
        &["spacing", "line spacing"],
    ),
    row(
        Terminal,
        "Cursor",
        "Cursor style",
        &["block", "underline", "bar", "caret"],
    ),
    row(Terminal, "Cursor", "Blinking cursor", &["blink", "caret"]),
    row(
        Terminal,
        "Buffer",
        "Scrollback lines",
        &["history", "buffer", "lines kept"],
    ),
    // Input & clipboard
    row(
        Input,
        "Clipboard & mouse",
        "Right-click",
        &["paste", "context menu", "mouse"],
    ),
    row(
        Input,
        "Clipboard & mouse",
        "Middle-click",
        &["paste", "selection", "mouse wheel", "mouse"],
    ),
    row(
        Input,
        "Clipboard & mouse",
        "Open terminal links",
        &["url", "hyperlink", "click", "file paths"],
    ),
    row(
        Input,
        "Clipboard & mouse",
        "Copy on select",
        &["selection", "clipboard", "putty"],
    ),
    row(
        Input,
        "Clipboard & mouse",
        "Allow terminal clipboard writes (OSC 52)",
        &["tmux", "zellij", "clipboard"],
    ),
    row(
        Input,
        "Clipboard & mouse",
        "Confirm multiline pastes",
        &["paste warning", "paste preview"],
    ),
    row(
        Input,
        "Clipboard & mouse",
        "Confirm pastes with look-alike characters",
        &["smart quotes", "no-break space", "unicode", "paste warning"],
    ),
    row(
        Input,
        "Paste pacing",
        "Delay after each line",
        &["paste delay", "slow paste", "console", "network device"],
    ),
    row(
        Input,
        "Paste pacing",
        "Delay after each character",
        &["paste delay", "slow paste", "typing speed"],
    ),
    // Highlighting
    group(
        Highlighting,
        "Global rules",
        &["keyword", "regex", "color", "highlight"],
    ),
    group(
        Highlighting,
        "Reusable profiles",
        &["nokia", "sr os", "sr linux", "keyword", "highlight"],
    ),
    // Local shells
    row(
        LocalShells,
        "Default",
        "Default profile",
        &["local terminal", "shell"],
    ),
    row(
        LocalShells,
        "Default",
        "Automatic shell",
        &["bash", "zsh", "powershell", "cmd", "shell"],
    ),
    group(
        LocalShells,
        "Saved profiles",
        &[
            "shell profile",
            "powershell",
            "command prompt",
            "wsl",
            "startup commands",
            "arguments",
        ],
    ),
    only(
        group(
            LocalShells,
            "WSL distributions",
            &["ubuntu", "debian", "linux"],
        ),
        Only::Windows,
    ),
    only(
        row(
            LocalShells,
            "WSL distributions",
            "List installed distributions",
            &["wsl", "ubuntu"],
        ),
        Only::Windows,
    ),
    // SSH
    row(
        Ssh,
        "New hosts",
        "Save new SSH hosts in",
        &["openssh", "ssh config", "storage"],
    ),
    row(
        Ssh,
        "Connecting",
        "Show a summary when an SSH session connects",
        &["cipher", "encryption", "connection info"],
    ),
    row(
        Ssh,
        "Connecting",
        "SSH keepalive interval",
        &["serveraliveinterval", "timeout", "idle", "firewall", "nat"],
    ),
    row(
        Ssh,
        "Staying connected",
        "Automatically reconnect remote sessions",
        &["auto reconnect", "redial", "workspace restore"],
    ),
    row(
        Ssh,
        "X11 forwarding",
        "Enable X11 forwarding",
        &["x server", "xquartz", "vcxsrv", "display"],
    ),
    row(
        Ssh,
        "X11 forwarding",
        "Forward X11 by default",
        &["forwardx11", "display"],
    ),
    only(
        row(
            Ssh,
            "X11 forwarding",
            "Share the clipboard with X11 apps",
            &["clipboard", "copy", "paste"],
        ),
        Only::Windows,
    ),
    only(
        row(
            Ssh,
            "Links",
            "SSH links",
            &["ssh://", "url handler", "default app", "protocol"],
        ),
        Only::Desktop,
    ),
    only(
        row(
            Ssh,
            "Links",
            "Telnet links",
            &["telnet://", "url handler", "default app", "protocol"],
        ),
        Only::Desktop,
    ),
    // Rex & tmux
    row(
        Rex,
        "Sessions",
        "Monitor Rex and tmux on all listed hosts",
        &[
            "rex",
            "tmux",
            "background",
            "connect",
            "sidebar",
            "stay connected",
            "multiplexer",
        ],
    ),
    row(
        Rex,
        "Sessions",
        "New terminals",
        &[
            "rex",
            "tmux",
            "default",
            "normal",
            "ask",
            "plus",
            "new session",
            "new terminal",
            "local terminal",
            "persistent",
            "multiplexer",
        ],
    ),
    row(
        Rex,
        "Sessions",
        "Close button on tabs and panes",
        &[
            "rex",
            "tmux",
            "detach",
            "end terminal",
            "close tab",
            "close pane",
            "ask every time",
            "×",
        ],
    ),
    row(
        Rex,
        "Sessions",
        "Confirm before ending a Rex or tmux session or terminal",
        &[
            "rex",
            "tmux",
            "confirm",
            "ask",
            "end session",
            "close terminal",
            "don’t ask again",
            "warning",
        ],
    ),
    row(
        Rex,
        "Opening links",
        "Links programs ask to open",
        &[
            "rex", "rex open", "browser", "url", "link", "sign in", "login", "oauth", "forward",
            "port", "ask",
        ],
    ),
    // Passwords
    row(
        Passwords,
        "Vault",
        "Password vault",
        &["master password", "encryption", "credentials", "keychain"],
    ),
    row(
        Passwords,
        "Vault",
        "Remember passwords by default",
        &["save password"],
    ),
    row(
        Passwords,
        "Vault",
        "Ask for the master password",
        &["unlock", "startup"],
    ),
    row(Passwords, "Vault", "Master password", &["change password"]),
    row(
        Passwords,
        "Vault",
        "Delete the vault",
        &["reset", "forgot password", "remove"],
    ),
    group(
        Passwords,
        "Password managers",
        &[
            "keepass",
            "keepassxc",
            "kdbx",
            "1password",
            "bitwarden",
            "vaultwarden",
            "proton pass",
            "lastpass",
            "dashlane",
            "pass",
            "gopass",
            "external",
        ],
    ),
    SettingsSearchEntry {
        group: Some("Vault"),
        ..group(
            Passwords,
            "Secrets",
            &["enable password", "sudo", "pin", "send secret"],
        )
    },
    SettingsSearchEntry {
        group: Some("Vault"),
        ..group(
            Passwords,
            "Saved SSH passwords",
            &["credentials", "remembered passwords"],
        )
    },
    // History & logging
    row(
        Logging,
        "Terminal history",
        "Restore terminal history",
        &["scrollback", "restore", "output"],
    ),
    group(
        Logging,
        "Default policy",
        &[
            "record",
            "log sessions",
            "session history",
            "input",
            "rotate",
            "retain",
        ],
    ),
    group(Logging, "Local terminals", &["local logging", "record"]),
    group(
        Logging,
        "Log files",
        &["log folder", "file name", "text log", "directory"],
    ),
    row(
        Logging,
        "Log files",
        "Show timestamps (UTC)",
        &["time", "log file"],
    ),
    group(
        Logging,
        "Storage & retention",
        &[
            "history location",
            "quota",
            "disk space",
            "maximum age",
            "cleanup",
        ],
    ),
    row(
        Logging,
        "Storage & retention",
        "Current usage",
        &["disk space", "history size"],
    ),
    // Backup & import
    row(
        Data,
        "Backup & restore",
        "Back up your setup",
        &["export", "backup", "settings file"],
    ),
    row(
        Data,
        "Backup & restore",
        "Restore a backup",
        &["import", "backup"],
    ),
    row(
        Data,
        "Export",
        "OpenSSH config",
        &["ssh_config", "export hosts"],
    ),
    row(
        Data,
        "Import from other clients",
        "MobaXterm",
        &["import hosts", "import sessions", "migrate"],
    ),
    row(
        Data,
        "Import from other clients",
        "SecureCRT",
        &["import hosts", "import sessions", "migrate", "button bar"],
    ),
    group(
        Data,
        "Shared hosts",
        &[
            "link",
            "url",
            "subscribe",
            "shared sessions",
            "lab",
            "team",
            "mobaxterm",
            "mxtsessions",
            "auto update",
            "sync",
        ],
    ),
    // About
    row(
        About,
        "Updates",
        "Notify me when a new version is available",
        &["update", "upgrade", "release"],
    ),
    row(
        About,
        "Updates",
        "Update check",
        &["update", "upgrade", "version"],
    ),
    group(
        About,
        "This installation",
        &["version", "diagnostics", "platform"],
    ),
    row(
        About,
        "Troubleshooting",
        "Capture verbose diagnostic logs",
        &["debug mode", "logging", "troubleshoot"],
    ),
    row(
        About,
        "Troubleshooting",
        "Application log",
        &["view logs", "export logs", "main.log", "bug report"],
    ),
    row(
        About,
        "Made by",
        "FloSch",
        &["author", "github", "source code"],
    ),
    row(
        About,
        "Made by",
        "Support Muxus",
        &["donate", "sponsor", "coffee"],
    ),
];

/// The groups of Settings → Keyboard that list fixed gestures rather than commands.
pub const SHORTCUT_GESTURES_TITLE: &str = "Mouse and other gestures";
pub const SHORTCUT_EDITOR_TITLE: &str = "File editor";

const SHORTCUT_WORDS: [&str; 5] = ["shortcut", "keybinding", "hotkey", "chord", "key"];

/// `SHORTCUT_SEARCH_ENTRIES`: every command of the keymap as a row of Settings → Keyboard,
/// so search finds "split right" or "zoom pane" and opens its chord. Kept apart from the
/// written index: the rows come from the keymap, not from the settings views.
pub fn shortcut_search_entries() -> &'static [SettingsSearchEntry] {
    static ENTRIES: LazyLock<Vec<SettingsSearchEntry>> = LazyLock::new(|| {
        // The keymap is built once and lives as long as the process: so do its words here.
        fn keep(text: &str) -> &'static str {
            Box::leak(text.to_owned().into_boxed_str())
        }
        let mut entries: Vec<SettingsSearchEntry> = key_commands()
            .iter()
            .map(|command| {
                let keywords: Vec<&'static str> = SHORTCUT_WORDS
                    .into_iter()
                    .chain(command.keywords.iter().map(|keyword| keep(keyword)))
                    .collect();
                row(
                    Keyboard,
                    command.category.label(),
                    keep(&command.title),
                    Box::leak(keywords.into_boxed_slice()),
                )
            })
            .collect();
        entries.push(group(
            Keyboard,
            SHORTCUT_GESTURES_TITLE,
            &["mouse", "click", "scroll", "drag"],
        ));
        entries.push(group(
            Keyboard,
            SHORTCUT_EDITOR_TITLE,
            &["monaco", "save", "find", "replace", "go to line", "format"],
        ));
        entries
    });
    &ENTRIES
}

/// `ALL_SETTINGS_SEARCH_ENTRIES`: what Settings search looks through, the written index and
/// then the keymap.
pub fn all_settings_search_entries() -> &'static [SettingsSearchEntry] {
    static ENTRIES: LazyLock<Vec<SettingsSearchEntry>> = LazyLock::new(|| {
        SETTINGS_SEARCH_INDEX
            .iter()
            .chain(shortcut_search_entries())
            .copied()
            .collect()
    });
    &ENTRIES
}

/// Where search runs: settings that do not exist there are left out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SettingsSearchContext {
    pub desktop: bool,
    /// The keyboard is a Mac's, wherever the backend runs.
    pub mac: bool,
    /// The backend's platform, e.g. "win32"; unknown until the app info arrives.
    pub platform: Option<String>,
}

static DIACRITIC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\p{Diacritic}").unwrap());
static NOT_LETTER_OR_NUMBER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[^\p{L}\p{N}]+").unwrap());

fn normalize(text: &str) -> String {
    let decomposed: String = text.nfd().collect();
    DIACRITIC.replace_all(&decomposed, "").to_lowercase()
}

/// "OSC 52" and "osc52", "X11" and "x 11" find the same setting.
fn squash(text: &str) -> String {
    NOT_LETTER_OR_NUMBER.replace_all(text, "").into_owned()
}

fn contains(field: &str, word: &str) -> bool {
    if field.contains(word) {
        return true;
    }
    let squashed = squash(word);
    !squashed.is_empty() && squash(field).contains(&squashed)
}

fn starts_word(field: &str, word: &str) -> bool {
    field.starts_with(word)
        || field.contains(&format!(" {word}"))
        || field.contains(&format!("({word}"))
}

/// Lower is better; `None` when some word of the query matches nowhere.
fn rank(entry: &SettingsSearchEntry, query: &str, words: &[&str]) -> Option<u8> {
    let label = normalize(entry.label);
    let mut fields = vec![
        label.clone(),
        normalize(entry.group.unwrap_or_default()),
        normalize(entry.row.unwrap_or_default()),
        normalize(entry.section.label()),
    ];
    fields.extend(entry.keywords.iter().map(|keyword| normalize(keyword)));
    if !words
        .iter()
        .all(|word| fields.iter().any(|field| contains(field, word)))
    {
        return None;
    }
    if label.starts_with(query) {
        return Some(0);
    }
    if words.iter().all(|word| starts_word(&label, word)) {
        return Some(1);
    }
    if words.iter().all(|word| contains(&label, word)) {
        return Some(2);
    }
    Some(3)
}

/// Settings matching every word of `query`, best match first, then in Settings order.
pub fn search_settings(
    query: &str,
    context: &SettingsSearchContext,
) -> Vec<&'static SettingsSearchEntry> {
    search_entries(query, context, SETTINGS_SEARCH_INDEX)
}

/// [`search_settings`] over any index.
pub fn search_entries<'a>(
    query: &str,
    context: &SettingsSearchContext,
    entries: &'a [SettingsSearchEntry],
) -> Vec<&'a SettingsSearchEntry> {
    let normalized = normalize(query)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let words: Vec<&str> = normalized.split(' ').filter(|w| !w.is_empty()).collect();
    if words.is_empty() {
        return Vec::new();
    }
    let mut ranked: Vec<(u8, &SettingsSearchEntry)> = entries
        .iter()
        .filter(|entry| match entry.only {
            Some(Only::Desktop) => context.desktop,
            Some(Only::Windows) => context.platform.as_deref() == Some("win32"),
            Some(Only::Mac) => context.mac,
            None => true,
        })
        .filter_map(|entry| rank(entry, &normalized, &words).map(|rank| (rank, entry)))
        .collect();
    // Stable: equal ranks keep Settings order.
    ranked.sort_by_key(|(rank, _)| *rank);
    ranked.into_iter().map(|(_, entry)| entry).collect()
}

/// The label a search result outlines: a group title drops its "· count" suffix.
pub fn settings_title_key(title: &str) -> &str {
    match title.find(" \u{b7} ") {
        Some(at) => &title[..at],
        None => title,
    }
}

/// The setting picked in search: the row label or group title to bring into
/// view (`SettingsFocusTarget`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsFocusTarget {
    pub label: String,
    pub kind: EntryKind,
    /// The group of a row, which stands in for it where the row is not shown.
    pub group: Option<&'static str>,
    /// Changes on every pick, so picking the same setting again outlines it again.
    pub nonce: u64,
}

#[cfg(test)]
mod tests;
