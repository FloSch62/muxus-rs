//! What the quick launcher offers
//! (`client/src/components/quick-launcher-results.ts`).
//!
//! The catalog is the expensive half and does not depend on the query, so it
//! is built once per data change; only the history and quick-connect entries
//! follow what is typed, and the app actions and keymap are a third, cheap
//! list. The view concatenates the three and ranks them with
//! [`super::search::select_quick_launcher_items`].

use std::collections::{HashMap, HashSet};

use muxus_core::api::{
    ForwardInfo, ForwardStatus, ForwardType, PasswordVaultStatus, SNIPPET_MATCH_END,
    SNIPPET_MATCH_START, SavedHostProfile, SessionLogStatus, SessionLogSummary, SshHostEntry,
    TunnelRecord, WorkspaceSummary,
};
use muxus_core::environments::EnvironmentTarget;
use muxus_core::js::{is_js_whitespace, js_trim};
use muxus_core::protocol::{ProfileKind, SessionProfile};
use muxus_store::prefs::command_buttons::{
    CommandButton, CommandButtonGroup, command_button_group_of, command_button_label,
};
use muxus_store::prefs::state::LocalShellProfileConfig;
use muxus_term::send_break::{is_line_session, session_attached, supports_break};
use muxus_term::special_keys::{
    SpecialKeyTab, can_send_special_key, is_libvirt_console, special_key, special_key_description,
};

use super::search::{LauncherItem, QuickLauncherItem, QuickLauncherKind};
use super::sessions::tab_host_key;
use super::time_format::{format_last_used, format_timestamp, last_connected_time};
use crate::features::settings::vault_secrets::find_vault_secret;
use crate::features::workspaces::list::{WorkspaceSort, select_workspaces};
use crate::hosts::managed::{
    ManagedHost, managed_host_address, managed_host_display_name, managed_host_key,
};
use crate::hosts::tree::folder_segments;
use crate::keymap::bindings::KeybindingOverrides;
use crate::keymap::commands::{KeyCommand, key_commands};
use crate::keymap::hints::chord_labels;
use crate::model::profile_kind_of;
use crate::state::session_actions::is_quick_connect_target;
use crate::state::tab_titles::tab_title;
use crate::state::tabs::{TabStatus, TerminalTab};
use crate::state::workspace_layout::ViewKind;

/// What the workloads panel is called (`ENVIRONMENTS_PANEL_LABEL` of `panel-names.ts`).
pub const ENVIRONMENTS_PANEL_LABEL: &str = "Workloads";
/// `SOURCE_CONTROL_PANEL_LABEL`.
pub const SOURCE_CONTROL_PANEL_LABEL: &str = "Source control";

/// App actions the launcher can run (`LauncherAction`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LauncherAction {
    NewLocal,
    NewHost,
    SharedSessions,
    Settings,
    Workspaces,
    History,
    Commands,
    Tunnels,
    Environments,
    SourceControl,
    Sftp,
}

impl LauncherAction {
    pub fn as_str(self) -> &'static str {
        match self {
            LauncherAction::NewLocal => "new-local",
            LauncherAction::NewHost => "new-host",
            LauncherAction::SharedSessions => "shared-sessions",
            LauncherAction::Settings => "settings",
            LauncherAction::Workspaces => "workspaces",
            LauncherAction::History => "history",
            LauncherAction::Commands => "commands",
            LauncherAction::Tunnels => "tunnels",
            LauncherAction::Environments => "environments",
            LauncherAction::SourceControl => "source-control",
            LauncherAction::Sftp => "sftp",
        }
    }
}

/// What running a result does (the per-kind payload of `LauncherResult`).
#[derive(Clone, Debug, PartialEq)]
pub enum LauncherPayload {
    Tab {
        tab_id: String,
        /// A tab whose session ended is reconnected when it is gone to.
        status: TabStatus,
        /// A view of Muxus itself, such as the host monitor.
        view: Option<ViewKind>,
    },
    Editor {
        tab_id: String,
        path: String,
    },
    Host {
        host: ManagedHost,
        protocol: ProfileKind,
    },
    QuickConnect {
        target: String,
    },
    Workspace(WorkspaceSummary),
    Command(CommandButton),
    Tunnel {
        tunnel: TunnelRecord,
        running: Option<ForwardInfo>,
    },
    History {
        session: SessionLogSummary,
        history_query: String,
    },
    LocalShell {
        profile: LocalShellProfileConfig,
        wsl: bool,
    },
    /// A container, lab node, VM or cluster found on a host.
    Environment(Box<crate::features::environments::launcher::EnvironmentLaunchItem>),
    Action(LauncherAction),
    Keymap {
        command_id: String,
        chord: Option<String>,
    },
}

impl LauncherPayload {
    fn kind(&self) -> QuickLauncherKind {
        match self {
            LauncherPayload::Tab { .. } => QuickLauncherKind::Tab,
            LauncherPayload::Editor { .. } => QuickLauncherKind::Editor,
            LauncherPayload::Host { .. } => QuickLauncherKind::Host,
            LauncherPayload::QuickConnect { .. } => QuickLauncherKind::QuickConnect,
            LauncherPayload::Workspace(_) => QuickLauncherKind::Workspace,
            LauncherPayload::Command(_) => QuickLauncherKind::Command,
            LauncherPayload::Tunnel { .. } => QuickLauncherKind::Tunnel,
            LauncherPayload::History { .. } => QuickLauncherKind::History,
            LauncherPayload::LocalShell { .. } => QuickLauncherKind::LocalShell,
            LauncherPayload::Environment(_) => QuickLauncherKind::Environment,
            LauncherPayload::Action(_) => QuickLauncherKind::Action,
            LauncherPayload::Keymap { .. } => QuickLauncherKind::Keymap,
        }
    }
}

