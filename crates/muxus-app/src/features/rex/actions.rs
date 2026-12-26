//! What the sidebar and the panel ask before they change something on a Rex server or in a
//! host's tmux (port of `client/src/rex-actions.ts`): each question as the words of its
//! dialog, and what its answer does.
//!
//! Nothing is asked here. A function says what its menu entry comes to ([`Asked`]): nothing,
//! something done right away, or a question whose answer says what is done
//! ([`RexAsk::answer`]). What is done is a [`RexDeed`], which
//! [`super::hub::RexHub::rex_do`] carries out.

use muxus_core::protocol::SessionProfile;
use muxus_core::rex::{RexAction, RexSession, RexTerminalInfo, RexWindow, SessionServer};
use muxus_store::prefs::state::KeptTabCloseAction;

use super::RexPrefs;
use super::info::{
    rex_given_name, rex_terminal_name, rex_terminals, rex_window_name, rex_window_of, server_name,
};
use super::sessions::{CloseKept, KeptAction, can_end_tab_session, can_end_tab_terminal};
use super::tabs::kept_target;
use crate::features::environments::model::EnvironmentHost;
use crate::state::tabs::TerminalTab;

fn said(text: &Option<String>) -> Option<&str> {
    text.as_deref().filter(|text| !text.is_empty())
}

fn plural(count: usize, noun: &str) -> String {
    format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
}

/// What tmux takes for a name: one line without `#`, which it would read as the start of a
/// format. It writes a `.` or `:` in a session's name as `_` (`tmuxNameProblem`).
pub fn tmux_name_problem(name: &str) -> Option<&'static str> {
    name.contains('#')
        .then_some("tmux reads # as the start of a format: leave it out.")
}

// ---------------------------------------------------------------------------
// The questions
// ---------------------------------------------------------------------------

/// A name is asked for (the options of `promptForText`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NameQuestion {
    pub title: String,
    pub description: Option<String>,
    pub label: &'static str,
    pub placeholder: Option<String>,
    /// What the field holds when the dialog opens.
    pub initial: String,
    /// An empty name can be submitted.
    pub allow_empty: bool,
    pub confirm_label: &'static str,
    /// The server the name is for, which decides what it takes for one.
    pub server: SessionServer,
}

impl NameQuestion {
    /// Why what was typed is no name the server takes, to show beneath the field.
    pub fn problem(&self, typed: &str) -> Option<&'static str> {
        let entered = typed.trim();
        if entered.is_empty() || self.server != SessionServer::Tmux {
            return None;
        }
        tmux_name_problem(entered)
    }

    /// What the dialog hands back for what was typed: nothing while it cannot be submitted.
    pub fn submitted(&self, typed: &str) -> Option<String> {
        let entered = typed.trim();
        ((self.allow_empty || !entered.is_empty()) && self.problem(entered).is_none())
            .then(|| entered.to_owned())
    }
}

/// The label of the box of a question before something ends on a server.
pub const DONT_ASK_AGAIN: &str = "Don’t ask again";

/// The question before something ends on a server (`confirmEndingOnServer`), which a person
/// who ends sessions all day can turn off from the question itself. The setting that brings
/// it back is under Settings → Rex & tmux.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndQuestion {
    pub title: String,
    pub description: String,
    pub confirm_label: &'static str,
    /// The small dialog with its buttons in one row.
    pub compact: bool,
    pub destructive: bool,
    /// The box beside the buttons: ticked and confirmed, nothing of this kind is asked
    /// again.
    pub checkbox: &'static str,
}

impl EndQuestion {
    fn new(title: String, description: String, confirm_label: &'static str) -> Self {
        Self {
            title,
            description,
            confirm_label,
            compact: true,
            destructive: true,
            checkbox: DONT_ASK_AGAIN,
        }
    }
}

/// What the close button of a tab does about the terminal it shows (`chooseTerminalClose`):
/// the tab detaches, the terminal ends, or nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloseQuestion {
    /// The heading of the dialog.
    pub title: String,
    /// What the terminal is called, as the heading quotes it.
    pub name: String,
    /// The session it is in and where, beneath the heading.
    pub session: String,
    /// Ends the terminal. Choosing it already confirms it.
    pub end_label: &'static str,
    pub end_hint: &'static str,
    pub cancel_label: &'static str,
    /// The button in focus.
    pub detach_label: &'static str,
    pub detach_hint: &'static str,
    /// The button beside the heading, which opens Settings → Rex & tmux.
    pub settings_hint: &'static str,
}

