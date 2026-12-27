//! Opening, splitting and closing sessions from the chrome: the tab-side half of
//! `client/src/session-actions.ts`. What it asks a person is returned as a [`Question`] for
//! the window to put; what it asks a Rex server or tmux for is handed in by the caller.

use std::time::{Duration, Instant};

use crate::hosts::{ManagedHost, managed_host_key};
use crate::model::SessionProfile;
use crate::state::pane_actions::{
    choose_in_tab_view, choose_pane, connection_protocol, disconnects_on_close, is_kept_tab,
    is_web_profile, shows_kept_terminal, split_session, split_session_to_tab_view,
};
use crate::state::tab_titles::tab_title;
use crate::state::tabs::{
    SessionSetEntry, TabPatch, TabStatus, TabsState, TerminalTab, can_reopen, is_empty_tab,
    is_remote_session_tab,
};
use crate::state::workspace_layout::{PaneDirection, PaneTool, find_pane};
use muxus_core::api::AppWindowLaunch;

/// How long a launch swallows an identical repeat. A tab appears instantly but
/// spends its first second connecting, so a double-click on a host reads as "the
/// first click missed" long before there is anything on screen to say otherwise.
pub const REPEAT_LAUNCH: Duration = Duration::from_millis(500);

/// The last launch, for collapsing a burst of identical launches into one session.
#[derive(Clone, Debug, Default)]
pub struct LaunchGuard {
    last: Option<(String, String, Instant)>,
}

impl LaunchGuard {
    /// Collapse a burst of identical launches into one session, handing every
    /// caller in the burst the same tab. The window slides with each suppressed
    /// click, so mashing a row still yields one tab; a deliberate second session
    /// is one short pause away.
    pub fn launch_once(
        &mut self,
        tabs: &mut TabsState,
        key: String,
        now: Instant,
        launch: impl FnOnce(&mut TabsState) -> String,
    ) -> String {
        // A guard that outlives its tab would swallow the very click meant to
        // bring the session back, so a closed tab ends the window early.
        if let Some((last_key, id, at)) = &mut self.last
            && *last_key == key
            && tabs.tab(id).is_some()
            && now
                .checked_duration_since(*at)
                .is_some_and(|elapsed| elapsed < REPEAT_LAUNCH)
        {
            *at = now;
            return id.clone();
        }
        let id = launch(tabs);
        self.last = Some((key, id.clone(), now));
        id
    }
}

/// Turn the active (or requested) blank tab into this session, when there is one.
fn replace_active_empty(
    tabs: &mut TabsState,
    profile: &SessionProfile,
    title: &str,
    requested: Option<&str>,
) -> Option<String> {
    let id = match requested {
        Some(id) => Some(id.to_string()),
        None => tabs
            .active_tab()
            .filter(|tab| is_empty_tab(tab))
            .map(|tab| tab.id.clone()),
    }?;
    // A pane that asks what to show becomes the session, where it stands.
    if tabs.tab(&id).is_some_and(|tab| tab.new_pane.is_some()) {
        let entry = SessionSetEntry {
            profile: profile.clone(),
            title: title.to_owned(),
            color: None,
        };
        return Some(tabs.open_pane(entry, None, None, Some(&id)));
    }
    tabs.replace_empty(&id, profile.clone(), title)
        .then_some(id)
}

pub fn open_or_replace(
    tabs: &mut TabsState,
    profile: SessionProfile,
    title: &str,
    replace: Option<&str>,
) -> String {
    replace_active_empty(tabs, &profile, title, replace)
        .unwrap_or_else(|| tabs.open(profile, title))
}

/// What a launcher opens where new terminals are sessions a Rex server or tmux keeps: given
/// the profile of an ordinary tab, and the id of the saved host it is of (nothing for an SSH
/// destination), the profile to open (`newTerminalsServer` in `connectTarget`,
/// `savedHostSessionProfile`). The caller's, which knows the hosts servers were found on.
pub type AsNewTerminal<'a> = &'a dyn Fn(SessionProfile, Option<&str>) -> SessionProfile;

/// The server a profile asks for a session of its own, as the launchers tell one launch from
/// another by it: a click that starts a kept session is not a repeat of one that did not.
fn kept_server(profile: &SessionProfile) -> &'static str {
    let environment = match profile {
        SessionProfile::Ssh(profile) => profile.environment.as_ref(),
        SessionProfile::Local(profile) => profile.environment.as_ref(),
        _ => None,
    };
    environment
        .and_then(|environment| environment.session_server())
        .map_or("", |server| server.as_str())
}

/// `connectTarget`: an ssh_config alias or an ad-hoc `[user@]host[:port]`, as an ordinary
/// session (`plain`).
pub fn connect_target(
    tabs: &mut TabsState,
    guard: &mut LaunchGuard,
    target: &str,
    title: &str,
    replace: Option<&str>,
    now: Instant,
) -> String {
    connect_target_as(tabs, guard, target, title, replace, now, &|profile, _| {
        profile
    })
}

/// `connectTarget` where new terminals may be sessions a server keeps.
pub fn connect_target_as(
    tabs: &mut TabsState,
    guard: &mut LaunchGuard,
    target: &str,
    title: &str,
    replace: Option<&str>,
    now: Instant,
    as_new: AsNewTerminal<'_>,
) -> String {
    let profile = as_new(crate::model::ssh_profile(target), None);
    let key = format!(
        "ssh:{target}:{}:{}",
        kept_server(&profile),
        replace.unwrap_or("")
    );
    guard.launch_once(tabs, key, now, |tabs| {
        open_or_replace(tabs, profile, title, replace)
    })
}

