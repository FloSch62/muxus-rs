//! tests/unit/client/tab-transfer.test.ts
//!
//! A tab reaches another window over a `BroadcastChannel`, named by a token in the
//! `DataTransfer` of the drag: both are the browser's. Ported is what the tests assert about
//! the store once the tab has arrived, `state::tab_transfer::{incoming_tab,
//! adopt_transferred_tab}`, and where a rejected drop ends
//! (`features::notices::tab_strip::should_detach_tab_drag`).
//!
//! Ported in part:
//! - `transfers an interrupted live tab and removes the source only after completion`: the tab
//!   as `receiveTabTransfer` adopts it, and that it does not complete the transfer itself.
//!   Claiming the tab from the source and the source's `complete` are left: BroadcastChannel.
//!
//! Not ported:
//! - `puts only the opaque transfer token in the drag payload`: the DataTransfer of an HTML
//!   drag.

use super::fixtures::*;
use crate::features::notices::tab_strip::{ScreenRect, should_detach_tab_drag};
use crate::state::tab_state::{TabStatus, TerminalTab};
use crate::state::tab_transfer::{TransferPlacement, adopt_transferred_tab, incoming_tab};
use crate::state::workspace_layout::{PaneDirection, PaneNode, SplitDirection, Tiling, ViewKind};

/// The tab a pane shows.
fn shown(node: &PaneNode) -> Option<&str> {
    node.as_pane()
        .and_then(|pane| pane.active_tab_id.as_deref())
}

// describe: cross-window tab transfer

#[test]
fn adopts_a_live_tab_where_it_is_dropped_keeps_pinned_tabs_first_and_ends_tiling() {
    let mut state = store();
    state.tiling = Some(Tiling::Columns);
    let existing_id = state.open(local(), "Existing");
    let incoming = TerminalTab {
        status: TabStatus::Connected,
        terminal_id: Some("terminal-live".into()),
        transfer_id: Some("transfer-live".into()),
        pinned: true,
        ..TerminalTab::fresh("tab-from-window", "", "Router", Some(ssh("router")))
    };

    assert!(adopt_transferred_tab(
        &mut state,
        incoming.clone(),
        "pane-test",
        Some(&existing_id),
        TransferPlacement::After,
    ));

    assert_eq!(
        ids(&state),
        ["tab-from-window".to_owned(), existing_id.clone()]
    );
    assert_eq!(state.tabs[0].pane_id, "pane-test");
    assert!(state.tabs[0].pinned);
    assert_eq!(state.active_id.as_deref(), Some("tab-from-window"));
    assert_eq!(state.tiling, None);
    assert!(!adopt_transferred_tab(
        &mut state,
        incoming,
        "pane-test",
        None,
        TransferPlacement::After,
    ));
}

#[test]
fn accepts_a_tab_dropped_beside_a_background_tab_on_the_shared_strip() {
    let mut state = grouped();
    let background = state.open(local(), "Local");
    let front = state.open(ssh("front"), "Front");
    let incoming = TerminalTab {
        id: "tab-from-window".into(),
        profile: Some(ssh("router")),
        title: "Router".into(),
        terminal_id: Some("live".into()),
        ..state
            .tabs
            .iter()
            .find(|tab| tab.profile.is_some())
            .expect("a session")
            .clone()
    };
    let pane_id = state.active_pane_id.clone();
    assert!(adopt_transferred_tab(
        &mut state,
        incoming.clone(),
        &pane_id,
        Some(&background),
        TransferPlacement::Before,
    ));
    assert_eq!(
        order(&state),
        [incoming.id.clone(), background.clone(), front.clone()]
    );
    assert_eq!(state.active_id.as_deref(), Some(incoming.id.as_str()));
    let root = state.root.clone();
    assert_eq!(shown(&root), Some(incoming.id.as_str()));
    let second = TerminalTab {
        id: "tab-left".into(),
        terminal_id: Some("live-2".into()),
        ..incoming.clone()
    };
    let pane_id = state.active_pane_id.clone();
    assert!(adopt_transferred_tab(
        &mut state,
        second.clone(),
        &pane_id,
        Some(&background),
        TransferPlacement::Side(PaneDirection::Left),
    ));
    let split = state.root.as_split().expect("a split");
    assert_eq!(split.direction, SplitDirection::Horizontal);
    assert_eq!(shown(&split.children[0]), Some(second.id.as_str()));
    assert_eq!(shown(&split.children[1]), Some(background.as_str()));
    state.activate(&incoming.id);
    assert_eq!(state.root, root);
    state.activate(&background);
    let stage = state
        .stage
        .as_ref()
        .and_then(PaneNode::as_split)
        .expect("a split on stage");
    assert_eq!(stage.children[0].id(), second.id);
    assert_eq!(stage.children[1].id(), background);
}