impl CloseQuestion {
    fn new(name: &str, session: String) -> Self {
        Self {
            title: format!("Close “{name}”?"),
            name: name.to_owned(),
            session,
            end_label: "End terminal",
            end_hint: "Stop this terminal’s programs for everyone",
            cancel_label: "Cancel",
            detach_label: "Detach",
            detach_hint: "Keep this terminal running",
            settings_hint: "Change default…",
        }
    }
}

/// A question, as the words of its dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RexQuestion {
    Name(NameQuestion),
    End(EndQuestion),
    Close(CloseQuestion),
}

/// How a question ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RexAnswer {
    /// Cancelled or closed.
    Dismissed,
    /// The name as the dialog hands it back ([`NameQuestion::submitted`]).
    Name(String),
    /// Confirmed, with the box of the question ticked or not.
    Confirmed { dont_ask_again: bool },
    /// Of a [`CloseQuestion`]: close the tab and keep the terminal running.
    Detach,
    /// Of a [`CloseQuestion`]: end the terminal.
    End,
}

// ---------------------------------------------------------------------------
// What an answer does
// ---------------------------------------------------------------------------

/// The tabs to close once the server ended what they showed (`closeEndedRexTabs`).
#[derive(Debug, Clone, PartialEq)]
pub struct EndedTabs {
    pub session: RexSession,
    /// The terminals that ended; all of the session's when none is named.
    pub terminals: Option<Vec<String>>,
}

/// What is done about a server once the person agreed, or without a question.
#[derive(Debug, Clone, PartialEq)]
pub enum RexDeed {
    /// Start a session with one shell and attach to it; without a name the server picks one.
    NewSession {
        host: EnvironmentHost,
        name: Option<String>,
        server: SessionServer,
    },
    /// Ask the server for something, and close the tabs of what ended when it did.
    Act {
        host: EnvironmentHost,
        action: KeptAction,
        ended: Option<EndedTabs>,
    },
    /// Detach a tab from its terminal, end that terminal, or end its whole session, over
    /// the tab's own login.
    CloseAttachment {
        tab: Box<TerminalTab>,
        action: CloseKept,
    },
}

/// What an answer comes to.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Answered {
    /// What is done now; nothing when the question was dismissed or nothing changes.
    pub deed: Option<RexDeed>,
    /// The box was ticked: the `confirmRexEnd` preference goes off.
    pub stop_asking: bool,
}

#[derive(Debug, Clone, PartialEq)]
enum Then {
    NewSession {
        host: EnvironmentHost,
        server: SessionServer,
    },
    RenameSession {
        host: EnvironmentHost,
        session: RexSession,
    },
    /// A window or a terminal gets another name, or its name taken away.
    Rename {
        host: EnvironmentHost,
        given: String,
        /// The action with the name still to fill in.
        action: KeptAction,
    },
    Do(RexDeed),
    CloseTab(Box<TerminalTab>),
}

/// A question, and what its answer does.
#[derive(Debug, Clone, PartialEq)]
pub struct RexAsk {
    pub question: RexQuestion,
    then: Then,
}

fn named(action: KeptAction, name: String) -> KeptAction {
    match action {
        KeptAction::Rex(RexAction::RenameWindow {
            session, window, ..
        }) => KeptAction::Rex(RexAction::RenameWindow {
            session,
            window,
            name,
        }),
        KeptAction::Rex(RexAction::RenameTerminal { session, block, .. }) => {
            KeptAction::Rex(RexAction::RenameTerminal {
                session,
                block,
                name,
            })
        }
        KeptAction::Tmux(muxus_core::tmux::TmuxAction::RenameWindow {
            session, window, ..
        }) => KeptAction::Tmux(muxus_core::tmux::TmuxAction::RenameWindow {
            session,
            window,
            name,
        }),
        other => other,
    }
}

