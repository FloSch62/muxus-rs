//! What tmux sessions, windows and panes are called in lists and on tabs (the tmux half of
//! `client/src/rex-session-info.ts`).

use muxus_core::tmux::{
    ProgramStatus, SessionServer, TmuxEnvironment, TmuxPane, TmuxSession, TmuxWindow,
};

/// A server's name as it is written for the person.
pub fn server_name(server: SessionServer) -> &'static str {
    match server {
        SessionServer::Tmux => "tmux",
        SessionServer::Rex => "Rex",
    }
}

/// A title that only says where a shell is: `user@host: ~/dir`, as a shell's prompt writes
/// it unless told otherwise, or the directory alone (`WHERE_TITLE`). A pane is listed
/// beneath its host with its directory beside it, so such a title would say both again.
fn only_says_where(title: &str) -> bool {
    let blank = |c: char| c.is_whitespace();
    if title.starts_with(['~', '/']) && !title.contains(blank) {
        return true;
    }
    let Some((user, rest)) = title.split_once('@') else {
        return false;
    };
    let plain =
        |part: &str| !part.is_empty() && !part.contains(|c: char| blank(c) || c == '@' || c == ':');
    if !plain(user) {
        return false;
    }
    match rest.split_once(':') {
        None => plain(rest),
        Some((host, dir)) => {
            plain(host) && dir.trim_start().starts_with(['~', '/']) && !dir.contains('\n')
        }
    }
}

/// The title of a pane where it says what runs in it. The title a program set does,
/// whatever it looks like: `user@host` from a program is a shell somewhere else. One a shell
/// wrote at its prompt, or one nobody can say who set, does unless it only says where the
/// shell is (`rexOwnTitle`).
pub fn own_title(pane: &TmuxPane) -> Option<&str> {
    let title = pane.title.as_deref()?.trim();
    if title.is_empty() {
        return None;
    }
    (pane.titled == Some(true) || !only_says_where(title)).then_some(title)
}

/// The name somebody gave a pane: tmux names windows, not panes, so it is the name of its
/// window where it has the window to itself (`rexGivenName`).
pub fn given_name<'a>(pane: &'a TmuxPane, window: Option<&'a TmuxWindow>) -> Option<&'a str> {
    if pane.named == Some(true) {
        return Some(&pane.label);
    }
    window
        .filter(|window| window.named == Some(true) && window.terminals.len() == 1)
        .map(|window| window.label.as_str())
}

/// What a pane is called beyond its program: the name it was given, else the title its
/// program set (`rexCalled`).
pub fn called<'a>(pane: &'a TmuxPane, window: Option<&'a TmuxWindow>) -> Option<&'a str> {
    given_name(pane, window).or_else(|| own_title(pane))
}

/// What a pane is best called: the name it was given, else the title its program gave it,
/// else the program, else tmux's own name for it (`rexTerminalName`).
pub fn terminal_name<'a>(pane: &'a TmuxPane, window: Option<&'a TmuxWindow>) -> &'a str {
    called(pane, window)
        .filter(|name| !name.is_empty())
        .or(pane.process.as_deref().filter(|name| !name.is_empty()))
        .unwrap_or(&pane.label)
}

fn same_name(one: &str, other: &str) -> bool {
    one.trim().to_lowercase() == other.trim().to_lowercase()
}

/// What a session's only pane is called, where that says more than the session's own name
/// (`rexOnlyTerminalCalled`).
pub fn only_terminal_called<'a>(session: &'a TmuxSession, pane: &'a TmuxPane) -> Option<&'a str> {
    called(pane, session.window_of(&pane.id))
        .filter(|called| !called.is_empty() && !same_name(called, &session.label))
}

/// What tells a session with one pane from its neighbours, beside its name: what the pane
/// is called or else its program, and where it runs (`rexWhereabouts`).
pub fn whereabouts(session: &TmuxSession, pane: Option<&TmuxPane>) -> String {
    let Some(pane) = pane else {
        return String::new();
    };
    [
        only_terminal_called(session, pane).or(pane.process.as_deref()),
        pane.cwd.as_deref(),
    ]
    .into_iter()
    .flatten()
    .filter(|part| !part.is_empty())
    .collect::<Vec<_>>()
    .join(" · ")
}

