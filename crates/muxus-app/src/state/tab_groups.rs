//! The one shared strip: every tab with a pane of its own, and the layouts they are tiled in
//! (port of `client/src/state/tab-groups.ts`).

use std::collections::{HashMap, HashSet};

use indexmap::IndexMap;

use super::tab_state::{Edge, IdGen, Patch, TerminalTab};
use super::workspace_layout::{
    GroupFocus, PaneDirection, PaneLeaf, PaneNode, SplitDirection, edge_share, find_pane,
    first_pane, panes_in_order, places_pane_first, split_axis, update_pane,
};
use crate::model::SessionProfile;
use muxus_core::environments::{EnvironmentTarget, SessionServer, is_kept_target};

/// One tab of the shared strip and the pane that shows it. The list holds every
/// open tab in the strip's order, and the stage holds the slots of the tabs on
/// screen. `key` and `focused` are both the tab's id; they differ only while a
/// tab takes over the pane of the one it replaces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabGroup {
    /// The id of the tab's slot on the stage.
    pub key: String,
    pub root: PaneLeaf,
    /// The tab the pane shows.
    pub focused: String,
}

/// The ready-made layouts of the panes on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GroupLayout {
    Columns,
    Rows,
    Grid,
    Left,
    Right,
}

/// A saved profile is its own destination even if its display name or address changes.
pub fn target_key(profile: &SessionProfile) -> String {
    use serde_json::json;
    if let SessionProfile::Local(_) = profile {
        return "local".into();
    }
    if let Some(profile_id) = profile.profile_id().filter(|id| !id.is_empty()) {
        return format!("profile:{profile_id}");
    }
    // `JSON.stringify([profile.kind, profile.host, profile.port])`.
    let address = |host: &str, port: u16| json!([profile.kind().as_str(), host, port]).to_string();
    match profile {
        // Answered above: every local shell is this computer.
        SessionProfile::Local(_) => "local".into(),
        SessionProfile::Ssh(ssh) => json!([
            "ssh",
            ssh.target,
            ssh.user,
            ssh.port,
            ssh.use_config != Some(false),
            ssh.proxy_jump,
        ])
        .to_string(),
        SessionProfile::Serial(serial) => format!("serial:{}", serial.path),
        SessionProfile::Web(web) => format!("web:{}", web.url),
        SessionProfile::Telnet(telnet) => address(&telnet.host, telnet.port),
        SessionProfile::Rdp(rdp) => address(&rdp.host, rdp.port),
        SessionProfile::Vnc(vnc) => address(&vnc.host, vnc.port),
        SessionProfile::Gnmi(gnmi) => address(&gnmi.host, gnmi.port),
        SessionProfile::Netconf(netconf) => address(&netconf.host, netconf.port),
    }
}

/// The terminal a Rex server or tmux keeps, which a profile attaches to: the `rex` or `tmux`
/// environment target (`KeptTarget`), with the server that keeps it beside the fields of its
/// [`muxus_core::environments::KeptTerminal`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeptSession {
    /// The server that keeps the terminal (`kind` of the target).
    pub kind: SessionServer,
    pub session: Option<String>,
    pub block: Option<String>,
    pub name: Option<String>,
    pub start_new: bool,
}

/// The environment of a local or SSH profile when it is a terminal kept by a Rex server or by
/// tmux (`isKeptTarget`).
pub(super) fn kept_target(profile: &SessionProfile) -> Option<&EnvironmentTarget> {
    let environment = match profile {
        SessionProfile::Local(local) => local.environment.as_ref(),
        SessionProfile::Ssh(ssh) => ssh.environment.as_ref(),
        _ => None,
    };
    environment.filter(|target| is_kept_target(Some(target)))
}

/// The Rex or tmux session a profile attaches to, if it does (`keptSession`).
pub fn kept_session(profile: Option<&SessionProfile>) -> Option<KeptSession> {
    let target = kept_target(profile?)?;
    let kept = target.kept_terminal()?;
    Some(KeptSession {
        kind: target.session_server()?,
        session: kept.session.clone(),
        block: kept.block.clone(),
        name: kept.name.clone(),
        start_new: kept.start_new == Some(true),
    })
}

pub fn group_key(tab: &TerminalTab) -> String {
    // A pane that still asks what to show belongs to the group it was added to.
    if let Some(new_pane) = &tab.new_pane {
        return new_pane.group.clone();
    }
    let Some(profile) = &tab.profile else {
        return format!("view:{}", tab.id);
    };
    let host = target_key(profile);
    let Some(kept) = kept_session(Some(profile)) else {
        return host;
    };
    // A new session only learns its permanent id when the server attaches it.
    let session = kept.session.unwrap_or_else(|| {
        if kept.start_new {
            tab.id.clone()
        } else {
            kept.name.unwrap_or_else(|| tab.id.clone())
        }
    });
    serde_json::json!([host, kept.kind.as_str(), session]).to_string()
}

