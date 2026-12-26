//! The sidebar's other two ways of laying the hosts out, next to the folder
//! tree: one flat list cut into sections, and one folder at a time.
//!
//! Both are expressed as a host tree of their own (sections are read-only
//! groups, exactly like the ssh_config file groups), so the one tree view
//! renders, navigates, selects and windows all three views the same way.
//!
//! Port of `client/src/host-views.ts`. The TypeScript view shares the folder
//! objects of the tree it is a view of. Here a view carries a copy of that
//! tree's folders and of `folders_by_key`, so a `FolderId` means the same in
//! both, with roots of its own and its sections as its `file_groups`.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use chrono::{Local, TimeZone};
use muxus_core::collate::base_numeric_compare;
use muxus_store::prefs::state::SidebarHostGrouping;

use crate::hosts::managed::{ManagedHost, managed_host_display_name};
use crate::hosts::table::{
    HOST_KIND_LABELS, HostKind, calendar_days_between_in, last_connected_time, managed_host_kind,
};
use crate::hosts::tree::{
    ContainerRef, FileGroupNode, FolderId, HostNode, HostTree, TreeChild, folder_key, folder_path,
    folder_segments,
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

impl RecencyBucket {
    /// The stretch as the TypeScript spells it, for the key of its section.
    pub fn id(self) -> &'static str {
        match self {
            RecencyBucket::Open => "open",
            RecencyBucket::Today => "today",
            RecencyBucket::Week => "week",
            RecencyBucket::Month => "month",
            RecencyBucket::Earlier => "earlier",
            RecencyBucket::Never => "never",
        }
    }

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
}

const RECENCY_ORDER: [RecencyBucket; 6] = [
    RecencyBucket::Open,
    RecencyBucket::Today,
    RecencyBucket::Week,
    RecencyBucket::Month,
    RecencyBucket::Earlier,
    RecencyBucket::Never,
];

/// Which stretch of time a host was last connected in, by calendar day. Never `Open`: that
/// is for whoever knows the sessions.
pub fn recency_bucket(last_connected: Option<i64>, now: i64) -> RecencyBucket {
    recency_bucket_in(last_connected, now, &Local)
}

/// `recency_bucket` by the calendar of `zone`.
pub fn recency_bucket_in<Tz: TimeZone>(
    last_connected: Option<i64>,
    now: i64,
    zone: &Tz,
) -> RecencyBucket {
    let Some(last_connected) = last_connected else {
        return RecencyBucket::Never;
    };
    let days = calendar_days_between_in(last_connected, now, zone);
    if days <= 0 {
        return RecencyBucket::Today;
    }
    if days < 7 {
        return RecencyBucket::Week;
    }
    if days < 31 {
        return RecencyBucket::Month;
    }
    RecencyBucket::Earlier
}

fn by_name(a: &HostNode, b: &HostNode) -> Ordering {
    base_numeric_compare(
        managed_host_display_name(&a.host),
        managed_host_display_name(&b.host),
    )
}

/// Every host below `containers` with the container it really lives in, in tree order.
fn host_nodes_of(
    tree: &HostTree,
    containers: impl IntoIterator<Item = ContainerRef>,
) -> Vec<HostNode> {
    fn collect(tree: &HostTree, container: ContainerRef, out: &mut Vec<HostNode>) {
        match container {
            ContainerRef::Folder(id) => {
                for child in &tree.folders[id].children {
                    match child {
                        TreeChild::Host(node) => out.push(node.clone()),
                        TreeChild::Folder(child) => {
                            collect(tree, ContainerRef::Folder(*child), out)
                        }
                    }
                }
            }
            ContainerRef::File(index) => {
                out.extend(tree.file_groups[index].children.iter().cloned())
            }
        }
    }
    let mut out = Vec::new();
    for container in containers {
        collect(tree, container, &mut out);
    }
    out
}

fn hosts_of(nodes: &[HostNode]) -> Vec<ManagedHost> {
    nodes.iter().map(|node| node.host.clone()).collect()
}

