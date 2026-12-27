//! tmux sessions (the tmux parts of `shared/src/environments.ts`): what a host's tmux
//! keeps running, as the lists and the tabs see it, and what Muxus can ask of it.
//!
//! tmux keeps shells running on a host, grouped into sessions of windows of panes. Muxus
//! describes them the way it describes what a Rex server keeps: a session of windows of
//! terminals, a pane being a terminal. Upstream has one set of types for both servers
//! (`RexSession`, `RexWindow`, `RexTerminal`, `RexLayout`, `RexProgramStatus`), each session
//! saying which server keeps it. The types here serialize to exactly that JSON, so a list
//! written by either build reads in the other.

use serde::{Deserialize, Serialize};
use serde_with::skip_serializing_none;

use crate::validate::{self, Validate, ValidationError, join};

// The ids and names of what tmux keeps, and the servers that keep terminals, are told
// together with a tab's target (`KeptTerminal`).
pub use crate::environments::{
    SessionServer, TMUX_ID_PATTERN, TMUX_NAME_PATTERN, is_tmux_id, is_tmux_name,
};

// A tmux session is described as a Rex session is, a window as a window and a pane as a
// terminal: upstream has one set of types for both servers, and so has this crate. The
// names below say what the thing is where the code is about tmux.

/// What a program in a pane reports about itself (`RexProgramStatus`). tmux tells of it
/// where it retains program status.
pub type ProgramStatus = crate::rex::RexProgramStatus;
/// A pane of a tmux window: a terminal a tab attaches to (`RexTerminal`).
pub type TmuxPane = crate::rex::RexTerminalInfo;
/// horizontal: the parts sit left and right; vertical: top and bottom.
pub type LayoutDirection = crate::rex::RexLayoutDirection;
/// How a window divides its space the way Muxus lays panes out (`RexLayout`).
pub type SessionLayout = crate::rex::RexLayout;
/// A tmux window (`RexWindow`).
pub type TmuxWindow = crate::rex::RexWindow;
/// A tmux session (`RexSession` with `server: 'tmux'`).
pub type TmuxSession = crate::rex::RexSession;

/// A host's tmux: the sessions its server keeps running. tmux starts its server with the
/// first session, so a host without sessions has none running and needs none started.
/// As a member of `HostEnvironment` it is the variant tagged `kind: "tmux"`.
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TmuxEnvironment {
    pub version: Option<String>,
    pub sessions: Vec<TmuxSession>,
    /// Why Muxus cannot attach to the sessions, such as a tmux older than it needs. They
    /// are listed all the same.
    pub unsupported: Option<String>,
}

/// What reading only a host's tmux gives.
#[skip_serializing_none]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TmuxReadingResponse {
    /// Absent when the host has no tmux.
    pub environment: Option<TmuxEnvironment>,
    /// Why a tmux that is there could not be read.
    pub problem: Option<String>,
}

/// The side of a pane a new one is split off on.
pub type SplitSide = crate::rex::RexSplitSide;

/// What Muxus can ask of a host's tmux besides attaching to a pane. Each is one tmux
/// command, run on the host.
///
/// Upstream sends it with `kind: "tmux"` beside the action, which tells it from the
/// actions of the other tools: [`TmuxAction::to_wire`] and [`TmuxAction::from_wire`].
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "kebab-case")]
pub enum TmuxAction {
    /// Starts the server too when none runs.
    NewSession {
        name: Option<String>,
    },
    /// A new terminal in a window of its own.
    NewWindow {
        session: String,
    },
    /// A new pane on that side of an existing one, in half of the existing one's space:
    /// tmux keeps the split, so the window is split again wherever it is opened next.
    Split {
        session: String,
        block: String,
        direction: SplitSide,
    },
    RenameSession {
        session: String,
        name: String,
    },
    /// An empty name lets tmux name the window after its program again.
    RenameWindow {
        session: String,
        window: String,
        name: String,
    },
    /// Ends the pane's program.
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

impl TmuxAction {
    /// The request body upstream sends: the action with `kind: "tmux"` ahead of it.
    pub fn to_wire(&self) -> serde_json::Value {
        let mut body = serde_json::Map::new();
        body.insert("kind".into(), "tmux".into());
        if let Ok(serde_json::Value::Object(action)) = serde_json::to_value(self) {
            body.extend(action);
        }
        serde_json::Value::Object(body)
    }