/// One row of the launcher.
#[derive(Clone, Debug, PartialEq)]
pub struct LauncherResult {
    pub item: QuickLauncherItem,
    pub payload: LauncherPayload,
}

impl LauncherItem for LauncherResult {
    fn item(&self) -> &QuickLauncherItem {
        &self.item
    }
}

impl LauncherResult {
    pub fn kind(&self) -> QuickLauncherKind {
        self.item.kind
    }

    pub fn id(&self) -> &str {
        &self.item.id
    }

    /// Shown instead of the detail; the row cannot be run.
    pub fn disabled_reason(&self) -> Option<&str> {
        self.item.disabled_reason.as_deref()
    }

    /// The second line (`ResultLine`): the reason a row is disabled, else what it
    /// says before anything is typed, else the line shown in place of its detail, else its
    /// detail.
    pub fn secondary(&self, searching: bool) -> &str {
        if let Some(reason) = self.disabled_reason() {
            return reason;
        }
        if !searching && let Some(detail) = self.item.detail_when_empty.as_deref() {
            return detail;
        }
        self.item
            .shown_detail
            .as_deref()
            .unwrap_or(&self.item.detail)
    }

    /// The small caps tag at the row's end (`ResultKindLabel`); keymap rows
    /// show their chord instead.
    pub fn kind_label(&self) -> &'static str {
        if let LauncherPayload::Environment(item) = &self.payload {
            return item.kind.tag();
        }
        match self.kind() {
            QuickLauncherKind::QuickConnect => "CONNECT",
            QuickLauncherKind::LocalShell => "LOCAL",
            QuickLauncherKind::Environment => "ENVIRONMENT",
            QuickLauncherKind::Editor => "FILE",
            QuickLauncherKind::Tab => "TAB",
            QuickLauncherKind::Host => "HOST",
            QuickLauncherKind::Workspace => "WORKSPACE",
            QuickLauncherKind::Command => "COMMAND",
            QuickLauncherKind::Tunnel => "TUNNEL",
            QuickLauncherKind::History => "HISTORY",
            QuickLauncherKind::Action => "ACTION",
            QuickLauncherKind::Keymap => "KEYMAP",
        }
    }
}

/// A result that is left out before anything is typed, with priority 0.
fn result(
    id: String,
    label: impl Into<String>,
    detail: impl Into<String>,
    keywords: Vec<String>,
    payload: LauncherPayload,
) -> LauncherResult {
    LauncherResult {
        item: QuickLauncherItem::new(id, label, detail)
            .kind(payload.kind())
            .keywords(keywords),
        payload,
    }
}

/// Before anything is typed, tabs come first, then hosts, then workspaces, and the rest by
/// its `priority`.
const FIRST_TAB: i32 = 3_000;
const FIRST_HOST: i32 = 2_000;
const FIRST_WORKSPACE: i32 = 1_000;
const RECENT_HOSTS: usize = 8;
const RECENT_WORKSPACES: usize = 5;

/// Where a result stands before anything is typed; without a place it is left out there.
fn start_at(mut entry: LauncherResult, first: i32, place: Option<usize>) -> LauncherResult {
    entry.item.priority = first - place.unwrap_or(0) as i32;
    entry.item.show_when_empty = place.is_some();
    entry
}

/// Everything the catalog half reads (`buildCatalogResults`' arguments).
#[derive(Clone, Copy)]
pub struct CatalogInput<'a> {
    pub tabs: &'a [TerminalTab],
    pub active_id: Option<&'a str>,
    /// The tabs that were in front, the last one first.
    pub recent_tab_ids: &'a [String],
    pub ssh_hosts: &'a [SshHostEntry],
    pub saved_hosts: &'a [SavedHostProfile],
    pub workspaces: &'a [WorkspaceSummary],
    pub active_workspace_id: Option<&'a str>,
    pub open_workspace_window_counts: &'a HashMap<String, usize>,
    pub commands: &'a [CommandButton],
    pub command_groups: &'a [CommandButtonGroup],
    /// The group the command bar shows; its commands lead the empty launcher.
    pub shown_command_group: &'a str,
    /// Names of the secrets saved commands type; never their values.
    pub vault: Option<&'a PasswordVaultStatus>,
    pub local_shell_profiles: &'a [LocalShellProfileConfig],
    pub wsl_shell_profiles: &'a [LocalShellProfileConfig],
    pub tunnels: &'a [TunnelRecord],
    pub forwards: &'a [ForwardInfo],
    pub active_connected: bool,
    /// The moment "last used" is told from, in epoch milliseconds (`Date.now()`).
    pub now_ms: i64,
}

/// The folder a running terminal is in, where its shell reports it (`runningTabFolder` of
/// `tab-titles.ts`). A shell in WSL is in /home/me, whatever Windows calls it.
pub(crate) fn running_tab_folder(tab: &TerminalTab) -> Option<String> {
    if tab.status != TabStatus::Connected || tab.tool.is_some() {
        return None;
    }
    let cwd = tab.terminal_cwd.as_deref().filter(|cwd| !cwd.is_empty())?;
    Some(match &tab.wsl {
        Some(wsl) => muxus_term::drop_paths::wsl_path(cwd, Some(&wsl.distribution)),
        None => cwd.to_owned(),
    })
}

/// A comparison open as an editor tab (`parseDiffTabPath` and `diffTabFile` of
/// `source-control.ts`): what it is called, its repository and the file it shows. Such a
/// path is `git-diff:` and the JSON of its target, root and request.
fn diff_tab(path: &str) -> Option<(String, String, String)> {
    let json = path.strip_prefix("git-diff:")?;
    let (_target, root, request): (serde_json::Value, String, serde_json::Value) =
        serde_json::from_str(json).ok()?;
    let title = request.get("title")?.as_str()?.to_owned();
    let side = |name: &str| {
        request
            .get(name)
            .and_then(|side| side.get("path"))
            .and_then(|path| path.as_str())
    };
    let file = side("modified").or_else(|| side("original")).unwrap_or("");
    Some((title, root, file.to_owned()))
}

