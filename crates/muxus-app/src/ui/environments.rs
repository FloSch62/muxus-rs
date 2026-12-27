//! The window's containers and VMs (`AppShell.tsx`'s `useEnvironmentDiscovery` and
//! `EnvironmentsPanel` placement): the hub that reads
//! hosts as this window's tabs connect, the Workloads view in the sidebar's panel, and what
//! they ask of the window (sessions, the host editor, sign-in questions). A tab's tool pane
//! has a view of its own on the same hub (`ui::tool_pane`).
//!
//! Each window's hub and panel live in a global keyed by the window's shell, so the shell's own
//! state stays as it was.

use std::collections::HashMap;
use std::time::Instant;

use muxus_app::features::environments::hub::{EnvironmentsHub, EnvironmentsHubEvent, HubInput};
use muxus_app::features::environments::launcher::{EnvironmentLaunch, EnvironmentLaunchItem};
use muxus_app::features::environments::model::{
    EnvironmentCount, LiveTab, environment_host_for_managed,
};
use muxus_app::features::environments::panel::{
    EnvironmentsPanel, EnvironmentsPanelEvent, PanelPlacement, workloads_view,
};
use muxus_app::features::host_editor::view::{HostEditorTarget, NewHost};
use muxus_app::hosts::ManagedHost;
use muxus_app::state::sidebar_rail::view_meta;
use muxus_app::state::tabs::{SessionSetEntry, TabPatch, TabStatus};
use muxus_app::state::ui::SidebarView;
use muxus_ui::gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, EntityId, Global, Subscription, Window,
};

use crate::ui::panels::{headed_panel, title_row};
use crate::ui::shell::AppShell;

/// One window's hub and panel.
struct Slot {
    hub: Entity<EnvironmentsHub>,
    panel: Option<Entity<EnvironmentsPanel>>,
    _subscriptions: Vec<Subscription>,
}

#[derive(Default)]
struct WindowEnvironments(HashMap<EntityId, Slot>);

impl Global for WindowEnvironments {}

/// What the sidebar shows at the end of host rows: each host's marks and the host the panel is
/// open on.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SidebarMarks {
    pub marks: HashMap<String, Vec<EnvironmentCount>>,
    pub open: Option<String>,
    /// Hosts a connected tab of the window can run commands on: a system OpenSSH host is only
    /// read over such a tab's login.
    pub live: std::collections::BTreeSet<String>,
}

/// What a sidebar row asks of the panel.
#[derive(Clone, Debug)]
pub enum EnvironmentsRequest {
    /// The mark at the end of a row: open the panel on that host, or close it.
    Toggle(String),
    /// "Workloads" in a host's menu.
    Show(ManagedHost),
}

/// The sign-in questions of the hosts Workloads dials are queued under keys that begin with
/// this. The panel answers them while it is open and takes those still waiting with it
/// when it closes (`EnvironmentsPanel`'s own dialogs, unmounted with it).
pub(crate) const ENVIRONMENT_PROMPTS: &str = "environment-prompt:";

impl AppShell {
    /// This window's hub, created on first use (`None` without the backend).
    pub fn environments_hub(&mut self, cx: &mut Context<Self>) -> Option<Entity<EnvironmentsHub>> {
        let id = cx.entity_id();
        if let Some(slot) = cx
            .try_global::<WindowEnvironments>()
            .and_then(|windows| windows.0.get(&id))
        {
            return Some(slot.hub.clone());
        }
        let backend = self.panels_backend()?;
        let hub = cx.new(|_| EnvironmentsHub::new(backend));
        let subscriptions = vec![
            cx.observe(&hub, |this, _, cx| {
                this.push_environment_marks(cx);
                cx.notify();
            }),
            cx.subscribe(
                &hub,
                |this, _, event: &EnvironmentsHubEvent, cx| match event {
                    EnvironmentsHubEvent::Prompt { prompt, reply } => {
                        use muxus_app::features::forwarding::start::DialPrompt;
                        let prompt = match prompt.clone() {
                            DialPrompt::Auth(info) => crate::ui::prompts::SessionPrompt::Auth(info),
                            DialPrompt::HostKey(challenge) => {
                                crate::ui::prompts::SessionPrompt::HostKey(challenge)
                            }
                        };
                        this.prompt_seq += 1;
                        let key = format!("{ENVIRONMENT_PROMPTS}{}", this.prompt_seq);
                        this.queue_prompt(
                            key,
                            prompt,
                            Some(crate::ui::prompts::PromptReply::Tunnel(reply.clone())),
                            cx,
                        );
                    }
                    EnvironmentsHubEvent::Read { host, found } => {
                        this.rex_panel_read(host, found, cx)
                    }
                    EnvironmentsHubEvent::Released(dial) => this.rex_take_over(dial, cx),
                },
            ),
        ];
        cx.on_release(move |_, cx| {
            if let Some(windows) = cx.try_global::<WindowEnvironments>()
                && windows.0.contains_key(&id)
            {
                cx.global_mut::<WindowEnvironments>().0.remove(&id);
            }
        })
        .detach();
        // Hosts map to sidebar entries once the catalog is known; an empty one may not be
        // loaded yet.
        if self.catalog != muxus_app::model::Catalog::default() {
            let catalog = self.catalog.clone();
            hub.update(cx, |hub, cx| {
                hub.set_catalog(catalog.ssh.hosts, catalog.profiles, cx)
            });
        }
        cx.default_global::<WindowEnvironments>().0.insert(
            id,
            Slot {
                hub: hub.clone(),
                panel: None,
                _subscriptions: subscriptions,
            },
        );
        Some(hub)
    }

