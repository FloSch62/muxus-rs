//! Rex sessions (the Rex parts of `shared/src/environments.ts`).
//!
//! [Rex](https://www.superlogical.com/rex/) keeps terminals running on a host. A session
//! holds windows, a window holds terminals in a layout of splits. tmux sessions are described
//! the same way upstream, a session saying which server keeps it ([`SessionServer`]).
//!
//! The patterns are the TypeScript regular expressions written out as checks; lengths count
//! UTF-16 code units, as JavaScript does.

use serde::{Deserialize, Serialize};
use serde_with::skip_serializing_none;

use crate::js;
use crate::validate::{self, Validate, ValidationError, join};

/// `REX_ID_PATTERN` as zod prints it.
pub const REX_ID_PATTERN: &str = "/^[a-z][a-z0-9_]{0,31}:[A-Za-z0-9._-]{1,96}$/";
/// `REX_LABEL_PATTERN` as zod prints it.
pub const REX_LABEL_PATTERN: &str = "/^[^\\u0000-\\u001f\\u007f]{1,120}$/";

/// The ids a Rex server gives its sessions, windows and terminals, such as `session:01a2…`.
pub fn is_rex_id(value: &str) -> bool {
    let Some((kind, id)) = value.split_once(':') else {
        return false;
    };
    let kind = kind.as_bytes();
    let id = id.as_bytes();
    !kind.is_empty()
        && kind.len() <= 32
        && kind[0].is_ascii_lowercase()
        && kind[1..]
            .iter()
            .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        && !id.is_empty()
        && id.len() <= 96
        && id
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Names of Rex sessions, windows and terminals: one printable line.
pub fn is_rex_label(value: &str) -> bool {
    let length = js::utf16_len(value);
    (1..=120).contains(&length)
        && value
            .chars()
            .all(|c| !matches!(c, '\u{0}'..='\u{1f}' | '\u{7f}'))
}

/// The servers that keep terminals running on a host, whether or not anything shows them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionServer {
    Rex,
    Tmux,
}

pub const SESSION_SERVERS: [SessionServer; 2] = [SessionServer::Rex, SessionServer::Tmux];

impl SessionServer {
    pub fn as_str(self) -> &'static str {
        match self {
            SessionServer::Rex => "rex",
            SessionServer::Tmux => "tmux",
        }
    }
}

/// A terminal a server on the host keeps running, which a tab attaches to in place of a
/// shell started for it (`KeptTerminal`; the fields of a `rex` environment target).
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeptTerminal {
    /// The session's id on the server. Absent: the session named `name`, or without a name
    /// the server's first session; either is started when there is none, and the server
    /// with it.
    pub session: Option<String>,
    /// The terminal to attach to. Absent: the one the session last had in focus.
    pub block: Option<String>,
    /// The session's name: what a target without an id looks for, and what its tab is called.
    pub name: Option<String>,
    /// A target without an id starts a session of its own instead of looking for one: a new
    /// terminal that the server keeps. It is named `name`, or as the server picks. The tab
    /// drops this once it has attached, so that coming back returns to the session it made.
    pub start_new: Option<bool>,
}

impl KeptTerminal {
    /// Whether the ids and the name are ones a Rex server gives and takes
    /// (the `rex` case of `isValidEnvironmentTarget`).
    pub fn is_valid_rex(&self) -> bool {
        self.session.as_deref().is_none_or(is_rex_id)
            && self
                .block
                .as_deref()
                .is_none_or(|block| self.session.is_some() && is_rex_id(block))
            && self.name.as_deref().is_none_or(is_rex_label)
    }

    /// The `rex` member of `environmentTargetSchema`.
    pub fn validate_rex_at(&self, path: &str) -> Result<(), ValidationError> {
        if let Some(session) = &self.session {
            validate::pattern(
                &join(path, "session"),
                session,
                is_rex_id(session),
                REX_ID_PATTERN,
            )?;
        }
        if let Some(block) = &self.block {
            validate::pattern(
                &join(path, "block"),
                block,
                is_rex_id(block),
                REX_ID_PATTERN,
            )?;
        }
        if let Some(name) = &self.name {
            validate::pattern(
                &join(path, "name"),
                name,
                is_rex_label(name),
                REX_LABEL_PATTERN,
            )?;
        }
        if !self.is_valid_rex() {
            return Err(ValidationError::new(
                path,
                "a terminal of a Rex session is named together with its session",
            ));
        }
        Ok(())
    }
}

