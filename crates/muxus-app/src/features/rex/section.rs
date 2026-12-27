//! The sessions a host's Rex server or its tmux keeps running, as the lines the Workloads
//! panel lists them in (`client/src/components/environments/RexSection.tsx`). A session holds
//! windows, a window holds terminals side by side; a session with one terminal is a single
//! line. Attaching shows a terminal in a tab; closing the tab leaves it running.
//!
//! This is what the section says, as data: the panel draws it with its own tree lines and
//! hands a [`RexRequest`] to the window, where [`super::hub::RexHub::request`] carries it
//! out.

use muxus_core::environments::HostEnvironment;
use muxus_core::rex::{RexEnvironment, RexSession, RexTerminalInfo, RexWindow, SessionServer};
use muxus_core::tmux::TmuxEnvironment;

use super::actions::can_rename_rex_terminal;
use super::info::{
    rex_most_urgent, rex_status_label, rex_terminal_name, rex_terminals, rex_waits_for,
    rex_whereabouts, rex_window_name,
};
use super::state_icon::{RexStateMark, rex_state_mark};
use crate::features::environments::model::EnvironmentHost;
use crate::state::workspace_layout::PaneDirection;

/// How often the sessions on screen are read again: what their programs report changes by
/// the second (`REFRESH_MS`).
pub const REFRESH_MS: u64 = 3_000;

/// What a server of kept sessions on a host is, as the panel's reading has it.
#[derive(Debug, Clone, Copy)]
pub enum KeptEnvironment<'a> {
    Rex(&'a RexEnvironment),
    Tmux(&'a TmuxEnvironment),
}

impl<'a> KeptEnvironment<'a> {
    /// The server among what a host runs, where it is one.
    pub fn of(environment: &'a HostEnvironment) -> Option<Self> {
        match environment {
            HostEnvironment::Rex(rex) => Some(KeptEnvironment::Rex(rex)),
            HostEnvironment::Tmux(tmux) => Some(KeptEnvironment::Tmux(tmux)),
            _ => None,
        }
    }

    pub fn server(self) -> SessionServer {
        match self {
            KeptEnvironment::Rex(_) => SessionServer::Rex,
            KeptEnvironment::Tmux(_) => SessionServer::Tmux,
        }
    }

    pub fn version(self) -> Option<&'a str> {
        match self {
            KeptEnvironment::Rex(rex) => rex.version.as_deref(),
            KeptEnvironment::Tmux(tmux) => tmux.version.as_deref(),
        }
    }

    pub fn sessions(self) -> &'a [RexSession] {
        match self {
            KeptEnvironment::Rex(rex) => &rex.sessions,
            KeptEnvironment::Tmux(tmux) => &tmux.sessions,
        }
    }

    /// tmux has no server to start: its first session starts one.
    pub fn running(self) -> bool {
        match self {
            KeptEnvironment::Rex(rex) => rex.running,
            KeptEnvironment::Tmux(_) => true,
        }
    }

    /// Whether it is worth reading again every few seconds. Reading tmux takes a command on
    /// the host: one that keeps nothing is not asked again and again.
    pub fn watched(self) -> bool {
        match self {
            KeptEnvironment::Rex(rex) => rex.running,
            KeptEnvironment::Tmux(tmux) => !tmux.sessions.is_empty(),
        }
    }

    /// Why Muxus cannot attach to the sessions, such as a tmux older than it needs.
    pub fn unsupported(self) -> Option<&'a str> {
        match self {
            KeptEnvironment::Rex(_) => None,
            KeptEnvironment::Tmux(tmux) => tmux.unsupported.as_deref(),
        }
    }
}