/// The entry of the tab a pane shows.
pub fn group_of<'a>(groups: &'a [TabGroup], pane_id: &str) -> Option<&'a TabGroup> {
    groups.iter().find(|group| group.root.id == pane_id)
}

/// The tabs of the same host, or of the same Rex or tmux session, as `tab`.
pub fn group_mates<'a>(tab: &TerminalTab, tabs: &'a [TerminalTab]) -> Vec<&'a TerminalTab> {
    let key = group_key(tab);
    tabs.iter()
        .filter(|other| group_key(other) == key)
        .collect()
}

/// The strip order is independent of the split tree, including for hidden tabs.
fn strip_order<'a>(groups: &[TabGroup], tabs: &'a [TerminalTab]) -> Vec<&'a TerminalTab> {
    let by_id: HashMap<&str, &TerminalTab> =
        tabs.iter().map(|tab| (tab.id.as_str(), tab)).collect();
    groups
        .iter()
        .filter_map(|group| by_id.get(group.focused.as_str()).copied())
        .collect()
}

fn pinned_first(list: &mut [&TerminalTab]) {
    list.sort_by_key(|tab| !tab.pinned);
}

/// Project the free strip order into groups without changing the order we return to when
/// headers are hidden.
fn host_buckets<'a>(
    groups: &[TabGroup],
    tabs: &'a [TerminalTab],
) -> IndexMap<String, Vec<&'a TerminalTab>> {
    let mut buckets: IndexMap<String, Vec<&TerminalTab>> = IndexMap::new();
    for tab in strip_order(groups, tabs) {
        buckets.entry(group_key(tab)).or_default().push(tab);
    }
    for list in buckets.values_mut() {
        pinned_first(list);
    }
    buckets
}

/// Every tab of the shared strip, in the order the strip shows them.
pub fn tabs_in_strip<'a>(
    groups: &[TabGroup],
    tabs: &'a [TerminalTab],
    headers: bool,
) -> Vec<&'a TerminalTab> {
    if headers {
        return host_buckets(groups, tabs).into_values().flatten().collect();
    }
    let mut ordered = strip_order(groups, tabs);
    pinned_first(&mut ordered);
    ordered
}

/// `from` taken out of the list and put before or after `to`, as `Array.prototype.splice`
/// places it.
fn move_item<T: PartialEq + Clone>(items: &[T], from: &T, to: &T, edge: Edge) -> Vec<T> {
    let mut rest: Vec<T> = items.iter().filter(|item| *item != from).cloned().collect();
    let after = usize::from(edge == Edge::After);
    let at = match rest.iter().position(|item| item == to) {
        Some(index) => index + after,
        // An index of -1 counts from the end.
        None if after == 0 => rest.len().saturating_sub(1),
        None => 0,
    };
    rest.insert(at.min(rest.len()), from.clone());
    rest
}

/// Move a tab freely in the flat strip. Under headers a move across hosts moves the whole
/// group. The same groups where nothing moves.
pub fn reorder_strip(
    groups: &[TabGroup],
    tabs: &[TerminalTab],
    headers: bool,
    tab: &TerminalTab,
    target: &TerminalTab,
    edge: Edge,
) -> Vec<TabGroup> {
    let key = group_key(tab);
    let across = headers && key != group_key(target);
    if !across && tab.pinned != target.pinned {
        return groups.to_vec();
    }
    let by_id: HashMap<&str, &TabGroup> = groups
        .iter()
        .map(|group| (group.key.as_str(), group))
        .collect();
    let ordered: Vec<&str> = if !headers {
        let strip: Vec<&str> = tabs_in_strip(groups, tabs, false)
            .into_iter()
            .map(|item| item.id.as_str())
            .collect();
        move_item(&strip, &tab.id.as_str(), &target.id.as_str(), edge)
    } else {
        let buckets = host_buckets(groups, tabs);
        let Some(members) = buckets.get(&key) else {
            return groups.to_vec();
        };
        let members: Vec<&str> = members.iter().map(|item| item.id.as_str()).collect();
        let flat = strip_order(groups, tabs);
        if across {
            // Only collect the group being moved. Other groups may have interleaved
            // tabs in the flat strip, and even a no-op drop should leave them alone.
            let keys: Vec<String> = buckets.keys().cloned().collect();
            let moved = move_item(&keys, &key, &group_key(target), edge);
            let index = moved.iter().position(|item| *item == key).unwrap_or(0);
            if keys.get(index) == Some(&key) {
                return groups.to_vec();
            }
            let next = moved.get(index + 1);
            let mut ordered: Vec<&str> = flat
                .iter()
                .filter(|item| group_key(item) != key)
                .map(|item| item.id.as_str())
                .collect();
            let at = match next {
                Some(next) => flat
                    .iter()
                    .filter(|item| group_key(item) != key)
                    .position(|item| group_key(item) == *next)
                    // `splice(-1, 0, ...)` puts them before the last.
                    .unwrap_or(ordered.len().saturating_sub(1)),
                None => ordered.len(),
            };
            ordered.splice(at..at, members);
            ordered
        } else {
            // Reassign only this group's slots, preserving intervening tabs in the flat view.
            let sorted = move_item(&members, &tab.id.as_str(), &target.id.as_str(), edge);
            let mut next = sorted.into_iter();
            flat.iter()
                .filter_map(|item| {
                    if group_key(item) == key {
                        next.next()
                    } else {
                        Some(item.id.as_str())
                    }
                })
                .collect()
        }
    };
    ordered
        .into_iter()
        .filter_map(|id| by_id.get(id).map(|group| (*group).clone()))
        .collect()
}

