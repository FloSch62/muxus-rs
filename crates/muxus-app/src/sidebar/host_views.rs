//! The sidebar's other two ways of laying the hosts out, next to the folder
//! tree: one flat list cut into sections, and one folder at a time. Port of
//! `client/src/host-views.ts`.
//!
//! Both are expressed as a host tree of their own (sections are read-only
//! groups, exactly like the ssh_config file groups), so the one tree renders,
//! navigates, selects and windows all three views the same way. A view keeps
//! the folder arena of the tree it is built from, so a folder row's id means
//! the same folder in both.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use muxus_core::collate::base_numeric_compare;
pub use muxus_store::prefs::state::{SidebarHostGrouping, SidebarHostView};

use crate::features::hosts_tab::table::{
    HOST_KINDS, HostKind, calendar_days_between, host_kind_label, last_connected_time,
    managed_host_kind,
};
use crate::hosts::managed::{ManagedHost, managed_host_key};
use crate::hosts::tree::{
    ContainerRef, FileGroupNode, FolderId, HostNode, HostTree, TreeChild, folder_key,
    folder_segments, is_descendant_path, is_same_path,
};

/// Section keys never collide with folder (`folder:`) or file group keys.
pub const SECTION_KEY_PREFIX: &str = "section:";

pub fn is_section_key(key: &str) -> bool {
    key.starts_with(SECTION_KEY_PREFIX)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RecencyBucket {
    Open,
    Today,
    Week,
    Month,
    Earlier,
    Never,
}

const RECENCY_ORDER: [RecencyBucket; 6] = [
    RecencyBucket::Open,
    RecencyBucket::Today,
    RecencyBucket::Week,
    RecencyBucket::Month,
    RecencyBucket::Earlier,
    RecencyBucket::Never,
];

impl RecencyBucket {
    /// `RECENCY_LABELS`.
    pub fn label(self) -> &'static str {
        match self {
            RecencyBucket::Open => "Open now",
            RecencyBucket::Today => "Today",
            RecencyBucket::Week => "This week",
            RecencyBucket::Month => "This month",
            RecencyBucket::Earlier => "Earlier",
            RecencyBucket::Never => "Not connected yet",
        }
    }

    fn id(self) -> &'static str {
        match self {
            RecencyBucket::Open => "open",
            RecencyBucket::Today => "today",
            RecencyBucket::Week => "week",
            RecencyBucket::Month => "month",
            RecencyBucket::Earlier => "earlier",
            RecencyBucket::Never => "never",
        }
    }
}

/// Which stretch of time a host was last connected in, by calendar day; never
/// [`RecencyBucket::Open`], which only a live session decides.
pub fn recency_bucket(last_connected: Option<i64>, now: i64) -> RecencyBucket {
    let Some(last_connected) = last_connected else {
        return RecencyBucket::Never;
    };
    let days = calendar_days_between(last_connected, now);
    if days <= 0 {
        RecencyBucket::Today
    } else if days < 7 {
        RecencyBucket::Week
    } else if days < 31 {
        RecencyBucket::Month
    } else {
        RecencyBucket::Earlier
    }
}

fn by_name(a: &ManagedHost, b: &ManagedHost) -> Ordering {
    base_numeric_compare(a.display_name(), b.display_name())
}

/// Every host below `containers` with the container it really lives in, in tree order.
fn host_nodes_of(tree: &HostTree, containers: &[ContainerRef]) -> Vec<HostNode> {
    fn walk_folder(tree: &HostTree, id: FolderId, out: &mut Vec<HostNode>) {
        for child in &tree.folder(id).children {
            match child {
                TreeChild::Folder(id) => walk_folder(tree, *id, out),
                TreeChild::Host(node) => out.push(node.clone()),
            }
        }
    }
    let mut out = Vec::new();
    for &container in containers {
        match container {
            ContainerRef::Folder(id) => walk_folder(tree, id, &mut out),
            ContainerRef::File(index) => out.extend(tree.file_groups[index].children.clone()),
        }
    }
    out
}

/// The hosts keep the key of the container they are really filed in, so a drag
/// out of a section still knows where the host comes from.
fn section(id: &str, label: &str, hosts: Vec<HostNode>) -> FileGroupNode {
    let key = format!("{SECTION_KEY_PREFIX}{id}");
    FileGroupNode {
        label: label.to_string(),
        tooltip: None,
        descendant_host_count: hosts.len(),
        children: hosts
            .into_iter()
            .map(|node| HostNode { depth: 1, ..node })
            .collect(),
        key,
    }
}

