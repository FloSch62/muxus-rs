//! What the tests of the window model share: `group-fixtures.ts`, `tab-fixtures.ts` and
//! `reset-tabs.ts` of `tests/unit/client`.
#![allow(dead_code)]

use indexmap::IndexMap;

use crate::model::SessionProfile;
use crate::state::tab_canvas::tabs_in_order_of;
use crate::state::tab_groups::{
    StripGroup, TabLabel, groups_in_strip, tab_labels, workspace_group_focus, workspace_root,
};
use crate::state::tab_state::{IdGen, SessionSetEntry, TabsState, TerminalTab};
use crate::state::workspace_layout::{
    PaneNode, PersistableTab, WorkspaceLayout, panes_in_order, serialize_workspace,
};
use crate::state::workspace_snapshot::persistable_tab;

/// `resetTabs`: a window with a strip on every pane and the one empty pane `pane-test`.
pub fn store() -> TabsState {
    TabsState::with_pane("pane-test", IdGen::sequential())
}

/// The window `group-fixtures.ts` starts each test with: empty, with the one shared strip.
pub fn grouped() -> TabsState {
    let mut state = TabsState::new(IdGen::sequential());
    state.set_grouped(true);
    state
}

pub fn local() -> SessionProfile {
    crate::model::local_profile()
}

pub fn ssh(target: &str) -> SessionProfile {
    crate::model::ssh_profile(target)
}

/// A profile as the Electron app writes it, for the kinds and fields the tests name in JSON.
pub fn profile(value: serde_json::Value) -> SessionProfile {
    serde_json::from_value(value).expect("a session profile")
}

pub fn host(title: &str) -> SessionSetEntry {
    SessionSetEntry {
        profile: ssh(title),
        title: title.to_owned(),
        color: None,
    }
}

pub fn ids(state: &TabsState) -> Vec<String> {
    state.tabs.iter().map(|tab| tab.id.clone()).collect()
}

pub fn tab<'a>(state: &'a TabsState, id: &str) -> &'a TerminalTab {
    state.tab(id).expect("the tab")
}

pub fn pane_of(state: &TabsState, id: &str) -> String {
    tab(state, id).pane_id.clone()
}

/// The tab of each pane on screen.
pub fn visible(state: &TabsState) -> Vec<Option<String>> {
    panes_in_order(&state.root)
        .into_iter()
        .filter(|pane| {
            state
                .zoomed_pane_id
                .as_deref()
                .is_none_or(|zoomed| pane.id == zoomed)
        })
        .map(|pane| pane.active_tab_id.clone())
        .collect()
}

pub fn ordered(state: &TabsState) -> Vec<&TerminalTab> {
    tabs_in_order_of(
        &state.root,
        &state.tabs,
        state.groups.as_deref(),
        state.group_headers,
    )
}

pub fn order(state: &TabsState) -> Vec<String> {
    ordered(state)
        .into_iter()
        .map(|tab| tab.id.clone())
        .collect()
}

pub fn labels(state: &TabsState) -> IndexMap<String, TabLabel> {
    tab_labels(&ordered(state), &state.layouts, state.stage.as_ref())
}

/// The strip's groups: the tabs of each host, or of each Rex or tmux session.
pub fn strip<'a>(state: &'a TabsState, folded: &[&str]) -> Vec<StripGroup<'a>> {
    let expansion = folded
        .iter()
        .map(|key| ((*key).to_owned(), false))
        .collect();
    groups_in_strip(
        state.groups.as_deref().expect("the one shared strip"),
        state.stage.as_ref(),
        &state.tabs,
        &expansion,
        state.active_id.as_deref(),
        None,
    )
}

pub fn branch(node: &PaneNode, index: usize) -> &PaneNode {
    &node.as_split().expect("a split").children[index]
}

/// The tabs a workspace keeps, as `serialize_workspace` takes them.
pub fn persistable(state: &TabsState) -> Vec<PersistableTab> {
    state.tabs.iter().filter_map(persistable_tab).collect()
}

/// What is saved of the window, and read back as a workspace is.
pub fn saved(state: &TabsState) -> WorkspaceLayout {
    let groups = state.groups.as_deref().expect("the one shared strip");
    let root = workspace_root(
        groups,
        &state.root,
        state.stage.as_ref(),
        Some(&state.layouts),
    );
    let mut layout = serialize_workspace(&root, &persistable(state), &state.active_pane_id, None);
    layout.group_focus = Some(workspace_group_focus(
        groups,
        state.stage.as_ref(),
        Some(&state.tabs),
    ));
    reread(&layout)
}

/// A layout written and read back, as a workspace is.
pub fn reread(layout: &WorkspaceLayout) -> WorkspaceLayout {
    serde_json::from_str(&serde_json::to_string(layout).expect("JSON")).expect("a layout")
}

/// The connections that are not shells, with what each speaks and what its pane is called.
pub fn connections() -> Vec<(SessionProfile, &'static str, &'static str)> {
    use serde_json::json;
    vec![
        (
            profile(json!({"kind": "rdp", "host": "server", "port": 3389})),
            "RDP",
            "Desktop",
        ),
        (
            profile(json!({"kind": "vnc", "host": "server", "port": 5900})),
            "VNC",
            "Desktop",
        ),
        (
            profile(json!({"kind": "gnmi", "host": "router", "port": 57400})),
            "gNMI",
            "Workbench",
        ),
        (
            profile(json!({"kind": "netconf", "host": "router", "port": 830})),
            "NETCONF",
            "Workbench",
        ),
        (
            profile(json!({"kind": "telnet", "host": "router", "port": 23})),
            "Telnet",
            "Console",
        ),
        (
            profile(json!({
                "kind": "serial", "path": "/dev/test", "baudRate": 115200, "dataBits": 8,
                "stopBits": 1, "parity": "none", "flowControl": "none",
            })),
            "Serial",
            "Console",
        ),
    ]
}

#[test]
fn the_fixtures_hold() {
    assert_eq!(connections().len(), 6);
    let mut state = grouped();
    let id = state.open(ssh("router"), "Router");
    assert_eq!(order(&state), vec![id.clone()]);
    assert_eq!(visible(&state), vec![Some(id)]);
    assert!(saved(&state).group_focus.is_some());
    assert!(store().tabs.is_empty());
}