/// How a host is opened (`OpenOptions` of `session-actions.ts`, as far as a saved page
/// goes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenOptions {
    /// The page was given a place in the window, which it takes whatever it says about
    /// browsers (`inTab`).
    pub in_tab: bool,
    /// Pages are shown in tabs here (`webTabsAvailable`). Without it a browser shows every
    /// page.
    pub page_tabs: bool,
}

impl Default for OpenOptions {
    fn default() -> Self {
        Self {
            in_tab: false,
            page_tabs: muxus_webview::AVAILABLE,
        }
    }
}

impl OpenOptions {
    /// What is dropped or picked for a place in the window belongs there.
    pub fn in_tab() -> Self {
        Self {
            in_tab: true,
            ..Self::default()
        }
    }
}

/// `fillsNewPane`: whether what opens now fills a pane that was just added: the tab named,
/// or the one in front. What is picked for such a pane belongs there.
fn fills_new_pane(tabs: &TabsState, tab_id: Option<&str>) -> bool {
    let tab = match tab_id {
        Some(id) => tabs.tab(id),
        None => tabs.active_tab(),
    };
    tab.is_some_and(|tab| tab.new_pane.is_some())
}

/// `openWebTab`: the tab of this window that shows a saved page, when the tab in front is
/// not one that still asks what to show.
fn open_web_tab(tabs: &TabsState, host_id: &str) -> Option<String> {
    if tabs
        .active_tab()
        .is_some_and(|active| is_empty_tab(active) || active.new_pane.is_some())
    {
        return None;
    }
    tabs.tabs
        .iter()
        .find(|tab| {
            tab.tool.is_none()
                && matches!(&tab.profile, Some(SessionProfile::Web(page))
                    if page.profile_id.as_deref() == Some(host_id))
        })
        .map(|tab| tab.id.clone())
}

/// `connectManagedHost`: connect a listed host with its display name and color
/// carried into the tab, preserving the visual cue after the sidebar is hidden. An ordinary
/// session (`plain`).
///
/// A saved page that opens in a browser instead has no tab: the answer is empty, and the
/// window hands the page over.
pub fn connect_managed_host(
    tabs: &mut TabsState,
    guard: &mut LaunchGuard,
    host: &ManagedHost,
    replace: Option<&str>,
    now: Instant,
) -> String {
    connect_managed_host_with(tabs, guard, host, replace, OpenOptions::default(), now)
}

/// [`connect_managed_host`] with what `OpenOptions` says about a saved page.
pub fn connect_managed_host_with(
    tabs: &mut TabsState,
    guard: &mut LaunchGuard,
    host: &ManagedHost,
    replace: Option<&str>,
    options: OpenOptions,
    now: Instant,
) -> String {
    connect_managed_host_as(tabs, guard, host, replace, options, now, &|profile, _| {
        profile
    })
}

/// `connectManagedHost` where new terminals may be sessions a server keeps.
pub fn connect_managed_host_as(
    tabs: &mut TabsState,
    guard: &mut LaunchGuard,
    host: &ManagedHost,
    replace: Option<&str>,
    options: OpenOptions,
    now: Instant,
    as_new: AsNewTerminal<'_>,
) -> String {
    let color = host.metadata().and_then(|metadata| metadata.color.clone());
    let id = match host {
        ManagedHost::Ssh(entry) => {
            let title = entry
                .metadata
                .as_ref()
                .and_then(|metadata| metadata.display_name.clone())
                .unwrap_or_else(|| entry.alias.clone());
            connect_target_as(tabs, guard, &entry.alias, &title, replace, now, as_new)
        }
        // A distribution is entered by the shell that stands for it.
        ManagedHost::Wsl(entry) => {
            let (profile, title) =
                crate::features::launcher::sessions::local_shell_session(&entry.launcher, as_new);
            open_local_terminal(tabs, guard, profile, &title, replace, now)
        }
        ManagedHost::Profile(entry) => {
            if let muxus_core::protocol::SavedHostSessionProfile::Web(page) = &entry.profile {
                // Only a build with page views shows a page in a tab; elsewhere a browser
                // does.
                if !options.page_tabs {
                    return String::new();
                }
                // A page set to open in the browser does, unless it was given a place in
                // the window.
                if page.open_in_browser == Some(true)
                    && !options.in_tab
                    && !fills_new_pane(tabs, replace)
                {
                    return String::new();
                }
                // A page that is open comes to the front, unless a place was picked for
                // another view of it.
                if replace.is_none()
                    && let Some(open) = open_web_tab(tabs, &entry.id)
                {
                    tabs.activate(&open);
                    return open;
                }
            }
            let profile = as_new(
                with_profile_id(entry.profile.to_session_profile(), &entry.id),
                Some(&entry.id),
            );
            let title = host.display_name().to_string();
            let key = format!(
                "saved:{}:{}:{}",
                entry.id,
                kept_server(&profile),
                replace.unwrap_or("")
            );
            guard.launch_once(tabs, key, now, |tabs| {
                open_or_replace(tabs, profile, &title, replace)
            })
        }
    };
    if let Some(color) = color {
        tabs.update(
            &id,
            TabPatch {
                color: Some(Some(color)),
                ..Default::default()
            },
        );
    }
    id
}

/// What `openPageInItsBrowser` does once a browser took the page: the "New tab" it was
/// picked in has nothing left to show. Whether a tab closed.
pub fn close_picked_empty_tab(tabs: &mut TabsState, picked: Option<&str>) -> bool {
    let Some(id) = picked else {
        return false;
    };
    if !tabs.tab(id).is_some_and(is_empty_tab) {
        return false;
    }
    tabs.close(id);
    true
}

/// One host of `launchManagedHostGroup`: its profile, title and color for
/// [`TabsState::launch_set`]. A saved page is one of them where it opens in a tab; the
/// pages a browser shows are taken out by the window before. Ordinary sessions.
pub fn session_set_entry(host: &ManagedHost) -> Option<crate::state::tabs::SessionSetEntry> {
    session_set_entry_as(host, &|profile, _| profile)
}

