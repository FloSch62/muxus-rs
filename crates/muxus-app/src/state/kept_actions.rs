//! What a person does with a tab whose terminal a server on its host keeps: closing it by its
//! ×, ending the terminal or its whole session, asking for another terminal beside it
//! (`closeKeptTab`, `askEndGroupSession` and `confirmEndingOnServer` of `rex-actions.ts`,
//! `closeKeptAttachment` of `rex-sessions.ts`, `rexSiblingProfile` of `rex-tabs.ts`), and when
//! the window reads what a host keeps (`refreshRex`, `tendRexHost`). The words are upstream's;
//! both kinds of server share them through `server_name`.
//!
//! What is asked of a server goes through [`KeptRequest`], which has one arm per kind of
//! server. tmux has its arm; a Rex server's requests are an arm beside it.

use std::collections::HashMap;

use muxus_core::tmux::{SessionServer, SplitSide, TmuxAction, TmuxActionResponse};
use muxus_session::environments::EnvironmentSource;
use muxus_session::tmux::terminal::TmuxTarget;

use crate::features::environments::model::tab_runs_commands;
use crate::features::tmux::names::server_name;
use crate::features::tmux::plan::{sibling_action, sibling_target};
use crate::features::tmux::records::ListedHost;
use crate::hosts::host_sessions::tab_wsl_distribution;
use crate::hosts::sidebar_sessions::{KeptLink, KeptLinkReason, KeptLinkState};
use crate::model::SessionProfile;
use crate::state::kept_tabs::{kept_session_tabs, tmux_source};
use crate::state::pane_actions::{
    KeptTabCloseAction, can_end_tab_session, can_end_tab_terminal, member_name,
};
use crate::state::session_actions::{DontAskAgain, Question};
use crate::state::tab_groups::{group_key, kept_session};
use crate::state::tab_state::{TabStatus, TerminalTab};
use crate::state::workspace_layout::PaneDirection;

/// The button that ends a terminal, in the question about closing its tab and in the one
/// that follows the tab menu's "End terminal…".
pub const END_TERMINAL: &str = "End terminal";
/// The button that closes the tab and leaves its terminal running.
pub const DETACH: &str = "Detach";
/// What the two buttons say when the pointer rests on them.
pub const END_TERMINAL_HINT: &str = "Stop this terminal’s programs for everyone";
pub const DETACH_HINT: &str = "Keep this terminal running";
/// The small button beside the question's title, which opens the setting.
pub const CHANGE_DEFAULT: &str = "Change default…";
/// Said when the tab is no longer attached to what the question was about.
pub const TERMINAL_CHANGED: &str = "The terminal changed. Check the tab and try again.";
/// A group's row that ends its session, and what it says while no tab of it can.
pub const END_SESSION_ROW: &str = "End session…";
pub const RECONNECT_TO_END: &str = "Reconnect to end this session";

/// The question the × of a live kept terminal asks when the preference says to ask
/// (`chooseTerminalClose`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalClose {
    /// What the tab is called among those of its session.
    pub title: String,
    /// The session and where it runs, as one phrase.
    pub session: String,
}

impl TerminalClose {
    pub fn heading(&self) -> String {
        format!("Close “{}”?", self.title)
    }
}

/// What closing a kept terminal's tab comes to (`closeKeptTab`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeptClose {
    /// Not a live terminal a server keeps: nothing of this module.
    Plain,
    /// Close the tab; the terminal runs on.
    Detach,
    /// End the terminal on its server, after this question where one is asked.
    End(Option<Question>),
    /// Ask which of the two, or neither.
    Choose(TerminalClose),
}

/// What is done to the attachment of a tab (`closeKeptAttachment`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeptEnd {
    Detach,
    CloseTerminal,
    EndSession,
}

/// A request to the server that keeps a terminal, by the kind of server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeptRequest {
    Tmux(TmuxAction),
}

impl KeptRequest {
    pub fn server(&self) -> SessionServer {
        match self {
            KeptRequest::Tmux(_) => SessionServer::Tmux,
        }
    }
}

fn named(tab: &TerminalTab) -> Option<(SessionServer, String, String)> {
    let kept = kept_session(tab.profile.as_ref())?;
    let session = kept.session.filter(|session| !session.is_empty())?;
    let name = kept.name.filter(|name| !name.is_empty());
    Some((kept.kind, name.unwrap_or_else(|| session.clone()), session))
}