    fn environments_slot<'a>(&self, cx: &'a App, id: EntityId) -> Option<&'a Slot> {
        cx.try_global::<WindowEnvironments>()
            .and_then(|windows| windows.0.get(&id))
    }

    /// Keep the hub up to date with this window's tabs and preferences. Cheap when nothing
    /// changed; called on every frame of the window.
    pub fn sync_environments(&mut self, cx: &mut Context<Self>) {
        let Some(hub) = self.environments_hub(cx) else {
            return;
        };
        let input = HubInput {
            tabs: self
                .tabs
                .tabs
                .iter()
                .filter(|tab| matches!(tab.profile, Some(muxus_app::model::SessionProfile::Ssh(_))))
                .map(|tab| LiveTab {
                    profile: tab.profile.clone(),
                    connected: tab.status == TabStatus::Connected,
                    conn_id: tab.conn_id.clone(),
                    runs_commands: muxus_app::features::environments::model::tab_runs_commands(
                        tab.system_open_ssh,
                        tab.sftp_available,
                    ),
                })
                .collect(),
            discover: self.prefs.discover_environments,
            refresh_seconds: self.prefs.environment_refresh_seconds,
            keepalive_seconds: self.prefs.ssh_keepalive_interval_seconds,
            visible: self.window_visible,
            focused: self.window_active,
        };
        hub.update(cx, |hub, cx| hub.sync(input, cx));
        self.shrink_workloads_for_a_new_tab(cx);
    }

    /// Workloads gives the window back when another tab comes to the front while it fills
    /// the window: what was opened from it is not left behind it (`EnvironmentsPanel`'s
    /// subscription to the tabs while `full`).
    fn shrink_workloads_for_a_new_tab(&mut self, cx: &mut Context<Self>) {
        if !(self.sidebar_full() && self.sidebar_view() == SidebarView::Environments) {
            self.panels.filled_over = None;
            return;
        }
        let front = self.tabs.active_id.clone().unwrap_or_default();
        match &self.panels.filled_over {
            Some(over) if *over != front => {
                self.panels.filled_over = None;
                self.set_sidebar_full(false, cx);
            }
            Some(_) => {}
            None => self.panels.filled_over = Some(front),
        }
    }

    /// The sidebar's hosts were (re)loaded.
    pub fn environments_catalog_loaded(
        &mut self,
        catalog: &muxus_app::model::Catalog,
        cx: &mut Context<Self>,
    ) {
        let Some(hub) = self.environments_hub(cx) else {
            return;
        };
        let catalog = catalog.clone();
        hub.update(cx, |hub, cx| {
            hub.set_catalog(catalog.ssh.hosts, catalog.profiles, cx)
        });
        self.rex_catalog_loaded(cx);
    }

    /// Which hosts' sessions the sidebar does not list: the panel offers to list them again.
    pub(crate) fn set_environments_kept_hidden(
        &mut self,
        hidden: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let panel = self
            .environments_slot(cx, cx.entity_id())
            .and_then(|slot| slot.panel.clone());
        if let Some(panel) = panel {
            panel.update(cx, |panel, cx| panel.set_kept_hidden(hidden, cx));
        }
    }

    fn push_environment_marks(&mut self, cx: &mut Context<Self>) {
        let Some(hub) = self
            .environments_slot(cx, cx.entity_id())
            .map(|slot| slot.hub.clone())
        else {
            return;
        };
        let marks = {
            let hub = hub.read(cx);
            SidebarMarks {
                marks: hub.marks(),
                open: hub.panel().host_key().map(str::to_string),
                live: hub.live_keys().clone(),
            }
        };
        self.sidebar
            .update(cx, |sidebar, cx| sidebar.set_environment_marks(marks, cx));
    }

    /// The sidebar's Workloads view, once it is made.
    pub(crate) fn environments_view(
        &self,
        cx: &Context<Self>,
    ) -> Option<Entity<EnvironmentsPanel>> {
        self.environments_slot(cx, cx.entity_id())
            .and_then(|slot| slot.panel.clone())
    }

    /// A sidebar row's request.
    pub fn on_environments_request(
        &mut self,
        request: EnvironmentsRequest,
        cx: &mut Context<Self>,
    ) {
        let Some(hub) = self.environments_hub(cx) else {
            return;
        };
        match request {
            EnvironmentsRequest::Toggle(key) => hub.update(cx, |hub, cx| hub.toggle_host(&key, cx)),
            EnvironmentsRequest::Show(host) => {
                if let Some(host) = environment_host_for_managed(&host) {
                    hub.update(cx, |hub, cx| hub.show_host(host, cx));
                }
            }
        }
    }

    /// The Workloads view of the sidebar while it is open (not in focus mode), created on
    /// first use: under the title row every panel opens with, which names it and has its
    /// actions (`PanelHeader` of `EnvironmentsPanel.tsx`).
    pub fn render_environments_panel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.focus_mode {
            return None;
        }
        let id = cx.entity_id();
        let hub = self.environments_hub(cx)?;
        if !hub.read(cx).panel().is_open() {
            return None;
        }
        let existing = self
            .environments_slot(cx, id)
            .and_then(|slot| slot.panel.clone());
        let panel = match existing {
            Some(panel) => panel,
            None => {
                // In the sidebar's panel, which gives it its size (`layout/Sidebar.tsx`).
                let panel = workloads_view(hub, PanelPlacement::Sidebar, window, cx);
                let hidden = self.rex_hidden_hosts(cx);
                panel.update(cx, |panel, cx| panel.set_kept_hidden(hidden, cx));
                let subscription = cx.subscribe_in(
                    &panel,
                    window,
                    |this, _, event: &EnvironmentsPanelEvent, window, cx| {
                        this.on_environments_panel_event(event, window, cx)
                    },
                );
                if let Some(slot) = cx.default_global::<WindowEnvironments>().0.get_mut(&id) {
                    slot.panel = Some(panel.clone());
                    slot._subscriptions.push(subscription);
                }
                panel
            }
        };
        // Its fill button shows whether the sidebar lets it fill the window.
        let fills = self.sidebar_full();
        let (title, actions) = panel.update(cx, |panel, cx| {
            panel.set_full(fills, cx);
            (panel.title(cx), panel.header_actions(cx))
        });
        Some(headed_panel(
            title_row(view_meta(SidebarView::Environments).icon, title, actions),
            panel,
        ))
    }

    pub(crate) fn on_environments_panel_event(
        &mut self,
        event: &EnvironmentsPanelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            EnvironmentsPanelEvent::Open(entry) => {
                self.open_environment_session((**entry).clone(), cx)
            }
            EnvironmentsPanelEvent::EditHost(draft) => self.open_host_editor(
                HostEditorTarget::New(NewHost {
                    draft: Some(draft.clone()),
                    ..NewHost::default()
                }),
                window,
                cx,
            ),
            // The sidebar gives the panel the whole window beside its rail, and takes it back.
            EnvironmentsPanelEvent::Fill(fill) => self.set_sidebar_full(*fill, cx),
            // What a line of Rex or tmux sessions asks for is the Rex hub's to carry out.
            EnvironmentsPanelEvent::Kept(request) => self.rex_request((**request).clone(), cx),
        }
    }

    /// Open a session found on a host in the focused pane, with the host's color
    /// (`openSessionProfile`).
    pub fn open_environment_session(&mut self, entry: SessionSetEntry, cx: &mut Context<Self>) {
        let SessionSetEntry {
            profile,
            title,
            color,
        } = entry;
        let key = format!("environment:{profile:?}");
        let id = self
            .launch_guard
            .launch_once(&mut self.tabs, key, Instant::now(), |tabs| {
                tabs.open(profile, title)
            });
        if let Some(color) = color {
            self.tabs.update(
                &id,
                TabPatch {
                    color: Some(Some(color)),
                    ..Default::default()
                },
            );
        }
        self.tabs_changed(cx);
    }

    /// Run a quick launcher entry.
    pub fn launch_environment(&mut self, launch: EnvironmentLaunch, cx: &mut Context<Self>) {
        match launch {
            EnvironmentLaunch::Open(entry) => self.open_environment_session(*entry, cx),
            EnvironmentLaunch::ShowHost(host) => {
                if let Some(hub) = self.environments_hub(cx) {
                    hub.update(cx, |hub, cx| hub.show_host(*host, cx));
                }
            }
            // A kept terminal is the Rex hub's to attach to.
            EnvironmentLaunch::Kept(request) => self.rex_request(*request, cx),
        }
    }

    /// Everything running on the hosts read so far, for the quick launcher.
    pub fn environment_launch_items(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Vec<EnvironmentLaunchItem> {
        let Some(hub) = self.environments_hub(cx) else {
            return Vec::new();
        };
        let entries = hub.read(cx).ready_entries();
        let mut items =
            muxus_app::features::environments::launcher::environment_launch_items(&entries);
        // What hosts nothing has read in this run were last known to keep: opening one
        // connects.
        if let Some(rex) = self.rex_hub(cx) {
            items.extend(
                muxus_app::features::environments::launcher::remembered_rex_launch_items(
                    rex.read(cx).hosts().hosts.values(),
                    &entries,
                ),
            );
        }
        items
    }
}
