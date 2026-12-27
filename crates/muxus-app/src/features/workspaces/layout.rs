//! A window's layout as a saved workspace stores it, and the snapshot the autosave compares
//! (`currentSnapshot` in `workspace-persistence.ts`).
//!
//! The window model writes and reads the stored type itself:
//! [`crate::state::workspace_layout::WorkspaceLayout`] is [`WorkspaceLayoutV1`], as the client
//! and the server of Muxus share the one type of `shared/src/api.ts`. So nothing is converted
//! between the two, and nothing of a window is lost on the way to the backend: the tiling, the
//! tab views, the hosts tab, the host monitor, the tools of a pane and web pages are stored as
//! v0.18.0 stores them.

use muxus_core::api::{WorkspaceLayoutV1, WorkspaceMultiExecGroup};

use crate::features::command_buttons::multi_exec::MultiExecState;
use crate::state::tabs::TabsState;
use crate::state::workspace_layout::WorkspaceLayout;
use crate::state::workspace_snapshot::window_layout;

/// The window's layout as the backend stores it. They are one type, so this is a copy; it
/// is here for the callers that had two types to convert between.
pub fn layout_to_core(layout: &WorkspaceLayout) -> WorkspaceLayoutV1 {
    layout.clone()
}

/// A stored layout as the window's model restores it. They are one type, so this is a copy.
pub fn layout_from_core(layout: &WorkspaceLayoutV1) -> WorkspaceLayout {
    layout.clone()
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
        Err(_) => (WorkspaceLayoutV1::empty(), Default::default()),
    };
    let ids = ids.iter().map(String::as_str).collect();
    WorkspaceSnapshot::new(layout, multi_exec.persistable_groups(&ids))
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
        split.layout,
        multi_exec.persistable_groups(&ids),
    ))
}

#[cfg(test)]
mod tests {
    use muxus_core::api::{WorkspaceNode, WorkspaceSaveRequest, WorkspaceTabLayout};
    use muxus_core::protocol::{SessionProfile, SshProfile};

    use super::*;
    use crate::state::tabs::IdGen;
    use crate::state::workspace_layout::{
        PaneDirection, PaneTool, RestoreWorkspaceOptions, Tiling, ViewKind,
    };