/// [`session_set_entry`] where new terminals may be sessions a server keeps.
pub fn session_set_entry_as(
    host: &ManagedHost,
    as_new: AsNewTerminal<'_>,
) -> Option<crate::state::tabs::SessionSetEntry> {
    let color = host.metadata().and_then(|metadata| metadata.color.clone());
    Some(match host {
        ManagedHost::Ssh(entry) => crate::state::tabs::SessionSetEntry {
            profile: as_new(crate::model::ssh_profile(entry.alias.clone()), None),
            title: entry
                .metadata
                .as_ref()
                .and_then(|metadata| metadata.display_name.clone())
                .unwrap_or_else(|| entry.alias.clone()),
            color,
        },
        ManagedHost::Profile(entry) => crate::state::tabs::SessionSetEntry {
            profile: as_new(
                with_profile_id(entry.profile.to_session_profile(), &entry.id),
                Some(&entry.id),
            ),
            title: host.display_name().to_string(),
            color,
        },
        ManagedHost::Wsl(entry) => {
            let (profile, title) =
                crate::features::launcher::sessions::local_shell_session(&entry.launcher, as_new);
            crate::state::tabs::SessionSetEntry {
                profile,
                title,
                color,
            }
        }
    })
}

/// `launchLocalTerminal`: open a local shell (`openLocalTerminal` resolves
/// the profile and title from the preferences).
pub fn open_local_terminal(
    tabs: &mut TabsState,
    guard: &mut LaunchGuard,
    profile: SessionProfile,
    title: &str,
    replace: Option<&str>,
    now: Instant,
) -> String {
    let key = format!("local:{profile:?}:{}", replace.unwrap_or(""));
    guard.launch_once(tabs, key, now, |tabs| {
        open_or_replace(tabs, profile, title, replace)
    })
}

/// `openEmptyTab`: a blank tab that lets the user choose what kind of session to start. Given
/// a pane, as its own + does, the tab goes there and tiling ends.
pub fn open_empty_tab(tabs: &mut TabsState, pane_id: Option<&str>) -> String {
    if let Some(pane_id) = pane_id {
        tabs.focus_pane(pane_id);
        tabs.stop_tiling();
    }
    tabs.open_empty()
}

/// `openSessionProfile`: a tab for a profile built elsewhere, such as from an ssh:// or
/// telnet:// link.
pub fn open_session_profile(
    tabs: &mut TabsState,
    guard: &mut LaunchGuard,
    profile: SessionProfile,
    title: &str,
    color: Option<String>,
    now: Instant,
) -> String {
    let key = format!(
        "profile:{}",
        serde_json::to_string(&profile).unwrap_or_default()
    );
    let id = guard.launch_once(tabs, key, now, |tabs| {
        open_or_replace(tabs, profile, title, None)
    });
    if let Some(color) = color.filter(|color| !color.is_empty()) {
        tabs.update(
            &id,
            TabPatch {
                color: Some(Some(color)),
                ..Default::default()
            },
        );
    }
    id
}

/// So many hosts are opened at once without a question.
pub const OPEN_HOSTS_UNASKED: usize = 10;

/// A question put before something is done (the options of `confirmAction`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Question {
    pub title: String,
    pub description: String,
    pub confirm_label: String,
    pub destructive: bool,
    pub compact: bool,
    /// "Don’t ask again", and the preference ticking it switches off.
    pub dont_ask_again: Option<DontAskAgain>,
}

/// The label of the checkbox a [`Question`] may carry.
pub const DONT_ASK_AGAIN: &str = "Don’t ask again";

/// The preference a "Don’t ask again" switches off.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DontAskAgain {
    /// `confirmCloseConnected`
    CloseConnected,
    /// `confirmDisconnectOnClose`
    DisconnectOnClose,
    /// `confirmRexEnd`: the question before a terminal or a session is ended on its server.
    EndOnServer,
}

/// The tab opening a host leads to: one of its sessions that has not ended, else its first.
/// `host_key_of` is `tabHostKey` of `client/src/host-sessions.ts`.
fn tab_of_host<'a>(
    tabs: &'a [TerminalTab],
    host: &ManagedHost,
    host_key_of: &dyn Fn(&TerminalTab) -> Option<String>,
) -> Option<&'a TerminalTab> {
    let key = managed_host_key(host);
    let mut of_host = tabs.iter().filter(|tab| {
        tab.profile.is_some() && tab.tool.is_none() && host_key_of(tab).as_deref() == Some(&key)
    });
    let first = of_host.next()?;
    if first.status != TabStatus::Closed {
        return Some(first);
    }
    Some(
        of_host
            .find(|tab| tab.status != TabStatus::Closed)
            .unwrap_or(first),
    )
}

/// What `openManagedHosts` asks before it opens so many hosts that have no tab yet.
pub fn open_hosts_question(
    tabs: &TabsState,
    hosts: &[ManagedHost],
    host_key_of: &dyn Fn(&TerminalTab) -> Option<String>,
) -> Option<Question> {
    let added = hosts
        .iter()
        .filter(|host| tab_of_host(&tabs.tabs, host, host_key_of).is_none())
        .count();
    (added > OPEN_HOSTS_UNASKED).then(|| Question {
        title: format!("Open {added} hosts?"),
        description: "Each opens in a tab of its own.".to_owned(),
        confirm_label: format!("Open {added} hosts"),
        ..Question::default()
    })
}

