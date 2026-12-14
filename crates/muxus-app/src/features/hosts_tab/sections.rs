//! The hosts tab lays the folder tree out flat: one section per folder, in the
//! tree's own order, each holding the hosts filed directly in it. Port of
//! `client/src/host-sections.ts`, with the rules for dragging hosts between and
//! within sections, and of the search and kind filters of
//! `components/hosts/HostsViewImpl.tsx`.

use std::collections::HashSet;

use super::table::{HOST_KINDS, HostKind, managed_host_kind};
use crate::hosts::managed::{ManagedHost, group_managed_hosts, managed_host_key};
use crate::hosts::organization::{DropEdge, host_order_after_drop};
use crate::hosts::tree::{ContainerRef, FolderId, HostTree, TreeChild};
use crate::model::{SavedHostProfile, SshHostEntry};
use crate::sidebar::tree_dnd::DragSource;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostSectionKind {
    Folder,
    /// An ssh_config file group, which nothing can be moved into.
    File,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HostSection {
    /// The key of the folder or ssh_config file group behind the section.
    pub key: String,
    pub kind: HostSectionKind,
    /// The folder path; `None` for a file group.
    pub path: Option<String>,
    /// `Production / Web`, or the file group's own label.
    pub label: String,
    /// Hint for the heading, such as the ssh_config file a group comes from.
    pub tooltip: Option<String>,
    pub depth: usize,
    /// The hosts filed directly in the folder, in the sidebar's order.
    pub hosts: Vec<ManagedHost>,
}

/// Every folder and file group of a tree, depth-first, as the sidebar orders them.
pub fn host_sections(tree: &HostTree) -> Vec<HostSection> {
    fn walk_folder(tree: &HostTree, id: FolderId, sections: &mut Vec<HostSection>) {
        let folder = tree.folder(id);
        sections.push(HostSection {
            key: folder.key.clone(),
            kind: HostSectionKind::Folder,
            path: Some(folder.path.clone()),
            label: folder.path.split('/').collect::<Vec<_>>().join(" / "),
            tooltip: None,
            depth: folder.depth,
            hosts: folder
                .children
                .iter()
                .filter_map(|child| match child {
                    TreeChild::Host(node) => Some(node.host.clone()),
                    TreeChild::Folder(_) => None,
                })
                .collect(),
        });
        for child in &folder.children {
            if let TreeChild::Folder(child) = child {
                walk_folder(tree, *child, sections);
            }
        }
    }

    let mut sections = Vec::new();
    for &root in &tree.roots {
        match root {
            ContainerRef::Folder(id) => walk_folder(tree, id, &mut sections),
            ContainerRef::File(index) => {
                let group = &tree.file_groups[index];
                sections.push(HostSection {
                    key: group.key.clone(),
                    kind: HostSectionKind::File,
                    path: None,
                    label: group.label.clone(),
                    tooltip: group.tooltip.clone(),
                    depth: 0,
                    hosts: group
                        .children
                        .iter()
                        .map(|node| node.host.clone())
                        .collect(),
                });
            }
        }
    }
    sections
}

/// Where a drop lands: in a section, before one of its hosts or at its end.
/// Two targets are the same landing spot when they are equal (`sameSectionTarget`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SectionDropTarget {
    pub section_key: String,
    pub before_key: Option<String>,
}