/// What a line of the section asks for, with all it takes to do it.
#[derive(Debug, Clone, PartialEq)]
pub enum RexRequest {
    /// Open a session with its layout, or attach to one terminal of it in a tab
    /// (`openRexSession`, `openRexTerminal`).
    Open {
        host: EnvironmentHost,
        session: RexSession,
        terminal: Option<RexTerminalInfo>,
    },
    /// Open a session that is listed from an earlier reading: the host is read first, and
    /// the session opens as it is now (`openListedRexSession`).
    OpenListed {
        host: EnvironmentHost,
        session: RexSession,
    },
    /// Open one window of a session with its layout (`openRexWindow`).
    OpenWindow {
        host: EnvironmentHost,
        session: RexSession,
        window: String,
    },
    /// Ask for a name and start a session (`askNewRexSession`).
    NewSession {
        host: EnvironmentHost,
        server: SessionServer,
    },
    /// Start the Rex server of a host that has none running.
    StartServer { host: EnvironmentHost },
    /// A new terminal in a window of its own (`newRexTerminal`).
    NewTerminal {
        host: EnvironmentHost,
        session: RexSession,
    },
    /// A new terminal beside or below one (`splitRexTerminal`).
    Split {
        host: EnvironmentHost,
        session: RexSession,
        terminal: RexTerminalInfo,
        direction: PaneDirection,
    },
    RenameSession {
        host: EnvironmentHost,
        session: RexSession,
    },
    RenameWindow {
        host: EnvironmentHost,
        session: RexSession,
        window: RexWindow,
    },
    RenameTerminal {
        host: EnvironmentHost,
        session: RexSession,
        terminal: RexTerminalInfo,
    },
    EndSession {
        host: EnvironmentHost,
        session: RexSession,
    },
    CloseWindow {
        host: EnvironmentHost,
        session: RexSession,
        window: RexWindow,
    },
    CloseTerminal {
        host: EnvironmentHost,
        session: RexSession,
        terminal: RexTerminalInfo,
    },
    /// List the host's sessions in the sidebar again, by the key of the host.
    ShowInSidebar { host: String },
    /// Read the host's servers again: its sessions are on screen.
    Refresh { host: EnvironmentHost },
}

impl RexRequest {
    /// It puts a terminal on the tabs at once: a panel that fills the window makes room.
    pub fn opens(&self) -> bool {
        matches!(
            self,
            RexRequest::Open { .. } | RexRequest::OpenListed { .. } | RexRequest::OpenWindow { .. }
        )
    }
}

/// A button at the end of a line (`LineAction`).
#[derive(Debug, Clone, PartialEq)]
pub struct LineAction {
    pub label: &'static str,
    /// The icon, by its name under `assets/icons`.
    pub icon: &'static str,
    pub request: RexRequest,
}

/// An entry of a line's "…" menu.
#[derive(Debug, Clone, PartialEq)]
pub struct LineEntry {
    pub label: &'static str,
    pub request: RexRequest,
    /// A rule stands above it.
    pub divider: bool,
    pub destructive: bool,
}

impl LineEntry {
    fn new(label: &'static str, request: RexRequest) -> Self {
        Self {
            label,
            request,
            divider: false,
            destructive: false,
        }
    }

    fn divider(mut self) -> Self {
        self.divider = true;
        self
    }

    fn destructive(mut self) -> Self {
        self.destructive = true;
        self
    }
}

/// A session, a window or a terminal as one line.
#[derive(Debug, Clone, PartialEq)]
pub struct KeptLine {
    /// What it is filed under: the key its open state is kept by.
    pub key: String,
    /// How far beneath the heading: 1 for a session.
    pub depth: usize,
    /// Open or closed, for a line with lines beneath it.
    pub open: Option<bool>,
    pub mark: RexStateMark,
    pub title: String,
    pub detail: Option<String>,
    /// What its programs report, in a few words.
    pub status: Option<String>,
    /// Label and value pairs shown when the pointer rests on the line.
    pub hint: Vec<(&'static str, String)>,
    /// What a double click or Enter does: the same as its button.
    pub button: LineAction,
    /// What the "…" button is called.
    pub menu_label: String,
    pub menu: Vec<LineEntry>,
}

/// The section of one server on one host.
#[derive(Debug, Clone, PartialEq)]
pub struct KeptSection {
    pub server: SessionServer,
    /// The key the heading's open state is kept by.
    pub key: String,
    pub open: bool,
    pub version: Option<String>,
    /// How many sessions it keeps, or that it is not running.
    pub status: String,
    /// The buttons of the heading.
    pub actions: Vec<LineAction>,
    /// What stands beneath the heading in words.
    pub notes: Vec<String>,
    pub lines: Vec<KeptLine>,
    /// Its sessions are on screen and the server answers: it is read every few seconds.
    pub watch: bool,
}

/// What the panel knows that the section depends on.
pub struct SectionView<'a> {
    pub host: &'a EnvironmentHost,
    /// The search text in lower case; empty shows everything.
    pub filter: &'a str,
    /// The host's sessions are not listed in the sidebar.
    pub hidden: bool,
    /// Whether the line kept under a key is open, given what it is when nobody chose.
    pub is_open: &'a dyn Fn(&str, bool) -> bool,
}

