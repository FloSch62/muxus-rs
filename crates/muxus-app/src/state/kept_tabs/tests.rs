//! The tab store under the rules of tmux: the cases of
//! `tests/unit/client/tmux-sessions.test.ts` that open tabs, run over the store itself (the
//! plan's own tests run them over a stand-in), and what this module adds: the one shared
//! strip, and which tabs are a host's.

use muxus_core::tmux::{
    LayoutDirection, SessionLayout, SessionServer, SplitSide, TmuxMade, TmuxPane, TmuxSession,
    TmuxWindow,
};
use serde_json::{Value, json};

use super::*;
use crate::features::tmux::plan::{
    ended_tabs, open_session, open_split, open_terminal, sibling_action, sibling_target,
};
use crate::state::tab_groups::kept_session;
use crate::state::tab_state::IdGen;
use crate::state::workspace_layout::{PaneNode, SplitDirection};

/// A window with a strip on every pane and the one empty pane `pane-test`.
fn store() -> TabsState {
    TabsState::with_pane("pane-test", IdGen::sequential())
}

/// An empty window with the one shared strip.
fn grouped() -> TabsState {
    let mut state = TabsState::new(IdGen::sequential());
    state.set_grouped(true);
    state
}

fn build() -> ListedHost {
    ListedHost::remote(
        "config:build-01",
        "build-01",
        json!({ "kind": "ssh", "target": "build-01", "useConfig": true }),
    )
}

fn local() -> ListedHost {
    ListedHost::local()
}

/// Ids the way Muxus gives them to what a tmux server keeps: the server's start, then tmux's own.
fn id(own: &str) -> String {
    format!("1796800000{own}")
}

fn pane(own: &str, process: &str) -> TmuxPane {
    TmuxPane {
        id: id(own),
        label: process.into(),
        named: None,
        title: None,
        titled: None,
        process: Some(process.into()),
        cwd: None,
        columns: None,
        rows: None,
        status: None,
    }
}

fn window(own: &str, label: &str, terminals: Vec<TmuxPane>, layout: SessionLayout) -> TmuxWindow {
    TmuxWindow {
        id: id(own),
        label: label.into(),
        named: None,
        focused: None,
        terminals,
        layout: Some(layout),
    }
}

fn one(own: &str) -> SessionLayout {
    SessionLayout::Terminal { terminal: id(own) }
}

fn halves(
    direction: LayoutDirection,
    ratio: f64,
    first: SessionLayout,
    second: SessionLayout,
) -> SessionLayout {
    SessionLayout::Split {
        direction,
        ratio,
        first: Box::new(first),
        second: Box::new(second),
    }
}

/// A tmux session with one shell in the window in front, and a second window split in two.
fn deploy() -> TmuxSession {
    TmuxSession {
        id: id("$0"),
        label: "deploy".into(),
        server: Some(SessionServer::Tmux),
        active_window: Some(id("@0")),
        windows: vec![
            window("@0", "bash", vec![pane("%0", "bash")], one("%0")),
            window(
                "@1",
                "logs",
                vec![pane("%1", "tail"), pane("%2", "less")],
                halves(LayoutDirection::Horizontal, 0.6, one("%1"), one("%2")),
            ),
        ],
    }
}

fn tab<'a>(state: &'a TabsState, id: &str) -> &'a TerminalTab {
    state.tab(id).expect("the tab")
}

fn profile(state: &TabsState, id: &str) -> Value {
    serde_json::to_value(tab(state, id).profile.as_ref().expect("a session")).expect("json")
}

/// What a tab asks its host's tmux for, as its profile says it.
fn target(state: &TabsState, id: &str) -> Value {
    profile(state, id)["environment"].clone()
}

fn block(state: &TabsState, id: &str) -> String {
    target(state, id)["block"]
        .as_str()
        .map(|block| block.replace("1796800000", ""))
        .unwrap_or_default()
}

fn front(state: &TabsState) -> Value {
    target(state, state.active_id.as_deref().expect("a tab in front"))
}

