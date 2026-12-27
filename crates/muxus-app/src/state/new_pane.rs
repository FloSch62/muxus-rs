//! What a pane offers while it is still to be filled: the half of `NewPane` in
//! `client/src/components/EmptyPane.tsx` that needs no view.
//!
//! [`page`] lists what the pane's own host offers as cards, then the sessions that are still
//! running and the hosts that can be reached as rows, narrowed to what is typed, in the order
//! the arrow keys walk them. [`pick`] does what an entry stands for as far as the tab store
//! can, and says what is left for the window ([`Rest`]). A pane added beside a tab
//! ([`Place::pending`]) takes what is picked, whatever host it is of: the pick is shown where
//! the pane is. In a "New tab" ([`Place::replace`]) and in a pane without tabs, the cards are
//! this computer's.
//!
//! Three lists come from other parts of Muxus and plug in here: what the hosts keep running
//! ([`PageInput::records`], of which [`resumable`] says what can be come back to), the
//! servers a new terminal can be a session of ([`servers_on_offer`]) and the WSL
//! distributions of this computer ([`PageInput::wsl`]).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use muxus_core::environments::{EnvironmentTarget, KeptTerminal, SessionServer};
use muxus_core::js::js_trim;
use muxus_core::protocol::LocalProfile;
use muxus_core::tmux::TmuxSession;
use muxus_store::prefs::PrefsState;
use muxus_store::prefs::state::{LocalShellProfileConfig, NewTerminalKind};

use super::pane_actions::{
    PaneSessionOptions, ToolSource, connection_protocol, group_name, host_profile, is_kept_tab,
    open_pane_targets, open_tool, pane_session_options, split_session, target_name, tools_of,
};
use super::session_actions::{
    LaunchGuard, connect_target, is_quick_connect_target, session_set_entry,
};
use super::tab_groups::{group_mates, kept_session, target_key};
use super::tab_state::{SessionSetEntry, TabsState, TerminalTab};
use super::tab_strip::{TabGlyph, group_glyph, tool_icon};
use super::tab_titles::tool_name;
use super::tabs::can_reopen;
use super::workspace_layout::{PaneDirection, PaneTool};
use crate::features::environments::model::{
    EnvironmentStatus, LOCAL_ENVIRONMENT_KEY, environment_host_for_managed,
    environment_host_for_profile,
};
use crate::features::launcher::sessions::{open_default_local_terminal, open_local_shell_profile};
use crate::features::tmux::names::server_name;
use crate::features::tmux::plan::{self, TmuxCanvas};
use crate::features::tmux::records::{ListedHost, TmuxHostRecord};
use crate::features::web_hosts::web_tabs_available;
use crate::hosts::managed::{
    ManagedHost, group_managed_hosts, managed_host_display_name, managed_host_key,
    managed_host_supports_sftp,
};
use crate::hosts::organization::GroupKind;
use crate::model::{ProfileKind, SavedHostProfile, SessionProfile, SshConfig};
use crate::sidebar::kind_icon::host_kind_icon_name;

/// The key of the entry after the last row (`addHost`).
pub const ADD_HOST_KEY: &str = "add-host";

/// The key of the row that connects to what was typed.
const QUICK_KEY: &str = "quick";

/// The pane the page stands in (`pending` and `replaceTabId` of `NewPane`); with neither
/// it is a pane that has no tabs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Place {
    /// A pane added beside a tab, which still asks what to show.
    pub pending: Option<String>,
    /// A "New tab": what is picked takes its place.
    pub replace: Option<String>,
}

impl Place {
    /// The tab that what is picked takes the place of (`replaceId`).
    pub fn replace_id(&self) -> Option<&str> {
        self.pending.as_deref().or(self.replace.as_deref())
    }
}

/// A session a server keeps that is still running, to come back to (`resume`): what
/// `openRexSession` is given.
#[derive(Clone, Debug, PartialEq)]
pub struct Resume {
    pub host: ListedHost,
    pub session: TmuxSession,
}

/// Somewhere a session can be started or resumed (`Destination`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Destination {
    pub key: String,
    pub label: String,
    pub detail: Option<String>,
    pub protocol: Option<&'static str>,
    pub host: Option<ManagedHost>,
    pub profile: Option<SessionProfile>,
    /// The shell that enters a WSL distribution, where the destination is one.
    pub launcher: Option<LocalShellProfileConfig>,
    pub resume: Option<Resume>,
    pub system_open_ssh: Option<bool>,
}

/// What a destination is asked for: a session, or one of its host's tools (`Choice`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Session,
    Tool(PaneTool),
}