fn matches(filter: &str, values: &[Option<&str>]) -> bool {
    filter.is_empty()
        || values
            .iter()
            .flatten()
            .any(|value| value.to_lowercase().contains(filter))
}

fn terminal_matches(filter: &str, terminal: &RexTerminalInfo, window: &RexWindow) -> bool {
    matches(
        filter,
        &[
            Some(&terminal.label),
            terminal.title.as_deref(),
            terminal.process.as_deref(),
            terminal.cwd.as_deref(),
            (window.named == Some(true)).then_some(window.label.as_str()),
        ],
    )
}

fn plural(count: usize, noun: &str) -> String {
    format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
}

fn said(text: &Option<String>) -> Option<&str> {
    text.as_deref().filter(|text| !text.is_empty())
}

/// The program and where it runs, for a terminal's detail.
fn whereabouts(terminal: &RexTerminalInfo, named: &str) -> Option<String> {
    let parts: Vec<&str> = [
        said(&terminal.process).filter(|process| *process != named),
        said(&terminal.cwd),
    ]
    .into_iter()
    .flatten()
    .collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

fn hint(rows: Vec<(&'static str, Option<String>)>) -> Vec<(&'static str, String)> {
    rows.into_iter()
        .filter_map(|(label, value)| Some((label, value.filter(|value| !value.is_empty())?)))
        .collect()
}

fn terminal_line(
    host: &EnvironmentHost,
    session: &RexSession,
    terminal: &RexTerminalInfo,
    key: &str,
    depth: usize,
) -> KeptLine {
    let name = rex_terminal_name(terminal, None);
    let status = terminal.status.as_ref();
    let split = |direction| RexRequest::Split {
        host: host.clone(),
        session: session.clone(),
        terminal: terminal.clone(),
        direction,
    };
    let mut menu = vec![
        LineEntry::new("New terminal to the right", split(PaneDirection::Right)),
        LineEntry::new("New terminal below", split(PaneDirection::Down)),
    ];
    // tmux names windows, not the panes that share one.
    if can_rename_rex_terminal(session, terminal) {
        menu.push(
            LineEntry::new(
                "Rename…",
                RexRequest::RenameTerminal {
                    host: host.clone(),
                    session: session.clone(),
                    terminal: terminal.clone(),
                },
            )
            .divider(),
        );
    }
    menu.push(
        LineEntry::new(
            "Close terminal…",
            RexRequest::CloseTerminal {
                host: host.clone(),
                session: session.clone(),
                terminal: terminal.clone(),
            },
        )
        .destructive(),
    );
    KeptLine {
        key: format!("{key}/{}", terminal.id),
        depth,
        open: None,
        mark: rex_state_mark([terminal], false, false),
        title: name.to_owned(),
        detail: whereabouts(terminal, name),
        status: rex_status_label(status),
        hint: hint(vec![
            (
                "Name",
                (terminal.named == Some(true)).then(|| terminal.label.clone()),
            ),
            ("Program", terminal.process.clone()),
            ("Directory", terminal.cwd.clone()),
            ("Title", terminal.title.clone()),
            (
                "Reports",
                status.and_then(|status| status.message.clone().or_else(|| status.title.clone())),
            ),
            ("Waits for", rex_waits_for(status).map(str::to_owned)),
            ("By", status.and_then(|status| status.app.clone())),
        ]),
        button: LineAction {
            label: "Attach in a tab",
            icon: "TerminalOutlined",
            request: RexRequest::Open {
                host: host.clone(),
                session: session.clone(),
                terminal: Some(terminal.clone()),
            },
        },
        menu_label: format!("More actions for {name}"),
        menu,
    }
}

/// The section of a server as the panel lists it, or nothing while a search finds none of
/// its sessions.
pub fn kept_section(
    environment: KeptEnvironment<'_>,
    view: &SectionView<'_>,
) -> Option<KeptSection> {
    let (host, filter) = (view.host, view.filter);
    let server = environment.server();
    let tmux = server == SessionServer::Tmux;
    let key = format!("{}/{}", host.key, server.as_str());
    let open = (view.is_open)(&key, true);
    let running = environment.running();
    let kept = environment.sessions();
    let sessions: Vec<&RexSession> = kept
        .iter()
        .filter(|session| {
            matches(filter, &[Some(&session.label)])
                || session.windows.iter().any(|window| {
                    window
                        .terminals
                        .iter()
                        .any(|terminal| terminal_matches(filter, terminal, window))
                })
        })
        .collect();
    if !filter.is_empty() && sessions.is_empty() {
        return None;
    }
    let unsupported = environment.unsupported();
    let detached_only = tmux && host.uses_system_open_ssh();

    let mut actions = Vec::new();
    if view.hidden {
        actions.push(LineAction {
            label: "Show its sessions in the sidebar",
            icon: "PushPinOutlined",
            request: RexRequest::ShowInSidebar {
                host: host.key.clone(),
            },
        });
    }
    if unsupported.is_none() && !detached_only {
        actions.push(if running {
            LineAction {
                label: "New session",
                icon: "AddOutlined",
                request: RexRequest::NewSession {
                    host: host.clone(),
                    server,
                },
            }
        } else {
            LineAction {
                label: "Start the Rex server",
                icon: "PlayArrowOutlined",
                request: RexRequest::StartServer { host: host.clone() },
            }
        });
    }

    let mut notes = Vec::new();
    let mut lines = Vec::new();
    if open {
        if !running {
            notes.push(format!(
                "Rex is installed, but no server is running{}. Start it to keep terminals running here.",
                if host.profile.is_some() {
                    " for this user"
                } else {
                    ""
                }
            ));
        }
        if let Some(unsupported) = unsupported {
            notes.push(unsupported.to_owned());
        }
        if detached_only && unsupported.is_none() {
            notes.push(
                "Listed, but not attached to from here: a tmux tab takes Muxus's own SSH connection, which this host is set up not to use (system OpenSSH)."
                    .to_owned(),
            );
        }
        if running && kept.is_empty() {
            notes.push(
                "No sessions yet. A session is a shell that keeps running when you close its tab or lose the connection."
                    .to_owned(),
            );
        }
        for session in sessions {
            session_lines(host, session, filter, &key, view.is_open, &mut lines);
        }
    }
    Some(KeptSection {
        server,
        open,
        version: environment.version().map(str::to_owned),
        status: if running {
            plural(kept.len(), "session")
        } else {
            "not running".to_owned()
        },
        actions,
        notes,
        lines,
        watch: open && environment.watched(),
        key,
    })
}

fn session_lines(
    host: &EnvironmentHost,
    session: &RexSession,
    filter: &str,
    key: &str,
    is_open: &dyn Fn(&str, bool) -> bool,
    lines: &mut Vec<KeptLine>,
) {
    let terminals = rex_terminals(session);
    let single = match terminals.as_slice() {
        [only] => Some(*only),
        _ => None,
    };
    let session_key = format!("{key}/{}", session.id);
    let expandable = terminals.len() > 1;
    let session_open = expandable && is_open(&session_key, true);
    let windows: Vec<&RexWindow> = session
        .windows
        .iter()
        .filter(|window| !window.terminals.is_empty())
        .collect();
    let show_windows = windows.len() > 1;
    let urgent = rex_most_urgent(terminals.iter().copied());
    let split = |terminal: &RexTerminalInfo, direction| RexRequest::Split {
        host: host.clone(),
        session: session.clone(),
        terminal: terminal.clone(),
        direction,
    };
    let mut menu = vec![LineEntry::new(
        "New terminal",
        RexRequest::NewTerminal {
            host: host.clone(),
            session: session.clone(),
        },
    )];
    if let Some(single) = single {
        menu.push(LineEntry::new(
            "New terminal to the right",
            split(single, PaneDirection::Right),
        ));
        menu.push(LineEntry::new(
            "New terminal below",
            split(single, PaneDirection::Down),
        ));
    }
    menu.push(
        LineEntry::new(
            "Rename…",
            RexRequest::RenameSession {
                host: host.clone(),
                session: session.clone(),
            },
        )
        .divider(),
    );
    menu.push(
        LineEntry::new(
            "End session…",
            RexRequest::EndSession {
                host: host.clone(),
                session: session.clone(),
            },
        )
        .destructive(),
    );
    lines.push(KeptLine {
        key: session_key.clone(),
        depth: 1,
        open: expandable.then_some(session_open),
        mark: rex_state_mark(terminals.iter().copied(), false, false),
        title: session.label.clone(),
        detail: match single {
            Some(single) => {
                Some(rex_whereabouts(session, Some(single))).filter(|at| !at.is_empty())
            }
            None if terminals.is_empty() => Some("empty".to_owned()),
            None => Some(format!(
                "{}{}",
                if show_windows {
                    format!("{} · ", plural(windows.len(), "window"))
                } else {
                    String::new()
                },
                plural(terminals.len(), "terminal")
            )),
        },
        status: rex_status_label(urgent),
        hint: hint(vec![
            ("Session", Some(session.label.clone())),
            ("Terminals", Some(terminals.len().to_string())),
            ("Program", single.and_then(|single| single.process.clone())),
            ("Directory", single.and_then(|single| single.cwd.clone())),
            ("Title", single.and_then(|single| single.title.clone())),
            (
                "Reports",
                urgent.and_then(|urgent| urgent.message.clone().or_else(|| urgent.title.clone())),
            ),
            ("Waits for", rex_waits_for(urgent).map(str::to_owned)),
        ]),
        button: LineAction {
            label: if terminals.len() > 1 {
                "Open with its layout"
            } else {
                "Attach in a tab"
            },
            icon: if terminals.len() > 1 {
                "ViewQuiltOutlined"
            } else {
                "TerminalOutlined"
            },
            request: RexRequest::Open {
                host: host.clone(),
                session: session.clone(),
                terminal: None,
            },
        },
        menu_label: format!("More actions for {}", session.label),
        menu,
    });
    if !session_open {
        return;
    }
    for window in windows {
        let shown: Vec<&RexTerminalInfo> = window
            .terminals
            .iter()
            .filter(|terminal| {
                matches(filter, &[Some(&session.label)])
                    || terminal_matches(filter, terminal, window)
            })
            .collect();
        if shown.is_empty() {
            continue;
        }
        if !show_windows {
            lines.extend(
                shown
                    .into_iter()
                    .map(|terminal| terminal_line(host, session, terminal, &session_key, 2)),
            );
            continue;
        }
        let window_key = format!("{session_key}/{}", window.id);
        let window_open = is_open(&window_key, true);
        let window_name = rex_window_name(session, window);
        lines.push(KeptLine {
            key: window_key.clone(),
            depth: 2,
            open: Some(window_open),
            mark: rex_state_mark(&window.terminals, false, false),
            title: window_name.clone(),
            detail: Some(plural(window.terminals.len(), "terminal")),
            status: rex_status_label(rex_most_urgent(&window.terminals)),
            hint: Vec::new(),
            button: LineAction {
                label: "Open with its layout",
                icon: "ViewQuiltOutlined",
                request: RexRequest::OpenWindow {
                    host: host.clone(),
                    session: session.clone(),
                    window: window.id.clone(),
                },
            },
            menu_label: format!("More actions for {window_name}"),
            menu: vec![
                LineEntry::new(
                    "Rename…",
                    RexRequest::RenameWindow {
                        host: host.clone(),
                        session: session.clone(),
                        window: window.clone(),
                    },
                )
                .divider(),
                LineEntry::new(
                    "Close window…",
                    RexRequest::CloseWindow {
                        host: host.clone(),
                        session: session.clone(),
                        window: window.clone(),
                    },
                )
                .destructive(),
            ],
        });
        if window_open {
            lines.extend(
                shown
                    .into_iter()
                    .map(|terminal| terminal_line(host, session, terminal, &window_key, 3)),
            );
        }
    }
}
