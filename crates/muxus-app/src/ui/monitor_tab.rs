//! The host monitor's tab (`components/HostMonitorView.tsx`): the view of
//! `muxus_app::features::host_monitor`, kept for every monitor tab of the window, fed with
//! what the monitor reads of its window (whether it is looked at, its preferences, the tabs
//! and the hosts of the sidebar) and answered where it asks something of the window.

use std::collections::{HashMap, HashSet};

use muxus_app::features::forwarding::start::DialPrompt;
use muxus_app::features::host_monitor::columns::{MonitorColumn, MonitorSort, MonitorSortKey};
use muxus_app::features::host_monitor::view::{
    HostMonitorEvent, HostMonitorView, MonitorCatalog, MonitorInput, MonitorPrefs, MonitorTab,
};
use muxus_app::model::{Catalog, SessionProfile};
use muxus_app::state::tab_state::SessionSetEntry;
use muxus_app::state::workspace_layout::ViewKind;
use muxus_store::prefs::monitor as stored;
use muxus_store::prefs::state::PrefsState;
use muxus_ui::gpui_kit::{AnyView, AppContext, Context, Entity, Subscription, Window};

use crate::ui::prompts::{PromptReply, SessionPrompt};
use crate::ui::shell::AppShell;
use crate::ui::sidebar_menus::NewOn;

/// The monitors of a window's monitor tabs.
#[derive(Default)]
pub struct MonitorTabs {
    views: HashMap<String, MonitorTabView>,
    /// How many sign-in questions the monitors' own connections asked: each waits under a
    /// name of its own.
    questions: u64,
}

struct MonitorTabView {
    view: Entity<HostMonitorView>,
    /// The hosts of the sidebar as the monitor was last told them.
    catalog: Option<Catalog>,
    _subscription: Subscription,
}

/// The monitor's preferences as the window keeps them (`monitorColumns`, `monitorSort`,
/// `monitorIntervalMs`, `monitorKeptHosts`).
fn monitor_prefs(prefs: &PrefsState) -> MonitorPrefs {
    MonitorPrefs {
        columns: prefs
            .monitor_columns
            .iter()
            .filter_map(|column| MonitorColumn::parse(column.id()))
            .collect(),
        sort: MonitorSort {
            key: MonitorSortKey::parse(prefs.monitor_sort.key.id()).unwrap_or_default(),
            descending: prefs.monitor_sort.descending,
        },
        interval_ms: prefs.monitor_interval_ms as u32,
        kept_hosts: prefs.monitor_kept_hosts.clone(),
    }
}

/// Keep what the user changed in the monitor.
fn keep_monitor_prefs(prefs: &mut PrefsState, monitor: &MonitorPrefs) {
    prefs.monitor_columns = monitor
        .columns
        .iter()
        .filter_map(|column| stored::MonitorColumn::parse(column.id()))
        .collect();
    prefs.monitor_sort = stored::MonitorSort {
        key: stored::MonitorSortKey::parse(monitor.sort.key.id()).unwrap_or_default(),
        descending: monitor.sort.descending,
    };
    prefs.monitor_interval_ms = f64::from(monitor.interval_ms);
    prefs.monitor_kept_hosts = monitor.kept_hosts.clone();
}

/// The sign-in questions of the monitor of tab `tab_id` are queued under keys that begin
/// with this.
fn monitor_prompts(tab_id: &str) -> String {
    format!("monitor:{tab_id}:")
}

fn monitor_catalog(catalog: &Catalog) -> MonitorCatalog {
    MonitorCatalog {
        ssh_hosts: catalog.ssh.hosts.clone(),
        saved_profiles: catalog.profiles.clone(),
        files: catalog.ssh.files.clone(),
        root_file: (!catalog.ssh.path.is_empty()).then(|| catalog.ssh.path.clone()),
    }
}

