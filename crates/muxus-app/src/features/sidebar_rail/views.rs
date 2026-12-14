//! The sidebar's views (`SidebarView`, `sidebarViewPatch` and the sidebar actions of
//! `client/src/state/ui.ts`). The rail switches the one panel beside it between the
//! hosts, the file browser, containers and VMs, and port forwarding; clicking the
//! icon of the view in front closes the panel and leaves the rail.
//!
//! The view is kept per window and never persisted, like the window's tabs, so each
//! window browses its own sessions. Asking for a view brings back a hidden sidebar,
//! which is a preference; the actions take it as `sidebar_collapsed`.

use crate::features::environments::hub::PanelScope;
use crate::features::forwarding::model::ForwardsSummary;

/// What the sidebar's panel shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SidebarView {
    #[default]
    Hosts,
    Files,
    Environments,
    Forwarding,
}

/// The rail's views, top to bottom. The connector finds its item by this order.
pub const SIDEBAR_VIEWS: [SidebarView; 4] = [
    SidebarView::Hosts,
    SidebarView::Files,
    SidebarView::Environments,
    SidebarView::Forwarding,
];

impl SidebarView {
    /// The view's place on the rail.
    pub fn index(self) -> usize {
        SIDEBAR_VIEWS
            .iter()
            .position(|view| *view == self)
            .unwrap_or(0)
    }

    pub fn label(self) -> &'static str {
        match self {
            SidebarView::Hosts => "Hosts",
            SidebarView::Files => "File browser",
            SidebarView::Environments => "Containers & VMs",
            SidebarView::Forwarding => "Port forwarding",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            SidebarView::Hosts => "DnsOutlined",
            SidebarView::Files => "FolderOutlined",
            SidebarView::Environments => "ViewInArOutlined",
            SidebarView::Forwarding => "SwapHorizOutlined",
        }
    }
}

/// The views' state in one window. `forwarding_open` and `environments` are kept in
/// step with the view here, so everything that reads them still answers "is that view
/// on screen" without knowing about the panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SidebarViews {
    /// The view in front.
    pub view: SidebarView,
    /// Whether the panel is open beside the rail; closed, the rail stands alone.
    pub panel_open: bool,
    /// The forwarding view is in front of the open panel.
    pub forwarding_open: bool,
    /// The containers view while it is in front of the open panel: every host found
    /// so far, or one host opened from its sidebar badge or menu.
    pub environments: PanelScope,
}

impl Default for SidebarViews {
    fn default() -> Self {
        Self {
            view: SidebarView::Hosts,
            panel_open: true,
            forwarding_open: false,
            environments: PanelScope::Closed,
        }
    }
}

impl SidebarViews {
    /// `sidebarViewPatch`: the one place the panel's view changes.
    fn patch(&mut self, view: SidebarView, open: bool, environments: Option<PanelScope>) {
        let shows_environments = open && view == SidebarView::Environments;
        let environments = if shows_environments {
            environments.unwrap_or_else(|| match &self.environments {
                PanelScope::Closed => PanelScope::All,
                scope => scope.clone(),
            })
        } else {
            PanelScope::Closed
        };
        self.view = view;
        self.panel_open = open;
        self.forwarding_open = open && view == SidebarView::Forwarding;
        self.environments = environments;
    }

    /// `showSidebarView`: open the panel on a view, bringing back a hidden sidebar.
    fn show(
        &mut self,
        sidebar_collapsed: &mut bool,
        view: SidebarView,
        environments: Option<PanelScope>,
    ) {
        *sidebar_collapsed = false;
        self.patch(view, true, environments);
    }

    /// Whether `view` is in front of the open panel.
    pub fn shows(&self, view: SidebarView) -> bool {
        self.panel_open && self.view == view
    }

    /// The view the open panel joins on the rail, if any.
    pub fn connected(&self) -> Option<SidebarView> {
        self.panel_open.then_some(self.view)
    }

    /// `setSidebarView`: bring a view to the front, opening the panel and a hidden
    /// sidebar for it.
    pub fn set_view(&mut self, sidebar_collapsed: &mut bool, view: SidebarView) {
        self.show(sidebar_collapsed, view, None);
    }

    /// `toggleSidebarView`, the rail's click: open the view, or close the panel when it
    /// is already in front.
    pub fn toggle_view(&mut self, sidebar_collapsed: &mut bool, view: SidebarView) {
        if self.shows(view) {
            self.patch(view, false, None);
        } else {
            self.show(sidebar_collapsed, view, None);
        }
    }

