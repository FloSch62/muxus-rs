//! What Rex sessions, windows and terminals are called in lists and on tabs, and what their
//! programs report in a few words (port of `client/src/rex-session-info.ts`).

use std::sync::LazyLock;

use muxus_core::js::js_trim;
use muxus_core::rex::{
    RexEnvironment, RexProgramStatus, RexSession, RexTerminalInfo, RexWindow, SessionServer,
};
use regex::Regex;

use super::hosts::{RexHostRecord, record_has_server};

/// A server's name as it is written for the person.
pub fn server_name(server: SessionServer) -> &'static str {
    match server {
        SessionServer::Tmux => "tmux",
        SessionServer::Rex => "Rex",
    }
}

/// What keeps a host's sessions, in words: `Rex`, `tmux`, or both. tmux is installed nearly
/// everywhere, so it is only named where it keeps something or is all there is.
pub fn kept_servers_label(record: Option<&RexHostRecord>) -> &'static str {
    let rex = record.is_none() || record_has_server(record, SessionServer::Rex);
    let tmux = record.is_some_and(|record| {
        record_has_server(Some(record), SessionServer::Tmux)
            && (!rex
                || record
                    .sessions
                    .iter()
                    .any(|session| session.server() == SessionServer::Tmux))
    });
    match (rex, tmux) {
        (true, true) => "Rex and tmux",
        (_, true) => "tmux",
        _ => "Rex",
    }
}

/// Every terminal of a session, window by window.
pub fn rex_terminals(session: &RexSession) -> Vec<&RexTerminalInfo> {
    session.terminals().collect()
}

/// A title that only says where a shell is: `user@host: ~/dir`, as a shell's prompt writes it
/// unless told otherwise, or the directory alone. A terminal is listed beneath its host with
/// its directory beside it, so such a title would say both again, and at length.
///
/// The classes are the ones the pattern has in JavaScript: its white space, and a dot that
/// matches anything but the end of a line.
static WHERE_TITLE: LazyLock<Regex> = LazyLock::new(|| {
    const SPACE: &str = r"\t\n\x0B\x0C\r \x{a0}\x{1680}\x{2000}-\x{200a}\x{2028}\x{2029}\x{202f}\x{205f}\x{3000}\x{feff}";
    const LINE_END: &str = r"\n\r\x{2028}\x{2029}";
    Regex::new(&format!(
        r"^(?:[^{SPACE}@:]+@[^{SPACE}@:]+(?::[{SPACE}]*[~/][^{LINE_END}]*)?|[~/][^{SPACE}]*)$"
    ))
    .expect("the pattern of a title that says where a shell is")
});

/// The title of a terminal where it says what runs in it. The title a program set does,
/// whatever it looks like: `user@host` from a program is a shell somewhere else. One a shell
/// wrote at its prompt, or one nobody can say who set, does unless it only says where the
/// shell is.
pub fn rex_own_title(terminal: &RexTerminalInfo) -> Option<&str> {
    let title = js_trim(terminal.title.as_deref()?);
    if title.is_empty() {
        return None;
    }
    (terminal.titled == Some(true) || !WHERE_TITLE.is_match(title)).then_some(title)
}

/// The window of a session that holds a terminal.
pub fn rex_window_of<'a>(
    session: &'a RexSession,
    terminal: &RexTerminalInfo,
) -> Option<&'a RexWindow> {
    session.window_of(&terminal.id)
}

/// The name somebody gave a terminal, a person or a program in it: its own
/// (`rex block rename`, `rex split --label`), or the one of its window when it has the
/// window to itself (`rex window rename`, `rex window new Tests`).
pub fn rex_given_name<'a>(
    terminal: &'a RexTerminalInfo,
    window: Option<&'a RexWindow>,
) -> Option<&'a str> {
    if terminal.named == Some(true) {
        return Some(&terminal.label);
    }
    window
        .filter(|window| window.named == Some(true) && window.terminals.len() == 1)
        .map(|window| window.label.as_str())
}

/// What a terminal is called beyond its program: the name it was given, else the title its
/// program set.
pub fn rex_called<'a>(
    terminal: &'a RexTerminalInfo,
    window: Option<&'a RexWindow>,
) -> Option<&'a str> {
    rex_given_name(terminal, window).or_else(|| rex_own_title(terminal))
}

/// What a terminal is best called: the name it was given, else the title its program gave it,
/// else the program, else Rex's own name for it. A title that is only the shell's
/// `user@host: directory` is no name, and the program is taken instead.
pub fn rex_terminal_name<'a>(
    terminal: &'a RexTerminalInfo,
    window: Option<&'a RexWindow>,
) -> &'a str {
    rex_called(terminal, window)
        .filter(|name| !name.is_empty())
        .or(terminal.process.as_deref().filter(|name| !name.is_empty()))
        .unwrap_or(&terminal.label)
}

fn same_name(one: &str, other: &str) -> bool {
    js_trim(one).to_lowercase() == js_trim(other).to_lowercase()
}