/// A view over `tree`: other rows, the same folders, and the hosts its sections list.
fn view_tree(
    tree: &HostTree,
    folders: Vec<FolderId>,
    sections: Vec<FileGroupNode>,
    nodes: &[HostNode],
) -> HostTree {
    let roots = folders
        .into_iter()
        .map(ContainerRef::Folder)
        .chain((0..sections.len()).map(ContainerRef::File))
        .collect();
    HostTree {
        roots,
        folders: tree.folders.clone(),
        file_groups: sections,
        folders_by_key: tree.folders_by_key.clone(),
        hosts: nodes.iter().map(|node| node.host.clone()).collect(),
    }
}

/// What the flat list reads besides the tree.
pub struct HostListOptions<'a> {
    pub grouping: SidebarHostGrouping,
    /// Whether a host has a live session, by managed host key.
    pub is_live: &'a dyn Fn(&str) -> bool,
    /// Epoch milliseconds.
    pub now: i64,
}

/// Every host of `tree` as one flat list in sections. Recent groups by when a
/// host was last connected, newest first inside each stretch; name is a single
/// alphabetical run; kind groups by how the host connects.
pub fn build_host_list_tree(tree: &HostTree, options: &HostListOptions<'_>) -> HostTree {
    let nodes = host_nodes_of(tree, &tree.roots);
    match options.grouping {
        SidebarHostGrouping::Name => {
            let mut sorted = nodes;
            sorted.sort_by(|a, b| by_name(&a.host, &b.host));
            let sections = if sorted.is_empty() {
                Vec::new()
            } else {
                vec![section("name", "All hosts", sorted.clone())]
            };
            view_tree(tree, Vec::new(), sections, &sorted)
        }
        SidebarHostGrouping::Kind => {
            let mut by_kind: HashMap<HostKind, Vec<HostNode>> = HashMap::new();
            for node in &nodes {
                by_kind
                    .entry(managed_host_kind(&node.host))
                    .or_default()
                    .push(node.clone());
            }
            let sections = HOST_KINDS
                .iter()
                .filter_map(|kind| {
                    let mut hosts = by_kind.remove(kind)?;
                    hosts.sort_by(|a, b| by_name(&a.host, &b.host));
                    Some(section(
                        &format!("kind:{}", kind.as_str()),
                        host_kind_label(*kind),
                        hosts,
                    ))
                })
                .collect();
            view_tree(tree, Vec::new(), sections, &nodes)
        }
        SidebarHostGrouping::Recent => {
            let mut buckets: HashMap<RecencyBucket, Vec<(HostNode, i64)>> = HashMap::new();
            for node in &nodes {
                let time = last_connected_time(&node.host);
                let bucket = if (options.is_live)(&node.key) {
                    RecencyBucket::Open
                } else {
                    recency_bucket(time, options.now)
                };
                buckets
                    .entry(bucket)
                    .or_default()
                    .push((node.clone(), time.unwrap_or(0)));
            }
            let sections = RECENCY_ORDER
                .iter()
                .filter_map(|bucket| {
                    let mut entries = buckets.remove(bucket)?;
                    entries.sort_by(|(a, a_time), (b, b_time)| {
                        b_time.cmp(a_time).then_with(|| by_name(&a.host, &b.host))
                    });
                    Some(section(
                        &format!("recent:{}", bucket.id()),
                        bucket.label(),
                        entries.into_iter().map(|(node, _)| node).collect(),
                    ))
                })
                .collect();
            view_tree(tree, Vec::new(), sections, &nodes)
        }
    }
}

pub struct HostScope {
    pub tree: HostTree,
    /// The folder in scope with its stored casing; '' when it is every host.
    pub path: String,
    /// The folder in scope, `None` at the top.
    pub folder: Option<FolderId>,
}

/// The folder a scope path names, however it is cased.
pub fn scope_folder(tree: &HostTree, path: &str) -> Option<FolderId> {
    if folder_segments(Some(path)).is_empty() {
        return None;
    }
    tree.folders_by_key.get(&folder_key(path)).copied()
}