/// `openManagedHosts`, once it was confirmed: open several hosts, each in a tab of its own,
/// with the first of them in front. A host with a tab keeps to it, and one whose session ended
/// connects there again; one without a tab opens what new terminals are set to be
/// (`as_new`). The tab in front afterwards, if any opened.
pub fn open_managed_hosts(
    tabs: &mut TabsState,
    guard: &mut LaunchGuard,
    hosts: &[ManagedHost],
    host_key_of: &dyn Fn(&TerminalTab) -> Option<String>,
    now: Instant,
    as_new: AsNewTerminal<'_>,
) -> Option<String> {
    let mut ids = Vec::with_capacity(hosts.len());
    for host in hosts {
        let tab = tab_of_host(&tabs.tabs, host, host_key_of)
            .map(|tab| (tab.id.clone(), tab.status == TabStatus::Closed));
        ids.push(match tab {
            None => connect_managed_host_as(
                tabs,
                guard,
                host,
                None,
                OpenOptions::default(),
                now,
                as_new,
            ),
            Some((id, closed)) => {
                if closed {
                    tabs.reconnect(&[id.as_str()], None);
                }
                id
            }
        });
    }
    // A page that opens in the browser has no tab.
    let first = ids.into_iter().find(|id| !id.is_empty())?;
    tabs.activate(&first);
    Some(first)
}

/// Open a tab that is called and colored like another one.
pub fn open_like(tabs: &mut TabsState, tab: &TerminalTab, profile: SessionProfile) -> String {
    let id = tabs.open(profile, tab.title.clone());
    if tab.color.as_deref().is_some_and(|color| !color.is_empty()) || tab.auto_title.is_some() {
        tabs.update(
            &id,
            TabPatch {
                color: Some(tab.color.clone()),
                auto_title: Some(tab.auto_title.clone()),
                ..Default::default()
            },
        );
    }
    id
}

/// What a window opened for a tab's session starts with (`openTabInNewWindow`): the `session`
/// launch of [`AppWindowLaunch`], with what the tab is called, the name Muxus gave it where a
/// person gave it another, and its colour. None for a tab without a session.
pub fn session_launch(tab: &TerminalTab) -> Option<AppWindowLaunch> {
    Some(AppWindowLaunch::Session {
        profile: tab.profile.clone()?,
        title: tab.title.clone(),
        auto_title: tab.auto_title.clone(),
        color: tab.color.clone().filter(|color| !color.is_empty()),
    })
}

/// What a window opened for a listed host starts with (`openManagedHostInNewWindow`), as
/// the window the host was picked in works it out. A WSL distribution is entered by the
/// shell that stands for it, and where new terminals are sessions of a server found in it
/// that is what `as_new` makes of it. A host of ssh_config and a saved host open an
/// ordinary session whatever new terminals are set to be. A saved page that a browser
/// shows is the window's own to hand over before.
pub fn managed_host_window_launch(
    host: &ManagedHost,
    as_new: AsNewTerminal<'_>,
) -> AppWindowLaunch {
    let color = || {
        let metadata = host.metadata();
        metadata
            .and_then(|metadata| metadata.color.clone())
            .filter(|color| !color.is_empty())
    };
    match host {
        ManagedHost::Wsl(entry) => {
            let (profile, title) =
                crate::features::launcher::sessions::local_shell_session(&entry.launcher, as_new);
            AppWindowLaunch::Session {
                profile,
                title,
                auto_title: None,
                color: None,
            }
        }
        ManagedHost::Ssh(entry) => AppWindowLaunch::Session {
            profile: crate::model::ssh_profile(&entry.alias),
            title: host.display_name().to_string(),
            auto_title: None,
            color: color(),
        },
        ManagedHost::Profile(entry) => AppWindowLaunch::Session {
            profile: with_profile_id(entry.profile.to_session_profile(), &entry.id),
            title: host.display_name().to_string(),
            auto_title: None,
            color: color(),
        },
    }
}

/// The tab a window opens for the `session` launch it was started with (`main.tsx`): called
/// and coloured as the tab it comes from, so that the name Muxus gave that tab is still the
/// one it goes back to when the person's name is taken away. None for another kind of launch.
pub fn open_session_launch(tabs: &mut TabsState, launch: AppWindowLaunch) -> Option<String> {
    let AppWindowLaunch::Session {
        profile,
        title,
        auto_title,
        color,
    } = launch
    else {
        return None;
    };
    let id = tabs.open(profile, title);
    let color = color.filter(|color| !color.is_empty());
    if color.is_some() || auto_title.is_some() {
        tabs.update(
            &id,
            TabPatch {
                color: Some(color),
                auto_title: Some(auto_title),
                ..Default::default()
            },
        );
    }
    Some(id)
}

/// `duplicateTab`: the same profile in a fresh session. A terminal a server keeps would only
/// mirror itself, so its duplicate is the `sibling` that server was asked for: a new terminal
/// in its session.
pub fn duplicate_tab(tabs: &mut TabsState, tab_id: &str, sibling: Option<SessionProfile>) -> bool {
    let Some(tab) = tabs.tab(tab_id).cloned() else {
        return false;
    };
    let Some(profile) = tab.profile.clone() else {
        return false;
    };
    if tab.tool == Some(PaneTool::New) || (tab.status != TabStatus::Closed && !can_reopen(&profile))
    {
        return false;
    }
    if tab.tool.is_some() {
        let entry = SessionSetEntry {
            profile,
            title: tab.title.clone(),
            color: tab.color.clone(),
        };
        tabs.open_pane(entry, tab.tool, None, None);
        return true;
    }
    if shows_kept_terminal(&tab) {
        if let Some(sibling) = sibling {
            open_like(tabs, &tab, sibling);
        }
        return true;
    }
    open_like(tabs, &tab, profile);
    true
}

/// Whether a split of this tab opens its session again, with nothing to ask.
pub fn split_copies_session(tab: Option<&TerminalTab>, inherits: bool) -> bool {
    inherits
        && tab.is_some_and(|tab| tab.tool.is_none() && tab.profile.as_ref().is_some_and(can_reopen))
}

