//! What is being dragged, for every place that lists hosts. Port of
//! `client/src/state/host-drag.ts` and `client/src/host-drop.ts`.
//!
//! The sidebar tree and the hosts tab each start drags and each take drops, so
//! the source lives here rather than in either of them: a card picked up in the
//! tab can then be dropped on a folder in the sidebar, and the other way round,
//! and either can be dropped on a tab strip.

use crate::hosts::ManagedHost;
use crate::hosts::managed::managed_host_key;
use crate::sidebar::tree_dnd::DragSource;
use crate::state::tabs::TabsState;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostDrag {
    pub source: Option<DragSource>,
}

impl HostDrag {
    /// Hosts are in the air (a folder drag does not count).
    pub fn dragging_hosts(&self) -> bool {
        matches!(self.source, Some(DragSource::Host { .. }))
    }

    /// The keys of the dragged hosts, for dimming them where they are listed.
    pub fn dragged_host_keys(&self) -> Vec<&str> {
        match &self.source {
            Some(DragSource::Host { hosts }) => {
                hosts.iter().map(|host| host.host_key.as_str()).collect()
            }
            _ => Vec::new(),
        }
    }
}

/// Hosts dragged out of the sidebar or the hosts tab and dropped on a pane
/// (`openDraggedHosts`): the drag ends, the pane takes the focus and tiling
/// ends; returns the hosts to open there, in the order they were picked up.
pub fn open_dragged_hosts(
    drag: &mut HostDrag,
    tabs: &mut TabsState,
    pane_id: &str,
    hosts: &[ManagedHost],
) -> Vec<ManagedHost> {
    let Some(DragSource::Host { hosts: dragged }) = drag.source.take() else {
        return Vec::new();
    };
    tabs.focus_pane(pane_id);
    tabs.stop_tiling();
    dragged
        .iter()
        .filter_map(|dragged| {
            hosts
                .iter()
                .find(|host| managed_host_key(host) == dragged.host_key)
                .cloned()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::hosts::test_support::ssh_host;
    use crate::model::local_profile;
    use crate::sidebar::tree_dnd::DraggedHost;
    use crate::state::session_actions::{LaunchGuard, connect_managed_host};
    use crate::state::tabs::{IdGen, TabArrangement};
    use crate::state::workspace_layout::panes_in_order;

    #[test]
    fn hosts_dropped_on_a_pane_open_there_and_end_tiling_leaving_the_grid_as_it_is() {
        let mut tabs = TabsState::with_pane("pane-test", IdGen::sequential());
        for title in ["One", "Two", "Three"] {
            tabs.open(local_profile(), title);
        }
        tabs.arrange_tabs(TabArrangement::Columns);
        let pane_ids = |tabs: &TabsState| -> Vec<String> {
            panes_in_order(&tabs.root)
                .iter()
                .map(|pane| pane.id.clone())
                .collect()
        };
        let before = pane_ids(&tabs);
        let pane_id = tabs.tabs[0].pane_id.clone();
        let router = ManagedHost::ssh(ssh_host("router", None));
        let mut drag = HostDrag {
            source: Some(DragSource::Host {
                hosts: vec![DraggedHost {
                    host_key: managed_host_key(&router),
                    parent_key: String::new(),
                }],
            }),
        };

        let opened = open_dragged_hosts(&mut drag, &mut tabs, &pane_id, &[router]);
        let mut guard = LaunchGuard::default();
        for host in &opened {
            connect_managed_host(&mut tabs, &mut guard, host, None, Instant::now());
        }

        assert_eq!(tabs.tiling, None);
        assert_eq!(pane_ids(&tabs), before);
        let titles: Vec<&str> = tabs
            .tabs
            .iter()
            .filter(|tab| tab.pane_id == pane_id)
            .map(|tab| tab.title.as_str())
            .collect();
        assert_eq!(titles, ["One", "router"]);
        assert_eq!(drag.source, None);
    }

    #[test]
    fn a_folder_dropped_on_a_pane_opens_nothing() {
        let mut tabs = TabsState::with_pane("pane-test", IdGen::sequential());
        let mut drag = HostDrag {
            source: Some(DragSource::Folder {
                folder_key: "folder:lab".into(),
                path: "Lab".into(),
            }),
        };
        assert!(!drag.dragging_hosts());
        assert!(open_dragged_hosts(&mut drag, &mut tabs, "pane-test", &[]).is_empty());
        assert_eq!(drag.source, None);
        assert!(tabs.tabs.is_empty());
    }
}