/// The question before something is ended on a server (`confirmEndingOnServer`): short, with
/// the box that stops it being asked. None while the setting says not to ask.
fn ending_question(
    confirm: bool,
    title: String,
    description: String,
    label: &str,
) -> Option<Question> {
    confirm.then(|| Question {
        title,
        description,
        confirm_label: label.to_owned(),
        destructive: true,
        compact: true,
        dont_ask_again: Some(DontAskAgain::EndOnServer),
    })
}

/// `closeKeptTab`: what closing the tab of a live kept terminal does under `action`. `title`
/// is the tab's name among its session's; `confirm_end` is the setting `confirmRexEnd`.
/// Choosing "End terminal" in the question about closing already confirms it, so that
/// question is asked whatever `confirm_end` says.
pub fn close_kept_tab(
    tab: &TerminalTab,
    title: &str,
    action: KeptTabCloseAction,
    confirm_end: bool,
) -> KeptClose {
    let Some((kind, name, _)) = named(tab).filter(|_| can_end_tab_terminal(tab)) else {
        return KeptClose::Plain;
    };
    let at = match &tab.profile {
        Some(SessionProfile::Ssh(ssh)) => ssh.target.as_str(),
        _ => "this computer",
    };
    let session = format!("{} session “{name}” on {at}", server_name(kind));
    match action {
        KeptTabCloseAction::Detach => KeptClose::Detach,
        KeptTabCloseAction::End => KeptClose::End(ending_question(
            confirm_end,
            format!("End terminal “{title}”?"),
            format!(
                "This stops the program in this terminal of the {session} for everyone. Other terminals keep running."
            ),
            END_TERMINAL,
        )),
        KeptTabCloseAction::Ask => KeptClose::Choose(TerminalClose {
            title: title.to_owned(),
            session,
        }),
    }
}

/// `requestCloseTabTerminal`: what the × of a tab does. Only the × of a live kept terminal
/// follows the preference; every other close of such a tab detaches.
pub fn close_by_button(
    tab: &TerminalTab,
    tabs: &[TerminalTab],
    action: KeptTabCloseAction,
    confirm_end: bool,
) -> KeptClose {
    if !can_end_tab_terminal(tab) {
        return KeptClose::Plain;
    }
    close_kept_tab(tab, &member_name(tab, Some(tabs)), action, confirm_end)
}

/// `askEndGroupSession`: the question before a whole session is ended, or `Some(None)` where
/// it ends without one. None for a tab whose session cannot be ended.
pub fn end_session_question(tab: &TerminalTab, confirm_end: bool) -> Option<Option<Question>> {
    let (kind, name, _) = named(tab).filter(|_| can_end_tab_session(tab))?;
    let at = match &tab.profile {
        Some(SessionProfile::Ssh(ssh)) => match ssh.user.as_deref().filter(|user| !user.is_empty())
        {
            Some(user) => format!("{user}@{}", ssh.target),
            None => ssh.target.clone(),
        },
        _ => "this computer".to_owned(),
    };
    Some(ending_question(
        confirm_end,
        format!("End {} session “{name}”?", server_name(kind)),
        format!("All terminals in this session on {at} will stop for everyone."),
        "End session",
    ))
}

/// The tab of a group that can end the group's session: the tab itself, else the first of
/// its mates that can (`sessionTab` of `GroupControls.tsx`).
pub fn session_tab<'a>(
    tab: &'a TerminalTab,
    members: &[&'a TerminalTab],
) -> Option<&'a TerminalTab> {
    kept_session(tab.profile.as_ref())?;
    if can_end_tab_session(tab) {
        return Some(tab);
    }
    members
        .iter()
        .copied()
        .find(|member| can_end_tab_session(member))
}

/// `sameAttachment`: a terminal may have been replaced or attached again while a question
/// was open.
pub fn same_attachment(current: &TerminalTab, requested: &TerminalTab) -> bool {
    let block = |tab: &TerminalTab| kept_session(tab.profile.as_ref()).and_then(|kept| kept.block);
    current.id == requested.id
        && group_key(current) == group_key(requested)
        && block(current) == block(requested)
        && current.reconnect_request == requested.reconnect_request
}