/// A pane beside a tab of the single strip, on the side asked for: its session again where
/// that can be copied, else the pane that asks what it should show. `sibling` is the new
/// terminal of a session a server keeps, where the source is one.
pub fn split_beside(
    tabs: &mut TabsState,
    source: Option<&str>,
    direction: PaneDirection,
    inherits: bool,
    sibling: Option<SessionProfile>,
) {
    let copies = split_copies_session(source.and_then(|id| tabs.tab(id)), inherits);
    match source {
        Some(source) if copies => {
            split_session(tabs, source, sibling, direction, None);
        }
        _ => choose_pane(tabs, source, direction),
    }
}

/// Split the row of tabs beside a tab: its session again in a new tab view, where that can be
/// copied, else a tab there that asks what to open.
pub fn split_tab_view(
    tabs: &mut TabsState,
    source: Option<&str>,
    inherits: bool,
    sibling: Option<SessionProfile>,
) {
    let copies = split_copies_session(source.and_then(|id| tabs.tab(id)), inherits);
    match source {
        Some(source) if copies => {
            split_session_to_tab_view(tabs, source, sibling);
        }
        _ => {
            choose_in_tab_view(tabs);
        }
    }
}

/// Split the pane a tab is shown in, from a menu of the tab or of what it shows.
pub fn split_tab_pane(
    tabs: &mut TabsState,
    tab_id: &str,
    direction: PaneDirection,
    inherits: bool,
    sibling: Option<SessionProfile>,
) -> bool {
    if tabs.tab(tab_id).is_none() {
        return false;
    }
    if tabs.groups.is_some() {
        split_beside(tabs, Some(tab_id), direction, inherits, sibling);
        return true;
    }
    // A pane with a strip of its own splits around the tab it shows.
    tabs.activate(tab_id);
    split_active_pane(tabs, direction, inherits, sibling)
}

/// Split the focused pane and, unless the user opted out, carry the current session into it:
/// the tmux reflex of "same box, one more pane". Panes with nothing to copy open the session
/// chooser instead.
pub fn split_active_pane(
    tabs: &mut TabsState,
    direction: PaneDirection,
    inherits: bool,
    sibling: Option<SessionProfile>,
) -> bool {
    let source = tabs.active_tab().cloned();
    let pane_id = tabs.active_pane_id.clone();
    if tabs.groups.is_some() {
        let source = source.as_ref().map(|tab| tab.id.as_str());
        split_beside(tabs, source, direction, inherits, sibling);
        return true;
    }
    if tabs.split(&pane_id, direction).is_none() {
        return false;
    }
    let Some(source) = source.filter(|source| split_copies_session(Some(source), inherits)) else {
        return true;
    };
    let Some(profile) = source.profile.clone() else {
        return true;
    };
    if shows_kept_terminal(&source) {
        // The server splits the terminal the way the pane was split, and the new half opens
        // here.
        if let Some(sibling) = sibling {
            open_like(tabs, &source, sibling);
        }
        return true;
    }
    open_like(tabs, &source, profile);
    true
}

/// What closing the focused pane closes: the pane, or the tab when the canvas has a single
/// pane (`requestCloseActivePane`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CloseTarget {
    Tabs(Vec<String>),
    Pane(String),
}

pub fn close_active_target(tabs: &TabsState) -> Option<CloseTarget> {
    if tabs.root.is_pane() {
        return tabs.active_id.clone().map(|id| CloseTarget::Tabs(vec![id]));
    }
    Some(CloseTarget::Pane(tabs.active_pane_id.clone()))
}

/// The tabs `requestClosePane` closes with a pane. None for the only pane of the canvas, which
/// does not close, and for one that is gone.
pub fn pane_close_targets(tabs: &TabsState, pane_id: &str) -> Option<Vec<String>> {
    if tabs.root.is_pane() || find_pane(&tabs.root, pane_id).is_none() {
        return None;
    }
    Some(
        tabs.tabs
            .iter()
            .filter(|tab| tab.pane_id == pane_id)
            .map(|tab| tab.id.clone())
            .collect(),
    )
}

/// The title `requestCloseTabs` asks under.
pub fn close_tabs_title(count: usize) -> String {
    if count == 1 {
        "Close this tab?".to_owned()
    } else {
        format!("Close {count} tabs?")
    }
}

/// The title `requestClosePane` asks under.
pub const CLOSE_PANE_TITLE: &str = "Close this pane?";

fn plural(count: usize) -> &'static str {
    if count == 1 { "" } else { "s" }
}

/// Where a connection that is not a shell goes to, as the question to disconnect names it.
fn connection_address(profile: &SessionProfile) -> Option<String> {
    Some(match profile {
        SessionProfile::Local(_) | SessionProfile::Ssh(_) => return None,
        SessionProfile::Serial(serial) => serial.path.clone(),
        SessionProfile::Telnet(telnet) => format!("{}:{}", telnet.host, telnet.port),
        SessionProfile::Rdp(rdp) => format!("{}:{}", rdp.host, rdp.port),
        SessionProfile::Vnc(vnc) => format!("{}:{}", vnc.host, vnc.port),
        SessionProfile::Gnmi(gnmi) => format!("{}:{}", gnmi.host, gnmi.port),
        SessionProfile::Netconf(netconf) => format!("{}:{}", netconf.host, netconf.port),
        // A page closes like a browser tab: nothing asks before it.
        SessionProfile::Web(_) => return None,
    })
}