    /// `setSidebarPanelOpen`.
    pub fn set_panel_open(&mut self, sidebar_collapsed: &mut bool, open: bool) {
        if open {
            self.show(sidebar_collapsed, self.view, None);
        } else {
            self.patch(self.view, false, None);
        }
    }

    /// `setForwardingOpen`. Closing the view from its own control brings the hosts
    /// back rather than shutting the panel, the way putting the file browser away does.
    pub fn set_forwarding_open(&mut self, sidebar_collapsed: &mut bool, open: bool) {
        if open {
            self.show(sidebar_collapsed, SidebarView::Forwarding, None);
        } else if self.view == SidebarView::Forwarding {
            self.patch(SidebarView::Hosts, self.panel_open, None);
        }
    }

    /// `setEnvironmentsPanel`: open the containers view on `scope`, or put it away.
    pub fn set_environments_panel(&mut self, sidebar_collapsed: &mut bool, scope: PanelScope) {
        if scope.is_open() {
            self.show(sidebar_collapsed, SidebarView::Environments, Some(scope));
        } else if self.view == SidebarView::Environments {
            self.patch(SidebarView::Hosts, self.panel_open, None);
        }
    }
}

/// The rail's next view for an arrow, Home or End key; `None` for other keys.
pub fn rail_key_target(view: SidebarView, key: &str) -> Option<SidebarView> {
    let index = view.index();
    let count = SIDEBAR_VIEWS.len();
    let next = match key {
        "down" => (index + 1) % count,
        "up" => (index + count - 1) % count,
        "home" => 0,
        "end" => count - 1,
        _ => return None,
    };
    Some(SIDEBAR_VIEWS[next])
}

/// How a label carved out of the rail ends toward the item above or below it
/// (`RailCarveEnd`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CarveEnd {
    /// The rail's edge runs on past the item, and bends out around the label.
    Shoulder,
    /// The item on that side is joined to the panel. Its edge is the label's edge
    /// too: one line, and the join stays whole.
    Flat,
    /// The item stands at the end of the sheet beside the rail. There is no edge
    /// beyond it to bend, so the sheet's corner steps aside instead.
    Open,
}

/// A label carved beside the joined item ends flat on its edge instead of cutting into
/// it. `neighbor` is the rail index of the item on that side.
pub fn carve_end(neighbor: Option<usize>, connected: Option<SidebarView>) -> CarveEnd {
    match (neighbor, connected) {
        (Some(neighbor), Some(view)) if neighbor == view.index() => CarveEnd::Flat,
        _ => CarveEnd::Shoulder,
    }
}

/// `forwardingLabel`: the rail item's name, with what its forwards are doing.
pub fn forwarding_label(summary: &ForwardsSummary) -> String {
    let parts: Vec<String> = [
        (summary.active, "active"),
        (summary.starting, "starting"),
        (summary.interrupted, "interrupted"),
    ]
    .into_iter()
    .filter(|(count, _)| *count > 0)
    .map(|(count, word)| format!("{count} {word}"))
    .collect();
    if parts.is_empty() {
        "Port forwarding".into()
    } else {
        format!("Port forwarding · {}", parts.join(", "))
    }
}

