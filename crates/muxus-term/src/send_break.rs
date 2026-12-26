//! Which sessions can send BREAK, and which a text file can be typed into (port of the pure
//! half of `client/src/terminal/send-break.ts`; the command and the per-tab dispatch live in the
//! app).

/// Serial, Telnet and SSH sessions are a line to a device that text can be typed into; shells
/// and desktops are not.
pub fn is_line_session(profile_kind: Option<&str>) -> bool {
    matches!(profile_kind, Some("serial" | "telnet" | "ssh"))
}

/// Serial and Telnet lines carry BREAK; SSH sessions, shells and desktops do not.
pub fn supports_break(profile_kind: Option<&str>) -> bool {
    matches!(profile_kind, Some("serial" | "telnet"))
}

/// Whether the session is attached. An SSH console that has printed nothing yet still counts: a
/// silent console is exactly when a file is sent to it.
pub fn session_attached(profile_kind: Option<&str>, status: &str, has_connection: bool) -> bool {
    is_line_session(profile_kind)
        && (status == "connected" || (status == "connecting" && has_connection))
}

pub fn can_send_break(profile_kind: Option<&str>, status: &str, has_connection: bool) -> bool {
    supports_break(profile_kind) && session_attached(profile_kind, status, has_connection)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn belongs_to_serial_and_telnet_tabs_only() {
        for kind in ["telnet", "serial"] {
            assert!(supports_break(Some(kind)), "{kind}");
            assert!(can_send_break(Some(kind), "connected", false), "{kind}");
        }
        // An SSH session has no line to hold a break on.
        for kind in ["ssh", "local", "rdp", "vnc"] {
            assert!(!supports_break(Some(kind)), "{kind}");
            assert!(!can_send_break(Some(kind), "connected", true), "{kind}");
        }
        assert!(!supports_break(None));
    }

    #[test]
    fn waits_for_the_session_to_be_attached() {
        assert!(!can_send_break(Some("telnet"), "connecting", false));
        assert!(can_send_break(Some("telnet"), "connecting", true));
        assert!(!can_send_break(Some("telnet"), "closed", true));
    }

    #[test]
    fn a_text_file_can_be_typed_into_serial_telnet_and_ssh_tabs_a_silent_ssh_console_included() {
        for kind in ["ssh", "telnet", "serial"] {
            assert!(is_line_session(Some(kind)), "{kind}");
            assert!(session_attached(Some(kind), "connected", false), "{kind}");
        }
        assert!(!is_line_session(Some("local")));
        assert!(!session_attached(Some("local"), "connected", true));
        // Attached counts before the console has printed anything.
        assert!(!session_attached(Some("ssh"), "connecting", false));
        assert!(session_attached(Some("ssh"), "connecting", true));
    }
}
