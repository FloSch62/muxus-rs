//! A window's layout as a saved workspace stores it: conversion between the
//! app's pane tree ([`crate::state::workspace_layout::WorkspaceLayout`]) and
//! the wire type the backend saves ([`WorkspaceLayoutV1`]), and the snapshot
//! the autosave compares (`currentSnapshot` in `workspace-persistence.ts`).

use std::collections::HashSet;

use muxus_core::api::{
    LayoutVersion1, SplitDirection as CoreSplit, WorkspaceConnectionRef as CoreConnection,
    WorkspaceConnectionSource, WorkspaceConnectionTab, WorkspaceLayoutV1, WorkspaceMultiExecGroup,
    WorkspaceNode as CoreNode, WorkspacePane, WorkspaceSplit, WorkspaceTabLayout as CoreTab,
    WorkspaceTerminalTab, WorkspaceTiling, WorkspaceViewKind, WorkspaceViewTab,
};

use crate::features::command_buttons::multi_exec::MultiExecState;
use crate::state::tabs::{TabView, TabsState};
use crate::state::workspace_layout::{
    PersistableTab, PersistableTerminalTab, PersistableViewTab, SplitDirection, Tiling,
    WorkspaceConnectionRef, WorkspaceLayout, WorkspaceNode, WorkspaceTabLayout,
    serialize_workspace,
};

fn connection_to_core(connection: &WorkspaceConnectionRef) -> CoreConnection {
    CoreConnection {
        source: if connection.source == "profile" {
            WorkspaceConnectionSource::Profile
        } else {
            WorkspaceConnectionSource::Openssh
        },
        id: connection.id.clone(),
    }
}

fn connection_from_core(connection: &CoreConnection) -> WorkspaceConnectionRef {
    WorkspaceConnectionRef {
        source: match connection.source {
            WorkspaceConnectionSource::Profile => "profile".into(),
            WorkspaceConnectionSource::Openssh => "openssh".into(),
        },
        id: connection.id.clone(),
    }
}

fn view_to_core(view: TabView) -> WorkspaceViewKind {
    match view {
        TabView::Monitor => WorkspaceViewKind::Monitor,
        TabView::Hosts => WorkspaceViewKind::Hosts,
    }
}

fn view_from_core(kind: WorkspaceViewKind) -> TabView {
    match kind {
        WorkspaceViewKind::Monitor => TabView::Monitor,
        WorkspaceViewKind::Hosts => TabView::Hosts,
    }
}

fn tiling_to_core(tiling: Tiling) -> WorkspaceTiling {
    match tiling {
        Tiling::Columns => WorkspaceTiling::Columns,
        Tiling::Rows => WorkspaceTiling::Rows,
    }
}

fn tiling_from_core(tiling: WorkspaceTiling) -> Tiling {
    match tiling {
        WorkspaceTiling::Columns => Tiling::Columns,
        WorkspaceTiling::Rows => Tiling::Rows,
    }
}

fn tab_to_core(tab: &WorkspaceTabLayout) -> CoreTab {
    match tab {
        WorkspaceTabLayout::Terminal {
            id,
            title,
            profile,
            cwd_hint,
            color,
            pinned,
            offer_reconnect,
        } => CoreTab::Terminal(WorkspaceTerminalTab {
            id: id.clone(),
            title: title.clone(),
            profile: (**profile).clone(),
            cwd_hint: cwd_hint.clone(),
            color: color.clone(),
            pinned: *pinned,
            offer_reconnect: *offer_reconnect,
        }),
        WorkspaceTabLayout::View {
            id,
            view,
            title,
            color,
            pinned,
        } => CoreTab::View(WorkspaceViewTab {
            id: id.clone(),
            kind: view_to_core(*view),
            title: title.clone(),
            color: color.clone(),
            pinned: *pinned,
        }),
        WorkspaceTabLayout::Sftp {
            id,
            title,
            connection,
            path,
        } => CoreTab::Sftp(WorkspaceConnectionTab {
            id: id.clone(),
            title: title.clone(),
            connection: connection_to_core(connection),
            path: path.clone(),
        }),
        WorkspaceTabLayout::Editor {
            id,
            title,
            connection,
            path,
        } => CoreTab::Editor(WorkspaceConnectionTab {
            id: id.clone(),
            title: title.clone(),
            connection: connection_to_core(connection),
            path: path.clone(),
        }),
    }
}

fn tab_from_core(tab: &CoreTab) -> WorkspaceTabLayout {
    match tab {
        CoreTab::Terminal(tab) => WorkspaceTabLayout::Terminal {
            id: tab.id.clone(),
            title: tab.title.clone(),
            profile: Box::new(tab.profile.clone()),
            cwd_hint: tab.cwd_hint.clone(),
            color: tab.color.clone(),
            pinned: tab.pinned,
            offer_reconnect: tab.offer_reconnect,
        },
        CoreTab::View(tab) => WorkspaceTabLayout::View {
            id: tab.id.clone(),
            view: view_from_core(tab.kind),
            title: tab.title.clone(),
            color: tab.color.clone(),
            pinned: tab.pinned,
        },
        CoreTab::Sftp(tab) => WorkspaceTabLayout::Sftp {
            id: tab.id.clone(),
            title: tab.title.clone(),
            connection: connection_from_core(&tab.connection),
            path: tab.path.clone(),
        },
        CoreTab::Editor(tab) => WorkspaceTabLayout::Editor {
            id: tab.id.clone(),
            title: tab.title.clone(),
            connection: connection_from_core(&tab.connection),
            path: tab.path.clone(),
        },
    }
}