/// The badge's text on the forwarding item: the count, `99+` past 99, nothing at 0.
pub fn forwards_badge(total: usize) -> Option<String> {
    match total {
        0 => None,
        1..=99 => Some(total.to_string()),
        _ => Some("99+".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh() -> (SidebarViews, bool) {
        (SidebarViews::default(), false)
    }

    #[test]
    fn opens_a_view_and_closes_the_panel_when_the_view_in_front_is_clicked_again() {
        let (mut ui, mut collapsed) = fresh();
        ui.toggle_view(&mut collapsed, SidebarView::Files);
        assert_eq!((ui.view, ui.panel_open), (SidebarView::Files, true));
        ui.toggle_view(&mut collapsed, SidebarView::Files);
        assert_eq!((ui.view, ui.panel_open), (SidebarView::Files, false));
        // The rail remembers the view: the same click brings it back.
        ui.toggle_view(&mut collapsed, SidebarView::Files);
        assert_eq!((ui.view, ui.panel_open), (SidebarView::Files, true));
    }

    #[test]
    fn switches_straight_to_another_view_without_closing_in_between() {
        let (mut ui, mut collapsed) = fresh();
        ui.toggle_view(&mut collapsed, SidebarView::Forwarding);
        ui.toggle_view(&mut collapsed, SidebarView::Environments);
        assert_eq!(
            ui,
            SidebarViews {
                view: SidebarView::Environments,
                panel_open: true,
                forwarding_open: false,
                environments: PanelScope::All,
            }
        );
    }

    #[test]
    fn keeps_forwarding_open_in_step_with_what_is_on_screen() {
        let (mut ui, mut collapsed) = fresh();
        ui.set_forwarding_open(&mut collapsed, true);
        assert_eq!(ui.view, SidebarView::Forwarding);
        assert!(ui.forwarding_open);
        ui.set_panel_open(&mut collapsed, false);
        assert!(!ui.forwarding_open);
        ui.set_panel_open(&mut collapsed, true);
        assert_eq!(ui.view, SidebarView::Forwarding);
        assert!(ui.forwarding_open);
    }

    #[test]
    fn brings_the_hosts_back_when_a_view_is_put_away_from_its_own_control() {
        let (mut ui, mut collapsed) = fresh();
        ui.set_forwarding_open(&mut collapsed, true);
        ui.set_forwarding_open(&mut collapsed, false);
        assert_eq!((ui.view, ui.panel_open), (SidebarView::Hosts, true));
        assert!(!ui.forwarding_open);

        ui.set_environments_panel(&mut collapsed, PanelScope::Host("ssh:web-01".into()));
        assert_eq!(ui.view, SidebarView::Environments);
        assert_eq!(ui.environments, PanelScope::Host("ssh:web-01".into()));
        ui.set_environments_panel(&mut collapsed, PanelScope::Closed);
        assert_eq!(ui.view, SidebarView::Hosts);
        assert_eq!(ui.environments, PanelScope::Closed);
    }

    #[test]
    fn leaves_another_view_alone_when_a_view_that_is_not_in_front_is_put_away() {
        let (mut ui, mut collapsed) = fresh();
        ui.set_view(&mut collapsed, SidebarView::Files);
        ui.set_forwarding_open(&mut collapsed, false);
        ui.set_environments_panel(&mut collapsed, PanelScope::Closed);
        assert_eq!((ui.view, ui.panel_open), (SidebarView::Files, true));
    }

    #[test]
    fn keeps_the_host_the_containers_view_is_narrowed_to_while_the_panel_closes_and_reopens() {
        let (mut ui, mut collapsed) = fresh();
        ui.set_environments_panel(&mut collapsed, PanelScope::Host("ssh:web-01".into()));
        ui.set_environments_panel(&mut collapsed, PanelScope::All);
        assert_eq!(ui.environments, PanelScope::All);
        ui.set_environments_panel(&mut collapsed, PanelScope::Host("ssh:db-01".into()));
        ui.toggle_view(&mut collapsed, SidebarView::Environments);
        assert!(!ui.panel_open);
        assert_eq!(ui.environments, PanelScope::Closed);
    }

    #[test]
    fn brings_a_hidden_sidebar_back_when_a_view_is_asked_for() {
        let mut ui = SidebarViews::default();
        let mut collapsed = true;
        ui.set_forwarding_open(&mut collapsed, true);
        assert!(!collapsed);

        let mut collapsed = true;
        ui.set_panel_open(&mut collapsed, false);
        assert!(collapsed);
    }

    #[test]
    fn arrow_keys_move_between_the_rail_views() {
        use SidebarView::*;
        assert_eq!(rail_key_target(Hosts, "down"), Some(Files));
        assert_eq!(rail_key_target(Forwarding, "down"), Some(Hosts));
        assert_eq!(rail_key_target(Hosts, "up"), Some(Forwarding));
        assert_eq!(rail_key_target(Environments, "home"), Some(Hosts));
        assert_eq!(rail_key_target(Hosts, "end"), Some(Forwarding));
        assert_eq!(rail_key_target(Hosts, "left"), None);
    }

    #[test]
    fn a_label_beside_the_joined_item_ends_flat() {
        let joined = Some(SidebarView::Files);
        assert_eq!(carve_end(Some(1), joined), CarveEnd::Flat);
        assert_eq!(carve_end(Some(2), joined), CarveEnd::Shoulder);
        assert_eq!(carve_end(Some(1), None), CarveEnd::Shoulder);
        assert_eq!(carve_end(None, joined), CarveEnd::Shoulder);
    }

    #[test]
    fn names_the_forwards_on_the_rail_and_counts_them_on_the_badge() {
        let none = ForwardsSummary::default();
        assert_eq!(forwarding_label(&none), "Port forwarding");
        let some = ForwardsSummary {
            total: 4,
            active: 2,
            starting: 1,
            interrupted: 1,
        };
        assert_eq!(
            forwarding_label(&some),
            "Port forwarding · 2 active, 1 starting, 1 interrupted"
        );
        assert_eq!(forwards_badge(0), None);
        assert_eq!(forwards_badge(7).as_deref(), Some("7"));
        assert_eq!(forwards_badge(120).as_deref(), Some("99+"));
    }
}
