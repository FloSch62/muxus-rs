//! The pane tree behind the tab canvas (port of `client/src/state/workspace-layout.ts`).
//!
//! A canvas is a binary tree of splits whose leaves are panes; each pane shows
//! one of its tabs. Every operation is a pure function from tree to tree, so the
//! tabs store can rebuild the canvas without ever unmounting a session.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::model::SessionProfile;

/// One pane: a tab strip plus the tab it shows.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PaneLeaf {
    pub id: String,
    pub active_tab_id: Option<String>,
}

/// Horizontal splits stack left/right; vertical splits stack top/bottom.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SplitDirection {
    Horizontal,
    Vertical,
}

impl SplitDirection {
    pub fn as_str(self) -> &'static str {
        match self {
            SplitDirection::Horizontal => "horizontal",
            SplitDirection::Vertical => "vertical",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SplitNode {
    pub id: String,
    pub direction: SplitDirection,
    /// Fraction occupied by `children[0]`.
    pub ratio: f64,
    pub children: Box<[PaneNode; 2]>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PaneNode {
    Pane(PaneLeaf),
    Split(SplitNode),
}

impl PaneNode {
    /// A leaf pane with the given id and active tab.
    pub fn pane(id: impl Into<String>, active_tab_id: Option<&str>) -> Self {
        PaneNode::Pane(PaneLeaf {
            id: id.into(),
            active_tab_id: active_tab_id.map(str::to_owned),
        })
    }

    /// A split of two subtrees.
    pub fn split(
        id: impl Into<String>,
        direction: SplitDirection,
        ratio: f64,
        first: PaneNode,
        second: PaneNode,
    ) -> Self {
        PaneNode::Split(SplitNode {
            id: id.into(),
            direction,
            ratio,
            children: Box::new([first, second]),
        })
    }

    pub fn id(&self) -> &str {
        match self {
            PaneNode::Pane(pane) => &pane.id,
            PaneNode::Split(split) => &split.id,
        }
    }

    pub fn is_pane(&self) -> bool {
        matches!(self, PaneNode::Pane(_))
    }

    pub fn as_pane(&self) -> Option<&PaneLeaf> {
        match self {
            PaneNode::Pane(pane) => Some(pane),
            PaneNode::Split(_) => None,
        }
    }

    pub fn as_split(&self) -> Option<&SplitNode> {
        match self {
            PaneNode::Pane(_) => None,
            PaneNode::Split(split) => Some(split),
        }
    }
}

/// Where a new pane goes, or which neighbour to look for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PaneDirection {
    Left,
    Right,
    Up,
    Down,
}

impl PaneDirection {
    pub fn as_str(self) -> &'static str {
        match self {
            PaneDirection::Left => "left",
            PaneDirection::Right => "right",
            PaneDirection::Up => "up",
            PaneDirection::Down => "down",
        }
    }
}

pub const PANE_DIRECTIONS: [PaneDirection; 4] = [
    PaneDirection::Left,
    PaneDirection::Right,
    PaneDirection::Up,
    PaneDirection::Down,
];

/// Horizontal splits stack left/right; vertical splits stack top/bottom.
pub fn split_axis(direction: PaneDirection) -> SplitDirection {
    match direction {
        PaneDirection::Left | PaneDirection::Right => SplitDirection::Horizontal,
        PaneDirection::Up | PaneDirection::Down => SplitDirection::Vertical,
    }
}

/// Left/up place the new pane before the existing one.
pub fn places_pane_first(direction: PaneDirection) -> bool {
    matches!(direction, PaneDirection::Left | PaneDirection::Up)
}

/// What a pane shows in place of a terminal. A `new` pane still asks what it should show
/// (`PaneTool` in `shared/src/workspaces.ts`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PaneTool {
    Files,
    Ports,
    Git,
    Workloads,
    Stats,
    New,
}

impl PaneTool {
    pub fn as_str(self) -> &'static str {
        match self {
            PaneTool::Files => "files",
            PaneTool::Ports => "ports",
            PaneTool::Git => "git",
            PaneTool::Workloads => "workloads",
            PaneTool::Stats => "stats",
            PaneTool::New => "new",
        }
    }
}

/// Tabs that show a view of Muxus itself instead of a session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ViewKind {
    Monitor,
    Hosts,
}

impl ViewKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ViewKind::Monitor => "monitor",
            ViewKind::Hosts => "hosts",
        }
    }

    /// What the tab is called (`VIEW_TAB_TITLES` in `client/src/panel-names.ts`).
    pub fn title(self) -> &'static str {
        match self {
            ViewKind::Monitor => "Host monitor",
            ViewKind::Hosts => "Hosts",
        }
    }

    /// What the tab shows, in the lists of tabs (`VIEW_TAB_DETAILS`).
    pub fn details(self) -> &'static str {
        match self {
            ViewKind::Monitor => "Statistics of every connected host",
            ViewKind::Hosts => "Every saved host",
        }
    }
}

/// What a saved tab holds: a session, or a view of Muxus itself, such as the host monitor.
#[derive(Clone, Debug, PartialEq)]
pub enum PersistableContent {
    Session {
        profile: Box<SessionProfile>,
        tool: Option<PaneTool>,
    },
    View(ViewKind),
}

/// A live tab as it is written into a saved workspace (`PersistableTab`).
#[derive(Clone, Debug, PartialEq)]
pub struct PersistableTab {
    pub id: String,
    pub pane_id: String,
    pub title: String,
    /// The name Muxus gives the tab, while `title` is one the person gave it.
    pub auto_title: Option<String>,
    pub content: PersistableContent,
    pub color: Option<String>,
    pub pinned: bool,
}

/// A tab read back from a saved workspace (`RestoredTab`).
#[derive(Clone, Debug, PartialEq)]
pub struct RestoredTab {
    pub id: String,
    pub pane_id: String,
    pub title: String,
    pub auto_title: Option<String>,
    pub content: PersistableContent,
    pub color: Option<String>,
    pub pinned: bool,
    /// Local shells start fresh immediately; remote sessions dial only when the restore opts
    /// in. Always false for a view of Muxus itself.
    pub connect_on_mount: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RestoreWorkspaceOptions {
    /// Dial restored remote sessions instead of waiting for a key press.
    pub connect_remote: bool,
}

/// A rectangle in canvas fractions: `0..1` on both axes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayoutRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl LayoutRect {
    pub const FULL: LayoutRect = LayoutRect {
        x: 0.0,
        y: 0.0,
        width: 1.0,
        height: 1.0,
    };
}

#[derive(Clone, Debug, PartialEq)]
pub struct FlatPane {
    pub pane: PaneLeaf,
    pub rect: LayoutRect,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FlatDivider {
    pub split_id: String,
    pub direction: SplitDirection,
    /// The whole split's rectangle; the divider sits at `ratio` along its axis.
    pub bounds: LayoutRect,
    pub ratio: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FlatPaneLayout {
    pub panes: Vec<FlatPane>,
    pub dividers: Vec<FlatDivider>,
}

/// Flatten a nested split tree into stable, absolute pane rectangles.
pub fn flatten_pane_layout(root: &PaneNode) -> FlatPaneLayout {
    fn visit(node: &PaneNode, rect: LayoutRect, result: &mut FlatPaneLayout) {
        match node {
            PaneNode::Pane(pane) => result.panes.push(FlatPane {
                pane: pane.clone(),
                rect,
            }),
            PaneNode::Split(split) => {
                result.dividers.push(FlatDivider {
                    split_id: split.id.clone(),
                    direction: split.direction,
                    bounds: rect,
                    ratio: split.ratio,
                });
                if split.direction == SplitDirection::Horizontal {
                    let first_width = rect.width * split.ratio;
                    visit(
                        &split.children[0],
                        LayoutRect {
                            width: first_width,
                            ..rect
                        },
                        result,
                    );
                    visit(
                        &split.children[1],
                        LayoutRect {
                            x: rect.x + first_width,
                            width: rect.width - first_width,
                            ..rect
                        },
                        result,
                    );
                } else {
                    let first_height = rect.height * split.ratio;
                    visit(
                        &split.children[0],
                        LayoutRect {
                            height: first_height,
                            ..rect
                        },
                        result,
                    );
                    visit(
                        &split.children[1],
                        LayoutRect {
                            y: rect.y + first_height,
                            height: rect.height - first_height,
                            ..rect
                        },
                        result,
                    );
                }
            }
        }
    }
    let mut result = FlatPaneLayout::default();
    visit(root, LayoutRect::FULL, &mut result);
    result
}

/// The side of a rectangle a point is nearest to, in the rectangle's own proportions.
pub fn nearest_edge(rect: LayoutRect, x: f64, y: f64) -> PaneDirection {
    let across = if rect.width > 0.0 {
        (x - rect.x) / rect.width
    } else {
        0.5
    };
    let down = if rect.height > 0.0 {
        (y - rect.y) / rect.height
    } else {
        0.5
    };
    let sides = [
        (PaneDirection::Right, 1.0 - across),
        (PaneDirection::Left, across),
        (PaneDirection::Down, 1.0 - down),
        (PaneDirection::Up, down),
    ];
    nearest(&sides).0
}

/// The first of the sides with the least distance, as `reduce` with `<` picks it.
fn nearest(sides: &[(PaneDirection, f64)]) -> (PaneDirection, f64) {
    let mut best = sides[0];
    for side in &sides[1..] {
        if side.1 < best.1 {
            best = *side;
        }
    }
    best
}

/// The half of a rectangle that a pane added on that side takes.
pub fn half_rect(rect: LayoutRect, direction: PaneDirection) -> LayoutRect {
    if split_axis(direction) == SplitDirection::Horizontal {
        let width = rect.width / 2.0;
        LayoutRect {
            width,
            x: if direction == PaneDirection::Left {
                rect.x
            } else {
                rect.x + width
            },
            ..rect
        }
    } else {
        let height = rect.height / 2.0;
        LayoutRect {
            height,
            y: if direction == PaneDirection::Up {
                rect.y
            } else {
                rect.y + height
            },
            ..rect
        }
    }
}

/// The left or the right side of the window, where a tab view stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ViewSide {
    Left,
    Right,
}

impl ViewSide {
    pub fn as_str(self) -> &'static str {
        match self {
            ViewSide::Left => "left",
            ViewSide::Right => "right",
        }
    }
}

