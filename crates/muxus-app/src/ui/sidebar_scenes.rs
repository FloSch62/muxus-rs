//! Scenes of the Hosts panel beside the documentation's picture (`MUXUS_SCENE=sidebar`),
//! for comparing its other layouts by eye:
//!
//! - `sidebar-list`: the flat list, grouped by when the hosts were last used.
//! - `sidebar-names`: the flat list from A to Z.
//! - `sidebar-kinds`: the flat list by kind.
//! - `sidebar-scope`: one folder at a time, inside Production.
//! - `sidebar-active`: the tree narrowed to the hosts something runs on.
//!
//! Each is the `sidebar` scene with the panel set up differently.

use muxus_store::prefs::state::{SidebarHostGrouping, SidebarHostView};
use muxus_ui::gpui_kit::Context;

use crate::ui::shell::AppShell;

/// Set the panel up for `scene`.
pub(crate) fn set_up(shell: &mut AppShell, scene: &str, cx: &mut Context<AppShell>) {
    let (view, grouping) = match scene {
        "sidebar-list" => (SidebarHostView::List, SidebarHostGrouping::Recent),
        "sidebar-names" => (SidebarHostView::List, SidebarHostGrouping::Name),
        "sidebar-kinds" => (SidebarHostView::List, SidebarHostGrouping::Kind),
        "sidebar-scope" => (SidebarHostView::Scope, SidebarHostGrouping::Recent),
        _ => (SidebarHostView::Tree, SidebarHostGrouping::Recent),
    };
    shell.prefs.sidebar_host_view = view;
    shell.prefs.sidebar_host_grouping = grouping;
    shell.sidebar.update(cx, |sidebar, cx| {
        sidebar.set_host_layout(view, grouping, cx);
        match scene {
            "sidebar-scope" => sidebar.set_scope_path("Production", cx),
            "sidebar-active" => sidebar.toggle_active_only(cx),
            _ => {}
        }
    });
}
