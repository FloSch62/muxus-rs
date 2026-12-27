//! The hosts tab lays the folder tree out flat: one section per folder, in the
//! tree's own order, each holding the hosts filed directly in it. Kept free of
//! the UI, with the rules for dragging hosts between and within sections.
//! Port of `client/src/host-sections.ts`.

use std::collections::HashSet;

use crate::hosts::managed::{ManagedHost, managed_host_key};
use crate::hosts::organization::{DropEdge, host_order_after_drop};
use crate::hosts::tree::{
    ContainerRef, FOLDER_SEPARATOR, HostTree, TreeChild, UNFILED_KEY, UNPLACED_KEY,
};
use crate::sidebar::tree_dnd::DragSource;

/// What is behind a section: a folder, or an ssh_config file group.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SectionKind {
    Folder,
    File,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HostSection {
    /// The key of the folder or ssh_config file group behind the section.
    pub key: String,
    pub kind: SectionKind,
    /// The folder path; '' for the hosts that are in no folder, and absent for an
    /// ssh_config file group, which nothing can be moved into.
    pub path: Option<String>,
    /// `Production / Web`, or the file group's own label.
    pub label: String,
    /// Hint for the heading, such as the ssh_config file a group comes from.
    pub tooltip: Option<String>,
    pub depth: usize,
    /// Shown without a heading: the hosts that are in no folder.
    pub headless: bool,
    /// The hosts filed directly in the folder, in the sidebar's order.
    pub hosts: Vec<ManagedHost>,
    /// A folder nothing is filed in, not even another folder.
    pub empty: bool,
}

/// Every folder and file group of a tree, depth-first, as the sidebar orders them.
pub fn host_sections(tree: &HostTree) -> Vec<HostSection> {
    fn walk(tree: &HostTree, container: ContainerRef, sections: &mut Vec<HostSection>) {
        let id = match container {
            ContainerRef::Folder(id) => id,
            ContainerRef::File(index) => {
                let node = &tree.file_groups[index];
                sections.push(HostSection {
                    key: node.key.clone(),
                    kind: SectionKind::File,
                    path: (node.key == UNFILED_KEY).then(String::new),
                    label: node.label.clone(),
                    tooltip: node.tooltip.clone(),
                    depth: 0,
                    headless: node.headless,
                    hosts: node
                        .children
                        .iter()
                        .map(|child| child.host.clone())
                        .collect(),
                    empty: false,
                });
                return;
            }
        };
        let node = &tree.folders[id];
        sections.push(HostSection {
            key: node.key.clone(),
            kind: SectionKind::Folder,
            path: Some(node.path.clone()),
            label: node.path.replace(FOLDER_SEPARATOR, " / "),
            tooltip: None,
            depth: node.depth,
            headless: false,
            hosts: node
                .children
                .iter()
                .filter_map(|child| match child {
                    TreeChild::Host(node) => Some(node.host.clone()),
                    TreeChild::Folder(_) => None,
                })
                .collect(),
            empty: node.children.is_empty(),
        });
        for child in &node.children {
            if let TreeChild::Folder(child) = child {
                walk(tree, ContainerRef::Folder(*child), sections);
            }
        }
    }
    let mut sections = Vec::new();
    for &root in &tree.roots {
        walk(tree, root, &mut sections);
    }
    sections
}

/// Where a drop lands: in a section, before one of its hosts or at its end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SectionDropTarget {
    pub section_key: String,
    pub before_key: Option<String>,
}