/// Where something dragged over the canvas lands. Each place is drawn as the room it would take.
#[derive(Clone, Debug, PartialEq)]
pub enum DropZone {
    /// Along a whole side of what a tab view shows, beside everything on screen
    /// there. `view` is the place of that tab view in the window, left to right.
    Edge {
        direction: PaneDirection,
        rect: LayoutRect,
        view: Option<usize>,
    },
    /// On a side of one pane: the two share its room.
    Side {
        pane_id: String,
        direction: PaneDirection,
        rect: LayoutRect,
    },
    /// On the pane itself: in its place.
    Center { pane_id: String, rect: LayoutRect },
    /// At a side of the window, where one more tab view would stand.
    View { side: ViewSide, rect: LayoutRect },
}

impl DropZone {
    pub fn rect(&self) -> LayoutRect {
        match self {
            DropZone::Edge { rect, .. }
            | DropZone::Side { rect, .. }
            | DropZone::Center { rect, .. }
            | DropZone::View { rect, .. } => *rect,
        }
    }

    /// The pane a place is on: none for a side of a tab view or of the window.
    pub fn pane_id(&self) -> Option<&str> {
        match self {
            DropZone::Side { pane_id, .. } | DropZone::Center { pane_id, .. } => Some(pane_id),
            DropZone::Edge { .. } | DropZone::View { .. } => None,
        }
    }

    fn with_rect(mut self, next: LayoutRect) -> Self {
        match &mut self {
            DropZone::Edge { rect, .. }
            | DropZone::Side { rect, .. }
            | DropZone::Center { rect, .. }
            | DropZone::View { rect, .. } => *rect = next,
        }
        self
    }

    /// The same place, drawn as another room.
    pub fn in_rect(self, rect: LayoutRect) -> Self {
        self.with_rect(rect)
    }
}

/// The width of the band along a border, in the canvas's own proportions.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DropMargin {
    pub x: f64,
    pub y: f64,
}

/// How many panes stand side by side along a side of the canvas: columns for left and right,
/// rows for up and down.
fn tracks(root: &PaneNode, axis: SplitDirection) -> usize {
    match root {
        PaneNode::Split(split) if split.direction == axis => {
            tracks(&split.children[0], axis) + tracks(&split.children[1], axis)
        }
        _ => 1,
    }
}

/// The share of the canvas a pane takes along a whole side of it: that of one more column or row.
pub fn edge_share(root: &PaneNode, direction: PaneDirection) -> f64 {
    1.0 / (tracks(root, split_axis(direction)) + 1) as f64
}

pub fn edge_rect(root: &PaneNode, direction: PaneDirection) -> LayoutRect {
    let share = edge_share(root, direction);
    let across = split_axis(direction) == SplitDirection::Horizontal;
    LayoutRect {
        x: if direction == PaneDirection::Right {
            1.0 - share
        } else {
            0.0
        },
        y: if direction == PaneDirection::Down {
            1.0 - share
        } else {
            0.0
        },
        width: if across { share } else { 1.0 },
        height: if across { 1.0 } else { share },
    }
}

/// The place a point of the canvas stands for. The middle of a pane is the
/// pane itself, the rest of it is its nearest side, and a band along the
/// canvas's own border is that side of the whole canvas. `margin` is the width
/// of that band, in the canvas's own proportions.
pub fn drop_zone_at(
    root: &PaneNode,
    x: f64,
    y: f64,
    margin: Option<DropMargin>,
    heading: Option<&str>,
) -> Option<DropZone> {
    let panes = flatten_pane_layout(root).panes;
    if let Some(heading) = heading
        && let Some(target) = panes.iter().find(|entry| entry.pane.id == heading)
    {
        return Some(DropZone::Center {
            pane_id: heading.to_owned(),
            rect: target.rect,
        });
    }
    if let Some(margin) = margin
        && panes.len() > 1
    {
        let borders = [
            (PaneDirection::Left, x / margin.x),
            (PaneDirection::Right, (1.0 - x) / margin.x),
            (PaneDirection::Up, y / margin.y),
            (PaneDirection::Down, (1.0 - y) / margin.y),
        ];
        let (direction, distance) = nearest(&borders);
        if distance < 1.0 {
            return Some(DropZone::Edge {
                direction,
                rect: edge_rect(root, direction),
                view: None,
            });
        }
    }
    let entry = panes.iter().find(|entry| {
        let rect = entry.rect;
        x >= rect.x && x <= rect.x + rect.width && y >= rect.y && y <= rect.y + rect.height
    })?;
    let rect = entry.rect;
    let across = if rect.width > 0.0 {
        (x - rect.x) / rect.width
    } else {
        0.5
    };
    let down = if rect.height > 0.0 {
        (y - rect.y) / rect.height
    } else {
        0.5
    };
    if (across - 0.5).abs() < 0.25 && (down - 0.5).abs() < 0.25 {
        return Some(DropZone::Center {
            pane_id: entry.pane.id.clone(),
            rect,
        });
    }
    let direction = nearest_edge(rect, x, y);
    Some(DropZone::Side {
        pane_id: entry.pane.id.clone(),
        direction,
        rect: half_rect(rect, direction),
    })
}

pub fn find_pane<'a>(root: &'a PaneNode, pane_id: &str) -> Option<&'a PaneLeaf> {
    match root {
        PaneNode::Pane(pane) => (pane.id == pane_id).then_some(pane),
        PaneNode::Split(split) => find_pane(&split.children[0], pane_id)
            .or_else(|| find_pane(&split.children[1], pane_id)),
    }
}

pub fn contains_pane(root: &PaneNode, pane_id: &str) -> bool {
    find_pane(root, pane_id).is_some()
}

pub fn first_pane(root: &PaneNode) -> &PaneLeaf {
    match root {
        PaneNode::Pane(pane) => pane,
        PaneNode::Split(split) => first_pane(&split.children[0]),
    }
}

/// Panes in visual reading order: the order keyboard cycling follows.
pub fn panes_in_order(root: &PaneNode) -> Vec<&PaneLeaf> {
    fn collect<'a>(node: &'a PaneNode, out: &mut Vec<&'a PaneLeaf>) {
        match node {
            PaneNode::Pane(pane) => out.push(pane),
            PaneNode::Split(split) => {
                collect(&split.children[0], out);
                collect(&split.children[1], out);
            }
        }
    }
    let mut out = Vec::new();
    collect(root, &mut out);
    out
}

pub fn count_panes(root: &PaneNode) -> usize {
    match root {
        PaneNode::Pane(_) => 1,
        PaneNode::Split(split) => count_panes(&split.children[0]) + count_panes(&split.children[1]),
    }
}

/// The splits between the tab views carry, in their id, the id of the view on
/// their left. They are no part of a layout: a pane that fills the canvas fills
/// the part of its own tab view only, and the other tab views stay beside it.
const VIEW_SPLIT: &str = "tab-view:";

pub fn view_split_id(view_id: &str) -> String {
    format!("{VIEW_SPLIT}{view_id}")
}

pub fn is_view_split(split_id: &str) -> bool {
    split_id.starts_with(VIEW_SPLIT)
}

/// One tab view's part of the canvas: what it shows, and the room it has.
#[derive(Clone, Debug, PartialEq)]
pub struct ViewPart<'a> {
    pub node: &'a PaneNode,
    pub rect: LayoutRect,
}

