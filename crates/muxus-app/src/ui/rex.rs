//! The window's Rex and tmux sessions: the hub that reads the servers and remembers their
//! hosts ([`RexHub`]), and what joins it to the window: the tabs it opens and follows, the
//! questions it puts to the person, the sidebar's and the panel's asks, the terminals of the
//! tabs a server keeps, and the lists that show what it holds (`rex-sessions.ts`,
//! `rex-tabs.ts` and `environments.ts` as `main.tsx`, `DialogHost.tsx` and the sidebar
//! use them).
//!
//! Each window's hub lives in a global keyed by the window's shell, as its Workloads hub
//! does, so the shell's own state stays as it was.

use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::time::Instant;

use muxus_app::features::environments::hub::{KeptLogins, ReleasedDial};
use muxus_app::features::environments::model::{
    EnvironmentHost, LOCAL_ENVIRONMENT_KEY, environment_host_for_managed,
};
use muxus_app::features::forwarding::start::DialPrompt;
use muxus_app::features::host_editor::view::rex::{
    RexAdded, RexHostChoice, RexHosts as EditorRexHosts, rex_form_offered, set_rex_hosts,
};
use muxus_app::features::launcher::sessions::{
    open_default_local_terminal, open_local_shell_profile_as,
};
use muxus_app::features::rex::RexPrefs;
use muxus_app::features::rex::actions::{Asked, RexAnswer, RexAsk, close_kept_tab};
use muxus_app::features::rex::dialogs::{RexDialog, RexDialogEvent};
use muxus_app::features::rex::hosts::{
    KeptFound, PlaceEdge, RexHosts, RexLink, RexLinkReason, RexLinkState, record_listed,
    rex_record_host,
};
use muxus_app::features::rex::hub::{
    DialError, DialRequest, Dialed, Later, Outcome, RexApi, RexHub, RexHubEvent, ToastKind,
};
use muxus_app::features::rex::open::{LinkForward, RexOpenContext, RexOpenQuestion};
use muxus_app::features::rex::save_host::{SavingHost, SavingStep};
use muxus_app::features::rex::section::RexRequest;
use muxus_app::features::rex::sessions::{
    KeptAction, KeptReading, RexHostAdded, can_end_tab_terminal, typed_rex_host,
};
use muxus_app::features::rex::tabs::{
    NewTerminals, connect_in_rex, is_rex_tab, rex_tab_attached, shows_rex_terminal,
};
use muxus_app::features::settings::section::{SettingsSection, SettingsTarget};
use muxus_app::features::sftp::editor::registry::confirm_discard_remote_editors;
use muxus_app::hosts::ManagedHost;
use muxus_app::hosts::sidebar_sessions::{
    HostSessionRow, KeptLink, KeptLinkReason, KeptLinkState, SessionNode,
};
use muxus_app::model::SessionProfile;
use muxus_app::session::link::LinkInput;
use muxus_app::state::pane_actions::{member_name, split_session, split_session_to_tab_view};
use muxus_app::state::session_actions::{
    OpenOptions, connect_managed_host_as, connect_target_as, open_like, open_local_terminal,
    split_active_pane, split_beside, split_copies_session, split_tab_view,
};
use muxus_app::state::tab_state::Edge;
use muxus_app::state::tab_titles::tab_title;
use muxus_app::state::tabs::{TabStatus, TerminalTab};
use muxus_app::state::workspace_layout::{PaneDirection, find_pane};
use muxus_core::protocol::{
    KeptAttachment, TerminalClientMessage, TerminalColors, TerminalPaletteColor,
};
use muxus_core::rex::{KeptActionResponse, RexSession, RexTerminalInfo};
use muxus_session::environments::EnvironmentSource;
use muxus_session::{ApiResult, Backend};
use muxus_store::prefs::state::{KeptTabCloseAction, LocalShellProfileConfig, NewTerminalKind};
use muxus_term::palette::TerminalTheme;
use muxus_term::terminal_colors::theme_colors;
use muxus_ui::gpui_kit::{
    App, AppContext, Context, Entity, EntityId, Global, Subscription, Task, Window,
};
use muxus_ui::theme::Status;

use crate::ui::prompts::{PromptReply, SessionPrompt};
use crate::ui::shell::AppShell;
use crate::ui::sidebar_menus::{KeptAsk, KeptRowAsk, NewOn};
use crate::ui::sidebar_shells::running_distributions;

/// The dialog a question of the hub is shown in.
const QUESTION: &str = "rex-question";

/// A question waiting for its answer.
enum Question {
    /// One of the hub's own (`rex-sessions.ts`'s confirmations and name prompts).
    Rex(Box<RexAsk>),
    /// Whether a link a program in a kept terminal asked for is opened.
    Link {
        tab_id: String,
        question: RexOpenQuestion,
    },
}

/// What the hub was last told of the window.
#[derive(Clone, PartialEq, Default)]
struct Told {
    prefs: Option<RexPrefs>,
    keepalive: f64,
    visible: bool,
    active: bool,
    /// The WSL distributions that run (`wslRunning`).
    wsl: Vec<String>,
}

/// One window's hub.
struct Slot {
    hub: Entity<RexHub>,
    told: Told,
    /// The hosts the lists on screen show, by key, as the hub was last told to watch them.
    watched: Option<Vec<String>>,
    /// The connections of the Workloads panel the hub was last told of.
    dialed: HashMap<String, String>,
    /// The questions to show, in the order they were asked, and the one on screen.
    waiting: VecDeque<Question>,
    asking: Option<Question>,
    /// The colors the server of each attached kept tab was last told.
    colors: HashMap<String, TerminalColors>,
    /// The host that was only typed and is being saved from the editor (`useSaveRexHost`).
    saving: Option<SavingHost>,
    _subscriptions: Vec<Subscription>,
    _follow: Task<()>,
}

#[derive(Default)]
struct WindowRex(HashMap<EntityId, Slot>);

impl Global for WindowRex {}

fn slot(cx: &App, id: EntityId) -> Option<&Slot> {
    cx.try_global::<WindowRex>()
        .and_then(|windows| windows.0.get(&id))
}

fn slot_mut(cx: &mut App, id: EntityId) -> Option<&mut Slot> {
    if !cx.has_global::<WindowRex>() {
        return None;
    }
    cx.global_mut::<WindowRex>().0.get_mut(&id)
}

/// The backend as one window's hub asks it. It says when what is remembered of the hosts was
/// written, so every other window reads it again: the client state tells nobody of a change
/// (`followRexHostsFromOtherWindows`).
struct WindowApi {
    backend: Backend,
    wrote: async_channel::Sender<()>,
}

impl RexApi for WindowApi {
    fn sessions(&self, source: EnvironmentSource, fresh: bool) -> Later<ApiResult<KeptReading>> {
        #[cfg(test)]
        if let Some(reading) = stand_in::read(&source) {
            return Box::pin(async move { reading });
        }
        RexApi::sessions(&self.backend, source, fresh)
    }

    fn act(
        &self,
        source: EnvironmentSource,
        action: KeptAction,
    ) -> Later<ApiResult<KeptActionResponse>> {
        #[cfg(test)]
        if let Some(answer) = stand_in::act(&source, &action) {
            return Box::pin(async move { answer });
        }
        RexApi::act(&self.backend, source, action)
    }

