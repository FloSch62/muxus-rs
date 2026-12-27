//! Where what is dragged over the canvas lands: `client/src/canvas-drop.ts`.
//!
//! Everything that can be dragged onto the canvas lands by the same rules: a tab from the
//! strip, a pane by its heading, hosts from the sidebar or the hosts tab, and what the rail
//! opens. A side of a pane splits that pane, the middle of a pane is the pane's own place, and
//! a side of what a tab view shows is beside everything on screen there. The left and the
//! right side of the window are where one more tab view opens.

use std::time::Instant;

use super::pane_actions::{ToolSource, choose_pane, open_tool, tools_of};
use super::session_actions::{AsNewTerminal, LaunchGuard, OpenOptions, connect_managed_host_as};
use super::tab_canvas::{can_place_tab_beside, tab_view_of};
use super::tab_state::{Edge, TabsState, TerminalTab};
use super::tab_views::{
    NewViewPlace, TabViewPlace, can_add_tab_view, can_move_to_new_view, new_view_share,
    view_of_pane,
};
use super::workspace_layout::{
    DropMargin, DropZone, LayoutRect, PaneDirection, PaneNode, PaneTool, ViewKind, ViewPart,
    ViewSide, drop_zone_at, edge_rect, find_pane, flatten_pane_layout, half_rect, remove_pane,
    view_part_of, view_parts,
};
use crate::hosts::ManagedHost;

/// A rail icon can open a tool of the host at the drop or a view of Muxus itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RailDrag {
    Files,
    Ports,
    Git,
    Workloads,
    Monitor,
    Pane,
}

impl RailDrag {
    /// The tool of a host the icon stands for.
    pub fn tool(self) -> Option<PaneTool> {
        Some(match self {
            RailDrag::Files => PaneTool::Files,
            RailDrag::Ports => PaneTool::Ports,
            RailDrag::Git => PaneTool::Git,
            RailDrag::Workloads => PaneTool::Workloads,
            RailDrag::Monitor | RailDrag::Pane => return None,
        })
    }
}

/// What is being dragged, when it is something the canvas takes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CanvasDrag {
    /// A tab of this window.
    Tab {
        tab_id: String,
        transfer_id: String,
    },
    /// A tab of another window.
    External {
        transfer_id: Option<String>,
    },
    /// A session out of a list, which has no tab yet.
    Session,
    Hosts,
    Rail(RailDrag),
}

/// Whether a drop moves what is dragged or leaves it where it was.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DropKind {
    Move,
    Copy,
}

/// A place to drop, and what dropping there is called where the place alone does not say it.
#[derive(Clone, Debug, PartialEq)]
pub struct CanvasAim {
    pub zone: DropZone,
    /// Name the action as well as highlighting its destination.
    pub label: Option<String>,
    pub effect: DropKind,
}

const WHOLE: LayoutRect = LayoutRect {
    x: 0.0,
    y: 0.0,
    width: 1.0,
    height: 1.0,
};

/// The parts of the canvas there is to drop on: one for each tab view, or the whole of it.
fn parts_of(state: &TabsState) -> Vec<ViewPart<'_>> {
    if state.groups.is_some() {
        view_parts(&state.root)
    } else {
        vec![ViewPart {
            node: &state.root,
            rect: WHOLE,
        }]
    }
}

/// The part of the canvas a pane is in.
fn part_of<'a>(state: &'a TabsState, pane_id: &str) -> ViewPart<'a> {
    if state.groups.is_some() {
        view_part_of(&state.root, pane_id)
    } else {
        ViewPart {
            node: &state.root,
            rect: WHOLE,
        }
    }
}

/// A place within a part of the canvas, in the proportions of the whole canvas.
fn within_area(rect: LayoutRect, area: LayoutRect) -> LayoutRect {
    LayoutRect {
        x: area.x + rect.x * area.width,
        y: area.y + rect.y * area.height,
        width: rect.width * area.width,
        height: rect.height * area.height,
    }
}