/// Everything the launcher can offer that does not depend on the query.
pub fn build_catalog_results(input: CatalogInput<'_>) -> Vec<LauncherResult> {
    let mut results = Vec::new();

    let mut tab_places: HashMap<&str, usize> = HashMap::new();
    for id in input
        .recent_tab_ids
        .iter()
        .map(String::as_str)
        .chain(input.tabs.iter().map(|tab| tab.id.as_str()))
    {
        let place = tab_places.len();
        tab_places.entry(id).or_insert(place);
    }
    for tab in input.tabs {
        let active = input.active_id == Some(tab.id.as_str());
        let place = if active {
            None
        } else {
            tab_places.get(tab.id.as_str()).copied()
        };
        if let Some(view) = tab.view {
            let mut entry = start_at(
                result(
                    format!("tab:{}", tab.id),
                    tab_title(tab),
                    view.details(),
                    Vec::new(),
                    LauncherPayload::Tab {
                        tab_id: tab.id.clone(),
                        status: tab.status,
                        view: Some(view),
                    },
                ),
                FIRST_TAB,
                place,
            );
            // Once something is typed, the commands that open these views lead here.
            entry.item.last_resort = true;
            results.push(entry);
        }
        let Some(profile) = &tab.profile else {
            continue;
        };
        let title = tab_title(tab).to_owned();
        let mut keywords = vec![profile.kind().as_str().to_owned()];
        keywords.extend(tab.editor_paths.iter().cloned());
        let mut entry = start_at(
            result(
                format!("tab:{}", tab.id),
                title.clone(),
                format!(
                    "{} · {}",
                    tab_status_label(tab.status),
                    profile_summary(profile)
                ),
                keywords,
                LauncherPayload::Tab {
                    tab_id: tab.id.clone(),
                    status: tab.status,
                    view: None,
                },
            ),
            FIRST_TAB,
            place,
        );
        entry.item.shown_detail = running_tab_folder(tab)
            .map(|folder| format!("{folder} · {}", profile_kind_label(profile)));
        entry.item.typed_priority = Some(
            (if active { 500 } else { 0 })
                + match tab.status {
                    TabStatus::Connected => 350,
                    TabStatus::Connecting => 250,
                    _ => 120,
                },
        );
        results.push(entry);
        for path in &tab.editor_paths {
            let diff = diff_tab(path);
            let shown = match &diff {
                Some((_, root, file)) => format!("{root}/{file}"),
                None => path.clone(),
            };
            let mut entry = result(
                format!("editor:{}:{path}", tab.id),
                match &diff {
                    Some((title, ..)) => title.clone(),
                    None => basename(path),
                },
                format!("{title} · {shown}"),
                vec![
                    "editor".into(),
                    if diff.is_some() {
                        "changes".into()
                    } else if profile.kind() == ProfileKind::Local {
                        "local file".into()
                    } else {
                        "remote file".into()
                    },
                    shown.clone(),
                ],
                LauncherPayload::Editor {
                    tab_id: tab.id.clone(),
                    path: path.clone(),
                },
            );
            entry.item.priority = if active { 420 } else { 300 };
            // The file in front of you is left out: there is nowhere to go.
            entry.item.show_when_empty = tab.active_editor_path.as_deref() == Some(path.as_str())
                && (!active || tab.terminal_shown == Some(true));
            results.push(entry);
        }
    }

    // One with only a file browser or another tool open has no session to go to yet.
    let open_hosts: HashSet<String> = input
        .tabs
        .iter()
        .filter(|tab| tab.tool.is_none())
        .filter_map(tab_host_key)
        .collect();
    let all_hosts = input
        .ssh_hosts
        .iter()
        .map(|entry| ManagedHost::ssh(entry.clone()))
        .chain(
            input
                .saved_hosts
                .iter()
                .map(|entry| ManagedHost::profile(entry.clone())),
        );
    let mut recent_hosts: Vec<(String, i64)> = all_hosts
        .map(|host| {
            (
                managed_host_key(&host),
                last_connected_time(&host).unwrap_or(0),
            )
        })
        .filter(|(key, used)| *used > 0 && !open_hosts.contains(key))
        .collect();
    // A stable sort, as `Array.prototype.sort` is: hosts used at the same moment keep their order.
    recent_hosts.sort_by_key(|(_, used)| std::cmp::Reverse(*used));
    recent_hosts.truncate(RECENT_HOSTS);
    let host_places: HashMap<&str, usize> = recent_hosts
        .iter()
        .enumerate()
        .map(|(place, (key, _))| (key.as_str(), place))
        .collect();

    for entry in input.ssh_hosts {
        let host = ManagedHost::ssh(entry.clone());
        let metadata = entry.metadata.as_ref();
        let group = metadata.and_then(|metadata| metadata.group.as_deref());
        let mut keywords = vec!["ssh".to_owned()];
        keywords.extend(entry.aliases.iter().cloned());
        // Each folder level is its own keyword, so typing "EU" finds the hosts
        // in Production/EU without having to type the whole path.
        keywords.extend(folder_segments(group));
        keywords.push(entry.description.clone().unwrap_or_default());
        keywords.push(entry.resolved.hostname.clone());
        keywords.push(entry.resolved.user.clone().unwrap_or_default());
        let place = host_places.get(managed_host_key(&host).as_str()).copied();
        let mut result = start_at(
            result(
                format!("host:ssh:{}", entry.alias),
                managed_host_display_name(&host).to_owned(),
                format!("{}{}", folder_detail(group), managed_host_address(&host)),
                keywords,
                LauncherPayload::Host {
                    host: host.clone(),
                    protocol: ProfileKind::Ssh,
                },
            ),
            FIRST_HOST,
            place,
        );
        result.item.detail_when_empty = Some(last_used_detail(&host, input.now_ms));
        result.item.typed_priority = Some(
            metadata
                .map_or(0, |metadata| metadata.connect_count)
                .min(80) as i32
                + if metadata.is_some_and(|metadata| used_before(&metadata.last_connected_at)) {
                    60
                } else {
                    0
                },
        );
        results.push(result);
    }

    for entry in input.saved_hosts {
        let host = ManagedHost::profile(entry.clone());
        let group = entry.metadata.group.as_deref();
        let kind = profile_kind_of(entry.kind);
        let address = managed_host_address(&host);
        let mut keywords = vec![kind.as_str().to_owned(), entry.name.clone()];
        keywords.extend(folder_segments(group));
        keywords.push(address.clone());
        let place = host_places.get(managed_host_key(&host).as_str()).copied();
        let mut result = start_at(
            result(
                format!("host:profile:{}", entry.id),
                managed_host_display_name(&host).to_owned(),
                format!("{}{address}", folder_detail(group)),
                keywords,
                LauncherPayload::Host {
                    host: host.clone(),
                    protocol: kind,
                },
            ),
            FIRST_HOST,
            place,
        );
        result.item.detail_when_empty = Some(last_used_detail(&host, input.now_ms));
        result.item.typed_priority = Some(
            entry.metadata.connect_count.min(80) as i32
                + if used_before(&entry.metadata.last_connected_at) {
                    60
                } else {
                    0
                },
        );
        results.push(result);
    }

    let others: Vec<WorkspaceSummary> = input
        .workspaces
        .iter()
        .filter(|workspace| input.active_workspace_id != Some(workspace.id.as_str()))
        .cloned()
        .collect();
    let recent_workspaces = select_workspaces(&others, "", WorkspaceSort::Recent, None);
    let workspace_places: HashMap<&str, usize> = recent_workspaces
        .iter()
        .take(RECENT_WORKSPACES)
        .enumerate()
        .map(|(place, workspace)| (workspace.id.as_str(), place))
        .collect();
    for workspace in input.workspaces {
        let other_window_count = input
            .open_workspace_window_counts
            .get(&workspace.id)
            .copied()
            .unwrap_or(0);
        let current = input.active_workspace_id == Some(workspace.id.as_str());
        let detail = if current {
            "Current workspace".to_owned()
        } else if other_window_count > 0 {
            if other_window_count == 1 {
                "Open in another window".to_owned()
            } else {
                format!("Open in {other_window_count} other windows")
            }
        } else {
            format!(
                "Workspace · {}",
                format_timestamp(
                    workspace
                        .last_opened_at
                        .as_deref()
                        .unwrap_or(&workspace.updated_at)
                )
            )
        };
        let mut entry = start_at(
            result(
                format!("workspace:{}", workspace.id),
                workspace.name.clone(),
                detail,
                vec![
                    "workspace".into(),
                    if workspace.is_startup {
                        "startup".into()
                    } else {
                        String::new()
                    },
                ],
                LauncherPayload::Workspace(workspace.clone()),
            ),
            FIRST_WORKSPACE,
            workspace_places.get(workspace.id.as_str()).copied(),
        );
        entry.item.typed_priority = Some(if current { 360 } else { 150 });
        results.push(entry);
    }

    // Group names only mean something once there is more than one group.
    let group_names: Option<HashMap<&str, &str>> = (input.command_groups.len() > 1).then(|| {
        input
            .command_groups
            .iter()
            .map(|group| (group.id.as_str(), group.name.as_str()))
            .collect()
    });
    let mut shown_commands = 0;
    for command in input.commands {
        let group_id = command_button_group_of(command, input.command_groups);
        let shown = group_id == input.shown_command_group;
        let group = group_names
            .as_ref()
            .and_then(|names| names.get(group_id).copied());
        let types_secret = command.secret_id.is_some();
        let secret_id = command.secret_id.as_deref().filter(|id| !id.is_empty());
        let secret = secret_id.and_then(|id| find_vault_secret(input.vault, id));
        // Until the vault loads a non-empty reference cannot be declared missing.
        let missing =
            types_secret && (secret_id.is_none() || (input.vault.is_some() && secret.is_none()));
        let detail = if types_secret {
            if missing {
                "Secret missing".to_owned()
            } else {
                match secret {
                    Some(secret) => format!("Types secret “{}”", secret.name),
                    None => "Types secret".to_owned(),
                }
            }
        } else {
            format!(
                "{} · {}",
                if command.send_enter { "Run" } else { "Insert" },
                one_line(&command.command)
            )
        };
        let mut keywords = vec!["command".to_owned(), "saved command".to_owned()];
        if types_secret {
            keywords.extend(["secret".to_owned(), "password".to_owned()]);
            if let Some(secret) = secret {
                keywords.push(secret.name.clone());
            }
        } else {
            keywords.push(command.command.clone());
        }
        if let Some(group) = group {
            keywords.push(group.to_owned());
        }
        let mut entry = result(
            format!("command:{}", command.id),
            command_button_label(command),
            match group {
                Some(group) => format!("{group} · {detail}"),
                None => detail,
            },
            keywords,
            LauncherPayload::Command(command.clone()),
        );
        entry.item.priority = if shown { 130 } else { 120 };
        entry.item.typed_priority = Some(if shown { -400 } else { -401 });
        entry.item.show_when_empty = input.active_connected && shown && !missing && {
            shown_commands += 1;
            shown_commands <= 5
        };
        entry.item.disabled_reason = if !input.active_connected {
            Some("Connect a terminal to use this command".into())
        } else if missing {
            Some("Its secret is no longer in the password vault".into())
        } else {
            None
        };
        results.push(entry);
    }

    let shell_profiles = input
        .local_shell_profiles
        .iter()
        .map(|profile| (profile, false))
        .chain(
            input
                .wsl_shell_profiles
                .iter()
                .map(|profile| (profile, true)),
        );
    for (index, (profile, wsl)) in shell_profiles.enumerate() {
        let shell = if profile.shell.is_empty() {
            "automatic shell"
        } else {
            profile.shell.as_str()
        };
        let command_line = std::iter::once(shell)
            .chain(profile.args.iter().map(String::as_str))
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let name = js_trim(&profile.name);
        let mut keywords = vec!["local".to_owned(), "terminal".into(), "shell".into()];
        if wsl {
            keywords.extend(["wsl".to_owned(), "linux".into()]);
        }
        keywords.push(profile.shell.clone());
        keywords.extend(profile.args.iter().cloned());
        keywords.push(profile.cwd.clone());
        keywords.push(profile.startup_command.clone());
        let mut entry = result(
            format!("local-shell:{}", profile.id),
            if name.is_empty() {
                "Unnamed shell"
            } else {
                name
            },
            format!(
                "{} · {command_line}",
                if wsl {
                    "WSL distribution"
                } else {
                    "Local shell"
                }
            ),
            keywords,
            LauncherPayload::LocalShell {
                profile: profile.clone(),
                wsl,
            },
        );
        entry.item.priority = 190;
        entry.item.show_when_empty = index < 5;
        results.push(entry);
    }

    let running_by_tunnel: HashMap<&str, &ForwardInfo> = input
        .forwards
        .iter()
        .filter_map(|forward| {
            forward
                .tunnel_id
                .as_deref()
                .filter(|id| !id.is_empty())
                .map(|id| (id, forward))
        })
        .collect();
    for tunnel in input.tunnels {
        let running = running_by_tunnel.get(tunnel.id.as_str()).copied();
        let mut entry = result(
            format!("tunnel:{}", tunnel.id),
            tunnel.name.clone().unwrap_or_else(|| tunnel.target.clone()),
            format!("{} · {}", tunnel_state(running), describe_tunnel(tunnel)),
            vec![
                "tunnel".into(),
                "forward".into(),
                tunnel.target.clone(),
                forward_type_name(tunnel.kind).into(),
            ],
            LauncherPayload::Tunnel {
                tunnel: tunnel.clone(),
                running: running.cloned(),
            },
        );
        entry.item.priority = if running.is_some() { 280 } else { 100 };
        entry.item.typed_priority = Some(-405);
        entry.item.show_when_empty = running.is_some();
        // A running tunnel can always be stopped.
        entry.item.disabled_reason = (running.is_none()
            && crate::hosts::system_openssh::tunnel_uses_system_open_ssh(tunnel, input.ssh_hosts))
        .then(|| crate::hosts::system_openssh::SYSTEM_OPENSSH_UNAVAILABLE.into());
        results.push(entry);
    }

    results
}