fn node_to_core(node: &WorkspaceNode) -> CoreNode {
    match node {
        WorkspaceNode::Pane {
            id,
            tabs,
            active_tab_id,
        } => CoreNode::Pane(WorkspacePane {
            id: id.clone(),
            tabs: tabs.iter().map(tab_to_core).collect(),
            active_tab_id: active_tab_id.clone(),
        }),
        WorkspaceNode::Split {
            id,
            direction,
            ratio,
            children,
        } => CoreNode::Split(WorkspaceSplit {
            id: id.clone(),
            direction: match direction {
                SplitDirection::Horizontal => CoreSplit::Horizontal,
                SplitDirection::Vertical => CoreSplit::Vertical,
            },
            ratio: *ratio,
            children: Box::new([node_to_core(&children[0]), node_to_core(&children[1])]),
        }),
    }
}

fn node_from_core(node: &CoreNode) -> WorkspaceNode {
    match node {
        CoreNode::Pane(pane) => WorkspaceNode::Pane {
            id: pane.id.clone(),
            tabs: pane.tabs.iter().map(tab_from_core).collect(),
            active_tab_id: pane.active_tab_id.clone(),
        },
        CoreNode::Split(split) => WorkspaceNode::Split {
            id: split.id.clone(),
            direction: match split.direction {
                CoreSplit::Horizontal => SplitDirection::Horizontal,
                CoreSplit::Vertical => SplitDirection::Vertical,
            },
            ratio: split.ratio,
            children: Box::new([
                node_from_core(&split.children[0]),
                node_from_core(&split.children[1]),
            ]),
        },
    }
}

/// The app's layout as the backend stores it.
pub fn layout_to_core(layout: &WorkspaceLayout) -> WorkspaceLayoutV1 {
    WorkspaceLayoutV1 {
        version: LayoutVersion1,
        root: layout.root.as_ref().map(node_to_core),
        active_pane_id: layout.active_pane_id.clone(),
        tiling: layout.tiling.map(tiling_to_core),
    }
}

/// A stored layout as the app's pane tree.
pub fn layout_from_core(layout: &WorkspaceLayoutV1) -> WorkspaceLayout {
    WorkspaceLayout {
        root: layout.root.as_ref().map(node_from_core),
        active_pane_id: layout.active_pane_id.clone(),
        tiling: layout.tiling.map(tiling_from_core),
    }
}

/// What the autosave writes, and the text it compares to tell a change.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkspaceSnapshot {
    pub layout: WorkspaceLayoutV1,
    pub multi_exec_groups: Vec<WorkspaceMultiExecGroup>,
    /// `JSON.stringify({ layout, multiExecGroups })`.
    pub serialized: String,
}

impl WorkspaceSnapshot {
    pub fn new(layout: WorkspaceLayoutV1, multi_exec_groups: Vec<WorkspaceMultiExecGroup>) -> Self {
        let serialized = serialize(&layout, &multi_exec_groups);
        Self {
            layout,
            multi_exec_groups,
            serialized,
        }
    }
}

/// `JSON.stringify({ layout, multiExecGroups })` of a stored workspace.
pub fn serialize(layout: &WorkspaceLayoutV1, groups: &[WorkspaceMultiExecGroup]) -> String {
    #[derive(serde::Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Persisted<'a> {
        layout: &'a WorkspaceLayoutV1,
        multi_exec_groups: &'a [WorkspaceMultiExecGroup],
    }
    serde_json::to_string(&Persisted {
        layout,
        multi_exec_groups: groups,
    })
    .unwrap_or_default()
}

/// `currentSnapshot`: the window's session and view tabs, and the multi-exec
/// groups that still name two of its sessions.
pub fn window_snapshot(tabs: &TabsState, multi_exec: &MultiExecState) -> WorkspaceSnapshot {
    // A view is part of the layout too; a tab still choosing a session is not.
    let kept: Vec<PersistableTab> = tabs
        .tabs
        .iter()
        .filter_map(|tab| match (&tab.profile, tab.view) {
            (Some(profile), _) => Some(
                PersistableTerminalTab {
                    id: tab.id.clone(),
                    pane_id: tab.pane_id.clone(),
                    title: tab.title.clone(),
                    profile: profile.clone(),
                    color: tab.color.clone(),
                    pinned: tab.pinned,
                }
                .into(),
            ),
            (None, Some(view)) => Some(PersistableTab::View(PersistableViewTab {
                id: tab.id.clone(),
                pane_id: tab.pane_id.clone(),
                title: tab.title.clone(),
                view,
                color: tab.color.clone(),
                pinned: tab.pinned,
            })),
            (None, None) => None,
        })
        .collect();
    let layout = serialize_workspace(&tabs.root, &kept, &tabs.active_pane_id, tabs.tiling);
    let ids: HashSet<&str> = tabs
        .tabs
        .iter()
        .filter(|tab| tab.profile.is_some())
        .map(|tab| tab.id.as_str())
        .collect();
    WorkspaceSnapshot::new(layout_to_core(&layout), multi_exec.persistable_groups(&ids))
}

