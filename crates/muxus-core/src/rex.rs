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

// The ids, the names, the servers and a kept terminal are where the other shared types of
// 0.18 have them; this module adds what only a Rex server's sessions need.
pub use crate::environments::{
    KeptTerminal, REX_ID_PATTERN, REX_LABEL_PATTERN, SESSION_SERVERS, SessionServer, is_rex_id,
    is_rex_label,
};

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

impl RexLayout {
    /// The terminals of a layout in reading order (`rexLayoutTerminals`).
    pub fn terminals(&self) -> Vec<&str> {
        fn visit<'a>(node: &'a RexLayout, ids: &mut Vec<&'a str>) {
            match node {
                RexLayout::Terminal { terminal } => ids.push(terminal),
                RexLayout::Split { first, second, .. } => {
                    visit(first, ids);
                    visit(second, ids);
                }
            }
        }
        let mut ids = Vec::new();
        visit(self, &mut ids);
        ids
    }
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

impl RexSession {
    /// The server that keeps a session: Rex unless it says otherwise (`sessionServer`).
    pub fn server(&self) -> SessionServer {
        self.server.unwrap_or(SessionServer::Rex)
    }

    /// Every terminal of the session, window by window (`rexTerminals`).
    pub fn terminals(&self) -> impl Iterator<Item = &RexTerminalInfo> {
        self.windows
            .iter()
            .flat_map(|window| window.terminals.iter())
    }

    /// The window that holds a terminal (`rexWindowOf`).
    pub fn window_of(&self, terminal: &str) -> Option<&RexWindow> {
        self.windows
            .iter()
            .find(|window| window.terminals.iter().any(|held| held.id == terminal))
    }
}

/// The server that keeps a session: Rex unless it says otherwise.
pub fn session_server(session: &RexSession) -> SessionServer {
    session.server()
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
    /// Whether the action starts something that outlives the tab that asked for it
    /// (`STARTS_SESSION` of the routes).
    pub fn starts_session(&self) -> bool {
        matches!(
            self,
            RexAction::NewSession { .. } | RexAction::NewWindow { .. } | RexAction::Split { .. }
        )
    }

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

impl KeptActionResponse {
    pub fn done(made: Option<KeptMade>) -> Self {
        Self {
            ok: true,
            output: String::new(),
            made,
        }
    }

    pub fn failed(output: impl Into<String>) -> Self {
        Self {
            ok: false,
            output: output.into(),
            made: None,
        }
    }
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
        let valid = |value: serde_json::Value| {
            let kept = serde_json::from_value::<KeptTerminal>(value).unwrap();
            is_valid_environment_target(&EnvironmentTarget::Rex(kept))
        };
        assert!(valid(json!({})));
        assert!(valid(json!({ "name": "work", "startNew": true })));
        assert!(valid(json!({ "session": "session:1", "block": "block:2" })));
        assert!(!valid(json!({ "block": "block:2" })));
        assert!(!valid(json!({ "session": "1" })));
        let mut alone = EnvironmentTarget::Rex(KeptTerminal {
            block: Some("block:2".into()),
            ..Default::default()
        });
        assert!(alone.validate_at("environment").is_err());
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