/// Whether `requested`, as it was when the question was asked, is still what its tab shows
/// (the check of `closeKeptAttachment` after its questions).
pub fn still_attached(tabs: &[TerminalTab], requested: &TerminalTab) -> bool {
    tabs.iter()
        .find(|tab| tab.id == requested.id)
        .is_some_and(|current| {
            can_end_tab_session(current)
                && current.conn_id == requested.conn_id
                && same_attachment(current, requested)
        })
}

/// The tabs an ending closes, as they are now: the tab's own, or every tab of its session.
pub fn affected_tabs(tabs: &[TerminalTab], tab: &TerminalTab, how: KeptEnd) -> Vec<TerminalTab> {
    if how == KeptEnd::EndSession {
        kept_session_tabs(tabs, tab).into_iter().cloned().collect()
    } else {
        vec![tab.clone()]
    }
}

/// Whether `how` can be done to the attachment of `tab` at all.
pub fn can_end(tab: &TerminalTab, how: KeptEnd) -> bool {
    let Some(kept) = kept_session(tab.profile.as_ref()) else {
        return false;
    };
    kept.session.is_some_and(|session| !session.is_empty())
        && can_end_tab_session(tab)
        && (how == KeptEnd::EndSession || kept.block.is_some_and(|block| !block.is_empty()))
}

/// What ending asks of the tab's server; nothing for a detach, which asks nothing of it.
pub fn end_request(tab: &TerminalTab, how: KeptEnd) -> Option<KeptRequest> {
    let kept = kept_session(tab.profile.as_ref())?;
    let session = kept.session.filter(|session| !session.is_empty())?;
    match (kept.kind, how) {
        (_, KeptEnd::Detach) => None,
        (SessionServer::Tmux, KeptEnd::EndSession) => {
            Some(KeptRequest::Tmux(TmuxAction::EndSession { session }))
        }
        (SessionServer::Tmux, KeptEnd::CloseTerminal) => {
            Some(KeptRequest::Tmux(TmuxAction::CloseTerminal {
                session,
                block: kept.block?,
            }))
        }
        // A Rex server's requests are its package's.
        (SessionServer::Rex, _) => None,
    }
}

/// The tabs to close once the server has ended what was asked: those of `affected` that
/// still show what they showed. An exit can clear a tab's connection before the answer
/// arrives, so the connection is not compared here.
pub fn ended_now(tabs: &[TerminalTab], affected: &[TerminalTab]) -> Vec<String> {
    affected
        .iter()
        .filter(|previous| {
            tabs.iter()
                .find(|tab| tab.id == previous.id)
                .is_some_and(|tab| same_attachment(tab, previous))
        })
        .map(|tab| tab.id.clone())
        .collect()
}

/// What to say when a server did not do what it was asked (`performKeptAction`).
pub fn refusal(server: SessionServer, output: &str) -> String {
    match output.trim() {
        "" => format!("{} refused.", server_name(server)),
        said => said.to_owned(),
    }
}

/// Said to a tab that has no connection its server could be asked over.
pub const NOT_CONNECTED: &str = "The session is not connected.";

fn side_of(direction: PaneDirection) -> SplitSide {
    match direction {
        PaneDirection::Left => SplitSide::Left,
        PaneDirection::Right => SplitSide::Right,
        PaneDirection::Up => SplitSide::Up,
        PaneDirection::Down => SplitSide::Down,
    }
}

fn environment_of(
    profile: &SessionProfile,
) -> Option<&muxus_core::environments::EnvironmentTarget> {
    match profile {
        SessionProfile::Local(local) => local.environment.as_ref(),
        SessionProfile::Ssh(ssh) => ssh.environment.as_ref(),
        _ => None,
    }
}

/// What another terminal of a tab's session asks of its server (`rexSiblingProfile`): split
/// the way the pane is split here, so the server keeps the arrangement, or without a side a
/// window of its own. Nothing for a tab that is not attached to a terminal a server named.
pub fn sibling_request(tab: &TerminalTab, direction: Option<PaneDirection>) -> Option<KeptRequest> {
    let profile = tab.profile.as_ref()?;
    match kept_session(Some(profile))?.kind {
        SessionServer::Tmux => {
            let target = TmuxTarget::of(environment_of(profile))?;
            sibling_action(&target, direction.map(side_of)).map(KeptRequest::Tmux)
        }
        // A Rex server's requests are its package's.
        SessionServer::Rex => None,
    }
}

