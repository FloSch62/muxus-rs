//! The body of a tab that shows a view of Muxus itself instead of a session:
//! the host monitor or the hosts tab.

use muxus_app::features::host_monitor;
use muxus_app::state::tabs::{TabView, TerminalTab};
use muxus_ui::gpui_kit::{AnyElement, IntoElement, div};
use muxus_ui::theme::Theme;

/// The body a view tab draws in its pane, straight on the sheet (no session frame).
pub fn render_view_tab(tab: &TerminalTab, view: TabView, theme: &Theme) -> AnyElement {
    match view {
        TabView::Monitor => host_monitor::render(&tab.title, theme),
        // The pane draws the hosts tab from its live view (`AppShell::hosts_view`).
        TabView::Hosts => div().into_any_element(),
    }
}

/// The strip icon of a view tab (`viewTabIcon`).
pub fn view_tab_icon(view: TabView) -> &'static str {
    match view {
        TabView::Monitor => "MonitorHeartOutlined",
        TabView::Hosts => "GridViewOutlined",
    }
}

/// What a view tab's status icon says on hover (`tabStatusLabel`).
pub fn view_tab_status(view: TabView) -> &'static str {
    match view {
        TabView::Monitor => "Statistics of every connected host",
        TabView::Hosts => "Every saved host",
    }
}