/// Whether dragged hosts may land in a section. Any host can be filed in a
/// folder. An ssh_config file group is defined by its config file, so it only
/// takes its own hosts back: reordering them changes no group.
pub fn can_drop_on_section(source: &DragSource, section: &HostSection) -> bool {
    let DragSource::Host { hosts } = source else {
        return false;
    };
    if hosts.is_empty() {
        return false;
    }
    section.kind == HostSectionKind::Folder
        || hosts.iter().all(|host| host.parent_key == section.key)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SectionDropPlan {
    pub host_keys: Vec<String>,
    /// The folder the hosts move into; `None` when only their order changes.
    pub path: Option<String>,
    /// The section's hosts in their order after the drop.
    pub order: Vec<String>,
}

/// What a drop changes, or nothing when the hosts already sit exactly there:
/// letting go of a card where it was picked up must not write anything.
pub fn plan_section_drop(
    source: &DragSource,
    section: &HostSection,
    target: &SectionDropTarget,
) -> Option<SectionDropPlan> {
    if !can_drop_on_section(source, section) {
        return None;
    }
    let DragSource::Host { hosts } = source else {
        return None;
    };
    let host_keys: Vec<String> = hosts.iter().map(|host| host.host_key.clone()).collect();
    let current: Vec<String> = section.hosts.iter().map(managed_host_key).collect();
    // A host cannot be placed before itself; it lands where the next one not
    // being dragged is, which is what the insertion line shows.
    let mut before_key = target.before_key.clone();
    if let Some(before) = &before_key
        && host_keys.contains(before)
    {
        let from = current
            .iter()
            .position(|key| key == before)
            .map_or(0, |index| index + 1);
        before_key = current[from..]
            .iter()
            .find(|key| !host_keys.contains(key))
            .cloned();
    }
    let order = host_order_after_drop(
        &current,
        &host_keys,
        before_key.as_deref(),
        DropEdge::Before,
    );
    let reorder_only = hosts.iter().all(|host| host.parent_key == section.key);
    if reorder_only && order == current {
        return None;
    }
    Some(SectionDropPlan {
        host_keys,
        path: if reorder_only {
            None
        } else {
            section.path.clone()
        },
        order,
    })
}

/// The search box's text as the filter reads it.
pub fn normalize_hosts_query(query: &str) -> String {
    query.trim().to_lowercase()
}

/// The keys of the hosts a search finds, by the sidebar's own search; `None`
/// while there is nothing to search for.
pub fn matching_host_keys(
    ssh_hosts: &[SshHostEntry],
    saved_profiles: &[SavedHostProfile],
    files: &[String],
    root_file: Option<&str>,
    needle: &str,
) -> Option<HashSet<String>> {
    if needle.is_empty() {
        return None;
    }
    Some(
        group_managed_hosts(ssh_hosts, saved_profiles, files, root_file, needle)
            .iter()
            .flat_map(|group| group.hosts.iter().map(managed_host_key))
            .collect(),
    )
}

/// What the tab shows: one kind or all (`None`), and the search's matches.
#[derive(Clone, Copy, Debug, Default)]
pub struct HostsFilter<'a> {
    pub kind: Option<HostKind>,
    pub matching: Option<&'a HashSet<String>>,
}

impl HostsFilter<'_> {
    pub fn shows(&self, host: &ManagedHost) -> bool {
        self.kind.is_none_or(|kind| managed_host_kind(host) == kind)
            && self
                .matching
                .is_none_or(|matching| matching.contains(&managed_host_key(host)))
    }

    /// While filtering, the order on screen is not the hosts' whole order, so
    /// nothing may be dropped into it.
    pub fn is_filtering(&self) -> bool {
        self.kind.is_some() || self.matching.is_some()
    }
}

/// How many hosts there are of each kind, for the kind filters: only the kinds
/// in use, in the filters' order.
pub fn host_kind_counts(hosts: &[ManagedHost]) -> Vec<(HostKind, usize)> {
    HOST_KINDS
        .into_iter()
        .map(|kind| {
            let count = hosts
                .iter()
                .filter(|host| managed_host_kind(host) == kind)
                .count();
            (kind, count)
        })
        .filter(|&(_, count)| count > 0)
        .collect()
}

/// The kind filter after a click on a kind's chip: a second click shows all again.
pub fn toggle_kind_filter(current: Option<HostKind>, clicked: HostKind) -> Option<HostKind> {
    (current != Some(clicked)).then_some(clicked)
}

/// The kind filter that stays in force. A kind whose last host is gone must
/// not keep hiding everything.
pub fn settled_kind_filter(
    current: Option<HostKind>,
    counts: &[(HostKind, usize)],
) -> Option<HostKind> {
    current.filter(|kind| counts.iter().any(|(entry, _)| entry == kind))
}

/// A section with the hosts the filter shows.
#[derive(Clone, Debug, PartialEq)]
pub struct ShownSection<'a> {
    pub section: &'a HostSection,
    pub hosts: Vec<&'a ManagedHost>,
}