fn section(id: &str, label: &str, hosts: Vec<HostNode>, headless: bool) -> FileGroupNode {
    FileGroupNode {
        key: format!("{SECTION_KEY_PREFIX}{id}"),
        label: label.into(),
        tooltip: None,
        headless,
        descendant_host_count: hosts.len(),
        // The hosts keep the key of the container they are really filed in, so a
        // drag out of a section still knows where the host comes from.
        children: hosts
            .into_iter()
            .map(|node| HostNode {
                depth: usize::from(!headless),
                ..node
            })
            .collect(),
    }
}

/// A view over `tree`: other rows (the folders to list, then the sections), the same
/// folders, and the hosts its sections list.
fn view_tree(
    tree: &HostTree,
    folders: &[FolderId],
    sections: Vec<FileGroupNode>,
    hosts: Vec<ManagedHost>,
) -> HostTree {
    HostTree {
        roots: folders
            .iter()
            .copied()
            .map(ContainerRef::Folder)
            .chain((0..sections.len()).map(ContainerRef::File))
            .collect(),
        folders: tree.folders.clone(),
        file_groups: sections,
        folders_by_key: tree.folders_by_key.clone(),
        hosts,
    }
}

pub struct HostListOptions<'a> {
    pub grouping: SidebarHostGrouping,
    /// Hosts with a live session, by managed host key.
    pub live_keys: &'a HashSet<String>,
    /// Epoch milliseconds.
    pub now: i64,
}

/// Every host of `tree` as one flat list in sections. Recent groups by when a
/// host was last connected, newest first inside each stretch; name is a single
/// alphabetical run; kind groups by how the host connects.
pub fn build_host_list_tree(tree: &HostTree, options: &HostListOptions<'_>) -> HostTree {
    build_host_list_tree_in(tree, options, &Local)
}