/// Whether a group's panes are all that is on screen, share it with others, or are out of
/// sight.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Placement {
    Single,
    Split,
    Background,
}

/// The tabs of one host, or of one Rex or tmux session, as the strip names them together.
#[derive(Clone, Debug, PartialEq)]
pub struct StripGroup<'a> {
    pub key: String,
    pub members: Vec<&'a TerminalTab>,
    /// The tab that stands for the group: the one in focus, else one on screen, else its first.
    pub front: &'a TerminalTab,
    pub placement: Placement,
    pub expanded: bool,
    pub color: Option<String>,
}

pub fn groups_in_strip<'a>(
    groups: &[TabGroup],
    stage: Option<&PaneNode>,
    tabs: &'a [TerminalTab],
    expansion: &HashMap<String, bool>,
    active_id: Option<&str>,
    labels: Option<&IndexMap<String, TabLabel>>,
) -> Vec<StripGroup<'a>> {
    let shown: HashSet<&str> = stage
        .map(|stage| {
            panes_in_order(stage)
                .into_iter()
                .map(|pane| pane.id.as_str())
                .collect()
        })
        .unwrap_or_default();
    host_buckets(groups, tabs)
        .into_iter()
        .filter_map(|(key, members)| {
            let on_screen: Vec<&TerminalTab> = members
                .iter()
                .copied()
                .filter(|tab| shown.contains(tab.id.as_str()))
                .collect();
            let tiled = members.iter().copied().find(|tab| {
                labels.is_some_and(|labels| {
                    labels
                        .get(&tab.id)
                        .is_some_and(|label| label.tile.is_some())
                })
            });
            let front = members
                .iter()
                .copied()
                .find(|tab| Some(tab.id.as_str()) == active_id)
                .or(on_screen.first().copied())
                .or(tiled)
                .or(members.first().copied())?;
            let placement = if on_screen.is_empty() {
                Placement::Background
            } else if on_screen.len() == shown.len() {
                Placement::Single
            } else {
                Placement::Split
            };
            let expanded = if members.len() == 1 {
                !on_screen.is_empty()
            } else {
                expansion
                    .get(&key)
                    .copied()
                    .unwrap_or(!on_screen.is_empty() || tiled.is_some())
            };
            let color = members
                .iter()
                .find_map(|tab| tab.color.clone().filter(|color| !color.is_empty()));
            Some(StripGroup {
                key,
                members,
                front,
                placement,
                expanded,
                color,
            })
        })
        .collect()
}

/// On a placement, gather the split in reading order at its destination.
/// Ordinary tab reordering, resizing and switching views never run this.
pub fn gather_tabs(groups: &[TabGroup], layout: &PaneNode, moving: Option<&str>) -> Vec<TabGroup> {
    let members: Vec<&str> = panes_in_order(layout)
        .into_iter()
        .map(|pane| pane.id.as_str())
        .collect();
    let by_id: HashMap<&str, &TabGroup> = groups
        .iter()
        .map(|group| (group.key.as_str(), group))
        .collect();
    let ids: HashSet<&str> = members.iter().copied().collect();
    let mut result = Vec::with_capacity(groups.len());
    let mut placed = false;
    for group in groups {
        if !ids.contains(group.key.as_str()) {
            result.push(group.clone());
        } else if !placed && Some(group.key.as_str()) != moving {
            result.extend(
                members
                    .iter()
                    .filter_map(|id| by_id.get(id).map(|group| (*group).clone())),
            );
            placed = true;
        }
    }
    result
}

/// Each tab belongs to at most one split, independently of its connection.
pub fn layout_of<'a>(layouts: &'a [PaneNode], id: &str) -> Option<&'a PaneNode> {
    layouts.iter().find(|root| find_pane(root, id).is_some())
}

/// Replace the edited layout and take moved tabs out of any other layout.
/// The last remaining tab in a split becomes a standalone tab automatically.
pub fn edit_layouts(
    layouts: &[PaneNode],
    next: &PaneNode,
    previous: Option<&PaneNode>,
    ids: &IdGen,
) -> Vec<PaneNode> {
    let members: HashSet<String> = panes_in_order(next)
        .into_iter()
        .map(|pane| pane.id.clone())
        .collect();
    let mut result = Vec::new();
    let mut placed = false;
    for root in layouts {
        if Some(root) == previous {
            if !next.is_pane() {
                result.push(next.clone());
                placed = true;
            }
            continue;
        }
        let others: HashSet<String> = panes_in_order(root)
            .into_iter()
            .map(|pane| pane.id.clone())
            .filter(|id| !members.contains(id))
            .collect();
        if let Some(remaining) = keep_panes(root, &others, ids)
            && !remaining.is_pane()
        {
            result.push(remaining);
        }
    }
    if !next.is_pane() && !placed {
        result.push(next.clone());
    }
    result
}