/// The pref-gated "this ends a live session" question, shared by tab and pane closes
/// (`confirmEndingLiveSessions`). None where there is nothing to ask.
pub fn ending_live_sessions(
    tabs: &[TerminalTab],
    targets: &[String],
    title: &str,
    confirm_close_connected: bool,
    confirm_disconnect_on_close: bool,
) -> Option<Question> {
    // A Rex or tmux tab only detaches: its terminal keeps running on the server. A page closes
    // like a browser tab: nothing ends that it does not keep itself.
    let live: Vec<&TerminalTab> = tabs
        .iter()
        .filter(|tab| {
            targets.contains(&tab.id)
                && tab.tool.is_none()
                && tab.status == TabStatus::Connected
                && !is_kept_tab(tab)
                && !tab.profile.as_ref().is_some_and(is_web_profile)
        })
        .collect();
    let connections: Vec<&TerminalTab> = live
        .iter()
        .copied()
        .filter(|tab| disconnects_on_close(tab))
        .collect();
    let shells = live.len() - connections.len();
    let ask_before_end = shells > 0 && confirm_close_connected;
    let ask_before_disconnect = !connections.is_empty() && confirm_disconnect_on_close;
    if !ask_before_end && !ask_before_disconnect {
        return None;
    }
    let single = if targets.len() == 1 {
        connections.first().copied()
    } else {
        None
    };
    let disconnect = single.and_then(|single| {
        let profile = single.profile.as_ref()?;
        let address = connection_address(profile)?;
        Some((
            format!("Disconnect from “{}”?", tab_title(single)),
            format!(
                "{} · {address}",
                connection_protocol(Some(profile)).unwrap_or_default()
            ),
        ))
    });
    let (title, description) = match disconnect {
        Some(disconnect) => disconnect,
        None if targets.len() == 1 => (
            title.to_owned(),
            format!("This ends the terminal in “{}”.", tab_title(live[0])),
        ),
        None => {
            let mut effects = Vec::new();
            if shells > 0 {
                effects.push(format!("end {shells} terminal{}", plural(shells)));
            }
            if !connections.is_empty() {
                effects.push(format!(
                    "disconnect {} session{}",
                    connections.len(),
                    plural(connections.len())
                ));
            }
            (
                title.to_owned(),
                format!("This will {}.", effects.join(" and ")),
            )
        }
    };
    Some(Question {
        title,
        description,
        confirm_label: if single.is_some() {
            "Disconnect"
        } else {
            "Close"
        }
        .to_owned(),
        destructive: shells > 0,
        compact: true,
        // A mixed close should never change both defaults with a single checkbox.
        dont_ask_again: if shells > 0 && !connections.is_empty() {
            None
        } else if shells > 0 {
            Some(DontAskAgain::CloseConnected)
        } else {
            Some(DontAskAgain::DisconnectOnClose)
        },
    })
}

/// What `requestForceReconnectAll` asks, and says once it went ahead. None without a remote
/// session to reconnect.
pub fn force_reconnect_all_question(tabs: &[TerminalTab]) -> Option<(Question, String)> {
    let remote: Vec<&TerminalTab> = tabs
        .iter()
        .filter(|tab| is_remote_session_tab(tab))
        .collect();
    if remote.is_empty() {
        return None;
    }
    let live: Vec<&TerminalTab> = remote
        .iter()
        .copied()
        .filter(|tab| tab.status != TabStatus::Closed)
        .collect();
    let has_shell = live.iter().any(|tab| {
        matches!(tab.profile, Some(SessionProfile::Ssh(_)))
            && tab.tool.is_none()
            && !is_kept_tab(tab)
    });
    let description = if live.is_empty() {
        "This starts fresh connections for every remote tab.".to_owned()
    } else {
        format!(
            "This replaces {} live or connecting session{} in the same tabs.{}",
            live.len(),
            plural(live.len()),
            if has_shell {
                " Programs in ordinary SSH shells may stop."
            } else {
                ""
            }
        )
    };
    Some((
        Question {
            title: format!(
                "Force reconnect {} remote session{}?",
                remote.len(),
                plural(remote.len())
            ),
            description,
            confirm_label: "Force reconnect all".to_owned(),
            destructive: !live.is_empty(),
            ..Question::default()
        },
        format!(
            "Reconnecting {} remote session{}…",
            remote.len(),
            plural(remote.len())
        ),
    ))
}

/// What `requestForceReconnect` asks of a remote session that is live. One that has ended
/// reconnects unasked.
pub fn force_reconnect_question(tab: &TerminalTab) -> Option<Question> {
    if !is_remote_session_tab(tab) || tab.status == TabStatus::Closed {
        return None;
    }
    Some(Question {
        title: format!("Force reconnect {}?", tab_title(tab)),
        description: match connection_protocol(tab.profile.as_ref()) {
            Some(protocol) => {
                format!("This replaces the current {protocol} connection in the same tab.")
            }
            None => "This starts a fresh connection in the same tab. Programs in an ordinary SSH shell may stop."
                .to_owned(),
        },
        confirm_label: "Force reconnect".to_owned(),
        destructive: true,
        ..Question::default()
    })
}

/// A saved host's profile carries its own id, so sessions can find it again.
fn with_profile_id(mut profile: SessionProfile, id: &str) -> SessionProfile {
    match &mut profile {
        SessionProfile::Local(_) => {}
        SessionProfile::Ssh(p) => p.profile_id = Some(id.to_string()),
        SessionProfile::Telnet(p) => p.profile_id = Some(id.to_string()),
        SessionProfile::Serial(p) => p.profile_id = Some(id.to_string()),
        SessionProfile::Rdp(p) => p.profile_id = Some(id.to_string()),
        SessionProfile::Vnc(p) => p.profile_id = Some(id.to_string()),
        SessionProfile::Gnmi(p) => p.profile_id = Some(id.to_string()),
        SessionProfile::Netconf(p) => p.profile_id = Some(id.to_string()),
        SessionProfile::Web(p) => p.profile_id = Some(id.to_string()),
    }
    profile
}

