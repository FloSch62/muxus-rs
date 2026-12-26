//! What a workspace keeps of a window: the layout part of `currentSnapshot` in
//! `client/src/workspace-persistence.ts`.

use std::collections::HashSet;

use super::tab_groups::{layout_of, workspace_root};
use super::tab_state::{TabsState, TerminalTab};
use super::tab_views::{TabView, view_of_tab, workspace_strip, workspace_tab_views};
use super::workspace_layout::{
    PersistableContent, PersistableTab, WorkspaceLayout, panes_in_order, serialize_workspace,
};

/// Saving one split as a workspace, once that split is gone.
pub const SPLIT_GONE: &str = "This split is no longer available.";
/// Saving one split as a workspace while a pane of it still asks what to show.
pub const SPLIT_UNCHOSEN: &str = "Choose a session for each pane before saving this split.";

/// A window as a workspace stores it.
#[derive(Clone, Debug, PartialEq)]
pub struct WindowLayout {
    pub layout: WorkspaceLayout,
    /// The terminal sessions it keeps, which are the tabs a multi-exec group may name.
    pub session_tab_ids: HashSet<String>,
}

/// The layout of the window, or of the split `only_split_of` is tiled in alone. With the one
/// shared strip, the tabs and layouts of every tab view are saved as one strip, and beside it
/// which tabs each tab view has.
pub fn window_layout(
    state: &TabsState,
    only_split_of: Option<&str>,
) -> Result<WindowLayout, &'static str> {
    let mut tabs: Vec<&TerminalTab> = state.tabs.iter().collect();
    let mut active_pane_id = state.active_pane_id.as_str();
    let mut views: Vec<TabView> = state.tab_views.clone();
    if let Some(only) = only_split_of {
        // A split saved on its own is one row of tabs.
        let view = view_of_tab(&state.tab_views, only).ok_or(SPLIT_GONE)?;
        let split = layout_of(&view.layouts, only).ok_or(SPLIT_GONE)?;
        let members: HashSet<&str> = panes_in_order(split)
            .into_iter()
            .map(|pane| pane.id.as_str())
            .collect();
        tabs.retain(|tab| members.contains(tab.id.as_str()));
        if tabs
            .iter()
            .any(|tab| tab.new_pane.is_some() || (tab.profile.is_none() && tab.view.is_none()))
        {
            return Err(SPLIT_UNCHOSEN);
        }
        if !tabs.iter().any(|tab| tab.pane_id == active_pane_id) {
            active_pane_id = tabs
                .iter()
                .find(|tab| tab.id == only)
                .map(|tab| tab.pane_id.as_str())
                .ok_or(SPLIT_GONE)?;
        }
        views = vec![TabView {
            groups: view
                .groups
                .iter()
                .filter(|group| members.contains(group.key.as_str()))
                .cloned()
                .collect(),
            layouts: vec![split.clone()],
            stage: split.clone(),
            front: only.to_owned(),
            ..view.clone()
        }];
    }
    let listed: Vec<TerminalTab> = tabs.iter().map(|tab| (*tab).clone()).collect();
    let strip = state
        .groups
        .is_some()
        .then(|| workspace_strip(&views, &listed));
    // The monitor is part of the layout too; a tab still choosing a session is not.
    let kept: Vec<PersistableTab> = tabs
        .iter()
        .filter_map(|tab| {
            let content = match (&tab.profile, tab.view) {
                (Some(profile), _) => PersistableContent::Session {
                    profile: Box::new(profile.clone()),
                    tool: tab.tool,
                },
                (None, Some(view)) => PersistableContent::View(view),
                (None, None) => return None,
            };
            Some(PersistableTab {
                id: tab.id.clone(),
                pane_id: tab.pane_id.clone(),
                title: tab.title.clone(),
                auto_title: tab.auto_title.clone(),
                content,
                color: tab.color.clone(),
                pinned: tab.pinned,
            })
        })
        .collect();
    let root = match &strip {
        Some(strip) => workspace_root(&strip.groups, &state.root, None, Some(&strip.layouts)),
        None => state.root.clone(),
    };
    let mut layout = serialize_workspace(&root, &kept, active_pane_id, state.tiling);
    if let Some(strip) = strip {
        layout.group_focus = Some(strip.group_focus);
    }
    let saved: HashSet<String> = kept.iter().map(|tab| tab.id.clone()).collect();
    layout.tab_views = workspace_tab_views(&views, &saved);
    let session_tab_ids = tabs
        .iter()
        .filter(|tab| tab.profile.is_some() && tab.tool.is_none())
        .map(|tab| tab.id.clone())
        .collect();
    Ok(WindowLayout {
        layout,
        session_tab_ids,
    })
}