    /// An action from a request body, checked as `tmuxActionSchema` checks it.
    pub fn from_wire(body: serde_json::Value) -> Result<Self, ValidationError> {
        if body.get("kind").and_then(|kind| kind.as_str()) != Some("tmux") {
            return Err(ValidationError::new(
                "kind",
                "Invalid input: expected \"tmux\"",
            ));
        }
        validate::parse_value(body)
    }

    /// Whether the action starts something that outlives the tab that asked for it
    /// (`STARTS_SESSION` of the routes).
    pub fn starts_session(&self) -> bool {
        matches!(
            self,
            TmuxAction::NewSession { .. } | TmuxAction::NewWindow { .. } | TmuxAction::Split { .. }
        )
    }
}

impl Validate for TmuxAction {
    /// `tmuxActionSchema` of `server/src/routes/environments.ts`.
    fn validate_at(&mut self, path: &str) -> Result<(), ValidationError> {
        let id = |field: &str, value: &str| {
            validate::pattern(
                &join(path, field),
                value,
                is_tmux_id(value),
                TMUX_ID_PATTERN,
            )
        };
        let name = |value: &str| {
            validate::pattern(
                &join(path, "name"),
                value,
                is_tmux_name(value),
                TMUX_NAME_PATTERN,
            )
        };
        match self {
            TmuxAction::NewSession { name: given } => match given {
                Some(given) => name(given),
                None => Ok(()),
            },
            TmuxAction::NewWindow { session } | TmuxAction::EndSession { session } => {
                id("session", session)
            }
            TmuxAction::Split { session, block, .. }
            | TmuxAction::CloseTerminal { session, block } => {
                id("session", session)?;
                id("block", block)
            }
            TmuxAction::RenameSession {
                session,
                name: given,
            } => {
                id("session", session)?;
                name(given)
            }
            TmuxAction::RenameWindow {
                session,
                window,
                name: given,
            } => {
                id("session", session)?;
                id("window", window)?;
                // An empty name lets tmux name the window after its program again.
                if given.is_empty() {
                    Ok(())
                } else {
                    name(given)
                }
            }
            TmuxAction::CloseWindow { session, window } => {
                id("session", session)?;
                id("window", window)
            }
        }
    }
}

/// The terminal an action made, ready to open (`EnvironmentActionResponse.made`).
pub type TmuxMade = crate::rex::KeptMade;
/// What an action on a host's tmux answers (`EnvironmentActionResponse` as tmux fills it).
pub type TmuxActionResponse = crate::rex::KeptActionResponse;

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn ids_are_a_server_start_and_what_tmux_calls_the_thing() {
        for id in ["1796800000$3", "1796800000@4", "1796800000%12", "1$0"] {
            assert!(is_tmux_id(id), "{id}");
        }
        for other in [
            "session:abc",
            "$3",
            "1796800000",
            "1796800000$",
            "1796800000$3;kill-server",
            "1234567890123$1",
            "1796800000%1234567890",
            "",
        ] {
            assert!(!is_tmux_id(other), "{other}");
        }
    }

    #[test]
    fn names_are_one_printable_line_without_a_format() {
        assert!(is_tmux_name("deploys"));
        assert!(is_tmux_name("ops; $HOME 'x'"));
        assert!(is_tmux_name(&"x".repeat(120)));
        for other in ["", "a#b", "a\nb", "tab\there", "\u{7f}"] {
            assert!(!is_tmux_name(other), "{other:?}");
        }
        assert!(!is_tmux_name(&"x".repeat(121)));
    }