/// `build_host_list_tree` with the stretches of time counted by the calendar of `zone`.
pub fn build_host_list_tree_in<Tz: TimeZone>(
    tree: &HostTree,
    options: &HostListOptions<'_>,
    zone: &Tz,
) -> HostTree {
    let mut nodes = host_nodes_of(tree, tree.roots.iter().copied());
    match options.grouping {
        SidebarHostGrouping::Name => {
            nodes.sort_by(by_name);
            let hosts = hosts_of(&nodes);
            // One run of every host says nothing a heading could add.
            let sections = if nodes.is_empty() {
                Vec::new()
            } else {
                vec![section("name", "All hosts", nodes, true)]
            };
            view_tree(tree, &[], sections, hosts)
        }
        SidebarHostGrouping::Kind => {
            let hosts = hosts_of(&nodes);
            let mut by_kind: HashMap<HostKind, Vec<HostNode>> = HashMap::new();
            for node in nodes {
                by_kind
                    .entry(managed_host_kind(&node.host))
                    .or_default()
                    .push(node);
            }
            let sections = HOST_KIND_LABELS
                .iter()
                .filter_map(|(kind, label)| {
                    let mut nodes = by_kind.remove(kind)?;
                    nodes.sort_by(by_name);
                    Some(section(&format!("kind:{}", kind.id()), label, nodes, false))
                })
                .collect();
            view_tree(tree, &[], sections, hosts)
        }
        SidebarHostGrouping::Recent => {
            let hosts = hosts_of(&nodes);
            let mut buckets: HashMap<RecencyBucket, Vec<(HostNode, i64)>> = HashMap::new();
            for node in nodes {
                let time = last_connected_time(&node.host);
                let bucket = if options.live_keys.contains(&node.key) {
                    RecencyBucket::Open
                } else {
                    recency_bucket_in(time, options.now, zone)
                };
                buckets
                    .entry(bucket)
                    .or_default()
                    .push((node, time.unwrap_or(0)));
            }
            let sections = RECENCY_ORDER
                .iter()
                .filter_map(|bucket| {
                    let mut entries = buckets.remove(bucket)?;
                    entries.sort_by(|(a, a_time), (b, b_time)| {
                        b_time.cmp(a_time).then_with(|| by_name(a, b))
                    });
                    Some(section(
                        &format!("recent:{}", bucket.id()),
                        bucket.label(),
                        entries.into_iter().map(|(node, _)| node).collect(),
                        false,
                    ))
                })
                .collect();
            view_tree(tree, &[], sections, hosts)
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct HostScope {
    pub tree: HostTree,
    /// The folder in scope with its stored casing; '' when it is every host.
    pub path: String,
    /// The folder in scope, absent at the top: the same folder in `tree` and in the tree
    /// the scope was built from.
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
    let folders: Vec<FolderId> = match folder {
        Some(id) => tree.folders[id]
            .children
            .iter()
            .filter_map(|child| match child {
                TreeChild::Folder(id) => Some(*id),
                TreeChild::Host(_) => None,
            })
            .collect(),
        None => tree
            .roots
            .iter()
            .filter_map(|root| match root {
                ContainerRef::Folder(id) => Some(*id),
                ContainerRef::File(_) => None,
            })
            .collect(),
    };
    let mut nodes = match folder {
        Some(id) => host_nodes_of(tree, [ContainerRef::Folder(id)]),
        None => host_nodes_of(tree, tree.roots.iter().copied()),
    };
    nodes.sort_by(by_name);
    let hosts = hosts_of(&nodes);
    let mut sections = Vec::new();
    if !nodes.is_empty() {
        let label = match folder {
            Some(id) if !folders.is_empty() => {
                format!("Everything in {}", tree.folders[id].label)
            }
            Some(_) => "Hosts".to_string(),
            None => "All hosts".to_string(),
        };
        // The folders above are rows to step into; the hosts follow them without a heading.
        sections.push(section("scope", &label, nodes, true));
    }
    HostScope {
        tree: view_tree(tree, &folders, sections, hosts),
        path: folder
            .map(|id| tree.folders[id].path.clone())
            .unwrap_or_default(),
        folder,
    }
}

/// One step of the way to a scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScopeCrumb {
    pub label: String,
    pub path: String,
}

/// The crumbs leading to a scope: every ancestor, then the folder itself.
pub fn scope_crumbs(path: &str) -> Vec<ScopeCrumb> {
    let segments = folder_segments(Some(path));
    (0..segments.len())
        .map(|index| ScopeCrumb {
            label: segments[index].clone(),
            path: folder_path(&segments[..=index]),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, FixedOffset};
    use muxus_core::js::iso_timestamp;

    use super::*;
    use crate::hosts::managed::group_managed_hosts;
    use crate::hosts::test_support::{ROOT, ssh_host};
    use crate::hosts::tree::{BuildOptions, RowNode, build_host_tree, flatten_visible_tree};
    use crate::model::{HostMetadata, SshHostEntry};

    const DAY_MS: i64 = 24 * 60 * 60 * 1000;

    /// The tests' own time zone, whatever the machine's is.
    fn zone() -> FixedOffset {
        FixedOffset::east_opt(2 * 60 * 60).expect("an offset")
    }

    /// 15:00 on 21 November 2026 by the clock of `zone()`.
    fn now() -> i64 {
        zone()
            .with_ymd_and_hms(2026, 11, 21, 15, 0, 0)
            .single()
            .expect("a moment")
            .timestamp_millis()
    }

    fn days_ago(days: i64) -> String {
        iso_timestamp(DateTime::from_timestamp_millis(now() - days * DAY_MS).expect("a moment"))
    }

    fn ssh_host_at(
        alias: &str,
        group: Option<&str>,
        last_connected_at: Option<String>,
    ) -> SshHostEntry {
        let mut entry = ssh_host(alias, group);
        if last_connected_at.is_some() {
            entry
                .metadata
                .get_or_insert_with(|| HostMetadata {
                    profile_id: format!("ssh-{alias}"),
                    ..Default::default()
                })
                .last_connected_at = last_connected_at;
        }
        entry
    }

    fn hosts() -> Vec<SshHostEntry> {
        vec![
            ssh_host_at("web-01", Some("Production/Web"), Some(days_ago(0))),
            ssh_host_at("web-02", Some("Production/Web"), Some(days_ago(3))),
            ssh_host_at("db-01", Some("Production/Data"), Some(days_ago(20))),
            ssh_host_at("bastion", Some("Production"), Some(days_ago(90))),
            ssh_host_at("build-01", Some("Lab"), None),
            ssh_host_at("loose", None, None),
        ]
    }

    fn tree_of(hosts: &[SshHostEntry]) -> HostTree {
        build_host_tree(
            &group_managed_hosts(hosts, &[], &[ROOT.into()], Some(ROOT), ""),
            &BuildOptions::default(),
        )
    }

    fn tree() -> HostTree {
        tree_of(&hosts())
    }

    fn list(tree: &HostTree, grouping: SidebarHostGrouping, live: &[&str]) -> HostTree {
        let live_keys: HashSet<String> = live.iter().map(|key| key.to_string()).collect();
        build_host_list_tree_in(
            tree,
            &HostListOptions {
                grouping,
                live_keys: &live_keys,
                now: now(),
            },
            &zone(),
        )
    }

    fn all_expanded(_: &str) -> bool {
        true
    }

    fn no_color(_: &str) -> Option<String> {
        None
    }

    /// Section labels with the hosts under each, as the list reads top to bottom.
    fn outline(view: &HostTree) -> Vec<(String, Vec<String>)> {
        let mut out: Vec<(String, Vec<String>)> = Vec::new();
        for row in flatten_visible_tree(view, &all_expanded, &no_color) {
            match &row.node {
                RowNode::Host { host, .. } => {
                    if out.is_empty() {
                        out.push((String::new(), Vec::new()));
                    }
                    let (_, names) = out.last_mut().expect("a section");
                    names.push(host.display_name().to_string());
                }
                node => out.push((node.label().to_string(), Vec::new())),
            }
        }
        out
    }

    fn outlined(sections: &[(&str, &[&str])]) -> Vec<(String, Vec<String>)> {
        sections
            .iter()
            .map(|(label, names)| {
                (
                    label.to_string(),
                    names.iter().map(|name| name.to_string()).collect(),
                )
            })
            .collect()
    }

    fn root_labels(view: &HostTree) -> Vec<&str> {
        view.roots
            .iter()
            .map(|&root| view.container_label(root))
            .collect()
    }

    // describe: how long ago a host was connected

    #[test]
    fn falls_into_stretches_of_calendar_days() {
        let bucket = |days: i64| recency_bucket_in(Some(now() - days * DAY_MS), now(), &zone());
        assert_eq!(
            recency_bucket_in(None, now(), &zone()),
            RecencyBucket::Never
        );
        assert_eq!(bucket(0), RecencyBucket::Today);
        assert_eq!(bucket(1), RecencyBucket::Week);
        assert_eq!(bucket(6), RecencyBucket::Week);
        assert_eq!(bucket(7), RecencyBucket::Month);
        assert_eq!(bucket(30), RecencyBucket::Month);
        assert_eq!(bucket(31), RecencyBucket::Earlier);
    }

    // describe: the flat list

    #[test]
    fn groups_by_when_a_host_was_last_connected_with_open_sessions_first() {
        let view = list(&tree(), SidebarHostGrouping::Recent, &["ssh:db-01"]);
        assert_eq!(
            outline(&view),
            outlined(&[
                ("Open now", &["db-01"]),
                ("Today", &["web-01"]),
                ("This week", &["web-02"]),
                ("Earlier", &["bastion"]),
                ("Not connected yet", &["build-01", "loose"]),
            ])
        );
        assert!(
            view.roots
                .iter()
                .all(|&root| is_section_key(view.container_key(root)))
        );
    }

    #[test]
    fn is_one_alphabetical_run_when_grouped_by_name() {
        let view = list(&tree(), SidebarHostGrouping::Name, &[]);
        // One run of every host has no heading above it.
        assert_eq!(
            outline(&view),
            outlined(&[(
                "",
                &["bastion", "build-01", "db-01", "loose", "web-01", "web-02"]
            )])
        );
        let headless: Vec<bool> = view
            .roots
            .iter()
            .map(|root| match root {
                ContainerRef::File(index) => view.file_groups[*index].headless,
                ContainerRef::Folder(_) => false,
            })
            .collect();
        assert_eq!(headless, [true]);
    }

    #[test]
    fn groups_by_kind_naming_only_the_kinds_in_use() {
        let view = list(&tree(), SidebarHostGrouping::Kind, &[]);
        let labels: Vec<String> = outline(&view).into_iter().map(|(label, _)| label).collect();
        assert_eq!(labels, ["SSH"]);
        assert_eq!(view.hosts.len(), hosts().len());
        assert_eq!(view.container_key(view.roots[0]), "section:kind:ssh");
    }

    #[test]
    fn keeps_the_folder_a_host_is_really_filed_in_so_a_drag_knows_where_it_comes_from() {
        let real = tree();
        let view = list(&real, SidebarHostGrouping::Name, &[]);
        let rows = flatten_visible_tree(&view, &all_expanded, &no_color);
        let row = rows
            .iter()
            .find(|entry| entry.key == "ssh:web-01")
            .expect("the row of web-01");
        let RowNode::Host { parent_key, .. } = &row.node else {
            panic!("a host row");
        };
        assert_eq!(parent_key, "folder:production/web");
        assert_eq!(row.depth, 0);
        // The folders are the ones of the tree the list is a view of.
        assert_eq!(view.folders, real.folders);
        assert_eq!(view.folders_by_key, real.folders_by_key);
    }

    #[test]
    fn counts_the_days_in_local_time_unless_told_otherwise() {
        // What holds in every time zone: a host connected this very moment, and one never.
        assert_eq!(recency_bucket(Some(now()), now()), RecencyBucket::Today);
        let view = build_host_list_tree(
            &tree_of(&[ssh_host_at("loose", None, None)]),
            &HostListOptions {
                grouping: SidebarHostGrouping::Recent,
                live_keys: &HashSet::new(),
                now: now(),
            },
        );
        assert_eq!(
            outline(&view),
            outlined(&[("Not connected yet", &["loose"])])
        );
    }

    #[test]
    fn has_no_sections_at_all_without_hosts() {
        let view = list(&tree_of(&[]), SidebarHostGrouping::Name, &[]);
        assert!(view.roots.is_empty());
    }

    // describe: one folder at a time

    #[test]
    fn lists_the_top_level_folders_and_every_host_at_the_top() {
        let scope = build_host_scope_tree(&tree(), "");
        assert_eq!(scope.path, "");
        assert_eq!(root_labels(&scope.tree), ["Lab", "Production", "All hosts"]);
        assert_eq!(scope.tree.hosts.len(), hosts().len());
    }

    #[test]
    fn narrows_to_a_folder_its_subfolders_to_step_into_then_everything_below_it() {
        let real = tree();
        let scope = build_host_scope_tree(&real, "production");
        assert_eq!(scope.path, "Production");
        assert_eq!(
            scope.folder.map(|id| real.folder(id).key.as_str()),
            Some("folder:production")
        );
        assert_eq!(
            root_labels(&scope.tree),
            ["Data", "Web", "Everything in Production"]
        );
        let ContainerRef::File(section) = scope.tree.roots[2] else {
            panic!("a section");
        };
        let keys: Vec<&str> = scope.tree.file_groups[section]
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
    fn calls_the_hosts_of_a_folder_without_subfolders_just_hosts() {
        let scope = build_host_scope_tree(&tree(), "Production/Web");
        assert_eq!(root_labels(&scope.tree), ["Hosts"]);
    }

    #[test]
    fn falls_back_to_the_top_when_the_folder_is_gone() {
        let scope = build_host_scope_tree(&tree(), "Staging");
        assert_eq!(scope.path, "");
        assert_eq!(scope.folder, None);
    }

    #[test]
    fn does_not_unfold_the_folders_it_lists() {
        let scope = build_host_scope_tree(&tree(), "");
        let rows = flatten_visible_tree(&scope.tree, &is_section_key, &no_color);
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

    // describe: the crumbs of a scope

    #[test]
    fn names_every_folder_on_the_way_down() {
        let crumb = |label: &str, path: &str| ScopeCrumb {
            label: label.into(),
            path: path.into(),
        };
        assert!(scope_crumbs("").is_empty());
        assert_eq!(
            scope_crumbs("Production/Web"),
            [
                crumb("Production", "Production"),
                crumb("Web", "Production/Web")
            ]
        );
    }
}