/// The room a new tab view would have at a side of the window: an even share, or the room of
/// the tab view a tab takes along because it is alone in it.
pub fn new_view_rect(state: &TabsState, side: ViewSide, tab_id: Option<&str>) -> LayoutRect {
    let own = tab_id.and_then(|id| tab_view_of(state, id));
    let share = match own {
        Some(own) if own.groups.len() == 1 => own.share,
        _ => new_view_share(&state.tab_views),
    };
    LayoutRect {
        x: if side == ViewSide::Left {
            0.0
        } else {
            1.0 - share
        },
        y: 0.0,
        width: share,
        height: 1.0,
    }
}

/// Whether what is dragged can have a tab view of its own at a side of the window.
pub fn offers_tab_view(state: &TabsState, drag: &CanvasDrag, side: ViewSide) -> bool {
    if state.groups.is_none() {
        return false;
    }
    match drag {
        CanvasDrag::Tab { tab_id, .. } => {
            can_move_to_new_view(&state.tab_views, tab_id, &TabViewPlace::Edge(side))
        }
        // A pane that asks what to show is added beside a session, which a new tab view has
        // none of.
        _ => can_add_tab_view(&state.tab_views) && *drag != CanvasDrag::Rail(RailDrag::Pane),
    }
}

/// The place a point of the canvas stands for. Each tab view has the places of its own panes,
/// as `drop_zone_at` finds them. A band along the left and the right border of the window is
/// where one more tab view opens, where `offered` says one can. `margin` is the width of that
/// band, and of the one along the border of what a tab view shows, in the canvas's own
/// proportions.
pub fn canvas_zone_at(
    state: &TabsState,
    x: f64,
    y: f64,
    margin: Option<DropMargin>,
    heading: Option<&str>,
    offered: Option<&dyn Fn(ViewSide) -> bool>,
    tab_id: Option<&str>,
) -> Option<DropZone> {
    if state.groups.is_some()
        && let Some(margin) = margin
        && let Some(offered) = offered
    {
        let side = if x < margin.x {
            Some(ViewSide::Left)
        } else if x > 1.0 - margin.x {
            Some(ViewSide::Right)
        } else {
            None
        };
        if let Some(side) = side
            && offered(side)
        {
            return Some(DropZone::View {
                side,
                rect: new_view_rect(state, side, tab_id),
            });
        }
    }
    let parts = parts_of(state);
    let index = parts
        .iter()
        .position(|part| x >= part.rect.x && x <= part.rect.x + part.rect.width)
        .unwrap_or(0);
    let part = &parts[index];
    // A pane that fills its tab view is all there is to drop on there.
    let zoomed = state
        .zoomed_pane_id
        .as_deref()
        .and_then(|zoomed| find_pane(part.node, zoomed))
        .map(|pane| PaneNode::Pane(pane.clone()));
    let shown = zoomed.as_ref().unwrap_or(part.node);
    let zone = drop_zone_at(
        shown,
        (x - part.rect.x) / part.rect.width,
        (y - part.rect.y) / part.rect.height,
        margin.map(|margin| DropMargin {
            x: margin.x / part.rect.width,
            y: margin.y / part.rect.height,
        }),
        heading,
    )?;
    let rect = within_area(zone.rect(), part.rect);
    Some(match zone.in_rect(rect) {
        DropZone::Edge {
            direction, rect, ..
        } => DropZone::Edge {
            direction,
            rect,
            view: Some(index),
        },
        zone => zone,
    })
}

/// The tab a pane shows.
fn pane_tab<'a>(state: &'a TabsState, pane_id: &str) -> Option<&'a TerminalTab> {
    let shown = find_pane(&state.root, pane_id)?.active_tab_id.as_deref()?;
    state.tab(shown)
}

/// The tab a place holds: the one its pane shows. A side of a tab view or of the window holds
/// none.
fn tab_at<'a>(state: &'a TabsState, zone: &DropZone) -> Option<&'a TerminalTab> {
    match zone {
        DropZone::Edge { .. } | DropZone::View { .. } => None,
        DropZone::Side { pane_id, .. } | DropZone::Center { pane_id, .. } => {
            pane_tab(state, pane_id)
        }
    }
}