/// The layout a tab is tiled in, as its label draws it.
#[derive(Clone, Debug, PartialEq)]
pub struct Tile {
    pub root: PaneNode,
    /// The place of the layout among the window's layouts, which gives it its colour.
    pub index: usize,
    pub members: Vec<String>,
    pub visible: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TabLabel {
    /// The keyboard shortcut follows strip order.
    pub number: usize,
    pub tile: Option<Tile>,
    pub joined_left: bool,
    pub joined_right: bool,
}

/// One diagram per layout, with the corresponding pane highlighted on each tab.
pub fn tab_labels(
    ordered: &[&TerminalTab],
    layouts: &[PaneNode],
    stage: Option<&PaneNode>,
) -> IndexMap<String, TabLabel> {
    let mut tiles: HashMap<&str, usize> = HashMap::new();
    let built: Vec<Tile> = layouts
        .iter()
        .enumerate()
        .map(|(index, root)| Tile {
            root: root.clone(),
            index,
            members: panes_in_order(root)
                .into_iter()
                .map(|pane| pane.id.clone())
                .collect(),
            visible: Some(root) == stage,
        })
        .collect();
    for (index, root) in layouts.iter().enumerate() {
        for pane in panes_in_order(root) {
            tiles.insert(pane.id.as_str(), index);
        }
    }
    let mut labels = IndexMap::new();
    for (index, tab) in ordered.iter().enumerate() {
        let tile = tiles.get(tab.id.as_str()).copied();
        let joined = |other: Option<&&TerminalTab>| {
            tile.is_some()
                && other.is_some_and(|other| tiles.get(other.id.as_str()).copied() == tile)
        };
        labels.insert(
            tab.id.clone(),
            TabLabel {
                number: index + 1,
                tile: tile.map(|at| built[at].clone()),
                joined_left: joined(index.checked_sub(1).and_then(|at| ordered.get(at))),
                joined_right: joined(ordered.get(index + 1)),
            },
        );
    }
    labels
}

fn pair(a: PaneNode, b: PaneNode, direction: SplitDirection, ratio: f64, ids: &IdGen) -> PaneNode {
    PaneNode::split(ids.next("layout"), direction, ratio, a, b)
}

/// The same panes in one of the ready-made layouts. `active` takes the main place where there
/// is one.
pub fn arrange_panes(root: &PaneNode, active: &str, mode: GroupLayout, ids: &IdGen) -> PaneNode {
    let leaves: Vec<PaneNode> = panes_in_order(root)
        .into_iter()
        .map(|leaf| PaneNode::Pane(leaf.clone()))
        .collect();
    if leaves.len() < 2 {
        return root.clone();
    }
    fn build(nodes: &[PaneNode], axis: SplitDirection, mode: GroupLayout, ids: &IdGen) -> PaneNode {
        if nodes.len() == 1 {
            return nodes[0].clone();
        }
        let mid = nodes.len().div_ceil(2);
        let next = if mode == GroupLayout::Grid {
            flipped(axis)
        } else {
            axis
        };
        let first = build(&nodes[..mid], next, mode, ids);
        let second = build(&nodes[mid..], next, mode, ids);
        pair(first, second, axis, mid as f64 / nodes.len() as f64, ids)
    }
    match mode {
        GroupLayout::Left | GroupLayout::Right => {
            let main = find_pane(root, active).unwrap_or_else(|| first_pane(root));
            let others: Vec<PaneNode> = leaves
                .iter()
                .filter(|leaf| leaf.id() != main.id)
                .cloned()
                .collect();
            let stack = build(&others, SplitDirection::Vertical, mode, ids);
            let main = PaneNode::Pane(main.clone());
            if mode == GroupLayout::Left {
                pair(main, stack, SplitDirection::Horizontal, 0.56, ids)
            } else {
                pair(stack, main, SplitDirection::Horizontal, 0.44, ids)
            }
        }
        GroupLayout::Rows => build(&leaves, SplitDirection::Vertical, mode, ids),
        GroupLayout::Columns | GroupLayout::Grid => {
            build(&leaves, SplitDirection::Horizontal, mode, ids)
        }
    }
}

pub(super) fn flipped(axis: SplitDirection) -> SplitDirection {
    match axis {
        SplitDirection::Horizontal => SplitDirection::Vertical,
        SplitDirection::Vertical => SplitDirection::Horizontal,
    }
}

pub fn preview_split(
    root: &PaneNode,
    pane_id: &str,
    direction: PaneDirection,
    leaf: PaneNode,
    ids: &IdGen,
) -> PaneNode {
    update_pane(root, pane_id, |source| {
        let source = PaneNode::Pane(source.clone());
        if places_pane_first(direction) {
            pair(leaf, source, split_axis(direction), 0.5, ids)
        } else {
            pair(source, leaf, split_axis(direction), 0.5, ids)
        }
    })
}

/// A pane along a whole side of what is on screen. It takes the room of one more column or
/// row.
pub fn edge_split(
    root: &PaneNode,
    direction: PaneDirection,
    leaf: PaneNode,
    ids: &IdGen,
) -> PaneNode {
    let share = edge_share(root, direction);
    if places_pane_first(direction) {
        pair(leaf, root.clone(), split_axis(direction), share, ids)
    } else {
        pair(root.clone(), leaf, split_axis(direction), 1.0 - share, ids)
    }
}

/// The panes of these tabs, with the split geometry they have. Branches left empty are
/// dropped.
pub fn keep_panes(root: &PaneNode, kept: &HashSet<String>, ids: &IdGen) -> Option<PaneNode> {
    keep_panes_renaming(root, kept, &mut HashSet::new(), ids)
}

/// The same, where `used` renames a split whose id is taken.
pub fn keep_panes_renaming(
    root: &PaneNode,
    kept: &HashSet<String>,
    used: &mut HashSet<String>,
    ids: &IdGen,
) -> Option<PaneNode> {
    match root {
        PaneNode::Pane(pane) => pane
            .active_tab_id
            .as_ref()
            .is_some_and(|id| kept.contains(id))
            .then(|| root.clone()),
        PaneNode::Split(split) => {
            let first = keep_panes_renaming(&split.children[0], kept, used, ids);
            let second = keep_panes_renaming(&split.children[1], kept, used, ids);
            let (Some(first), Some(second)) = (&first, &second) else {
                return first.or(second);
            };
            let id = if used.contains(&split.id) {
                ids.next("layout")
            } else {
                split.id.clone()
            };
            used.insert(id.clone());
            Some(PaneNode::split(
                id,
                split.direction,
                split.ratio,
                first.clone(),
                second.clone(),
            ))
        }
    }
}

/// A pane asked to be put on a side of the pane of a tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SplitRequest {
    pub source: String,
    pub direction: PaneDirection,
}