/// One folder at a time: the folders directly inside the scope, to step into,
/// then every host anywhere below it as one alphabetical run. A scope whose
/// folder is gone (deleted, renamed, or filtered away) falls back to the top.
pub fn build_host_scope_tree(tree: &HostTree, scope_path: &str) -> HostScope {
    let folder = scope_folder(tree, scope_path);
    let (folders, containers): (Vec<FolderId>, Vec<ContainerRef>) = match folder {
        Some(id) => {
            let node = tree.folder(id);
            let folders: Vec<FolderId> = node
                .children
                .iter()
                .filter_map(|child| match child {
                    TreeChild::Folder(id) => Some(*id),
                    TreeChild::Host(_) => None,
                })
                .collect();
            (folders, vec![ContainerRef::Folder(id)])
        }
        None => (
            tree.roots
                .iter()
                .filter_map(|root| match root {
                    ContainerRef::Folder(id) => Some(*id),
                    ContainerRef::File(_) => None,
                })
                .collect(),
            tree.roots.clone(),
        ),
    };
    let mut nodes = host_nodes_of(tree, &containers);
    nodes.sort_by(|a, b| by_name(&a.host, &b.host));
    let mut sections = Vec::new();
    if !nodes.is_empty() {
        let label = match folder {
            Some(id) if !folders.is_empty() => {
                format!("Everything in {}", tree.folder(id).label)
            }
            Some(_) => "Hosts".to_string(),
            None => "All hosts".to_string(),
        };
        sections.push(section("scope", &label, nodes.clone()));
    }
    HostScope {
        tree: view_tree(tree, folders, sections, &nodes),
        path: folder.map_or_else(String::new, |id| tree.folder(id).path.clone()),
        folder,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScopeCrumb {
    pub label: String,
    pub path: String,
}

/// The crumbs leading to a scope: every ancestor, then the folder itself.
pub fn scope_crumbs(path: &str) -> Vec<ScopeCrumb> {
    let segments = folder_segments(Some(path));
    segments
        .iter()
        .enumerate()
        .map(|(index, label)| ScopeCrumb {
            label: label.clone(),
            path: segments[..=index].join("/"),
        })
        .collect()
}

/// Whether a host is filed in `path` or anywhere below it.
pub fn is_host_in_scope(host: &ManagedHost, path: &str) -> bool {
    let group = host.group().unwrap_or("");
    is_same_path(group, path) || is_descendant_path(group, path)
}

/// The managed host keys of every host in a tree, for quick membership tests.
pub fn tree_host_keys(tree: &HostTree) -> HashSet<String> {
    tree.hosts.iter().map(managed_host_key).collect()
}

/// What the bar says while the tree shows: `11 hosts · 1 open`.
pub fn host_summary(total: usize, open: usize) -> String {
    let hosts = format!("{total} host{}", if total == 1 { "" } else { "s" });
    if open > 0 {
        format!("{hosts} · {open} open")
    } else {
        hosts
    }
}

/// Where a drag may land in a view (`useTreeDnd`'s `targets`). Only the tree
/// shows the hosts in their own order, so only there can a drop say where among
/// them a host should go; the folder view takes drops into its folders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostDropTargets {
    All,
    Folders,
    None,
}

pub fn host_drop_targets(view: SidebarHostView) -> HostDropTargets {
    match view {
        SidebarHostView::Tree => HostDropTargets::All,
        SidebarHostView::Scope => HostDropTargets::Folders,
        SidebarHostView::List => HostDropTargets::None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hosts::managed::group_managed_hosts;
    use crate::hosts::test_support::{ROOT, ssh_host};
    use crate::hosts::tree::{BuildOptions, RowNode, build_host_tree, flatten_visible_tree};
    use crate::model::{HostMetadata, SshHostEntry};
    use chrono::{Local, TimeZone, Utc};

    const DAY_MS: i64 = 24 * 60 * 60 * 1000;

    fn now() -> i64 {
        Local
            .with_ymd_and_hms(2026, 11, 21, 15, 0, 0)
            .unwrap()
            .timestamp_millis()
    }

    fn days_ago(days: i64) -> String {
        Utc.timestamp_millis_opt(now() - days * DAY_MS)
            .unwrap()
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    }

    fn host(alias: &str, group: Option<&str>, days: Option<i64>) -> SshHostEntry {
        let mut entry = ssh_host(alias, group);
        entry.metadata = Some(HostMetadata {
            profile_id: format!("ssh-{alias}"),
            group: group.map(Into::into),
            last_connected_at: days.map(days_ago),
            ..Default::default()
        });
        entry
    }

    fn hosts() -> Vec<SshHostEntry> {
        vec![
            host("web-01", Some("Production/Web"), Some(0)),
            host("web-02", Some("Production/Web"), Some(3)),
            host("db-01", Some("Production/Data"), Some(20)),
            host("bastion", Some("Production"), Some(90)),
            host("build-01", Some("Lab"), None),
            host("loose", None, None),
        ]
    }

    fn tree_of(hosts: &[SshHostEntry]) -> HostTree {
        let groups = group_managed_hosts(hosts, &[], &[ROOT.to_string()], Some(ROOT), "");
        build_host_tree(&groups, &BuildOptions::default())
    }

    fn tree() -> HostTree {
        tree_of(&hosts())
    }

    fn no_color(_: &str) -> Option<String> {
        None
    }

    /// Section labels with the hosts under each, as the list reads top to bottom.
    fn outline(view: &HostTree) -> Vec<(String, Vec<String>)> {
        let mut out: Vec<(String, Vec<String>)> = Vec::new();
        for row in flatten_visible_tree(view, &|_| true, &no_color) {
            match &row.node {
                RowNode::Host { host, .. } => out
                    .last_mut()
                    .unwrap()
                    .1
                    .push(host.display_name().to_string()),
                node => out.push((node.label().to_string(), Vec::new())),
            }
        }
        out
    }

    fn entry(label: &str, hosts: &[&str]) -> (String, Vec<String>) {
        (
            label.to_string(),
            hosts.iter().map(|host| host.to_string()).collect(),
        )
    }

    fn list(grouping: SidebarHostGrouping, live: &[&str]) -> HostTree {
        let is_live = |key: &str| live.contains(&key);
        build_host_list_tree(
            &tree(),
            &HostListOptions {
                grouping,
                is_live: &is_live,
                now: now(),
            },
        )
    }

    fn root_labels(view: &HostTree) -> Vec<String> {
        view.roots
            .iter()
            .map(|root| view.container_label(*root).to_string())
            .collect()
    }

    #[test]
    fn how_long_ago_a_host_was_connected_falls_into_stretches_of_calendar_days() {
        let at = |days: i64| Some(now() - days * DAY_MS);
        assert_eq!(recency_bucket(None, now()), RecencyBucket::Never);
        assert_eq!(recency_bucket(at(0), now()), RecencyBucket::Today);
        assert_eq!(recency_bucket(at(1), now()), RecencyBucket::Week);
        assert_eq!(recency_bucket(at(6), now()), RecencyBucket::Week);
        assert_eq!(recency_bucket(at(7), now()), RecencyBucket::Month);
        assert_eq!(recency_bucket(at(30), now()), RecencyBucket::Month);
        assert_eq!(recency_bucket(at(31), now()), RecencyBucket::Earlier);
    }

    #[test]
    fn the_flat_list_groups_by_when_a_host_was_last_connected_with_open_sessions_first() {
        let view = list(SidebarHostGrouping::Recent, &["ssh:db-01"]);
        assert_eq!(
            outline(&view),
            [
                entry("Open now", &["db-01"]),
                entry("Today", &["web-01"]),
                entry("This week", &["web-02"]),
                entry("Earlier", &["bastion"]),
                entry("Not connected yet", &["build-01", "loose"]),
            ]
        );
        assert!(
            view.roots
                .iter()
                .all(|root| is_section_key(view.container_key(*root)))
        );
    }

    #[test]
    fn the_flat_list_is_one_alphabetical_run_when_grouped_by_name() {
        let view = list(SidebarHostGrouping::Name, &[]);
        assert_eq!(
            outline(&view),
            [entry(
                "All hosts",
                &["bastion", "build-01", "db-01", "loose", "web-01", "web-02"]
            )]
        );
    }

    #[test]
    fn the_flat_list_groups_by_kind_naming_only_the_kinds_in_use() {
        let view = list(SidebarHostGrouping::Kind, &[]);
        let labels: Vec<String> = outline(&view).into_iter().map(|(label, _)| label).collect();
        assert_eq!(labels, ["SSH"]);
        assert_eq!(view.hosts.len(), hosts().len());
    }

    #[test]
    fn the_flat_list_keeps_the_folder_a_host_is_really_filed_in_so_a_drag_knows_where_it_comes_from()
     {
        let view = list(SidebarHostGrouping::Name, &[]);
        let rows = flatten_visible_tree(&view, &|_| true, &no_color);
        let row = rows.iter().find(|row| row.key == "ssh:web-01").unwrap();
        let RowNode::Host { parent_key, .. } = &row.node else {
            panic!("not a host row");
        };
        assert_eq!(parent_key, "folder:production/web");
        assert_eq!(row.depth, 1);
    }

    #[test]
    fn the_flat_list_has_no_sections_at_all_without_hosts() {
        let is_live = |_: &str| false;
        let view = build_host_list_tree(
            &tree_of(&[]),
            &HostListOptions {
                grouping: SidebarHostGrouping::Name,
                is_live: &is_live,
                now: now(),
            },
        );
        assert!(view.roots.is_empty());
    }

    #[test]
    fn one_folder_at_a_time_lists_the_top_level_folders_and_every_host_at_the_top() {
        let scope = build_host_scope_tree(&tree(), "");
        assert_eq!(scope.path, "");
        assert_eq!(root_labels(&scope.tree), ["Lab", "Production", "All hosts"]);
        assert_eq!(scope.tree.hosts.len(), hosts().len());
    }

    #[test]
    fn one_folder_at_a_time_narrows_to_a_folder_its_subfolders_then_everything_below_it() {
        let scope = build_host_scope_tree(&tree(), "production");
        assert_eq!(scope.path, "Production");
        assert_eq!(
            root_labels(&scope.tree),
            ["Data", "Web", "Everything in Production"]
        );
        let ContainerRef::File(index) = scope.tree.roots[2] else {
            panic!("not a section");
        };
        let keys: Vec<&str> = scope.tree.file_groups[index]
            .children
            .iter()
            .map(|child| child.key.as_str())
            .collect();
        assert_eq!(
            keys,
            ["ssh:bastion", "ssh:db-01", "ssh:web-01", "ssh:web-02"]
        );
    }

    #[test]
    fn one_folder_at_a_time_calls_the_hosts_of_a_folder_without_subfolders_just_hosts() {
        let scope = build_host_scope_tree(&tree(), "Production/Web");
        assert_eq!(root_labels(&scope.tree), ["Hosts"]);
    }

    #[test]
    fn one_folder_at_a_time_falls_back_to_the_top_when_the_folder_is_gone() {
        let scope = build_host_scope_tree(&tree(), "Staging");
        assert_eq!(scope.path, "");
        assert_eq!(scope.folder, None);
    }

    #[test]
    fn one_folder_at_a_time_does_not_unfold_the_folders_it_lists() {
        let scope = build_host_scope_tree(&tree(), "");
        let rows = flatten_visible_tree(&scope.tree, &|key| is_section_key(key), &no_color);
        let folder_depths: Vec<usize> = rows
            .iter()
            .filter(|row| row.node.is_folder())
            .map(|row| row.depth)
            .collect();
        assert_eq!(folder_depths, [0, 0]);
        assert_eq!(
            rows.iter().filter(|row| row.node.is_host()).count(),
            hosts().len()
        );
    }

    #[test]
    fn the_crumbs_of_a_scope_name_every_folder_on_the_way_down() {
        assert_eq!(scope_crumbs(""), []);
        assert_eq!(
            scope_crumbs("Production/Web"),
            [
                ScopeCrumb {
                    label: "Production".into(),
                    path: "Production".into(),
                },
                ScopeCrumb {
                    label: "Web".into(),
                    path: "Production/Web".into(),
                },
            ]
        );
    }

    #[test]
    fn a_host_is_in_scope_in_its_folder_and_every_folder_above_it() {
        let tree = tree();
        let web = tree
            .hosts
            .iter()
            .find(|host| host.display_name() == "web-01")
            .unwrap();
        assert!(is_host_in_scope(web, "production"));
        assert!(is_host_in_scope(web, "Production/Web"));
        assert!(!is_host_in_scope(web, "Production/Data"));
        assert!(tree_host_keys(&tree).contains("ssh:web-01"));
    }

    #[test]
    fn the_summary_counts_hosts_and_open_ones() {
        assert_eq!(host_summary(1, 0), "1 host");
        assert_eq!(host_summary(11, 1), "11 hosts · 1 open");
    }
}
