//! Hosts dragged out of the sidebar or the hosts tab and dropped on a pane:
//! open a session for each one there, in the order they were picked up.
//! Port of `client/src/host-drop.ts`. The stores of the TypeScript are plain
//! values here, so the window hands in what it has: the tabs, the drag, and
//! how a host is connected.

use std::collections::HashMap;

use crate::hosts::managed::{ManagedHost, managed_host_key};
use crate::sidebar::host_drag::HostDragState;
use crate::sidebar::tree_dnd::DragSource;
use crate::state::canvas_drop::CanvasDrag;
use crate::state::tabs::TabsState;
use crate::state::workspace_layout::{DropZone, PaneDirection};

/// `openDraggedHosts`: the drag ends, and each host of it that `hosts` still lists
/// opens in the pane. With `beside`, a tab, the first is shown to the right of that tab and
/// each of the others to the right of the one before it.
///
/// `connect` is `connectManagedHost(host, undefined, { inTab: true })`: it opens the host
/// in a tab, a page that asks for the browser too, and gives the tab's id, or '' when nothing
/// opened.
pub fn open_dragged_hosts(
    tabs: &mut TabsState,
    drag: &mut HostDragState,
    pane_id: &str,
    hosts: &[ManagedHost],
    beside: Option<&str>,
    mut connect: impl FnMut(&mut TabsState, &ManagedHost) -> String,
) {
    let Some(DragSource::Host { hosts: dragged }) = drag.source.take() else {
        return;
    };
    let by_key: HashMap<String, &ManagedHost> = hosts
        .iter()
        .map(|host| (managed_host_key(host), host))
        .collect();
    tabs.focus_pane(pane_id);
    tabs.stop_tiling();
    let mut beside = beside.filter(|id| !id.is_empty()).map(str::to_owned);
    for dragged in &dragged {
        let Some(host) = by_key.get(&dragged.host_key) else {
            continue;
        };
        let id = connect(tabs, host);
        if let Some(source) = &beside
            && !id.is_empty()
        {
            tabs.show_beside(&id, PaneDirection::Right, Some(source), None);
            beside = Some(id);
        }
    }
}

