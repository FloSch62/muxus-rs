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

use crate::js;
use crate::validate::{self, Validate, ValidationError, join};

/// The ids Muxus gives a tmux server's sessions, windows and panes: the second the server
/// started, then tmux's own id (`$3`, `@5`, `%7`). tmux counts from zero again whenever its
/// server starts, so its own id alone would name something else after a restart of the host.
pub const TMUX_ID_PATTERN: &str = r"^\d{1,12}[$@%]\d{1,9}$";

/// Names Muxus gives tmux sessions and windows: one printable line. tmux reads `#` as the
/// start of a format, so a name it is asked to set has none.
pub const TMUX_NAME_PATTERN: &str = r"^[^\u0000-\u001f\u007f#]{1,120}$";

/// [`TMUX_ID_PATTERN`], written out as a check.
pub fn is_tmux_id(value: &str) -> bool {
    let Some(sigil) = value.find(['$', '@', '%']) else {
        return false;
    };
    let (stamp, own) = (&value[..sigil], &value[sigil + 1..]);
    let digits = |text: &str, most: usize| {
        (1..=most).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_digit())
    };
    digits(stamp, 12) && digits(own, 9)
}

/// [`TMUX_NAME_PATTERN`], written out as a check. The length counts UTF-16 code units, as
/// the TypeScript pattern does.
pub fn is_tmux_name(value: &str) -> bool {
    (1..=120).contains(&js::utf16_len(value))
        && !value
            .chars()
            .any(|c| c <= '\u{1f}' || c == '\u{7f}' || c == '#')
}

/// The servers that keep terminals running on a host, whether or not anything shows them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionServer {
    Rex,
    Tmux,
}

impl SessionServer {
    pub fn as_str(self) -> &'static str {
        match self {
            SessionServer::Rex => "rex",
            SessionServer::Tmux => "tmux",
        }
    }
}

/// What a program in a pane reports about itself, such as a build that is still running
/// (`RexProgramStatus`). tmux tells of it where it retains program status.
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProgramStatus {
    /// idle, working, done, blocked, error.
    pub state: String,
    /// What a blocked program waits for, when it said: permission, question or auth.
    pub kind: Option<String>,
    /// The program that reported it, when it said.
    pub app: Option<String>,
    pub title: Option<String>,
    pub message: Option<String>,
    /// 0 to 100, when the program reports progress.
    pub progress: Option<f64>,
}

/// A pane of a tmux window: a terminal a tab attaches to (`RexTerminal`).
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TmuxPane {
    pub id: String,
    /// The program in it, or "shell" where tmux names none.
    pub label: String,
    /// The label was given by a person or a program. A tmux pane has no name of its own.
    pub named: Option<bool>,
    /// The title a program set. A pane is titled after its host until one does.
    pub title: Option<String>,
    /// A program run in the terminal set the title, not a shell at its prompt.
    pub titled: Option<bool>,
    /// The program in the foreground by the name it was started by, such as "vim".
    pub process: Option<String>,
    pub cwd: Option<String>,
    pub columns: Option<u32>,
    pub rows: Option<u32>,
    /// The most urgent thing a program in it reports.
    pub status: Option<ProgramStatus>,
}

/// horizontal: the parts sit left and right; vertical: top and bottom.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LayoutDirection {
    Horizontal,
    Vertical,
}

/// How a window divides its space the way Muxus lays panes out: one terminal, or two parts
/// side by side or stacked (`RexLayout`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SessionLayout {
    Terminal {
        terminal: String,
    },
    Split {
        direction: LayoutDirection,
        /// The first part's share, between 0 and 1.
        ratio: f64,
        first: Box<SessionLayout>,
        second: Box<SessionLayout>,
    },
}

impl SessionLayout {
    /// The terminals of a layout in reading order (`rexLayoutTerminals`).
    pub fn terminals(&self) -> Vec<&str> {
        fn visit<'a>(node: &'a SessionLayout, ids: &mut Vec<&'a str>) {
            match node {
                SessionLayout::Terminal { terminal } => ids.push(terminal),
                SessionLayout::Split { first, second, .. } => {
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

/// A tmux window (`RexWindow`).
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TmuxWindow {
    pub id: String,
    /// The name it was given, such as "Tests", or the program tmux names it after.
    pub label: String,
    /// The label was given by a person or a program: tmux no longer renames the window.
    pub named: Option<bool>,
    /// The pane that had the focus last.
    pub focused: Option<String>,
    pub terminals: Vec<TmuxPane>,
    /// Absent for a window without panes to attach to.
    pub layout: Option<SessionLayout>,
}

/// A tmux session (`RexSession` with `server: 'tmux'`).
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TmuxSession {
    pub id: String,
    pub label: String,
    /// The server that keeps it. Absent: Rex, which is what a list from before tmux says.
    pub server: Option<SessionServer>,
    /// The window tmux has in front.
    pub active_window: Option<String>,
    pub windows: Vec<TmuxWindow>,
}

impl TmuxSession {
    /// The server that keeps a session: Rex unless it says otherwise (`sessionServer`).
    pub fn server(&self) -> SessionServer {
        self.server.unwrap_or(SessionServer::Rex)
    }

    /// Every pane of the session, window by window (`rexTerminals`).
    pub fn terminals(&self) -> impl Iterator<Item = &TmuxPane> {
        self.windows
            .iter()
            .flat_map(|window| window.terminals.iter())
    }

    /// The window that holds a pane (`rexWindowOf`).
    pub fn window_of(&self, pane: &str) -> Option<&TmuxWindow> {
        self.windows
            .iter()
            .find(|window| window.terminals.iter().any(|terminal| terminal.id == pane))
    }
}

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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SplitSide {
    Left,
    Right,
    Up,
    Down,
}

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
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TmuxMade {
    pub session: String,
    pub block: Option<String>,
    pub name: Option<String>,
}

/// What an action on a host's tmux answers (`EnvironmentActionResponse` as tmux fills it).
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TmuxActionResponse {
    pub ok: bool,
    /// What tmux printed, trimmed; shown when it failed.
    pub output: String,
    /// The pane the action made.
    pub made: Option<TmuxMade>,
}

impl TmuxActionResponse {
    pub fn done(made: Option<TmuxMade>) -> Self {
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