/// The parts of the canvas the tab views stand in, left to right. One part where the window
/// has one tab view.
pub fn view_parts(root: &PaneNode) -> Vec<ViewPart<'_>> {
    let mut parts = Vec::new();
    let mut node = root;
    let mut x = 0.0;
    while let PaneNode::Split(split) = node {
        if !is_view_split(&split.id) {
            break;
        }
        let width = (1.0 - x) * split.ratio;
        parts.push(ViewPart {
            node: &split.children[0],
            rect: LayoutRect {
                x,
                y: 0.0,
                width,
                height: 1.0,
            },
        });
        x += width;
        node = &split.children[1];
    }
    parts.push(ViewPart {
        node,
        rect: LayoutRect {
            x,
            y: 0.0,
            width: 1.0 - x,
            height: 1.0,
        },
    });
    parts
}

/// The part of the canvas a pane shares with the other panes of its tab view.
pub fn view_part_of<'a>(root: &'a PaneNode, pane_id: &str) -> ViewPart<'a> {
    let mut parts = view_parts(root);
    let index = parts
        .iter()
        .position(|part| find_pane(part.node, pane_id).is_some())
        .unwrap_or(0);
    parts.swap_remove(index)
}

/// Whether a pane stays in view beside a zoomed one: a pane of another tab view does.
pub fn stays_beside_zoom(root: &PaneNode, pane_id: &str, zoomed_pane_id: &str) -> bool {
    pane_id != zoomed_pane_id
        && find_pane(view_part_of(root, zoomed_pane_id).node, pane_id).is_none()
}

/// The panes anyone can see: all of them, or a zoomed pane with what stays beside it.
pub fn panes_in_view<'a>(root: &'a PaneNode, zoomed_pane_id: Option<&str>) -> Vec<&'a PaneLeaf> {
    let Some(zoomed) = zoomed_pane_id.and_then(|id| find_pane(root, id)) else {
        return panes_in_order(root);
    };
    panes_in_order(root)
        .into_iter()
        .filter(|pane| pane.id == zoomed.id || stays_beside_zoom(root, &pane.id, &zoomed.id))
        .collect()
}

/// The tab on screen in each pane, in reading order. A zoomed pane covers the
/// panes it shares the canvas with, so while one is zoomed anything that acts
/// on "what is visible" must not reach the panes behind it.
pub fn visible_tab_ids(root: &PaneNode, zoomed_pane_id: Option<&str>) -> Vec<String> {
    panes_in_view(root, zoomed_pane_id)
        .into_iter()
        .filter_map(|pane| pane.active_tab_id.clone())
        .collect()
}

/// Which child of a split a path descends into.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Branch {
    First,
    Second,
}

impl Branch {
    pub fn index(self) -> usize {
        match self {
            Branch::First => 0,
            Branch::Second => 1,
        }
    }

    pub fn other(self) -> Branch {
        match self {
            Branch::First => Branch::Second,
            Branch::Second => Branch::First,
        }
    }
}

/// Splits from the root down to a pane, with the branch each one descends.
pub fn split_path<'a>(root: &'a PaneNode, pane_id: &str) -> Vec<(&'a SplitNode, Branch)> {
    let PaneNode::Split(split) = root else {
        return Vec::new();
    };
    for branch in [Branch::First, Branch::Second] {
        let child = &split.children[branch.index()];
        if !contains_pane(child, pane_id) {
            continue;
        }
        let mut path = vec![(split, branch)];
        path.extend(split_path(child, pane_id));
        return path;
    }
    Vec::new()
}

/// The split a pane shares with its closest sibling subtree.
pub fn parent_split<'a>(root: &'a PaneNode, pane_id: &str) -> Option<(&'a SplitNode, Branch)> {
    split_path(root, pane_id).pop()
}

/// The pane a directional move lands on, chosen by geometry rather than tree
/// shape: candidates must sit on that side and overlap the source pane across
/// the movement axis; the nearest one wins, then the one sharing the most edge.
pub fn neighbor_pane_id(
    root: &PaneNode,
    pane_id: &str,
    direction: PaneDirection,
) -> Option<String> {
    const EPSILON: f64 = 1e-6;
    let FlatPaneLayout { panes, .. } = flatten_pane_layout(root);
    let source = panes.iter().find(|entry| entry.pane.id == pane_id)?;
    let horizontal = split_axis(direction) == SplitDirection::Horizontal;
    let forward = matches!(direction, PaneDirection::Right | PaneDirection::Down);
    // (start, end, crossStart, crossEnd)
    let span = |rect: &LayoutRect| {
        if horizontal {
            (rect.x, rect.x + rect.width, rect.y, rect.y + rect.height)
        } else {
            (rect.y, rect.y + rect.height, rect.x, rect.x + rect.width)
        }
    };
    let from = span(&source.rect);

    let mut best_id: Option<&str> = None;
    let mut best_score = f64::INFINITY;
    for candidate in &panes {
        if candidate.pane.id == pane_id {
            continue;
        }
        let to = span(&candidate.rect);
        let gap = if forward {
            to.0 - from.1
        } else {
            from.0 - to.1
        };
        if gap < -EPSILON {
            continue;
        }
        let overlap = from.3.min(to.3) - from.2.max(to.2);
        if overlap <= EPSILON {
            continue;
        }
        let score = gap * 1_000.0 - overlap;
        if score < best_score {
            best_score = score;
            best_id = Some(&candidate.pane.id);
        }
    }
    best_id.map(str::to_owned)
}

/// Give every pane an equal share of the canvas along its split axis.
pub fn equalize_splits(root: &PaneNode) -> PaneNode {
    match root {
        PaneNode::Pane(_) => root.clone(),
        PaneNode::Split(split) => {
            let first = equalize_splits(&split.children[0]);
            let second = equalize_splits(&split.children[1]);
            let first_count = count_panes(&first) as f64;
            let ratio = clamp_ratio(first_count / (first_count + count_panes(&second) as f64));
            PaneNode::Split(SplitNode {
                id: split.id.clone(),
                direction: split.direction,
                ratio,
                children: Box::new([first, second]),
            })
        }
    }
}

/// Replace the pane with `pane_id` by whatever `update` builds from it.
pub fn update_pane(
    root: &PaneNode,
    pane_id: &str,
    update: impl FnOnce(&PaneLeaf) -> PaneNode,
) -> PaneNode {
    fn walk(
        node: &PaneNode,
        pane_id: &str,
        update: &mut Option<impl FnOnce(&PaneLeaf) -> PaneNode>,
    ) -> PaneNode {
        match node {
            PaneNode::Pane(pane) if pane.id == pane_id => match update.take() {
                Some(update) => update(pane),
                None => node.clone(),
            },
            PaneNode::Pane(_) => node.clone(),
            PaneNode::Split(split) => {
                let first = walk(&split.children[0], pane_id, update);
                let second = walk(&split.children[1], pane_id, update);
                split.with_children(first, second)
            }
        }
    }
    walk(root, pane_id, &mut Some(update))
}

/// Point a pane at a different tab.
pub fn set_active_tab(root: &PaneNode, pane_id: &str, active_tab_id: Option<String>) -> PaneNode {
    update_pane(root, pane_id, |pane| {
        PaneNode::Pane(PaneLeaf {
            id: pane.id.clone(),
            active_tab_id,
        })
    })
}

impl SplitNode {
    /// This split with new children.
    fn with_children(&self, first: PaneNode, second: PaneNode) -> PaneNode {
        PaneNode::Split(SplitNode {
            id: self.id.clone(),
            direction: self.direction,
            ratio: self.ratio,
            children: Box::new([first, second]),
        })
    }
}

pub fn update_split_ratio(root: &PaneNode, split_id: &str, ratio: f64) -> PaneNode {
    match root {
        PaneNode::Pane(_) => root.clone(),
        PaneNode::Split(split) if split.id == split_id => PaneNode::Split(SplitNode {
            ratio: clamp_ratio(ratio),
            ..split.clone()
        }),
        PaneNode::Split(split) => {
            let first = update_split_ratio(&split.children[0], split_id, ratio);
            let second = update_split_ratio(&split.children[1], split_id, ratio);
            split.with_children(first, second)
        }
    }
}

/// Remove an empty pane and collapse its parent split around the sibling.
pub fn remove_pane(root: &PaneNode, pane_id: &str) -> Option<PaneNode> {
    match root {
        PaneNode::Pane(pane) => (pane.id != pane_id).then(|| root.clone()),
        PaneNode::Split(split) => {
            let first = remove_pane(&split.children[0], pane_id);
            let second = remove_pane(&split.children[1], pane_id);
            match (first, second) {
                (None, second) => second,
                (first, None) => first,
                (Some(first), Some(second)) => Some(split.with_children(first, second)),
            }
        }
    }
}

