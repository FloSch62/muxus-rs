//! A tab that arrives from another window: the store side of `client/src/tab-transfer.ts`.

use super::tab_canvas::{insert_into_pane, tab_view_of};
use super::tab_state::{Edge, TabStatus, TabsState, TerminalTab};
use super::tab_views::{Home, NewViewPlace};
use super::workspace_layout::{PaneDirection, ViewSide, find_pane};
use crate::model::SessionProfile;

/// Where a tab from another window is put (`TransferPlacement`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TransferPlacement {
    Before,
    #[default]
    After,
    Center,
    Side(PaneDirection),
    Edge(PaneDirection),
    /// In a new tab view at a side of the window.
    View(ViewSide),
}

/// Whether a session is a terminal (`isTerminalProfile`): a shell or a console, which can be
/// handed over live.
fn is_terminal_profile(profile: &SessionProfile) -> bool {
    matches!(
        profile,
        SessionProfile::Local(_)
            | SessionProfile::Ssh(_)
            | SessionProfile::Telnet(_)
            | SessionProfile::Serial(_)
    )
}

/// The tab as it arrives (`receiveTabTransfer`), and whether its session comes along live. A
/// remote desktop or management session cannot be handed over live; it reconnects here, and
/// so does a tool.
pub fn incoming_tab(mut offered: TerminalTab, transfer_id: &str) -> (TerminalTab, bool) {
    let Some(profile) = &offered.profile else {
        offered.transfer_id = None;
        return (offered, false);
    };
    let live = offered
        .terminal_id
        .as_deref()
        .is_some_and(|id| !id.is_empty());
    let running = offered.status != TabStatus::Closed;
    let reconnect_desktop = !is_terminal_profile(profile) && running;
    let reconnect_tool = offered.tool.is_some() && running;
    offered.restored = true;
    offered.connect_on_mount = live || reconnect_desktop || reconnect_tool;
    if reconnect_tool {
        offered.conn_id = None;
        offered.status = TabStatus::Connecting;
    }
    offered.transfer_id = live.then(|| transfer_id.to_owned());
    (offered, live)
}

/// `adoptTransferredTab`: take a tab of another window into this one, at the place it was
/// dropped. False where it has no place here.
pub fn adopt_transferred_tab(
    state: &mut TabsState,
    tab: TerminalTab,
    pane_id: &str,
    target_id: Option<&str>,
    placement: TransferPlacement,
) -> bool {
    // A window shows each view of Muxus once: one arriving from another window joins the one
    // that is already here.
    if let Some(view) = tab.view
        && let Some(present) = state
            .tabs
            .iter()
            .find(|candidate| candidate.view == Some(view))
            .map(|present| present.id.clone())
    {
        state.activate(&present);
        return true;
    }
    let grouped = state.groups.is_some();
    if state.tab(&tab.id).is_some()
        || find_pane(&state.root, pane_id).is_none()
        || target_id.is_some_and(|target| {
            !state.tabs.iter().any(|candidate| {
                candidate.id == target && (grouped || candidate.pane_id == pane_id)
            })
        })
    {
        return false;
    }
    let id = tab.id.clone();
    if grouped {
        // Capture the destination before adoption brings the new tab to the front.
        let target = target_id.map(str::to_owned).or_else(|| {
            find_pane(&state.root, pane_id).and_then(|pane| pane.active_tab_id.clone())
        });
        // It arrives in the tab view it was dropped on, or in one of its own at a side of the
        // window.
        let home = match placement {
            TransferPlacement::View(side) => Some(Home::Place(NewViewPlace::Edge(side))),
            _ => target
                .as_deref()
                .and_then(|target| tab_view_of(state, target))
                .map(|view| Home::View(view.id.clone())),
        };
        let mut tabs = state.tabs.clone();
        tabs.push(TerminalTab {
            pane_id: pane_id.to_owned(),
            ..tab
        });
        state.adopt_tab(tabs, &id, home);
        match (placement, target) {
            (TransferPlacement::Before, _) | (TransferPlacement::After, _) => {
                if let Some(target_id) = target_id {
                    let edge = if placement == TransferPlacement::Before {
                        Edge::Before
                    } else {
                        Edge::After
                    };
                    state.reorder_tab(&id, target_id, edge);
                }
            }
            (TransferPlacement::Center, Some(target)) => state.fill_pane(&id, &target, None, false),
            (TransferPlacement::Side(direction), Some(target)) => {
                state.fill_pane(&id, &target, Some(direction), false);
            }
            (TransferPlacement::Edge(direction), Some(target)) => {
                state.fill_pane(&id, &target, Some(direction), true);
            }
            _ => {}
        }
        return true;
    }
    let destination = match placement {
        TransferPlacement::Side(direction) => match state.split(pane_id, direction) {
            Some(pane) => pane,
            None => return false,
        },
        _ => pane_id.to_owned(),
    };
    let edge = if placement == TransferPlacement::Before {
        Edge::Before
    } else {
        Edge::After
    };
    let adopted = TerminalTab {
        pane_id: destination.clone(),
        ..tab
    };
    let tabs = insert_into_pane(&state.tabs, &adopted, &destination, target_id, edge);
    state.adopt_tab(tabs, &id, None);
    true
}