/// `metadata.lastConnectedAt ? 60 : 0`: a host that was connected before.
fn used_before(last_connected_at: &Option<String>) -> bool {
    last_connected_at
        .as_deref()
        .is_some_and(|at| !at.is_empty())
}

/// What the query half reads (`buildQueryResults`' arguments).
#[derive(Clone, Copy)]
pub struct QueryInput<'a> {
    pub ssh_hosts: &'a [SshHostEntry],
    pub saved_hosts: &'a [SavedHostProfile],
    /// Containers, nodes and VMs by lower-cased name: a query naming one is not an SSH target.
    pub environment_names: &'a HashSet<String>,
    pub history: &'a [SessionLogSummary],
    pub history_query: &'a str,
    pub direct_target: &'a str,
}

/// Session history and ad-hoc connect: the entries the query itself produces.
pub fn build_query_results(input: QueryInput<'_>) -> Vec<LauncherResult> {
    let mut results = Vec::new();

    for session in input.history.iter().take(12) {
        let title_prefix = if session
            .label
            .as_deref()
            .is_some_and(|label| !label.is_empty())
            && session.title != session.host
        {
            format!("{} · ", session.title)
        } else {
            String::new()
        };
        let snippet = session
            .snippet
            .as_deref()
            .filter(|snippet| !snippet.is_empty())
            .map(|snippet| format!(" · {}", strip_markup(snippet)))
            .unwrap_or_default();
        let mut entry = result(
            format!("history:{}", session.id),
            session.name(),
            format!(
                "{title_prefix}{} · {}{snippet}",
                session.host,
                format_timestamp(&session.started_at)
            ),
            vec![
                "history".into(),
                "session log".into(),
                session.kind.clone(),
                session.host.clone(),
                session.snippet.clone().unwrap_or_default(),
            ],
            LauncherPayload::History {
                session: session.clone(),
                history_query: input.history_query.to_owned(),
            },
        );
        entry.item.priority = if session.status == SessionLogStatus::Active {
            180
        } else {
            40
        };
        results.push(entry);
    }

    // The shape check is cheap and rejects most of what gets typed, so the host
    // scans only run for text that could actually be connected to.
    let target = js_trim(input.direct_target);
    if is_quick_connect_target(target) {
        let normalized = target.to_lowercase();
        let known = input.ssh_hosts.iter().any(|entry| {
            entry
                .aliases
                .iter()
                .any(|alias| alias.to_lowercase() == normalized)
        }) || input.saved_hosts.iter().any(|entry| {
            entry.name.to_lowercase() == normalized
                || entry
                    .metadata
                    .display_name
                    .as_ref()
                    .is_some_and(|name| name.to_lowercase() == normalized)
        }) || input.environment_names.contains(&normalized);
        if !known {
            let mut entry = result(
                format!("quick-connect:{target}"),
                format!("Connect to {target}"),
                "Ad-hoc SSH connection",
                vec!["ssh".into(), "connect".into(), target.to_owned()],
                LauncherPayload::QuickConnect {
                    target: target.to_owned(),
                },
            );
            entry.item.priority = 720;
            // A bare word is more often part of a name or a command than an address.
            entry.item.last_resort = !target.contains(['@', ':', '.']);
            results.push(entry);
        }
    }

    results
}

