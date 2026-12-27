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
//!
//! `MUXUS_SCENE_WSL=1` beside any scene makes the computer one with WSL, wherever the scene
//! runs: Ubuntu is kept running, Debian is stopped and Containerlab, filed in Lab, runs for
//! two sessions of its own. `MUXUS_SCENE_WSL=pending` shows Debian being started.
//! `MUXUS_SCENE_WSL_ICON=<png>` gives Ubuntu that picture, as a distribution that ships one.

use base64::Engine as _;
use muxus_app::features::wsl::WslFeed;
use muxus_core::api::WslDistribution;
use muxus_store::prefs::state::{SidebarHostGrouping, SidebarHostView, WslHostPlacement};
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

/// `MUXUS_SCENE_WSL`: the distributions of a computer with WSL, as `how` says (see the
/// module docs), handed to the list every view of them reads.
pub(crate) fn seed_wsl(shell: &mut AppShell, how: &str, cx: &mut Context<AppShell>) {
    let picture = std::env::var_os("MUXUS_SCENE_WSL_ICON")
        .and_then(|path| std::fs::read(path).ok())
        .map(|bytes| {
            let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
            format!("data:image/png;base64,{encoded}")
        });
    let distribution = |name: &str, running: bool| WslDistribution {
        name: name.into(),
        is_default: false,
        running: Some(running),
        kept: None,
        sessions: None,
        icon: None,
    };
    let distributions = vec![
        WslDistribution {
            is_default: true,
            kept: Some(true),
            icon: picture,
            ..distribution("Ubuntu", true)
        },
        distribution("Debian", false),
        WslDistribution {
            sessions: Some(2),
            ..distribution("Containerlab", true)
        },
    ];
    shell.prefs.wsl_host_placement.insert(
        "wsl:containerlab".into(),
        WslHostPlacement {
            group: Some("Lab".into()),
            sort_order: None,
        },
    );
    shell.sync_sidebar_shells(cx);
    match WslFeed::global(cx) {
        Some(feed) => feed.update(cx, |feed, cx| feed.publish(distributions, cx)),
        // The demo has no backend to ask: the window is told directly.
        None => {
            shell.sidebar.update(cx, |sidebar, cx| {
                sidebar.set_wsl_distributions(distributions, cx)
            });
            shell.follow_wsl(cx);
            cx.notify();
        }
    }
    if how == "pending" {
        shell.sidebar.update(cx, |sidebar, cx| {
            sidebar.set_wsl_pending(["debian".to_string()].into(), cx)
        });
    }
}