/// The part of the canvas a place is in.
fn part_at<'a>(state: &'a TabsState, zone: &DropZone) -> Option<ViewPart<'a>> {
    match zone {
        DropZone::View { .. } => None,
        DropZone::Edge { view, .. } => parts_of(state).into_iter().nth(view.unwrap_or(0)),
        DropZone::Side { pane_id, .. } | DropZone::Center { pane_id, .. } => {
            Some(part_of(state, pane_id))
        }
    }
}

/// The tab in front in the tab view a place is in: what a drop at a side of that view stands
/// beside.
fn front_at(state: &TabsState, zone: &DropZone) -> Option<String> {
    let DropZone::Edge { view, .. } = zone else {
        return state.active_id.clone();
    };
    view.and_then(|view| state.tab_views.get(view))
        .map(|view| view.front.clone())
        .or_else(|| state.active_id.clone())
}

/// What opens joins the tab view it was dropped on: that view takes the focus first.
fn enter_view(state: &mut TabsState, zone: &DropZone) {
    if state.groups.is_none() {
        return;
    }
    let view = match zone {
        DropZone::View { .. } => return,
        DropZone::Edge { view, .. } => view.and_then(|view| state.tab_views.get(view)),
        DropZone::Side { pane_id, .. } | DropZone::Center { pane_id, .. } => {
            view_of_pane(&state.tab_views, pane_id)
        }
    };
    if let Some(view) = view.map(|view| view.id.clone()) {
        state.focus_tab_view(&view);
    }
}

/// A new tab view that waits for what was dropped at a side of the window to open in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewViewHolder {
    /// The tab that holds the view open until then.
    pub tab_id: String,
    pub view_id: String,
}

/// Open a tab view at a side of the window for what is about to open.
pub fn hold_new_view(state: &mut TabsState, side: ViewSide) -> Option<NewViewHolder> {
    if !can_add_tab_view(&state.tab_views) {
        return None;
    }
    let tab_id = state.open_empty_at(Some(NewViewPlace::Edge(side)));
    Some(NewViewHolder {
        tab_id,
        view_id: state.view_id.clone(),
    })
}

/// What opened has the new tab view to itself. Something that was open already moves there.
pub fn settle_new_view(state: &mut TabsState, holder: &NewViewHolder) -> Option<String> {
    if state.tab(&holder.tab_id).is_none() {
        return state.active_id.clone();
    }
    let id = state.active_id.clone().filter(|id| *id != holder.tab_id)?;
    if tab_view_of(state, &id).is_none_or(|view| view.id != holder.view_id) {
        state.move_tab_to_view(&id, &holder.view_id, None);
    }
    state.close(&holder.tab_id);
    Some(id)
}

/// Whether the host of a tab has this tool to show.
fn offers_tool(tab: Option<&TerminalTab>, tool: PaneTool) -> bool {
    tab.is_some_and(|tab| {
        tab.profile.as_ref().is_some_and(|profile| {
            let no_files = tab.sftp_available == Some(false) || tab.system_open_ssh == Some(true);
            tools_of(profile, no_files).contains(&tool)
        })
    })
}

/// What a rail icon dropped on a strip opens (`railTabAction`).
#[derive(Clone, Debug, PartialEq)]
pub struct RailTabAction {
    item: RailDrag,
    pane_id: String,
    /// The tab whose host the tool is one of.
    host: Option<TerminalTab>,
}

impl RailTabAction {
    pub fn run(self, state: &mut TabsState) {
        // The strip of a tab view is that of the pane it has in front: what opens joins that
        // view.
        state.focus_pane(&self.pane_id);
        state.stop_tiling();
        match (self.item, self.host) {
            (RailDrag::Monitor, _) => {
                state.open_monitor();
            }
            (RailDrag::Pane, _) => {
                state.open_hosts();
            }
            (item, Some(tab)) => {
                if let (Some(tool), Some(profile)) = (item.tool(), tab.profile.as_ref()) {
                    let from = ToolSource {
                        source: tab.id.clone(),
                        direction: None,
                    };
                    open_tool(
                        state,
                        profile,
                        tool,
                        &tab.title,
                        tab.color.clone(),
                        Some(&from),
                        None,
                    );
                }
            }
            (_, None) => {}
        }
    }
}