/// Whether the active tab is a line text can be typed into (`activeLine`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LineState {
    /// Send text file only exists for serial, Telnet and SSH tabs.
    #[default]
    None,
    Waiting,
    Ready,
}

/// Whose special keys the active tab takes (`activeSpecialKeys`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpecialKeys {
    Terminal,
    /// A libvirt guest's serial console, which Ctrl+] detaches.
    Libvirt,
}

/// What the action half reads (`buildActionResults`' arguments).
#[derive(Clone, Copy)]
pub struct ActionInput<'a> {
    /// A host is open for editing, and adding one would take its place.
    pub editing_host: bool,
    /// The active tab has files to browse: a connected SSH session's, or a local session's.
    pub active_files: bool,
    pub active_line: LineState,
    /// Send BREAK only exists for serial and Telnet tabs.
    pub active_break: bool,
    pub active_special_keys: Option<SpecialKeys>,
    pub active_system_open_ssh: bool,
    /// The active tab has a file open to switch to.
    pub active_editor: bool,
    /// Source control is turned on, so the sidebar has the view.
    pub source_control: bool,
    /// The window stays above other programs (`isAlwaysOnTop()`).
    pub always_on_top: bool,
    pub keybindings: &'a KeybindingOverrides,
}

/// What the actions read of the tab in front (the `active…` values of
/// `QuickLauncherDialog.tsx`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ActiveSession {
    pub connected: bool,
    pub files: bool,
    pub line: LineState,
    pub supports_break: bool,
    pub special_keys: Option<SpecialKeys>,
    pub system_open_ssh: bool,
    pub editor: bool,
}