pub fn shown_sections<'a>(
    sections: &'a [HostSection],
    filter: &HostsFilter<'_>,
) -> Vec<ShownSection<'a>> {
    sections
        .iter()
        .map(|section| ShownSection {
            section,
            hosts: section
                .hosts
                .iter()
                .filter(|host| filter.shows(host))
                .collect(),
        })
        .collect()
}

/// The sections drawn: those with a host to show and, mid-drag, every folder,
/// the empty ones included, as somewhere to drop.
pub fn rendered_sections<'s, 'a>(
    shown: &'s [ShownSection<'a>],
    dragging_here: bool,
) -> Vec<&'s ShownSection<'a>> {
    shown
        .iter()
        .filter(|entry| {
            !entry.hosts.is_empty()
                || (dragging_here && entry.section.kind == HostSectionKind::Folder)
        })
        .collect()
}

/// The keys of the shown hosts in the order on screen, while arranged by folder.
pub fn arranged_host_keys(shown: &[ShownSection<'_>]) -> Vec<String> {
    shown
        .iter()
        .flat_map(|entry| entry.hosts.iter().map(|host| managed_host_key(host)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hosts::test_support::{ROOT, ssh_host_with};
    use crate::hosts::tree::{BuildOptions, build_host_tree};
    use crate::model::{HostMetadata, SavedHostKind, SavedHostSessionProfile, TelnetProfile};

    fn sections() -> Vec<HostSection> {
        let hosts = [
            ssh_host_with("web-01", Some("Production/Web"), Some(0)),
            ssh_host_with("web-02", Some("Production/Web"), Some(1)),
            ssh_host_with("web-03", Some("Production/Web"), Some(2)),
            ssh_host_with("bastion", Some("Production"), None),
            ssh_host_with("loose-a", None, None),
            ssh_host_with("loose-b", None, None),
        ];
        let groups = group_managed_hosts(&hosts, &[], &[ROOT.to_string()], Some(ROOT), "");
        let known = ["Lab".to_string()];
        host_sections(&build_host_tree(
            &groups,
            &BuildOptions {
                known_folders: &known,
                folder_order: None,
            },
        ))
    }

    fn by_label<'a>(sections: &'a [HostSection], label: &str) -> &'a HostSection {
        sections
            .iter()
            .find(|section| section.label == label)
            .unwrap()
    }

    fn telnet(name: &str) -> ManagedHost {
        ManagedHost::profile(SavedHostProfile {
            id: name.into(),
            kind: SavedHostKind::Telnet,
            name: name.into(),
            profile: SavedHostSessionProfile::Telnet(TelnetProfile {
                profile_id: None,
                host: format!("{name}.example.test"),
                port: 23,
            }),
            metadata: HostMetadata::default(),
            created_at: String::new(),
            updated_at: String::new(),
        })
    }

    #[test]
    fn lists_every_folder_depth_first_then_the_file_groups_with_only_their_own_hosts() {
        let sections = sections();
        let summary: Vec<(&str, usize)> = sections
            .iter()
            .map(|section| (section.label.as_str(), section.hosts.len()))
            .collect();
        assert_eq!(
            summary,
            [
                ("Lab", 0),
                ("Production", 1),
                ("Production / Web", 3),
                ("Ungrouped", 2)
            ]
        );
        let web = by_label(&sections, "Production / Web");
        assert_eq!(web.kind, HostSectionKind::Folder);
        assert_eq!(web.path.as_deref(), Some("Production/Web"));
        assert_eq!(web.depth, 1);
        let ungrouped = by_label(&sections, "Ungrouped");
        assert_eq!(ungrouped.kind, HostSectionKind::File);
        assert_eq!(ungrouped.path, None);
    }

    #[test]
    fn a_search_keeps_only_the_hosts_it_finds_and_the_sections_holding_them() {
        let sections = sections();
        let hosts: Vec<SshHostEntry> = sections
            .iter()
            .flat_map(|section| &section.hosts)
            .filter_map(|host| match host {
                ManagedHost::Ssh(entry) => Some((**entry).clone()),
                ManagedHost::Profile(_) => None,
            })
            .collect();
        let needle = normalize_hosts_query("  WEB-0 ");
        assert_eq!(needle, "web-0");
        let matching = matching_host_keys(&hosts, &[], &[ROOT.to_string()], Some(ROOT), &needle);
        let filter = HostsFilter {
            kind: None,
            matching: matching.as_ref(),
        };
        assert!(filter.is_filtering());
        let shown = shown_sections(&sections, &filter);
        assert_eq!(
            arranged_host_keys(&shown),
            ["ssh:web-01", "ssh:web-02", "ssh:web-03"]
        );
        let labels = |rendered: Vec<&ShownSection<'_>>| -> Vec<String> {
            rendered
                .iter()
                .map(|entry| entry.section.label.clone())
                .collect()
        };
        assert_eq!(
            labels(rendered_sections(&shown, false)),
            ["Production / Web"]
        );
        assert_eq!(
            labels(rendered_sections(&shown, true)),
            ["Lab", "Production", "Production / Web"]
        );
        assert_eq!(
            matching_host_keys(&hosts, &[], &[ROOT.to_string()], Some(ROOT), ""),
            None
        );
    }

    #[test]
    fn the_kind_filters_count_the_kinds_in_use_and_let_go_of_a_kind_that_is_gone() {
        let hosts = [
            telnet("console-1"),
            ManagedHost::ssh(ssh_host_with("web", None, None)),
            telnet("console-2"),
        ];
        let counts = host_kind_counts(&hosts);
        assert_eq!(counts, [(HostKind::Ssh, 1), (HostKind::Telnet, 2)]);

        let telnet_only = HostsFilter {
            kind: Some(HostKind::Telnet),
            matching: None,
        };
        let shown: Vec<&str> = hosts
            .iter()
            .filter(|host| telnet_only.shows(host))
            .map(ManagedHost::display_name)
            .collect();
        assert_eq!(shown, ["console-1", "console-2"]);
        assert!(!HostsFilter::default().is_filtering());

        assert_eq!(toggle_kind_filter(None, HostKind::Ssh), Some(HostKind::Ssh));
        assert_eq!(toggle_kind_filter(Some(HostKind::Ssh), HostKind::Ssh), None);
        assert_eq!(
            toggle_kind_filter(Some(HostKind::Ssh), HostKind::Telnet),
            Some(HostKind::Telnet)
        );
        assert_eq!(
            settled_kind_filter(Some(HostKind::Telnet), &counts),
            Some(HostKind::Telnet)
        );
        assert_eq!(settled_kind_filter(Some(HostKind::Rdp), &counts), None);
    }

    const WEB: &str = "folder:production/web";

    fn dragged(entries: &[(&str, &str)]) -> DragSource {
        DragSource::Host {
            hosts: entries
                .iter()
                .map(
                    |(alias, parent_key)| crate::sidebar::tree_dnd::DraggedHost {
                        host_key: format!("ssh:{alias}"),
                        parent_key: parent_key.to_string(),
                    },
                )
                .collect(),
        }
    }

    fn target(section_key: &str, before_key: Option<&str>) -> SectionDropTarget {
        SectionDropTarget {
            section_key: section_key.into(),
            before_key: before_key.map(Into::into),
        }
    }

    fn keys(keys: &[&str]) -> Vec<String> {
        keys.iter().map(|key| key.to_string()).collect()
    }

    #[test]
    fn a_folder_section_takes_any_host() {
        let sections = sections();
        let ungrouped = by_label(&sections, "Ungrouped");
        assert!(can_drop_on_section(
            &dragged(&[("loose-a", &ungrouped.key)]),
            by_label(&sections, "Lab")
        ));
    }

    #[test]
    fn an_ssh_config_file_group_takes_only_its_own_hosts_back() {
        let sections = sections();
        let ungrouped = by_label(&sections, "Ungrouped");
        assert!(can_drop_on_section(
            &dragged(&[("loose-a", &ungrouped.key)]),
            ungrouped
        ));
        assert!(!can_drop_on_section(
            &dragged(&[("web-01", WEB)]),
            ungrouped
        ));
    }

    #[test]
    fn a_section_takes_no_folders() {
        let sections = sections();
        let folder = DragSource::Folder {
            folder_key: "folder:lab".into(),
            path: "Lab".into(),
        };
        assert!(!can_drop_on_section(
            &folder,
            by_label(&sections, "Production")
        ));
    }

    #[test]
    fn a_drop_reorders_within_a_folder_without_touching_the_folder() {
        let sections = sections();
        let web = by_label(&sections, "Production / Web");
        let plan = plan_section_drop(
            &dragged(&[("web-03", WEB)]),
            web,
            &target(WEB, Some("ssh:web-01")),
        );
        assert_eq!(
            plan,
            Some(SectionDropPlan {
                host_keys: keys(&["ssh:web-03"]),
                path: None,
                order: keys(&["ssh:web-03", "ssh:web-01", "ssh:web-02"]),
            })
        );
    }

    #[test]
    fn a_drop_writes_nothing_when_a_host_is_let_go_where_it_already_is() {
        let sections = sections();
        let web = by_label(&sections, "Production / Web");
        let web_02 = dragged(&[("web-02", WEB)]);
        assert_eq!(
            plan_section_drop(&web_02, web, &target(WEB, Some("ssh:web-03"))),
            None
        );
        assert_eq!(
            plan_section_drop(&web_02, web, &target(WEB, Some("ssh:web-02"))),
            None
        );
        assert_eq!(
            plan_section_drop(&dragged(&[("web-03", WEB)]), web, &target(WEB, None)),
            None
        );
    }

    #[test]
    fn a_drop_files_hosts_from_elsewhere_in_the_folder_at_the_spot_they_were_dropped() {
        let sections = sections();
        let web = by_label(&sections, "Production / Web");
        let plan = plan_section_drop(
            &dragged(&[("bastion", "folder:production")]),
            web,
            &target(WEB, Some("ssh:web-02")),
        );
        assert_eq!(
            plan,
            Some(SectionDropPlan {
                host_keys: keys(&["ssh:bastion"]),
                path: Some("Production/Web".into()),
                order: keys(&["ssh:web-01", "ssh:bastion", "ssh:web-02", "ssh:web-03"]),
            })
        );
    }

    #[test]
    fn a_drop_appends_at_the_end_of_a_folder_when_no_host_is_named() {
        let sections = sections();
        let lab = by_label(&sections, "Lab");
        let plan = plan_section_drop(
            &dragged(&[("web-01", WEB), ("bastion", "folder:production")]),
            lab,
            &target(&lab.key, None),
        );
        assert_eq!(
            plan,
            Some(SectionDropPlan {
                host_keys: keys(&["ssh:web-01", "ssh:bastion"]),
                path: Some("Lab".into()),
                order: keys(&["ssh:web-01", "ssh:bastion"]),
            })
        );
    }

    #[test]
    fn a_drop_keeps_a_selection_together_and_lands_it_before_the_next_host_that_stays() {
        let sections = sections();
        let web = by_label(&sections, "Production / Web");
        let plan = plan_section_drop(
            &dragged(&[("web-01", WEB), ("web-02", WEB)]),
            web,
            &target(WEB, None),
        );
        assert_eq!(
            plan.map(|plan| plan.order),
            Some(keys(&["ssh:web-03", "ssh:web-01", "ssh:web-02"]))
        );
        // Dropped on one of its own: the line is drawn before the next host not being dragged.
        let plan = plan_section_drop(
            &dragged(&[("web-01", WEB), ("web-03", WEB)]),
            web,
            &target(WEB, Some("ssh:web-01")),
        );
        assert_eq!(
            plan.map(|plan| plan.order),
            Some(keys(&["ssh:web-01", "ssh:web-03", "ssh:web-02"]))
        );
    }

    #[test]
    fn a_drop_refuses_what_the_section_does_not_take() {
        let sections = sections();
        let ungrouped = by_label(&sections, "Ungrouped");
        assert_eq!(
            plan_section_drop(
                &dragged(&[("web-01", WEB)]),
                ungrouped,
                &target(&ungrouped.key, None)
            ),
            None
        );
    }

    #[test]
    fn two_drop_targets_differ_by_their_section_and_the_host_the_drop_lands_before() {
        let none: Option<SectionDropTarget> = None;
        assert_eq!(none, None);
        assert_ne!(Some(target(WEB, None)), none);
        assert_eq!(target(WEB, Some("a")), target(WEB, Some("a")));
        assert_ne!(target(WEB, Some("a")), target(WEB, None));
    }
}
