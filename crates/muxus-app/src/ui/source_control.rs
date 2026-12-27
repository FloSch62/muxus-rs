//! Source control in the window (`components/SourceControlPanel.tsx`, as
//! `layout/Sidebar.tsx` and `components/ToolPane.tsx` mount it): the hub that follows this
//! window's sessions, the sidebar's view of it under the title row every panel opens with,
//! the count on the rail's item, and what the hub asks of the window. A tab's tool pane has
//! a view of its own on the same hub (`ui::tool_pane`).

use muxus_app::features::source_control::hub::{
    HubInput, PrefsChange, SourceControlEvent, SourceControlHub,
};
use muxus_app::features::source_control::model::ScopeTab;
use muxus_app::features::source_control::panel::{SourceControlPanel, TITLE, source_control_panel};
use muxus_app::model::Catalog;
use muxus_app::state::sidebar_rail::view_meta;
use muxus_app::state::ui::SidebarView;
use muxus_app::state::window_prefs;
use muxus_ui::gpui_kit::{AnyElement, AppContext, Context, Entity, Subscription};

use crate::ui::panels::{headed_panel, title_row};
use crate::ui::shell::AppShell;

/// One window's hub and the sidebar's view of it.
pub struct SourceControlMount {
    pub(crate) hub: Entity<SourceControlHub>,
    /// The sidebar's view, made when it first comes to the front and kept behind the
    /// others from then on (`sourceControlOpened`).
    panel: Option<Entity<SourceControlPanel>>,
    _subscriptions: Vec<Subscription>,
}

impl AppShell {
    /// This window's hub, made on first use (`None` without a backend).
    pub fn source_control_hub(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<Entity<SourceControlHub>> {
        if let Some(mount) = &self.panels.source_control {
            return Some(mount.hub.clone());
        }
        let backend = self.panels_backend()?;
        let hub = cx.new(|_| SourceControlHub::new(backend));
        let subscriptions = vec![
            // The rail's item counts the changed files (`useSourceControlCount`): a reading
            // that arrives draws the window again.
            cx.observe(&hub, |this, hub, cx| {
                let count = hub.read(cx).count();
                if this.panels.source_control_count != count {
                    this.panels.source_control_count = count;
                    cx.notify();
                }
            }),
            cx.subscribe(&hub, |this, _, event: &SourceControlEvent, cx| {
                this.on_source_control_event(event, cx)
            }),
        ];
        // A host's own choice is known from the hosts, once they are read.
        if self.panels.catalog_loaded {
            let catalog = self.catalog.clone();
            hub.update(cx, |hub, cx| {
                hub.set_catalog(catalog.ssh.hosts, catalog.profiles, cx)
            });
        }
        self.panels.source_control = Some(SourceControlMount {
            hub: hub.clone(),
            panel: None,
            _subscriptions: subscriptions,
        });
        Some(hub)
    }

    /// Keep the hub up to date with this window's tabs, the tab in front, the focus and the
    /// four `sourceControl*` preferences, and tell the sidebar's view whether it is looked
    /// at. Cheap when nothing changed; called on every frame of the window.
    pub fn sync_source_control(&mut self, cx: &mut Context<Self>) {
        let Some(hub) = self.source_control_hub(cx) else {
            return;
        };
        let input = HubInput {
            tabs: self.tabs.tabs.iter().map(ScopeTab::of).collect(),
            active_tab: self.tabs.active_id.clone(),
            enabled: window_prefs::source_control_enabled(&self.prefs),
            remote: self.prefs.source_control_remote,
            refresh_seconds: self.prefs.source_control_refresh_seconds,
            off_hosts: self.prefs.source_control_off_hosts.clone(),
            windows: cfg!(windows),
            focused: self.window_active,
        };
        hub.update(cx, |hub, cx| hub.sync(input, cx));
        // What the hub says while the window is drawn reaches no observer, so the count of
        // the session it follows now is read here, before the rail is drawn with it.
        self.panels.source_control_count = hub.read(cx).count();
        // `shown={panelOpen && view === 'source-control'}`: behind another view, in a closed
        // panel or in a sidebar that is put away, the view reads nothing.
        let shown = self.source_control_in_front();
        if let Some(panel) = self
            .panels
            .source_control
            .as_ref()
            .and_then(|mount| mount.panel.clone())
        {
            panel.update(cx, |panel, cx| panel.set_shown(shown, cx));
        }
    }

    /// Whether the sidebar shows the Source control view.
    fn source_control_in_front(&self) -> bool {
        self.show_sidebar()
            && self.rail.sidebar.sidebar_panel_open
            && self.sidebar_view() == SidebarView::SourceControl
    }

    /// The sidebar's hosts were (re)loaded.
    pub fn source_control_catalog_loaded(&mut self, catalog: &Catalog, cx: &mut Context<Self>) {
        self.panels.catalog_loaded = true;
        let Some(hub) = self.source_control_hub(cx) else {
            return;
        };
        let catalog = catalog.clone();
        hub.update(cx, |hub, cx| {
            hub.set_catalog(catalog.ssh.hosts, catalog.profiles, cx)
        });
    }

    /// The changed files of the session the window follows, for the rail's item.
    pub fn source_control_count(&self) -> usize {
        self.panels.source_control_count
    }

    /// What the hub asks of its window.
    fn on_source_control_event(&mut self, event: &SourceControlEvent, cx: &mut Context<Self>) {
        match event {
            // `openEditor` then `activate`: the file or the comparison opens beside the
            // session's files, and the session comes to the front.
            SourceControlEvent::OpenEditor {
                tab_id,
                path,
                preview,
            } => self.open_editor_file(tab_id, path, *preview, None, cx),
            SourceControlEvent::Prefs(PrefsChange { off_hosts, remote }) => {
                if let Some(off_hosts) = off_hosts {
                    self.prefs.source_control_off_hosts = off_hosts.clone();
                }
                if let Some(remote) = remote {
                    self.prefs.source_control_remote = *remote;
                }
                self.prefs_changed(cx);
            }
            // A host's own choice was written with the host: the hosts are read again.
            SourceControlEvent::HostsChanged => self.load_catalog(cx),
        }
    }

    /// The Source control view of the sidebar (`SourceControlPanel` in `Sidebar.tsx`): the
    /// Git repositories of the folders the session in front is in, under the panel's title
    /// row. `None` in a window without a backend.
    pub fn render_source_control_panel(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let hub = self.source_control_hub(cx)?;
        let mount = self.panels.source_control.as_mut()?;
        let panel = match &mount.panel {
            Some(panel) => panel.clone(),
            None => {
                let panel = source_control_panel(hub, cx);
                mount.panel = Some(panel.clone());
                panel
            }
        };
        let shown = self.source_control_in_front();
        let actions = panel.update(cx, |panel, cx| {
            panel.set_shown(shown, cx);
            panel.header_actions(cx)
        });
        Some(headed_panel(
            title_row(view_meta(SidebarView::SourceControl).icon, TITLE, actions),
            panel,
        ))
    }

    /// The sidebar's Source control view, once it is made.
    #[cfg(test)]
    pub(crate) fn source_control_view(&self) -> Option<Entity<SourceControlPanel>> {
        self.panels
            .source_control
            .as_ref()
            .and_then(|mount| mount.panel.clone())
    }
}