/// What an entry does when it is picked (the `run` of an `Entry`).
#[derive(Clone, Debug, PartialEq)]
pub enum Pick {
    /// Another terminal of a session beside this pane, in its place (`splitSession`).
    SplitSession { tab: String },
    /// A plain session on the pane's own host, in its place (`openPane` of the `session`
    /// card beside a tool).
    OwnSession,
    /// A tool of the pane's own host, in its place (`openTool(own, …)`).
    OwnTool(PaneTool),
    /// `open(target, choice, server)`.
    Open {
        target: Arc<Destination>,
        choice: Choice,
        server: Option<SessionServer>,
    },
    /// Bring what is already open into view, where this pane is (`show`).
    Show { tab: String },
    /// `onAddHost`.
    AddHost,
}

/// One thing the pane's own host offers (`CardEntry`).
#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    pub key: String,
    pub label: String,
    pub icon: TabGlyph,
    pub pick: Pick,
}

/// The cards of one host or session, under a line that says where they are.
#[derive(Clone, Debug, PartialEq)]
pub struct CardSection {
    pub title: String,
    /// The mark before the title (`GroupMark`, or this computer's).
    pub icon: Option<TabGlyph>,
    pub cards: Vec<Card>,
}

/// Something else to open on a row's host (`RowAction`).
#[derive(Clone, Debug, PartialEq)]
pub struct RowAction {
    pub label: String,
    pub icon: TabGlyph,
    /// A session server that was found stays visible before the row is selected.
    pub always_visible: bool,
    pub pick: Pick,
}

/// A session or a host to open (`RowEntry`).
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub key: String,
    pub label: String,
    pub icon: TabGlyph,
    /// The color the host's icon is drawn in, where the host has one.
    pub tint: Option<String>,
    /// Said after the name: the folder a host is in, the server and host of a session.
    pub detail: Option<String>,
    /// Said at the far end: that it is open, how many terminals it has, its protocol.
    pub hint: Option<String>,
    pub actions: Vec<RowAction>,
    pub pick: Pick,
    /// The shell that starts it, where the row is a WSL distribution: the distribution's
    /// picture is drawn in the place of the icon (`LocalShellIcon` of `target.launcher`).
    pub launcher: Option<LocalShellProfileConfig>,
}

/// What the page shows, top to bottom.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Page {
    /// The sections that have a card left.
    pub sections: Vec<CardSection>,
    pub sessions: Vec<Row>,
    pub hosts: Vec<Row>,
    /// What was typed, without the blanks around it.
    pub typed: String,
}

impl Page {
    fn cards(&self) -> impl Iterator<Item = &Card> {
        self.sections
            .iter()
            .flat_map(|section| section.cards.iter())
    }

    fn rows(&self) -> impl Iterator<Item = &Row> {
        self.sessions.iter().chain(self.hosts.iter())
    }

    /// How many entries the arrow keys walk: the cards, the rows, and "Add host…" at the end
    /// (`entries`).
    pub fn len(&self) -> usize {
        self.cards().count() + self.rows().count() + 1
    }

    /// Never: "Add host…" is always there.
    pub fn is_empty(&self) -> bool {
        false
    }

    /// The entry Enter opens (`entries[Math.min(cursor, entries.length - 1)]`).
    pub fn active(&self, cursor: usize) -> usize {
        cursor.min(self.len() - 1)
    }

    /// Where an arrow key takes the cursor: one on, around the ends.
    pub fn step(&self, cursor: usize, down: bool) -> usize {
        let len = self.len();
        let index = self.active(cursor);
        if down {
            (index + 1) % len
        } else {
            (index + len - 1) % len
        }
    }

    pub fn key_at(&self, index: usize) -> &str {
        self.cards()
            .map(|card| card.key.as_str())
            .chain(self.rows().map(|row| row.key.as_str()))
            .nth(index)
            .unwrap_or(ADD_HOST_KEY)
    }

    pub fn pick_at(&self, index: usize) -> Pick {
        self.cards()
            .map(|card| &card.pick)
            .chain(self.rows().map(|row| &row.pick))
            .nth(index)
            .cloned()
            .unwrap_or(Pick::AddHost)
    }

    /// Whether to say that nothing matches what was typed (`nothing`).
    pub fn nothing(&self) -> bool {
        self.len() == 1 && !self.typed.is_empty()
    }
}

/// A shell that enters a WSL distribution of this computer, with the distribution as a host
/// (an entry of `useWslLauncherHosts`).
#[derive(Clone, Debug, PartialEq)]
pub struct WslLauncher {
    pub launcher: LocalShellProfileConfig,
    /// The distribution's key among the hosts (`wslHostKey`).
    pub key: String,
    pub label: String,
    pub distribution: String,
}