impl RexAsk {
    /// What the answer does.
    pub fn answer(self, answer: RexAnswer) -> Answered {
        let deed = |deed: RexDeed| Answered {
            deed: Some(deed),
            stop_asking: false,
        };
        match (self.then, answer) {
            (Then::NewSession { host, server }, RexAnswer::Name(name)) => {
                let name = name.trim();
                deed(RexDeed::NewSession {
                    host,
                    name: (!name.is_empty()).then(|| name.to_owned()),
                    server,
                })
            }
            (Then::RenameSession { host, session }, RexAnswer::Name(name)) => {
                let name = name.trim();
                if name.is_empty() || name == session.label {
                    return Answered::default();
                }
                deed(RexDeed::Act {
                    host,
                    action: KeptAction::rename_session(session.server(), &session.id, name),
                    ended: None,
                })
            }
            (
                Then::Rename {
                    host,
                    given,
                    action,
                },
                RexAnswer::Name(name),
            ) => {
                // Nothing when the name is the one it has.
                let name = name.trim();
                if name == given {
                    return Answered::default();
                }
                deed(RexDeed::Act {
                    host,
                    action: named(action, name.to_owned()),
                    ended: None,
                })
            }
            (Then::Do(done), RexAnswer::Confirmed { dont_ask_again }) => Answered {
                deed: Some(done),
                stop_asking: dont_ask_again,
            },
            (Then::CloseTab(tab), RexAnswer::Detach) => deed(RexDeed::CloseAttachment {
                tab,
                action: CloseKept::Detach,
            }),
            // Choosing End there already confirms it.
            (Then::CloseTab(tab), RexAnswer::End) => deed(RexDeed::CloseAttachment {
                tab,
                action: CloseKept::CloseTerminal,
            }),
            _ => Answered::default(),
        }
    }
}

/// What a menu entry or a button comes to.
#[derive(Debug, Clone, PartialEq)]
pub enum Asked {
    /// Nothing to ask and nothing to do.
    Nothing,
    /// Nothing is asked: this is done right away.
    Do(Box<RexDeed>),
    /// The person is asked first.
    Ask(Box<RexAsk>),
}

impl Asked {
    fn ask(question: RexQuestion, then: Then) -> Self {
        Asked::Ask(Box::new(RexAsk { question, then }))
    }

    /// The question, where one is asked.
    pub fn question(&self) -> Option<&RexQuestion> {
        match self {
            Asked::Ask(ask) => Some(&ask.question),
            _ => None,
        }
    }

    /// What is done without a question, or after it was answered with `answer`.
    pub fn answered(self, answer: RexAnswer) -> Answered {
        match self {
            Asked::Nothing => Answered::default(),
            Asked::Do(deed) => Answered {
                deed: Some(*deed),
                stop_asking: false,
            },
            Asked::Ask(ask) => ask.answer(answer),
        }
    }
}

/// Something ends on a server: asked about first, unless the person turned the question
/// off.
fn confirm_ending(prefs: &RexPrefs, question: EndQuestion, deed: RexDeed) -> Asked {
    if !prefs.confirm_rex_end {
        return Asked::Do(Box::new(deed));
    }
    Asked::ask(RexQuestion::End(question), Then::Do(deed))
}

fn whereabouts(host: &EnvironmentHost) -> String {
    if host.profile.is_some() {
        format!("on {}", host.label)
    } else if said(&host.wsl).is_some() {
        format!("in {}", host.label)
    } else {
        "on this computer".to_owned()
    }
}

/// Ask for a name and start a session with one shell, attached in a new tab
/// (`askNewRexSession`).
pub fn ask_new_rex_session(host: &EnvironmentHost, server: SessionServer) -> Asked {
    let called = server_name(server);
    Asked::ask(
        RexQuestion::Name(NameQuestion {
            title: format!("New {called} session"),
            description: Some(format!(
                "A shell {} that keeps running when the tab closes or the connection drops.",
                whereabouts(host)
            )),
            label: "Name",
            placeholder: Some(format!("Leave empty and {called} picks one")),
            initial: String::new(),
            allow_empty: true,
            confirm_label: "Start",
            server,
        }),
        Then::NewSession {
            host: host.clone(),
            server,
        },
    )
}

/// Ask for another name for a session (`askRenameRexSession`).
pub fn ask_rename_rex_session(host: &EnvironmentHost, session: &RexSession) -> Asked {
    Asked::ask(
        RexQuestion::Name(NameQuestion {
            title: format!("Rename {}", session.label),
            description: None,
            label: "Name",
            placeholder: None,
            initial: session.label.clone(),
            allow_empty: false,
            confirm_label: "Rename",
            server: session.server(),
        }),
        Then::RenameSession {
            host: host.clone(),
            session: session.clone(),
        },
    )
}