impl ActiveSession {
    pub fn of(tab: Option<&TerminalTab>) -> Self {
        let Some(tab) = tab else {
            return Self::default();
        };
        let kind = tab.profile.as_ref().map(SessionProfile::kind);
        let kind_name = kind.map(ProfileKind::as_str);
        let status = match tab.status {
            TabStatus::Connected => "connected",
            TabStatus::Connecting => "connecting",
            _ => "",
        };
        let connected = tab.profile.is_some() && tab.status == TabStatus::Connected;
        let attached = session_attached(kind_name, status, tab.conn_id.is_some());
        let environment = match tab.profile.as_ref() {
            Some(SessionProfile::Local(profile)) => profile.environment.as_ref(),
            Some(SessionProfile::Ssh(profile)) => profile.environment.as_ref(),
            _ => None,
        };
        let special = can_send_special_key(
            Some(SpecialKeyTab {
                profile_kind: kind,
                tool: tab.tool.is_some(),
                editor_active: tab.active_editor_path.is_some(),
                terminal_shown: tab.terminal_shown == Some(true),
            }),
            tab.status == TabStatus::Connected,
            attached,
        );
        ActiveSession {
            connected,
            // A local session's files are this computer's, there whether or not its shell
            // still runs.
            files: kind == Some(ProfileKind::Local)
                || (connected
                    && kind == Some(ProfileKind::Ssh)
                    && tab.conn_id.is_some()
                    && tab.sftp_available != Some(false)),
            line: if !is_line_session(kind_name) {
                LineState::None
            } else if attached {
                LineState::Ready
            } else {
                LineState::Waiting
            },
            supports_break: supports_break(kind_name),
            special_keys: special.then(|| {
                if is_libvirt_console(
                    kind,
                    matches!(environment, Some(EnvironmentTarget::LibvirtConsole { .. })),
                ) {
                    SpecialKeys::Libvirt
                } else {
                    SpecialKeys::Terminal
                }
            }),
            system_open_ssh: tab.system_open_ssh == Some(true),
            editor: tab.active_editor_path.is_some(),
        }
    }
}

fn action_result(
    action: LauncherAction,
    label: &str,
    detail: &str,
    keywords: &[&str],
) -> LauncherResult {
    let mut entry = result(
        format!("action:{}", action.as_str()),
        label,
        detail,
        keywords.iter().map(|word| (*word).to_owned()).collect(),
        LauncherPayload::Action(action),
    );
    entry.item.priority = -20;
    entry
}

/// App actions and the searchable keymap, both independent of the query.
pub fn build_action_results(input: ActionInput<'_>) -> Vec<LauncherResult> {
    build_action_results_of(input, key_commands())
}

