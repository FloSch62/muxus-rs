//! What panes are called and how they are asked for: `client/src/pane-actions.ts`, without
//! the parts that ask a Rex server or tmux for anything.

use std::collections::{HashMap, HashSet};

use super::tab_canvas::{is_on_screen, tab_view_of};
use super::tab_groups::{SplitRequest, group_key, group_mates, kept_session, target_key};
use super::tab_state::{SessionSetEntry, TabPatch, TabStatus, TabsState, TerminalTab};
use super::tab_titles::{automatic_title, tab_title};
use super::tab_views::{NewViewPlace, TabView, can_add_tab_view};
use super::tabs::{can_reopen, is_empty_tab};
use super::workspace_layout::{PaneDirection, PaneTool, ViewSide, panes_in_order};
use crate::features::environments::model::EnvironmentStatus;
use crate::features::rex::hosts::RexHostRecord;
use crate::features::rex::tabs::session_servers_of;
use crate::model::SessionProfile;
use muxus_core::environments::{SESSION_SERVERS, SessionServer};
use muxus_store::prefs::state::NewTerminalKind;

/// Whether a profile is a page (`kind: 'web'`, `isWebProfile`).
pub fn is_web_profile(profile: &SessionProfile) -> bool {
    profile.is_web()
}

/// What a tab that is not a shell speaks: RDP, Telnet, Web.
pub fn connection_protocol(profile: Option<&SessionProfile>) -> Option<&'static str> {
    Some(match profile? {
        SessionProfile::Local(_) | SessionProfile::Ssh(_) => return None,
        SessionProfile::Telnet(_) => "Telnet",
        SessionProfile::Serial(_) => "Serial",
        SessionProfile::Rdp(_) => "RDP",
        SessionProfile::Vnc(_) => "VNC",
        SessionProfile::Gnmi(_) => "gNMI",
        SessionProfile::Netconf(_) => "NETCONF",
        SessionProfile::Web(_) => "Web",
    })
}

fn connection_view_name(profile: &SessionProfile) -> Option<&'static str> {
    Some(match profile {
        SessionProfile::Local(_) | SessionProfile::Ssh(_) => return None,
        SessionProfile::Rdp(_) | SessionProfile::Vnc(_) => "Desktop",
        SessionProfile::Gnmi(_) | SessionProfile::Netconf(_) => "Workbench",
        SessionProfile::Serial(_) | SessionProfile::Telnet(_) => "Console",
        SessionProfile::Web(_) => "Page",
    })
}

/// The servers a new terminal can be a session of, and the one it is unless another is
/// asked for (what `paneSessionOptions` answers).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PaneSessionOptions {
    pub servers: Vec<SessionServer>,
    pub default_server: Option<SessionServer>,
}

/// What a "New tab" offers for a host's new terminal (`paneSessionOptions`): the servers
/// found on the host that tabs can attach to (`record`, as the host's sessions were last
/// read), and of those the one new terminals are set to be in. Before the first SSH
/// connection either server can be requested explicitly. Only a detected server can be the
/// default. `status` is what is known of the host's environments.
pub fn pane_session_options(
    profile: Option<&SessionProfile>,
    record: Option<&RexHostRecord>,
    status: Option<EnvironmentStatus>,
    preferred: NewTerminalKind,
) -> PaneSessionOptions {
    let (ssh, plain) = match profile {
        Some(SessionProfile::Ssh(ssh)) => (true, ssh.environment.is_none()),
        Some(SessionProfile::Local(local)) => (false, local.environment.is_none()),
        _ => (false, false),
    };
    let eligible = plain && status != Some(EnvironmentStatus::Unsupported);
    let detected = if eligible {
        session_servers_of(record)
    } else {
        Vec::new()
    };
    let unprobed = eligible && ssh && record.is_none() && status != Some(EnvironmentStatus::Ready);
    let default_server = detected.iter().copied().find(|server| {
        preferred
            == match server {
                SessionServer::Rex => NewTerminalKind::Rex,
                SessionServer::Tmux => NewTerminalKind::Tmux,
            }
    });
    PaneSessionOptions {
        servers: if unprobed {
            SESSION_SERVERS.to_vec()
        } else {
            detected
        },
        default_server,
    }
}