/// What [`page`] reads.
pub struct PageInput<'a> {
    pub tabs: &'a TabsState,
    pub place: &'a Place,
    /// What is typed in the search field, as it stands there.
    pub query: &'a str,
    pub cursor: usize,
    pub ssh: &'a SshConfig,
    pub profiles: &'a [SavedHostProfile],
    /// The hosts on which something keeps sessions running, with their sessions as they were
    /// last read (`useRexHostsStore`), in the order they were found.
    pub records: &'a [TmuxHostRecord],
    /// What is known of each host's environments, by the host's key
    /// (`useEnvironmentsStore`).
    pub statuses: &'a HashMap<String, EnvironmentStatus>,
    /// `newTerminals` of the preferences.
    pub preferred: NewTerminalKind,
    /// The WSL distributions of this computer (`useWslLauncherHosts`).
    pub wsl: &'a [WslLauncher],
    /// The window's workspace was restored (`useWorkspacesStore.ready`): the saved hosts are
    /// not listed in the pane a restored workspace is about to replace.
    pub workspace_ready: bool,
}

/// What opening a session of each kind is called on its card (`sessionNames`).
pub fn session_name(kind: ProfileKind) -> &'static str {
    match kind {
        ProfileKind::Local | ProfileKind::Ssh => "Terminal",
        ProfileKind::Rdp => "RDP desktop",
        ProfileKind::Vnc => "VNC desktop",
        ProfileKind::Gnmi => "gNMI workbench",
        ProfileKind::Netconf => "NETCONF workbench",
        ProfileKind::Telnet => "Telnet console",
        ProfileKind::Serial => "Serial console",
        ProfileKind::Web => "Web page",
    }
}

/// The icon of a session of a kind (`sessionKindIcon`): a terminal's, or the kind's own.
pub fn session_kind_icon(kind: ProfileKind) -> &'static str {
    match kind {
        ProfileKind::Local | ProfileKind::Ssh => "Terminal",
        other => host_kind_icon_name(other),
    }
}

/// How a host's kind of connection is written (`HOST_KIND_LABELS`).
pub fn host_kind_label(kind: ProfileKind) -> &'static str {
    match kind {
        ProfileKind::Local | ProfileKind::Ssh => "SSH",
        ProfileKind::Telnet => "Telnet",
        ProfileKind::Serial => "Serial",
        ProfileKind::Rdp => "RDP",
        ProfileKind::Vnc => "VNC",
        ProfileKind::Gnmi => "gNMI",
        ProfileKind::Netconf => "NETCONF",
        ProfileKind::Web => "Web",
    }
}

/// The servers whose sessions the page offers to start, of those a host can have. Rex's
/// sessions are not attached to yet: until they are, a new session is one of tmux, and this
/// is where Rex comes back in.
pub fn servers_on_offer(options: PaneSessionOptions) -> PaneSessionOptions {
    let offered = |server: &SessionServer| *server == SessionServer::Tmux;
    PaneSessionOptions {
        servers: options.servers.into_iter().filter(offered).collect(),
        default_server: options.default_server.filter(offered),
    }
}

/// Whether the sessions a server keeps are listed to come back to. tmux's are opened by
/// `features::tmux::plan::open_session`; Rex's rows come in here once its tabs can be
/// opened (`openRexSession`).
pub fn resumable(server: SessionServer) -> bool {
    server == SessionServer::Tmux
}

/// What a new terminal that a server keeps asks for (`newKeptSession`).
fn new_kept_session(server: SessionServer) -> EnvironmentTarget {
    let kept = KeptTerminal {
        start_new: Some(true),
        ..KeptTerminal::default()
    };
    match server {
        SessionServer::Rex => EnvironmentTarget::Rex(kept),
        SessionServer::Tmux => EnvironmentTarget::Tmux(kept),
    }
}

/// The tabs of the host a pane was added to, and the tab it was added beside.
struct Beside {
    pending: Option<TerminalTab>,
    /// The other tabs of the pane's group.
    members: Vec<String>,
    source: Option<TerminalTab>,
    direction: PaneDirection,
    /// The Rex or tmux session the pane was added to.
    session: Option<TerminalTab>,
    /// The profile of the pane's own host: this computer's without a pane.
    own: SessionProfile,
}

impl Beside {
    fn of(tabs: &TabsState, place: &Place) -> Self {
        let pending = place.pending.as_deref().and_then(|id| tabs.tab(id));
        let members: Vec<&TerminalTab> = match pending {
            Some(pending) if tabs.groups.is_some() => group_mates(pending, &tabs.tabs)
                .into_iter()
                .filter(|tab| tab.id != pending.id)
                .collect(),
            _ => Vec::new(),
        };
        let asked = pending.and_then(|tab| tab.new_pane.as_ref());
        let source = asked
            .and_then(|asked| members.iter().copied().find(|tab| tab.id == asked.source))
            .or_else(|| members.first().copied());
        let session = members
            .iter()
            .copied()
            .find(|tab| kept_session(tab.profile.as_ref()).is_some() && tab.tool.is_none());
        Self {
            pending: pending.cloned(),
            members: members.iter().map(|tab| tab.id.clone()).collect(),
            source: source.cloned(),
            direction: asked.map_or(PaneDirection::Right, |asked| asked.direction),
            session: session.cloned(),
            own: pending
                .and_then(|tab| tab.profile.clone())
                .unwrap_or_else(crate::model::local_profile),
        }
    }