    fn dial(&self, request: DialRequest) -> Later<Result<Dialed, DialError>> {
        RexApi::dial(&self.backend, request)
    }

    fn forward(&self, conn_id: String, target: LinkForward) -> Later<Result<u16, String>> {
        RexApi::forward(&self.backend, conn_id, target)
    }

    fn stored_hosts(&self) -> Later<ApiResult<Option<String>>> {
        RexApi::stored_hosts(&self.backend)
    }

    fn store_hosts(&self, stored: String) -> Later<ApiResult<()>> {
        let written = RexApi::store_hosts(&self.backend, stored);
        let wrote = self.wrote.clone();
        Box::pin(async move {
            let result = written.await;
            let _ = wrote.try_send(());
            result
        })
    }
}

/// What opens with the terminal a server made beside a tab's own.
pub(crate) enum SiblingUse {
    /// A pane on that side of the tab, or in the place of the pane `replace` that asked.
    Beside {
        direction: PaneDirection,
        replace: Option<String>,
    },
    /// A new tab view on the right of the tab's own.
    TabView,
    /// The pane that was split off for it, if it is still there.
    InPane(String),
}

/// How new terminals open in a window: as sessions of a server where the preference says so
/// and that server was found on the host (`newTerminalsServer`).
pub(crate) struct NewTerminalRule {
    hosts: RexHosts,
    wanted: NewTerminalKind,
}

impl NewTerminalRule {
    fn rule(&self) -> NewTerminals<'_> {
        NewTerminals::new(&self.hosts, self.wanted)
    }

    /// What a launcher opens for the profile of an ordinary tab, to a saved host of this id
    /// or to an SSH destination.
    pub(crate) fn profile(&self, profile: SessionProfile, saved: Option<&str>) -> SessionProfile {
        match (saved, &profile) {
            (Some(id), _) => self.rule().saved_host_profile(id, profile),
            (None, SessionProfile::Ssh(ssh)) if ssh.environment.is_none() => {
                self.rule().target_profile(&ssh.target)
            }
            // A shell that stands for a WSL distribution.
            (None, SessionProfile::Local(shell)) => {
                let kept = self.rule().wsl_shell_profile(shell);
                kept.unwrap_or(profile)
            }
            _ => profile,
        }
    }
}

/// A theme as its colors are told to a server that answers for the terminal
/// (`{ op: 'colors', ...themeColors(theme) }`).
fn terminal_colors(theme: &TerminalTheme) -> TerminalColors {
    let colors = theme_colors(theme, &[]);
    TerminalColors {
        foreground: colors.foreground,
        background: colors.background,
        cursor: colors.cursor,
        palette: Some(
            colors
                .palette
                .into_iter()
                .map(|entry| TerminalPaletteColor {
                    index: u16::from(entry.index),
                    color: entry.color,
                })
                .collect(),
        ),
    }
}

/// Whether the window makes a connect by itself, so that it asks the person nothing: a tab
/// restored at startup, or an automatic reconnect (`unattended` of `terminal-session.ts`).
pub(crate) fn connects_unattended(tab: &TerminalTab) -> bool {
    if tab.reconnect_request == 0 {
        tab.restored
    } else {
        tab.reconnect_unattended
    }
}

/// What the "Rex / tmux" form of the "Add host" editor asks (`RexHostEditorContent.tsx`),
/// answered by the hub of the window in front: the editor is that window's.
struct EditorHosts;

fn front_shell(cx: &App) -> Option<Entity<AppShell>> {
    let shells = crate::ui::features::shells(cx);
    shells
        .iter()
        .find(|shell| shell.read(cx).window_active)
        .or(shells.first())
        .cloned()
}

fn not_added() -> RexAdded {
    RexAdded {
        added: false,
        problem: None,
    }
}

impl EditorRexHosts for EditorHosts {
    fn choices(&self, cx: &App) -> Vec<RexHostChoice> {
        let Some(shell) = front_shell(cx) else {
            return Vec::new();
        };
        let listed = slot(cx, shell.entity_id()).map(|slot| slot.hub.read(cx).hosts());
        let local = EnvironmentHost::local();
        let mut choices = vec![RexHostChoice {
            key: local.key,
            label: local.label,
            detail: Some("What Rex or tmux keeps running on this machine".into()),
        }];
        for entry in shell.read(cx).sidebar.read(cx).all_hosts() {
            // A host that goes through the system's ssh gives Muxus no way to the Rex
            // socket, or to a tmux client.
            let Some(host) = environment_host_for_managed(&entry)
                .filter(|host| host.system_open_ssh != Some(true))
            else {
                continue;
            };
            let detail = host
                .profile
                .as_ref()
                .map(|profile| profile.target.clone())
                .filter(|target| *target != host.label);
            choices.push(RexHostChoice {
                key: host.key,
                label: host.label,
                detail,
            });
        }
        // Hosts whose sessions are in the sidebar already have nothing to add.
        choices
            .retain(|choice| !record_listed(listed.and_then(|hosts| hosts.hosts.get(&choice.key))));
        choices
    }

    fn typed(&self, text: &str, _: &App) -> Option<RexHostChoice> {
        typed_rex_host(text).map(|host| RexHostChoice {
            key: host.key,
            label: host.label,
            detail: None,
        })
    }

    fn add(&self, host: &RexHostChoice, cx: &mut App) -> Task<RexAdded> {
        let Some(shell) = front_shell(cx) else {
            return Task::ready(not_added());
        };
        let added = shell.update(cx, |shell, cx| {
            // A host of the sidebar, or the destination that was typed.
            let host = shell
                .rex_host(&host.key, cx)
                .or_else(|| typed_rex_host(&host.label))?;
            let hub = shell.rex_hub(cx)?;
            Some(hub.update(cx, |hub, cx| hub.add_rex_host(&host, cx)))
        });
        cx.spawn(async move |_| {
            let Some(added) = added else {
                return not_added();
            };
            match added.wait().await {
                Some(RexHostAdded::Added) => RexAdded {
                    added: true,
                    problem: None,
                },
                Some(RexHostAdded::NotAdded { problem }) => RexAdded {
                    added: false,
                    problem,
                },
                None => not_added(),
            }
        })
    }

    fn cancel(&self, key: &str, cx: &mut App) {
        let hub = front_shell(cx).and_then(|shell| Some(slot(cx, shell.entity_id())?.hub.clone()));
        if let Some(hub) = hub {
            hub.update(cx, |hub, _| hub.cancel_rex_connect(key));
        }
    }
}

fn kept_link(link: &RexLink) -> KeptLink {
    KeptLink {
        state: match link.state {
            RexLinkState::Live => KeptLinkState::Live,
            RexLinkState::Connecting => KeptLinkState::Connecting,
            RexLinkState::Offline => KeptLinkState::Offline,
        },
        reason: link.reason.map(|reason| match reason {
            RexLinkReason::Login => KeptLinkReason::Login,
            RexLinkReason::Unreachable => KeptLinkReason::Unreachable,
        }),
        problem: link.problem.clone(),
    }
}

