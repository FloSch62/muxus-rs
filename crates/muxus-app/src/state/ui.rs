//! What the sidebar's panel shows: the sidebar part of `client/src/state/ui.ts`.

/// What the sidebar's panel shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SidebarView {
    #[default]
    Hosts,
    Files,
    SourceControl,
    Environments,
    Forwarding,
}

impl SidebarView {
    pub fn as_str(self) -> &'static str {
        match self {
            SidebarView::Hosts => "hosts",
            SidebarView::Files => "files",
            SidebarView::SourceControl => "source-control",
            SidebarView::Environments => "environments",
            SidebarView::Forwarding => "forwarding",
        }
    }
}

/// The containers, clusters and VMs view: every host found so far, or one host.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EnvironmentsScope {
    pub host_key: Option<String>,
}

/// The sidebar of one window. Kept per window and never persisted, like the window's tabs, so
/// each window browses its own sessions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SidebarState {
    /// The sidebar view in front.
    pub sidebar_view: SidebarView,
    /// Whether the panel is open beside the rail; closed, the rail stands alone.
    pub sidebar_panel_open: bool,
    /// The forwarding view (saved tunnels + live forwards) is in front of the open sidebar
    /// panel. Follows `sidebar_view`; set it through the actions.
    pub forwarding_open: bool,
    /// The containers, clusters and VMs view while it is in front of the open sidebar panel.
    /// Follows `sidebar_view` like the above.
    pub environments_panel: Option<EnvironmentsScope>,
    /// Folder the hosts are narrowed to in the folder scope view; empty is every host.
    pub sidebar_scope_path: String,
}

impl Default for SidebarState {
    fn default() -> Self {
        Self {
            sidebar_view: SidebarView::Hosts,
            sidebar_panel_open: true,
            forwarding_open: false,
            environments_panel: None,
            sidebar_scope_path: String::new(),
        }
    }
}

/// Whether an action asked for a view, which also brings back a hidden sidebar: whoever
/// calls switches the `sidebarCollapsed` preference off for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShowsSidebar(pub bool);

impl SidebarState {
    /// The one place the panel's view changes. `forwarding_open` and `environments_panel` are
    /// kept in step here, so everything that reads them still answers "is that view on screen"
    /// without knowing about the panel.
    fn patch(&mut self, view: SidebarView, open: bool, environments: Option<EnvironmentsScope>) {
        self.sidebar_view = view;
        self.sidebar_panel_open = open;
        self.forwarding_open = open && view == SidebarView::Forwarding;
        self.environments_panel = if open && view == SidebarView::Environments {
            Some(environments.unwrap_or_else(|| self.environments_panel.take().unwrap_or_default()))
        } else {
            None
        };
    }

    /// Open the panel on a view. Asking for one also brings back a hidden sidebar.
    fn show(&mut self, view: SidebarView, environments: Option<EnvironmentsScope>) -> ShowsSidebar {
        self.patch(view, true, environments);
        ShowsSidebar(true)
    }

    /// Closing the view from its own control brings the hosts back rather than shutting the
    /// panel, the way putting the file browser away does.
    pub fn set_forwarding_open(&mut self, open: bool) -> ShowsSidebar {
        if open {
            return self.show(SidebarView::Forwarding, None);
        }
        if self.sidebar_view == SidebarView::Forwarding {
            self.patch(SidebarView::Hosts, self.sidebar_panel_open, None);
        }
        ShowsSidebar(false)
    }

    pub fn set_environments_panel(&mut self, scope: Option<EnvironmentsScope>) -> ShowsSidebar {
        if let Some(scope) = scope {
            return self.show(SidebarView::Environments, Some(scope));
        }
        if self.sidebar_view == SidebarView::Environments {
            self.patch(SidebarView::Hosts, self.sidebar_panel_open, None);
        }
        ShowsSidebar(false)
    }

    /// Bring a view to the front, opening the panel and a hidden sidebar for it.
    pub fn set_sidebar_view(&mut self, view: SidebarView) -> ShowsSidebar {
        self.show(view, None)
    }

    /// The rail's click: open the view, or close the panel when it is already in front.
    pub fn toggle_sidebar_view(&mut self, view: SidebarView) -> ShowsSidebar {
        if self.sidebar_panel_open && self.sidebar_view == view {
            self.patch(view, false, None);
            return ShowsSidebar(false);
        }
        self.show(view, None)
    }

    pub fn set_sidebar_panel_open(&mut self, open: bool) -> ShowsSidebar {
        if open {
            return self.show(self.sidebar_view, None);
        }
        self.patch(self.sidebar_view, false, None);
        ShowsSidebar(false)
    }

    pub fn set_sidebar_scope_path(&mut self, path: impl Into<String>) {
        self.sidebar_scope_path = path.into();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rail_opens_a_view_and_closes_the_panel_on_the_one_in_front() {
        let mut sidebar = SidebarState::default();
        assert_eq!(
            sidebar.toggle_sidebar_view(SidebarView::Hosts),
            ShowsSidebar(false)
        );
        assert!(!sidebar.sidebar_panel_open);
        assert_eq!(
            sidebar.toggle_sidebar_view(SidebarView::Forwarding),
            ShowsSidebar(true)
        );
        assert!(sidebar.sidebar_panel_open && sidebar.forwarding_open);
        assert_eq!(sidebar.sidebar_view, SidebarView::Forwarding);
    }

    #[test]
    fn closing_a_view_from_its_own_control_brings_the_hosts_back() {
        let mut sidebar = SidebarState::default();
        let scope = EnvironmentsScope {
            host_key: Some("ssh:lab".into()),
        };
        sidebar.set_environments_panel(Some(scope.clone()));
        assert_eq!(sidebar.environments_panel, Some(scope.clone()));
        // The panel closed keeps the view, and says it is not on screen.
        sidebar.set_sidebar_panel_open(false);
        assert_eq!(sidebar.sidebar_view, SidebarView::Environments);
        assert_eq!(sidebar.environments_panel, None);
        sidebar.set_sidebar_panel_open(true);
        assert_eq!(
            sidebar.environments_panel,
            Some(EnvironmentsScope::default())
        );
        sidebar.set_environments_panel(None);
        assert_eq!(sidebar.sidebar_view, SidebarView::Hosts);
        assert!(sidebar.sidebar_panel_open);
        // Closing a view that is not in front changes nothing.
        sidebar.set_sidebar_view(SidebarView::Files);
        sidebar.set_forwarding_open(false);
        assert_eq!(sidebar.sidebar_view, SidebarView::Files);
    }
}