    /// The tab a tool is opened from, and the side of it (`split`).
    fn split(&self) -> Option<ToolSource> {
        self.source.as_ref().map(|source| ToolSource {
            source: source.id.clone(),
            direction: Some(self.direction),
        })
    }
}

fn tool_card(tool: PaneTool, pick: Pick) -> Card {
    Card {
        key: format!("tool:{}", tool.as_str()),
        label: tool_name(tool).to_owned(),
        icon: TabGlyph::Icon(tool_icon(tool)),
        pick,
    }
}

fn terminal_card(key: &str, pick: Pick) -> Card {
    Card {
        key: key.to_owned(),
        label: "Terminal".to_owned(),
        icon: TabGlyph::Icon("Terminal"),
        pick,
    }
}

/// The sessions a host's record lists, each of the shape every server's sessions have.
fn kept_sessions(record: &TmuxHostRecord) -> impl Iterator<Item = TmuxSession> + '_ {
    record
        .sessions
        .iter()
        .filter_map(|session| serde_json::from_value::<TmuxSession>(session.clone()).ok())
}

/// The page of a pane that is still to be filled (the lists of `NewPane`).
pub fn page(input: &PageInput<'_>) -> Page {
    let PageInput {
        tabs,
        place,
        query,
        ssh,
        profiles,
        records,
        statuses,
        ..
    } = *input;
    let preferred = input.preferred;
    let typed = js_trim(query).to_owned();
    let search = typed.to_lowercase();
    let matches = |words: &[&str]| words.join(" ").to_lowercase().contains(&search);
    let record_of = |key: &str| records.iter().find(|record| record.key == key);
    let beside = Beside::of(tabs, place);
    let own = &beside.own;
    let own_key = target_key(own);

    // What the pane's own host offers.
    let mut sections: Vec<CardSection> = Vec::new();
    match (&beside.pending, &beside.session) {
        (Some(pending), Some(session)) => {
            // A Rex or tmux session holds terminals only. Its host's tools are the host's own.
            sections.push(CardSection {
                title: format!("In {}", group_name(session)),
                icon: group_glyph(session, &ssh.hosts, profiles),
                cards: vec![terminal_card(
                    "session",
                    Pick::SplitSession {
                        tab: session.id.clone(),
                    },
                )],
            });
            let host = Arc::new(Destination {
                key: "own".into(),
                label: pending.title.clone(),
                profile: Some(own.clone()),
                ..Destination::default()
            });
            let no_files =
                session.sftp_available == Some(false) || session.system_open_ssh == Some(true);
            let mut cards = vec![terminal_card(
                "host",
                Pick::Open {
                    target: host,
                    choice: Choice::Session,
                    server: None,
                },
            )];
            cards.extend(
                tools_of(own, no_files)
                    .into_iter()
                    .map(|tool| tool_card(tool, Pick::OwnTool(tool))),
            );
            sections.push(CardSection {
                title: format!("On {}", pending.title),
                icon: group_glyph(pending, &ssh.hosts, profiles),
                cards,
            });
        }
        (Some(pending), None) => {
            let source = beside.source.as_ref();
            let tools = if source.is_some_and(|source| source.system_open_ssh == Some(true)) {
                Vec::new()
            } else {
                let no_files = source.is_some_and(|source| source.sftp_available == Some(false));
                tools_of(own, no_files)
                    .into_iter()
                    .filter(|tool| {
                        Some(*tool) != source.and_then(|source| source.tool)
                            || *tool == PaneTool::Files
                    })
                    .collect()
            };
            let mut cards = Vec::new();
            if can_reopen(own) {
                cards.push(Card {
                    key: "session".into(),
                    label: session_name(own.kind()).to_owned(),
                    icon: TabGlyph::Icon(session_kind_icon(own.kind())),
                    // Another terminal like the one it was added beside, or a plain one on the host.
                    pick: match source.filter(|source| source.tool.is_none()) {
                        Some(source) => Pick::SplitSession {
                            tab: source.id.clone(),
                        },
                        None => Pick::OwnSession,
                    },
                });
            }
            cards.extend(
                tools
                    .into_iter()
                    .map(|tool| tool_card(tool, Pick::OwnTool(tool))),
            );
            sections.push(CardSection {
                title: if matches!(own, SessionProfile::Local(_)) {
                    "On this computer".to_owned()
                } else {
                    format!("On {}", pending.title)
                },
                icon: group_glyph(pending, &ssh.hosts, profiles),
                cards,
            });
        }
        (None, _) => {
            let local = Arc::new(Destination {
                key: LOCAL_ENVIRONMENT_KEY.into(),
                label: "Local".into(),
                profile: Some(own.clone()),
                ..Destination::default()
            });
            let PaneSessionOptions {
                servers,
                default_server: first,
            } = servers_on_offer(pane_session_options(
                Some(own),
                record_of(LOCAL_ENVIRONMENT_KEY),
                statuses.get(LOCAL_ENVIRONMENT_KEY).copied(),
                preferred,
            ));
            let kept = |kind: SessionServer| Card {
                key: format!("session:{}", kind.as_str()),
                label: format!("{} session", server_name(kind)),
                icon: TabGlyph::Kept(kind),
                pick: Pick::Open {
                    target: local.clone(),
                    choice: Choice::Session,
                    server: Some(kind),
                },
            };
            let plain = terminal_card(
                "session",
                Pick::Open {
                    target: local.clone(),
                    choice: Choice::Session,
                    server: None,
                },
            );
            // What the "New terminals" setting starts comes first, where Enter opens it.
            let mut cards = match first {
                Some(first) => vec![kept(first), plain],
                None => vec![plain],
            };
            cards.extend(
                servers
                    .iter()
                    .copied()
                    .filter(|kind| Some(*kind) != first)
                    .map(kept),
            );
            cards.extend(tools_of(own, false).into_iter().map(|tool| {
                tool_card(
                    tool,
                    Pick::Open {
                        target: local.clone(),
                        choice: Choice::Tool(tool),
                        server: None,
                    },
                )
            }));
            sections.push(CardSection {
                title: "On this computer".into(),
                icon: Some(TabGlyph::Icon("ComputerOutlined")),
                cards,
            });
        }
    }
    for section in &mut sections {
        section.cards.retain(|card| matches(&[&card.label]));
    }
    sections.retain(|section| !section.cards.is_empty());

    // Sessions that are still running.
    let mut sessions: Vec<Row> = Vec::new();
    for record in records {
        if record.hidden == Some(true) {
            continue;
        }
        let host = record.host();
        let attached = tabs.tmux_tabs(&host);
        for kept in kept_sessions(record) {
            let server = kept.server();
            if !resumable(server) || !matches(&[&kept.label, &record.label, server.as_str()]) {
                continue;
            }
            let shown: Vec<&str> = attached
                .iter()
                .filter(|tab| tab.target.session.as_deref() == Some(kept.id.as_str()))
                .map(|tab| tab.id.as_str())
                .collect();
            // The session this pane was added to is the first section.
            if shown
                .iter()
                .any(|id| beside.members.iter().any(|member| member == id))
            {
                continue;
            }
            let count = kept.terminals().count();
            let key = serde_json::json!([record.key, server.as_str(), kept.id]).to_string();
            let hint = if shown.is_empty() {
                format!(
                    "{count} {}",
                    if count == 1 { "terminal" } else { "terminals" }
                )
            } else {
                "open".to_owned()
            };
            let label = kept.label.clone();
            let target = Arc::new(Destination {
                key: key.clone(),
                label: label.clone(),
                resume: Some(Resume {
                    host: host.clone(),
                    session: kept,
                }),
                ..Destination::default()
            });
            sessions.push(Row {
                key,
                label,
                icon: TabGlyph::Kept(server),
                tint: None,
                detail: Some(format!("{} · {}", server_name(server), record.label)),
                hint: Some(hint),
                actions: Vec::new(),
                pick: Pick::Open {
                    target,
                    choice: Choice::Session,
                    server: None,
                },
                launcher: None,
            });
        }
    }

    // Hosts: this computer, the saved ones, and the ones that are open without being saved.
    let mut targets: Vec<Destination> = Vec::new();
    if matches(&["Local terminal", "this computer"]) {
        targets.push(Destination {
            key: LOCAL_ENVIRONMENT_KEY.into(),
            label: "Local terminal".into(),
            detail: Some("this computer".into()),
            profile: Some(crate::model::local_profile()),
            ..Destination::default()
        });
    }
    // The WSL distributions of this computer are hosts of their own.
    for wsl in input.wsl {
        let name = js_trim(&wsl.launcher.name);
        let label = if name.is_empty() { &wsl.label } else { name };
        if !matches(&[label, &wsl.label, "wsl"]) {
            continue;
        }
        targets.push(Destination {
            key: wsl.key.clone(),
            label: label.to_owned(),
            protocol: Some("WSL"),
            launcher: Some(wsl.launcher.clone()),
            profile: Some(SessionProfile::Local(LocalProfile {
                shell: Some("wsl.exe".into()),
                args: Some(vec!["-d".into(), wsl.distribution.clone()]),
                ..LocalProfile::default()
            })),
            ..Destination::default()
        });
    }
    // Avoid listing every saved host in the transient empty pane that a restored workspace
    // replaces. Explicit searches and new panes need them immediately.
    let list_hosts =
        input.workspace_ready || !tabs.tabs.is_empty() || !query.is_empty() || input.cursor > 0;
    let folders = if list_hosts {
        group_managed_hosts(&ssh.hosts, profiles, &ssh.files, Some(&ssh.path), query)
    } else {
        Vec::new()
    };
    for folder in folders {
        for host in folder.hosts {
            let profile = match environment_host_for_managed(&host).and_then(|ssh| ssh.profile) {
                Some(ssh) => Some(SessionProfile::Ssh(ssh)),
                // A page is a pane only where a tab can show it (`webTabsAvailable`);
                // elsewhere its row opens it in a browser, and it is no pane.
                None if host.kind() != ProfileKind::Web || web_tabs_available() => {
                    session_set_entry(&host).map(|entry| entry.profile)
                }
                None => None,
            };
            targets.push(Destination {
                key: managed_host_key(&host),
                label: managed_host_display_name(&host).to_owned(),
                detail: (folder.kind == GroupKind::Custom).then(|| folder.label.clone()),
                protocol: Some(host_kind_label(host.kind())),
                profile,
                host: Some(host),
                ..Destination::default()
            });
        }
    }
    let mut known: HashSet<String> = targets
        .iter()
        .filter_map(|target| target.profile.as_ref().map(target_key))
        .collect();
    for tab in &tabs.tabs {
        let Some(profile) = tab
            .profile
            .as_ref()
            .filter(|profile| !matches!(profile, SessionProfile::Local(_)))
        else {
            continue;
        };
        let profile = host_profile(profile);
        let key = target_key(&profile);
        let label = target_name(tab);
        let protocol = connection_protocol(Some(&profile)).unwrap_or("SSH");
        if known.contains(&key) || !matches(&[&label, protocol]) {
            continue;
        }
        known.insert(key.clone());
        targets.push(Destination {
            key,
            label,
            protocol: Some(protocol),
            profile: Some(profile),
            system_open_ssh: tab.system_open_ssh,
            ..Destination::default()
        });
    }
    if !search.is_empty()
        && is_quick_connect_target(query)
        && !targets.iter().any(|target| target.label == typed)
    {
        targets.push(Destination {
            key: QUICK_KEY.into(),
            label: typed.clone(),
            detail: Some("connect as typed".into()),
            profile: Some(crate::model::ssh_profile(typed.clone())),
            ..Destination::default()
        });
    }
    // What is already open leads the list: it is what a pane beside this one most often shows.
    let mut open_hosts: Vec<Row> = Vec::new();
    let mut other_hosts: Vec<Row> = Vec::new();
    let open_tab_for = open_pane_targets(&tabs.tabs, &tabs.tab_views, tabs.groups.is_some());
    for target in targets {
        let target = Arc::new(target);
        let profile = target.profile.as_ref();
        let host = target.host.as_ref();
        let launcher = target.launcher.is_some();
        // The pane's own host is the cards above. A distribution is none of this computer's cards.
        if !launcher && profile.is_some_and(|profile| target_key(profile) == own_key) {
            continue;
        }
        let open_id = profile
            .filter(|_| !launcher)
            .and_then(|profile| open_tab_for.of(profile))
            .map(str::to_owned);
        // An open tab and a typed address have different row keys from their host's
        // discovery record.
        let remote = match (host, profile) {
            (None, Some(profile @ SessionProfile::Ssh(_))) => {
                environment_host_for_profile(profile, &ssh.hosts, profiles)
            }
            _ => None,
        };
        let key = remote
            .as_ref()
            .map_or(target.key.as_str(), |remote| remote.key.as_str());
        let record = record_of(key);
        let metadata = host.and_then(|host| host.metadata());
        let system_ssh = metadata
            .and_then(|metadata| metadata.system_open_ssh)
            .or(target.system_open_ssh)
            .or(remote.as_ref().and_then(|remote| remote.system_open_ssh))
            .or(record.and_then(|record| record.system_open_ssh))
            == Some(true);
        let console = metadata.and_then(|metadata| metadata.console_compatibility) == Some(true);
        let PaneSessionOptions {
            servers,
            default_server,
        } = servers_on_offer(pane_session_options(
            if system_ssh || console { None } else { profile },
            record,
            statuses.get(key).copied(),
            preferred,
        ));
        let is_ssh = matches!(profile, Some(SessionProfile::Ssh(_)));
        let no_files = host.is_some_and(|host| is_ssh && !managed_host_supports_sftp(host));
        let icon = match (host, profile) {
            (Some(host), _) => TabGlyph::Host {
                chosen: metadata
                    .and_then(|metadata| metadata.icon.clone())
                    .filter(|icon| !icon.is_empty()),
                kind: host_kind_icon_name(host.kind()),
            },
            (None, Some(profile)) if !matches!(profile, SessionProfile::Local(_)) => {
                TabGlyph::Icon(host_kind_icon_name(profile.kind()))
            }
            _ => TabGlyph::Icon("Terminal"),
        };
        let open = |choice: Choice, server: Option<SessionServer>| Pick::Open {
            target: target.clone(),
            choice,
            server,
        };
        let mut actions: Vec<RowAction> = Vec::new();
        if matches!(
            profile,
            Some(SessionProfile::Local(_) | SessionProfile::Ssh(_))
        ) && !system_ssh
        {
            // Keep a plain terminal available when the row switches to an open tab or starts
            // a kept session.
            if open_id.is_some() || default_server.is_some() {
                actions.push(RowAction {
                    label: "New terminal".into(),
                    icon: TabGlyph::Icon("Terminal"),
                    always_visible: false,
                    pick: open(Choice::Session, None),
                });
            }
            for tool in [PaneTool::Files, PaneTool::Ports] {
                let left_out = if tool == PaneTool::Files {
                    no_files
                } else {
                    !is_ssh
                };
                if launcher || left_out {
                    continue;
                }
                actions.push(RowAction {
                    label: tool_name(tool).to_owned(),
                    icon: TabGlyph::Icon(tool_icon(tool)),
                    always_visible: false,
                    pick: open(Choice::Tool(tool), None),
                });
            }
            for kind in servers {
                actions.push(RowAction {
                    label: format!("New {} session", server_name(kind)),
                    icon: TabGlyph::Kept(kind),
                    always_visible: record.is_some(),
                    pick: open(Choice::Session, Some(kind)),
                });
            }
        }
        let row = Row {
            key: target.key.clone(),
            label: target.label.clone(),
            icon,
            tint: metadata
                .and_then(|metadata| metadata.color.clone())
                .filter(|color| !color.is_empty()),
            detail: target.detail.clone(),
            hint: match (&open_id, target.protocol) {
                (Some(_), _) => Some("open".to_owned()),
                (None, Some(protocol)) if protocol != "SSH" => Some(protocol.to_owned()),
                _ => None,
            },
            actions,
            pick: match &open_id {
                Some(open_id) => Pick::Show {
                    tab: open_id.clone(),
                },
                None => open(Choice::Session, default_server),
            },
            launcher: target.launcher.clone(),
        };
        if open_id.is_some() {
            open_hosts.push(row);
        } else {
            other_hosts.push(row);
        }
    }
    open_hosts.extend(other_hosts);

    Page {
        sections,
        sessions,
        hosts: open_hosts,
        typed,
    }
}

