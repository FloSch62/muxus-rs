//! Where the panes of the window stand on the canvas, which of them carry a heading, what a
//! divider's drag gives and what each tab shows: the arithmetic and the decisions of
//! `layout/PaneCanvas.tsx`, `layout/SplitDivider.tsx` and `components/ToolPane.tsx`, apart from
//! the window that draws them.

use std::collections::HashSet;

use super::tab_state::{TabStatus, TabsState, TerminalTab};
use super::tab_views::resized_canvas;
use super::workspace_layout::{
    FlatDivider, LayoutRect, PaneLeaf, PaneNode, PaneTool, SplitDirection, ViewKind, find_pane,
    flatten_pane_layout, is_view_split, panes_in_order, panes_in_view, update_split_ratio,
    view_parts,
};
use crate::model::SessionProfile;

/// Each of two panes gives half the gap between their sheets (`HALF_GAP`: half of `sheet.gap`
/// in `theme.ts`).
pub const HALF_GAP: f32 = 3.;
/// The height of the heading of a pane in a split (`PaneHeading`).
pub const HEADING_HEIGHT: f32 = 30.;
/// How near the canvas's border a drop means that side of the whole window, in pixels
/// (`EDGE_BAND`).
pub const EDGE_BAND: f32 = 28.;
/// The least and the most a divider gives the first side of its split.
pub const MIN_SPLIT_RATIO: f64 = 0.1;
pub const MAX_SPLIT_RATIO: f64 = 0.9;
/// What one press of an arrow key moves a divider by.
pub const KEY_STEP: f64 = 0.05;
/// The connection of this computer's own files (`LOCAL_FILES_CONNECTION` of `@muxus/shared`).
pub use muxus_core::local_files::LOCAL_FILES_CONNECTION;

const EDGE_EPSILON: f64 = 1e-6;

/// Pixels kept clear on each side of a box.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Insets {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

impl Insets {
    pub const NONE: Insets = Insets {
        top: 0.,
        right: 0.,
        bottom: 0.,
        left: 0.,
    };

    /// `addInsets`.
    pub fn plus(self, other: Insets) -> Insets {
        Insets {
            top: self.top + other.top,
            right: self.right + other.right,
            bottom: self.bottom + other.bottom,
            left: self.left + other.left,
        }
    }
}

/// The gap a pane leaves toward its neighbors; none toward the canvas's own edge
/// (`gutterInsets`).
pub fn gutter_insets(rect: &LayoutRect) -> Insets {
    let toward = |beside: bool| if beside { HALF_GAP } else { 0. };
    Insets {
        top: toward(rect.y > EDGE_EPSILON),
        right: toward(rect.x + rect.width < 1. - EDGE_EPSILON),
        bottom: toward(rect.y + rect.height < 1. - EDGE_EPSILON),
        left: toward(rect.x > EDGE_EPSILON),
    }
}

/// The parts of the canvas that are laid out on their own: one for each tab view with the one
/// shared strip, else the whole canvas.
fn parts(root: &PaneNode, grouped: bool) -> Vec<(&PaneNode, LayoutRect)> {
    if grouped {
        view_parts(root)
            .into_iter()
            .map(|part| (part.node, part.rect))
            .collect()
    } else {
        vec![(root, LayoutRect::FULL)]
    }
}

/// The panes that carry a heading (`headed`): with the one shared strip, every pane of a tab
/// view that shows several, unless one of them fills the view.
pub fn headed_panes(root: &PaneNode, grouped: bool, zoomed: Option<&str>) -> HashSet<String> {
    let mut headed = HashSet::new();
    if !grouped {
        return headed;
    }
    for part in view_parts(root) {
        let own = panes_in_order(part.node);
        if own.len() < 2 || own.iter().any(|pane| Some(pane.id.as_str()) == zoomed) {
            continue;
        }
        headed.extend(own.into_iter().map(|pane| pane.id.clone()));
    }
    headed
}

/// The splits a pane that fills its tab view lies over (`coveredSplits`). The ones between tab
/// views are not among them: they stay.
pub fn covered_splits(root: &PaneNode, grouped: bool, zoomed: Option<&str>) -> HashSet<String> {
    fn collect(node: &PaneNode, out: &mut HashSet<String>) {
        if let PaneNode::Split(split) = node {
            out.insert(split.id.clone());
            collect(&split.children[0], out);
            collect(&split.children[1], out);
        }
    }
    let mut covered = HashSet::new();
    let Some(zoomed) = zoomed else {
        return covered;
    };
    if let Some((node, _)) = parts(root, grouped)
        .into_iter()
        .find(|(node, _)| find_pane(node, zoomed).is_some())
    {
        collect(node, &mut covered);
    }
    covered
}

/// The room a zoomed pane fills (`zoomRect`): the part of the canvas its tab view has, all of
/// it with one row of tabs.
pub fn zoom_rect(root: &PaneNode, grouped: bool, zoomed: Option<&str>) -> LayoutRect {
    zoomed
        .and_then(|zoomed| {
            parts(root, grouped)
                .into_iter()
                .find(|(node, _)| find_pane(node, zoomed).is_some())
        })
        .map_or(LayoutRect::FULL, |(_, rect)| rect)
}