/// The profile of the tab that shows what [`sibling_request`] made, or what to say when the
/// server made nothing: an answer without a terminal is a refusal too.
pub fn sibling_profile(
    profile: &SessionProfile,
    answer: &TmuxActionResponse,
) -> Result<SessionProfile, String> {
    let made = answer
        .made
        .as_ref()
        .filter(|_| answer.ok)
        .ok_or_else(|| refusal(SessionServer::Tmux, &answer.output))?;
    let target = TmuxTarget::of(environment_of(profile)).ok_or(NOT_CONNECTED)?;
    let environment = Some(sibling_target(&target, made).environment());
    Ok(match profile.clone() {
        SessionProfile::Local(mut local) => {
            local.environment = environment;
            SessionProfile::Local(local)
        }
        SessionProfile::Ssh(mut ssh) => {
            ssh.environment = environment;
            SessionProfile::Ssh(ssh)
        }
        other => other,
    })
}

/// How long the window waits after a server's news before it reads the host again, so a
/// burst of news is one reading (`NEWS_READ_MS`).
pub const NEWS_READ_MS: u64 = 700;
/// How often the hosts whose sessions are listed are looked at while the window is visible
/// (`TEND_MS` of `useSidebarSessions.ts`).
pub const TEND_MS: u64 = 4_000;

/// Readings that failed in a row, by host. One failure passes; after two the host says that
/// its list is not current (`refreshRex`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FailedReadings(HashMap<String, u32>);

impl FailedReadings {
    pub fn read(&mut self, key: &str) {
        self.0.remove(key);
    }

    /// The link to show after this failure, once it is the second in a row.
    pub fn failed(&mut self, key: &str, said: &str) -> Option<KeptLink> {
        let count = self.0.entry(key.to_owned()).or_default();
        *count += 1;
        (*count >= 2).then(|| KeptLink {
            state: KeptLinkState::Live,
            reason: None,
            problem: Some(format!("The sessions could not be read just now: {said}")),
        })
    }
}

/// What one look at a listed host that cannot be read comes to (`tendRexHost`, the part
/// that connects to nothing): the link its row shows from now on, or None to leave it.
/// `asks` says that the host's login needs a person; `background` that the host is to be
/// kept current without one.
pub fn unreachable_link(link: Option<&KeptLink>, asks: bool, background: bool) -> Option<KeptLink> {
    if link.is_some_and(|link| link.state == KeptLinkState::Connecting) {
        return None;
    }
    let offline = link.is_some_and(|link| link.state == KeptLinkState::Offline);
    let login = KeptLink {
        state: KeptLinkState::Offline,
        reason: Some(KeptLinkReason::Login),
        problem: None,
    };
    if !background {
        return (!offline).then(|| {
            if asks {
                login
            } else {
                KeptLink::of(KeptLinkState::Offline)
            }
        });
    }
    if asks {
        let said = link.is_some_and(|link| offline && link.reason == Some(KeptLinkReason::Login));
        return (!said).then_some(login);
    }
    (!offline).then(|| KeptLink::of(KeptLinkState::Offline))
}

/// The link of a host after a login the person asked for did not get through
/// (`askedConnect`). `asked`: the login put a question to them; `own_doing`: they closed it
/// or gave up, which is nothing to tell them about; `asks`: the host is known to ask.
pub fn link_after_failed_login(
    asked: bool,
    asks: bool,
    own_doing: bool,
    problem: Option<String>,
) -> KeptLink {
    if own_doing {
        return KeptLink {
            state: KeptLinkState::Offline,
            reason: (asked || asks).then_some(KeptLinkReason::Login),
            problem: None,
        };
    }
    KeptLink {
        state: KeptLinkState::Offline,
        reason: Some(if asked {
            KeptLinkReason::Login
        } else {
            KeptLinkReason::Unreachable
        }),
        problem,
    }
}

