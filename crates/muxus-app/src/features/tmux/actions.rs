//! What the session rows and the tabs ask of a host's tmux, and how it is said when tmux
//! refuses (the tmux half of `rexAct`, `newRexSession`, `newRexTerminal`, `splitRexTerminal`,
//! `refreshRex` and `attachListedSession` in `client/src/rex-sessions.ts`, and of the
//! requests in `rex-actions.ts`).
//!
//! Each request is a [`TmuxAction`] sent with [`act`]; what it made opens with
//! `plan::open_made` or `plan::open_split`. Whoever asks reads the host again afterwards
//! ([`look_for_sessions`]) so the lists and the other tabs say the same.

use std::future::Future;

use muxus_core::tmux::{
    SessionServer, SplitSide, TmuxAction, TmuxActionResponse, TmuxPane, TmuxReadingResponse,
    TmuxSession, TmuxWindow,
};
use muxus_session::Backend;
use muxus_session::environments::EnvironmentSource;
use muxus_session::tmux::terminal::TmuxTarget;

use super::names::terminal_by_id;
use super::records::ListedHost;

/// Where the requests go: the backend, or a stand-in for tests.
pub trait TmuxApi {
    /// `GET /api/environments/…/sessions`, tmux's half.
    fn sessions(
        &self,
        source: EnvironmentSource,
        fresh: bool,
    ) -> impl Future<Output = Result<TmuxReadingResponse, String>>;
    /// `POST /api/environments/…/actions` with `kind: "tmux"`.
    fn act(
        &self,
        source: EnvironmentSource,
        action: TmuxAction,
    ) -> impl Future<Output = Result<TmuxActionResponse, String>>;
}

impl TmuxApi for Backend {
    async fn sessions(
        &self,
        source: EnvironmentSource,
        fresh: bool,
    ) -> Result<TmuxReadingResponse, String> {
        self.tmux_sessions(source, fresh)
            .await
            .map_err(|error| error.message)
    }

    async fn act(
        &self,
        source: EnvironmentSource,
        action: TmuxAction,
    ) -> Result<TmuxActionResponse, String> {
        self.tmux_action(source, action)
            .await
            .map_err(|error| error.message)
    }
}

/// Look for a host's tmux sessions. `fresh` asks the host itself where a reading of the
/// last seconds would do (`fetchKeptSessions`). What comes back goes to
/// `records::found_of` and `records::remember_tmux`.
pub async fn look_for_sessions(
    api: &impl TmuxApi,
    source: EnvironmentSource,
    fresh: bool,
) -> Result<TmuxReadingResponse, String> {
    api.sessions(source, fresh).await
}

/// Ask a host's tmux for something. The error is what to show: what tmux said, or that it
/// refused (`performKeptAction`).
pub async fn act(
    api: &impl TmuxApi,
    source: EnvironmentSource,
    action: TmuxAction,
) -> Result<TmuxActionResponse, String> {
    let result = api.act(source, action).await?;
    if !result.ok {
        return Err(if result.output.is_empty() {
            "tmux refused.".into()
        } else {
            result.output
        });
    }
    Ok(result)
}

/// As [`act`], for the tab of a pane: one that has no connection says so
/// (`rexSiblingProfile`).
pub async fn act_for_tab(
    api: &impl TmuxApi,
    source: Option<EnvironmentSource>,
    action: TmuxAction,
) -> Result<TmuxActionResponse, String> {
    let source = source.ok_or_else(|| "The session is not connected.".to_string())?;
    act(api, source, action).await
}

/// Start a session with one shell. An empty name lets tmux pick one (`newRexSession`).
pub fn new_session(name: Option<&str>) -> TmuxAction {
    TmuxAction::NewSession {
        name: name
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned),
    }
}

/// A new terminal in a window of its own in a session (`newRexTerminal`).
pub fn new_terminal(session: &TmuxSession) -> TmuxAction {
    TmuxAction::NewWindow {
        session: session.id.clone(),
    }
}