/// What stands on top of a pane's sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaneHeader {
    /// Nothing: a lone pane under the shared strip, or a window without chrome.
    None,
    /// The heading of a pane in a split (`PaneHeading`).
    Heading,
    /// The pane's own row of tabs (`TabStrip`), where every pane has one.
    Strip,
}

impl PaneHeader {
    /// The height it takes of the sheet (`headerHeightOf`). `strip_height` is the height of a
    /// row of tabs (`layout.tabStripHeight`).
    pub fn height(self, strip_height: f32) -> f32 {
        match self {
            PaneHeader::None => 0.,
            PaneHeader::Heading => HEADING_HEIGHT,
            PaneHeader::Strip => strip_height,
        }
    }
}

/// One pane's sheet on the canvas.
#[derive(Clone, Debug, PartialEq)]
pub struct PaneBox {
    pub pane: PaneLeaf,
    /// The share of the canvas it stands in: its own, or its tab view's part while it fills it.
    pub within: LayoutRect,
    /// The gap it leaves toward what is beside it.
    pub gutter: Insets,
    /// It fills its tab view, and lies over the other panes of that view.
    pub zoomed: bool,
    /// It is on screen: a pane that fills its tab view covers the others of that view.
    pub in_view: bool,
    pub header: PaneHeader,
}

/// One row of tabs over the canvas, with the one shared strip.
#[derive(Clone, Debug, PartialEq)]
pub struct StripBox {
    pub view_id: String,
    /// The pane the tab view has in front.
    pub pane_id: String,
    /// Its share of the window's width: as wide as the part of the canvas under it.
    pub share: f64,
    /// It is the row of the tab view that has the focus.
    pub focused: bool,
    /// As wide as the sheets under it, which leave a gap toward the next tab view.
    pub pad_left: f32,
    pub pad_right: f32,
}

/// The part of a sheet a point is on, for what is dragged over the canvas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SheetPart {
    /// The heading of a pane in a split (`[data-muxus-pane-heading]`).
    Heading,
    /// The pane's own row of tabs (`[role="tablist"]`).
    Strip,
    /// What the pane shows.
    Content,
}

/// Everything the canvas places: the rows of tabs over it, the sheets and the dividers.
#[derive(Clone, Debug, PartialEq)]
pub struct CanvasPlan {
    pub strips: Vec<StripBox>,
    pub panes: Vec<PaneBox>,
    /// The dividers that can be reached: not the ones a zoomed pane lies over.
    pub dividers: Vec<FlatDivider>,
}

impl CanvasPlan {
    /// How many panes are on screen (`inView.size`).
    pub fn panes_in_view(&self) -> usize {
        self.panes.iter().filter(|pane| pane.in_view).count()
    }

    /// The tabs on screen: the one each pane in view has in front (`visible` of
    /// `TabPanel`). What a tab shows reads less, or nothing, while it is not among them.
    pub fn tabs_in_view(&self) -> HashSet<String> {
        self.panes
            .iter()
            .filter(|pane| pane.in_view)
            .filter_map(|pane| pane.pane.active_tab_id.clone())
            .collect()
    }

    /// The sheet on screen under a point of the canvas, and the part of it there: what
    /// `PaneCanvas` asks the element under the pointer (`closest('[data-muxus-pane-heading]')`,
    /// `closest('[role="tablist"]')`). `x` and `y` are pixels from the canvas's corner, `width`
    /// and `height` its size, `strip_height` the height of a row of tabs and `frame` the
    /// hairline around a sheet. `None` in the gaps between the sheets.
    pub fn sheet_at(
        &self,
        x: f32,
        y: f32,
        (width, height): (f32, f32),
        strip_height: f32,
        frame: f32,
    ) -> Option<(&PaneBox, SheetPart)> {
        // A pane that fills its tab view lies over the others of that view, which are not
        // in view.
        self.panes
            .iter()
            .filter(|pane| pane.in_view)
            .find_map(|pane| {
                let within = pane.within;
                let left = within.x as f32 * width + pane.gutter.left;
                let right = (within.x + within.width) as f32 * width - pane.gutter.right;
                let top = within.y as f32 * height + pane.gutter.top;
                let bottom = (within.y + within.height) as f32 * height - pane.gutter.bottom;
                if x < left || x >= right || y < top || y >= bottom {
                    return None;
                }
                let header = top + frame;
                let on_header = y >= header && y < header + pane.header.height(strip_height);
                let part = match pane.header {
                    PaneHeader::Heading if on_header => SheetPart::Heading,
                    PaneHeader::Strip if on_header => SheetPart::Strip,
                    _ => SheetPart::Content,
                };
                Some((pane, part))
            })
    }
}