#[derive(Clone, Debug, Default)]
pub struct GroupOptions<'a> {
    pub previous: Option<&'a [TabGroup]>,
    pub layouts: Option<&'a [PaneNode]>,
    pub initial_root: Option<&'a PaneNode>,
    pub focus: Option<&'a [GroupFocus]>,
    pub split: Option<SplitRequest>,
    /// A pane fills the canvas for now. It stays so when a new tab takes that pane.
    pub zoomed: bool,
}

/// A strip worked out from its tabs: what [`group_canvas`] returns.
#[derive(Clone, Debug, PartialEq)]
pub struct StripCanvas {
    pub groups: Vec<TabGroup>,
    pub layouts: Vec<PaneNode>,
    pub stage: Option<PaneNode>,
    pub root: PaneNode,
    pub active_id: Option<String>,
    pub active_pane_id: String,
    pub zoomed_pane_id: Option<String>,
    pub tabs: Vec<TerminalTab>,
}

/// Only an explicit split or placement joins a layout. A new tab opens on its
/// own, leaving the other layouts intact until one of their tabs is selected.
pub fn group_canvas(
    tabs: Vec<TerminalTab>,
    active_id: Option<&str>,
    options: GroupOptions<'_>,
    ids: &IdGen,
) -> StripCanvas {
    let previous = options.previous.unwrap_or(&[]);
    let initial_root = options.initial_root;
    let focus = options.focus;
    let split = options.split.as_ref();
    // A session takes a new key once its server names it. A pane added to it follows.
    let followed: Vec<Option<String>> = {
        let given: HashMap<&str, &TerminalTab> =
            tabs.iter().map(|tab| (tab.id.as_str(), tab)).collect();
        tabs.iter()
            .map(|tab| {
                let new_pane = tab.new_pane.as_ref()?;
                let source = given.get(new_pane.source.as_str())?;
                source.new_pane.is_none().then(|| group_key(source))
            })
            .collect()
    };
    let mut tabs = tabs;
    for (tab, group) in tabs.iter_mut().zip(followed) {
        if let (Some(new_pane), Some(group)) = (tab.new_pane.as_mut(), group)
            && new_pane.group != group
        {
            new_pane.group = group;
        }
    }
    let by_id: HashMap<&str, &TerminalTab> =
        tabs.iter().map(|tab| (tab.id.as_str(), tab)).collect();
    let keys: HashMap<&str, String> = tabs
        .iter()
        .map(|tab| (tab.id.as_str(), group_key(tab)))
        .collect();

    // Panes that exist keep their ids, so that no mounted view is torn down.
    let prior: HashMap<&str, &TabGroup> = previous
        .iter()
        .map(|group| (group.focused.as_str(), group))
        .collect();
    let mut saved: HashMap<&str, &PaneLeaf> = HashMap::new();
    let mut reserved: HashMap<&str, Option<&str>> = HashMap::new();
    for leaf in initial_root.map(panes_in_order).unwrap_or_default() {
        reserved.insert(leaf.id.as_str(), leaf.active_tab_id.as_deref());
        if let Some(active) = leaf.active_tab_id.as_deref().filter(|id| !id.is_empty()) {
            saved.insert(active, leaf);
        }
    }
    let mut used: HashSet<String> = HashSet::new();
    let mut leaves: HashMap<String, PaneLeaf> = HashMap::new();
    for tab in &tabs {
        let leaf = prior
            .get(tab.id.as_str())
            .map(|group| &group.root)
            .or(saved.get(tab.id.as_str()).copied());
        let Some(leaf) = leaf else { continue };
        if used.contains(&leaf.id) {
            continue;
        }
        used.insert(leaf.id.clone());
        leaves.insert(tab.id.clone(), leaf.clone());
    }
    for tab in &tabs {
        if leaves.contains_key(&tab.id) {
            continue;
        }
        let occupied = reserved
            .get(tab.pane_id.as_str())
            .is_some_and(|shown| *shown != Some(tab.id.as_str()));
        let id = if occupied
            || used.contains(&tab.pane_id)
            || (initial_root.is_none() && !previous.is_empty())
        {
            ids.next("layout")
        } else {
            tab.pane_id.clone()
        };
        used.insert(id.clone());
        leaves.insert(
            tab.id.clone(),
            PaneLeaf {
                id,
                active_tab_id: Some(tab.id.clone()),
            },
        );
    }

    // New standalone tabs append without cutting into an existing split.
    let mut order: Vec<&TerminalTab> = previous
        .iter()
        .filter_map(|group| by_id.get(group.focused.as_str()).copied())
        .collect();
    order.extend(
        tabs.iter()
            .filter(|tab| !prior.contains_key(tab.id.as_str())),
    );
    // A workspace saved before every tab had a pane of its own names one tab per
    // host: the host's other tabs take its place in the order, and were in view
    // with it unless it showed them one at a time.
    let saved_host = |tab: &TerminalTab| -> Option<&GroupFocus> {
        let key = keys.get(tab.id.as_str())?;
        focus?
            .iter()
            .find(|item| keys.get(item.tab_id.as_str()) == Some(key))
    };
    if let Some(focus) = focus {
        let at: HashMap<&str, u64> = focus
            .iter()
            .enumerate()
            .map(|(index, item)| (item.tab_id.as_str(), item.order.unwrap_or(index as u64)))
            .collect();
        let unranked = order.len() as u64;
        let rank = |tab: &TerminalTab| -> u64 {
            if let Some(own) = at.get(tab.id.as_str()) {
                return *own;
            }
            saved_host(tab)
                .and_then(|host| at.get(host.tab_id.as_str()).copied())
                .unwrap_or(unranked)
        };
        order.sort_by_key(|tab| rank(tab));
    }
    let groups: Vec<TabGroup> = order
        .iter()
        .filter_map(|tab| {
            Some(TabGroup {
                key: tab.id.clone(),
                root: leaves.get(&tab.id)?.clone(),
                focused: tab.id.clone(),
            })
        })
        .collect();
    let current = groups
        .iter()
        .find(|group| Some(group.focused.as_str()) == active_id)
        .or(groups.first());

    let open_ids: HashSet<String> = tabs.iter().map(|tab| tab.id.clone()).collect();
    let mut layouts: Vec<PaneNode> = Vec::new();
    if let Some(initial_root) = initial_root {
        // Older workspaces stored a single visible layout. A workspace created
        // with independent strips has one visible tab per pane.
        let visible: HashSet<String> = tabs
            .iter()
            .filter(|tab| {
                if !saved.contains_key(tab.id.as_str()) {
                    return false;
                }
                let Some(focus) = focus else { return true };
                if let Some(own) = focus.iter().find(|item| item.tab_id == tab.id) {
                    return own.visible == Some(true);
                }
                saved_host(tab).is_some_and(|host| host.visible == Some(true) && !host.tabs_only)
            })
            .map(|tab| tab.id.clone())
            .collect();
        let envelope = focus.is_some() && is_layout_boundary(initial_root);
        let trees = if envelope {
            workspace_layouts(initial_root)
        } else {
            vec![initial_root]
        };
        for tree in trees {
            let kept = keep_panes_renaming(
                tree,
                if envelope { &open_ids } else { &visible },
                &mut used,
                ids,
            );
            if let Some(kept) = kept
                && !kept.is_pane()
            {
                layouts.push(to_slots(&kept));
            }
        }
    } else {
        // Replacing a chooser preserves the position it has now, including moves
        // made since it was opened. Closing a tab only removes its own leaf.
        let replacements: Vec<&TabGroup> = previous
            .iter()
            .filter(|item| item.key != item.focused)
            .collect();
        for layout in options.layouts.unwrap_or(&[]) {
            let mut tree = layout.clone();
            for item in &replacements {
                tree = update_pane(&tree, &item.key, |_| slot(item));
            }
            if let Some(kept) = keep_panes(&tree, &open_ids, ids)
                && !kept.is_pane()
            {
                layouts.push(kept);
            }
        }
    }
    if let (Some(current), Some(split)) = (current, split)
        && open_ids.contains(&split.source)
        && current.key != split.source
    {
        let old = layout_of(&layouts, &split.source).cloned();
        let origin = old.clone().or_else(|| {
            groups
                .iter()
                .find(|item| item.key == split.source)
                .map(slot)
        });
        if let Some(origin) = origin {
            let joined = preview_split(&origin, &split.source, split.direction, slot(current), ids);
            layouts = edit_layouts(&layouts, &joined, old.as_ref(), ids);
        }
    }
    let stage: Option<PaneNode> = current.map(|current| {
        layout_of(&layouts, &current.key)
            .cloned()
            .unwrap_or_else(|| slot(current))
    });
    let root = match &stage {
        Some(stage) => compose_groups(&groups, stage),
        None => PaneNode::pane(ids.next("layout"), None),
    };
    let active_pane_id = current
        .map(|current| current.root.id.clone())
        .unwrap_or_else(|| first_pane(&root).id.clone());
    let active = current.map(|current| current.focused.clone());
    let split_stage = stage.as_ref().is_some_and(|stage| !stage.is_pane());
    let gathered = match (&stage, split) {
        (Some(stage), Some(_)) if split_stage => gather_tabs(&groups, stage, active_id),
        _ => groups,
    };
    // The split tree is read in screen order. Restore the original tab list
    // too, so duplicate names and session colours survive moving panes.
    let restored: Option<Vec<usize>> = focus.and_then(|focus| {
        let at: HashMap<&str, usize> = tabs
            .iter()
            .enumerate()
            .map(|(index, tab)| (tab.id.as_str(), index))
            .collect();
        let listed: Vec<usize> = focus
            .iter()
            .filter_map(|item| at.get(item.tab_id.as_str()).copied())
            .collect();
        let distinct: HashSet<usize> = listed.iter().copied().collect();
        (listed.len() == tabs.len() && distinct.len() == tabs.len()).then_some(listed)
    });
    if let Some(listed) = restored {
        let mut slots: Vec<Option<TerminalTab>> = tabs.into_iter().map(Some).collect();
        tabs = listed
            .into_iter()
            .filter_map(|index| slots[index].take())
            .collect();
    }
    for tab in &mut tabs {
        if let Some(leaf) = leaves.get(&tab.id)
            && tab.pane_id != leaf.id
        {
            tab.pane_id = leaf.id.clone();
        }
    }
    StripCanvas {
        groups: gathered,
        layouts,
        zoomed_pane_id: (options.zoomed && split_stage).then(|| active_pane_id.clone()),
        stage,
        root,
        active_id: active,
        active_pane_id,
        tabs,
    }
}