impl AppShell {
    /// This window's hub, created on first use (`None` without the backend).
    pub fn rex_hub(&mut self, cx: &mut Context<Self>) -> Option<Entity<RexHub>> {
        let id = cx.entity_id();
        if let Some(slot) = slot(cx, id) {
            return Some(slot.hub.clone());
        }
        let backend = self.data.backend()?;
        // The "Add host" editor offers "Rex / tmux" from here on.
        if !rex_form_offered(cx) {
            set_rex_hosts(Rc::new(EditorHosts), cx);
        }
        let (wrote, written) = async_channel::unbounded();
        let api: Rc<dyn RexApi> = Rc::new(WindowApi { backend, wrote });
        let hub = cx.new(|cx| {
            let mut hub = RexHub::new(api, cx);
            // The window shows a login's questions in its own dialogs.
            hub.set_can_ask(true);
            hub
        });
        let subscriptions = vec![
            cx.observe(&hub, |this, _, cx| this.rex_hosts_changed(cx)),
            cx.subscribe(&hub, |this, _, event: &RexHubEvent, cx| {
                this.on_rex_event(event, cx)
            }),
        ];
        // Another window reads what this one wrote, once it is written.
        let follow = cx.spawn(async move |_, cx| {
            while written.recv().await.is_ok() {
                cx.update(|cx| {
                    let others: Vec<Entity<RexHub>> = cx
                        .try_global::<WindowRex>()
                        .map(|windows| {
                            windows
                                .0
                                .iter()
                                .filter(|(window, _)| **window != id)
                                .map(|(_, slot)| slot.hub.clone())
                                .collect()
                        })
                        .unwrap_or_default();
                    for other in others {
                        other.update(cx, |hub, cx| hub.reload(cx));
                    }
                });
            }
        });
        cx.on_release(move |_, cx| {
            if slot(cx, id).is_some() {
                cx.global_mut::<WindowRex>().0.remove(&id);
            }
        })
        .detach();
        cx.default_global::<WindowRex>().0.insert(
            id,
            Slot {
                hub: hub.clone(),
                told: Told::default(),
                watched: None,
                dialed: HashMap::new(),
                waiting: VecDeque::new(),
                asking: None,
                colors: HashMap::new(),
                saving: None,
                _subscriptions: subscriptions,
                _follow: follow,
            },
        );
        Some(hub)
    }

    /// The hub of a window that has one already.
    fn rex_hub_now(&self, cx: &Context<Self>) -> Option<Entity<RexHub>> {
        slot(cx, cx.entity_id()).map(|slot| slot.hub.clone())
    }

    /// The hosts whose sessions were taken out of the sidebar, by key.
    pub(crate) fn rex_hidden_hosts(&self, cx: &Context<Self>) -> Vec<String> {
        let Some(hub) = self.rex_hub_now(cx) else {
            return Vec::new();
        };
        hub.read(cx)
            .hosts()
            .hosts
            .values()
            .filter(|record| record.hidden == Some(true))
            .map(|record| record.key.clone())
            .collect()
    }

    /// Before each frame: the hub hears of the preferences, of the window coming back and of
    /// its tabs, and the next question is shown. Cheap when nothing changed.
    pub fn sync_rex(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(hub) = self.rex_hub(cx) else {
            return;
        };
        let id = cx.entity_id();
        let told = Told {
            prefs: Some(RexPrefs::from(&self.prefs)),
            keepalive: self.prefs.ssh_keepalive_interval_seconds,
            visible: self.window_visible,
            active: self.window_active,
            wsl: running_distributions(self.sidebar.read(cx).wsl_listing()),
        };
        let before = slot(cx, id)
            .map(|slot| slot.told.clone())
            .unwrap_or_default();
        if before != told {
            hub.update(cx, |hub, cx| {
                if before.prefs != told.prefs
                    && let Some(prefs) = told.prefs.clone()
                {
                    hub.set_prefs(prefs, cx);
                }
                hub.set_keepalive(told.keepalive);
                if before.wsl != told.wsl {
                    hub.set_wsl_running(told.wsl.iter().cloned(), cx);
                }
                if before.visible != told.visible {
                    hub.set_visible(told.visible, cx);
                }
                // Back at the window, perhaps on another network: hosts that were out of
                // reach are worth another try.
                if told.active && !before.active && before.prefs.is_some() {
                    hub.came_back(cx);
                }
            });
            if let Some(slot) = slot_mut(cx, id) {
                slot.told = told;
            }
        }
        self.sync_rex_tabs(cx);
        self.sync_rex_logins(&hub, cx);
        self.sync_saving_host(&hub, cx);
        self.show_rex_question(window, cx);
    }

    /// "Save as host" of a host with kept sessions that was only typed: the editor opens
    /// filled in with it, and the host that then appears among the saved ones takes over
    /// what was read of the typed one (`useSaveRexHost`).
    pub(crate) fn save_kept_host(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self
            .rex_host(key, cx)
            .and_then(|host| host.profile)
            .map(|ssh| ssh.target)
        else {
            return;
        };
        let known: Vec<String> = self
            .sidebar
            .read(cx)
            .all_hosts()
            .iter()
            .map(ManagedHost::key)
            .collect();
        let id = cx.entity_id();
        if let Some(slot) = slot_mut(cx, id) {
            slot.saving = Some(SavingHost::new(key, known));
        }
        self.add_host(Some(target), window, cx);
    }

    /// Before each frame while a typed host is being saved: the one host that appeared
    /// among the saved ones takes over its record, and the connection kept to the typed
    /// one is let go.
    fn sync_saving_host(&mut self, hub: &Entity<RexHub>, cx: &mut Context<Self>) {
        let id = cx.entity_id();
        let Some(mut saving) = slot(cx, id).and_then(|slot| slot.saving.clone()) else {
            return;
        };
        let hosts = self.sidebar.read(cx).all_hosts();
        let keys: Vec<String> = hosts.iter().map(ManagedHost::key).collect();
        let editor_open = self
            .overlays
            .iter()
            .any(|overlay| overlay.key == "host-editor");
        let step = saving.step(
            keys.iter().map(String::as_str),
            editor_open,
            crate::ui::sidebar::now_ms(),
        );
        let from = saving.from.clone();
        if let Some(slot) = slot_mut(cx, id) {
            slot.saving = (step == SavingStep::Waiting).then_some(saving);
        }
        let SavingStep::Adopt(key) = step else {
            return;
        };
        let saved = hosts
            .iter()
            .find(|host| host.key() == key)
            .and_then(environment_host_for_managed);
        if let Some(saved) = saved {
            hub.update(cx, |hub, cx| {
                hub.adopt_host(&from, &saved, cx);
                hub.stop_keeping_rex(&from, cx);
            });
        }
    }

    /// "Show in Workloads" of a host with kept sessions that is no host of the sidebar
    /// (`showHostEnvironments`).
    pub(crate) fn show_kept_host(&mut self, key: &str, cx: &mut Context<Self>) {
        let (Some(panel), Some(host)) = (self.environments_hub(cx), self.rex_host(key, cx)) else {
            return;
        };
        panel.update(cx, |panel, cx| panel.show_host(host, cx));
    }