/// Desktops, management sessions and device consoles disconnect when their tab closes. A web
/// page does not: it closes like a browser tab.
pub fn disconnects_on_close(tab: &TerminalTab) -> bool {
    tab.status == TabStatus::Connected
        && tab.tool.is_none()
        && connection_protocol(tab.profile.as_ref()).is_some()
        && !tab.profile.as_ref().is_some_and(is_web_profile)
}

/// What the × of a terminal a server keeps does (`KeptTabCloseAction` of the preferences).
pub use muxus_store::prefs::state::KeptTabCloseAction;

/// Whether a tab shows a terminal a server keeps, which closing the tab leaves running
/// (`isRexTab`).
pub fn is_kept_tab(tab: &TerminalTab) -> bool {
    kept_session(tab.profile.as_ref()).is_some()
}

/// Whether a tab is attached to a kept terminal its server has named (`showsRexTerminal`).
pub fn shows_kept_terminal(tab: &TerminalTab) -> bool {
    kept_session(tab.profile.as_ref()).is_some_and(|kept| {
        kept.session.is_some_and(|session| !session.is_empty())
            && kept.block.is_some_and(|block| !block.is_empty())
    })
}

/// `canEndTabSession`: the session of this tab can be ended on its server.
pub fn can_end_tab_session(tab: &TerminalTab) -> bool {
    tab.tool.is_none()
        && tab.status == TabStatus::Connected
        && kept_session(tab.profile.as_ref())
            .and_then(|kept| kept.session)
            .is_some_and(|session| !session.is_empty())
        && (matches!(tab.profile, Some(SessionProfile::Local(_))) || tab.conn_id.is_some())
}

/// `canEndTabTerminal`: the terminal this tab shows can be ended on its server.
pub fn can_end_tab_terminal(tab: &TerminalTab) -> bool {
    can_end_tab_session(tab)
        && kept_session(tab.profile.as_ref())
            .and_then(|kept| kept.block)
            .is_some_and(|block| !block.is_empty())
}

/// The row of a group's menu that ends the session its tabs show, and what it says where no
/// tab of the group can ask the server (`GroupControls.tsx`).
pub const END_SESSION_ROW: &str = "End session…";
pub const RECONNECT_TO_END: &str = "Reconnect to end this session";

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

pub fn close_button_label(
    tab: &TerminalTab,
    action: KeptTabCloseAction,
    tabs: &[TerminalTab],
) -> String {
    if can_end_tab_terminal(tab) {
        let title = member_name(tab, Some(tabs));
        return match action {
            KeptTabCloseAction::Detach => format!("Detach “{title}”"),
            KeptTabCloseAction::End => format!("End terminal “{title}”"),
            KeptTabCloseAction::Ask => format!("Detach or end “{title}”…"),
        };
    }
    if disconnects_on_close(tab) {
        return format!(
            "Disconnect {} and close “{}”",
            connection_protocol(tab.profile.as_ref()).unwrap_or_default(),
            tab_title(tab)
        );
    }
    format!("Close {}", tab_title(tab))
}

pub fn target_name(tab: &TerminalTab) -> String {
    match &tab.profile {
        None => tab.title.clone(),
        Some(SessionProfile::Local(_)) => "This computer".to_owned(),
        Some(SessionProfile::Ssh(ssh)) if is_kept_tab(tab) => ssh.target.clone(),
        Some(_) => automatic_title(tab).to_owned(),
    }
}

/// Whether a tab wears its host's name, rather than one from a program, a person or a kept
/// session.
pub fn named_by_host(tab: &TerminalTab) -> bool {
    tab.profile
        .as_ref()
        .is_some_and(|profile| !matches!(profile, SessionProfile::Local(_)))
        && tab.tool.is_none()
        && !is_kept_tab(tab)
        && tab_title(tab) == tab.title
        && tab.auto_title.is_none()
}