/// A drop on the strip opens a tab. An explicit tab or group picks the host, even in the
/// background. Only empty strip space uses the pane's current tab.
pub fn rail_tab_action(
    state: &TabsState,
    item: RailDrag,
    pane_id: &str,
    target_id: Option<&str>,
) -> Option<RailTabAction> {
    let tab = match target_id {
        Some(target) => state.tab(target),
        None => pane_tab(state, pane_id),
    };
    let host = match item.tool() {
        None => None,
        Some(tool) if offers_tool(tab, tool) => tab.cloned(),
        Some(_) => return None,
    };
    Some(RailTabAction {
        item,
        pane_id: pane_id.to_owned(),
        host,
    })
}

fn place_right(pane_id: &str, rect: LayoutRect, effect: DropKind) -> CanvasAim {
    CanvasAim {
        zone: DropZone::Side {
            pane_id: pane_id.to_owned(),
            direction: PaneDirection::Right,
            rect: half_rect(rect, PaneDirection::Right),
        },
        label: Some("Place right".to_owned()),
        effect,
    }
}

fn side_name(side: ViewSide) -> &'static str {
    match side {
        ViewSide::Left => "left",
        ViewSide::Right => "right",
    }
}

/// What dropping on a zone would do. None where it would do nothing.
pub fn aim_canvas_drop(
    state: &TabsState,
    drag: &CanvasDrag,
    zone: Option<&DropZone>,
) -> Option<CanvasAim> {
    let zone = zone?;
    let there = tab_at(state, zone);
    let aim = |label: Option<&str>, effect: DropKind| CanvasAim {
        zone: zone.clone(),
        label: label.map(str::to_owned),
        effect,
    };
    if let DropZone::View { side, .. } = zone {
        if !offers_tab_view(state, drag, *side) {
            return None;
        }
        let fresh = format!("New tab view on the {}", side_name(*side));
        return match drag {
            CanvasDrag::Tab { tab_id, .. } => {
                // Alone in its tab view, a tab takes that view along.
                let alone = tab_view_of(state, tab_id).is_some_and(|view| view.groups.len() == 1);
                let moved = format!("Move tab view to the {}", side_name(*side));
                Some(aim(
                    Some(if alone { &moved } else { &fresh }),
                    DropKind::Move,
                ))
            }
            CanvasDrag::Rail(RailDrag::Pane) => None,
            CanvasDrag::Rail(item) => {
                // A tool is one of the host in focus.
                let offered = match item.tool() {
                    None => true,
                    Some(tool) => offers_tool(state.active_tab(), tool),
                };
                offered.then(|| aim(Some(&fresh), DropKind::Copy))
            }
            CanvasDrag::Hosts => Some(aim(Some(&fresh), DropKind::Copy)),
            CanvasDrag::External { .. } | CanvasDrag::Session => {
                Some(aim(Some(&fresh), DropKind::Move))
            }
        };
    }
    let part = part_at(state, zone)?;
    let center = matches!(zone, DropZone::Center { .. });
    match drag {
        CanvasDrag::Tab { tab_id, .. } => {
            let tab = state.tab(tab_id)?;
            if let DropZone::Center { pane_id, rect } = zone {
                if tab.pane_id == *pane_id {
                    return None;
                }
                if state.groups.is_none() {
                    return Some(aim(Some("Move here"), DropKind::Move));
                }
                let there = there?;
                if part.node.is_pane() {
                    return Some(place_right(pane_id, *rect, DropKind::Move));
                }
                // In view beside it, the two trade places. From anywhere else, it takes the
                // place.
                let beside = tab_view_of(state, &there.id)
                    .is_some_and(|view| find_pane(&view.stage, &tab.id).is_some());
                return Some(aim(
                    Some(if beside { "Swap panes" } else { "Replace pane" }),
                    DropKind::Move,
                ));
            }
            // Removing a visible pane first can give its neighbour more space. Preview the
            // final bounds, including when a split will restore a zoomed layout.
            let leaves_pane = state.groups.is_some()
                || !state
                    .tabs
                    .iter()
                    .any(|item| item.pane_id == tab.pane_id && item.id != tab.id);
            let rest = if leaves_pane && find_pane(part.node, &tab.pane_id).is_some() {
                remove_pane(part.node, &tab.pane_id)?
            } else {
                part.node.clone()
            };
            match zone {
                DropZone::Edge { direction, .. } => {
                    state.groups.as_ref()?;
                    let side = match direction {
                        PaneDirection::Up => "top",
                        PaneDirection::Down => "bottom",
                        PaneDirection::Left => "left",
                        PaneDirection::Right => "right",
                    };
                    let rect = within_area(edge_rect(&rest, *direction), part.rect);
                    Some(CanvasAim {
                        zone: zone.clone().in_rect(rect),
                        label: Some(format!("Move to {side} edge")),
                        effect: DropKind::Move,
                    })
                }
                DropZone::Side {
                    pane_id, direction, ..
                } => {
                    if !can_place_tab_beside(state, &tab.id, pane_id) {
                        return None;
                    }
                    let target = flatten_pane_layout(&rest)
                        .panes
                        .into_iter()
                        .find(|flat| flat.pane.id == *pane_id)?;
                    let label = match direction {
                        PaneDirection::Up => "Place above",
                        PaneDirection::Down => "Place below",
                        PaneDirection::Left => "Place left",
                        PaneDirection::Right => "Place right",
                    };
                    let rect = within_area(half_rect(target.rect, *direction), part.rect);
                    Some(CanvasAim {
                        zone: zone.clone().in_rect(rect),
                        label: Some(label.to_owned()),
                        effect: DropKind::Move,
                    })
                }
                DropZone::Center { .. } | DropZone::View { .. } => None,
            }
        }
        CanvasDrag::Session | CanvasDrag::External { .. } | CanvasDrag::Hosts => {
            let session = *drag == CanvasDrag::Session;
            if state.groups.is_none()
                && (matches!(zone, DropZone::Edge { .. })
                    || (session && matches!(zone, DropZone::Side { .. })))
            {
                return None;
            }
            let effect = if *drag == CanvasDrag::Hosts {
                DropKind::Copy
            } else {
                DropKind::Move
            };
            if state.groups.is_some()
                && there.is_some()
                && part.node.is_pane()
                && let DropZone::Center { pane_id, rect } = zone
            {
                return Some(place_right(pane_id, *rect, effect));
            }
            let label = if center {
                Some("Open here")
            } else if session {
                Some("Resume session")
            } else {
                None
            };
            Some(aim(label, effect))
        }
        CanvasDrag::Rail(item) => {
            state.groups.as_ref()?;
            let front = front_at(state, zone);
            let beside = there.or_else(|| front.as_deref().and_then(|id| state.tab(id)));
            let open_here = center.then_some("Open here");
            match item {
                RailDrag::Monitor => {
                    if there.is_some_and(|tab| tab.view == Some(ViewKind::Monitor)) {
                        None
                    } else {
                        Some(aim(open_here, DropKind::Copy))
                    }
                }
                // A pane that asks what to show is added beside a session.
                RailDrag::Pane => (!center
                    && beside.is_some_and(|tab| {
                        tab.profile.is_some() && tab.tool != Some(PaneTool::New)
                    }))
                .then(|| aim(None, DropKind::Copy)),
                item => {
                    let tool = item.tool()?;
                    if !offers_tool(beside, tool)
                        || (center && beside.is_some_and(|tab| tab.tool == Some(tool)))
                    {
                        return None;
                    }
                    Some(aim(open_here, DropKind::Copy))
                }
            }
        }
    }
}

