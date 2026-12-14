//! The window's host monitor (`HostMonitorView` in `AppShell.tsx`): one view while a monitor
//! tab is open, fed the window's tabs and preferences on every frame, and what it asks of the
//! window (preferences, sessions, sign-in questions). Closing the tab drops the view, which
//! ends its readings and its own connections.

use muxus_app::features::forwarding::start::DialPrompt;
use muxus_app::features::host_monitor::HostMonitorViews;
use muxus_app::features::host_monitor::view::{
    HostMonitorEvent, HostMonitorView, MonitorInput, MonitorTab,
};
use muxus_app::model::SessionProfile;
use muxus_app::state::tabs::{TabStatus, TabView};
use muxus_app::state::workspace_layout::find_pane;
use muxus_core::host_monitor::{HostMonitorServerMessage, MonitoredHost, MonitoredHostKind};
use muxus_ui::gpui_kit::{AppContext, Context, Entity, Window};

use crate::ui::prompts::{PromptReply, SessionPrompt};
use crate::ui::shell::AppShell;

impl AppShell {
    /// Keep the monitor view in step with this window. Cheap when nothing changed; called on
    /// every frame of the window.
    pub fn sync_host_monitor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let window_id = window.window_handle().window_id();
        let Some(tab) = self
            .tabs
            .tabs
            .iter()
            .find(|tab| tab.view == Some(TabView::Monitor))
        else {
            HostMonitorViews::remove(cx, window_id);
            return;
        };
        // A monitor reads only while its tab is in front in its pane and the window shows.
        let shown = self.window_visible
            && find_pane(&self.tabs.root, &tab.pane_id)
                .is_some_and(|pane| pane.active_tab_id.as_deref() == Some(tab.id.as_str()));
        let input = MonitorInput {
            shown,
            columns: self.prefs.monitor_columns.clone(),
            sort: self.prefs.monitor_sort,
            interval_ms: self.prefs.monitor_interval_ms,
            kept_keys: self.prefs.monitor_kept_hosts.clone(),
            tabs: self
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
                .collect(),
            keepalive_seconds: self.prefs.ssh_keepalive_interval_seconds,
        };
        let view = match HostMonitorViews::get(cx, window_id) {
            Some(view) => view,
            None => self.new_host_monitor(window, cx),
        };
        if view.read(cx).catalog() != &self.catalog {
            let catalog = self.catalog.clone();
            view.update(cx, |view, cx| view.set_catalog(catalog, cx));
        }
        view.update(cx, |view, cx| view.set_input(input, cx));
        if self.data.backend().is_none() && self.data.demo_readings() {
            let hosts = self.demo_monitor_hosts();
            if view.read(cx).hosts() != hosts.as_slice() {
                view.update(cx, |view, cx| {
                    view.receive_fixed(demo_monitor_messages(hosts), cx)
                });
            }
        }
    }

    /// This computer and the host of every connected SSH tab, as the backend lists them.
    fn demo_monitor_hosts(&self) -> Vec<MonitoredHost> {
        let mut hosts = vec![MonitoredHost::local()];
        for tab in &self.tabs.tabs {
            let (Some(SessionProfile::Ssh(profile)), Some(conn_id), TabStatus::Connected) =
                (&tab.profile, &tab.conn_id, tab.status)
            else {
                continue;
            };
            let id = format!("ssh:{}", profile.target);
            if let Some(known) = hosts.iter_mut().find(|host| host.id == id) {
                known.conn_ids.push(conn_id.clone());
                continue;
            }
            let entry = self
                .catalog
                .ssh
                .hosts
                .iter()
                .find(|host| host.alias == profile.target);
            hosts.push(MonitoredHost {
                id,
                kind: MonitoredHostKind::Ssh,
                conn_ids: vec![conn_id.clone()],
                target: Some(profile.target.clone()),
                profile_id: profile.profile_id.clone(),
                use_config: None,
                host: entry.map(|entry| entry.resolved.hostname.clone()),
                port: entry.map(|entry| entry.resolved.port),
                user: entry.and_then(|entry| entry.resolved.user.clone()),
                system_open_ssh: None,
            });
        }
        hosts
    }

    fn new_host_monitor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<HostMonitorView> {
        let window_id = window.window_handle().window_id();
        let backend = self.data.backend();
        let view = cx.new(|cx| HostMonitorView::new(backend, window, cx));
        cx.subscribe_in(&view, window, |this, _, event: &HostMonitorEvent, _, cx| {
            this.on_host_monitor_event(event, cx)
        })
        .detach();
        cx.on_release(move |_, cx| {
            HostMonitorViews::remove(cx, window_id);
        })
        .detach();
        HostMonitorViews::insert(cx, window_id, view.clone());
        view
    }

    fn on_host_monitor_event(&mut self, event: &HostMonitorEvent, cx: &mut Context<Self>) {
        match event {
            HostMonitorEvent::Columns(columns) => {
                self.prefs.monitor_columns = columns.clone();
                self.prefs_changed(cx);
            }
            HostMonitorEvent::Sort(sort) => {
                self.prefs.monitor_sort = *sort;
                self.prefs_changed(cx);
            }
            HostMonitorEvent::Interval(interval_ms) => {
                self.prefs.monitor_interval_ms = *interval_ms;
                self.prefs_changed(cx);
            }
            HostMonitorEvent::Kept(keys) => {
                self.prefs.monitor_kept_hosts = keys.clone();
                self.prefs_changed(cx);
            }
            HostMonitorEvent::Activate(id) => {
                self.tabs.activate(id);
                self.tabs_changed(cx);
            }
            HostMonitorEvent::OpenLocal => self.open_local(None, cx),
            HostMonitorEvent::Open(entry) => self.open_environment_session(entry.clone(), cx),
            HostMonitorEvent::ShowEnvironments(host) => {
                if let Some(hub) = self.environments_hub(cx) {
                    let host = host.clone();
                    hub.update(cx, |hub, cx| hub.show_host(host, cx));
                }
            }
            HostMonitorEvent::Prompt { prompt, reply } => {
                let prompt = match prompt.clone() {
                    DialPrompt::Auth(info) => SessionPrompt::Auth(info),
                    DialPrompt::HostKey(challenge) => SessionPrompt::HostKey(challenge),
                };
                self.prompt_seq += 1;
                let key = format!("monitor-prompt:{}", self.prompt_seq);
                self.queue_prompt(key, prompt, Some(PromptReply::Tunnel(reply.clone())), cx);
            }
        }
    }
}

/// The host list and two readings of each host, a monitor interval apart, so rates show at
/// once (`fakeHostMonitor` in `hack/capture-fakes.mjs`).
fn demo_monitor_messages(hosts: Vec<MonitoredHost>) -> Vec<HostMonitorServerMessage> {
    use muxus_app::model::demo_readings::{
        DEMO_CLOCK_SECONDS, DEMO_INTERVAL_SECONDS, LOCAL, demo_host_stats, demo_latency_ms,
    };
    let names: Vec<(String, String)> = hosts
        .iter()
        .map(|host| {
            let name = host.target.clone().unwrap_or_else(|| LOCAL.to_string());
            (host.id.clone(), name)
        })
        .collect();
    let mut messages = vec![HostMonitorServerMessage::Hosts { hosts }];
    for t in [
        DEMO_CLOCK_SECONDS - DEMO_INTERVAL_SECONDS,
        DEMO_CLOCK_SECONDS,
    ] {
        for (id, name) in &names {
            messages.push(HostMonitorServerMessage::Sample {
                id: id.clone(),
                sampled_at: (t * 1000.) as i64,
                sample: demo_host_stats(name, t),
                latency_ms: demo_latency_ms(name),
            });
        }
    }
    messages
}