pub fn group_name(tab: &TerminalTab) -> String {
    let kept = kept_session(tab.profile.as_ref());
    let session = kept
        .and_then(|kept| kept.name.or(kept.session))
        .filter(|session| !session.is_empty());
    let Some(session) = session else {
        return target_name(tab);
    };
    if matches!(tab.profile, Some(SessionProfile::Ssh(_))) {
        format!("{session} · {}", target_name(tab))
    } else {
        session
    }
}

/// What a tab is called among the tabs of its host or session. Given those tabs, two of the
/// same name are told apart by their place.
pub fn member_name(tab: &TerminalTab, tabs: Option<&[TerminalTab]>) -> String {
    let name = member_title(tab);
    let Some(tabs) = tabs else {
        return name;
    };
    if tab.auto_title.is_some() {
        return name;
    }
    let key = group_key(tab);
    let matches: Vec<&TerminalTab> = tabs
        .iter()
        .filter(|other| group_key(other) == key && member_title(other) == name)
        .collect();
    if matches.len() > 1 {
        // A tab that is not among them counts as the one before the first, as `findIndex` has it.
        let place = matches
            .iter()
            .position(|item| item.id == tab.id)
            .map_or(0, |index| index + 1);
        format!("{name} {place}")
    } else {
        name
    }
}

fn member_title(tab: &TerminalTab) -> String {
    let name = tab_title(tab);
    let Some(profile) = tab.profile.as_ref().filter(|_| tab.auto_title.is_none()) else {
        return name.to_owned();
    };
    if tab.tool.is_some() {
        return name.to_owned();
    }
    let program = tab
        .program_title
        .as_deref()
        .filter(|title| !title.is_empty());
    if let Some(view) = connection_view_name(profile) {
        return program.unwrap_or(view).to_owned();
    }
    if is_kept_tab(tab) {
        let parts: Vec<&str> = name.split(" · ").collect();
        let named = if matches!(profile, SessionProfile::Ssh(_)) {
            2
        } else {
            1
        };
        return if parts.len() > named {
            parts[1].to_owned()
        } else {
            "Terminal".to_owned()
        };
    }
    let shell = match profile {
        SessionProfile::Local(local) => local
            .shell
            .as_deref()
            .and_then(|shell| shell.rsplit(['\\', '/']).next())
            .filter(|shell| !shell.is_empty()),
        _ => None,
    };
    program.or(shell).unwrap_or("Terminal").to_owned()
}

/// The host of a session: its profile without the session a server keeps there.
pub fn host_profile(profile: &SessionProfile) -> SessionProfile {
    match profile {
        SessionProfile::Local(_) => crate::model::local_profile(),
        SessionProfile::Ssh(ssh) => {
            let mut host = ssh.clone();
            host.environment = None;
            SessionProfile::Ssh(host)
        }
        other => other.clone(),
    }
}

/// Open the pane that asks what it should show. Beside a session it is a pane on that side of
/// it, and a host has one such pane at a time; otherwise it is the window's "New tab".
pub fn choose_pane(state: &mut TabsState, source: Option<&str>, direction: PaneDirection) {
    let from = source
        .and_then(|id| state.tab(id))
        .filter(|tab| tab.profile.is_some())
        .cloned();
    if let Some(from) = from
        && state.groups.is_some()
        && let Some(profile) = &from.profile
    {
        let asking = group_mates(&from, &state.tabs)
            .into_iter()
            .find(|tab| tab.tool == Some(PaneTool::New))
            .map(|tab| tab.id.clone());
        match asking {
            // One that is already asking comes beside this tab, wherever it was left.
            Some(asking) if !is_on_screen(&state.tab_views, &asking) => {
                state.show_beside(&asking, direction, Some(&from.id), None);
            }
            Some(asking) => state.activate(&asking),
            None => {
                state.open_new_pane(
                    SessionSetEntry {
                        profile: host_profile(profile),
                        title: target_name(&from),
                        color: from.color.clone(),
                    },
                    &from.id,
                    direction,
                );
            }
        }
        return;
    }
    // Each tab view has a "New tab" of its own: the one of the view in focus answers.
    let empty = state
        .tabs
        .iter()
        .find(|tab| {
            is_empty_tab(tab)
                && (state.groups.is_none()
                    || tab_view_of(state, &tab.id).is_some_and(|view| view.id == state.view_id))
        })
        .map(|tab| tab.id.clone());
    match empty {
        Some(empty) => state.activate(&empty),
        None => {
            state.open_empty();
        }
    }
}