/// What a program in a Rex terminal reports about itself, such as a build that is still running.
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct RexProgramStatus {
    /// idle, working, done, blocked, error.
    pub state: String,
    /// What a blocked program waits for, when it said: permission, question or auth.
    pub kind: Option<String>,
    /// The program that reported it, when it said.
    pub app: Option<String>,
    pub title: Option<String>,
    pub message: Option<String>,
    /// 0 to 100, when the program reports progress.
    #[serde(default, with = "js::number::option")]
    pub progress: Option<f64>,
}

/// One terminal of a window, as a list shows it (`RexTerminal` in the shared types).
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct RexTerminalInfo {
    pub id: String,
    /// The name Rex has for it: one it was given, such as "Logs", or Rex's own, such as "shell".
    pub label: String,
    /// The label was given by a person or a program. Rex's own says nothing about the terminal.
    pub named: Option<bool>,
    /// The title a program set, without a mark ahead of it that only says how the program stands.
    pub title: Option<String>,
    /// A program run in the terminal set the title, not a shell at its prompt: it says what
    /// the program is doing, where a shell's says where the shell is.
    pub titled: Option<bool>,
    /// The program in the foreground by the name it was started by, such as "vim".
    pub process: Option<String>,
    pub cwd: Option<String>,
    pub columns: Option<u32>,
    pub rows: Option<u32>,
    /// The most urgent thing a program in it reports.
    pub status: Option<RexProgramStatus>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RexLayoutDirection {
    /// The parts sit left and right.
    Horizontal,
    /// The parts sit top and bottom.
    Vertical,
}

/// How a Rex window divides its space: one terminal, or two parts side by side or stacked.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RexLayout {
    Terminal {
        terminal: String,
    },
    Split {
        direction: RexLayoutDirection,
        /// The first part's share, between 0 and 1.
        #[serde(with = "js::number")]
        ratio: f64,
        first: Box<RexLayout>,
        second: Box<RexLayout>,
    },
}

#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct RexWindow {
    pub id: String,
    /// The name it was given, such as "Tests", or Rex's own, made from its id.
    pub label: String,
    /// The label was given by a person or a program.
    pub named: Option<bool>,
    /// The terminal that had the focus last.
    pub focused: Option<String>,
    pub terminals: Vec<RexTerminalInfo>,
    /// Absent for a window without terminals.
    pub layout: Option<RexLayout>,
}

#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RexSession {
    pub id: String,
    pub label: String,
    /// The server that keeps it. Absent: Rex.
    pub server: Option<SessionServer>,
    /// The window shown last.
    pub active_window: Option<String>,
    pub windows: Vec<RexWindow>,
}

/// The server that keeps a session: Rex unless it says otherwise.
pub fn session_server(session: &RexSession) -> SessionServer {
    session.server.unwrap_or(SessionServer::Rex)
}

/// A Rex server: the sessions it keeps running, each with windows of terminals
/// (`RexEnvironment` without its `kind` tag, which the enum of host environments adds).
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct RexEnvironment {
    pub version: Option<String>,
    /// False when Rex is installed but no server is running for this user.
    pub running: bool,
    pub sessions: Vec<RexSession>,
}

/// What reading only a host's Rex server gives.
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct RexReadingResponse {
    /// Absent when the host has no Rex.
    pub environment: Option<RexEnvironment>,
    /// Why a server that is there could not be read.
    pub problem: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RexSplitSide {
    Left,
    Right,
    Up,
    Down,
}

/// What Muxus can ask of a Rex server besides attaching to a terminal (`RexAction`; the
/// `kind: "rex"` of the JSON is this type).
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "kebab-case")]
pub enum RexAction {
    /// Start the user's server; it keeps running after Muxus disconnects.
    StartServer,
    NewSession {
        name: Option<String>,
    },
    NewWindow {
        session: String,
    },
    /// A new terminal on that side of an existing one, in a split of the existing one's space.
    Split {
        session: String,
        block: String,
        direction: RexSplitSide,
    },
    RenameSession {
        session: String,
        name: String,
    },
    /// An empty name gives the window, or the terminal, Rex's own name back.
    RenameWindow {
        session: String,
        window: String,
        name: String,
    },
    RenameTerminal {
        session: String,
        block: String,
        name: String,
    },
    /// Ends the terminal's program.
    CloseTerminal {
        session: String,
        block: String,
    },
    CloseWindow {
        session: String,
        window: String,
    },
    /// Ends every program in the session.
    EndSession {
        session: String,
    },
}

