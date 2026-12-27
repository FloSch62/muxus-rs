//! A window's layout as a saved workspace stores it: conversion between the
//! app's pane tree ([`crate::state::workspace_layout::WorkspaceLayout`]) and
//! the wire type the backend saves ([`WorkspaceLayoutV1`]), and the snapshot
//! the autosave compares (`currentSnapshot` in `workspace-persistence.ts`).

use muxus_core::api::{WorkspaceLayoutV1, WorkspaceMultiExecGroup};

use crate::features::command_buttons::multi_exec::MultiExecState;
use crate::state::tabs::TabsState;
use crate::state::workspace_layout::WorkspaceLayout;
use crate::state::workspace_snapshot::window_layout;

/// The tab kinds [`WorkspaceLayoutV1`] reads. A layout holding another kind is stored without
/// those tabs rather than not at all.
const STORED_TAB_KINDS: [&str; 3] = ["terminal", "sftp", "editor"];

fn without_unstored_tabs(node: &mut serde_json::Value) {
    if let Some(children) = node
        .get_mut("children")
        .and_then(|children| children.as_array_mut())
    {
        children.iter_mut().for_each(without_unstored_tabs);
    }
    if let Some(tabs) = node.get_mut("tabs").and_then(|tabs| tabs.as_array_mut()) {
        tabs.retain(|tab| {
            tab.get("kind")
                .and_then(|kind| kind.as_str())
                .is_some_and(|kind| STORED_TAB_KINDS.contains(&kind))
        });
    }
}

/// The app's layout as the backend stores it. Both are the JSON the Electron app writes, so
/// one is read from the other's.
pub fn layout_to_core(layout: &WorkspaceLayout) -> WorkspaceLayoutV1 {
    let Ok(mut value) = serde_json::to_value(layout) else {
        return WorkspaceLayoutV1::empty();
    };
    if let Ok(stored) = serde_json::from_value(value.clone()) {
        return stored;
    }
    if let Some(root) = value.get_mut("root") {
        without_unstored_tabs(root);
    }
    serde_json::from_value(value).unwrap_or_else(|_| WorkspaceLayoutV1::empty())
}

/// A stored layout as the app's pane tree.
pub fn layout_from_core(layout: &WorkspaceLayoutV1) -> WorkspaceLayout {
    serde_json::to_value(layout)
        .and_then(serde_json::from_value)
        .unwrap_or_default()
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

/// `currentSnapshot`: the window's layout and the multi-exec groups that still name two of
/// its sessions.
pub fn window_snapshot(tabs: &TabsState, multi_exec: &MultiExecState) -> WorkspaceSnapshot {
    // Without a split to save alone, the window always has a layout.
    let (layout, ids) = match window_layout(tabs, None) {
        Ok(window) => (window.layout, window.session_tab_ids),
        Err(_) => Default::default(),
    };
    let ids = ids.iter().map(String::as_str).collect();
    WorkspaceSnapshot::new(layout_to_core(&layout), multi_exec.persistable_groups(&ids))
}

/// `currentSnapshot(onlySplitOf)`: the split a tab is tiled in, as a workspace of its own,
/// with the multi-exec groups that still name two of its sessions. The error is what to say:
/// the split is gone, or a pane of it still asks what to show.
pub fn split_snapshot(
    tabs: &TabsState,
    multi_exec: &MultiExecState,
    tab_id: &str,
) -> Result<WorkspaceSnapshot, &'static str> {
    let split = window_layout(tabs, Some(tab_id))?;
    let ids = split.session_tab_ids.iter().map(String::as_str).collect();
    Ok(WorkspaceSnapshot::new(
        layout_to_core(&split.layout),
        multi_exec.persistable_groups(&ids),
    ))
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

    #[test]
    fn an_empty_window_stores_a_single_empty_pane() {
        let tabs = TabsState::with_pane("pane-a", IdGen::sequential());
        let snapshot = window_snapshot(&tabs, &MultiExecState::default());
        let json: serde_json::Value = serde_json::from_str(&snapshot.serialized).unwrap();
        assert_eq!(json["layout"]["root"]["type"], "pane");
        assert_eq!(json["multiExecGroups"], serde_json::json!([]));
    }
}