/// Place every box of the canvas (`applyLayout` and what `PaneCanvas` derives for it) from the
/// window's pane tree, or from `preview`: the tree as a divider's drag would leave it.
/// `hide_chrome` is the focus mode: no rows of tabs, no headings, panes edge to edge.
pub fn plan_canvas(state: &TabsState, preview: Option<&PaneNode>, hide_chrome: bool) -> CanvasPlan {
    let root = preview.unwrap_or(&state.root);
    let grouped = state.is_grouped();
    let zoomed = state.zoomed_pane_id.as_deref();
    let flat = flatten_pane_layout(root);
    let headed = headed_panes(root, grouped, zoomed);
    let in_view: HashSet<String> = panes_in_view(root, zoomed)
        .into_iter()
        .map(|pane| pane.id.clone())
        .collect();
    let covered = covered_splits(root, grouped, zoomed);
    let zoom = zoom_rect(root, grouped, zoomed);
    let panes = flat
        .panes
        .into_iter()
        .map(|entry| {
            let is_zoomed = zoomed == Some(entry.pane.id.as_str());
            let within = if is_zoomed { zoom } else { entry.rect };
            let header = if hide_chrome {
                PaneHeader::None
            } else if !grouped {
                PaneHeader::Strip
            } else if headed.contains(&entry.pane.id) {
                PaneHeader::Heading
            } else {
                PaneHeader::None
            };
            PaneBox {
                gutter: if hide_chrome {
                    Insets::NONE
                } else {
                    gutter_insets(&within)
                },
                within,
                zoomed: is_zoomed,
                in_view: in_view.contains(&entry.pane.id),
                header,
                pane: entry.pane,
            }
        })
        .collect();
    let dividers = flat
        .dividers
        .into_iter()
        .filter(|divider| !covered.contains(&divider.split_id))
        .collect();
    // Each row of tabs stands over the part of the canvas its tab view has.
    let strips = if grouped && !state.tabs.is_empty() && !hide_chrome {
        let parts = view_parts(root);
        let last = state.tab_views.len().saturating_sub(1);
        state
            .tab_views
            .iter()
            .enumerate()
            .map(|(index, view)| StripBox {
                view_id: view.id.clone(),
                pane_id: state
                    .tab(&view.front)
                    .map_or_else(|| state.active_pane_id.clone(), |tab| tab.pane_id.clone()),
                share: parts.get(index).map_or(view.share, |part| part.rect.width),
                focused: view.id == state.view_id,
                pad_left: if index > 0 { HALF_GAP } else { 0. },
                pad_right: if index < last { HALF_GAP } else { 0. },
            })
            .collect()
    } else {
        Vec::new()
    };
    CanvasPlan {
        strips,
        panes,
        dividers,
    }
}

/// The canvas as it would be with a split dragged to `ratio`, before the drag is let go
/// (`onPreview` of a `SplitDivider`). Two tab views share what the split between them gives,
/// as they will once it is let go.
pub fn previewed_canvas(state: &TabsState, split_id: &str, ratio: f64) -> PaneNode {
    if is_view_split(split_id) {
        resized_canvas(&state.tab_views, split_id, ratio).unwrap_or_else(|| state.root.clone())
    } else {
        update_split_ratio(&state.root, split_id, ratio)
    }
}

/// `clampSplitRatio`.
pub fn clamp_split_ratio(ratio: f64) -> f64 {
    ratio.clamp(MIN_SPLIT_RATIO, MAX_SPLIT_RATIO)
}

/// The ratio a split has with its divider at the pointer (`ratioAt`): the split's own,
/// whatever its depth. `fraction` is where the pointer is along the canvas, from 0 to 1, on
/// the axis the divider moves along. None for a split that has no room.
pub fn ratio_at(direction: SplitDirection, bounds: &LayoutRect, fraction: f64) -> Option<f64> {
    let (start, size) = match direction {
        SplitDirection::Horizontal => (bounds.x, bounds.width),
        SplitDirection::Vertical => (bounds.y, bounds.height),
    };
    (size > 0.).then(|| clamp_split_ratio((fraction - start) / size))
}

/// The keys a divider that has the keyboard answers to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DividerKey {
    Left,
    Right,
    Up,
    Down,
    Home,
}

/// The ratio a key gives a divider (`onKeyDown` of a `SplitDivider`): the arrows along its
/// axis move it a step, Home puts it in the middle. None for an arrow across its axis.
pub fn key_ratio(direction: SplitDirection, ratio: f64, key: DividerKey) -> Option<f64> {
    let step = match (direction, key) {
        (_, DividerKey::Home) => return Some(0.5),
        (SplitDirection::Horizontal, DividerKey::Left)
        | (SplitDirection::Vertical, DividerKey::Up) => -KEY_STEP,
        (SplitDirection::Horizontal, DividerKey::Right)
        | (SplitDirection::Vertical, DividerKey::Down) => KEY_STEP,
        _ => return None,
    };
    Some(clamp_split_ratio(ratio + step))
}

/// What a session with a terminal shows in its pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionContent {
    /// It has files open: their strip stands above what the pane shows.
    pub editor: bool,
    /// An open file is in front and takes the pane; what is under it stays loaded out of sight.
    pub editor_shown: bool,
    /// The tool the pane shows in place of a terminal.
    pub tool: Option<PaneTool>,
}

/// What a tab shows in its pane, in the order `PaneCanvas` decides it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabContent {
    /// A pane that still asks what it should show (`EmptyPane pending`).
    Pending,
    /// A remote desktop (`RemoteDesktopView`).
    Desktop,
    /// A management session (`ManagementView`).
    Management,
    /// A saved web page (`WebPageView`).
    Web,
    /// A session with a terminal: a tool or the terminal, under its open files.
    Session(SessionContent),
    /// The host monitor (`HostMonitorView`).
    Monitor,
    /// The hosts tab (`HostsView`).
    Hosts,
    /// The new tab page, which what is picked there replaces (`EmptyPane replaceTabId`).
    NewTab,
}