    /// The layout of a golden case of the schemas of v0.18.0, and the request it is the
    /// layout of as the server's schema wrote it. The cases are written by the TypeScript
    /// (`crates/muxus-core/tests/fixtures/generate/gen.ts`).
    fn golden_layout(name: &str) -> (WorkspaceLayoutV1, String) {
        const GOLDEN: &str = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../muxus-core/tests/fixtures/zod-golden.json"
        ));
        let cases: Vec<serde_json::Value> = serde_json::from_str(GOLDEN).unwrap();
        let case = cases
            .iter()
            .find(|case| case["schema"] == "workspaceSave" && case["name"] == name)
            .expect("the golden case");
        let written = case["output"]
            .as_str()
            .expect("an accepted case")
            .to_owned();
        let request: WorkspaceSaveRequest = serde_json::from_str(&written).unwrap();
        (request.layout, written)
    }

    /// A window of v0.18.0: a tiled window of two tab views with a file browser in a pane, the
    /// host monitor, the hosts tab and a web page.
    const WINDOW_OF_0_18: &str = "tab-views-tiling-and-tools";

    /// A window restored from a stored layout: with the one shared strip, or with a strip on
    /// every pane.
    fn restored(layout: &WorkspaceLayoutV1, pane: &str, grouped: bool) -> TabsState {
        let mut tabs = TabsState::with_pane(pane, IdGen::sequential());
        tabs.set_grouped(grouped);
        tabs.restore(
            &layout_from_core(layout),
            RestoreWorkspaceOptions::default(),
        );
        tabs
    }

    fn stored(tabs: &TabsState) -> WorkspaceLayoutV1 {
        window_snapshot(tabs, &MultiExecState::default()).layout
    }

    /// What each tab of a stored layout is, in the layout's order.
    fn kinds(layout: &WorkspaceLayoutV1) -> Vec<(String, &'static str)> {
        fn walk(node: &WorkspaceNode, kinds: &mut Vec<(String, &'static str)>) {
            match node {
                WorkspaceNode::Split(split) => {
                    split.children.iter().for_each(|child| walk(child, kinds))
                }
                WorkspaceNode::Pane(pane) => kinds.extend(pane.tabs.iter().map(|tab| {
                    let kind = match tab {
                        WorkspaceTabLayout::Terminal(tab) => match tab.tool {
                            Some(tool) => tool.as_str(),
                            None => tab.profile.kind().as_str(),
                        },
                        other => other.kind(),
                    };
                    (tab.id().to_owned(), kind)
                })),
            }
        }
        let mut kinds = Vec::new();
        if let Some(root) = &layout.root {
            walk(root, &mut kinds);
        }
        kinds.sort();
        kinds
    }

    fn of_0_18() -> Vec<(String, &'static str)> {
        [
            ("h1", "hosts"),
            ("m1", "monitor"),
            ("t1", "files"),
            ("w1", "web"),
        ]
        .map(|(id, kind)| (id.to_owned(), kind))
        .to_vec()
    }

    #[test]
    fn stores_a_window_of_0_18_whole_and_as_the_client_writes_it() {
        let (stored, request) = golden_layout(WINDOW_OF_0_18);
        // Nothing is lost between the window's layout and the stored one, either way.
        let app = layout_from_core(&stored);
        assert_eq!(layout_to_core(&app), stored);
        // Its JSON is what the Electron app stores, byte for byte.
        let written = serde_json::to_string(&layout_to_core(&app)).unwrap();
        assert!(
            request.contains(&format!(r#""layout":{written},"#)),
            "{written} is not the layout of {request}"
        );
        // And it holds every kind of tab of 0.18, the tiling and the tab views.
        let Some(WorkspaceNode::Pane(pane)) = &stored.root else {
            panic!("expected a pane");
        };
        let kinds: Vec<&str> = pane.tabs.iter().map(WorkspaceTabLayout::kind).collect();
        assert_eq!(kinds, ["terminal", "monitor", "hosts", "terminal"]);
        let WorkspaceTabLayout::Terminal(files) = &pane.tabs[0] else {
            panic!("expected a session");
        };
        assert_eq!(files.tool, Some(PaneTool::Files));
        let WorkspaceTabLayout::Terminal(page) = &pane.tabs[3] else {
            panic!("expected a session");
        };
        assert!(page.profile.is_web());
        assert_eq!(stored.tiling, Some(Tiling::Rows));
        assert_eq!(stored.tab_views.as_ref().map(Vec::len), Some(2));
        assert_eq!(stored.group_focus.as_ref().map(Vec::len), Some(2));
    }

    #[test]
    fn a_window_restored_from_a_layout_of_0_18_is_stored_and_read_again_as_it_was() {
        let (golden, _) = golden_layout(WINDOW_OF_0_18);
        assert_eq!(kinds(&golden), of_0_18());
        let tabs = restored(&golden, "pane-a", true);
        // Every tab came back as what it was, in the tab view it was in.
        let tab = |id: &str| tabs.tab(id).expect("the tab");
        assert_eq!(tab("t1").tool, Some(PaneTool::Files));
        assert_eq!(tab("t1").auto_title.as_deref(), Some("web-01: ~"));
        assert_eq!(tab("t1").color.as_deref(), Some("#4285f4"));
        assert!(tab("t1").pinned);
        assert_eq!(tab("m1").view, Some(ViewKind::Monitor));
        assert_eq!(tab("m1").color.as_deref(), Some("#34a853"));
        assert_eq!(tab("h1").view, Some(ViewKind::Hosts));
        assert!(matches!(tab("w1").profile, Some(SessionProfile::Web(_))));
        let rows = |tabs: &TabsState| -> Vec<Vec<String>> {
            tabs.tab_views
                .iter()
                .map(|view| {
                    view.groups
                        .iter()
                        .map(|group| group.focused.clone())
                        .collect()
                })
                .collect()
        };
        // The strip's order is the one of `groupFocus`, which has the page before the hosts tab.
        assert_eq!(rows(&tabs), [["t1", "m1"], ["w1", "h1"]]);
        // `stripWindow`: a window of one shared strip is restored without the tiling.
        assert_eq!(tabs.tiling, None);

        // Stored, it holds all of it, and is the JSON it is read from again.
        let first = stored(&tabs);
        assert_eq!(kinds(&first), of_0_18());
        let views: Vec<Vec<String>> = first
            .tab_views
            .iter()
            .flatten()
            .map(|view| view.tab_ids.clone())
            .collect();
        assert_eq!(views, rows(&tabs));
        let text = serde_json::to_string(&first).unwrap();
        let reread: WorkspaceLayoutV1 = serde_json::from_str(&text).unwrap();
        assert_eq!(reread, first);
        assert_eq!(serde_json::to_string(&reread).unwrap(), text);
        // A window restored from that stores the same again: nothing wears off.
        let again = restored(&reread, "pane-b", true);
        assert_eq!(rows(&again), rows(&tabs));
        assert_eq!(stored(&again), first);

        // With a strip on every pane the window stays tiled, and its tab views are its panes.
        let panes = restored(&golden, "pane-c", false);
        assert_eq!(panes.tiling, Some(Tiling::Rows));
        let kept = stored(&panes);
        assert_eq!(kept.tiling, Some(Tiling::Rows));
        assert_eq!(kinds(&kept), of_0_18());
        assert_eq!(stored(&restored(&kept, "pane-d", false)), kept);
    }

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

    /// `saveSplitAs`: a split saved alone holds its own panes, and a tab that is in no split
    /// has none to save.
    #[test]
    fn a_split_is_stored_alone_with_the_tabs_of_its_panes() {
        use crate::state::tab_groups::SplitRequest;
        use crate::state::tabs::SessionSetEntry;
        let mut tabs = TabsState::new(IdGen::sequential());
        tabs.set_grouped(true);
        let host = |name: &str| SessionSetEntry {
            profile: SessionProfile::Ssh(SshProfile::new(name)),
            title: name.to_owned(),
            color: None,
        };
        let web = tabs.open_pane(host("web-01"), None, None, None);
        let beside = SplitRequest {
            source: web.clone(),
            direction: PaneDirection::Right,
        };
        let db = tabs.open_pane(host("db-01"), None, Some(beside), None);
        let alone = tabs.open_pane(host("cache-01"), None, None, None);

        let split = split_snapshot(&tabs, &MultiExecState::default(), &db).expect("the split");
        assert_eq!(split.layout.tab_ids(), [web.as_str(), db.as_str()]);
        let whole = window_snapshot(&tabs, &MultiExecState::default());
        assert_eq!(whole.layout.tab_ids().len(), 3);
        assert_eq!(
            split_snapshot(&tabs, &MultiExecState::default(), &alone).map(|split| split.layout),
            Err("This split is no longer available.")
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