/// Split the row of tabs: a new tab view on the right of the one in focus, with a tab that
/// asks what to open. The tab view it comes from stays as it is.
pub fn choose_in_tab_view(state: &mut TabsState) -> Option<String> {
    if !can_add_tab_view(&state.tab_views) {
        return None;
    }
    let beside = state.view_id.clone();
    Some(state.open_empty_at(Some(NewViewPlace::Beside {
        side: ViewSide::Right,
        beside,
    })))
}

/// The tools a host's panes can show. Without file access only the ones that need none.
pub fn tools_of(profile: &SessionProfile, no_files: bool) -> Vec<PaneTool> {
    let ssh = matches!(profile, SessionProfile::Ssh(_));
    if !ssh && !matches!(profile, SessionProfile::Local(_)) {
        return Vec::new();
    }
    let mut list = Vec::new();
    if !no_files {
        list.push(PaneTool::Files);
    }
    if ssh {
        list.push(PaneTool::Ports);
    }
    if !no_files {
        list.extend([PaneTool::Git, PaneTool::Workloads, PaneTool::Stats]);
    }
    list
}

/// The tabs a host that is picked for a new pane has open already (`openPaneTargets`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PaneTargets {
    busy_ports: HashMap<String, String>,
    by_group: HashMap<String, String>,
}

impl PaneTargets {
    /// The tab that picking this profile leads to, when it has one.
    pub fn of(&self, profile: &SessionProfile) -> Option<&str> {
        let busy = match profile {
            SessionProfile::Serial(serial) => self.busy_ports.get(&serial.path),
            _ => None,
        };
        busy.or_else(|| self.by_group.get(&target_key(profile)))
            .map(String::as_str)
    }
}

/// Index tabs once for the new pane's host list. Prefer the first hidden tab over an already
/// visible one. A busy serial port always wins, even for another saved profile on the same
/// device or with independent strips.
pub fn open_pane_targets(tabs: &[TerminalTab], views: &[TabView], grouped: bool) -> PaneTargets {
    let mut targets = PaneTargets::default();
    let visible: HashSet<&str> = views
        .iter()
        .flat_map(|view| panes_in_order(&view.stage))
        .map(|pane| pane.id.as_str())
        .collect();
    for tab in tabs {
        let Some(profile) = &tab.profile else {
            continue;
        };
        if let SessionProfile::Serial(serial) = profile
            && tab.status != TabStatus::Closed
            && !targets.busy_ports.contains_key(&serial.path)
        {
            targets
                .busy_ports
                .insert(serial.path.clone(), tab.id.clone());
        }
        if !grouped {
            continue;
        }
        let key = group_key(tab);
        let replace = match targets.by_group.get(&key) {
            None => true,
            Some(first) => visible.contains(first.as_str()) && !visible.contains(tab.id.as_str()),
        };
        if replace {
            targets.by_group.insert(key, tab.id.clone());
        }
    }
    targets
}

/// The profile another terminal of a tab's session opens with. One of a session a server
/// keeps is the `sibling` that server was asked for (`rexSiblingProfile`); without it there
/// is nothing to open.
fn sibling_profile(tab: &TerminalTab, sibling: Option<SessionProfile>) -> Option<SessionProfile> {
    let profile = tab.profile.as_ref().filter(|profile| can_reopen(profile))?;
    if is_kept_tab(tab) {
        sibling
    } else {
        Some(profile.clone())
    }
}

fn sibling_entry(tab: &TerminalTab, profile: SessionProfile) -> SessionSetEntry {
    SessionSetEntry {
        profile,
        color: tab.color.clone(),
        title: if tab.tool.is_some() {
            target_name(tab)
        } else {
            automatic_title(tab).to_owned()
        },
    }
}