fn titles(state: &TabsState) -> Vec<&str> {
    state.tabs.iter().map(|tab| tab.title.as_str()).collect()
}

#[derive(Debug, PartialEq)]
enum Shape {
    Tabs(Vec<String>),
    Split(SplitDirection, f64, Vec<Shape>),
}

fn tabs(ids: &[&str]) -> Shape {
    Shape::Tabs(ids.iter().map(|id| id.to_string()).collect())
}

fn split(direction: SplitDirection, ratio: f64, first: Shape, second: Shape) -> Shape {
    Shape::Split(direction, ratio, vec![first, second])
}

/// The canvas as nested lists of the panes' tmux ids, with each split's direction and share.
/// A pane lists its tabs; in the one shared strip it shows one.
fn shape(state: &TabsState) -> Shape {
    fn of(state: &TabsState, node: &PaneNode) -> Shape {
        match node {
            PaneNode::Pane(leaf) if state.is_grouped() => Shape::Tabs(
                leaf.active_tab_id
                    .iter()
                    .map(|tab| block(state, tab))
                    .collect(),
            ),
            PaneNode::Pane(leaf) => Shape::Tabs(
                state
                    .tabs
                    .iter()
                    .filter(|tab| tab.pane_id == leaf.id)
                    .map(|tab| block(state, &tab.id))
                    .collect(),
            ),
            PaneNode::Split(split) => Shape::Split(
                split.direction,
                (split.ratio * 100.).round() / 100.,
                split
                    .children
                    .iter()
                    .map(|child| of(state, child))
                    .collect(),
            ),
        }
    }
    of(state, &state.root)
}

// a tmux session opened from the list

#[test]
fn is_laid_out_the_way_its_split_window_is_though_the_window_in_front_is_one_pane() {
    let mut state = store();
    open_session(&mut state, &build(), &deploy());
    // The shell of the window in front is a tab behind the split.
    assert_eq!(
        shape(&state),
        split(
            SplitDirection::Horizontal,
            0.6,
            tabs(&["%0", "%1"]),
            tabs(&["%2"])
        )
    );
    // The tab in front asks its host for its pane, as the Electron app writes it.
    let active = state.active_id.clone().expect("a tab in front");
    assert_eq!(
        profile(&state, &active),
        json!({
            "kind": "ssh",
            "target": "build-01",
            "useConfig": true,
            "environment": { "kind": "tmux", "session": id("$0"), "block": id("%1"), "name": "deploy" },
        })
    );
    assert_eq!(
        titles(&state),
        [
            "deploy · bash · build-01",
            "deploy · tail · build-01",
            "deploy · less · build-01"
        ]
    );
    // The first part stays in the pane that was split, the second is in the new one.
    assert_eq!(tab(&state, &active).pane_id, "pane-test");
    assert_ne!(state.tabs[2].pane_id, "pane-test");
}

#[test]
fn is_laid_out_the_way_the_window_in_front_is_when_that_one_is_split() {
    let mut session = deploy();
    session.windows.push(window(
        "@2",
        "top",
        vec![pane("%3", "top"), pane("%4", "bash")],
        halves(LayoutDirection::Vertical, 0.5, one("%3"), one("%4")),
    ));
    session.active_window = Some(id("@2"));
    let mut state = store();
    open_session(&mut state, &build(), &session);
    assert_eq!(
        shape(&state),
        split(
            SplitDirection::Vertical,
            0.5,
            tabs(&["%0", "%1", "%2", "%3"]),
            tabs(&["%4"])
        )
    );
    assert_eq!(front(&state)["block"], json!(id("%3")));
}

#[test]
fn opens_as_tabs_when_none_of_its_windows_is_split() {
    let mut session = deploy();
    session.windows[1] = window("@1", "logs", vec![pane("%1", "tail")], one("%1"));
    let mut state = store();
    open_session(&mut state, &build(), &session);
    assert_eq!(shape(&state), tabs(&["%0", "%1"]));
    assert_eq!(front(&state)["block"], json!(id("%0")));
}