    /// The tabs changed: the hub follows them.
    pub fn sync_rex_tabs(&mut self, cx: &mut Context<Self>) {
        if let Some(hub) = self.rex_hub_now(cx) {
            let tabs = &self.tabs;
            hub.update(cx, |hub, cx| hub.sync_tabs(tabs, cx));
        }
    }

    /// The Workloads panel and the hub read over each other's logins instead of making
    /// their own (`environmentSource` looks at `dials` and at `kept`).
    fn sync_rex_logins(&mut self, hub: &Entity<RexHub>, cx: &mut Context<Self>) {
        let Some(panel) = self.environments_hub(cx) else {
            return;
        };
        let id = cx.entity_id();
        let dialed = panel.read(cx).dialed();
        if slot(cx, id).is_some_and(|slot| slot.dialed != dialed) {
            hub.update(cx, |hub, _| hub.set_panel_connections(dialed.clone()));
            if let Some(slot) = slot_mut(cx, id) {
                slot.dialed = dialed;
            }
        }
        let kept = {
            let hub = hub.read(cx);
            KeptLogins {
                connections: hub.kept_connections(),
                current: hub
                    .hosts()
                    .hosts
                    .keys()
                    .filter(|key| hub.keeps_rex_current(key))
                    .cloned()
                    .collect::<HashSet<String>>(),
            }
        };
        // The menus of the hosts offer to let go of a connection that is kept.
        let connected: HashSet<String> = kept.connections.keys().cloned().collect();
        self.sidebar.update(cx, |sidebar, cx| {
            sidebar.set_kept_connections(connected, cx)
        });
        panel.update(cx, |panel, cx| panel.set_kept_logins(kept, cx));
    }

    /// What the hub holds changed: the lists that show it follow.
    fn rex_hosts_changed(&mut self, cx: &mut Context<Self>) {
        let Some(hub) = self.rex_hub_now(cx) else {
            return;
        };
        let (item, links) = {
            let hosts = hub.read(cx).hosts();
            let links: HashMap<String, KeptLink> = hosts
                .links
                .iter()
                .map(|(key, link)| (key.clone(), kept_link(link)))
                .collect();
            (hosts.stored(), links)
        };
        self.set_kept_hosts(&item, links, cx);
        let hidden = self.rex_hidden_hosts(cx);
        self.set_environments_kept_hidden(hidden, cx);
        cx.notify();
    }

    /// The host a key of the lists stands for: the sidebar's host of that key, or else the
    /// one that was remembered (`listRexHosts`).
    pub(crate) fn rex_host(&self, key: &str, cx: &Context<Self>) -> Option<EnvironmentHost> {
        if key == LOCAL_ENVIRONMENT_KEY {
            return Some(EnvironmentHost::local());
        }
        self.sidebar
            .read(cx)
            .all_hosts()
            .iter()
            .filter_map(environment_host_for_managed)
            .find(|host| host.key == key)
            .or_else(|| {
                let hub = self.rex_hub_now(cx)?;
                hub.read(cx).hosts().hosts.get(key).map(rex_record_host)
            })
            // A distribution that keeps nothing yet has no record, and can take a first
            // session (`wslEnvironmentHost`).
            .or_else(|| {
                self.sidebar
                    .read(cx)
                    .wsl_listing()
                    .distributions
                    .iter()
                    .map(|distribution| EnvironmentHost::wsl(&distribution.name))
                    .find(|host| host.key == key)
            })
    }

    /// The hosts whose sessions the lists on screen show: the hub looks at them now and
    /// every few seconds (`watch` of `useSidebarSessions.ts`).
    pub(crate) fn watch_rex_hosts(&mut self, keys: Vec<String>, cx: &mut Context<Self>) {
        let Some(hub) = self.rex_hub(cx) else {
            return;
        };
        let id = cx.entity_id();
        if slot(cx, id).is_some_and(|slot| slot.watched.as_ref() == Some(&keys)) {
            return;
        }
        let hosts: Vec<EnvironmentHost> = keys
            .iter()
            .filter_map(|key| self.rex_host(key, cx))
            .collect();
        hub.update(cx, |hub, cx| hub.watch(hosts, cx));
        if let Some(slot) = slot_mut(cx, id) {
            slot.watched = Some(keys);
        }
    }

    /// The sidebar's hosts were read again: the hosts on screen may connect another way now.
    pub(crate) fn rex_catalog_loaded(&mut self, cx: &mut Context<Self>) {
        let id = cx.entity_id();
        if let Some(slot) = slot_mut(cx, id) {
            slot.watched = None;
        }
    }

    fn on_rex_event(&mut self, event: &RexHubEvent, cx: &mut Context<Self>) {
        match event {
            RexHubEvent::Toast(toast) => {
                let status = match toast.kind {
                    ToastKind::Info => Status::Info,
                    ToastKind::Warning => Status::Warning,
                    ToastKind::Error => Status::Error,
                };
                self.show_toast_with_details(
                    status,
                    toast.message.clone(),
                    toast.details.clone().map(Into::into),
                    cx,
                );
            }
            // The hub goes on from the tabs as they are after the change.
            RexHubEvent::Tabs(change) => {
                change.apply(&mut self.tabs);
                self.tabs_changed(cx);
            }
            RexHubEvent::Prompt { id, prompt, reply } => {
                let prompt = match prompt.clone() {
                    DialPrompt::Auth(info) => SessionPrompt::Auth(info),
                    DialPrompt::HostKey(challenge) => SessionPrompt::HostKey(challenge),
                };
                self.queue_prompt(
                    format!("rex-prompt:{id}"),
                    prompt,
                    Some(PromptReply::Tunnel(reply.clone())),
                    cx,
                );
            }
            RexHubEvent::PromptWithdrawn { id } => {
                self.close_prompts_of(&format!("rex-prompt:{id}"), cx)
            }
            RexHubEvent::DiscardEditors { tab_ids, reply } => {
                let reply = reply.clone();
                // Nothing can ask: nothing is unsaved in a window without its dialogs.
                let Some(context) = self.closing_context(cx) else {
                    let _ = reply.try_send(true);
                    return;
                };
                let tab_ids = tab_ids.clone();
                cx.spawn(async move |_, _| {
                    let discard = confirm_discard_remote_editors(tab_ids, context).await;
                    let _ = reply.send(discard).await;
                })
                .detach();
            }
            RexHubEvent::Read { host, reading } => {
                if let Some(panel) = self.environments_hub(cx) {
                    panel.update(cx, |panel, cx| panel.show_kept_reading(host, reading, cx));
                }
            }
            RexHubEvent::Disconnected { key, .. } => {
                // The panel no longer reads over the connection that went.
                if let Some(hub) = self.rex_hub_now(cx) {
                    self.sync_rex_logins(&hub, cx);
                }
                if let Some(panel) = self.environments_hub(cx) {
                    panel.update(cx, |panel, cx| panel.mark_disconnected(key, cx));
                }
            }
            RexHubEvent::Reply { tab_id, message } => {
                self.send_to_session(tab_id, LinkInput::Message(Box::new(message.clone())), cx);
            }
            RexHubEvent::AskLink { tab_id, question } => self.ask_rex(
                Question::Link {
                    tab_id: tab_id.clone(),
                    question: question.clone(),
                },
                cx,
            ),
            RexHubEvent::OpenLink(url) => cx.open_url(url),
            RexHubEvent::ReadWsl => muxus_app::features::wsl::refresh_wsl_distributions(cx),
            RexHubEvent::SetOpenLinks(open) => {
                self.prefs.rex_open_links = *open;
                self.prefs_changed(cx);
            }
        }
    }