/// A new pane beside or below an existing one, split off in tmux (`splitRexTerminal`).
pub fn split(session: &TmuxSession, pane: &TmuxPane, direction: SplitSide) -> TmuxAction {
    TmuxAction::Split {
        session: session.id.clone(),
        block: pane.id.clone(),
        direction,
    }
}

/// Rename a session to what was typed; nothing for no name or the one it has
/// (`askRenameRexSession`).
pub fn rename_session(session: &TmuxSession, typed: &str) -> Option<TmuxAction> {
    let name = typed.trim();
    (!name.is_empty() && name != session.label).then(|| TmuxAction::RenameSession {
        session: session.id.clone(),
        name: name.to_owned(),
    })
}

/// Name a window; an empty name lets tmux name it after its program again. Nothing when
/// the name is the one it was given (`askRenameRexWindow`).
pub fn rename_window(
    session: &TmuxSession,
    window: &TmuxWindow,
    typed: &str,
) -> Option<TmuxAction> {
    let name = typed.trim();
    let given = if window.named == Some(true) {
        window.label.as_str()
    } else {
        ""
    };
    (name != given).then(|| TmuxAction::RenameWindow {
        session: session.id.clone(),
        window: window.id.clone(),
        name: name.to_owned(),
    })
}

/// Whether a pane can be given a name. tmux names windows, not panes, so a pane can where
/// it has its window to itself (`canRenameRexTerminal`).
pub fn can_rename_terminal(session: &TmuxSession, pane: &TmuxPane) -> bool {
    session.server() == SessionServer::Rex
        || session
            .window_of(&pane.id)
            .is_some_and(|window| window.terminals.len() == 1)
}

/// Name a pane through its window (`askRenameRexTerminal`). Nothing for a pane that shares
/// its window, or for the name it has.
pub fn rename_terminal(session: &TmuxSession, pane: &TmuxPane, typed: &str) -> Option<TmuxAction> {
    let window = session
        .window_of(&pane.id)
        .filter(|window| window.terminals.len() == 1 && pane.named != Some(true))?;
    rename_window(session, window, typed)
}

/// Ends the pane's program (`askCloseRexTerminal`).
pub fn close_terminal(session: &TmuxSession, pane: &TmuxPane) -> TmuxAction {
    TmuxAction::CloseTerminal {
        session: session.id.clone(),
        block: pane.id.clone(),
    }
}

pub fn close_window(session: &TmuxSession, window: &TmuxWindow) -> TmuxAction {
    TmuxAction::CloseWindow {
        session: session.id.clone(),
        window: window.id.clone(),
    }
}

/// Ends every program in the session (`askEndRexSession`).
pub fn end_session(session: &TmuxSession) -> TmuxAction {
    TmuxAction::EndSession {
        session: session.id.clone(),
    }
}

/// A session, or one pane of it, as it is now, for opening it from a list that shows what
/// was last read: one that ended in the meantime is said to be gone instead of being
/// started again under its name (`attachListedSession`). The error is told as information.
pub fn listed_now<'a>(
    host: &ListedHost,
    now: &'a [TmuxSession],
    session: &TmuxSession,
    pane: Option<&TmuxPane>,
) -> Result<(&'a TmuxSession, Option<&'a TmuxPane>), String> {
    let current = now
        .iter()
        .find(|candidate| candidate.id == session.id)
        .ok_or_else(|| format!("{} no longer runs on {}.", session.label, host.label))?;
    let Some(pane) = pane else {
        return Ok((current, None));
    };
    terminal_by_id(current, &pane.id)
        .map(|still| (current, Some(still)))
        .ok_or_else(|| format!("That terminal of {} has been closed.", session.label))
}

/// The folder a tab's pane is in, from a reading of its host: a shell in a pane may never
/// report one itself (`keptTerminalCwd`).
pub fn pane_folder(reading: &TmuxReadingResponse, target: &TmuxTarget) -> Option<String> {
    let (session, block) = (target.session.as_ref()?, target.block.as_ref()?);
    let environment = reading.environment.as_ref()?;
    let session = environment
        .sessions
        .iter()
        .find(|entry| entry.id == *session)?;
    terminal_by_id(session, block)?.cwd.clone()
}