/// Split the row of tabs beside a tab: another terminal of its session, in a new tab view on
/// the right of its own.
pub fn split_session_to_tab_view(
    state: &mut TabsState,
    tab_id: &str,
    sibling: Option<SessionProfile>,
) -> Option<String> {
    let tab = state.tab(tab_id)?.clone();
    let profile = sibling_profile(&tab, sibling)?;
    let view = tab_view_of(state, &tab.id)?.id.clone();
    if !can_add_tab_view(&state.tab_views) {
        return None;
    }
    // The new tab view opens with a tab that asks what to show, which the terminal takes the
    // place of.
    let asking = state.open_empty_at(Some(NewViewPlace::Beside {
        side: ViewSide::Right,
        beside: view,
    }));
    Some(state.open_pane(sibling_entry(&tab, profile), None, None, Some(&asking)))
}

/// Another terminal of the tab's session beside it, or in the pane `replace_id` that was
/// asking.
pub fn split_session(
    state: &mut TabsState,
    tab_id: &str,
    sibling: Option<SessionProfile>,
    direction: PaneDirection,
    replace_id: Option<&str>,
) -> Option<String> {
    let tab = state.tab(tab_id)?.clone();
    let profile = sibling_profile(&tab, sibling)?;
    Some(state.open_pane(
        sibling_entry(&tab, profile),
        None,
        Some(SplitRequest {
            source: tab.id.clone(),
            direction,
        }),
        replace_id,
    ))
}

/// The tab a tool is opened from, and the side of it the tool is put on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolSource {
    pub source: String,
    pub direction: Option<PaneDirection>,
}

/// Show a tool of a host: the one it has open already, or a new pane.
pub fn open_tool(
    state: &mut TabsState,
    profile: &SessionProfile,
    tool: PaneTool,
    title: &str,
    color: Option<String>,
    from: Option<&ToolSource>,
    replace_id: Option<&str>,
) -> Option<String> {
    let split = from.and_then(|from| {
        from.direction.map(|direction| SplitRequest {
            source: from.source.clone(),
            direction,
        })
    });
    let host = host_profile(profile);
    let host_key = target_key(&host);
    let same: Vec<&TerminalTab> = state
        .tabs
        .iter()
        .filter(|item| {
            item.profile
                .as_ref()
                .is_some_and(|profile| target_key(profile) == host_key)
        })
        .collect();
    let existing = same
        .iter()
        .find(|item| item.tool == Some(tool))
        .map(|item| item.id.clone());
    if let Some(existing) = existing
        && (split.is_none()
            || matches!(
                tool,
                PaneTool::Ports | PaneTool::Stats | PaneTool::Workloads
            ))
    {
        if let Some(replace_id) = replace_id {
            if state.groups.is_some() {
                state.show_in_place(&existing, replace_id);
            }
            state.close(replace_id);
        } else if let Some(split) = &split
            && split.source != existing
            && state.groups.is_some()
            && !is_on_screen(&state.tab_views, &existing)
        {
            state.show_beside(&existing, split.direction, Some(&split.source), None);
        }
        state.activate(&existing);
        return Some(existing);
    }
    let source = from
        .and_then(|from| same.iter().find(|item| item.id == from.source))
        .or_else(|| {
            same.iter().find(|item| {
                item.terminal_cwd
                    .as_deref()
                    .is_some_and(|cwd| !cwd.is_empty())
            })
        });
    let cwd = source.and_then(|source| {
        source
            .terminal_cwd
            .clone()
            .or_else(|| source.sftp_place.as_ref().map(|place| place.path.clone()))
    });
    let id = state.open_pane(
        SessionSetEntry {
            profile: host,
            title: title.to_owned(),
            color,
        },
        Some(tool),
        split,
        replace_id,
    );
    if cwd.as_deref().is_some_and(|cwd| !cwd.is_empty()) || tool == PaneTool::Git {
        state.update(
            &id,
            TabPatch {
                terminal_cwd: Some(Some(cwd.unwrap_or_else(|| ".".to_owned()))),
                ..TabPatch::default()
            },
        );
    }
    Some(id)
}