#[test]
fn joins_a_host_monitor_arriving_from_another_window_with_the_one_already_here() {
    let mut state = store();
    let incoming = TerminalTab {
        view: Some(ViewKind::Monitor),
        ..TerminalTab::fresh("monitor-from-window", "", "Host monitor", None)
    };

    // A window without a monitor takes the tab as it is.
    assert!(adopt_transferred_tab(
        &mut state,
        incoming.clone(),
        "pane-test",
        None,
        TransferPlacement::After,
    ));
    assert_eq!(state.tabs.len(), 1);
    assert_eq!(state.tabs[0].id, "monitor-from-window");
    assert_eq!(state.tabs[0].view, Some(ViewKind::Monitor));

    // A window that has one keeps a single monitor and shows it.
    let session_id = state.open(local(), "Shell");
    assert_eq!(state.active_id.as_deref(), Some(session_id.as_str()));
    assert!(adopt_transferred_tab(
        &mut state,
        TerminalTab {
            id: "second-monitor".into(),
            ..incoming.clone()
        },
        "pane-test",
        None,
        TransferPlacement::After,
    ));
    let monitors = state
        .tabs
        .iter()
        .filter(|tab| tab.view == Some(ViewKind::Monitor));
    assert_eq!(monitors.count(), 1);
    assert_eq!(state.active_id.as_deref(), Some("monitor-from-window"));

    // Another view is no duplicate of the monitor: the hosts tab arrives beside it.
    let hosts = TerminalTab {
        id: "hosts-from-window".into(),
        title: "Hosts".into(),
        view: Some(ViewKind::Hosts),
        ..incoming.clone()
    };
    assert!(adopt_transferred_tab(
        &mut state,
        hosts.clone(),
        "pane-test",
        None,
        TransferPlacement::After,
    ));
    assert!(adopt_transferred_tab(
        &mut state,
        TerminalTab {
            id: "second-hosts".into(),
            ..hosts
        },
        "pane-test",
        None,
        TransferPlacement::After,
    ));
    let mut views: Vec<&str> = state
        .tabs
        .iter()
        .filter_map(|tab| tab.view)
        .map(ViewKind::as_str)
        .collect();
    views.sort_unstable();
    assert_eq!(views, ["hosts", "monitor"]);
    assert_eq!(state.active_id.as_deref(), Some("hosts-from-window"));
}

#[test]
fn transfers_an_interrupted_live_tab_and_removes_the_source_only_after_completion() {
    let mut state = store();
    let tab = TerminalTab {
        status: TabStatus::Interrupted,
        terminal_id: Some("terminal-live".into()),
        ..TerminalTab::fresh("tab-live", "", "Router", Some(ssh("router")))
    };
    let transfer_id = "opaque-live-token";

    // `receiveTabTransfer`, once the source window has offered the tab.
    let (incoming, live) = incoming_tab(tab.clone(), transfer_id);
    assert!(adopt_transferred_tab(
        &mut state,
        incoming,
        "pane-test",
        None,
        TransferPlacement::After,
    ));
    let adopted = &state.tabs[0];
    assert_eq!(adopted.id, tab.id);
    assert_eq!(adopted.status, TabStatus::Interrupted);
    assert!(adopted.connect_on_mount);
    assert_eq!(adopted.transfer_id.as_deref(), Some(transfer_id));
    // A live tab is not completed on arrival: the source keeps it until the terminal here has
    // taken the session over and says so.
    assert!(live);
}

#[test]
fn detaches_rejected_drops_only_when_they_end_outside_the_source_window() {
    let bounds = ScreenRect {
        x: 100.,
        y: 50.,
        width: 800.,
        height: 600.,
    };
    // Nothing took the drop: its effect is `none`.
    let dropped = false;

    assert!(should_detach_tab_drag(dropped, 99., 300., bounds));
    assert!(should_detach_tab_drag(dropped, 900., 300., bounds));
    assert!(should_detach_tab_drag(dropped, 400., 650., bounds));
    assert!(!should_detach_tab_drag(dropped, 400., 300., bounds));
    // A strip took this one (`move`).
    assert!(!should_detach_tab_drag(true, 950., 300., bounds));
}