/// What a workspace keeps of the strip: for each tab its place in the strip's order and
/// whether it is on screen.
pub fn workspace_group_focus(
    groups: &[TabGroup],
    stage: Option<&PaneNode>,
    tabs: Option<&[TerminalTab]>,
) -> Vec<GroupFocus> {
    // List entries in creation order. The explicit order is the user's strip
    // order, which can differ from both creation order and screen position.
    let positions: IndexMap<&str, usize> = groups
        .iter()
        .enumerate()
        .map(|(index, group)| (group.focused.as_str(), index))
        .collect();
    let listed: Vec<&str> = match tabs {
        Some(tabs) => tabs.iter().map(|tab| tab.id.as_str()).collect(),
        None => positions.keys().copied().collect(),
    };
    listed
        .into_iter()
        .map(|tab_id| GroupFocus {
            tab_id: tab_id.to_owned(),
            tabs_only: false,
            order: positions.get(tab_id).map(|index| *index as u64),
            visible: Some(stage.is_some_and(|stage| find_pane(stage, tab_id).is_some())),
        })
        .collect()
}

/// With independent strips, no tab is out of sight without a pane. Keep the
/// panes that were on screen and fold the remaining tabs into an existing strip.
pub fn independent_strips(
    canvas_root: &PaneNode,
    tabs: &[TerminalTab],
    active_pane_id: &str,
    zoomed_pane_id: Option<&str>,
) -> Patch {
    let root = zoomed_pane_id
        .and_then(|zoomed| find_pane(canvas_root, zoomed))
        .map(|pane| PaneNode::Pane(pane.clone()))
        .unwrap_or_else(|| canvas_root.clone());
    let visible: HashSet<&str> = panes_in_order(&root)
        .into_iter()
        .map(|pane| pane.id.as_str())
        .collect();
    let owner: HashMap<String, &str> = tabs
        .iter()
        .filter(|tab| visible.contains(tab.pane_id.as_str()))
        .map(|tab| (group_key(tab), tab.pane_id.as_str()))
        .collect();
    let tabs = tabs
        .iter()
        .map(|tab| {
            if visible.contains(tab.pane_id.as_str()) {
                return tab.clone();
            }
            let pane_id = owner
                .get(&group_key(tab))
                .copied()
                .unwrap_or(active_pane_id)
                .to_owned();
            TerminalTab {
                pane_id,
                ..tab.clone()
            }
        })
        .collect();
    Patch {
        groups: Some(None),
        layouts: Some(Vec::new()),
        stage: Some(None),
        tabs: Some(tabs),
        active_pane_id: Some(active_pane_id.to_owned()),
        zoomed_pane_id: Some(None),
        root: Some(root),
        ..Patch::default()
    }
}