/// Drop an emptied pane and hand focus to the sibling that takes over its
/// space, so closing the last tab of a split behaves like closing the pane.
/// Returns `None` when the pane is the whole canvas: that one stays.
pub fn collapse_pane(root: &PaneNode, pane_id: &str) -> Option<(PaneNode, PaneLeaf)> {
    if root.is_pane() {
        return None;
    }
    let sibling = parent_split(root, pane_id)
        .map(|(split, branch)| split.children[branch.other().index()].clone());
    let next = remove_pane(root, pane_id)?;
    let focus = first_pane(sibling.as_ref().unwrap_or(&next)).clone();
    Some((next, focus))
}

/// A saved host a non-terminal workspace tab refers to (`WorkspaceConnectionRef`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceConnectionRef {
    /// `openssh` or `profile`.
    pub source: String,
    /// OpenSSH alias when source=openssh, stable database profile ID otherwise.
    pub id: String,
}

/// `WorkspaceTabLayout`: one tab as a saved workspace stores it.
#[derive(Clone, Debug, PartialEq)]
pub enum WorkspaceTabLayout {
    Terminal {
        id: String,
        /// What the pane shows in place of a terminal. Never `new`: a pane that still asks
        /// what to show is not saved.
        tool: Option<PaneTool>,
        title: String,
        /// The name Muxus gives the tab, while `title` is one the person gave it.
        auto_title: Option<String>,
        profile: Box<SessionProfile>,
        cwd_hint: Option<String>,
        /// User-set color flag marking the tab.
        color: Option<String>,
        /// Pinned tabs stay at the start of their pane's tab strip.
        pinned: Option<bool>,
        /// Restoring a layout may offer a fresh connection; it never resumes a process.
        offer_reconnect: bool,
    },
    /// The host monitor or the hosts tab: a view of Muxus itself, with no session to restore.
    View {
        id: String,
        kind: ViewKind,
        title: String,
        auto_title: Option<String>,
        color: Option<String>,
        pinned: Option<bool>,
    },
    Sftp {
        id: String,
        title: String,
        connection: WorkspaceConnectionRef,
        path: Option<String>,
    },
    Editor {
        id: String,
        title: String,
        connection: WorkspaceConnectionRef,
        path: Option<String>,
    },
}

impl WorkspaceTabLayout {
    pub fn id(&self) -> &str {
        match self {
            WorkspaceTabLayout::Terminal { id, .. }
            | WorkspaceTabLayout::View { id, .. }
            | WorkspaceTabLayout::Sftp { id, .. }
            | WorkspaceTabLayout::Editor { id, .. } => id,
        }
    }
}

// Written in the order the server's schema gives the keys (`id`, then `kind`), so a layout
// reads the same here as where the Electron app stored it.
impl Serialize for WorkspaceTabLayout {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Terminal<'a> {
            id: &'a str,
            kind: &'static str,
            #[serde(skip_serializing_if = "Option::is_none")]
            tool: Option<PaneTool>,
            title: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            auto_title: Option<&'a str>,
            profile: &'a SessionProfile,
            #[serde(skip_serializing_if = "Option::is_none")]
            cwd_hint: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            color: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            pinned: Option<bool>,
            offer_reconnect: bool,
        }
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct View<'a> {
            id: &'a str,
            kind: ViewKind,
            title: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            auto_title: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            color: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            pinned: Option<bool>,
        }
        #[derive(Serialize)]
        struct Connection<'a> {
            id: &'a str,
            kind: &'static str,
            title: &'a str,
            connection: &'a WorkspaceConnectionRef,
            #[serde(skip_serializing_if = "Option::is_none")]
            path: Option<&'a str>,
        }
        match self {
            WorkspaceTabLayout::Terminal {
                id,
                tool,
                title,
                auto_title,
                profile,
                cwd_hint,
                color,
                pinned,
                offer_reconnect,
            } => Terminal {
                id,
                kind: "terminal",
                tool: *tool,
                title,
                auto_title: auto_title.as_deref(),
                profile,
                cwd_hint: cwd_hint.as_deref(),
                color: color.as_deref(),
                pinned: *pinned,
                offer_reconnect: *offer_reconnect,
            }
            .serialize(serializer),
            WorkspaceTabLayout::View {
                id,
                kind,
                title,
                auto_title,
                color,
                pinned,
            } => View {
                id,
                kind: *kind,
                title,
                auto_title: auto_title.as_deref(),
                color: color.as_deref(),
                pinned: *pinned,
            }
            .serialize(serializer),
            WorkspaceTabLayout::Sftp {
                id,
                title,
                connection,
                path,
            }
            | WorkspaceTabLayout::Editor {
                id,
                title,
                connection,
                path,
            } => Connection {
                id,
                kind: if matches!(self, WorkspaceTabLayout::Sftp { .. }) {
                    "sftp"
                } else {
                    "editor"
                },
                title,
                connection,
                path: path.as_deref(),
            }
            .serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for WorkspaceTabLayout {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct View {
            id: String,
            title: String,
            auto_title: Option<String>,
            color: Option<String>,
            pinned: Option<bool>,
        }
        #[derive(Deserialize)]
        struct Connection {
            id: String,
            title: String,
            connection: WorkspaceConnectionRef,
            path: Option<String>,
        }
        #[derive(Deserialize)]
        #[serde(tag = "kind", rename_all = "lowercase")]
        enum Wire {
            #[serde(rename_all = "camelCase")]
            Terminal {
                id: String,
                tool: Option<PaneTool>,
                title: String,
                auto_title: Option<String>,
                profile: Box<SessionProfile>,
                cwd_hint: Option<String>,
                color: Option<String>,
                pinned: Option<bool>,
                offer_reconnect: bool,
            },
            Monitor(View),
            Hosts(View),
            Sftp(Connection),
            Editor(Connection),
        }
        let view = |kind, tab: View| WorkspaceTabLayout::View {
            id: tab.id,
            kind,
            title: tab.title,
            auto_title: tab.auto_title,
            color: tab.color,
            pinned: tab.pinned,
        };
        Ok(match Wire::deserialize(deserializer)? {
            Wire::Terminal {
                id,
                tool,
                title,
                auto_title,
                profile,
                cwd_hint,
                color,
                pinned,
                offer_reconnect,
            } => WorkspaceTabLayout::Terminal {
                id,
                tool,
                title,
                auto_title,
                profile,
                cwd_hint,
                color,
                pinned,
                offer_reconnect,
            },
            Wire::Monitor(tab) => view(ViewKind::Monitor, tab),
            Wire::Hosts(tab) => view(ViewKind::Hosts, tab),
            Wire::Sftp(tab) => WorkspaceTabLayout::Sftp {
                id: tab.id,
                title: tab.title,
                connection: tab.connection,
                path: tab.path,
            },
            Wire::Editor(tab) => WorkspaceTabLayout::Editor {
                id: tab.id,
                title: tab.title,
                connection: tab.connection,
                path: tab.path,
            },
        })
    }
}

/// `WorkspaceNode`: the persisted pane tree.
#[derive(Clone, Debug, PartialEq)]
pub enum WorkspaceNode {
    Pane {
        id: String,
        tabs: Vec<WorkspaceTabLayout>,
        active_tab_id: Option<String>,
    },
    Split {
        id: String,
        direction: SplitDirection,
        /// Fraction occupied by children[0].
        ratio: f64,
        children: Box<[WorkspaceNode; 2]>,
    },
}

// `id`, then `type`, as the server's schema orders them.
impl Serialize for WorkspaceNode {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Pane<'a> {
            id: &'a str,
            #[serde(rename = "type")]
            kind: &'static str,
            tabs: &'a [WorkspaceTabLayout],
            #[serde(skip_serializing_if = "Option::is_none")]
            active_tab_id: Option<&'a str>,
        }
        #[derive(Serialize)]
        struct Split<'a> {
            id: &'a str,
            #[serde(rename = "type")]
            kind: &'static str,
            direction: SplitDirection,
            #[serde(with = "muxus_core::js::number")]
            ratio: f64,
            children: &'a [WorkspaceNode; 2],
        }
        match self {
            WorkspaceNode::Pane {
                id,
                tabs,
                active_tab_id,
            } => Pane {
                id,
                kind: "pane",
                tabs,
                active_tab_id: active_tab_id.as_deref(),
            }
            .serialize(serializer),
            WorkspaceNode::Split {
                id,
                direction,
                ratio,
                children,
            } => Split {
                id,
                kind: "split",
                direction: *direction,
                ratio: *ratio,
                children,
            }
            .serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for WorkspaceNode {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(tag = "type", rename_all = "lowercase")]
        enum Wire {
            #[serde(rename_all = "camelCase")]
            Pane {
                id: String,
                tabs: Vec<WorkspaceTabLayout>,
                active_tab_id: Option<String>,
            },
            Split {
                id: String,
                direction: SplitDirection,
                ratio: f64,
                children: Box<[WorkspaceNode; 2]>,
            },
        }
        Ok(match Wire::deserialize(deserializer)? {
            Wire::Pane {
                id,
                tabs,
                active_tab_id,
            } => WorkspaceNode::Pane {
                id,
                tabs,
                active_tab_id,
            },
            Wire::Split {
                id,
                direction,
                ratio,
                children,
            } => WorkspaceNode::Split {
                id,
                direction,
                ratio,
                children,
            },
        })
    }
}