/// [`build_action_results`] over a keymap of its own: which commands there are depends on
/// the computer (always on top is left out where a window cannot stay there).
pub(crate) fn build_action_results_of(
    input: ActionInput<'_>,
    commands: &[KeyCommand],
) -> Vec<LauncherResult> {
    let mut new_host = action_result(
        LauncherAction::NewHost,
        "Add host…",
        "Create an SSH, Telnet, serial, RDP, VNC, gNMI, or NETCONF host",
        &["new host", "connection", "profile"],
    );
    new_host.item.disabled_reason = input
        .editing_host
        .then(|| "Close the open host editor first".into());
    let mut shared = action_result(
        LauncherAction::SharedSessions,
        "Follow shared hosts…",
        "Keep a folder of hosts up to date from a link or a shared file",
        &[
            "shared sessions",
            "link",
            "url",
            "subscribe",
            "team",
            "lab",
            "mobaxterm",
            "mxtsessions",
            "sync",
        ],
    );
    // "hosts" means the hosts tab, not this dialog.
    shared.item.typed_priority = Some(-40);
    let mut sftp = action_result(
        LauncherAction::Sftp,
        "Toggle file browser",
        "Browse the files of the active SSH or local session",
        &["files", "sftp", "local", "upload", "download"],
    );
    sftp.item.disabled_reason = (!input.active_files).then(|| {
        if input.active_system_open_ssh {
            "Not available for this system OpenSSH session".into()
        } else {
            "Select a connected SSH session or a local one first".into()
        }
    });
    let mut results = vec![
        action_result(
            LauncherAction::NewLocal,
            "New local terminal",
            "Open a fresh local shell",
            &["terminal", "shell", "local"],
        ),
        new_host,
        shared,
        action_result(
            LauncherAction::Settings,
            "Open settings",
            "Appearance, terminal, behavior, and shortcuts",
            &[
                "preferences",
                "configure",
                "theme",
                "dark mode",
                "light mode",
                "paste",
                "right-click",
                "import hosts",
                "import sessions",
            ],
        ),
        action_result(
            LauncherAction::Workspaces,
            "Manage workspaces…",
            "Save or open terminal layouts",
            &["layout", "sessions"],
        ),
        action_result(
            LauncherAction::History,
            "Open session history",
            "Search retained terminal output",
            &["logs", "transcript", "replay"],
        ),
        action_result(
            LauncherAction::Commands,
            "Manage saved commands…",
            "Create and edit command buttons",
            &["buttons", "snippets"],
        ),
        action_result(
            LauncherAction::Tunnels,
            "Open port forwarding",
            "Manage saved tunnels and live forwards",
            &["ssh", "forward", "proxy"],
        ),
        action_result(
            LauncherAction::Environments,
            &format!("Open {}", ENVIRONMENTS_PANEL_LABEL.to_lowercase()),
            "Docker, Podman, Containerlab, Kubernetes, Proxmox and libvirt on your hosts",
            &[
                "containers",
                "VMs",
                "docker",
                "podman",
                "kubernetes",
                "containerlab",
                "proxmox",
                "libvirt",
                "virtual machines",
            ],
        ),
        sftp,
    ];

    if input.source_control {
        results.push(action_result(
            LauncherAction::SourceControl,
            &format!("Open {}", SOURCE_CONTROL_PANEL_LABEL.to_lowercase()),
            "Git changes and commits in the active session's folder",
            &["repository", "diff", "branch"],
        ));
    }

    // Every keyboard command is searchable here, with the chord that runs it:
    // the palette doubles as the discovery path for the keymap.
    for command in commands {
        if !command.palette {
            continue;
        }
        let for_line =
            command.id == "terminal.send-break" || command.id == "terminal.send-text-file";
        if for_line && input.active_line == LineState::None {
            continue;
        }
        if command.id == "terminal.send-break" && !input.active_break {
            continue;
        }
        let key = special_key(&command.id);
        if key.is_some() && input.active_special_keys.is_none() {
            continue;
        }
        if command.id == "terminal.toggle-editor" && !input.active_editor {
            continue;
        }
        let chords = chord_labels(&command.id, input.keybindings);
        let category = command.category.label();
        let detail = match key {
            Some(key) => format!(
                "{category} · {}",
                special_key_description(
                    key,
                    input.active_special_keys == Some(SpecialKeys::Libvirt)
                )
            ),
            None if command.id == "app.always-on-top" && input.always_on_top => {
                format!("{category} · On for this window")
            }
            None => category.to_owned(),
        };
        let mut keywords = command.keywords.clone();
        keywords.extend(chords.iter().cloned());
        keywords.push(category_key(command.category).into());
        keywords.push("shortcut".into());
        let mut entry = result(
            format!("keymap:{}", command.id),
            command.title.clone(),
            detail,
            keywords,
            LauncherPayload::Keymap {
                command_id: command.id.clone(),
                chord: chords.first().cloned(),
            },
        );
        entry.item.priority = -30;
        // It ends what runs in every session: "sessions" alone must not lead there first.
        if command.id == "terminal.force-reconnect-all" {
            entry.item.typed_priority = Some(-600);
        }
        entry.item.types_into_session =
            command.types_into_session || command.id == "terminal.send-break";
        entry.item.disabled_reason = (for_line && input.active_line == LineState::Waiting)
            .then(|| "Wait for the session to connect first".into());
        results.push(entry);
    }

    results
}

/// The category as the TypeScript keys it (`command.category`).
fn category_key(category: crate::keymap::commands::CommandCategory) -> &'static str {
    use crate::keymap::commands::CommandCategory;
    match category {
        CommandCategory::Panes => "panes",
        CommandCategory::Tabs => "tabs",
        CommandCategory::Terminal => "terminal",
        CommandCategory::App => "app",
        CommandCategory::Buttons => "buttons",
    }
}

/// The first word of [`profile_summary`] (`profileKind`).
fn profile_kind_label(profile: &SessionProfile) -> &'static str {
    match profile {
        SessionProfile::Ssh(_) => "SSH",
        SessionProfile::Telnet(_) => "Telnet",
        SessionProfile::Serial(_) => "Serial",
        SessionProfile::Rdp(_) => "RDP",
        SessionProfile::Vnc(_) => "VNC",
        SessionProfile::Gnmi(_) => "gNMI",
        SessionProfile::Netconf(_) => "NETCONF",
        SessionProfile::Web(_) => "Web",
        SessionProfile::Local(_) => "Local",
    }
}

/// `lastUsedDetail`: `Production / EU · last used today`, in the words of the hosts tab.
fn last_used_detail(host: &ManagedHost, now_ms: i64) -> String {
    let used = format_last_used(last_connected_time(host), now_ms).to_lowercase();
    format!("{}last used {used}", folder_detail(host.group()))
}