/// The place on the stage of a tab's pane.
pub fn slot(group: &TabGroup) -> PaneNode {
    PaneNode::pane(group.focused.clone(), Some(&group.focused))
}

/// The panes on screen: the stage, with each slot filled by the pane of its tab.
pub fn compose_groups(groups: &[TabGroup], stage: &PaneNode) -> PaneNode {
    let panes: HashMap<&str, &PaneLeaf> = groups
        .iter()
        .map(|group| (group.key.as_str(), &group.root))
        .collect();
    fn expand(node: &PaneNode, panes: &HashMap<&str, &PaneLeaf>) -> PaneNode {
        match node {
            PaneNode::Split(split) => PaneNode::split(
                split.id.clone(),
                split.direction,
                split.ratio,
                expand(&split.children[0], panes),
                expand(&split.children[1], panes),
            ),
            PaneNode::Pane(pane) => panes
                .get(pane.id.as_str())
                .map(|root| PaneNode::Pane((*root).clone()))
                .unwrap_or_else(|| node.clone()),
        }
    }
    expand(stage, &panes)
}

/// Turn a tree of pane ids into the tab ids used in a shared layout.
pub fn to_slots(node: &PaneNode) -> PaneNode {
    match node {
        PaneNode::Pane(pane) => {
            let id = pane.active_tab_id.clone().unwrap_or_default();
            PaneNode::Pane(PaneLeaf {
                id,
                active_tab_id: pane.active_tab_id.clone(),
            })
        }
        PaneNode::Split(split) => PaneNode::split(
            split.id.clone(),
            split.direction,
            split.ratio,
            to_slots(&split.children[0]),
            to_slots(&split.children[1]),
        ),
    }
}