/// The question for the name of a window or a terminal (`askName`).
fn ask_name(
    host: &EnvironmentHost,
    title: String,
    given: Option<&str>,
    description: &str,
    action: KeptAction,
) -> Asked {
    let given = given.unwrap_or_default().to_owned();
    Asked::ask(
        RexQuestion::Name(NameQuestion {
            title,
            description: Some(description.to_owned()),
            label: "Name",
            placeholder: None,
            initial: given.clone(),
            // Without a name it is called after what runs in it again.
            allow_empty: true,
            confirm_label: "Rename",
            server: action.server(),
        }),
        Then::Rename {
            host: host.clone(),
            given,
            action,
        },
    )
}

/// Name a window of a session, as `rex window rename` and tmux's `rename-window` do
/// (`askRenameRexWindow`).
pub fn ask_rename_rex_window(
    host: &EnvironmentHost,
    session: &RexSession,
    window: &RexWindow,
) -> Asked {
    let server = session.server();
    ask_name(
        host,
        format!("Rename {}", rex_window_name(session, window)),
        (window.named == Some(true)).then_some(window.label.as_str()),
        if server == SessionServer::Tmux {
            "Every client of the session shows the name. Leave it empty and tmux names the window after its program again."
        } else {
            "Every client of the session shows the name. Leave it empty to take the name away."
        },
        KeptAction::rename_window(server, &session.id, &window.id, ""),
    )
}

/// Whether a terminal can be given a name (`canRenameRexTerminal`). A Rex terminal always
/// can. tmux names windows, not panes, so a pane can where it has its window to itself.
pub fn can_rename_rex_terminal(session: &RexSession, terminal: &RexTerminalInfo) -> bool {
    session.server() == SessionServer::Rex
        || rex_window_of(session, terminal).is_some_and(|window| window.terminals.len() == 1)
}

/// Name a terminal (`askRenameRexTerminal`). One that has its window to itself is named
/// through the window, which is what Rex's own clients put on its tab and all tmux has; a
/// Rex terminal that shares a window, or already has a name of its own, gets the name
/// itself.
pub fn ask_rename_rex_terminal(
    host: &EnvironmentHost,
    session: &RexSession,
    terminal: &RexTerminalInfo,
) -> Asked {
    let server = session.server();
    let window = rex_window_of(session, terminal);
    let through_window =
        window.filter(|window| window.terminals.len() == 1 && terminal.named != Some(true));
    if server == SessionServer::Tmux && through_window.is_none() {
        return Asked::Nothing;
    }
    ask_name(
        host,
        format!("Rename {}", rex_terminal_name(terminal, window)),
        rex_given_name(terminal, window),
        "Every client of the session shows the name. Leave it empty and the terminal is called after what runs in it.",
        match through_window {
            Some(window) => KeptAction::rename_window(server, &session.id, &window.id, ""),
            None => KeptAction::Rex(RexAction::RenameTerminal {
                session: session.id.clone(),
                block: terminal.id.clone(),
                name: String::new(),
            }),
        },
    )
}

/// The session a tab shows as a question names it: which server keeps it, what it is
/// called and where.
fn tab_session(tab: &TerminalTab) -> Option<(SessionServer, &str)> {
    let target = kept_target(tab.profile.as_ref())?;
    let session = said(&target.terminal.session)?;
    Some((
        target.server,
        said(&target.terminal.name).unwrap_or(session),
    ))
}

/// What the close button of a tab attached to a kept terminal does (`closeKeptTab`), as
/// the `keptTabCloseAction` setting or the menu says: detach, end the terminal, or ask
/// which. `title` is what the tab is called among the tabs of its session.
pub fn close_kept_tab(
    tab: &TerminalTab,
    title: &str,
    action: KeptTabCloseAction,
    prefs: &RexPrefs,
) -> Asked {
    let Some((server, name)) = tab_session(tab).filter(|_| can_end_tab_terminal(tab)) else {
        return Asked::Nothing;
    };
    let place = match &tab.profile {
        Some(SessionProfile::Ssh(profile)) => profile.target.as_str(),
        _ => "this computer",
    };
    let session = format!("{} session “{name}” on {place}", server_name(server));
    let close = |action| RexDeed::CloseAttachment {
        tab: Box::new(tab.clone()),
        action,
    };
    match action {
        KeptTabCloseAction::End => confirm_ending(
            prefs,
            EndQuestion::new(
                format!("End terminal “{title}”?"),
                format!(
                    "This stops the program in this terminal of the {session} for everyone. Other terminals keep running."
                ),
                "End terminal",
            ),
            close(CloseKept::CloseTerminal),
        ),
        KeptTabCloseAction::Detach => Asked::Do(Box::new(close(CloseKept::Detach))),
        // Choosing End here already confirms it. This choice is never skipped because
        // confirmations are turned off.
        KeptTabCloseAction::Ask => Asked::ask(
            RexQuestion::Close(CloseQuestion::new(title, session)),
            Then::CloseTab(Box::new(tab.clone())),
        ),
    }
}