    // -----------------------------------------------------------------------
    // Questions
    // -----------------------------------------------------------------------

    fn ask_rex(&mut self, question: Question, cx: &mut Context<Self>) {
        let id = cx.entity_id();
        if let Some(slot) = slot_mut(cx, id) {
            slot.waiting.push_back(question);
            cx.notify();
        }
    }

    /// Do what was asked for, or put the question it takes first before the person.
    pub(crate) fn rex_asked(&mut self, asked: Asked, cx: &mut Context<Self>) {
        match asked {
            Asked::Nothing => {}
            Asked::Do(deed) => {
                if let Some(hub) = self.rex_hub(cx) {
                    hub.update(cx, |hub, cx| hub.rex_do(*deed, cx));
                }
            }
            Asked::Ask(ask) => self.ask_rex(Question::Rex(ask), cx),
        }
    }

    /// What a line of the Workloads panel, an entry of the quick launcher or a menu asks of
    /// the servers (`RexHub::request`).
    pub fn rex_request(&mut self, request: RexRequest, cx: &mut Context<Self>) {
        let Some(hub) = self.rex_hub(cx) else {
            return;
        };
        if let Some(ask) = hub.update(cx, |hub, cx| hub.request(request, cx)) {
            self.ask_rex(Question::Rex(ask), cx);
        }
    }

    /// The question of the hub that is on screen.
    #[cfg(test)]
    pub(crate) fn rex_question_shown(
        &self,
        cx: &Context<Self>,
    ) -> Option<muxus_app::features::rex::actions::RexQuestion> {
        match slot(cx, cx.entity_id())?.asking.as_ref()? {
            Question::Rex(ask) => Some(ask.question.clone()),
            Question::Link { .. } => None,
        }
    }

    /// Show the next question, one at a time.
    fn show_rex_question(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = cx.entity_id();
        let Some(slot) = slot_mut(cx, id) else {
            return;
        };
        if slot.asking.is_some() {
            return;
        }
        let Some(question) = slot.waiting.pop_front() else {
            return;
        };
        let dialog = match &question {
            Question::Rex(ask) => {
                let asked = ask.question.clone();
                cx.new(|cx| RexDialog::new(asked, window, cx))
            }
            Question::Link { question, .. } => {
                let asked = question.clone();
                cx.new(|cx| RexDialog::new(asked, window, cx))
            }
        };
        if let Some(slot) = slot_mut(cx, id) {
            slot.asking = Some(question);
        }
        self.mount_overlay(
            QUESTION,
            dialog,
            window,
            cx,
            |this, _, event: &RexDialogEvent, window, cx| this.on_rex_answer(event, window, cx),
        );
    }

    fn on_rex_answer(
        &mut self,
        event: &RexDialogEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = cx.entity_id();
        let Some(question) = slot_mut(cx, id).and_then(|slot| slot.asking.take()) else {
            return;
        };
        self.close_overlay(QUESTION, window, cx);
        let Some(hub) = self.rex_hub(cx) else {
            return;
        };
        match (question, event) {
            (Question::Link { tab_id, .. }, RexDialogEvent::Link { confirmed, ticked }) => {
                hub.update(cx, |hub, cx| {
                    hub.rex_open_answered(&tab_id, *confirmed, *ticked, cx)
                });
            }
            (Question::Link { tab_id, .. }, _) => {
                hub.update(cx, |hub, cx| {
                    hub.rex_open_answered(&tab_id, false, false, cx)
                });
            }
            (Question::Rex(ask), event) => {
                let answer = event.answer().unwrap_or(RexAnswer::Dismissed);
                // The box of the question was ticked: it is not asked again.
                if hub.update(cx, |hub, cx| hub.rex_answered(*ask, answer, cx)) {
                    self.prefs.confirm_rex_end = false;
                    self.prefs_changed(cx);
                }
                // The gear beside the close choice: where what the close button does is set.
                if matches!(event, RexDialogEvent::ChangeDefault) {
                    self.open_settings(Some(SettingsTarget::section(SettingsSection::Rex)), cx);
                }
            }
        }
        cx.notify();
    }

    // -----------------------------------------------------------------------
    // New terminals
    // -----------------------------------------------------------------------

    /// How a launch opens its terminal: as new terminals are set to be, or an ordinary one
    /// whatever they are set to be (`plain` of `OpenOptions`).
    pub(crate) fn new_terminals(&mut self, plain: bool, cx: &mut Context<Self>) -> NewTerminalRule {
        let hosts = self
            .rex_hub(cx)
            .map(|hub| hub.read(cx).hosts().clone())
            .unwrap_or_default();
        NewTerminalRule {
            hosts,
            wanted: if plain {
                NewTerminalKind::Normal
            } else {
                self.prefs.new_terminals
            },
        }
    }

    /// `connectTarget`: a tab to an ssh_config alias or to a destination that was typed.
    pub(crate) fn connect_to_target(
        &mut self,
        target: &str,
        title: &str,
        replace: Option<&str>,
        cx: &mut Context<Self>,
    ) -> String {
        self.connect_to_target_as(target, title, replace, false, cx)
    }

    /// The same; `plain` for an ordinary session whatever new terminals are set to be.
    pub(crate) fn connect_to_target_as(
        &mut self,
        target: &str,
        title: &str,
        replace: Option<&str>,
        plain: bool,
        cx: &mut Context<Self>,
    ) -> String {
        let new = self.new_terminals(plain, cx);
        connect_target_as(
            &mut self.tabs,
            &mut self.launch_guard,
            target,
            title,
            replace,
            Instant::now(),
            &|profile, saved| new.profile(profile, saved),
        )
    }

    /// `connectManagedHost` for a host that opens in a tab.
    pub(crate) fn connect_managed(
        &mut self,
        host: &ManagedHost,
        replace: Option<&str>,
        options: OpenOptions,
        plain: bool,
        cx: &mut Context<Self>,
    ) -> String {
        let new = self.new_terminals(plain, cx);
        connect_managed_host_as(
            &mut self.tabs,
            &mut self.launch_guard,
            host,
            replace,
            options,
            Instant::now(),
            &|profile, saved| new.profile(profile, saved),
        )
    }

    /// The menu of a row's + asked for an ordinary terminal there, whatever new terminals
    /// are set to be (`onPlain` of `NewOnHost`).
    pub(crate) fn open_plain_terminal(&mut self, on: &NewOn, cx: &mut Context<Self>) {
        match on {
            NewOn::Local => {
                open_default_local_terminal(
                    &mut self.tabs,
                    &mut self.launch_guard,
                    &self.prefs,
                    None,
                    Instant::now(),
                );
            }
            NewOn::Host(host) => {
                self.connect_host_plain(host, cx);
            }
            NewOn::Typed { target, .. } => {
                self.connect_to_target_as(target, target, None, true, cx);
            }
        }
        self.tabs_changed(cx);
    }