/// What the window has left to do after a pick, which the tab store cannot do by itself.
#[derive(Clone, Debug, PartialEq)]
pub enum Rest {
    /// Nothing: the tabs are as the pick left them.
    Done,
    /// The host editor, for a new host (`onAddHost`).
    AddHost,
    /// Connect a saved host the way the window does (`connectManagedHost`), which opens a
    /// web page in a window of its own.
    Connect {
        host: ManagedHost,
        replace: Option<String>,
    },
    /// Another terminal of a session a server keeps: the server is asked for it first
    /// (`rexSiblingProfile`), and what it made goes to
    /// [`split_session`](super::pane_actions::split_session) as the tab's sibling.
    Sibling {
        tab: String,
        direction: PaneDirection,
        replace: Option<String>,
    },
}

/// Bring what is already open into view, where this pane is (`show`).
fn show(tabs: &mut TabsState, place: &Place, open_id: &str) {
    if let Some(replace) = place.replace_id() {
        if tabs.groups.is_some() {
            tabs.show_in_place(open_id, replace);
        }
        tabs.close(replace);
    }
    tabs.activate(open_id);
}

/// Start or resume something on another host, or on this computer from a tab of its own
/// (`open`).
#[allow(clippy::too_many_arguments)]
fn open(
    tabs: &mut TabsState,
    guard: &mut LaunchGuard,
    prefs: &PrefsState,
    place: &Place,
    split: Option<&ToolSource>,
    target: &Destination,
    choice: Choice,
    server: Option<SessionServer>,
    now: Instant,
) -> Rest {
    let replace = place.replace_id();
    let color = target
        .host
        .as_ref()
        .and_then(|host| host.metadata())
        .and_then(|metadata| metadata.color.clone());
    if let Some(resume) = &target.resume {
        plan::open_session(tabs, &resume.host, &resume.session);
        let opened = tabs.active_id.clone();
        if let (Some(pending), Some(opened)) = (place.pending.as_deref(), opened.as_deref())
            && opened != pending
        {
            tabs.fill_pane(opened, pending, None, false);
        }
        if let Some(replace) = replace
            && opened.as_deref() != Some(replace)
        {
            tabs.close(replace);
        }
        return Rest::Done;
    }
    if let (Choice::Tool(tool), Some(profile)) = (choice, &target.profile) {
        open_tool(tabs, profile, tool, &target.label, color, split, replace);
        return Rest::Done;
    }
    if let (Some(server), Some(profile)) = (server, &target.profile) {
        let kept = match profile {
            SessionProfile::Local(local) => Some(SessionProfile::Local(LocalProfile {
                environment: Some(new_kept_session(server)),
                ..local.clone()
            })),
            SessionProfile::Ssh(ssh) => {
                let mut ssh = ssh.clone();
                ssh.environment = Some(new_kept_session(server));
                Some(SessionProfile::Ssh(ssh))
            }
            _ => None,
        };
        if let Some(profile) = kept {
            let entry = SessionSetEntry {
                profile,
                title: target.label.clone(),
                color,
            };
            tabs.open_pane(entry, None, None, replace);
            return Rest::Done;
        }
    }
    if let Some(host) = &target.host {
        return Rest::Connect {
            host: host.clone(),
            replace: replace.map(str::to_owned),
        };
    }
    if let Some(launcher) = &target.launcher {
        open_local_shell_profile(tabs, guard, launcher, replace, now);
        return Rest::Done;
    }
    match &target.profile {
        Some(SessionProfile::Local(_)) => {
            open_default_local_terminal(tabs, guard, prefs, replace, now);
        }
        Some(SessionProfile::Ssh(ssh)) if target.key == QUICK_KEY => {
            connect_target(tabs, guard, &ssh.target, &target.label, replace, now);
        }
        Some(profile) => {
            let entry = SessionSetEntry {
                profile: profile.clone(),
                title: target.label.clone(),
                color: None,
            };
            tabs.open_pane(entry, None, None, replace);
        }
        None => {}
    }
    Rest::Done
}