/// What a tab shows in its pane.
pub fn tab_content(tab: &TerminalTab) -> TabContent {
    let Some(profile) = &tab.profile else {
        return match tab.view {
            Some(ViewKind::Monitor) => TabContent::Monitor,
            Some(ViewKind::Hosts) => TabContent::Hosts,
            None => TabContent::NewTab,
        };
    };
    if tab.tool == Some(PaneTool::New) {
        TabContent::Pending
    } else if profile.is_desktop() {
        TabContent::Desktop
    } else if profile.is_management() {
        TabContent::Management
    } else if !profile.is_terminal() {
        TabContent::Web
    } else {
        TabContent::Session(SessionContent {
            editor: !tab.editor_paths.is_empty(),
            editor_shown: editor_shown(tab),
            tool: tab.tool,
        })
    }
}

/// An open file is in front of the tab's terminal (`editorShown`).
pub fn editor_shown(tab: &TerminalTab) -> bool {
    tab.active_editor_path.is_some() && tab.terminal_shown != Some(true)
}

/// A terminal is what the pane shows, with nothing above it (`terminalInFront`): its sheet
/// takes the terminal's background, so no other color shows at its rounded corners.
pub fn terminal_in_front(tab: Option<&TerminalTab>) -> bool {
    tab.is_some_and(|tab| {
        tab.tool.is_none()
            && tab
                .profile
                .as_ref()
                .is_some_and(SessionProfile::is_terminal)
            && tab.editor_paths.is_empty()
    })
}

/// The panes input goes to (`highlightedPaneIds`): the one in focus and the ones mirrored input
/// reaches. They keep their full strength while the others are dimmed, and wear the outline.
pub fn highlighted_panes(active_pane_id: &str, mirrored: HashSet<String>) -> HashSet<String> {
    let mut panes = mirrored;
    panes.insert(active_pane_id.to_owned());
    panes
}

/// What a tool pane shows (`ToolPane`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolPaneShows {
    /// Words in the middle of the pane, with a Connect button where connecting again can help.
    Notice { message: String, connect: bool },
    /// The tool, on the connection it works over.
    Tool { tool: PaneTool, conn_id: String },
    /// The bare sheet: a tool this kind of session has none of (port forwarding on this
    /// computer).
    Nothing,
}

/// What a tool pane shows for its tab: the tool once it has a connection to work over, and
/// until then what it waits for.
pub fn tool_pane_shows(tab: &TerminalTab) -> ToolPaneShows {
    let notice = |message: &str, connect: bool| ToolPaneShows::Notice {
        message: message.to_owned(),
        connect,
    };
    let local = matches!(tab.profile, Some(SessionProfile::Local(_)));
    if !local && !matches!(tab.profile, Some(SessionProfile::Ssh(_))) {
        return notice("This kind of session has no tools", false);
    }
    let conn_id = if local {
        Some(LOCAL_FILES_CONNECTION.to_owned())
    } else {
        tab.conn_id.clone().filter(|id| !id.is_empty())
    };
    let Some(conn_id) = conn_id else {
        return if tab.status == TabStatus::Connecting {
            notice("Connecting…", false)
        } else {
            notice(
                tab.failure_reason
                    .as_deref()
                    .filter(|reason| !reason.is_empty())
                    .unwrap_or("Not connected"),
                true,
            )
        };
    };
    match tab.tool {
        Some(PaneTool::Files) if tab.sftp_available == Some(false) => {
            notice("This host offers no SFTP", false)
        }
        Some(PaneTool::Ports) if local => ToolPaneShows::Nothing,
        Some(PaneTool::New) | None => ToolPaneShows::Nothing,
        Some(tool) => ToolPaneShows::Tool { tool, conn_id },
    }
}

/// How a tool pane gets the connection it works over (`useToolConnection`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolConnection {
    /// The tab does not connect by itself (a restored tab that waits to be asked), or its
    /// kind of session has no tools.
    None,
    /// This computer: connected as it is.
    Local,
    /// A lease of its own on an SSH connection without a shell, which lasts as long as the
    /// pane, whatever happens to the host's terminals.
    Lease,
}