/// What a window is called in a list: the name it was given, else its place among the
/// session's windows that hold a pane, which are the ones a list shows (`rexWindowName`).
pub fn window_name(session: &TmuxSession, window: &TmuxWindow) -> String {
    if window.named == Some(true) {
        return window.label.clone();
    }
    let at = session
        .windows
        .iter()
        .filter(|candidate| !candidate.terminals.is_empty() || candidate.id == window.id)
        .position(|candidate| candidate.id == window.id);
    // `findIndex` gives -1 for a window that is not the session's, which reads "Window 0".
    format!("Window {}", at.map_or(0, |at| at + 1))
}

/// The tab of a pane: the session, and what the pane is called. A pane that is called
/// nothing is told from the others of its session by its program, and one that has the
/// session to itself needs no telling (`rexTabTitle`).
pub fn tab_title(session: &TmuxSession, pane: &TmuxPane) -> String {
    if let Some(called) = only_terminal_called(session, pane) {
        return format!("{} · {called}", session.label);
    }
    if session.terminals().take(2).count() < 2 {
        return session.label.clone();
    }
    let program = pane
        .process
        .as_deref()
        .filter(|program| !program.is_empty())
        .unwrap_or(&pane.label);
    format!("{} · {program}", session.label)
}

/// A program's own report in a few words, for the status column (`rexStatusLabel`).
pub fn status_label(status: Option<&ProgramStatus>) -> Option<String> {
    let status = status?;
    match status.state.as_str() {
        "blocked" => Some("waiting for you".into()),
        "working" => Some(match status.progress {
            // `Math.round`, which rounds a half up.
            Some(progress) => format!("working {}%", (progress + 0.5).floor()),
            None => "working".into(),
        }),
        "error" => Some("failed".into()),
        "done" => Some("done".into()),
        "idle" => None,
        other => Some(other.to_string()),
    }
}

/// What a program that waits for the person waits for, where it said (`rexWaitsFor`).
pub fn waits_for(status: Option<&ProgramStatus>) -> Option<&'static str> {
    let status = status.filter(|status| status.state == "blocked")?;
    match status.kind.as_deref()? {
        "permission" => Some("your permission"),
        "question" => Some("your answer"),
        "auth" => Some("you to sign in"),
        _ => None,
    }
}

/// What a report says beyond the few words of the status column, for its tooltip
/// (`rexStatusHint`).
pub fn status_hint(status: Option<&ProgramStatus>) -> Option<String> {
    let said = status?;
    let waits = waits_for(status).map(|waits| format!("Waiting for {waits}"));
    let more = said.message.clone().or_else(|| said.title.clone());
    let parts: Vec<String> = [waits, more]
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect();
    (!parts.is_empty()).then(|| parts.join(": "))
}

/// The report that matters most among several panes: one waiting for the person, then a
/// failure, then work (`rexMostUrgent`).
pub fn most_urgent<'a>(panes: impl IntoIterator<Item = &'a TmuxPane>) -> Option<&'a ProgramStatus> {
    const RANK: [&str; 4] = ["blocked", "error", "working", "done"];
    let mut best = None;
    let mut best_rank = RANK.len();
    for pane in panes {
        let Some(status) = &pane.status else { continue };
        if let Some(at) = RANK.iter().position(|state| *state == status.state)
            && at < best_rank
        {
            best = Some(status);
            best_rank = at;
        }
    }
    best
}

/// How many panes of a host's tmux wait for the person (`rexWaiting`).
pub fn waiting(environment: &TmuxEnvironment) -> usize {
    environment
        .sessions
        .iter()
        .flat_map(TmuxSession::terminals)
        .filter(|pane| {
            pane.status
                .as_ref()
                .is_some_and(|status| status.state == "blocked")
        })
        .count()
}

/// One pane of a session (`rexTerminalById`).
pub fn terminal_by_id<'a>(session: &'a TmuxSession, id: &str) -> Option<&'a TmuxPane> {
    session.terminals().find(|pane| pane.id == id)
}