/// `isQuickConnectTarget`: whether the search box text reads as `[user@]host[:port]`.
pub fn is_quick_connect_target(input: &str) -> bool {
    let s = input.trim();
    if s.is_empty() || s.chars().any(char::is_whitespace) {
        return false;
    }
    let at = s.rfind('@');
    if at == Some(0) {
        return false;
    }
    let rest = match at {
        Some(index) => &s[index + 1..],
        None => s,
    };
    let (host, port) = match rest.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (rest, None),
    };
    if host.is_empty() {
        return false;
    }
    match port {
        None => true,
        Some(port) => {
            !port.is_empty()
                && port.bytes().all(|b| b.is_ascii_digit())
                && port
                    .parse::<u32>()
                    .is_ok_and(|port| (1..=65535).contains(&port))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::tab_titles::{automatic_title, rename_patch};
    use crate::state::tabs::IdGen;

    /// `openTabInNewWindow` and the `session` launch `main.tsx` reads: the tab of the new
    /// window is called and coloured as the one it comes from, and goes back to the name
    /// Muxus gave that one.
    #[test]
    fn a_tab_opened_in_a_new_window_carries_the_name_muxus_gave_it() {
        let mut tabs = TabsState::with_pane("pane-1", IdGen::sequential());
        let id = tabs.open(crate::model::ssh_profile("web-01"), "web-01");
        let patch = rename_patch(tabs.tab(&id).unwrap(), "Billing").expect("a new name");
        tabs.update(&id, patch);
        tabs.update(
            &id,
            TabPatch {
                color: Some(Some("#42a5f5".into())),
                ..Default::default()
            },
        );
        let launch = session_launch(tabs.tab(&id).unwrap()).expect("a session");
        assert_eq!(
            serde_json::to_string(&launch).unwrap(),
            r##"{"kind":"session","profile":{"kind":"ssh","target":"web-01"},"title":"Billing","autoTitle":"web-01","color":"#42a5f5"}"##
        );

        let mut window = TabsState::with_pane("pane-2", IdGen::sequential());
        let opened = open_session_launch(&mut window, launch).expect("a tab");
        let tab = window.tab(&opened).unwrap();
        assert_eq!(tab_title(tab), "Billing");
        assert_eq!(automatic_title(tab), "web-01");
        assert_eq!(tab.color.as_deref(), Some("#42a5f5"));
        // Taking the person's name away gives it the one of the host again.
        let patch = rename_patch(tab, "").expect("the name Muxus gave it");
        window.update(&opened, patch);
        let tab = window.tab(&opened).unwrap();
        assert_eq!(
            (tab.title.as_str(), tab.auto_title.as_deref()),
            ("web-01", None)
        );
    }

    /// `openManagedHostInNewWindow`: a distribution opens in the new window as a click on
    /// its row opens it here, a session of the server new terminals are kept by where that
    /// server was found in it. A host of ssh_config and a saved host start an ordinary
    /// session there.
    #[test]
    fn a_host_opened_in_a_new_window_is_plain_but_for_a_distribution() {
        use muxus_core::preferences::LocalShellProfileConfig;
        use muxus_core::tmux::TmuxEnvironment;
        use muxus_store::prefs::state::NewTerminalKind;

        use crate::features::environments::model::EnvironmentHost;
        use crate::features::rex::hosts::{Found, KeptFound, RexHosts};
        use crate::features::rex::tabs::NewTerminals;
        use crate::hosts::managed::WslHostEntry;
        use crate::hosts::test_support::ssh_host;

        // tmux was found in Ubuntu and on build-01.
        let mut hosts = RexHosts::default();
        let found = KeptFound {
            tmux: Found::Read(TmuxEnvironment {
                version: None,
                sessions: Vec::new(),
                unsupported: None,
            }),
            ..KeptFound::default()
        };
        let build = EnvironmentHost {
            key: "ssh:build-01".into(),
            label: "build-01".into(),
            ..EnvironmentHost::default()
        };
        hosts.remember(&EnvironmentHost::wsl("Ubuntu"), &found, 1);
        hosts.remember(&build, &found, 1);
        let rule = NewTerminals::new(&hosts, NewTerminalKind::Tmux);
        let as_new = |profile: SessionProfile, saved: Option<&str>| match (&profile, saved) {
            (SessionProfile::Local(shell), None) => {
                let kept = rule.wsl_shell_profile(shell);
                kept.unwrap_or(profile)
            }
            (SessionProfile::Ssh(ssh), None) => rule.target_profile(&ssh.target),
            _ => profile,
        };
        let written = |host: &ManagedHost| {
            serde_json::to_value(managed_host_window_launch(host, &as_new)).unwrap()
        };

        let distribution = |name: &str| {
            ManagedHost::wsl(WslHostEntry {
                name: name.into(),
                launcher: LocalShellProfileConfig {
                    id: format!("wsl:{name}"),
                    shell: "wsl.exe".into(),
                    args: vec!["-d".into(), name.into()],
                    ..Default::default()
                },
                automatic: true,
                metadata: Default::default(),
                sort_order: None,
            })
        };
        assert_eq!(
            written(&distribution("Ubuntu")),
            serde_json::json!({
                "kind": "session",
                "profile": {
                    "kind": "local", "shell": "wsl.exe", "args": ["-d", "Ubuntu"],
                    "environment": { "kind": "tmux", "startNew": true },
                },
                "title": "Ubuntu",
            })
        );
        // Nothing keeps sessions in Debian: the shell that enters it.
        assert_eq!(
            written(&distribution("Debian")),
            serde_json::json!({
                "kind": "session",
                "profile": { "kind": "local", "shell": "wsl.exe", "args": ["-d", "Debian"] },
                "title": "Local",
            })
        );
        // build-01 would be a session of tmux from its row; its new window is not.
        let mut entry = ssh_host("build-01", None);
        entry.metadata = Some(crate::model::HostMetadata {
            display_name: Some("Build".into()),
            color: Some("#16a34a".into()),
            ..Default::default()
        });
        assert_eq!(
            written(&ManagedHost::ssh(entry)),
            serde_json::json!({
                "kind": "session",
                "profile": { "kind": "ssh", "target": "build-01" },
                "title": "Build",
                "color": "#16a34a",
            })
        );
    }

    #[test]
    fn a_tab_nobody_renamed_opens_in_a_new_window_under_its_title_alone() {
        let mut tabs = TabsState::with_pane("pane-1", IdGen::sequential());
        let id = tabs.open(crate::model::ssh_profile("web-01"), "web-01");
        let launch = session_launch(tabs.tab(&id).unwrap()).expect("a session");
        assert_eq!(
            serde_json::to_string(&launch).unwrap(),
            r#"{"kind":"session","profile":{"kind":"ssh","target":"web-01"},"title":"web-01"}"#
        );
        let mut window = TabsState::with_pane("pane-2", IdGen::sequential());
        let opened = open_session_launch(&mut window, launch).expect("a tab");
        let tab = window.tab(&opened).unwrap();
        assert_eq!(
            (tab.title.as_str(), tab.auto_title.as_deref()),
            ("web-01", None)
        );
        assert_eq!(tab.color, None);

        // A tab that still asks what to open has no session to open elsewhere, and a window
        // started for something else opens no tab.
        let empty = tabs.open_empty();
        assert_eq!(session_launch(tabs.tab(&empty).unwrap()), None);
        let settings = AppWindowLaunch::Settings {
            section: None,
            item: None,
        };
        assert_eq!(open_session_launch(&mut window, settings), None);
        assert_eq!(window.tabs.len(), 1);
    }

    #[test]
    fn quick_connect_targets() {
        for ok in [
            "host",
            "user@host",
            "ops@staging-07:2222",
            "a@b@c",
            "10.0.0.1:22",
        ] {
            assert!(is_quick_connect_target(ok), "{ok}");
        }
        for bad in [
            "",
            "  ",
            "two words",
            "@host",
            "host:",
            "host:0",
            "host:70000",
            "host:2x",
            ":22",
            "user@",
        ] {
            assert!(!is_quick_connect_target(bad), "{bad}");
        }
    }

    #[test]
    fn a_repeat_inside_the_window_returns_the_same_tab() {
        let mut tabs = TabsState::with_pane("pane-1", IdGen::sequential());
        let mut guard = LaunchGuard::default();
        let start = Instant::now();
        let first = connect_target(&mut tabs, &mut guard, "web-01", "web-01", None, start);
        let again = connect_target(
            &mut tabs,
            &mut guard,
            "web-01",
            "web-01",
            None,
            start + Duration::from_millis(300),
        );
        assert_eq!(first, again);
        assert_eq!(tabs.tabs.len(), 1);
        let later = connect_target(
            &mut tabs,
            &mut guard,
            "web-01",
            "web-01",
            None,
            start + Duration::from_millis(900),
        );
        assert_ne!(first, later);
        assert_eq!(tabs.tabs.len(), 2);
    }

    #[test]
    fn a_closed_tab_ends_the_window_early() {
        let mut tabs = TabsState::with_pane("pane-1", IdGen::sequential());
        let mut guard = LaunchGuard::default();
        let start = Instant::now();
        let first = connect_target(&mut tabs, &mut guard, "web-01", "web-01", None, start);
        tabs.close(&first);
        let again = connect_target(
            &mut tabs,
            &mut guard,
            "web-01",
            "web-01",
            None,
            start + Duration::from_millis(100),
        );
        assert_ne!(first, again);
    }

    #[test]
    fn launching_replaces_the_active_blank_tab() {
        let mut tabs = TabsState::with_pane("pane-1", IdGen::sequential());
        let mut guard = LaunchGuard::default();
        let blank = tabs.open_empty();
        let id = open_local_terminal(
            &mut tabs,
            &mut guard,
            crate::model::local_profile(),
            "Local",
            None,
            Instant::now(),
        );
        assert_eq!(id, blank);
        assert_eq!(tabs.tabs.len(), 1);
        assert_eq!(tabs.tabs[0].title, "Local");
    }

    #[test]
    fn managed_hosts_carry_their_color_into_the_tab() {
        let catalog = crate::model::demo::demo_catalog();
        let entry = catalog
            .ssh
            .hosts
            .iter()
            .find(|host| host.alias == "web-01")
            .unwrap()
            .clone();
        let host = ManagedHost::ssh(entry);
        let mut tabs = TabsState::with_pane("pane-1", IdGen::sequential());
        let id = connect_managed_host(
            &mut tabs,
            &mut LaunchGuard::default(),
            &host,
            None,
            Instant::now(),
        );
        let tab = tabs.tab(&id).unwrap();
        assert_eq!(tab.title, "web-01");
        assert_eq!(tab.color.as_deref(), Some("#3b82f6"));
    }

    #[test]
    fn saved_hosts_open_with_their_profile_id() {
        let catalog = crate::model::demo::demo_catalog();
        let entry = catalog
            .profiles
            .iter()
            .find(|p| p.name == "lab-console")
            .unwrap()
            .clone();
        let id_expected = entry.id.clone();
        let host = ManagedHost::profile(entry);
        let mut tabs = TabsState::with_pane("pane-1", IdGen::sequential());
        let id = connect_managed_host(
            &mut tabs,
            &mut LaunchGuard::default(),
            &host,
            None,
            Instant::now(),
        );
        let tab = tabs.tab(&id).unwrap();
        assert_eq!(
            tab.profile.as_ref().and_then(|p| p.profile_id()),
            Some(id_expected.as_str())
        );
    }
}