/// Tabs kept tiled as they open and close (`WorkspaceLayoutV1.tiling`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tiling {
    Columns,
    Rows,
}

/// Focus and tabs-only mode per target or kept session, identified by a member tab
/// (one entry of `WorkspaceLayoutV1.groupFocus`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupFocus {
    pub tab_id: String,
    pub tabs_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visible: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<usize>,
}

/// One tab view as a workspace keeps it: its tabs in the order of its row, its share of the
/// width, and the tab it had in focus (one entry of `WorkspaceLayoutV1.tabViews`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedTabView {
    pub tab_ids: Vec<String>,
    #[serde(with = "muxus_core::js::number")]
    pub share: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub front: Option<String>,
}

/// `WorkspaceLayoutV1`: what a workspace and the window state store of a window. It is read
/// and written as the JSON the Electron app stores (`"version": 1` included).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorkspaceLayout {
    /// `None` for an empty window (always written, as `null`).
    pub root: Option<WorkspaceNode>,
    /// Focus and tabs-only mode per target or kept session, identified by a member tab.
    pub group_focus: Option<Vec<GroupFocus>>,
    pub active_pane_id: Option<String>,
    /// Tabs kept tiled as they open and close; absent while they join the focused pane.
    pub tiling: Option<Tiling>,
    /// The tab views the one tab strip was split into, left to right. Absent while the
    /// window has one row of tabs.
    pub tab_views: Option<Vec<SavedTabView>>,
}

impl Serialize for WorkspaceLayout {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire<'a> {
            version: u8,
            root: &'a Option<WorkspaceNode>,
            #[serde(skip_serializing_if = "Option::is_none")]
            group_focus: &'a Option<Vec<GroupFocus>>,
            #[serde(skip_serializing_if = "Option::is_none")]
            active_pane_id: &'a Option<String>,
            #[serde(skip_serializing_if = "Option::is_none")]
            tiling: Option<Tiling>,
            #[serde(skip_serializing_if = "Option::is_none")]
            tab_views: &'a Option<Vec<SavedTabView>>,
        }
        Wire {
            version: 1,
            root: &self.root,
            group_focus: &self.group_focus,
            active_pane_id: &self.active_pane_id,
            tiling: self.tiling,
            tab_views: &self.tab_views,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for WorkspaceLayout {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire {
            version: f64,
            root: Option<WorkspaceNode>,
            #[serde(default)]
            group_focus: Option<Vec<GroupFocus>>,
            #[serde(default)]
            active_pane_id: Option<String>,
            #[serde(default)]
            tiling: Option<Tiling>,
            #[serde(default)]
            tab_views: Option<Vec<SavedTabView>>,
        }
        let wire = Wire::deserialize(deserializer)?;
        if wire.version != 1.0 {
            return Err(serde::de::Error::custom("Invalid input: expected 1"));
        }
        Ok(WorkspaceLayout {
            root: wire.root,
            group_focus: wire.group_focus,
            active_pane_id: wire.active_pane_id,
            tiling: wire.tiling,
            tab_views: wire.tab_views,
        })
    }
}