impl AppShell {
    /// Keep a monitor for every monitor tab and tell each what it reads of its window.
    /// `in_view` are the tabs on screen: a monitor nobody looks at reads nothing, and its
    /// rows keep their last values. Without a backend there is nothing to read.
    pub(crate) fn sync_monitor_tabs(
        &mut self,
        in_view: &HashSet<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let monitors: Vec<String> = self
            .tabs
            .tabs
            .iter()
            .filter(|tab| tab.view == Some(ViewKind::Monitor))
            .map(|tab| tab.id.clone())
            .collect();
        // A monitor that goes lets go of the connections it kept, and takes the sign-in
        // questions it still waits on with it (`useDialPrompts` in `HostMonitorViewImpl`).
        let gone: Vec<String> = self
            .canvas
            .monitor
            .views
            .keys()
            .filter(|tab_id| !monitors.contains(tab_id))
            .cloned()
            .collect();
        for tab_id in gone {
            self.canvas.monitor.views.remove(&tab_id);
            self.close_prompts_under(&monitor_prompts(&tab_id), cx);
        }
        if monitors.is_empty() {
            return;
        }
        let Some(backend) = self.data.backend() else {
            return;
        };
        // "Go to its tab" finds a host's session among these.
        let tabs: Vec<MonitorTab> = self
            .tabs
            .tabs
            .iter()
            .map(|tab| MonitorTab {
                id: tab.id.clone(),
                conn_id: tab.conn_id.clone(),
                plain_local: matches!(
                    &tab.profile,
                    Some(SessionProfile::Local(local)) if local.environment.is_none()
                ),
            })
            .collect();
        for tab_id in monitors {
            let input = MonitorInput {
                visible: self.window_visible && in_view.contains(&tab_id),
                prefs: monitor_prefs(&self.prefs),
                keepalive_seconds: self.prefs.ssh_keepalive_interval_seconds,
                tabs: tabs.clone(),
            };
            let kept = match self.canvas.monitor.views.get_mut(&tab_id) {
                Some(kept) => {
                    kept.view.update(cx, |view, cx| view.sync(input, cx));
                    kept
                }
                None => {
                    let view =
                        cx.new(|cx| HostMonitorView::new(backend.clone(), input, window, cx));
                    let subscription = cx.subscribe_in(
                        &view,
                        window,
                        |this, view, event: &HostMonitorEvent, _, cx| {
                            this.on_monitor_event(view, event, cx)
                        },
                    );
                    self.canvas
                        .monitor
                        .views
                        .entry(tab_id)
                        .or_insert(MonitorTabView {
                            view,
                            catalog: None,
                            _subscription: subscription,
                        })
                }
            };
            // The hosts of the sidebar name the monitor's rows, and say whom it may keep.
            if kept.catalog.as_ref() != Some(&self.catalog) {
                kept.catalog = Some(self.catalog.clone());
                let catalog = monitor_catalog(&self.catalog);
                kept.view
                    .update(cx, |view, cx| view.set_catalog(catalog, cx));
            }
        }
    }

    /// The monitor of a monitor tab, once there is one.
    pub(crate) fn monitor_tab_view(&self, tab_id: &str) -> Option<AnyView> {
        self.canvas
            .monitor
            .views
            .get(tab_id)
            .map(|kept| kept.view.clone().into())
    }

    #[cfg(test)]
    pub(crate) fn monitor_of(&self, tab_id: &str) -> Option<Entity<HostMonitorView>> {
        self.canvas
            .monitor
            .views
            .get(tab_id)
            .map(|kept| kept.view.clone())
    }

    /// What the monitor asks of its window.
    fn on_monitor_event(
        &mut self,
        view: &Entity<HostMonitorView>,
        event: &HostMonitorEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            // The view shows the change already; the window keeps it.
            HostMonitorEvent::PrefsChanged(prefs) => {
                keep_monitor_prefs(&mut self.prefs, prefs);
                self.prefs_changed(cx);
            }
            // "Go to its tab" (`activate`).
            HostMonitorEvent::ActivateTab(tab_id) => {
                self.tabs.activate(tab_id);
                self.tabs_changed(cx);
            }
            // `openLocalTerminal(undefined, { plain: true })`: the shell of this computer,
            // whatever new terminals are set to be.
            HostMonitorEvent::OpenLocalTerminal => self.open_plain_terminal(&NewOn::Local, cx),
            // `openSessionProfile(profile, row.label, row.color)`.
            HostMonitorEvent::OpenSession {
                profile,
                label,
                color,
            } => self.open_environment_session(
                SessionSetEntry {
                    profile: SessionProfile::Ssh(profile.clone()),
                    title: label.clone(),
                    color: color.clone(),
                },
                cx,
            ),
            // `showHostEnvironments`: the host's containers and virtual machines.
            HostMonitorEvent::ShowEnvironments(host) => {
                if let Some(hub) = self.environments_hub(cx) {
                    hub.update(cx, |hub, cx| hub.show_host(host.clone(), cx));
                }
            }
            // A connection the user started from the monitor asks in this window, under a
            // name that says which monitor's question it is.
            HostMonitorEvent::Prompt { prompt, reply } => {
                let monitors = &self.canvas.monitor.views;
                let tab_id = monitors
                    .iter()
                    .find(|(_, kept)| kept.view == *view)
                    .map(|(tab_id, _)| tab_id.clone())
                    .unwrap_or_default();
                self.canvas.monitor.questions += 1;
                let key = format!(
                    "{}{}",
                    monitor_prompts(&tab_id),
                    self.canvas.monitor.questions
                );
                let prompt = match prompt.clone() {
                    DialPrompt::Auth(info) => SessionPrompt::Auth(info),
                    DialPrompt::HostKey(challenge) => SessionPrompt::HostKey(challenge),
                };
                self.queue_prompt(key, prompt, Some(PromptReply::Tunnel(reply.clone())), cx);
            }
        }
    }
}