// The workspace format has a single root. Give the branches that combine
// independent layouts their own id namespace so they never become real splits.
const BOUNDARY_PREFIX: &str = "tab-layouts-";

fn is_layout_boundary(node: &PaneNode) -> bool {
    node.as_split()
        .is_some_and(|split| split.id.starts_with(BOUNDARY_PREFIX))
}

fn workspace_layouts(node: &PaneNode) -> Vec<&PaneNode> {
    match node {
        PaneNode::Split(split) if is_layout_boundary(node) => {
            split.children.iter().flat_map(workspace_layouts).collect()
        }
        _ => vec![node],
    }
}

/// The one root a workspace stores for the strip: every layout and every tab on its own, joined
/// by branches that are no splits. `layouts` are the stage alone where none are given.
pub fn workspace_root(
    groups: &[TabGroup],
    fallback: &PaneNode,
    stage: Option<&PaneNode>,
    layouts: Option<&[PaneNode]>,
) -> PaneNode {
    let own: Vec<PaneNode>;
    let layouts = match layouts {
        Some(layouts) => layouts,
        None => {
            own = stage
                .filter(|stage| !stage.is_pane())
                .cloned()
                .into_iter()
                .collect();
            &own
        }
    };
    let tiled: HashSet<&str> = layouts
        .iter()
        .flat_map(|layout| {
            panes_in_order(layout)
                .into_iter()
                .map(|leaf| leaf.id.as_str())
        })
        .collect();
    let roots: Vec<PaneNode> = layouts
        .iter()
        .map(|layout| compose_groups(groups, layout))
        .chain(
            groups
                .iter()
                .filter(|item| !tiled.contains(item.key.as_str()))
                .map(|item| PaneNode::Pane(item.root.clone())),
        )
        .collect();
    fn join(roots: &[PaneNode], start: usize, end: usize) -> PaneNode {
        if end - start == 1 {
            return roots[start].clone();
        }
        let mid = (start + end) / 2;
        PaneNode::split(
            format!("{BOUNDARY_PREFIX}{start}-{end}"),
            SplitDirection::Horizontal,
            0.5,
            join(roots, start, mid),
            join(roots, mid, end),
        )
    }
    if roots.is_empty() {
        fallback.clone()
    } else {
        join(&roots, 0, roots.len())
    }
}