/// `profileSummary`: the protocol and where a tab connects.
pub fn profile_summary(profile: &SessionProfile) -> String {
    match profile {
        SessionProfile::Ssh(p) => format!("SSH · {}", p.target),
        SessionProfile::Telnet(p) => format!("Telnet · {}:{}", p.host, p.port),
        SessionProfile::Serial(p) => format!("Serial · {}", p.path),
        SessionProfile::Rdp(p) => format!("RDP · {}:{}", p.host, p.port),
        SessionProfile::Vnc(p) => format!("VNC · {}:{}", p.host, p.port),
        SessionProfile::Gnmi(p) => format!("gNMI · {}:{}", p.host, p.port),
        SessionProfile::Netconf(p) => format!("NETCONF · {}:{}", p.host, p.port),
        SessionProfile::Web(p) => format!("Web · {}", p.url),
        SessionProfile::Local(p) => match p.cwd.as_deref().filter(|cwd| !cwd.is_empty()) {
            Some(cwd) => format!("Local · {cwd}"),
            None => "Local".into(),
        },
    }
}

/// `tabStatusLabel`.
pub fn tab_status_label(status: TabStatus) -> &'static str {
    match status {
        TabStatus::Connected => "Connected",
        TabStatus::Connecting => "Connecting",
        TabStatus::Interrupted => "Connection interrupted",
        TabStatus::Closed | TabStatus::Idle => "Disconnected — reconnect",
    }
}

/// `tunnelState`.
pub fn tunnel_state(running: Option<&ForwardInfo>) -> &'static str {
    match running.map(|forward| forward.status) {
        None => "Stopped",
        Some(ForwardStatus::Starting) => "Starting",
        Some(ForwardStatus::Reconnecting) => "Reconnecting",
        Some(ForwardStatus::Error) => "Needs sign-in",
        Some(ForwardStatus::Active) => "Running",
    }
}

fn forward_type_name(kind: ForwardType) -> &'static str {
    match kind {
        ForwardType::Local => "local",
        ForwardType::Remote => "remote",
        ForwardType::Dynamic => "dynamic",
    }
}

/// `describeTunnel`.
pub fn describe_tunnel(tunnel: &TunnelRecord) -> String {
    if tunnel.kind == ForwardType::Dynamic {
        return format!("SOCKS localhost:{} via {}", tunnel.bind_port, tunnel.target);
    }
    format!(
        "{} {} → {}:{} via {}",
        if tunnel.kind == ForwardType::Local {
            "Local"
        } else {
            "Remote"
        },
        tunnel.bind_port,
        tunnel.target_host.as_deref().unwrap_or("undefined"),
        tunnel
            .target_port
            .map_or_else(|| "undefined".to_owned(), |port| port.to_string()),
        tunnel.target
    )
}

/// Every run of whitespace that `keep` accepts is passed through, the others
/// are replaced by `with`.
fn replace_whitespace_runs(value: &str, replace: impl Fn(&str) -> Option<&'static str>) -> String {
    let mut out = String::with_capacity(value.len());
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut String| {
        match replace(run) {
            Some(with) => out.push_str(with),
            None => out.push_str(run),
        }
        run.clear();
    };
    for c in value.chars() {
        if is_js_whitespace(c) {
            run.push(c);
        } else {
            if !run.is_empty() {
                flush(&mut run, &mut out);
            }
            out.push(c);
        }
    }
    if !run.is_empty() {
        flush(&mut run, &mut out);
    }
    out
}

/// `oneLine`: a multi-line command on one row, line breaks shown as ↵
/// (`value.replace(/\s*\r?\n\s*/g, ' ↵ ').trim()`: a whitespace run holding
/// a line break becomes one arrow).
pub fn one_line(value: &str) -> String {
    let replaced = replace_whitespace_runs(value, |run| run.contains('\n').then_some(" ↵ "));
    js_trim(&replaced).to_owned()
}

/// The last path segment (`basename`).
pub fn basename(path: &str) -> String {
    path.split('/')
        .rfind(|segment| !segment.is_empty())
        .unwrap_or(path)
        .to_owned()
}

/// `stripMarkup`: a search snippet as plain text on one line.
pub fn strip_markup(value: &str) -> String {
    let without_marks: String = value
        .chars()
        .filter(|c| *c != SNIPPET_MATCH_START && *c != SNIPPET_MATCH_END)
        .collect();
    // `/<[^>]*>/g`: from a `<` to the next `>`; a `<` that never closes stays.
    let mut text = String::with_capacity(without_marks.len());
    let mut rest = without_marks.as_str();
    while let Some(start) = rest.find('<') {
        match rest[start..].find('>') {
            Some(end) => {
                text.push_str(&rest[..start]);
                rest = &rest[start + end + 1..];
            }
            None => break,
        }
    }
    text.push_str(rest);
    let collapsed = replace_whitespace_runs(&text, |_| Some(" "));
    js_trim(&collapsed).to_owned()
}

/// `folderDetail`: `Production / EU · `, spaced so a folder path does not
/// read like a URL.
pub fn folder_detail(group: Option<&str>) -> String {
    let segments = folder_segments(group);
    if segments.is_empty() {
        String::new()
    } else {
        format!("{} · ", segments.join(" / "))
    }
}

/// Containers, lab nodes, VMs and contexts on the hosts read so far: offered only for a
/// query, after the hosts and before the actions.
pub fn build_environment_results(
    items: &[crate::features::environments::launcher::EnvironmentLaunchItem],
) -> Vec<LauncherResult> {
    items
        .iter()
        .map(|item| {
            let mut entry = result(
                item.id.clone(),
                item.label.clone(),
                item.detail.clone(),
                item.keywords.clone(),
                LauncherPayload::Environment(Box::new(item.clone())),
            );
            entry.item.priority = 140;
            entry
        })
        .collect()
}

#[cfg(test)]
mod tests;