    /// `openLocalShellProfile`: a saved shell that was picked. One that enters a WSL
    /// distribution opens a session Rex or tmux keeps there, where new terminals are such
    /// sessions and that server is in it; `plain` asks for the shell itself.
    pub(crate) fn open_shell_profile(
        &mut self,
        saved: &LocalShellProfileConfig,
        replace: Option<&str>,
        plain: bool,
        cx: &mut Context<Self>,
    ) -> String {
        let new = self.new_terminals(plain, cx);
        open_local_shell_profile_as(
            &mut self.tabs,
            &mut self.launch_guard,
            saved,
            replace,
            Instant::now(),
            &|profile, saved| new.profile(profile, saved),
        )
    }

    /// A new terminal on this computer where it is a session of a server here, in the shell
    /// the server starts; nothing where it is the ordinary shell (`openLocalTerminal`).
    pub(crate) fn open_kept_local(
        &mut self,
        replace: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let new = self.new_terminals(false, cx);
        let profile = new.rule().local_profile()?;
        Some(open_local_terminal(
            &mut self.tabs,
            &mut self.launch_guard,
            profile,
            "Local",
            replace,
            Instant::now(),
        ))
    }

    // -----------------------------------------------------------------------
    // The Workloads panel
    // -----------------------------------------------------------------------

    /// The panel read a host: what it said of its Rex and its tmux is remembered, so the
    /// sidebar lists it (`discoverHost`).
    pub(crate) fn rex_panel_read(
        &mut self,
        host: &EnvironmentHost,
        found: &KeptFound,
        cx: &mut Context<Self>,
    ) {
        if let Some(hub) = self.rex_hub(cx) {
            hub.update(cx, |hub, cx| hub.remember(host, found, cx));
        }
    }

    /// The panel closed and lets go of a login: a host whose sessions are kept current
    /// needs it after that (`releaseEnvironmentDials`).
    pub(crate) fn rex_take_over(&mut self, released: &ReleasedDial, cx: &mut Context<Self>) {
        let ReleasedDial {
            host,
            conn_id,
            handle,
            closed,
        } = released.clone();
        let close = handle.clone();
        let dialed = Dialed {
            conn_id,
            closed: Box::pin(async move { closed.recv().await.ok().flatten() }),
            close: Box::new(move || close.close()),
        };
        match self.rex_hub(cx) {
            Some(hub) => {
                hub.update(cx, |hub, cx| hub.take_over(&host, dialed, cx));
            }
            None => handle.close(),
        }
    }

    // -----------------------------------------------------------------------
    // The terminals of kept tabs
    // -----------------------------------------------------------------------

    /// A tab attached to a terminal a server keeps (`ready.kept`): reconnecting or restoring
    /// the tab returns to this very terminal, and its server, which answers programs that
    /// ask for the colors, is told this window's.
    pub(crate) fn rex_tab_ready(
        &mut self,
        tab_id: &str,
        kept: &KeptAttachment,
        cx: &mut Context<Self>,
    ) {
        rex_tab_attached(
            &mut self.tabs,
            tab_id,
            &kept.session,
            &kept.block,
            kept.name.as_deref(),
        );
        let id = cx.entity_id();
        if let Some(slot) = slot_mut(cx, id) {
            slot.colors.remove(tab_id);
        }
        self.send_rex_colors(cx);
    }

    /// The server of a tab's terminal said what the terminal is called now
    /// (`kept-session`).
    pub(crate) fn rex_tab_news(
        &mut self,
        tab_id: &str,
        name: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        if let Some(hub) = self.rex_hub(cx) {
            hub.update(cx, |hub, cx| hub.rex_tab_news(tab_id, name, cx));
        }
    }

    /// A program in a kept terminal asked for a link to be opened here (`rex-open`).
    pub(crate) fn rex_open_asked(
        &mut self,
        tab_id: &str,
        id: &str,
        url: &str,
        cx: &mut Context<Self>,
    ) {
        let (Some(hub), Some(tab)) = (self.rex_hub(cx), self.tabs.tab(tab_id)) else {
            return;
        };
        let remote = matches!(tab.profile, Some(SessionProfile::Ssh(_)));
        let context = RexOpenContext {
            tab_id: tab_id.to_owned(),
            title: tab_title(tab).to_owned(),
            remote,
            conn_id: tab.conn_id.clone().filter(|_| remote),
        };
        hub.update(cx, |hub, cx| hub.rex_open(id, url, context, cx));
    }

    /// Tell the servers of the attached kept tabs the colors of their terminals, where they
    /// were not told these yet: at attach, and when the theme or a color setting changes.
    pub(crate) fn send_rex_colors(&mut self, cx: &mut Context<Self>) {
        let id = cx.entity_id();
        if slot(cx, id).is_none() {
            return;
        }
        let attached: Vec<String> = self
            .tabs
            .tabs
            .iter()
            .filter(|tab| tab.status == TabStatus::Connected && shows_rex_terminal(tab))
            .map(|tab| tab.id.clone())
            .collect();
        for tab_id in attached {
            let Some(view) = self.terminal_of(&tab_id) else {
                continue;
            };
            let colors = terminal_colors(&view.read(cx).settings().theme);
            if slot(cx, id).is_some_and(|slot| slot.colors.get(&tab_id) == Some(&colors)) {
                continue;
            }
            let sent = self.send_to_session(
                &tab_id,
                LinkInput::Message(Box::new(TerminalClientMessage::Colors(colors.clone()))),
                cx,
            );
            if sent && let Some(slot) = slot_mut(cx, id) {
                slot.colors.insert(tab_id, colors);
            }
        }
    }

    // -----------------------------------------------------------------------
    // Kept tabs: closing, splitting, duplicating
    // -----------------------------------------------------------------------

    /// The × of a tab (`requestCloseTabTerminal`): on a terminal a server keeps it detaches
    /// or ends the terminal, as the setting says. Only the × does: every other close
    /// detaches.
    pub(crate) fn request_close_tab_terminal(
        &mut self,
        tab_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let action = self.prefs.kept_tab_close_action;
        if !self.close_kept_tab_as(tab_id, action, cx) {
            self.request_close_tabs(vec![tab_id.to_owned()], window, cx);
        }
    }

    /// What the × of a tab says it does (`closeButtonLabel`).
    pub(crate) fn tab_close_label(&self, tab: &TerminalTab) -> String {
        use muxus_app::state::pane_actions::KeptTabCloseAction as Close;
        let action = match self.prefs.kept_tab_close_action {
            KeptTabCloseAction::Ask => Close::Ask,
            KeptTabCloseAction::Detach => Close::Detach,
            KeptTabCloseAction::End => Close::End,
        };
        muxus_app::state::pane_actions::close_button_label(tab, action, &self.tabs.tabs)
    }

    /// "End terminal…" of a tab's menu.
    pub(crate) fn end_tab_terminal(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        self.close_kept_tab_as(tab_id, KeptTabCloseAction::End, cx);
    }

    /// `closeKeptTab` for a tab whose terminal can be ended; false for any other tab.
    fn close_kept_tab_as(
        &mut self,
        tab_id: &str,
        action: KeptTabCloseAction,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(tab) = self
            .tabs
            .tab(tab_id)
            .filter(|tab| can_end_tab_terminal(tab))
        else {
            return false;
        };
        let title = member_name(tab, Some(&self.tabs.tabs));
        let prefs = RexPrefs::from(&self.prefs);
        let asked = close_kept_tab(tab, &title, action, &prefs);
        self.rex_asked(asked, cx);
        true
    }