impl RexAction {
    /// The action's name as the JSON spells it.
    pub fn name(&self) -> &'static str {
        match self {
            RexAction::StartServer => "start-server",
            RexAction::NewSession { .. } => "new-session",
            RexAction::NewWindow { .. } => "new-window",
            RexAction::Split { .. } => "split",
            RexAction::RenameSession { .. } => "rename-session",
            RexAction::RenameWindow { .. } => "rename-window",
            RexAction::RenameTerminal { .. } => "rename-terminal",
            RexAction::CloseTerminal { .. } => "close-terminal",
            RexAction::CloseWindow { .. } => "close-window",
            RexAction::EndSession { .. } => "end-session",
        }
    }
}

impl Validate for RexAction {
    /// `rexActionSchema` of `server/src/routes/environments.ts`.
    fn validate_at(&mut self, path: &str) -> Result<(), ValidationError> {
        let id = |key: &str, value: &str| {
            validate::pattern(&join(path, key), value, is_rex_id(value), REX_ID_PATTERN)
        };
        let name = |value: &str| {
            validate::pattern(
                &join(path, "name"),
                value,
                is_rex_label(value),
                REX_LABEL_PATTERN,
            )
        };
        match self {
            RexAction::StartServer => Ok(()),
            RexAction::NewSession { name: given } => match given {
                Some(given) => name(given),
                None => Ok(()),
            },
            RexAction::NewWindow { session } | RexAction::EndSession { session } => {
                id("session", session)
            }
            RexAction::Split { session, block, .. }
            | RexAction::CloseTerminal { session, block } => {
                id("session", session)?;
                id("block", block)
            }
            RexAction::RenameSession {
                session,
                name: given,
            } => {
                id("session", session)?;
                name(given)
            }
            // An empty name takes the name away again.
            RexAction::RenameWindow {
                session,
                window,
                name: given,
            } => {
                id("session", session)?;
                id("window", window)?;
                if given.is_empty() {
                    Ok(())
                } else {
                    name(given)
                }
            }
            RexAction::RenameTerminal {
                session,
                block,
                name: given,
            } => {
                id("session", session)?;
                id("block", block)?;
                if given.is_empty() {
                    Ok(())
                } else {
                    name(given)
                }
            }
            RexAction::CloseWindow { session, window } => {
                id("session", session)?;
                id("window", window)
            }
        }
    }
}

/// The terminal an action on a Rex or tmux server made, ready to open.
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct KeptMade {
    pub session: String,
    pub block: Option<String>,
    pub name: Option<String>,
}