    #[test]
    fn a_session_reads_and_writes_as_the_typescript_build_has_it() {
        let text = json!({
            "id": "1796800000$0",
            "label": "deploy",
            "server": "tmux",
            "activeWindow": "1796800000@0",
            "windows": [
                {
                    "id": "1796800000@0",
                    "label": "bash",
                    "focused": "1796800000%0",
                    "terminals": [
                        { "id": "1796800000%0", "label": "vim", "title": "notes.md", "process": "vim",
                          "cwd": "/srv/app", "columns": 80, "rows": 24, "status": { "state": "blocked" } },
                        { "id": "1796800000%1", "label": "bash", "process": "bash" }
                    ],
                    "layout": {
                        "direction": "horizontal",
                        "ratio": 0.6,
                        "first": { "terminal": "1796800000%0" },
                        "second": { "terminal": "1796800000%1" }
                    }
                },
                { "id": "1796800000@1", "label": "monitor", "named": true, "terminals": [] }
            ]
        });
        let session: TmuxSession = serde_json::from_value(text.clone()).expect("a session");
        assert_eq!(session.server(), SessionServer::Tmux);
        assert_eq!(session.terminals().count(), 2);
        assert_eq!(
            session
                .window_of("1796800000%1")
                .map(|window| window.id.as_str()),
            Some("1796800000@0")
        );
        let layout = session.windows[0].layout.as_ref().expect("a layout");
        assert_eq!(layout.terminals(), vec!["1796800000%0", "1796800000%1"]);
        assert_eq!(serde_json::to_value(&session).expect("json"), text);
        // A list from before tmux was read names no server: Rex.
        let rex: TmuxSession =
            serde_json::from_value(json!({ "id": "session:a", "label": "a", "windows": [] }))
                .expect("a session");
        assert_eq!(rex.server(), SessionServer::Rex);
    }

    #[test]
    fn an_action_travels_with_its_kind_and_is_checked() {
        let action = TmuxAction::Split {
            session: "1796800000$0".into(),
            block: "1796800000%0".into(),
            direction: SplitSide::Down,
        };
        let wire = action.to_wire();
        assert_eq!(
            wire,
            json!({ "kind": "tmux", "action": "split", "session": "1796800000$0", "block": "1796800000%0", "direction": "down" })
        );
        assert_eq!(TmuxAction::from_wire(wire).expect("an action"), action);
        assert_eq!(
            TmuxAction::NewSession { name: None }.to_wire(),
            json!({ "kind": "tmux", "action": "new-session" })
        );
        assert!(TmuxAction::from_wire(json!({ "kind": "rex", "action": "new-session" })).is_err());
        // An id that is not one, and a name tmux would read as a format.
        let refused = [
            json!({ "kind": "tmux", "action": "end-session", "session": "$0" }),
            json!({ "kind": "tmux", "action": "rename-session", "session": "1$0", "name": "a#b" }),
            json!({ "kind": "tmux", "action": "rename-session", "session": "1$0", "name": "" }),
        ];
        for body in refused {
            assert!(TmuxAction::from_wire(body.clone()).is_err(), "{body}");
        }
        // Without a name the window is tmux's to name again.
        assert!(
            TmuxAction::from_wire(json!({
                "kind": "tmux", "action": "rename-window", "session": "1$0", "window": "1@0", "name": ""
            }))
            .is_ok()
        );
    }

    #[test]
    fn an_answer_names_what_was_made_only_when_something_was() {
        assert_eq!(
            serde_json::to_value(TmuxActionResponse::done(None)).expect("json"),
            json!({ "ok": true, "output": "" })
        );
        assert_eq!(
            serde_json::to_value(TmuxActionResponse::done(Some(TmuxMade {
                session: "1$0".into(),
                block: Some("1%0".into()),
                name: None,
            })))
            .expect("json"),
            json!({ "ok": true, "output": "", "made": { "session": "1$0", "block": "1%0" } })
        );
        assert_eq!(
            TmuxActionResponse::failed("no space for new pane").output,
            "no space for new pane"
        );
    }
}