    /// "Detach all tabs in this session" of a tab's menu (`closeRexSessionTabs`).
    pub(crate) fn detach_session_tabs(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        if let Some(hub) = self.rex_hub(cx) {
            hub.update(cx, |hub, cx| hub.close_rex_session_tabs(tab_id, cx));
        }
    }

    /// `duplicateTab`: the same profile in a fresh session. The same kept terminal twice
    /// would only mirror itself, so its server is asked for a new one in its session.
    pub(crate) fn duplicate_tab_here(&mut self, tab_id: &str, cx: &mut Context<Self>) -> bool {
        let source = self.tabs.tab(tab_id).cloned();
        let duplicated = self.tabs.duplicate_tab(tab_id);
        if duplicated && let Some(source) = source {
            self.open_rex_sibling(&source, None, cx);
        }
        duplicated
    }

    /// After a pane was split, or a tab duplicated, with a tab that shows a kept terminal:
    /// its server is asked for a new terminal beside it, split the way the pane was, and
    /// the new one opens in the pane that has the focus now (`rexSiblingProfile` in
    /// `splitActivePane` and `duplicateTab`). Where the tabs are grouped a split made no
    /// pane yet: it is made with the terminal that shows in it (`splitBeside`).
    pub(crate) fn open_rex_sibling(
        &mut self,
        source: &TerminalTab,
        direction: Option<PaneDirection>,
        cx: &mut Context<Self>,
    ) {
        let then = match direction {
            Some(direction) if self.tabs.groups.is_some() => SiblingUse::Beside {
                direction,
                replace: None,
            },
            _ => SiblingUse::InPane(self.tabs.active_pane_id.clone()),
        };
        self.open_rex_sibling_as(source, direction, then, cx);
    }

    /// The same, opened as `then` says once the server has answered. A refusal is said by
    /// the hub and opens nothing.
    pub(crate) fn open_rex_sibling_as(
        &mut self,
        source: &TerminalTab,
        direction: Option<PaneDirection>,
        then: SiblingUse,
        cx: &mut Context<Self>,
    ) {
        if source.tool.is_some() || !shows_rex_terminal(source) {
            return;
        }
        let Some(hub) = self.rex_hub(cx) else {
            return;
        };
        let sibling = hub.update(cx, |hub, cx| hub.rex_sibling_profile(source, direction, cx));
        let source = source.clone();
        cx.spawn(async move |this, cx| {
            let Some(Some(profile)) = sibling.wait().await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                match then {
                    SiblingUse::Beside { direction, replace } => {
                        split_session(
                            &mut this.tabs,
                            &source.id,
                            Some(profile),
                            direction,
                            replace.as_deref(),
                        );
                        this.drop_filled_pages();
                    }
                    SiblingUse::TabView => {
                        split_session_to_tab_view(&mut this.tabs, &source.id, Some(profile));
                    }
                    SiblingUse::InPane(pane) => {
                        // The pane it was asked for may have closed meanwhile.
                        if find_pane(&this.tabs.root, &pane).is_none() {
                            return;
                        }
                        this.tabs.focus_pane(&pane);
                        open_like(&mut this.tabs, &source, profile);
                    }
                }
                this.tabs_changed(cx);
            });
        })
        .detach();
    }

    /// `splitBeside`: a pane beside a tab of the single strip. The session of a kept
    /// terminal is copied by its server, which splits the terminal the way the pane is.
    pub(crate) fn split_beside_here(
        &mut self,
        source: Option<&str>,
        direction: PaneDirection,
        cx: &mut Context<Self>,
    ) {
        let inherits = self.prefs.split_inherits_session;
        let kept = source
            .and_then(|id| self.tabs.tab(id))
            .filter(|tab| split_copies_session(Some(tab), inherits) && is_rex_tab(tab))
            .cloned();
        match kept {
            Some(tab) => {
                let then = SiblingUse::Beside {
                    direction,
                    replace: None,
                };
                self.open_rex_sibling_as(&tab, Some(direction), then, cx);
            }
            None => split_beside(&mut self.tabs, source, direction, inherits, None),
        }
    }

    /// `splitTabView`: the row of tabs split beside a tab.
    pub(crate) fn split_tab_view_here(&mut self, source: Option<&str>, cx: &mut Context<Self>) {
        let inherits = self.prefs.split_inherits_session;
        let kept = source
            .and_then(|id| self.tabs.tab(id))
            .filter(|tab| split_copies_session(Some(tab), inherits) && is_rex_tab(tab))
            .cloned();
        match kept {
            Some(tab) => self.open_rex_sibling_as(&tab, None, SiblingUse::TabView, cx),
            None => split_tab_view(&mut self.tabs, source, inherits, None),
        }
    }

    /// `splitTabPane`: the pane a tab is shown in, from a menu of the tab or of what it
    /// shows.
    pub(crate) fn split_tab_pane_here(
        &mut self,
        tab_id: &str,
        direction: PaneDirection,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.tabs.tab(tab_id).is_none() {
            return false;
        }
        if self.tabs.groups.is_some() {
            self.split_beside_here(Some(tab_id), direction, cx);
            return true;
        }
        // A pane with a strip of its own splits around the tab it shows.
        self.tabs.activate(tab_id);
        self.split_active_pane_here(direction, cx)
    }

    /// `splitActivePane`: the focused pane is split at once, and the terminal the server
    /// split off for it opens there when the server has answered.
    pub(crate) fn split_active_pane_here(
        &mut self,
        direction: PaneDirection,
        cx: &mut Context<Self>,
    ) -> bool {
        let inherits = self.prefs.split_inherits_session;
        let source = self.tabs.active_tab().cloned();
        if !split_active_pane(&mut self.tabs, direction, inherits, None) {
            return false;
        }
        if let Some(source) = source.filter(|tab| split_copies_session(Some(tab), inherits)) {
            self.open_rex_sibling(&source, Some(direction), cx);
        }
        true
    }

    // -----------------------------------------------------------------------
    // The sidebar
    // -----------------------------------------------------------------------

    /// What a host's menu asks of what keeps sessions on the host (`rexHostMenuItems` of
    /// `SessionRowMenu.tsx` and the Rex rows of `HostContextMenu.tsx`).
    pub(crate) fn on_kept_ask(&mut self, key: &str, ask: KeptAsk, cx: &mut Context<Self>) {
        let (Some(hub), Some(host)) = (self.rex_hub(cx), self.rex_host(key, cx)) else {
            return;
        };
        match ask {
            KeptAsk::Connect(server) => {
                connect_in_rex(&mut self.tabs, &host, server);
                self.tabs_changed(cx);
            }
            KeptAsk::NewSession(server) => {
                self.rex_request(RexRequest::NewSession { host, server }, cx)
            }
            // Connects, which asks what the login needs, and reads what the host keeps
            // running.
            KeptAsk::Look => {
                let added = hub.update(cx, |hub, cx| hub.add_rex_host(&host, cx));
                cx.spawn(async move |this, cx| {
                    if let Some(RexHostAdded::NotAdded {
                        problem: Some(problem),
                    }) = added.wait().await
                    {
                        let _ =
                            this.update(cx, |this, cx| this.show_toast(Status::Info, problem, cx));
                    }
                })
                .detach();
            }
            KeptAsk::StopConnecting => hub.update(cx, |hub, _| hub.cancel_rex_connect(key)),
            KeptAsk::Read => {
                hub.update(cx, |hub, cx| hub.connect_rex_host(&host, cx));
            }
            KeptAsk::Refresh => {
                hub.update(cx, |hub, cx| hub.refresh_rex(&host, true, cx));
            }
            KeptAsk::Monitor(enabled) => {
                hub.update(cx, |hub, cx| hub.set_rex_monitoring(&host, enabled, cx))
            }
            KeptAsk::Hide(hidden) => hub.update(cx, |hub, cx| {
                hub.set_hidden(key, hidden, cx);
                if hidden {
                    hub.stop_keeping_rex(key, cx);
                }
            }),
            KeptAsk::StartServer => {
                hub.update(cx, |hub, cx| hub.start_rex_server(&host, cx));
            }
            KeptAsk::Disconnect => hub.update(cx, |hub, cx| hub.disconnect_rex_host(&host, cx)),
        }
    }

    /// The menu of a session a server keeps, or of one terminal of it, asks its server for
    /// something (`SessionRowMenu.tsx`).
    pub(crate) fn on_kept_row_ask(
        &mut self,
        node: &SessionNode,
        ask: KeptRowAsk,
        cx: &mut Context<Self>,
    ) {
        let request = match &node.row {
            HostSessionRow::KeptSession { host, session, .. } => {
                let Some(host) = self.rex_host(&host.key, cx) else {
                    return;
                };
                let session = session.clone();
                match ask {
                    KeptRowAsk::NewTerminal => RexRequest::NewTerminal { host, session },
                    KeptRowAsk::Rename => RexRequest::RenameSession { host, session },
                    KeptRowAsk::End => RexRequest::EndSession { host, session },
                }
            }
            HostSessionRow::KeptTerminal {
                host,
                session,
                terminal,
                ..
            } => {
                let Some(host) = self.rex_host(&host.key, cx) else {
                    return;
                };
                let (session, terminal) = (session.clone(), terminal.clone());
                match ask {
                    KeptRowAsk::Rename => RexRequest::RenameTerminal {
                        host,
                        session,
                        terminal,
                    },
                    KeptRowAsk::End => RexRequest::CloseTerminal {
                        host,
                        session,
                        terminal,
                    },
                    KeptRowAsk::NewTerminal => return,
                }
            }
            HostSessionRow::Tab { .. } => return,
        };
        self.rex_request(request, cx);
    }

    /// A click on a session a server keeps, or on one terminal of it: attach to it, or go to
    /// the tabs that show it (`openListedRexSession`). The hub may read the host first, so
    /// what opened is there once what this hands back has settled; `None` without a host of
    /// that key.
    pub(crate) fn open_kept_session(
        &mut self,
        host_key: &str,
        session: &RexSession,
        terminal: Option<&RexTerminalInfo>,
        cx: &mut Context<Self>,
    ) -> Option<(EnvironmentHost, Outcome<()>)> {
        let (hub, host) = (self.rex_hub(cx)?, self.rex_host(host_key, cx)?);
        let opened = hub.update(cx, |hub, cx| {
            hub.open_listed_rex_session(&host, session, terminal, cx)
        });
        Some((host, opened))
    }

    /// "Move up" and "Move down" of a kept session's row.
    pub(crate) fn place_kept_session(
        &mut self,
        host_key: &str,
        session: &str,
        target: &str,
        edge: Edge,
        cx: &mut Context<Self>,
    ) {
        let edge = match edge {
            Edge::Before => PlaceEdge::Before,
            Edge::After => PlaceEdge::After,
        };
        if let Some(hub) = self.rex_hub(cx) {
            hub.update(cx, |hub, cx| {
                hub.place_session(host_key, session, target, edge, cx)
            });
        }
    }

    /// The sessions beneath a host's row were folded away, or shown again.
    pub(crate) fn fold_kept_sessions(&mut self, key: &str, folded: bool, cx: &mut Context<Self>) {
        if let Some(hub) = self.rex_hub(cx) {
            hub.update(cx, |hub, cx| hub.set_collapsed(key, folded, cx));
        }
    }
}