pub fn same_section_target(a: Option<&SectionDropTarget>, b: Option<&SectionDropTarget>) -> bool {
    a == b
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
    // The distributions not placed yet have no order: one is placed by being dropped elsewhere.
    if section.key == UNPLACED_KEY {
        return false;
    }
    // Among the hosts that are in no folder is where one leaves its folder for.
    if section.kind == SectionKind::Folder || section.path.is_some() {
        return true;
    }
    hosts.iter().all(|host| host.parent_key == section.key)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SectionDropPlan {
    pub host_keys: Vec<String>,
    /// The folder the hosts move into; absent when only their order changes.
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
    let DragSource::Host { hosts } = source else {
        return None;
    };
    if !can_drop_on_section(source, section) {
        return None;
    }
    let host_keys: Vec<String> = hosts.iter().map(|host| host.host_key.clone()).collect();
    // A host cannot be placed before itself; it lands where the next one not
    // being dragged is, which is what the insertion line shows.
    let dragged: HashSet<&str> = host_keys.iter().map(String::as_str).collect();
    let current: Vec<String> = section.hosts.iter().map(managed_host_key).collect();
    let mut before_key = target.before_key.as_deref();
    if let Some(key) = before_key
        && dragged.contains(key)
    {
        let after = current
            .iter()
            .position(|candidate| candidate == key)
            .map_or(0, |index| index + 1);
        before_key = current[after..]
            .iter()
            .map(String::as_str)
            .find(|candidate| !dragged.contains(candidate));
    }
    let order = host_order_after_drop(&current, &host_keys, before_key, DropEdge::Before);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hosts::managed::group_managed_hosts;
    use crate::hosts::test_support::{ROOT, ssh_host, ssh_host_with};
    use crate::hosts::tree::{BuildOptions, build_host_tree};
    use crate::model::SshHostEntry;
    use crate::sidebar::tree_dnd::DraggedHost;

    const WEB: &str = "folder:production/web";

    fn sections_of(hosts: &[SshHostEntry], known_folders: &[&str]) -> Vec<HostSection> {
        let known_folders: Vec<String> =
            known_folders.iter().map(|path| path.to_string()).collect();
        host_sections(&build_host_tree(
            &group_managed_hosts(hosts, &[], &[ROOT.into()], Some(ROOT), ""),
            &BuildOptions {
                known_folders: &known_folders,
                ..Default::default()
            },
        ))
    }

    fn sections() -> Vec<HostSection> {
        sections_of(
            &[
                ssh_host_with("web-01", Some("Production/Web"), Some(0)),
                ssh_host_with("web-02", Some("Production/Web"), Some(1)),
                ssh_host_with("web-03", Some("Production/Web"), Some(2)),
                ssh_host("bastion", Some("Production")),
                ssh_host("loose-a", None),
                ssh_host("loose-b", None),
            ],
            &["Lab"],
        )
    }

    fn by_label(label: &str) -> HostSection {
        sections()
            .into_iter()
            .find(|section| section.label == label)
            .unwrap_or_else(|| panic!("no section {label}"))
    }

    fn hosts(entries: &[(&str, &str)]) -> DragSource {
        DragSource::Host {
            hosts: entries
                .iter()
                .map(|(alias, parent_key)| DraggedHost {
                    host_key: format!("ssh:{alias}"),
                    parent_key: parent_key.to_string(),
                })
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

    // describe: the sections of the hosts tab

    #[test]
    fn lists_every_folder_depth_first_then_the_file_groups_with_only_their_own_hosts() {
        let listed: Vec<(String, usize)> = sections()
            .into_iter()
            .map(|section| (section.label, section.hosts.len()))
            .collect();
        assert_eq!(
            listed,
            [
                ("Lab".to_string(), 0),
                ("Production".to_string(), 1),
                ("Production / Web".to_string(), 3),
                ("Ungrouped".to_string(), 2),
            ]
        );
        let web = by_label("Production / Web");
        assert_eq!(
            (web.kind, web.path.as_deref(), web.depth),
            (SectionKind::Folder, Some("Production/Web"), 1)
        );
        assert_eq!(by_label("Ungrouped").kind, SectionKind::File);
        assert_eq!(by_label("Ungrouped").path, None);
    }

    #[test]
    fn tells_a_folder_nothing_is_in_from_one_that_holds_only_folders() {
        let listed: Vec<(String, bool)> =
            sections_of(&[ssh_host("web-01", Some("Production/Web"))], &["Staging"])
                .into_iter()
                .take(3)
                .map(|section| (section.label, section.empty))
                .collect();
        assert_eq!(
            listed,
            [
                ("Production".to_string(), false),
                ("Production / Web".to_string(), false),
                ("Staging".to_string(), true),
            ]
        );
    }

    #[test]
    fn gives_the_hosts_that_are_in_no_folder_an_empty_path() {
        let groups = group_managed_hosts(
            &[
                ssh_host("web-01", Some("Production")),
                ssh_host("loose", None),
            ],
            &[],
            &[ROOT.into()],
            Some(ROOT),
            "",
        );
        let merged = host_sections(&build_host_tree(
            &groups,
            &BuildOptions {
                file_groups: crate::hosts::tree::FileGroups::Merged,
                ..Default::default()
            },
        ));
        let unfiled = merged.last().expect("the hosts in no folder");
        assert_eq!(
            (
                unfiled.key.as_str(),
                unfiled.kind,
                unfiled.path.as_deref(),
                unfiled.headless
            ),
            (UNFILED_KEY, SectionKind::File, Some(""), true)
        );
        // Any host can leave its folder for there.
        assert!(can_drop_on_section(
            &hosts(&[("web-01", "folder:production")]),
            unfiled
        ));
    }

    // describe: what a section takes

    #[test]
    fn lets_any_host_be_filed_in_a_folder() {
        let ungrouped = by_label("Ungrouped");
        assert!(can_drop_on_section(
            &hosts(&[("loose-a", ungrouped.key.as_str())]),
            &by_label("Lab")
        ));
    }

    #[test]
    fn gives_an_ssh_config_file_group_only_its_own_hosts_back() {
        let ungrouped = by_label("Ungrouped");
        assert!(can_drop_on_section(
            &hosts(&[("loose-a", ungrouped.key.as_str())]),
            &ungrouped
        ));
        assert!(!can_drop_on_section(&hosts(&[("web-01", WEB)]), &ungrouped));
    }

    #[test]
    fn takes_no_folders() {
        let folder = DragSource::Folder {
            folder_key: "folder:lab".into(),
            path: "Lab".into(),
        };
        assert!(!can_drop_on_section(&folder, &by_label("Production")));
    }

    // describe: planning a drop

    fn web() -> HostSection {
        by_label("Production / Web")
    }

    #[test]
    fn reorders_within_a_folder_without_touching_the_folder() {
        let plan = plan_section_drop(
            &hosts(&[("web-03", WEB)]),
            &web(),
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
    fn writes_nothing_when_a_host_is_let_go_where_it_already_is() {
        let web = web();
        let dropped = |alias: &str, before_key: Option<&str>| {
            plan_section_drop(&hosts(&[(alias, WEB)]), &web, &target(WEB, before_key))
        };
        assert_eq!(dropped("web-02", Some("ssh:web-03")), None);
        assert_eq!(dropped("web-02", Some("ssh:web-02")), None);
        assert_eq!(dropped("web-03", None), None);
    }

    #[test]
    fn files_hosts_from_elsewhere_in_the_folder_at_the_spot_they_were_dropped() {
        let plan = plan_section_drop(
            &hosts(&[("bastion", "folder:production")]),
            &web(),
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
    fn appends_at_the_end_of_a_folder_when_no_host_is_named() {
        let lab = by_label("Lab");
        let plan = plan_section_drop(
            &hosts(&[("web-01", WEB), ("bastion", "folder:production")]),
            &lab,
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
    fn keeps_a_selection_together_and_lands_it_before_the_next_host_that_stays() {
        let plan = plan_section_drop(
            &hosts(&[("web-01", WEB), ("web-02", WEB)]),
            &web(),
            &target(WEB, None),
        );
        assert_eq!(
            plan.map(|plan| plan.order),
            Some(keys(&["ssh:web-03", "ssh:web-01", "ssh:web-02"]))
        );
        // Dropped on one of its own: the line is drawn before the next host not being dragged.
        let plan = plan_section_drop(
            &hosts(&[("web-01", WEB), ("web-03", WEB)]),
            &web(),
            &target(WEB, Some("ssh:web-01")),
        );
        assert_eq!(
            plan.map(|plan| plan.order),
            Some(keys(&["ssh:web-01", "ssh:web-03", "ssh:web-02"]))
        );
    }

    #[test]
    fn refuses_what_the_section_does_not_take() {
        let ungrouped = by_label("Ungrouped");
        assert_eq!(
            plan_section_drop(
                &hosts(&[("web-01", WEB)]),
                &ungrouped,
                &target(&ungrouped.key, None)
            ),
            None
        );
    }

    // describe: telling two drop targets apart

    #[test]
    fn compares_the_section_and_the_host_the_drop_lands_before() {
        let (before_a, at_the_end) = (target(WEB, Some("a")), target(WEB, None));
        assert!(same_section_target(None, None));
        assert!(!same_section_target(Some(&at_the_end), None));
        assert!(same_section_target(
            Some(&before_a),
            Some(&target(WEB, Some("a")))
        ));
        assert!(!same_section_target(Some(&before_a), Some(&at_the_end)));
    }
}