#[cfg(test)]
mod tests {
    use muxus_core::protocol::{SessionProfile, SshProfile};

    use super::*;
    use crate::state::tabs::IdGen;
    use crate::state::workspace_layout::PaneDirection;

    #[test]
    fn round_trips_a_split_window_through_the_stored_form() {
        let mut tabs = TabsState::with_pane("pane-a", IdGen::sequential());
        let web = tabs.open(SessionProfile::Ssh(SshProfile::new("web-01")), "web-01");
        tabs.split("pane-a", PaneDirection::Right);
        let db = tabs.open(SessionProfile::Ssh(SshProfile::new("db-01")), "db-01");
        let mut multi = MultiExecState::default();
        multi.set_selection([web.clone(), db.clone()]);
        multi.save_group("Both", None);
        multi.save_group("Gone", Some(&[web.clone(), "tab-closed".into()]));

        let snapshot = window_snapshot(&tabs, &multi);
        assert_eq!(
            snapshot.multi_exec_groups.len(),
            1,
            "a group naming one live tab is dropped"
        );
        assert_eq!(snapshot.layout.tab_ids(), [web.as_str(), db.as_str()]);
        let json: serde_json::Value = serde_json::from_str(&snapshot.serialized).unwrap();
        assert_eq!(json["layout"]["version"], 1);
        assert_eq!(json["layout"]["root"]["type"], "split");
        assert_eq!(
            json["layout"]["root"]["children"][0]["tabs"][0]["kind"],
            "terminal"
        );
        assert_eq!(json["multiExecGroups"][0]["name"], "Both");

        let app = layout_from_core(&snapshot.layout);
        assert_eq!(layout_to_core(&app), snapshot.layout);
    }

    /// A window Electron 0.16.6 saved: a pinned, coloured host monitor, a
    /// session, a hosts tab in a second pane, tiled in columns.
    const ELECTRON_WINDOW: &str = r##"{"layout":{"version":1,"root":{"id":"split-1","type":"split","direction":"horizontal","ratio":0.5,"children":[{"id":"pane-1","type":"pane","tabs":[{"id":"monitor-tab","kind":"monitor","title":"Host monitor","color":"#42a5f5","pinned":true},{"id":"ssh-tab","kind":"terminal","title":"Router","profile":{"kind":"ssh","target":"router"},"offerReconnect":true}],"activeTabId":"monitor-tab"},{"id":"pane-2","type":"pane","tabs":[{"id":"hosts-tab","kind":"hosts","title":"Hosts"}],"activeTabId":"hosts-tab"}]},"activePaneId":"pane-2","tiling":"columns"},"multiExecGroups":[]}"##;

    #[test]
    fn a_window_with_view_tabs_and_tiling_restores_and_saves_back_byte_for_byte() {
        let stored: serde_json::Value = serde_json::from_str(ELECTRON_WINDOW).unwrap();
        let layout: WorkspaceLayoutV1 =
            muxus_core::validate::parse_value(stored["layout"].clone()).unwrap();
        let mut tabs = TabsState::with_pane("pane-a", IdGen::sequential());
        tabs.restore(
            &layout_from_core(&layout),
            crate::state::workspace_layout::RestoreWorkspaceOptions::default(),
        );
        let shown: Vec<_> = tabs
            .tabs
            .iter()
            .map(|tab| (tab.id.as_str(), tab.view))
            .collect();
        assert_eq!(
            shown,
            vec![
                ("monitor-tab", Some(TabView::Monitor)),
                ("ssh-tab", None),
                ("hosts-tab", Some(TabView::Hosts))
            ]
        );
        let snapshot = window_snapshot(&tabs, &MultiExecState::default());
        assert_eq!(snapshot.serialized, ELECTRON_WINDOW);
    }

    #[test]
    fn writes_nothing_more_for_a_window_that_does_not_tile() {
        let tabs = TabsState::with_pane("pane", IdGen::sequential());
        let snapshot = window_snapshot(&tabs, &MultiExecState::default());
        assert_eq!(
            serde_json::to_string(&snapshot.layout).unwrap(),
            r#"{"version":1,"root":{"id":"pane","type":"pane","tabs":[]},"activePaneId":"pane"}"#
        );
    }

    #[test]
    fn an_empty_window_stores_a_single_empty_pane() {
        let tabs = TabsState::with_pane("pane-a", IdGen::sequential());
        let snapshot = window_snapshot(&tabs, &MultiExecState::default());
        let json: serde_json::Value = serde_json::from_str(&snapshot.serialized).unwrap();
        assert_eq!(json["layout"]["root"]["type"], "pane");
        assert_eq!(json["multiExecGroups"], serde_json::json!([]));
    }
}
