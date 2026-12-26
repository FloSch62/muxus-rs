//! The tab store under the rules of tmux: the cases of
//! `tests/unit/client/tmux-sessions.test.ts` that open tabs, run over the store itself (the
//! plan's own tests run them over a stand-in), the cases of `new-terminals.test.ts` ("a tab
//! that started its session") and of `rex-session-tabs.test.ts` ("tabs that follow what is
//! read", "what a session's server says while a tab shows it") for a tab of tmux, and what
//! this module adds: the one shared strip, which tabs are a host's, the folder and the size.

use muxus_core::tmux::{
    LayoutDirection, SessionLayout, SessionServer, SplitSide, TmuxMade, TmuxPane, TmuxSession,
    TmuxWindow,
};
use serde_json::{Value, json};

use super::*;
use crate::features::tmux::plan::{
    connect_in_tmux, ended_tabs, new_session_target, open_session, open_split, open_terminal,
    sibling_action, sibling_target,
};
use crate::state::tab_groups::kept_session;
use crate::state::tab_state::{IdGen, WslHome};
use crate::state::tab_titles::rename_patch;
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

/// A session of one window with one shell, as `single()` of `rex-session-tabs.test.ts`.
fn single() -> TmuxSession {
    TmuxSession {
        id: id("$1"),
        label: "deploys".into(),
        server: Some(SessionServer::Tmux),
        active_window: Some(id("@5")),
        windows: vec![window("@5", "bash", vec![pane("%5", "bash")], one("%5"))],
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

fn rename(state: &mut TabsState, id: &str, name: &str) {
    let patch = rename_patch(tab(state, id), name).expect("another name");
    state.update(id, patch);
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
    // A tab that is not connected has nobody to ask.
    assert_eq!(tmux_source(tab(&state, &tab_id)), None);
    state.update(
        &tab_id,
        TabPatch {
            conn_id: Some(Some("conn-7".into())),
            ..TabPatch::default()
        },
    );
    assert_eq!(
        tmux_source(tab(&state, &tab_id)),
        Some(EnvironmentSource::ssh("conn-7"))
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
    let from = open_terminal(&mut state, &host, &session, &source);
    assert_eq!(
        tmux_source(tab(&state, &from)),
        Some(EnvironmentSource::Local)
    );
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
    // A distribution's tab starts its shell as its rows do, and is asked where WSL says.
    assert_eq!(
        profile(&state, &ids[2]),
        json!({
            "kind": "local",
            "shell": "wsl.exe",
            "args": ["-d", "Ubuntu"],
            "environment": { "kind": "tmux", "session": id("$0"), "block": id("%0"), "name": "deploy" },
        })
    );
    assert_eq!(tmux_source(tab(&state, &ids[2])), None);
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

/// `rex-session-tabs.test.ts`, "are told apart by host, and found from one of them".
#[test]
fn finds_the_tabs_of_a_session_from_one_of_them_on_its_host_and_server_only() {
    let saved = ListedHost::remote(
        "profile:lab",
        "saved",
        json!({ "kind": "ssh", "target": "lab.example.test", "profileId": "lab", "useConfig": false }),
    );
    let mut state = store();
    open_session(&mut state, &build(), &deploy());
    open_session(&mut state, &build(), &single());
    open_session(&mut state, &local(), &deploy());
    open_session(&mut state, &saved, &deploy());
    let plain = TabsState::open(
        &mut state,
        crate::model::ssh_profile("build-01"),
        "build-01",
    );
    // What Rex keeps under the same id on the same host is another session.
    let rex: SessionProfile = serde_json::from_value(json!({
        "kind": "ssh",
        "target": "build-01",
        "useConfig": true,
        "environment": { "kind": "rex", "session": id("$0"), "block": "block:a" },
    }))
    .expect("a profile");
    let of_rex = TabsState::open(&mut state, rex, "work · build-01");
    let of = |state: &TabsState, tab_id: &str| -> Vec<String> {
        kept_session_tabs(&state.tabs, tab(state, tab_id))
            .into_iter()
            .map(|tab| tab.title.clone())
            .collect()
    };
    // From one of its tabs: the others of the same session on the same host.
    let logs = state.tabs[2].id.clone();
    assert_eq!(
        of(&state, &logs),
        [
            "deploy · bash · build-01",
            "deploy · tail · build-01",
            "deploy · less · build-01"
        ]
    );
    let here = TmuxCanvas::tmux_tabs(&state, &local())[0].id.clone();
    assert_eq!(
        of(&state, &here),
        ["deploy · bash", "deploy · tail", "deploy · less"]
    );
    let there = TmuxCanvas::tmux_tabs(&state, &saved)[0].id.clone();
    assert_eq!(of(&state, &there).len(), 3);
    assert!(
        of(&state, &there)
            .iter()
            .all(|title| title.ends_with("saved"))
    );
    assert_eq!(of(&state, &of_rex), ["work · build-01"]);
    // A tab that shows no session a server keeps has none, nor one that has not attached.
    assert!(of(&state, &plain).is_empty());
    let straight = connect_in_tmux(&mut state, &build());
    assert!(of(&state, &straight).is_empty());
}

// a tab that started its session (`new-terminals.test.ts`)

fn attachment(session: &str, block: &str, name: &str) -> KeptAttachment {
    KeptAttachment {
        session: session.into(),
        block: block.into(),
        name: Some(name.into()),
    }
}

#[test]
fn comes_back_to_that_session_from_then_on_and_is_named_after_it() {
    let mut state = store();
    let tab_id = TmuxCanvas::open(
        &mut state,
        &build(),
        new_session_target(),
        "Build box".into(),
    );
    assert_eq!(
        target(&state, &tab_id),
        json!({ "kind": "tmux", "startNew": true })
    );
    kept_tab_attached(
        &mut state,
        &tab_id,
        &attachment("session:7", "block:7", "session-3"),
    );
    assert_eq!(
        profile(&state, &tab_id),
        json!({
            "kind": "ssh",
            "target": "build-01",
            "useConfig": true,
            "environment": { "kind": "tmux", "session": "session:7", "block": "block:7", "name": "session-3" },
        })
    );
    assert_eq!(tab(&state, &tab_id).title, "session-3 · Build box");
}

#[test]
fn is_named_after_the_session_alone_on_this_computer() {
    let mut state = store();
    let tab_id = TmuxCanvas::open(
        &mut state,
        &local(),
        new_session_target(),
        "Terminal".into(),
    );
    kept_tab_attached(
        &mut state,
        &tab_id,
        &attachment("session:7", "block:7", "session-3"),
    );
    assert_eq!(
        profile(&state, &tab_id),
        json!({
            "kind": "local",
            "environment": { "kind": "tmux", "session": "session:7", "block": "block:7", "name": "session-3" },
        })
    );
    assert_eq!(tab(&state, &tab_id).title, "session-3");
}

#[test]
fn keeps_its_title_when_it_attached_to_a_session_it_was_opened_for() {
    let mut state = store();
    let wanted = TmuxTarget {
        name: Some("work".into()),
        ..TmuxTarget::default()
    };
    let tab_id = TmuxCanvas::open(&mut state, &build(), wanted, "work · build-01".into());
    kept_tab_attached(
        &mut state,
        &tab_id,
        &attachment("session:1", "block:1", "work"),
    );
    assert_eq!(tab(&state, &tab_id).title, "work · build-01");
    // Attached again after a reconnect: still its own title, and the pane it shows now.
    kept_tab_attached(
        &mut state,
        &tab_id,
        &attachment("session:1", "block:2", "work"),
    );
    assert_eq!(tab(&state, &tab_id).title, "work · build-01");
    assert_eq!(target(&state, &tab_id)["block"], json!("block:2"));
    // Connected straight into tmux, the tab is called after tmux and its host and stays so.
    let straight = connect_in_tmux(&mut state, &build());
    assert_eq!(target(&state, &straight), json!({ "kind": "tmux" }));
    kept_tab_attached(
        &mut state,
        &straight,
        &attachment("session:1", "block:3", "work"),
    );
    assert_eq!(tab(&state, &straight).title, "tmux · build-01");
    assert_eq!(
        target(&state, &straight),
        json!({ "kind": "tmux", "session": "session:1", "block": "block:3", "name": "work" })
    );
}

#[test]
fn does_not_rename_itself_a_second_time_after_reconnecting() {
    let mut state = store();
    let tab_id = TmuxCanvas::open(
        &mut state,
        &build(),
        new_session_target(),
        "build-01".into(),
    );
    kept_tab_attached(
        &mut state,
        &tab_id,
        &attachment("session:7", "block:7", "session-3"),
    );
    kept_tab_attached(
        &mut state,
        &tab_id,
        &attachment("session:7", "block:8", "session-3"),
    );
    assert_eq!(tab(&state, &tab_id).title, "session-3 · build-01");
    // A name the person gave the tab before it attached stays, over the one it would have.
    let named = TmuxCanvas::open(
        &mut state,
        &build(),
        new_session_target(),
        "build-01".into(),
    );
    rename(&mut state, &named, "mine");
    kept_tab_attached(
        &mut state,
        &named,
        &attachment("session:8", "block:9", "session-4"),
    );
    assert_eq!(tab(&state, &named).title, "mine");
    assert_eq!(
        tab(&state, &named).auto_title.as_deref(),
        Some("session-4 · build-01")
    );
    // A tab that is gone, and one that shows no kept terminal, are left alone.
    let plain = TabsState::open(
        &mut state,
        crate::model::ssh_profile("build-01"),
        "build-01",
    );
    let before = state.tabs.clone();
    kept_tab_attached(
        &mut state,
        &plain,
        &attachment("session:7", "block:7", "session-3"),
    );
    kept_tab_attached(
        &mut state,
        "no-such-tab",
        &attachment("session:7", "block:7", "x"),
    );
    assert_eq!(state.tabs, before);
}

// tabs that follow what is read (`rex-session-tabs.test.ts`)

#[test]
fn follow_the_name_of_their_session_and_the_program_in_their_pane() {
    let (host, session) = (build(), deploy());
    let mut state = store();
    open_session(&mut state, &host, &session);
    // Nothing new: nothing changes.
    let before = state.tabs.clone();
    assert!(!follow_tmux_reading(
        &mut state,
        &host,
        std::slice::from_ref(&session)
    ));
    assert_eq!(state.tabs, before);
    let mut later = session.clone();
    later.windows[1].terminals[1] = pane("%2", "make");
    assert!(follow_tmux_reading(
        &mut state,
        &host,
        std::slice::from_ref(&later)
    ));
    assert_eq!(
        titles(&state),
        [
            "deploy · bash · build-01",
            "deploy · tail · build-01",
            "deploy · make · build-01"
        ]
    );
    // Renamed on the server: asked for by its new name from then on, and called by it.
    later.label = "rollouts".into();
    assert!(follow_tmux_reading(&mut state, &host, &[later]));
    assert_eq!(
        titles(&state),
        [
            "rollouts · bash · build-01",
            "rollouts · tail · build-01",
            "rollouts · make · build-01"
        ]
    );
    for tab in &state.tabs {
        assert_eq!(target(&state, &tab.id)["name"], json!("rollouts"));
    }
}

#[test]
fn keep_a_title_the_person_gave_them_and_still_learn_the_new_name() {
    let host = build();
    let mut state = store();
    open_session(&mut state, &host, &single());
    assert_eq!(titles(&state), ["deploys · build-01"]);
    let tab_id = state.tabs[0].id.clone();
    rename(&mut state, &tab_id, "my deploys");
    let mut renamed = single();
    renamed.label = "rollouts".into();
    assert!(follow_tmux_reading(&mut state, &host, &[renamed]));
    assert_eq!(tab(&state, &tab_id).title, "my deploys");
    assert_eq!(target(&state, &tab_id)["name"], json!("rollouts"));
    rename(&mut state, &tab_id, "");
    assert_eq!(tab(&state, &tab_id).title, "rollouts · build-01");
}

#[test]
fn leave_the_tabs_of_other_hosts_and_of_sessions_that_are_gone_alone() {
    let mut state = store();
    open_session(&mut state, &build(), &single());
    open_session(&mut state, &local(), &single());
    let before = state.tabs.clone();
    assert!(!follow_tmux_reading(&mut state, &build(), &[]));
    let mut other = single();
    other.id = id("$9");
    other.label = "rollouts".into();
    assert!(!follow_tmux_reading(&mut state, &build(), &[other]));
    assert_eq!(state.tabs, before);
    // A reading of one host renames its own tab only.
    let mut renamed = single();
    renamed.label = "rollouts".into();
    assert!(follow_tmux_reading(&mut state, &build(), &[renamed]));
    assert_eq!(titles(&state), ["rollouts · build-01", "deploys"]);
}

// what a session's server says while a tab shows it (`rex-session-tabs.test.ts`)

#[test]
fn renames_a_tab_of_a_host_whose_sessions_are_not_listed_from_the_name_alone() {
    let mut state = store();
    let wanted = TmuxTarget {
        session: Some("session:one".into()),
        block: Some("block:x".into()),
        name: Some("deploys".into()),
        start_new: false,
    };
    let tab_id = TmuxCanvas::open(&mut state, &build(), wanted, "deploys · build-01".into());
    assert!(kept_session_news(
        &mut state,
        &tab_id,
        Some("rollouts"),
        false
    ));
    assert_eq!(tab(&state, &tab_id).title, "rollouts · build-01");
    assert_eq!(target(&state, &tab_id)["name"], json!("rollouts"));
    // A title of the person's own stays.
    rename(&mut state, &tab_id, "prod");
    assert!(kept_session_news(
        &mut state,
        &tab_id,
        Some("releases"),
        false
    ));
    assert_eq!(tab(&state, &tab_id).title, "prod");
    // Taken away again, the tab is called what the session is called by now.
    rename(&mut state, &tab_id, "");
    assert_eq!(tab(&state, &tab_id).title, "releases · build-01");
}

#[test]
fn asks_for_a_listed_session_by_its_new_name_at_once_and_is_renamed_by_the_reading() {
    let host = local();
    let mut state = store();
    open_session(&mut state, &host, &single());
    let tab_id = state.tabs[0].id.clone();
    assert_eq!(tab(&state, &tab_id).title, "deploys");
    // The tab asks for the session by its new name before anything was read.
    assert!(kept_session_news(
        &mut state,
        &tab_id,
        Some("fix-login-redirect"),
        true
    ));
    assert_eq!(
        target(&state, &tab_id),
        json!({ "kind": "tmux", "session": id("$1"), "block": id("%5"), "name": "fix-login-redirect" })
    );
    assert_eq!(tab(&state, &tab_id).title, "deploys");
    let mut renamed = single();
    renamed.label = "fix-login-redirect".into();
    assert!(follow_tmux_reading(&mut state, &host, &[renamed]));
    assert_eq!(tab(&state, &tab_id).title, "fix-login-redirect");
}

#[test]
fn leaves_tabs_that_show_no_kept_terminal_alone() {
    let mut state = store();
    let plain = TabsState::open(
        &mut state,
        crate::model::ssh_profile("build-01"),
        "build-01",
    );
    // One that has not attached yet has no session to be renamed.
    let waiting = TmuxCanvas::open(
        &mut state,
        &build(),
        new_session_target(),
        "build-01".into(),
    );
    let shown = attached(&mut state);
    let before = state.tabs.clone();
    assert!(!kept_session_news(
        &mut state,
        &plain,
        Some("rollouts"),
        false
    ));
    assert!(!kept_session_news(
        &mut state,
        &waiting,
        Some("rollouts"),
        false
    ));
    assert!(!kept_session_news(
        &mut state,
        "no-such-tab",
        Some("rollouts"),
        false
    ));
    // Something else of the session changed, or its name is the one the tab knows.
    assert!(!kept_session_news(&mut state, &shown, None, false));
    assert!(!kept_session_news(
        &mut state,
        &shown,
        Some("deploy"),
        false
    ));
    assert_eq!(state.tabs, before);
}

// the folder and the size a pane has on its server

#[test]
fn takes_the_folder_tmux_tells_as_it_takes_a_shells_own_report() {
    let mut state = store();
    let tab_id = attached(&mut state);
    assert!(follow_kept_cwd(&mut state, &tab_id, "/srv/app"));
    assert_eq!(
        tab(&state, &tab_id).terminal_cwd.as_deref(),
        Some("/srv/app")
    );
    // Told again, nothing changes; and only a full path is a folder.
    assert!(!follow_kept_cwd(&mut state, &tab_id, "/srv/app"));
    assert!(!follow_kept_cwd(&mut state, &tab_id, "app"));
    assert!(!follow_kept_cwd(&mut state, &tab_id, ""));
    assert!(!follow_kept_cwd(&mut state, "no-such-tab", "/srv"));
    assert_eq!(
        tab(&state, &tab_id).terminal_cwd.as_deref(),
        Some("/srv/app")
    );
    // This computer knows the files of a distribution by their Windows paths.
    state.update(
        &tab_id,
        TabPatch {
            wsl: Some(Some(WslHome {
                distribution: "Ubuntu".into(),
                home: "/home/me".into(),
            })),
            ..TabPatch::default()
        },
    );
    assert!(follow_kept_cwd(&mut state, &tab_id, "/home/me/app"));
    assert_eq!(
        tab(&state, &tab_id).terminal_cwd.as_deref(),
        Some(r"\\wsl.localhost\Ubuntu\home\me\app")
    );
}

#[test]
fn is_drawn_at_the_size_its_server_gives_it_until_its_pane_fits_that() {
    let cells = |cols, rows| TerminalCells { cols, rows };
    // What fits the pane is the terminal's own size.
    assert_eq!(pinned_size(cells(120, 40), Some(cells(120, 40))), None);
    // Larger than its pane, part of it is beyond the edge: said.
    assert_eq!(
        pinned_size(cells(132, 40), Some(cells(120, 40))),
        Some(PinnedSize {
            cells: cells(132, 40),
            noted: true
        })
    );
    // A few cells short, as a pane beside two stacked ones is: kept, not said.
    assert_eq!(
        pinned_size(cells(120, 38), Some(cells(120, 40))),
        Some(PinnedSize {
            cells: cells(120, 38),
            noted: false
        })
    );
    // Before the pane was measured there is nothing to compare with.
    assert_eq!(
        pinned_size(cells(80, 24), None),
        Some(PinnedSize {
            cells: cells(80, 24),
            noted: true
        })
    );
}