/// Open something and put it where it was dropped. Opening follows the usual rule, taking the
/// pane in focus, so the place asked for is given afterwards, from what was on screen before.
fn open_at(
    state: &mut TabsState,
    zone: &DropZone,
    open: impl FnOnce(&mut TabsState),
) -> Option<String> {
    if let DropZone::View { side, .. } = zone {
        // A tab view opens at that side of the window, and what opens has it to itself.
        let holder = hold_new_view(state, *side)?;
        open(state);
        return settle_new_view(state, &holder);
    }
    enter_view(state, zone);
    let before = state.stage.clone();
    let beside = tab_at(state, zone).map(|tab| tab.id.clone());
    if state.groups.is_none() {
        // A pane with a strip of its own: the new tab joins the strip, of that pane or of one
        // split off it.
        let pane_id = match zone {
            DropZone::Side {
                pane_id, direction, ..
            } => state.split(pane_id, *direction)?,
            DropZone::Center { pane_id, .. } => pane_id.clone(),
            DropZone::Edge { .. } | DropZone::View { .. } => return None,
        };
        state.focus_pane(&pane_id);
        open(state);
        return state.active_id.clone();
    }
    if let DropZone::Center { pane_id, .. } = zone
        && beside.is_some()
    {
        state.focus_pane(pane_id);
    }
    open(state);
    let id = state.active_id.clone()?;
    let other = beside.filter(|beside| *beside != id);
    match zone {
        DropZone::Center { .. } => {
            if let Some(other) = other {
                state.show_in_place(&id, &other);
            }
        }
        DropZone::Side { direction, .. } => {
            if let Some(other) = other {
                state.show_beside(&id, *direction, Some(&other), before.as_ref());
            }
        }
        DropZone::Edge { direction, .. } => state.show_at_edge(&id, *direction, before.as_ref()),
        DropZone::View { .. } => {}
    }
    Some(id)
}