pub fn serialize_workspace(
    root: &PaneNode,
    tabs: &[PersistableTab],
    active_pane_id: &str,
    tiling: Option<Tiling>,
) -> WorkspaceLayout {
    let mut by_pane: HashMap<&str, Vec<&PersistableTab>> = HashMap::new();
    for tab in tabs {
        // A pane that still asks what to show holds nothing to come back to.
        if matches!(
            tab.content,
            PersistableContent::Session {
                tool: Some(PaneTool::New),
                ..
            }
        ) {
            continue;
        }
        by_pane.entry(tab.pane_id.as_str()).or_default().push(tab);
    }
    fn serialize_node(
        node: &PaneNode,
        by_pane: &HashMap<&str, Vec<&PersistableTab>>,
    ) -> WorkspaceNode {
        match node {
            PaneNode::Split(split) => WorkspaceNode::Split {
                id: split.id.clone(),
                direction: split.direction,
                ratio: split.ratio,
                children: Box::new([
                    serialize_node(&split.children[0], by_pane),
                    serialize_node(&split.children[1], by_pane),
                ]),
            },
            PaneNode::Pane(pane) => {
                let pane_tabs = by_pane
                    .get(pane.id.as_str())
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let active_tab_id = if pane_tabs
                    .iter()
                    .any(|tab| Some(&tab.id) == pane.active_tab_id.as_ref())
                {
                    pane.active_tab_id.clone()
                } else {
                    pane_tabs.first().map(|tab| tab.id.clone())
                };
                WorkspaceNode::Pane {
                    id: pane.id.clone(),
                    tabs: pane_tabs
                        .iter()
                        .map(|tab| match &tab.content {
                            PersistableContent::View(kind) => WorkspaceTabLayout::View {
                                id: tab.id.clone(),
                                kind: *kind,
                                title: tab.title.clone(),
                                auto_title: tab.auto_title.clone(),
                                color: tab.color.clone(),
                                pinned: tab.pinned.then_some(true),
                            },
                            PersistableContent::Session { profile, tool } => {
                                WorkspaceTabLayout::Terminal {
                                    id: tab.id.clone(),
                                    tool: *tool,
                                    title: tab.title.clone(),
                                    auto_title: tab.auto_title.clone(),
                                    profile: profile.clone(),
                                    cwd_hint: match &**profile {
                                        SessionProfile::Local(local) => local.cwd.clone(),
                                        _ => None,
                                    },
                                    color: tab.color.clone(),
                                    pinned: tab.pinned.then_some(true),
                                    offer_reconnect: true,
                                }
                            }
                        })
                        .collect(),
                    active_tab_id,
                }
            }
        }
    }
    WorkspaceLayout {
        root: Some(serialize_node(root, &by_pane)),
        group_focus: None,
        active_pane_id: Some(active_pane_id.to_owned()),
        tiling,
        tab_views: None,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct RestoredWorkspace {
    pub root: PaneNode,
    pub tabs: Vec<RestoredTab>,
    pub active_pane_id: String,
    pub active_id: Option<String>,
    pub tiling: Option<Tiling>,
}

pub fn restore_workspace(
    layout: &WorkspaceLayout,
    options: RestoreWorkspaceOptions,
) -> Option<RestoredWorkspace> {
    let root = layout.root.as_ref()?;
    let mut tabs = Vec::new();
    fn restore_node(
        node: &WorkspaceNode,
        options: RestoreWorkspaceOptions,
        tabs: &mut Vec<RestoredTab>,
    ) -> PaneNode {
        match node {
            WorkspaceNode::Split {
                id,
                direction,
                ratio,
                children,
            } => {
                let first = restore_node(&children[0], options, tabs);
                let second = restore_node(&children[1], options, tabs);
                PaneNode::split(id.clone(), *direction, clamp_ratio(*ratio), first, second)
            }
            WorkspaceNode::Pane {
                id,
                tabs: pane_tabs,
                active_tab_id,
            } => {
                let mut shown_ids = Vec::new();
                for tab in pane_tabs {
                    match tab {
                        WorkspaceTabLayout::View {
                            id: tab_id,
                            kind,
                            title,
                            auto_title,
                            color,
                            pinned,
                        } => {
                            // The workspace may be older than the name Muxus has for it now.
                            let name = kind.title();
                            let renamed = auto_title.is_some();
                            shown_ids.push(tab_id.clone());
                            tabs.push(RestoredTab {
                                id: tab_id.clone(),
                                pane_id: id.clone(),
                                title: if renamed {
                                    title.clone()
                                } else {
                                    name.to_owned()
                                },
                                auto_title: renamed.then(|| name.to_owned()),
                                content: PersistableContent::View(*kind),
                                color: color.clone(),
                                pinned: pinned.unwrap_or(false),
                                connect_on_mount: false,
                            });
                        }
                        WorkspaceTabLayout::Terminal {
                            id: tab_id,
                            tool,
                            title,
                            auto_title,
                            profile,
                            color,
                            pinned,
                            offer_reconnect,
                            ..
                        } => {
                            // Workspaces written before TERM became fixed may still carry an
                            // override; the profile model here has no `term` field, so the
                            // override is already gone by the time a layout reaches this point.
                            let connect_on_mount = matches!(**profile, SessionProfile::Local(_))
                                || (options.connect_remote && *offer_reconnect);
                            shown_ids.push(tab_id.clone());
                            tabs.push(RestoredTab {
                                id: tab_id.clone(),
                                pane_id: id.clone(),
                                title: title.clone(),
                                auto_title: auto_title.clone(),
                                content: PersistableContent::Session {
                                    profile: profile.clone(),
                                    tool: *tool,
                                },
                                color: color.clone(),
                                pinned: pinned.unwrap_or(false),
                                connect_on_mount,
                            });
                        }
                        WorkspaceTabLayout::Sftp { .. } | WorkspaceTabLayout::Editor { .. } => {}
                    }
                }
                let active = if shown_ids
                    .iter()
                    .any(|tab_id| Some(tab_id) == active_tab_id.as_ref())
                {
                    active_tab_id.clone()
                } else {
                    shown_ids.first().cloned()
                };
                PaneNode::Pane(PaneLeaf {
                    id: id.clone(),
                    active_tab_id: active,
                })
            }
        }
    }
    let root = restore_node(root, options, &mut tabs);
    let requested = layout
        .active_pane_id
        .as_deref()
        .and_then(|id| find_pane(&root, id));
    let active_pane = requested.unwrap_or_else(|| first_pane(&root)).clone();
    Some(RestoredWorkspace {
        root,
        tabs,
        active_pane_id: active_pane.id,
        active_id: active_pane.active_tab_id,
        tiling: layout.tiling,
    })
}

pub(crate) fn clamp_ratio(ratio: f64) -> f64 {
    ratio.clamp(0.1, 0.9)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane(id: &str, active: Option<&str>) -> PaneNode {
        PaneNode::pane(id, active)
    }

    fn root() -> PaneNode {
        PaneNode::split(
            "split-root",
            SplitDirection::Horizontal,
            0.6,
            pane("pane-left", Some("tab-a")),
            PaneNode::split(
                "split-right",
                SplitDirection::Vertical,
                0.5,
                pane("pane-top", None),
                pane("pane-bottom", Some("tab-b")),
            ),
        )
    }

    fn rect(x: f64, y: f64, width: f64, height: f64) -> LayoutRect {
        LayoutRect {
            x,
            y,
            width,
            height,
        }
    }

    fn split_of(node: &PaneNode) -> &SplitNode {
        node.as_split().expect("a split")
    }

    // tests/unit/client/workspace-layout.test.ts

    // describe: pane tree operations

    #[test]
    fn flattens_nested_splits_into_stable_absolute_pane_rectangles() {
        let flat = flatten_pane_layout(&root());
        let panes: Vec<_> = flat
            .panes
            .iter()
            .map(|entry| (entry.pane.id.as_str(), entry.rect))
            .collect();
        assert_eq!(
            panes,
            vec![
                ("pane-left", rect(0.0, 0.0, 0.6, 1.0)),
                ("pane-top", rect(0.6, 0.0, 0.4, 0.5)),
                ("pane-bottom", rect(0.6, 0.5, 0.4, 0.5)),
            ]
        );
        let dividers: Vec<_> = flat
            .dividers
            .iter()
            .map(|divider| divider.split_id.as_str())
            .collect();
        assert_eq!(dividers, vec!["split-root", "split-right"]);
    }

    #[test]
    fn updates_one_leaf_and_clamps_divider_ratios() {
        let root = root();
        assert_eq!(update_split_ratio(&root, "split-right", 0.5), root);
        let activated = update_pane(&root, "pane-top", |pane| {
            PaneNode::Pane(PaneLeaf {
                active_tab_id: Some("tab-c".into()),
                ..pane.clone()
            })
        });
        let resized = update_split_ratio(&activated, "split-right", 0.99);
        let right = split_of(&split_of(&resized).children[1]);
        assert_eq!(right.ratio, 0.9);
        assert_eq!(
            right.children[0]
                .as_pane()
                .unwrap()
                .active_tab_id
                .as_deref(),
            Some("tab-c")
        );
    }

    #[test]
    fn collapses_a_parent_split_when_an_empty_pane_is_removed() {
        let without_top = remove_pane(&root(), "pane-top").unwrap();
        let split = split_of(&without_top);
        assert_eq!(split.id, "split-root");
        assert_eq!(split.children[0].id(), "pane-left");
        assert_eq!(split.children[1].id(), "pane-bottom");
    }

    #[test]
    fn counts_the_tab_of_every_pane_on_screen_and_only_the_zoomed_one() {
        assert_eq!(visible_tab_ids(&root(), None), vec!["tab-a", "tab-b"]);
        // A zoomed pane covers the canvas: the rest are behind it, not on screen.
        assert_eq!(visible_tab_ids(&root(), Some("pane-bottom")), vec!["tab-b"]);
        // A pane the zoom outlived leaves the whole canvas visible again.
        assert_eq!(
            visible_tab_ids(&root(), Some("pane-gone")),
            vec!["tab-a", "tab-b"]
        );
    }

    // describe: directional pane navigation

    #[test]
    fn follows_what_the_eye_sees_rather_than_the_tree_shape() {
        let root = root();
        // pane-left spans the full height, so both right-hand panes border it.
        assert_eq!(
            neighbor_pane_id(&root, "pane-left", PaneDirection::Right).as_deref(),
            Some("pane-top")
        );
        assert_eq!(
            neighbor_pane_id(&root, "pane-bottom", PaneDirection::Left).as_deref(),
            Some("pane-left")
        );
        assert_eq!(
            neighbor_pane_id(&root, "pane-top", PaneDirection::Down).as_deref(),
            Some("pane-bottom")
        );
        assert_eq!(
            neighbor_pane_id(&root, "pane-bottom", PaneDirection::Up).as_deref(),
            Some("pane-top")
        );
    }

    #[test]
    fn has_no_neighbour_at_the_edges_of_the_canvas() {
        let root = root();
        assert_eq!(
            neighbor_pane_id(&root, "pane-left", PaneDirection::Left),
            None
        );
        assert_eq!(
            neighbor_pane_id(&root, "pane-left", PaneDirection::Up),
            None
        );
        assert_eq!(
            neighbor_pane_id(&root, "pane-top", PaneDirection::Right),
            None
        );
        assert_eq!(
            neighbor_pane_id(&root, "pane-bottom", PaneDirection::Down),
            None
        );
        assert_eq!(
            neighbor_pane_id(&root, "missing", PaneDirection::Left),
            None
        );
    }

    #[test]
    fn skips_panes_that_only_touch_at_a_corner() {
        let stacked = PaneNode::split(
            "split-root",
            SplitDirection::Horizontal,
            0.5,
            PaneNode::split(
                "split-left",
                SplitDirection::Vertical,
                0.5,
                pane("pane-nw", None),
                pane("pane-sw", None),
            ),
            PaneNode::split(
                "split-right",
                SplitDirection::Vertical,
                0.5,
                pane("pane-ne", None),
                pane("pane-se", None),
            ),
        );
        assert_eq!(
            neighbor_pane_id(&stacked, "pane-nw", PaneDirection::Right).as_deref(),
            Some("pane-ne")
        );
        assert_eq!(
            neighbor_pane_id(&stacked, "pane-sw", PaneDirection::Right).as_deref(),
            Some("pane-se")
        );
    }

    #[test]
    fn reports_pane_order_membership_and_the_enclosing_split() {
        let root = root();
        let order: Vec<_> = panes_in_order(&root)
            .iter()
            .map(|pane| pane.id.as_str())
            .collect();
        assert_eq!(order, vec!["pane-left", "pane-top", "pane-bottom"]);
        assert!(contains_pane(&root, "pane-bottom"));
        assert!(!contains_pane(&root, "pane-missing"));
        let (split, branch) = parent_split(&root, "pane-top").unwrap();
        assert_eq!((split.id.as_str(), branch), ("split-right", Branch::First));
        let (split, branch) = parent_split(&root, "pane-left").unwrap();
        assert_eq!((split.id.as_str(), branch), ("split-root", Branch::First));
    }

    #[test]
    fn weights_an_even_layout_by_how_many_panes_each_side_holds() {
        let even = equalize_splits(&root());
        let split = split_of(&even);
        assert_eq!(split.id, "split-root");
        assert_eq!(split.ratio, 1.0 / 3.0);
        assert_eq!(split.children[0].id(), "pane-left");
        assert_eq!(split.children[1].id(), "split-right");
        assert_eq!(split_of(&split.children[1]).ratio, 0.5);
    }

    // describe: workspace serialization

    fn tab(id: &str, pane_id: &str, title: &str, profile: SessionProfile) -> PersistableTab {
        PersistableTab {
            id: id.into(),
            pane_id: pane_id.into(),
            title: title.into(),
            auto_title: None,
            content: PersistableContent::Session {
                profile: Box::new(profile),
                tool: None,
            },
            color: None,
            pinned: false,
        }
    }

    fn view_tab(id: &str, pane_id: &str, title: &str, kind: ViewKind) -> PersistableTab {
        PersistableTab {
            id: id.into(),
            pane_id: pane_id.into(),
            title: title.into(),
            auto_title: None,
            content: PersistableContent::View(kind),
            color: None,
            pinned: false,
        }
    }

    fn profile_of(tab: &RestoredTab) -> Option<SessionProfile> {
        match &tab.content {
            PersistableContent::Session { profile, .. } => Some((**profile).clone()),
            PersistableContent::View(_) => None,
        }
    }

    fn local_in(cwd: &str) -> SessionProfile {
        SessionProfile::Local(crate::model::LocalProfile {
            cwd: Some(cwd.into()),
            ..Default::default()
        })
    }

    fn pane_tabs(node: &WorkspaceNode) -> (&[WorkspaceTabLayout], Option<&str>) {
        match node {
            WorkspaceNode::Pane {
                tabs,
                active_tab_id,
                ..
            } => (tabs, active_tab_id.as_deref()),
            WorkspaceNode::Split { .. } => panic!("expected a pane"),
        }
    }

    #[test]
    fn round_trips_pinned_tabs_in_their_strip_order() {
        let mut pinned = tab(
            "pinned-tab",
            "pane",
            "Pinned",
            crate::model::ssh_profile("pinned"),
        );
        pinned.pinned = true;
        let layout = serialize_workspace(
            &pane("pane", Some("regular-tab")),
            &[
                pinned,
                tab(
                    "regular-tab",
                    "pane",
                    "Regular",
                    crate::model::ssh_profile("regular"),
                ),
            ],
            "pane",
            None,
        );
        let (tabs, _) = pane_tabs(layout.root.as_ref().unwrap());
        assert!(
            matches!(&tabs[0], WorkspaceTabLayout::Terminal { id, pinned: Some(true), .. } if id == "pinned-tab")
        );
        assert!(
            matches!(&tabs[1], WorkspaceTabLayout::Terminal { id, pinned: None, .. } if id == "regular-tab")
        );

        let restored = restore_workspace(&layout, RestoreWorkspaceOptions::default()).unwrap();
        let pins: Vec<_> = restored
            .tabs
            .iter()
            .map(|tab| (tab.id.as_str(), tab.pinned))
            .collect();
        assert_eq!(pins, vec![("pinned-tab", true), ("regular-tab", false)]);
    }

    #[test]
    fn does_not_persist_a_blank_chooser_as_the_active_terminal() {
        let layout = serialize_workspace(
            &pane("pane", Some("blank-tab")),
            &[tab(
                "session-tab",
                "pane",
                "Production",
                crate::model::ssh_profile("production"),
            )],
            "pane",
            None,
        );
        let (tabs, active) = pane_tabs(layout.root.as_ref().unwrap());
        assert_eq!(active, Some("session-tab"));
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0].id(), "session-tab");
    }

    fn mixed_layout() -> WorkspaceLayout {
        serialize_workspace(
            &root(),
            &[
                tab(
                    "tab-a",
                    "pane-left",
                    "Production",
                    crate::model::ssh_profile("production"),
                ),
                tab("tab-b", "pane-bottom", "Local", local_in("/srv/app")),
            ],
            "pane-bottom",
            None,
        )
    }

    #[test]
    fn automatically_reconnects_local_tabs_while_remote_tabs_wait() {
        let layout = mixed_layout();
        let WorkspaceNode::Split { children, .. } = layout.root.as_ref().unwrap() else {
            panic!("expected a split");
        };
        let (left_tabs, _) = pane_tabs(&children[0]);
        assert!(matches!(
            &left_tabs[0],
            WorkspaceTabLayout::Terminal { profile, offer_reconnect: true, .. } if **profile == crate::model::ssh_profile("production")
        ));
        let WorkspaceNode::Split {
            children: right, ..
        } = &children[1]
        else {
            panic!("expected a split");
        };
        assert!(pane_tabs(&right[0]).0.is_empty());
        assert!(matches!(
            &pane_tabs(&right[1]).0[0],
            WorkspaceTabLayout::Terminal { cwd_hint: Some(cwd), offer_reconnect: true, .. } if cwd == "/srv/app"
        ));

        let restored = restore_workspace(&layout, RestoreWorkspaceOptions::default()).unwrap();
        assert_eq!(restored.active_pane_id, "pane-bottom");
        assert_eq!(restored.active_id.as_deref(), Some("tab-b"));
        let tabs: Vec<_> = restored
            .tabs
            .iter()
            .map(|tab| (tab.id.as_str(), tab.pane_id.as_str(), tab.connect_on_mount))
            .collect();
        assert_eq!(
            tabs,
            vec![
                ("tab-a", "pane-left", false),
                ("tab-b", "pane-bottom", true)
            ]
        );
    }

    #[test]
    fn dials_remote_tabs_too_when_the_restore_opts_in() {
        let restored = restore_workspace(
            &mixed_layout(),
            RestoreWorkspaceOptions {
                connect_remote: true,
            },
        )
        .unwrap();
        let tabs: Vec<_> = restored
            .tabs
            .iter()
            .map(|tab| (tab.id.as_str(), tab.connect_on_mount))
            .collect();
        assert_eq!(tabs, vec![("tab-a", true), ("tab-b", true)]);
    }

    /// The profile model has no `term` field: the override a workspace written before TERM
    /// became fixed still carries is gone once its layout is read, which is the restore
    /// boundary here.
    #[test]
    fn strips_retired_term_overrides_from_restored_profiles() {
        let layout = serialize_workspace(
            &pane("pane", Some("ssh-tab")),
            &[
                tab(
                    "ssh-tab",
                    "pane",
                    "Router",
                    crate::model::ssh_profile("router"),
                ),
                tab(
                    "screen-tab",
                    "pane",
                    "Screen host",
                    crate::model::ssh_profile("screen-host"),
                ),
            ],
            "pane",
            None,
        );
        // The overrides, as the Electron app stored them.
        let mut stored = serde_json::to_value(&layout).unwrap();
        stored["root"]["tabs"][0]["profile"]["term"] = "xterm-kitty".into();
        stored["root"]["tabs"][1]["profile"]["term"] = "screen-256color".into();
        let layout: WorkspaceLayout = serde_json::from_value(stored.clone()).unwrap();

        let restored = restore_workspace(&layout, RestoreWorkspaceOptions::default()).unwrap();
        let profiles: Vec<_> = restored
            .tabs
            .iter()
            .map(|tab| serde_json::to_value(profile_of(tab)).unwrap())
            .collect();
        assert_eq!(
            profiles,
            vec![
                serde_json::json!({ "kind": "ssh", "target": "router" }),
                serde_json::json!({ "kind": "ssh", "target": "screen-host" }),
            ]
        );
        assert!(stored["root"]["tabs"][0]["profile"].get("term").is_some());
    }

    #[test]
    fn keeps_the_host_monitor_in_its_place_in_the_strip_pinned_or_coloured_as_it_was() {
        let mut monitor = view_tab("monitor-tab", "pane", "Host monitor", ViewKind::Monitor);
        monitor.pinned = true;
        monitor.color = Some("#42a5f5".into());
        let layout = serialize_workspace(
            &pane("pane", Some("monitor-tab")),
            &[
                monitor,
                tab(
                    "ssh-tab",
                    "pane",
                    "Router",
                    crate::model::ssh_profile("router"),
                ),
            ],
            "pane",
            None,
        );
        let (tabs, active) = pane_tabs(layout.root.as_ref().unwrap());
        assert_eq!(active, Some("monitor-tab"));
        assert_eq!(
            tabs[0],
            WorkspaceTabLayout::View {
                id: "monitor-tab".into(),
                kind: ViewKind::Monitor,
                title: "Host monitor".into(),
                auto_title: None,
                color: Some("#42a5f5".into()),
                pinned: Some(true),
            }
        );
        assert!(matches!(&tabs[1], WorkspaceTabLayout::Terminal { id, .. } if id == "ssh-tab"));

        let restored = restore_workspace(&layout, RestoreWorkspaceOptions::default()).unwrap();
        assert_eq!(restored.active_id.as_deref(), Some("monitor-tab"));
        let monitor = &restored.tabs[0];
        assert_eq!(
            (
                monitor.id.as_str(),
                monitor.pane_id.as_str(),
                &monitor.content,
                monitor.title.as_str(),
                monitor.pinned,
                monitor.color.as_deref(),
            ),
            (
                "monitor-tab",
                "pane",
                &PersistableContent::View(ViewKind::Monitor),
                "Host monitor",
                true,
                Some("#42a5f5"),
            )
        );
        let ssh = &restored.tabs[1];
        assert_eq!(ssh.id, "ssh-tab");
        assert_eq!(profile_of(ssh), Some(crate::model::ssh_profile("router")));
        assert!(!ssh.connect_on_mount);
    }

    #[test]
    fn saves_the_hosts_tab_and_brings_it_back_as_the_hosts_tab() {
        let mut hosts = view_tab("hosts-tab", "pane", "Hosts", ViewKind::Hosts);
        hosts.pinned = true;
        let layout = serialize_workspace(
            &pane("pane", Some("ssh-tab")),
            &[
                hosts,
                tab(
                    "ssh-tab",
                    "pane",
                    "Router",
                    crate::model::ssh_profile("router"),
                ),
            ],
            "pane",
            None,
        );
        let (tabs, _) = pane_tabs(layout.root.as_ref().unwrap());
        assert!(matches!(
            &tabs[0],
            WorkspaceTabLayout::View { id, kind: ViewKind::Hosts, title, pinned: Some(true), .. }
                if id == "hosts-tab" && title == "Hosts"
        ));
        assert!(matches!(&tabs[1], WorkspaceTabLayout::Terminal { id, .. } if id == "ssh-tab"));

        let restored = restore_workspace(&layout, RestoreWorkspaceOptions::default()).unwrap();
        let hosts = &restored.tabs[0];
        assert_eq!(
            (
                hosts.id.as_str(),
                hosts.pane_id.as_str(),
                &hosts.content,
                hosts.title.as_str(),
                hosts.pinned
            ),
            (
                "hosts-tab",
                "pane",
                &PersistableContent::View(ViewKind::Hosts),
                "Hosts",
                true
            )
        );
        assert_eq!(
            profile_of(&restored.tabs[1]),
            Some(crate::model::ssh_profile("router"))
        );
    }

    #[test]
    fn gives_a_hosts_tab_from_an_older_workspace_the_name_it_has_now_unless_it_was_renamed() {
        let saved = |title: &str, auto_title: Option<&str>| {
            let mut hosts = view_tab("hosts-tab", "pane", title, ViewKind::Hosts);
            hosts.auto_title = auto_title.map(str::to_owned);
            serialize_workspace(&pane("pane", Some("hosts-tab")), &[hosts], "pane", None)
        };

        let restored =
            restore_workspace(&saved("Sessions", None), RestoreWorkspaceOptions::default())
                .unwrap();
        assert_eq!(restored.tabs[0].title, "Hosts");
        assert_eq!(restored.tabs[0].auto_title, None);

        // Emptying the name of a renamed one gives it the present name, too.
        let restored = restore_workspace(
            &saved("My lab", Some("Sessions")),
            RestoreWorkspaceOptions::default(),
        )
        .unwrap();
        assert_eq!(restored.tabs[0].title, "My lab");
        assert_eq!(restored.tabs[0].auto_title.as_deref(), Some("Hosts"));
    }

    #[test]
    fn keeps_a_window_tiling_and_writes_nothing_more_for_one_that_is_not() {
        let pane = pane("pane", None);
        let restore = |layout: &WorkspaceLayout| {
            restore_workspace(layout, RestoreWorkspaceOptions::default())
                .unwrap()
                .tiling
        };

        assert_eq!(
            restore(&serialize_workspace(
                &pane,
                &[],
                "pane",
                Some(Tiling::Columns)
            )),
            Some(Tiling::Columns)
        );
        assert_eq!(
            serde_json::to_string(&serialize_workspace(&pane, &[], "pane", None)).unwrap(),
            r#"{"version":1,"root":{"id":"pane","type":"pane","tabs":[]},"activePaneId":"pane"}"#
        );
        assert_eq!(
            restore(&serialize_workspace(&pane, &[], "pane", None)),
            None
        );
    }

    /// A layout as the Electron app stores it at v0.18.0 (the server's schema order): two tab
    /// views, a split with a file browser, a pinned host monitor, and the envelope that joins
    /// the layouts of the one tab strip. It is read and written back unchanged.
    #[test]
    fn reads_and_writes_the_layout_the_electron_app_stores() {
        let json = concat!(
            r##"{"version":1,"root":{"id":"tab-layouts-0-3","type":"split","direction":"horizontal","ratio":0.5,"children":["##,
            r##"{"id":"layout-mgk1-4","type":"split","direction":"horizontal","ratio":0.56,"children":["##,
            r##"{"id":"pane-a","type":"pane","tabs":[{"id":"tab-a","kind":"terminal","title":"web-01","autoTitle":"web-01","profile":{"kind":"ssh","target":"web-01"},"color":"#42a5f5","pinned":true,"offerReconnect":true}],"activeTabId":"tab-a"},"##,
            r##"{"id":"pane-b","type":"pane","tabs":[{"id":"tab-b","kind":"terminal","tool":"files","title":"web-01","profile":{"kind":"ssh","target":"web-01"},"offerReconnect":true}],"activeTabId":"tab-b"}]},"##,
            r##"{"id":"tab-layouts-1-3","type":"split","direction":"horizontal","ratio":0.5,"children":["##,
            r##"{"id":"pane-c","type":"pane","tabs":[{"id":"tab-c","kind":"monitor","title":"Host monitor","pinned":true}],"activeTabId":"tab-c"},"##,
            r##"{"id":"pane-d","type":"pane","tabs":[{"id":"tab-d","kind":"terminal","title":"Local","profile":{"kind":"local","cwd":"/srv"},"cwdHint":"/srv","offerReconnect":true},{"id":"tab-e","kind":"hosts","title":"Hosts"}],"activeTabId":"tab-d"}]}]},"##,
            r##""groupFocus":[{"tabId":"tab-a","tabsOnly":false,"visible":true,"order":0},{"tabId":"tab-b","tabsOnly":false,"visible":true,"order":1},{"tabId":"tab-c","tabsOnly":false,"visible":false,"order":2},{"tabId":"tab-d","tabsOnly":false,"visible":true,"order":3}],"##,
            r##""activePaneId":"pane-a","tiling":"rows","tabViews":[{"tabIds":["tab-a","tab-b"],"share":0.6,"front":"tab-a"},{"tabIds":["tab-c","tab-d"],"share":0.4}]}"##,
        );
        let layout: WorkspaceLayout = serde_json::from_str(json).unwrap();
        assert_eq!(layout.tiling, Some(Tiling::Rows));
        assert_eq!(layout.group_focus.as_ref().map(Vec::len), Some(4));
        assert_eq!(
            layout.tab_views.as_ref().unwrap()[1],
            SavedTabView {
                tab_ids: vec!["tab-c".into(), "tab-d".into()],
                share: 0.4,
                front: None,
            }
        );
        assert_eq!(serde_json::to_string(&layout).unwrap(), json);

        // An empty window, and a version this build does not know.
        let empty: WorkspaceLayout = serde_json::from_str(r#"{"version":1,"root":null}"#).unwrap();
        assert_eq!(empty, WorkspaceLayout::default());
        assert_eq!(
            serde_json::to_string(&empty).unwrap(),
            r#"{"version":1,"root":null}"#
        );
        assert!(serde_json::from_str::<WorkspaceLayout>(r#"{"version":2,"root":null}"#).is_err());
        // A whole share is written as JavaScript writes it.
        let whole = SavedTabView {
            tab_ids: vec!["tab-a".into()],
            share: 1.0,
            front: None,
        };
        assert_eq!(
            serde_json::to_string(&whole).unwrap(),
            r#"{"tabIds":["tab-a"],"share":1}"#
        );
    }

    // describe: where a dropped tab lands

    #[test]
    fn takes_the_side_the_pointer_is_nearest_to_in_the_proportions_of_the_box() {
        let wide = rect(0.5, 0.0, 0.5, 0.25);
        assert_eq!(nearest_edge(wide, 0.52, 0.12), PaneDirection::Left);
        assert_eq!(nearest_edge(wide, 0.98, 0.12), PaneDirection::Right);
        // Near the top in pixels would also be near the left of a wide box; shares decide.
        assert_eq!(nearest_edge(wide, 0.75, 0.02), PaneDirection::Up);
        assert_eq!(nearest_edge(wide, 0.75, 0.24), PaneDirection::Down);
        assert_eq!(
            nearest_edge(rect(0.0, 0.0, 0.0, 0.0), 0.3, 0.3),
            PaneDirection::Right
        );
    }

    #[test]
    fn gives_the_new_pane_the_half_on_that_side() {
        let wide = rect(0.5, 0.0, 0.5, 0.25);
        assert_eq!(
            half_rect(wide, PaneDirection::Left),
            rect(0.5, 0.0, 0.25, 0.25)
        );
        assert_eq!(
            half_rect(wide, PaneDirection::Right),
            rect(0.75, 0.0, 0.25, 0.25)
        );
        assert_eq!(
            half_rect(wide, PaneDirection::Up),
            rect(0.5, 0.0, 0.5, 0.125)
        );
        assert_eq!(
            half_rect(wide, PaneDirection::Down),
            rect(0.5, 0.125, 0.5, 0.125)
        );
    }
}