/// What a session's only terminal is called, where that says more than the session's own
/// name. A program that names its session after what it does mostly sets its title to the
/// same.
pub fn rex_only_terminal_called<'a>(
    session: &'a RexSession,
    terminal: &'a RexTerminalInfo,
) -> Option<&'a str> {
    rex_called(terminal, rex_window_of(session, terminal))
        .filter(|called| !called.is_empty() && !same_name(called, &session.label))
}

/// What tells a session with one terminal from its neighbours, beside its name: what the
/// terminal is called or else its program, and where it runs.
pub fn rex_whereabouts(session: &RexSession, terminal: Option<&RexTerminalInfo>) -> String {
    let Some(terminal) = terminal else {
        return String::new();
    };
    [
        rex_only_terminal_called(session, terminal).or(terminal.process.as_deref()),
        terminal.cwd.as_deref(),
    ]
    .into_iter()
    .flatten()
    .filter(|part| !part.is_empty())
    .collect::<Vec<_>>()
    .join(" · ")
}

/// What a window is called in a list: the name it was given, else its place among the
/// session's windows that hold a terminal, which are the ones a list shows. Rex's own name
/// for a window is made from its id.
pub fn rex_window_name(session: &RexSession, window: &RexWindow) -> String {
    if window.named == Some(true) {
        return window.label.clone();
    }
    let at = session
        .windows
        .iter()
        .filter(|candidate| !candidate.terminals.is_empty() || candidate.id == window.id)
        .position(|candidate| candidate.id == window.id);
    // A window that is not the session's has no place among them, which reads "Window 0".
    format!("Window {}", at.map_or(0, |at| at + 1))
}

/// The tab of a terminal: the session, and what the terminal is called, by the name it was
/// given or the title its program set. A terminal that is called nothing is told from the
/// others of its session by its program, and one that has the session to itself needs no
/// telling.
pub fn rex_tab_title(session: &RexSession, terminal: &RexTerminalInfo) -> String {
    if let Some(called) = rex_only_terminal_called(session, terminal) {
        return format!("{} · {called}", session.label);
    }
    if session.terminals().take(2).count() < 2 {
        return session.label.clone();
    }
    let program = terminal
        .process
        .as_deref()
        .filter(|program| !program.is_empty())
        .unwrap_or(&terminal.label);
    format!("{} · {program}", session.label)
}

/// A program's own report in a few words, for the status column.
pub fn rex_status_label(status: Option<&RexProgramStatus>) -> Option<String> {
    let status = status?;
    match status.state.as_str() {
        "blocked" => Some("waiting for you".into()),
        "working" => Some(match status.progress {
            // Rounded as `Math.round` does it, a half upwards.
            Some(progress) => format!("working {}%", (progress + 0.5).floor()),
            None => "working".into(),
        }),
        "error" => Some("failed".into()),
        "done" => Some("done".into()),
        "idle" => None,
        other => Some(other.to_owned()),
    }
}

/// What a program that waits for the person waits for, where it said: for a tooltip, not for
/// the row.
pub fn rex_waits_for(status: Option<&RexProgramStatus>) -> Option<&'static str> {
    let status = status.filter(|status| status.state == "blocked")?;
    match status.kind.as_deref()? {
        "permission" => Some("your permission"),
        "question" => Some("your answer"),
        "auth" => Some("you to sign in"),
        _ => None,
    }
}

/// What a report says beyond the few words of the status column, for its tooltip.
pub fn rex_status_hint(status: Option<&RexProgramStatus>) -> Option<String> {
    let said = status?;
    let waits = rex_waits_for(status).map(|waits| format!("Waiting for {waits}"));
    let more = said.message.clone().or_else(|| said.title.clone());
    let parts: Vec<String> = [waits, more]
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect();
    (!parts.is_empty()).then(|| parts.join(": "))
}

/// The report that matters most among several terminals: one waiting for the user, then a
/// failure, then work.
pub fn rex_most_urgent<'a>(
    terminals: impl IntoIterator<Item = &'a RexTerminalInfo>,
) -> Option<&'a RexProgramStatus> {
    const RANK: [&str; 4] = ["blocked", "error", "working", "done"];
    let mut best = None;
    let mut best_rank = RANK.len();
    for terminal in terminals {
        let Some(status) = &terminal.status else {
            continue;
        };
        if let Some(at) = RANK.iter().position(|state| *state == status.state)
            && at < best_rank
        {
            best = Some(status);
            best_rank = at;
        }
    }
    best
}

/// How many terminals of a server wait for the user.
pub fn rex_waiting(environment: &RexEnvironment) -> usize {
    environment
        .sessions
        .iter()
        .flat_map(RexSession::terminals)
        .filter(|terminal| {
            terminal
                .status
                .as_ref()
                .is_some_and(|status| status.state == "blocked")
        })
        .count()
}

/// One terminal of a session.
pub fn rex_terminal_by_id<'a>(session: &'a RexSession, id: &str) -> Option<&'a RexTerminalInfo> {
    session.terminals().find(|terminal| terminal.id == id)
}