/// Whether what is dragged is left to the hosts tab it is over, which files
/// hosts in its folders and puts them in order. The sides of the window are
/// where one more tab view opens, over a hosts tab as well.
///
/// `leftToHostsTab` of `client/src/canvas-drop.ts`, which the tests of `host-drop.ts`
/// cover. The TypeScript asks the element under the pointer whether it is inside a hosts
/// tab; here whoever knows what the pointer is over says so.
pub fn left_to_hosts_tab(drag: &CanvasDrag, zone: Option<&DropZone>, over_hosts_tab: bool) -> bool {
    *drag == CanvasDrag::Hosts && !matches!(zone, Some(DropZone::View { .. })) && over_hosts_tab
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::hosts::test_support::ssh_host;
    use crate::model::local_profile;
    use crate::sidebar::tree_dnd::DraggedHost;
    use crate::state::canvas_drop::RailDrag;
    use crate::state::session_actions::{LaunchGuard, connect_managed_host};
    use crate::state::tabs::{IdGen, TabArrangement};
    use crate::state::workspace_layout::{LayoutRect, PaneNode, ViewSide, panes_in_order};

    /// The window every test starts with: the one empty pane `pane-test`, and nothing dragged.
    fn store() -> (TabsState, HostDragState) {
        (
            TabsState::with_pane("pane-test", IdGen::sequential()),
            HostDragState::default(),
        )
    }

    fn router() -> ManagedHost {
        ManagedHost::ssh(ssh_host("router", None))
    }

    fn picked_up(host: &ManagedHost) -> Option<DragSource> {
        Some(DragSource::Host {
            hosts: vec![DraggedHost {
                host_key: managed_host_key(host),
                parent_key: String::new(),
            }],
        })
    }

    /// `openDraggedHosts` with the app's own way of connecting a host.
    fn drop_hosts(
        tabs: &mut TabsState,
        drag: &mut HostDragState,
        pane_id: &str,
        hosts: &[ManagedHost],
        beside: Option<&str>,
    ) {
        let mut guard = LaunchGuard::default();
        open_dragged_hosts(tabs, drag, pane_id, hosts, beside, |tabs, host| {
            connect_managed_host(tabs, &mut guard, host, None, Instant::now())
        });
    }

    fn pane_ids(root: &PaneNode) -> Vec<String> {
        panes_in_order(root)
            .into_iter()
            .map(|pane| pane.id.clone())
            .collect()
    }

    // describe: hosts dragged over the hosts tab

    fn middle() -> DropZone {
        DropZone::Center {
            pane_id: "pane-test".into(),
            rect: LayoutRect::FULL,
        }
    }

    #[test]
    fn are_filed_and_put_in_order_there_and_open_a_session_over_any_other_pane() {
        assert!(left_to_hosts_tab(&CanvasDrag::Hosts, Some(&middle()), true));
        assert!(!left_to_hosts_tab(
            &CanvasDrag::Hosts,
            Some(&middle()),
            false
        ));
    }

    #[test]
    fn open_a_tab_view_at_the_side_of_the_window_all_the_same() {
        let side = DropZone::View {
            side: ViewSide::Left,
            rect: LayoutRect::FULL,
        };
        assert!(!left_to_hosts_tab(&CanvasDrag::Hosts, Some(&side), true));
    }

    #[test]
    fn are_the_only_thing_it_keeps_from_the_canvas() {
        let monitor = CanvasDrag::Rail(RailDrag::Monitor);
        assert!(!left_to_hosts_tab(&monitor, Some(&middle()), true));
    }

    // describe: hosts dropped on a pane

    #[test]
    fn opens_a_host_beside_a_background_tab_without_disturbing_the_current_split() {
        let (mut tabs, mut drag) = store();
        tabs.set_grouped(true);
        let background = tabs.open(local_profile(), "Logs");
        let a = tabs.open(local_profile(), "One");
        let b = tabs.open(local_profile(), "Two");
        tabs.show_beside(&b, PaneDirection::Down, Some(&a), None);
        let first_split = tabs.root.clone();
        let router = router();
        drag.set_source(picked_up(&router));

        let pane_id = tabs.active_pane_id.clone();
        drop_hosts(&mut tabs, &mut drag, &pane_id, &[router], Some(&background));

        let last = tabs.tabs.last().expect("the tab of the host").clone();
        assert_eq!(last.title, "router");
        let on_screen: Vec<Option<String>> = panes_in_order(&tabs.root)
            .into_iter()
            .map(|pane| pane.active_tab_id.clone())
            .collect();
        assert_eq!(on_screen, [Some(background), Some(last.id)]);
        tabs.activate(&a);
        assert_eq!(tabs.root, first_split);
    }

    #[test]
    fn open_in_that_pane_and_end_tiling_leaving_the_grid_as_it_is() {
        let (mut tabs, mut drag) = store();
        for title in ["One", "Two", "Three"] {
            tabs.open(local_profile(), title);
        }
        tabs.arrange_tabs(TabArrangement::Columns);
        let root = tabs.root.clone();
        let pane_id = tabs.tabs[0].pane_id.clone();
        let router = router();
        drag.set_source(picked_up(&router));

        drop_hosts(&mut tabs, &mut drag, &pane_id, &[router], None);

        assert_eq!(tabs.tiling, None);
        assert_eq!(pane_ids(&tabs.root), pane_ids(&root));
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
    fn open_in_the_order_they_were_picked_up_leaving_out_the_ones_that_are_gone() {
        let (mut tabs, mut drag) = store();
        let hosts = [router(), ManagedHost::ssh(ssh_host("switch", None))];
        drag.set_source(Some(DragSource::Host {
            hosts: ["ssh:switch", "ssh:deleted", "ssh:router"]
                .map(|host_key| DraggedHost {
                    host_key: host_key.into(),
                    parent_key: String::new(),
                })
                .to_vec(),
        }));

        drop_hosts(&mut tabs, &mut drag, "pane-test", &hosts, None);

        let titles: Vec<&str> = tabs.tabs.iter().map(|tab| tab.title.as_str()).collect();
        assert_eq!(titles, ["switch", "router"]);
    }

    #[test]
    fn end_the_drag_of_a_folder_without_opening_anything() {
        let (mut tabs, mut drag) = store();
        drag.set_source(Some(DragSource::Folder {
            folder_key: "folder:lab".into(),
            path: "Lab".into(),
        }));

        drop_hosts(&mut tabs, &mut drag, "pane-test", &[router()], None);

        assert!(tabs.tabs.is_empty());
        assert_eq!(drag.source, None);
    }
}