pub fn tool_connection(tab: &TerminalTab) -> ToolConnection {
    if !tab.connect_on_mount || tab.tool.is_none() || tab.tool == Some(PaneTool::New) {
        return ToolConnection::None;
    }
    match tab.profile {
        Some(SessionProfile::Local(_)) => ToolConnection::Local,
        Some(SessionProfile::Ssh(_)) => ToolConnection::Lease,
        _ => ToolConnection::None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::tab_state::IdGen;
    use crate::state::workspace_layout::{PaneDirection, SplitNode, view_split_id};

    fn rect(x: f64, y: f64, width: f64, height: f64) -> LayoutRect {
        LayoutRect {
            x,
            y,
            width,
            height,
        }
    }

    fn ssh(target: &str) -> SessionProfile {
        crate::model::ssh_profile(target)
    }

    fn split(
        id: &str,
        direction: SplitDirection,
        ratio: f64,
        a: PaneNode,
        b: PaneNode,
    ) -> PaneNode {
        PaneNode::Split(SplitNode {
            id: id.to_owned(),
            direction,
            ratio,
            children: Box::new([a, b]),
        })
    }

    fn leaf(id: &str) -> PaneNode {
        PaneNode::pane(id, None)
    }

    /// A window with the one shared strip.
    fn grouped() -> TabsState {
        let mut state = TabsState::new(IdGen::sequential());
        state.set_grouped(true);
        state
    }

    /// A window with a strip on every pane, and the one pane `pane-test`.
    fn independent() -> TabsState {
        TabsState::with_pane("pane-test", IdGen::sequential())
    }

    fn box_of<'a>(plan: &'a CanvasPlan, pane_id: &str) -> &'a PaneBox {
        plan.panes
            .iter()
            .find(|pane| pane.pane.id == pane_id)
            .expect("the pane")
    }

    #[test]
    fn a_pane_leaves_half_the_gap_toward_its_neighbors_only() {
        assert_eq!(gutter_insets(&LayoutRect::FULL), Insets::NONE);
        assert_eq!(
            gutter_insets(&rect(0., 0., 0.5, 1.)),
            Insets {
                right: HALF_GAP,
                ..Insets::NONE
            }
        );
        assert_eq!(
            gutter_insets(&rect(0.5, 0.5, 0.5, 0.5)),
            Insets {
                top: HALF_GAP,
                left: HALF_GAP,
                ..Insets::NONE
            }
        );
        assert_eq!(
            gutter_insets(&rect(0.25, 0.25, 0.5, 0.5)),
            Insets {
                top: HALF_GAP,
                right: HALF_GAP,
                bottom: HALF_GAP,
                left: HALF_GAP,
            }
        );
        // A share that adds up to the whole but for the rounding still touches the edge.
        assert_eq!(gutter_insets(&rect(0.3, 0., 0.7 - 1e-9, 1.)).right, 0.);
        assert_eq!(
            Insets::NONE
                .plus(gutter_insets(&rect(0., 0., 0.5, 1.)))
                .plus(Insets {
                    top: 31.,
                    right: 1.,
                    bottom: 1.,
                    left: 1.,
                }),
            Insets {
                top: 31.,
                right: 4.,
                bottom: 1.,
                left: 1.,
            }
        );
    }

    #[test]
    fn every_pane_has_its_own_row_of_tabs_without_the_shared_strip() {
        let mut state = independent();
        state.open(ssh("a"), "a");
        let right = state.split("pane-test", PaneDirection::Right).unwrap();
        state.open(ssh("b"), "b");
        let plan = plan_canvas(&state, None, false);
        assert!(plan.strips.is_empty());
        assert_eq!(plan.panes.len(), 2);
        assert!(
            plan.panes
                .iter()
                .all(|pane| pane.header == PaneHeader::Strip)
        );
        assert_eq!(box_of(&plan, "pane-test").gutter.right, HALF_GAP);
        assert_eq!(box_of(&plan, &right).gutter.left, HALF_GAP);
        assert_eq!(plan.dividers.len(), 1);
        assert_eq!(plan.panes_in_view(), 2);
        assert_eq!(PaneHeader::Strip.height(38.), 38.);
        assert_eq!(PaneHeader::Heading.height(38.), HEADING_HEIGHT);
        assert_eq!(PaneHeader::None.height(38.), 0.);
    }

    #[test]
    fn a_point_of_the_canvas_is_on_a_part_of_a_sheet_or_in_a_gap() {
        let mut state = independent();
        state.open(ssh("a"), "a");
        let right = state.split("pane-test", PaneDirection::Right).unwrap();
        state.open(ssh("b"), "b");
        let plan = plan_canvas(&state, None, false);
        let at = |x: f32, y: f32| {
            plan.sheet_at(x, y, (1000., 600.), 38., 1.)
                .map(|(pane, part)| (pane.pane.id.as_str(), part))
        };
        // The hairline, the row of tabs under it, and what the pane shows.
        assert_eq!(at(10., 0.5), Some(("pane-test", SheetPart::Content)));
        assert_eq!(at(10., 1.), Some(("pane-test", SheetPart::Strip)));
        assert_eq!(at(10., 38.5), Some(("pane-test", SheetPart::Strip)));
        assert_eq!(at(10., 39.), Some(("pane-test", SheetPart::Content)));
        // Each sheet leaves half the gap toward the other.
        assert_eq!(at(496.5, 300.), Some(("pane-test", SheetPart::Content)));
        assert_eq!(at(497., 300.), None);
        assert_eq!(at(502.5, 300.), None);
        assert_eq!(at(503., 20.), Some((right.as_str(), SheetPart::Strip)));
        assert_eq!(at(1000., 300.), None);

        // With the one shared strip the panes of a split are headed.
        let mut state = grouped();
        let a = state.open(ssh("a"), "a");
        let b = state.open(ssh("b"), "b");
        state.show_beside(&b, PaneDirection::Right, Some(&a), None);
        let plan = plan_canvas(&state, None, false);
        let part = |x: f32, y: f32| {
            plan.sheet_at(x, y, (1000., 600.), 38., 1.)
                .map(|(pane, part)| (pane.pane.active_tab_id.clone(), part))
        };
        assert_eq!(part(10., 5.), Some((Some(a.clone()), SheetPart::Heading)));
        assert_eq!(
            part(10., 1. + HEADING_HEIGHT),
            Some((Some(a), SheetPart::Content))
        );
        assert_eq!(part(900., 30.), Some((Some(b.clone()), SheetPart::Heading)));
        // Without chrome there is nothing on top of a sheet.
        let bare = plan_canvas(&state, None, true);
        assert_eq!(
            bare.sheet_at(900., 5., (1000., 600.), 38., 0.)
                .map(|(_, part)| part),
            Some(SheetPart::Content)
        );
    }

    #[test]
    fn a_zoomed_pane_fills_the_canvas_and_covers_its_splits() {
        let mut state = independent();
        state.open(ssh("a"), "a");
        let right = state.split("pane-test", PaneDirection::Right).unwrap();
        state.open(ssh("b"), "b");
        assert!(state.toggle_zoom(Some(&right)));
        let plan = plan_canvas(&state, None, false);
        let zoomed = box_of(&plan, &right);
        assert!(zoomed.zoomed && zoomed.in_view);
        assert_eq!(zoomed.within, LayoutRect::FULL);
        assert_eq!(zoomed.gutter, Insets::NONE);
        assert!(!box_of(&plan, "pane-test").in_view);
        assert!(plan.dividers.is_empty());
        assert_eq!(plan.panes_in_view(), 1);
    }

    #[test]
    fn the_tabs_on_screen_are_the_ones_in_front_of_the_panes_in_view() {
        let mut state = independent();
        let behind = state.open(ssh("a"), "a");
        let front = state.open(ssh("b"), "b");
        let right = state.split("pane-test", PaneDirection::Right).unwrap();
        let beside = state.open(ssh("c"), "c");
        let plan = plan_canvas(&state, None, false);
        assert_eq!(
            plan.tabs_in_view(),
            HashSet::from([front.clone(), beside.clone()])
        );
        assert!(!plan.tabs_in_view().contains(&behind));
        // A pane that fills its tab view covers the tab beside it.
        assert!(state.toggle_zoom(Some(&right)));
        assert_eq!(
            plan_canvas(&state, None, false).tabs_in_view(),
            HashSet::from([beside])
        );
    }

    #[test]
    fn the_focus_mode_has_no_chrome_and_no_gaps() {
        let mut state = independent();
        state.open(ssh("a"), "a");
        state.split("pane-test", PaneDirection::Down).unwrap();
        state.open(ssh("b"), "b");
        let plan = plan_canvas(&state, None, true);
        assert!(
            plan.panes
                .iter()
                .all(|pane| pane.header == PaneHeader::None)
        );
        assert!(plan.panes.iter().all(|pane| pane.gutter == Insets::NONE));
        assert_eq!(plan.dividers.len(), 1);

        let mut state = grouped();
        state.open(ssh("a"), "a");
        assert!(plan_canvas(&state, None, true).strips.is_empty());
    }

    #[test]
    fn the_shared_strip_is_one_row_over_a_lone_sheet() {
        let mut state = grouped();
        // An empty window has no row of tabs: its one pane is the new tab page.
        let plan = plan_canvas(&state, None, false);
        assert!(plan.strips.is_empty());
        assert_eq!(plan.panes.len(), 1);
        assert_eq!(plan.panes[0].header, PaneHeader::None);

        let a = state.open(ssh("a"), "a");
        state.open(ssh("b"), "b");
        let plan = plan_canvas(&state, None, false);
        assert_eq!(plan.strips.len(), 1);
        let strip = &plan.strips[0];
        assert_eq!(strip.view_id, state.view_id);
        assert!(strip.focused);
        assert_eq!(strip.share, 1.);
        assert_eq!((strip.pad_left, strip.pad_right), (0., 0.));
        assert_eq!(strip.pane_id, state.active_pane_id);
        // One tab is in front: one sheet, with nothing on top of it.
        assert_eq!(plan.panes.len(), 1);
        assert_eq!(plan.panes[0].header, PaneHeader::None);
        assert_eq!(plan.panes[0].gutter, Insets::NONE);
        assert_ne!(state.active_id.as_deref(), Some(a.as_str()));
    }

    #[test]
    fn panes_of_a_tab_view_that_shows_several_are_headed() {
        let mut state = grouped();
        let a = state.open(ssh("a"), "a");
        crate::state::pane_actions::choose_pane(&mut state, Some(&a), PaneDirection::Right);
        let plan = plan_canvas(&state, None, false);
        assert_eq!(plan.panes.len(), 2);
        assert!(
            plan.panes
                .iter()
                .all(|pane| pane.header == PaneHeader::Heading)
        );
        assert_eq!(plan.dividers.len(), 1);
        assert_eq!(plan.strips.len(), 1);

        // One of them fills the tab view: no headings, and the split under it cannot be reached.
        let pane = state.active_pane_id.clone();
        assert!(state.toggle_zoom(Some(&pane)));
        let plan = plan_canvas(&state, None, false);
        assert!(
            plan.panes
                .iter()
                .all(|pane| pane.header == PaneHeader::None)
        );
        assert!(plan.dividers.is_empty());
        assert_eq!(box_of(&plan, &pane).within, LayoutRect::FULL);
        assert_eq!(plan.panes_in_view(), 1);
    }

    /// Two tab views side by side, the left one showing two panes.
    fn two_views() -> PaneNode {
        split(
            &view_split_id("left"),
            SplitDirection::Horizontal,
            0.4,
            split(
                "split-1",
                SplitDirection::Vertical,
                0.5,
                leaf("a"),
                leaf("b"),
            ),
            leaf("c"),
        )
    }

    #[test]
    fn a_pane_that_fills_its_tab_view_leaves_the_other_views_beside_it() {
        let root = two_views();
        assert_eq!(
            headed_panes(&root, true, None),
            HashSet::from(["a".to_owned(), "b".to_owned()])
        );
        assert!(headed_panes(&root, true, Some("a")).is_empty());
        assert!(headed_panes(&root, false, None).is_empty());
        // With the shared strip the pane fills its own view's part, and only that view's splits
        // lie under it.
        assert_eq!(zoom_rect(&root, true, Some("a")), rect(0., 0., 0.4, 1.));
        assert_eq!(
            covered_splits(&root, true, Some("a")),
            HashSet::from(["split-1".to_owned()])
        );
        assert_eq!(zoom_rect(&root, true, Some("c")), rect(0.4, 0., 0.6, 1.));
        assert!(covered_splits(&root, true, Some("c")).is_empty());
        // With a strip on every pane it fills the canvas.
        assert_eq!(zoom_rect(&root, false, Some("a")), LayoutRect::FULL);
        assert_eq!(covered_splits(&root, false, Some("a")).len(), 2);
        assert_eq!(zoom_rect(&root, true, None), LayoutRect::FULL);
        assert!(covered_splits(&root, true, None).is_empty());
    }

    #[test]
    fn a_divider_follows_the_pointer_within_its_own_split() {
        let bounds = rect(0.5, 0., 0.5, 1.);
        assert_eq!(
            ratio_at(SplitDirection::Horizontal, &bounds, 0.75),
            Some(0.5)
        );
        assert_eq!(
            ratio_at(SplitDirection::Horizontal, &bounds, 0.),
            Some(MIN_SPLIT_RATIO)
        );
        assert_eq!(
            ratio_at(SplitDirection::Horizontal, &bounds, 1.),
            Some(MAX_SPLIT_RATIO)
        );
        assert_eq!(
            ratio_at(SplitDirection::Vertical, &bounds, 0.25),
            Some(0.25)
        );
        assert_eq!(
            ratio_at(SplitDirection::Vertical, &rect(0., 0., 1., 0.), 0.5),
            None
        );
    }

    #[test]
    fn the_arrow_keys_move_a_divider_along_its_axis() {
        let near = |ratio: Option<f64>, expected: f64| {
            assert!(
                (ratio.expect("a ratio") - expected).abs() < 1e-9,
                "{ratio:?}"
            );
        };
        near(
            key_ratio(SplitDirection::Horizontal, 0.5, DividerKey::Left),
            0.45,
        );
        near(
            key_ratio(SplitDirection::Horizontal, 0.5, DividerKey::Right),
            0.55,
        );
        near(
            key_ratio(SplitDirection::Vertical, 0.5, DividerKey::Up),
            0.45,
        );
        near(
            key_ratio(SplitDirection::Vertical, 0.5, DividerKey::Down),
            0.55,
        );
        near(
            key_ratio(SplitDirection::Horizontal, 0.88, DividerKey::Right),
            0.9,
        );
        near(
            key_ratio(SplitDirection::Vertical, 0.12, DividerKey::Up),
            0.1,
        );
        near(
            key_ratio(SplitDirection::Vertical, 0.3, DividerKey::Home),
            0.5,
        );
        assert_eq!(
            key_ratio(SplitDirection::Horizontal, 0.5, DividerKey::Up),
            None
        );
        assert_eq!(
            key_ratio(SplitDirection::Vertical, 0.5, DividerKey::Left),
            None
        );
    }

    #[test]
    fn a_drag_is_previewed_without_changing_the_window() {
        let mut state = independent();
        state.open(ssh("a"), "a");
        let right = state.split("pane-test", PaneDirection::Right).unwrap();
        let split_id = match &state.root {
            PaneNode::Split(split) => split.id.clone(),
            PaneNode::Pane(_) => panic!("a split"),
        };
        let before = state.clone();
        let preview = previewed_canvas(&state, &split_id, 0.25);
        assert_eq!(state, before);
        let plan = plan_canvas(&state, Some(&preview), false);
        assert_eq!(box_of(&plan, "pane-test").within, rect(0., 0., 0.25, 1.));
        assert_eq!(box_of(&plan, &right).within, rect(0.25, 0., 0.75, 1.));
        assert_eq!(plan.dividers[0].ratio, 0.25);
        // A split that is not there leaves the canvas as it is.
        assert_eq!(previewed_canvas(&state, "split-none", 0.25), state.root);
    }

    #[test]
    fn decides_what_a_tab_shows() {
        let mut tab = TerminalTab::fresh("t", "p", "web-01", Some(ssh("web-01")));
        let terminal = SessionContent {
            editor: false,
            editor_shown: false,
            tool: None,
        };
        assert_eq!(tab_content(&tab), TabContent::Session(terminal));
        assert!(terminal_in_front(Some(&tab)));

        tab.editor_paths = vec!["/etc/hosts".to_owned()];
        tab.active_editor_path = Some("/etc/hosts".to_owned());
        assert_eq!(
            tab_content(&tab),
            TabContent::Session(SessionContent {
                editor: true,
                editor_shown: true,
                tool: None,
            })
        );
        assert!(
            !terminal_in_front(Some(&tab)),
            "the editor's strip is above the terminal"
        );
        tab.terminal_shown = Some(true);
        assert_eq!(
            tab_content(&tab),
            TabContent::Session(SessionContent {
                editor: true,
                editor_shown: false,
                tool: None,
            })
        );

        let mut tool = TerminalTab::fresh("t", "p", "web-01", Some(ssh("web-01")));
        tool.tool = Some(PaneTool::Files);
        assert_eq!(
            tab_content(&tool),
            TabContent::Session(SessionContent {
                tool: Some(PaneTool::Files),
                ..terminal
            })
        );
        assert!(!terminal_in_front(Some(&tool)));
        tool.tool = Some(PaneTool::New);
        assert_eq!(tab_content(&tool), TabContent::Pending);

        let desktop: SessionProfile =
            serde_json::from_value(serde_json::json!({ "kind": "vnc", "host": "10.0.0.9" }))
                .expect("a VNC profile");
        let desktop = TerminalTab::fresh("t", "p", "desk", Some(desktop));
        assert_eq!(tab_content(&desktop), TabContent::Desktop);
        assert!(!terminal_in_front(Some(&desktop)));
        let management: SessionProfile = serde_json::from_value(
            serde_json::json!({ "kind": "netconf", "host": "10.0.0.1", "user": "admin" }),
        )
        .expect("a NETCONF profile");
        let management = TerminalTab::fresh("t", "p", "router", Some(management));
        assert_eq!(tab_content(&management), TabContent::Management);

        let mut view = TerminalTab::fresh("t", "p", "Host monitor", None);
        assert_eq!(tab_content(&view), TabContent::NewTab);
        view.view = Some(ViewKind::Monitor);
        assert_eq!(tab_content(&view), TabContent::Monitor);
        view.view = Some(ViewKind::Hosts);
        assert_eq!(tab_content(&view), TabContent::Hosts);
        assert!(!terminal_in_front(Some(&view)));
        assert!(!terminal_in_front(None));
    }

    #[test]
    fn the_panes_input_goes_to_are_highlighted() {
        let panes = highlighted_panes("a", HashSet::from(["b".to_owned(), "c".to_owned()]));
        assert_eq!(panes.len(), 3);
        assert_eq!(
            highlighted_panes("a", HashSet::new()),
            HashSet::from(["a".to_owned()])
        );
    }

    #[test]
    fn a_tool_pane_says_what_it_waits_for() {
        let notice = |message: &str, connect: bool| ToolPaneShows::Notice {
            message: message.to_owned(),
            connect,
        };
        let mut tab = TerminalTab::fresh("t", "p", "web-01", Some(ssh("web-01")));
        tab.tool = Some(PaneTool::Files);
        assert_eq!(tool_connection(&tab), ToolConnection::Lease);
        assert_eq!(tool_pane_shows(&tab), notice("Connecting…", false));
        tab.status = TabStatus::Closed;
        assert_eq!(tool_pane_shows(&tab), notice("Not connected", true));
        tab.failure_reason = Some("Connection closed".to_owned());
        assert_eq!(tool_pane_shows(&tab), notice("Connection closed", true));
        tab.status = TabStatus::Connected;
        tab.conn_id = Some("conn-1".to_owned());
        assert_eq!(
            tool_pane_shows(&tab),
            ToolPaneShows::Tool {
                tool: PaneTool::Files,
                conn_id: "conn-1".to_owned(),
            }
        );
        tab.sftp_available = Some(false);
        assert_eq!(
            tool_pane_shows(&tab),
            notice("This host offers no SFTP", false)
        );
        tab.tool = Some(PaneTool::Ports);
        assert_eq!(
            tool_pane_shows(&tab),
            ToolPaneShows::Tool {
                tool: PaneTool::Ports,
                conn_id: "conn-1".to_owned(),
            }
        );
        // A restored tool pane waits to be asked.
        tab.connect_on_mount = false;
        assert_eq!(tool_connection(&tab), ToolConnection::None);
    }

    #[test]
    fn this_computer_needs_no_connection_for_its_tools() {
        let mut tab = TerminalTab::fresh("t", "p", "Local", Some(crate::model::local_profile()));
        tab.tool = Some(PaneTool::Git);
        assert_eq!(tool_connection(&tab), ToolConnection::Local);
        assert_eq!(
            tool_pane_shows(&tab),
            ToolPaneShows::Tool {
                tool: PaneTool::Git,
                conn_id: LOCAL_FILES_CONNECTION.to_owned(),
            }
        );
        // Nothing is forwarded from this computer to itself.
        tab.tool = Some(PaneTool::Ports);
        assert_eq!(tool_pane_shows(&tab), ToolPaneShows::Nothing);
    }

    #[test]
    fn only_shells_have_tools() {
        let telnet: SessionProfile =
            serde_json::from_value(serde_json::json!({ "kind": "telnet", "host": "10.0.0.2" }))
                .expect("a Telnet profile");
        let mut tab = TerminalTab::fresh("t", "p", "switch", Some(telnet));
        tab.tool = Some(PaneTool::Stats);
        assert_eq!(tool_connection(&tab), ToolConnection::None);
        assert_eq!(
            tool_pane_shows(&tab),
            ToolPaneShows::Notice {
                message: "This kind of session has no tools".to_owned(),
                connect: false,
            }
        );
    }
}
