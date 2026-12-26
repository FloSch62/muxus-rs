//! The keys the terminal menu's "Send special key" sends (port of the pure half of
//! `client/src/terminal/special-keys.ts`; the commands and the per-tab dispatch live in the app).

use muxus_core::protocol::ProfileKind;

/// The key names describe the bytes sent, independently of the user's shortcuts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpecialKey {
    pub id: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub data: &'static str,
    pub keywords: &'static [&'static str],
}

pub const CONSOLE_ESCAPE: SpecialKey = SpecialKey {
    id: "terminal.send-ctrl-bracket-right",
    label: "Ctrl+]",
    description: "Console escape",
    data: "\x1d",
    keywords: &[
        "Ctrl+5",
        "^]",
        "virsh",
        "libvirt",
        "detach console",
        "telnet",
        "group separator",
    ],
};

pub const SPECIAL_KEYS: [SpecialKey; 6] = [
    SpecialKey {
        id: "terminal.send-ctrl-c",
        label: "Ctrl+C",
        description: "Interrupt",
        data: "\x03",
        keywords: &["^C", "cancel", "SIGINT"],
    },
    SpecialKey {
        id: "terminal.send-ctrl-d",
        label: "Ctrl+D",
        description: "End of input",
        data: "\x04",
        keywords: &["^D", "EOF", "logout"],
    },
    SpecialKey {
        id: "terminal.send-ctrl-z",
        label: "Ctrl+Z",
        description: "Suspend",
        data: "\x1a",
        keywords: &["^Z", "SIGTSTP"],
    },
    CONSOLE_ESCAPE,
    SpecialKey {
        id: "terminal.send-ctrl-caret",
        label: "Ctrl+^",
        description: "Router escape",
        data: "\x1e",
        keywords: &["Ctrl+6", "Ctrl+Shift+6", "Cisco", "record separator"],
    },
    SpecialKey {
        id: "terminal.send-escape",
        label: "Escape",
        description: "Escape",
        data: "\x1b",
        keywords: &["Esc", "Ctrl+[", "Ctrl+3"],
    },
];

/// The special key a command id names.
pub fn special_key(id: &str) -> Option<&'static SpecialKey> {
    SPECIAL_KEYS.iter().find(|key| key.id == id)
}

pub fn special_key_description(key: &SpecialKey, libvirt: bool) -> &'static str {
    if key.id == CONSOLE_ESCAPE.id && libvirt {
        "Detach console"
    } else {
        key.description
    }
}

/// What a tab is, as far as sending a key into it goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpecialKeyTab {
    /// The kind of the tab's profile; `None` for a tab without one.
    pub profile_kind: Option<ProfileKind>,
    /// The tab is a tool (files, forwards) and not the session itself.
    pub tool: bool,
    /// An editor covers the terminal …
    pub editor_active: bool,
    /// … unless the terminal is shown beside it.
    pub terminal_shown: bool,
}

pub fn supports_special_keys(tab: Option<SpecialKeyTab>) -> bool {
    tab.is_some_and(|tab| {
        tab.profile_kind.is_some_and(ProfileKind::is_terminal)
            && !tab.tool
            && (!tab.editor_active || tab.terminal_shown)
    })
}

/// An attached SSH console may still be waiting for its first byte of output.
pub fn can_send_special_key(tab: Option<SpecialKeyTab>, connected: bool, attached: bool) -> bool {
    supports_special_keys(tab) && (connected || attached)
}

/// A local or SSH session on a libvirt guest's serial console: Ctrl+] detaches it.
pub fn is_libvirt_console(profile_kind: Option<ProfileKind>, libvirt_environment: bool) -> bool {
    matches!(profile_kind, Some(ProfileKind::Local | ProfileKind::Ssh)) && libvirt_environment
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(kind: ProfileKind) -> SpecialKeyTab {
        SpecialKeyTab {
            profile_kind: Some(kind),
            tool: false,
            editor_active: false,
            terminal_shown: false,
        }
    }

    #[test]
    fn sends_exactly_one_byte_per_key() {
        for (id, byte) in [
            ("terminal.send-ctrl-c", "\x03"),
            ("terminal.send-ctrl-d", "\x04"),
            ("terminal.send-ctrl-z", "\x1a"),
            ("terminal.send-ctrl-bracket-right", "\x1d"),
            ("terminal.send-ctrl-caret", "\x1e"),
            ("terminal.send-escape", "\x1b"),
        ] {
            assert_eq!(special_key(id).expect(id).data, byte, "{id}");
        }
        assert!(special_key("terminal.send-break").is_none());
        assert!(CONSOLE_ESCAPE.keywords.contains(&"virsh"));
        assert!(CONSOLE_ESCAPE.keywords.contains(&"Ctrl+5"));
    }

    #[test]
    fn names_the_console_escape_for_what_it_does_on_a_libvirt_console() {
        assert_eq!(
            special_key_description(&CONSOLE_ESCAPE, false),
            "Console escape"
        );
        assert_eq!(
            special_key_description(&CONSOLE_ESCAPE, true),
            "Detach console"
        );
        assert_eq!(special_key_description(&SPECIAL_KEYS[0], true), "Interrupt");
    }

    #[test]
    fn allows_a_silent_attached_ssh_console_but_never_a_disconnected_session() {
        let ssh = Some(tab(ProfileKind::Ssh));
        // connecting, interrupted, closed
        assert!(!can_send_special_key(ssh, false, false));
        // connecting with a connection
        assert!(can_send_special_key(ssh, false, true));
        assert!(can_send_special_key(ssh, true, false));
    }

    #[test]
    fn does_not_send_to_a_desktop_a_tool_or_a_terminal_covered_by_an_editor() {
        assert!(!can_send_special_key(None, true, true));
        assert!(!can_send_special_key(
            Some(tab(ProfileKind::Vnc)),
            true,
            false
        ));
        let local = tab(ProfileKind::Local);
        assert!(can_send_special_key(Some(local), true, false));
        assert!(!can_send_special_key(
            Some(SpecialKeyTab {
                tool: true,
                ..local
            }),
            true,
            false
        ));
        let editor = SpecialKeyTab {
            editor_active: true,
            ..local
        };
        assert!(!can_send_special_key(Some(editor), true, false));
        assert!(can_send_special_key(
            Some(SpecialKeyTab {
                terminal_shown: true,
                ..editor
            }),
            true,
            false
        ));
    }

    #[test]
    fn recognises_only_explicit_local_and_ssh_libvirt_targets() {
        assert!(is_libvirt_console(Some(ProfileKind::Local), true));
        assert!(is_libvirt_console(Some(ProfileKind::Ssh), true));
        assert!(!is_libvirt_console(Some(ProfileKind::Ssh), false));
        assert!(!is_libvirt_console(Some(ProfileKind::Telnet), true));
        assert!(!is_libvirt_console(None, true));
    }
}