/// `docs/parity/tmux.md`, "How a tmux window maps to splits": a row is split to the right
/// and a column down, the first pane beside the rest, each split with the first part's share.
#[test]
fn nests_the_halves_of_a_window_of_three_panes_the_first_beside_the_rest() {
    let mut session = deploy();
    session.windows = vec![window(
        "@1",
        "logs",
        vec![pane("%1", "tail"), pane("%2", "less"), pane("%3", "top")],
        halves(
            LayoutDirection::Horizontal,
            0.3,
            one("%1"),
            halves(LayoutDirection::Vertical, 0.6, one("%2"), one("%3")),
        ),
    )];
    session.active_window = Some(id("@1"));
    let mut state = store();
    // A tab that was open stays beside the window that is laid out.
    let before = TabsState::open(&mut state, crate::model::local_profile(), "zsh");
    open_session(&mut state, &local(), &session);
    assert_eq!(
        shape(&state),
        split(
            SplitDirection::Horizontal,
            0.3,
            tabs(&["", "%1"]),
            split(SplitDirection::Vertical, 0.6, tabs(&["%2"]), tabs(&["%3"]))
        )
    );
    assert_eq!(tab(&state, &before).pane_id, "pane-test");
    assert_eq!(front(&state)["block"], json!(id("%1")));
    // On this computer the tabs are local ones, and named without a host.
    assert_eq!(
        profile(&state, state.active_id.as_deref().expect("a tab")),
        json!({
            "kind": "local",
            "environment": { "kind": "tmux", "session": id("$0"), "block": id("%1"), "name": "deploy" },
        })
    );
    assert_eq!(
        titles(&state)[1..],
        ["deploy · tail", "deploy · less", "deploy · top"]
    );
}

#[test]
fn comes_to_the_front_when_it_is_open_and_gets_the_panes_it_lacks() {
    let (host, session) = (build(), deploy());
    let mut state = store();
    let first = open_terminal(
        &mut state,
        &host,
        &session,
        &session.windows[0].terminals[0],
    );
    assert_eq!(tab(&state, &first).title, "deploy · bash · build-01");
    // Some of it is on screen: the rest joins those tabs, the first of the rest in front.
    open_session(&mut state, &host, &session);
    assert_eq!(shape(&state), tabs(&["%0", "%1", "%2"]));
    assert_eq!(front(&state)["block"], json!(id("%1")));
    // All of it is on screen: a tab of it that is in front stays there.
    open_session(&mut state, &host, &session);
    assert_eq!(state.tabs.len(), 3);
    assert_eq!(front(&state)["block"], json!(id("%1")));
    // Asking for a pane that has a tab brings the tab forward.
    assert_eq!(
        open_terminal(
            &mut state,
            &host,
            &session,
            &session.windows[0].terminals[0]
        ),
        first
    );
    assert_eq!(state.active_id.as_ref(), Some(&first));
    assert_eq!(
        ended_tabs(&state, &host, &session.id, Some(&[id("%2")])).len(),
        1
    );
    assert_eq!(ended_tabs(&state, &host, &session.id, None).len(), 3);
    // The same ids on another host are another session.
    assert!(ended_tabs(&state, &local(), &session.id, None).is_empty());
    open_terminal(
        &mut state,
        &local(),
        &session,
        &session.windows[0].terminals[0],
    );
    assert_eq!(state.tabs.len(), 4);
    assert_eq!(TmuxCanvas::tmux_tabs(&state, &host).len(), 3);
    assert_eq!(TmuxCanvas::tmux_tabs(&state, &local()).len(), 1);
}