/// Do what an entry of the page stands for, in the pane at `place`.
pub fn pick(
    tabs: &mut TabsState,
    guard: &mut LaunchGuard,
    prefs: &PrefsState,
    place: &Place,
    pick: &Pick,
    now: Instant,
) -> Rest {
    let beside = Beside::of(tabs, place);
    match pick {
        Pick::AddHost => return Rest::AddHost,
        Pick::Show { tab } => show(tabs, place, tab),
        Pick::SplitSession { tab } => {
            let Some(pending) = &beside.pending else {
                return Rest::Done;
            };
            if tabs.tab(tab).is_some_and(is_kept_tab) {
                return Rest::Sibling {
                    tab: tab.clone(),
                    direction: beside.direction,
                    replace: Some(pending.id.clone()),
                };
            }
            split_session(tabs, tab, None, beside.direction, Some(&pending.id));
        }
        Pick::OwnSession => {
            if let Some(pending) = &beside.pending {
                let entry = SessionSetEntry {
                    profile: beside.own.clone(),
                    title: pending.title.clone(),
                    color: pending.color.clone(),
                };
                tabs.open_pane(entry, None, None, Some(&pending.id));
            }
        }
        Pick::OwnTool(tool) => {
            if let Some(pending) = &beside.pending {
                open_tool(
                    tabs,
                    &beside.own,
                    *tool,
                    &pending.title,
                    pending.color.clone(),
                    beside.split().as_ref(),
                    Some(&pending.id),
                );
            }
        }
        Pick::Open {
            target,
            choice,
            server,
        } => {
            return open(
                tabs,
                guard,
                prefs,
                place,
                beside.split().as_ref(),
                target,
                *choice,
                *server,
                now,
            );
        }
    }
    Rest::Done
}

/// Escape with nothing typed gives the pane back (`giveBack`): a pane that was added goes,
/// and so does a "New tab" that is not the window's last tab. Whether anything closed.
pub fn give_back(tabs: &mut TabsState, place: &Place) -> bool {
    let closing = match (&place.pending, &place.replace) {
        (Some(pending), _) => pending,
        (None, Some(replace)) if tabs.tabs.len() > 1 => replace,
        _ => return false,
    };
    tabs.close(closing);
    true
}

#[cfg(test)]
mod tests;