/// Whether a tab is a session of `host`, whatever it shows there: by the saved host where
/// there is one, else by the address (`sameHost` of `environments.ts`). A local tab is of
/// this computer unless its shell runs in a WSL distribution.
pub fn tab_on_host(tab: &TerminalTab, host: &ListedHost) -> bool {
    if host.wsl().is_some() {
        return false;
    }
    let Some(of_host) = host.rest.get("profile") else {
        return matches!(tab.profile, Some(SessionProfile::Local(_))) && tab.wsl.is_none();
    };
    let Some(SessionProfile::Ssh(ssh)) = &tab.profile else {
        return false;
    };
    let text = |name: &str| of_host.get(name).and_then(|value| value.as_str());
    match text("profileId").filter(|id| !id.is_empty()) {
        Some(id) => ssh.profile_id.as_deref() == Some(id),
        None => ssh.profile_id.is_none() && text("target") == Some(ssh.target.as_str()),
    }
}

/// Where the server that keeps a tab's terminal is asked for something: on this computer,
/// in the tab's WSL distribution, or over its own connection (`tabKeptSource`). None while
/// the tab has no connection, and for a shell of WSL whose distribution is not known yet.
pub fn tab_kept_source(tab: &TerminalTab) -> Option<EnvironmentSource> {
    tmux_source(tab).or_else(|| tab_wsl_distribution(tab).map(EnvironmentSource::wsl))
}

/// Where a host's servers are read without a login of the window's own: on this computer,
/// or over the connection of a tab that runs commands there (`environmentSource` with
/// `liveConnectionFor`). None for a host nothing is connected to, and for a WSL
/// distribution, whose source the WSL code names.
pub fn reading_source(tabs: &[TerminalTab], host: &ListedHost) -> Option<EnvironmentSource> {
    if host.wsl().is_some() {
        return None;
    }
    if !host.is_remote() {
        return Some(EnvironmentSource::Local);
    }
    tabs.iter()
        .filter(|tab| tab.status == TabStatus::Connected && tab_on_host(tab, host))
        .filter(|tab| tab_runs_commands(tab.system_open_ssh, tab.sftp_available))
        .find_map(|tab| tab.conn_id.as_deref().map(EnvironmentSource::ssh))
}

/// What the background tried for a host in this run (`QuietTries`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QuietTries {
    /// A connection was up at some point in this run.
    pub reached: bool,
    /// Milliseconds since the epoch.
    pub tried_at: i64,
    /// Tries in a row that did not get through.
    pub failures: u32,
}

/// How soon a connection that dropped is made again.
pub const QUIET_REDIAL_MS: i64 = 3_000;
/// The first wait after a try that did not get through; it doubles up to the longest.
pub const QUIET_RETRY_MS: i64 = 15_000;
pub const QUIET_RETRY_MAX_MS: i64 = 5 * 60_000;
/// After this many tries in a row the background stops until something changes.
pub const QUIET_RETRY_LIMIT: u32 = 12;
/// Background logins under way at once.
pub const QUIET_PARALLEL: usize = 6;

impl QuietTries {
    /// A connection is up, or was until just now.
    pub fn reached(now: i64) -> Self {
        Self {
            reached: true,
            tried_at: now,
            failures: 0,
        }
    }

    /// One more try that did not get through.
    pub fn failed(previous: Option<Self>, now: i64) -> Self {
        Self {
            reached: previous.is_some_and(|tries| tries.reached),
            tried_at: now,
            failures: previous.map_or(0, |tries| tries.failures) + 1,
        }
    }
}

/// `quietTryDue`: whether the background may try a host again now.
pub fn quiet_try_due(tries: Option<&QuietTries>, now: i64) -> bool {
    let Some(tries) = tries else {
        return true;
    };
    if tries.failures >= QUIET_RETRY_LIMIT {
        return false;
    }
    let wait = match tries.failures {
        0 => QUIET_REDIAL_MS,
        failures => QUIET_RETRY_MS
            .saturating_mul(1_i64 << (failures - 1).min(30))
            .min(QUIET_RETRY_MAX_MS),
    };
    now - tries.tried_at >= wait
}

/// `retryUnreachableRexHosts`: the network may lead somewhere else now, so a host that could
/// not be reached is tried at the next look, unless it was tried in the last seconds.
pub fn retry_unreachable(tries: &mut HashMap<String, QuietTries>, now: i64) {
    for tried in tries.values_mut() {
        if tried.failures == 0 || now - tried.tried_at < QUIET_RETRY_MS {
            continue;
        }
        tried.failures = 1;
        tried.tried_at = 0;
    }
}

#[cfg(test)]
mod tests;