/// How an action on a Rex server ended (`EnvironmentActionResponse` with its `made`).
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct KeptActionResponse {
    pub ok: bool,
    /// What the tool printed, trimmed; shown when it failed.
    pub output: String,
    /// The terminal the action made, ready to open.
    pub made: Option<KeptMade>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::environments::{
        EnvironmentTarget, environment_argv, environment_title, is_kept_target,
        is_valid_environment_target,
    };
    use crate::protocol::{TerminalClientMessage, TerminalProfile, TerminalServerMessage};
    use crate::validate::parse_value;
    use serde_json::json;

    #[test]
    fn ids_and_labels_follow_the_typescript_patterns() {
        assert!(is_rex_id("session:01a2b3"));
        assert!(is_rex_id("block:A-b_c.9"));
        assert!(is_rex_id(&format!("s:{}", "x".repeat(96))));
        assert!(!is_rex_id(&format!("s:{}", "x".repeat(97))));
        assert!(!is_rex_id("Session:1"));
        assert!(!is_rex_id("session"));
        assert!(!is_rex_id("session:"));
        assert!(!is_rex_id(":1"));
        assert!(!is_rex_id("session:a:b"));
        assert!(!is_rex_id("$3"));
        assert!(is_rex_label("fix-login-redirect"));
        assert!(is_rex_label(&"n".repeat(120)));
        assert!(!is_rex_label(&"n".repeat(121)));
        assert!(!is_rex_label(""));
        assert!(!is_rex_label("two\nlines"));
    }

    #[test]
    fn a_terminal_is_named_together_with_its_session() {
        let target =
            |value: serde_json::Value| serde_json::from_value::<KeptTerminal>(value).unwrap();
        assert!(target(json!({})).is_valid_rex());
        assert!(target(json!({ "name": "work", "startNew": true })).is_valid_rex());
        assert!(target(json!({ "session": "session:1", "block": "block:2" })).is_valid_rex());
        assert!(!target(json!({ "block": "block:2" })).is_valid_rex());
        assert!(!target(json!({ "session": "1" })).is_valid_rex());
        assert!(
            target(json!({ "block": "block:2" }))
                .validate_rex_at("environment")
                .is_err()
        );
    }

    #[test]
    fn sessions_read_and_write_the_shared_shape() {
        let json = json!({
            "id": "session:1",
            "label": "work",
            "activeWindow": "window:1",
            "windows": [{
                "id": "window:1",
                "label": "Tests",
                "named": true,
                "focused": "block:1",
                "terminals": [
                    { "id": "block:1", "label": "shell", "title": "make", "titled": true, "process": "make",
                      "cwd": "/srv", "status": { "state": "working", "progress": 40 } },
                    { "id": "block:2", "label": "Logs", "named": true }
                ],
                "layout": { "direction": "horizontal", "ratio": 0.5,
                            "first": { "terminal": "block:1" }, "second": { "terminal": "block:2" } }
            }]
        });
        let session: RexSession = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(session_server(&session), SessionServer::Rex);
        assert_eq!(serde_json::to_value(&session).unwrap(), json);
        let tmux: RexSession = serde_json::from_value(
            json!({ "id": "1$0", "label": "0", "server": "tmux", "windows": [] }),
        )
        .unwrap();
        assert_eq!(session_server(&tmux), SessionServer::Tmux);
    }

    #[test]
    fn actions_are_checked_like_the_route_checks_them() {
        let action = |value: serde_json::Value| parse_value::<RexAction>(value);
        assert_eq!(
            action(json!({ "action": "start-server" })).unwrap(),
            RexAction::StartServer
        );
        assert!(action(json!({ "action": "new-session" })).is_ok());
        assert!(action(json!({ "action": "new-session", "name": "" })).is_err());
        assert!(action(json!({ "action": "new-window", "session": "nope" })).is_err());
        assert!(
            action(json!({ "action": "split", "session": "session:1", "block": "block:1", "direction": "left" }))
                .is_ok()
        );
        assert!(
            action(json!({ "action": "split", "session": "session:1", "block": "block:1", "direction": "north" }))
                .is_err()
        );
        assert!(
            action(json!({ "action": "rename-session", "session": "session:1", "name": "" }))
                .is_err()
        );
        assert!(
            action(json!({ "action": "rename-window", "session": "session:1", "window": "window:1", "name": "" }))
                .is_ok()
        );
        assert!(
            action(json!({ "action": "rename-terminal", "session": "session:1", "block": "block:1", "name": "a\u{7}" }))
                .is_err()
        );
        assert_eq!(
            serde_json::to_value(RexAction::EndSession {
                session: "session:1".into()
            })
            .unwrap(),
            json!({ "action": "end-session", "session": "session:1" })
        );
    }

    const SESSION: &str = "session:01a25722-cfb3-7ca1-9fc8-365903e81072";
    const BLOCK: &str = "block:01a25722-cfb4-736a-afb7-d802d1ed0e19";

    fn profile(kind: &str, environment: &serde_json::Value) -> bool {
        let mut value = json!({ "kind": kind, "environment": environment });
        if kind == "ssh" {
            value["target"] = json!("build-01");
        }
        parse_value::<TerminalProfile>(value).is_ok()
    }

    #[test]
    fn rex_targets_name_a_terminal_by_its_ids_a_session_by_its_name_the_hosts_first_session_or_one_of_its_own()
     {
        for target in [
            json!({ "kind": "rex" }),
            json!({ "kind": "rex", "name": "deploys" }),
            json!({ "kind": "rex", "startNew": true }),
            json!({ "kind": "rex", "session": SESSION }),
            json!({ "kind": "rex", "session": SESSION, "block": BLOCK, "name": "deploys eu-1" }),
        ] {
            let parsed: EnvironmentTarget = serde_json::from_value(target.clone()).unwrap();
            assert!(is_valid_environment_target(&parsed), "{target}");
            assert!(is_kept_target(Some(&parsed)), "{target}");
            assert_eq!(serde_json::to_value(&parsed).unwrap(), target);
            assert!(profile("ssh", &target), "{target}");
            assert!(profile("local", &target), "{target}");
        }
    }

    #[test]
    fn rex_targets_are_refused_when_they_could_not_be_an_id_or_a_one_line_name() {
        for environment in [
            json!({ "kind": "rex", "block": BLOCK }),
            json!({ "kind": "rex", "session": "not an id" }),
            json!({ "kind": "rex", "session": "session:../../etc" }),
            json!({ "kind": "rex", "session": SESSION, "block": "block:a b" }),
            json!({ "kind": "rex", "session": format!("session:{}", "a".repeat(200)) }),
            json!({ "kind": "rex", "name": "two\nlines" }),
            json!({ "kind": "rex", "name": "" }),
            json!({ "kind": "rex", "name": "x".repeat(200) }),
            json!({ "kind": "rex", "startNew": "yes" }),
        ] {
            assert!(!profile("ssh", &environment), "{environment}");
        }
    }

    #[test]
    fn rex_targets_are_no_command_they_have_a_title_but_nothing_to_run() {
        let named = EnvironmentTarget::Rex(KeptTerminal {
            session: Some(SESSION.into()),
            name: Some("deploys".into()),
            ..Default::default()
        });
        assert_eq!(environment_title(&named), "deploys");
        assert_eq!(
            environment_title(&EnvironmentTarget::Rex(KeptTerminal::default())),
            "Rex"
        );
        assert!(
            environment_argv(&EnvironmentTarget::Rex(KeptTerminal {
                name: Some("deploys".into()),
                ..Default::default()
            }))
            .is_err()
        );
        assert!(!is_kept_target(None));
    }

    #[test]
    fn terminal_colors_message_carries_hex_colors_and_palette_entries() {
        let parsed = parse_value::<TerminalClientMessage>(json!({
            "op": "colors",
            "foreground": "#d6deeb",
            "background": "#011627",
            "palette": [{ "index": 0, "color": "#000000" }, { "index": 255, "color": "#FFFFFF" }],
        }))
        .unwrap();
        let TerminalClientMessage::Colors(colors) = &parsed else {
            panic!("{parsed:?}");
        };
        assert_eq!(colors.background.as_deref(), Some("#011627"));
        assert_eq!(colors.palette.as_ref().unwrap()[1].index, 255);
        assert!(parse_value::<TerminalClientMessage>(json!({ "op": "colors" })).is_ok());
    }

    #[test]
    fn terminal_colors_message_refuses_anything_that_is_not_a_plain_color() {
        for message in [
            json!({ "op": "colors", "background": "red" }),
            json!({ "op": "colors", "background": "#fff" }),
            json!({ "op": "colors", "foreground": "#11223344" }),
            json!({ "op": "colors", "cursor": "#112233\u{1b}]0;x" }),
            json!({ "op": "colors", "palette": [{ "index": 256, "color": "#000000" }] }),
            json!({ "op": "colors", "palette": [{ "index": 1, "color": "1=#000000" }] }),
        ] {
            assert!(
                parse_value::<TerminalClientMessage>(message.clone()).is_err(),
                "{message}"
            );
        }
    }

    #[test]
    fn the_messages_of_a_kept_terminal_have_the_shared_shape() {
        let ready = json!({
            "op": "ready",
            "connId": "local-1",
            "kept": { "session": SESSION, "block": BLOCK, "name": "deploys" },
        });
        let parsed: TerminalServerMessage = serde_json::from_value(ready.clone()).unwrap();
        assert_eq!(serde_json::to_value(&parsed).unwrap(), ready);
        for message in [
            json!({ "op": "kept-session" }),
            json!({ "op": "kept-session", "name": "deploys" }),
            json!({ "op": "rex-open", "id": "7", "url": "https://example.com/" }),
        ] {
            let parsed: TerminalServerMessage = serde_json::from_value(message.clone()).unwrap();
            assert_eq!(serde_json::to_value(&parsed).unwrap(), message);
        }
        let result = |value: serde_json::Value| parse_value::<TerminalClientMessage>(value);
        assert_eq!(
            result(json!({ "op": "rex-open-result", "id": "7", "ok": true })).unwrap(),
            TerminalClientMessage::RexOpenResult {
                id: "7".into(),
                ok: true,
                message: None
            }
        );
        assert!(result(json!({ "op": "rex-open-result", "id": "", "ok": true })).is_err());
        assert!(
            result(json!({ "op": "rex-open-result", "id": "x".repeat(65), "ok": true })).is_err()
        );
        assert!(
            result(json!({ "op": "rex-open-result", "id": "7", "ok": false, "message": "m".repeat(501) }))
                .is_err()
        );
    }
}