#[test]
fn lays_every_split_window_out_in_the_one_shared_strip() {
    let mut session = deploy();
    session.windows[1].layout = Some(halves(
        LayoutDirection::Horizontal,
        0.97,
        one("%1"),
        one("%2"),
    ));
    session.windows.push(window(
        "@2",
        "top",
        vec![pane("%3", "top"), pane("%4", "bash")],
        halves(LayoutDirection::Vertical, 0.4, one("%3"), one("%4")),
    ));
    let mut state = grouped();
    open_session(&mut state, &build(), &session);
    // Each pane is a tab of the strip, in a pane of its own.
    assert_eq!(state.tabs.len(), 5);
    let mut panes: Vec<&str> = state.tabs.iter().map(|tab| tab.pane_id.as_str()).collect();
    panes.sort_unstable();
    panes.dedup();
    assert_eq!(panes.len(), 5);
    // The first window that is split is on screen, a split kept between a tenth and nine.
    assert_eq!(
        shape(&state),
        split(
            SplitDirection::Horizontal,
            0.9,
            tabs(&["%1"]),
            tabs(&["%2"])
        )
    );
    assert_eq!(front(&state)["block"], json!(id("%1")));
    // The other split window has its own layout behind it, and the shell is a tab alone.
    let by_block = |state: &TabsState, own: &str| {
        state
            .tabs
            .iter()
            .find(|tab| block(state, &tab.id) == own)
            .map(|tab| tab.id.clone())
            .expect("a tab of the pane")
    };
    let top = by_block(&state, "%3");
    TabsState::activate(&mut state, &top);
    assert_eq!(
        shape(&state),
        split(SplitDirection::Vertical, 0.4, tabs(&["%3"]), tabs(&["%4"]))
    );
    let shell = by_block(&state, "%0");
    TabsState::activate(&mut state, &shell);
    assert_eq!(shape(&state), tabs(&["%0"]));
}

// a tmux pane split from its tab

fn attached(state: &mut TabsState) -> String {
    let wanted = TmuxTarget {
        session: Some(id("$0")),
        block: Some(id("%0")),
        name: Some("deploy".into()),
        start_new: false,
    };
    TmuxCanvas::open(state, &build(), wanted, "deploy".into())
}

#[test]
fn is_split_in_tmux_the_way_the_pane_is_split_here_so_tmux_keeps_the_arrangement() {
    let mut state = store();
    let tab_id = attached(&mut state);
    assert_eq!(
        kept_session(tab(&state, &tab_id).profile.as_ref()).map(|kept| kept.kind),
        Some(SessionServer::Tmux)
    );
    let wanted = tmux_target(tab(&state, &tab_id), &build()).expect("a pane of tmux");
    let action = sibling_action(&wanted, Some(SplitSide::Down)).expect("an action");
    assert_eq!(
        action.to_wire(),
        json!({ "kind": "tmux", "action": "split", "session": id("$0"), "block": id("%0"), "direction": "down" })
    );
    let made = TmuxMade {
        session: id("$0"),
        block: Some(id("%5")),
        name: None,
    };
    let beside = TmuxCanvas::open(
        &mut state,
        &build(),
        sibling_target(&wanted, &made),
        "deploy".into(),
    );
    assert_eq!(
        target(&state, &beside),
        json!({ "kind": "tmux", "session": id("$0"), "block": id("%5"), "name": "deploy" })
    );
    // Duplicated, the pane gets a window of its own.
    assert_eq!(
        sibling_action(&wanted, None).map(|action| action.to_wire()),
        Some(json!({ "kind": "tmux", "action": "new-window", "session": id("$0") }))
    );
}

#[test]
fn is_put_beside_the_tab_it_was_split_from_when_the_list_asks_for_it() {
    let (host, session) = (local(), deploy());
    let source = session.windows[0].terminals[0].clone();
    let mut state = store();
    open_terminal(&mut state, &host, &session, &source);
    let made = TmuxMade {
        session: session.id.clone(),
        block: Some(id("%7")),
        name: None,
    };
    let opened = open_split(
        &mut state,
        &host,
        &session,
        &source.id,
        PaneDirection::Right,
        &made,
    );
    assert_eq!(
        shape(&state),
        split(
            SplitDirection::Horizontal,
            0.5,
            tabs(&["%0"]),
            tabs(&["%7"])
        )
    );
    assert_eq!(state.tabs[1].id, opened);
    assert_eq!(
        target(&state, &opened),
        json!({ "kind": "tmux", "session": id("$0"), "block": id("%7"), "name": "deploy" })
    );
    assert_eq!(tab(&state, &opened).title, "deploy");
}