/// End the whole session a tab shows, for everyone (`askEndGroupSession`).
pub fn ask_end_group_session(tab: &TerminalTab, prefs: &RexPrefs) -> Asked {
    let Some((server, name)) = tab_session(tab).filter(|_| can_end_tab_session(tab)) else {
        return Asked::Nothing;
    };
    let place = match &tab.profile {
        Some(SessionProfile::Ssh(profile)) => match said(&profile.user) {
            Some(user) => format!("{user}@{}", profile.target),
            None => profile.target.clone(),
        },
        _ => "this computer".to_owned(),
    };
    confirm_ending(
        prefs,
        EndQuestion::new(
            format!("End {} session “{name}”?", server_name(server)),
            format!("All terminals in this session on {place} will stop for everyone."),
            "End session",
        ),
        RexDeed::CloseAttachment {
            tab: Box::new(tab.clone()),
            action: CloseKept::EndSession,
        },
    )
}

/// End a listed session and close the tabs that show it (`askEndRexSession`).
pub fn ask_end_rex_session(
    host: &EnvironmentHost,
    session: &RexSession,
    prefs: &RexPrefs,
) -> Asked {
    let count = rex_terminals(session).len();
    let (closes, it) = if count == 1 {
        ("Its terminal closes".to_owned(), "it")
    } else {
        (format!("Its {count} terminals close"), "them")
    };
    confirm_ending(
        prefs,
        EndQuestion::new(
            format!("End {}?", session.label),
            format!(
                "{closes} and the programs in {it} are ended, on the server and for every client. The tabs that show {it} close."
            ),
            "End session",
        ),
        RexDeed::Act {
            host: host.clone(),
            action: KeptAction::end_session(session.server(), &session.id),
            ended: Some(EndedTabs {
                session: session.clone(),
                terminals: None,
            }),
        },
    )
}

/// Close one terminal of a listed session, and the tab that shows it
/// (`askCloseRexTerminal`).
pub fn ask_close_rex_terminal(
    host: &EnvironmentHost,
    session: &RexSession,
    terminal: &RexTerminalInfo,
    prefs: &RexPrefs,
) -> Asked {
    confirm_ending(
        prefs,
        EndQuestion::new(
            format!(
                "Close {}?",
                rex_terminal_name(terminal, rex_window_of(session, terminal))
            ),
            "The terminal closes on the server and the program in it is ended.".to_owned(),
            "Close terminal",
        ),
        RexDeed::Act {
            host: host.clone(),
            action: KeptAction::close_terminal(session.server(), &session.id, &terminal.id),
            ended: Some(EndedTabs {
                session: session.clone(),
                terminals: Some(vec![terminal.id.clone()]),
            }),
        },
    )
}

/// Close one window of a listed session, and the tabs of its terminals
/// (`askCloseRexWindow`).
pub fn ask_close_rex_window(
    host: &EnvironmentHost,
    session: &RexSession,
    window: &RexWindow,
    prefs: &RexPrefs,
) -> Asked {
    confirm_ending(
        prefs,
        EndQuestion::new(
            format!("Close {}?", rex_window_name(session, window)),
            format!(
                "{} close on the server and the programs in them are ended.",
                plural(window.terminals.len(), "terminal")
            ),
            "Close window",
        ),
        RexDeed::Act {
            host: host.clone(),
            action: KeptAction::close_window(session.server(), &session.id, &window.id),
            ended: Some(EndedTabs {
                session: session.clone(),
                terminals: Some(
                    window
                        .terminals
                        .iter()
                        .map(|terminal| terminal.id.clone())
                        .collect(),
                ),
            }),
        },
    )
}