/// What is left to do once something was dropped, by whoever has the other window or the
/// server that keeps the session.
#[derive(Clone, Debug, PartialEq)]
pub enum DropOutcome {
    Done,
    /// The tab of another window arrives in this pane (`receiveTabTransfer`).
    Receive {
        transfer_id: String,
        pane_id: String,
        zone: DropZone,
    },
    /// The listed session is resumed (`resumeDroppedSession`). What it opens then has the new
    /// tab view `holder` keeps open ([`settle_new_view`]), or fills the place of `target`
    /// ([`TabsState::fill_pane`]).
    Resume {
        target: Option<String>,
        direction: Option<PaneDirection>,
        edge: bool,
        holder: Option<NewViewHolder>,
    },
}

/// Do what was aimed. `hosts` are the hosts a drag out of the lists holds, in their order;
/// each opens what new terminals are set to be (`as_new`), as it does from its row.
pub fn drop_on_canvas(
    state: &mut TabsState,
    drag: &CanvasDrag,
    zone: &DropZone,
    hosts: &[ManagedHost],
    guard: &mut LaunchGuard,
    now: Instant,
    as_new: AsNewTerminal<'_>,
) -> DropOutcome {
    let there = tab_at(state, zone).map(|tab| tab.id.clone());
    match drag {
        CanvasDrag::Tab { tab_id, .. } => {
            match zone {
                DropZone::View { side, .. } => {
                    state.move_tab_to_new_view(tab_id, &TabViewPlace::Edge(*side));
                }
                DropZone::Side {
                    pane_id, direction, ..
                } => {
                    state.place_tab_beside(tab_id, pane_id, *direction);
                }
                DropZone::Edge { direction, .. } => {
                    enter_view(state, zone);
                    state.show_at_edge(tab_id, *direction, None);
                }
                DropZone::Center { pane_id, .. } => {
                    if state.groups.is_none() {
                        state.move_tab_to_pane(tab_id, pane_id, None, Edge::After);
                    } else if let Some(there) = there {
                        state.show_in_place(tab_id, &there);
                    }
                }
            }
            DropOutcome::Done
        }
        CanvasDrag::External { transfer_id } => {
            // At a side of a tab view it arrives beside what that view has in front.
            let pane_id = match zone {
                DropZone::Edge { .. } | DropZone::View { .. } => front_at(state, zone)
                    .and_then(|front| state.tab(&front))
                    .map_or_else(|| state.active_pane_id.clone(), |tab| tab.pane_id.clone()),
                DropZone::Side { pane_id, .. } | DropZone::Center { pane_id, .. } => {
                    pane_id.clone()
                }
            };
            match transfer_id {
                Some(transfer_id) => DropOutcome::Receive {
                    transfer_id: transfer_id.clone(),
                    pane_id,
                    zone: zone.clone(),
                },
                None => DropOutcome::Done,
            }
        }
        CanvasDrag::Session => {
            if let DropZone::View { side, .. } = zone {
                return match hold_new_view(state, *side) {
                    Some(holder) => DropOutcome::Resume {
                        target: None,
                        direction: None,
                        edge: false,
                        holder: Some(holder),
                    },
                    None => DropOutcome::Done,
                };
            }
            // It opens in the tab view it was dropped on, with every pane it has.
            enter_view(state, zone);
            let (target, direction, edge) = match zone {
                DropZone::Edge { direction, .. } => {
                    (state.active_id.clone(), Some(*direction), true)
                }
                DropZone::Side {
                    pane_id, direction, ..
                } => {
                    if state.groups.is_none() {
                        state.focus_pane(pane_id);
                    }
                    (there, Some(*direction), false)
                }
                DropZone::Center { pane_id, .. } => {
                    if state.groups.is_none() {
                        state.focus_pane(pane_id);
                    }
                    (there, None, false)
                }
                DropZone::View { .. } => (None, None, false),
            };
            DropOutcome::Resume {
                target,
                direction,
                edge,
                holder: None,
            }
        }
        CanvasDrag::Hosts => {
            state.stop_tiling();
            // The first lands where it was dropped, and each of the others beside the one
            // before it.
            let mut place = zone.clone();
            let onward = match zone {
                DropZone::Center { .. } | DropZone::View { .. } => PaneDirection::Right,
                DropZone::Side { direction, .. } | DropZone::Edge { direction, .. } => *direction,
            };
            for host in hosts {
                // What is dropped on a pane belongs there, a page set to open in the
                // browser too (`inTab`).
                let id = open_at(state, &place, |state| {
                    connect_managed_host_as(
                        state,
                        guard,
                        host,
                        None,
                        OpenOptions::in_tab(),
                        now,
                        as_new,
                    );
                });
                let pane_id = id.and_then(|id| state.tab(&id).map(|tab| tab.pane_id.clone()));
                if let Some(pane_id) = pane_id {
                    place = DropZone::Side {
                        pane_id,
                        direction: onward,
                        rect: zone.rect(),
                    };
                }
            }
            DropOutcome::Done
        }
        CanvasDrag::Rail(RailDrag::Monitor) => {
            open_at(state, zone, |state| {
                state.open_monitor();
            });
            DropOutcome::Done
        }
        CanvasDrag::Rail(item) => {
            let beside = there
                .or_else(|| front_at(state, zone))
                .and_then(|id| state.tab(&id))
                .cloned();
            let Some(beside) = beside else {
                return DropOutcome::Done;
            };
            let Some(profile) = beside.profile.clone() else {
                return DropOutcome::Done;
            };
            let Some(tool) = item.tool() else {
                // A pane that asks what to show.
                let direction = match zone {
                    DropZone::Center { .. } | DropZone::View { .. } => return DropOutcome::Done,
                    DropZone::Side { direction, .. } | DropZone::Edge { direction, .. } => {
                        *direction
                    }
                };
                choose_pane(state, Some(&beside.id), direction);
                if matches!(zone, DropZone::Edge { .. })
                    && let Some(id) = state.active_id.clone()
                {
                    state.show_at_edge(&id, direction, None);
                }
                return DropOutcome::Done;
            };
            // Beside its host's pane a tool starts where that pane is, in the folder its
            // terminal is in.
            let split = match zone {
                DropZone::Side { direction, .. } => Some(ToolSource {
                    source: beside.id.clone(),
                    direction: Some(*direction),
                }),
                _ => None,
            };
            open_at(state, zone, |state| {
                open_tool(
                    state,
                    &profile,
                    tool,
                    &beside.title,
                    beside.color.clone(),
                    split.as_ref(),
                    None,
                );
            });
            DropOutcome::Done
        }
    }
}