#[test]
fn is_put_in_a_pane_beside_its_tab_in_the_one_shared_strip_in_the_colour_of_its_host() {
    let mut host = build();
    host.rest.insert("color".into(), json!("#22c55e"));
    let session = deploy();
    let source = session.windows[0].terminals[0].clone();
    let mut state = grouped();
    let from = open_terminal(&mut state, &host, &session, &source);
    assert_eq!(tab(&state, &from).color.as_deref(), Some("#22c55e"));
    let made = TmuxMade {
        session: session.id.clone(),
        block: Some(id("%7")),
        name: None,
    };
    let opened = open_split(
        &mut state,
        &host,
        &session,
        &source.id,
        PaneDirection::Down,
        &made,
    );
    assert_eq!(
        shape(&state),
        split(SplitDirection::Vertical, 0.5, tabs(&["%0"]), tabs(&["%7"]))
    );
    assert_eq!(state.active_id.as_ref(), Some(&opened));
    assert_eq!(tab(&state, &opened).color.as_deref(), Some("#22c55e"));
    assert_eq!(tab(&state, &opened).title, "deploy · build-01");
}

// which tabs are a host's (`rexTargetOn`)

#[test]
fn tells_the_tabs_of_a_host_by_its_profile_and_of_a_distribution_by_its_launch() {
    let wanted = TmuxTarget {
        session: Some(id("$0")),
        block: Some(id("%0")),
        name: Some("deploy".into()),
        start_new: false,
    };
    let saved = ListedHost::remote(
        "profile:lab",
        "lab",
        json!({ "kind": "ssh", "target": "lab.example.test", "profileId": "lab", "useConfig": false }),
    );
    let by_address = ListedHost::remote(
        "config:lab.example.test",
        "lab.example.test",
        json!({ "kind": "ssh", "target": "lab.example.test", "useConfig": true }),
    );
    let mut ubuntu = ListedHost {
        key: "wsl:Ubuntu".into(),
        label: "Ubuntu".into(),
        ..ListedHost::default()
    };
    ubuntu.rest.insert("wsl".into(), json!("Ubuntu"));
    let hosts = [&saved, &by_address, &ubuntu, &local()].map(Clone::clone);
    let mut state = store();
    let ids: Vec<String> = hosts
        .iter()
        .map(|host| TmuxCanvas::open(&mut state, host, wanted.clone(), "deploy".into()))
        .collect();
    // Each tab is its own host's and nobody else's: a saved host by its id, one of the
    // configuration by its address, this computer and a distribution by the shell.
    for (index, host) in hosts.iter().enumerate() {
        let of_host: Vec<String> = TmuxCanvas::tmux_tabs(&state, host)
            .into_iter()
            .map(|tab| tab.id)
            .collect();
        assert_eq!(of_host, [ids[index].clone()], "{}", host.key);
        assert_eq!(
            tmux_target(tab(&state, &ids[index]), host).as_ref(),
            Some(&wanted)
        );
    }
    // A distribution's tab starts its shell as its rows do.
    assert_eq!(
        profile(&state, &ids[2]),
        json!({
            "kind": "local",
            "shell": "wsl.exe",
            "args": ["-d", "Ubuntu"],
            "environment": { "kind": "tmux", "session": id("$0"), "block": id("%0"), "name": "deploy" },
        })
    );
    ubuntu.rest.insert("wsl".into(), json!("ubuntu"));
    assert_eq!(TmuxCanvas::tmux_tabs(&state, &ubuntu).len(), 1);
    // A terminal Rex keeps on the host, and an ordinary shell there, are none of tmux.
    let rex: SessionProfile = serde_json::from_value(json!({
        "kind": "ssh",
        "target": "lab.example.test",
        "environment": { "kind": "rex", "session": id("$0"), "block": id("%0") },
    }))
    .expect("a profile");
    TabsState::open(&mut state, rex, "rex");
    TabsState::open(
        &mut state,
        crate::model::ssh_profile("lab.example.test"),
        "lab",
    );
    assert_eq!(TmuxCanvas::tmux_tabs(&state, &by_address).len(), 1);
}