/// In a test of the window: what the servers answer in place of the backend's, and what they
/// were asked. Nothing is stood in until a test starts it, on its own thread, and no longer
/// than that test holds on to what [`stand_in::start`] gave it.
#[cfg(test)]
pub(crate) mod stand_in {
    use std::cell::RefCell;
    use std::collections::VecDeque;

    use muxus_app::features::rex::sessions::{KeptAction, KeptReading};
    use muxus_core::rex::KeptActionResponse;
    use muxus_session::ApiResult;
    use muxus_session::environments::EnvironmentSource;

    #[derive(Default)]
    pub(crate) struct Servers {
        /// What was asked, and over which login.
        pub asked: Vec<(EnvironmentSource, KeptAction)>,
        /// What the next requests are answered, in order. One more is refused.
        pub answers: VecDeque<KeptActionResponse>,
        /// What a reading of any host finds from now on. Until a test says, the hosts are
        /// read as the backend reads them.
        pub keeps: Option<KeptReading>,
        /// Over which logins the hosts were read since a test said what they keep.
        pub read: Vec<EnvironmentSource>,
    }

    thread_local! {
        static SERVERS: RefCell<Option<Servers>> = const { RefCell::new(None) };
    }

    /// Ends the stand-in with the test that started it.
    pub(crate) struct StoodIn;

    impl Drop for StoodIn {
        fn drop(&mut self) {
            SERVERS.with_borrow_mut(|servers| *servers = None);
        }
    }

    /// From here on the windows of this thread ask the stand-in, not a server.
    pub(crate) fn start() -> StoodIn {
        SERVERS.with_borrow_mut(|servers| *servers = Some(Servers::default()));
        StoodIn
    }

    pub(crate) fn with<R>(read: impl FnOnce(&mut Servers) -> R) -> R {
        SERVERS.with_borrow_mut(|servers| read(servers.as_mut().expect("a stand-in")))
    }

    /// What a reading of a host finds, which is noted; none where no test said what.
    pub(super) fn read(source: &EnvironmentSource) -> Option<ApiResult<KeptReading>> {
        SERVERS.with_borrow_mut(|servers| {
            let servers = servers.as_mut()?;
            let keeps = servers.keeps.clone()?;
            servers.read.push(source.clone());
            Some(Ok(keeps))
        })
    }

    /// The answer to a request, which is noted; none where nothing is stood in.
    pub(super) fn act(
        source: &EnvironmentSource,
        action: &KeptAction,
    ) -> Option<ApiResult<KeptActionResponse>> {
        SERVERS.with_borrow_mut(|servers| {
            let servers = servers.as_mut()?;
            servers.asked.push((source.clone(), action.clone()));
            Some(Ok(servers.answers.pop_front().unwrap_or_default()))
        })
    }
}
