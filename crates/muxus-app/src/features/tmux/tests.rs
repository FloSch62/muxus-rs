//! `tests/unit/client/tmux-sessions.test.ts`, and what this module adds to it. The case
//! "leaves a Rex session to the window Rex has in front" is Rex's.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};

use muxus_core::tmux::{
    LayoutDirection, SessionLayout, SessionServer, SplitSide, TmuxAction, TmuxActionResponse,
    TmuxEnvironment, TmuxMade, TmuxPane, TmuxReadingResponse, TmuxSession, TmuxWindow,
};
use muxus_session::environments::EnvironmentSource;
use muxus_session::tmux::terminal::TmuxTarget;
use serde_json::{Value, json};

use super::actions::{self, TmuxApi};
use super::dialogs::{
    TmuxAnswer, TmuxQuestion, end_session_question, new_session_prompt, prompt_answer,
    rename_session_prompt, tmux_name_problem,
};
use super::names::*;
use super::pinned_size::{TerminalCells, pinned_size_noted};
use super::plan::*;
use super::records::*;
use crate::state::tabs::{IdGen, TabsState};
use crate::state::workspace_layout::{PaneDirection, PaneNode, SplitDirection, parent_split};

fn build() -> ListedHost {
    ListedHost::remote(
        "config:build-01",
        "build-01",
        json!({ "kind": "ssh", "target": "build-01", "useConfig": true }),
    )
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

fn halves(direction: LayoutDirection, ratio: f64, first: &str, second: &str) -> SessionLayout {
    SessionLayout::Split {
        direction,
        ratio,
        first: Box::new(one(first)),
        second: Box::new(one(second)),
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
                halves(LayoutDirection::Horizontal, 0.6, "%1", "%2"),
            ),
        ],
    }
}

fn record(extra: Value) -> TmuxHostRecord {
    let mut base = json!({
        "key": "config:build-01",
        "label": "build-01",
        "profile": { "kind": "ssh", "target": "build-01", "useConfig": true },
        "running": false,
        "sessions": [],
        "seenAt": 1,
    });
    if let (Some(base), Some(extra)) = (base.as_object_mut(), extra.as_object()) {
        base.extend(extra.clone());
    }
    serde_json::from_value(base).expect("a record")
}

fn kept() -> Value {
    serde_json::to_value(deploy()).expect("a session")
}

/// A window's tabs, with what each tab of a pane is attached to.
struct Canvas {
    state: TabsState,
    targets: HashMap<String, (String, TmuxTarget)>,
}

impl Canvas {
    fn new() -> Self {
        Self {
            state: TabsState::with_pane("pane-test", IdGen::sequential()),
            targets: HashMap::new(),
        }
    }

    fn target(&self, tab: &str) -> &TmuxTarget {
        &self.targets[tab].1
    }

    fn front(&self) -> &TmuxTarget {
        self.target(self.state.active_id.as_deref().expect("a tab in front"))
    }

    /// The canvas as nested lists of the panes' tmux ids, with each split's direction and share.
    fn shape(&self) -> Shape {
        fn of(canvas: &Canvas, node: &PaneNode) -> Shape {
            match node {
                PaneNode::Pane(leaf) => Shape::Tabs(
                    canvas
                        .state
                        .tabs
                        .iter()
                        .filter(|tab| tab.pane_id == leaf.id)
                        .filter_map(|tab| canvas.target(&tab.id).block.clone())
                        .map(|block| block.replace("1796800000", ""))
                        .collect(),
                ),
                PaneNode::Split(split) => Shape::Split(
                    split.direction,
                    (split.ratio * 100.).round() / 100.,
                    split
                        .children
                        .iter()
                        .map(|child| of(canvas, child))
                        .collect(),
                ),
            }
        }
        of(self, &self.state.root)
    }
}

#[derive(Debug, PartialEq)]
enum Shape {
    Tabs(Vec<String>),
    Split(SplitDirection, f64, Vec<Shape>),
}

fn tabs(ids: &[&str]) -> Shape {
    Shape::Tabs(ids.iter().map(|id| id.to_string()).collect())
}

impl TmuxCanvas for Canvas {
    fn tmux_tabs(&self, host: &ListedHost) -> Vec<TmuxTab> {
        self.state
            .tabs
            .iter()
            .filter_map(|tab| {
                let (key, target) = self.targets.get(&tab.id)?;
                (*key == host.key).then(|| TmuxTab {
                    id: tab.id.clone(),
                    pane: tab.pane_id.clone(),
                    target: target.clone(),
                })
            })
            .collect()
    }

    fn open(&mut self, host: &ListedHost, target: TmuxTarget, title: String) -> String {
        let id = self.state.open(crate::model::local_profile(), title);
        self.targets.insert(id.clone(), (host.key.clone(), target));
        id
    }

    fn activate(&mut self, tab: &str) {
        self.state.activate(tab);
    }

    fn active_tab(&self) -> Option<String> {
        self.state.active_id.clone()
    }

    fn active_pane(&self) -> String {
        self.state.active_pane_id.clone()
    }

    fn focus_pane(&mut self, pane: &str) {
        self.state.focus_pane(pane);
    }

    fn pane_of(&self, tab: &str) -> Option<String> {
        self.state.tab(tab).map(|tab| tab.pane_id.clone())
    }

    fn split(
        &mut self,
        pane: &str,
        direction: PaneDirection,
        ratio: Option<f64>,
    ) -> Option<String> {
        let added = self.state.split(pane, direction)?;
        let split = parent_split(&self.state.root, &added).map(|(split, _)| split.id.clone());
        if let (Some(split), Some(ratio)) = (split, ratio) {
            self.state.resize_split(&split, ratio);
        }
        Some(added)
    }
}

/// What tmux is asked and what it answers, in place of the backend.
#[derive(Default)]
struct Asked {
    answers: RefCell<VecDeque<TmuxActionResponse>>,
    asked: RefCell<Vec<(EnvironmentSource, Value)>>,
}

impl Asked {
    fn answering(answer: TmuxActionResponse) -> Self {
        let asked = Self::default();
        asked.answers.borrow_mut().push_back(answer);
        asked
    }
}

impl TmuxApi for Asked {
    async fn sessions(&self, _: EnvironmentSource, _: bool) -> Result<TmuxReadingResponse, String> {
        Ok(TmuxReadingResponse::default())
    }

    async fn act(
        &self,
        source: EnvironmentSource,
        action: TmuxAction,
    ) -> Result<TmuxActionResponse, String> {
        self.asked.borrow_mut().push((source, action.to_wire()));
        Ok(self.answers.borrow_mut().pop_front().expect("an answer"))
    }
}

fn made(block: &str) -> TmuxActionResponse {
    TmuxActionResponse {
        ok: true,
        output: String::new(),
        made: Some(TmuxMade {
            session: id("$0"),
            block: Some(id(block)),
            name: None,
        }),
    }
}

fn attached() -> TmuxTarget {
    TmuxTarget {
        session: Some(id("$0")),
        block: Some(id("%0")),
        name: Some("deploy".into()),
        start_new: false,
    }
}

// a tmux session opened from the list

#[test]
fn is_laid_out_the_way_its_split_window_is_though_the_window_in_front_is_one_pane() {
    let mut canvas = Canvas::new();
    open_session(&mut canvas, &build(), &deploy());
    // The shell of the window in front is a tab behind the split.
    assert_eq!(
        canvas.shape(),
        Shape::Split(
            SplitDirection::Horizontal,
            0.6,
            vec![tabs(&["%0", "%1"]), tabs(&["%2"])]
        )
    );
    assert_eq!(canvas.front().session, Some(id("$0")));
    assert_eq!(canvas.front().block, Some(id("%1")));
}

#[test]
fn is_laid_out_the_way_the_window_in_front_is_when_that_one_is_split() {
    let mut session = deploy();
    session.windows.push(window(
        "@2",
        "top",
        vec![pane("%3", "top"), pane("%4", "bash")],
        halves(LayoutDirection::Vertical, 0.5, "%3", "%4"),
    ));
    session.active_window = Some(id("@2"));
    let mut canvas = Canvas::new();
    open_session(&mut canvas, &build(), &session);
    assert_eq!(
        canvas.shape(),
        Shape::Split(
            SplitDirection::Vertical,
            0.5,
            vec![tabs(&["%0", "%1", "%2", "%3"]), tabs(&["%4"])]
        )
    );
    assert_eq!(canvas.front().block, Some(id("%3")));
}

#[test]
fn opens_as_tabs_when_none_of_its_windows_is_split() {
    let mut session = deploy();
    session.windows[1] = window("@1", "logs", vec![pane("%1", "tail")], one("%1"));
    let mut canvas = Canvas::new();
    open_session(&mut canvas, &build(), &session);
    assert_eq!(canvas.shape(), tabs(&["%0", "%1"]));
    assert_eq!(canvas.front().block, Some(id("%0")));
}

#[test]
fn comes_to_the_front_when_it_is_open_and_gets_the_panes_it_lacks() {
    let (host, session) = (build(), deploy());
    let mut canvas = Canvas::new();
    let first = open_terminal(
        &mut canvas,
        &host,
        &session,
        &session.windows[0].terminals[0],
    );
    assert_eq!(
        canvas.state.tab(&first).map(|tab| tab.title.as_str()),
        Some("deploy · bash · build-01")
    );
    // Some of it is on screen: the rest joins those tabs, the first of the rest in front.
    open_session(&mut canvas, &host, &session);
    assert_eq!(canvas.shape(), tabs(&["%0", "%1", "%2"]));
    assert_eq!(canvas.front().block, Some(id("%1")));
    // All of it is on screen: a tab of it that is in front stays there.
    open_session(&mut canvas, &host, &session);
    assert_eq!(canvas.state.tabs.len(), 3);
    assert_eq!(canvas.front().block, Some(id("%1")));
    // Asking for a pane that has a tab brings the tab forward.
    assert_eq!(
        open_terminal(
            &mut canvas,
            &host,
            &session,
            &session.windows[0].terminals[0]
        ),
        first
    );
    assert_eq!(canvas.front().block, Some(id("%0")));
    assert_eq!(
        ended_tabs(&canvas, &host, &session.id, Some(&[id("%2")])).len(),
        1
    );
    assert_eq!(ended_tabs(&canvas, &host, &session.id, None).len(), 3);
    assert!(ended_tabs(&canvas, &ListedHost::local(), &session.id, None).is_empty());
}

#[test]
fn lays_every_split_window_out_in_a_shared_strip() {
    struct Shared(Canvas, Vec<Tiled>);
    impl TmuxCanvas for Shared {
        fn tmux_tabs(&self, host: &ListedHost) -> Vec<TmuxTab> {
            self.0.tmux_tabs(host)
        }
        fn open(&mut self, host: &ListedHost, target: TmuxTarget, title: String) -> String {
            self.0.open(host, target, title)
        }
        fn activate(&mut self, tab: &str) {
            self.0.activate(tab);
        }
        fn active_tab(&self) -> Option<String> {
            self.0.active_tab()
        }
        fn active_pane(&self) -> String {
            self.0.active_pane()
        }
        fn focus_pane(&mut self, pane: &str) {
            self.0.focus_pane(pane);
        }
        fn pane_of(&self, tab: &str) -> Option<String> {
            self.0.pane_of(tab)
        }
        fn split(
            &mut self,
            pane: &str,
            direction: PaneDirection,
            ratio: Option<f64>,
        ) -> Option<String> {
            self.0.split(pane, direction, ratio)
        }
        fn shared_strip(&self) -> bool {
            true
        }
        fn show_together(&mut self, tiled: &Tiled) {
            self.1.push(tiled.clone());
        }
    }
    let mut session = deploy();
    session.windows[1].layout = Some(halves(LayoutDirection::Horizontal, 0.97, "%1", "%2"));
    let mut canvas = Shared(Canvas::new(), Vec::new());
    open_session(&mut canvas, &build(), &session);
    let [
        Tiled::Split {
            direction,
            ratio,
            first,
            second,
        },
    ] = canvas.1.as_slice()
    else {
        panic!("one window laid out: {:?}", canvas.1);
    };
    assert_eq!((*direction, *ratio), (SplitDirection::Horizontal, 0.9));
    let (Tiled::Tab(first), Tiled::Tab(second)) = (first.as_ref(), second.as_ref()) else {
        panic!("two tabs");
    };
    assert_eq!(canvas.0.target(first).block, Some(id("%1")));
    assert_eq!(canvas.0.target(second).block, Some(id("%2")));
    // The tree as the canvas takes it: each tab in its pane, the split named after the first.
    let node = canvas.1[0]
        .pane_node(&|tab| Some(format!("pane-of-{tab}")))
        .expect("a canvas");
    let split = node.as_split().expect("a split");
    assert_eq!(split.id, format!("kept-pane-of-{first}"));
    assert_eq!(
        split.children[1]
            .as_pane()
            .and_then(|pane| pane.active_tab_id.clone()),
        Some(second.clone())
    );
}

// a tmux pane split from its tab

#[tokio::test]
async fn is_split_in_tmux_the_way_the_pane_is_split_here_so_tmux_keeps_the_arrangement() {
    let api = Asked::answering(made("%5"));
    let action = sibling_action(&attached(), Some(SplitSide::Down)).expect("an action");
    let answer = actions::act_for_tab(&api, Some(EnvironmentSource::ssh("conn-7")), action)
        .await
        .expect("made");
    assert_eq!(
        api.asked.borrow()[0],
        (
            EnvironmentSource::ssh("conn-7"),
            json!({ "kind": "tmux", "action": "split", "session": id("$0"), "block": id("%0"), "direction": "down" })
        )
    );
    assert_eq!(
        sibling_target(&attached(), answer.made.as_ref().expect("a pane")),
        TmuxTarget {
            session: Some(id("$0")),
            block: Some(id("%5")),
            name: Some("deploy".into()),
            start_new: false,
        }
    );
}

#[tokio::test]
async fn gets_a_window_of_its_own_when_the_tab_is_duplicated() {
    let api = Asked::answering(made("%6"));
    let action = sibling_action(&attached(), None).expect("an action");
    actions::act_for_tab(&api, Some(EnvironmentSource::Local), action)
        .await
        .expect("made");
    assert_eq!(
        api.asked.borrow()[0].1,
        json!({ "kind": "tmux", "action": "new-window", "session": id("$0") })
    );
    // A tab that has not attached yet has nothing to split, and one without a connection says so.
    assert_eq!(sibling_action(&new_session_target(), None), None);
    let action = sibling_action(&attached(), None).expect("an action");
    assert_eq!(
        actions::act_for_tab(&api, None, action).await,
        Err("The session is not connected.".into())
    );
}

#[tokio::test]
async fn says_what_tmux_said_when_the_pane_is_too_small_to_split() {
    let refused = |output: &str| TmuxActionResponse {
        ok: false,
        output: output.into(),
        made: None,
    };
    let api = Asked::answering(refused("no space for new pane"));
    let action = sibling_action(&attached(), Some(SplitSide::Right)).expect("an action");
    assert_eq!(
        actions::act(&api, EnvironmentSource::Local, action.clone()).await,
        Err("no space for new pane".into())
    );
    let api = Asked::answering(refused(""));
    assert_eq!(
        actions::act(&api, EnvironmentSource::Local, action).await,
        Err("tmux refused.".into())
    );
}

#[tokio::test]
async fn is_put_beside_the_tab_it_was_split_from_when_the_list_asks_for_it() {
    let (host, session) = (ListedHost::local(), deploy());
    let source = session.windows[0].terminals[0].clone();
    let mut canvas = Canvas::new();
    open_terminal(&mut canvas, &host, &session, &source);
    let api = Asked::answering(made("%7"));
    let answer = actions::act(
        &api,
        EnvironmentSource::Local,
        actions::split(&session, &source, SplitSide::Right),
    )
    .await
    .expect("made");
    assert_eq!(
        api.asked.borrow()[0],
        (
            EnvironmentSource::Local,
            json!({ "kind": "tmux", "action": "split", "session": session.id, "block": id("%0"), "direction": "right" })
        )
    );
    let opened = open_split(
        &mut canvas,
        &host,
        &session,
        &source.id,
        PaneDirection::Right,
        answer.made.as_ref().expect("a pane"),
    );
    assert_eq!(
        canvas.shape(),
        Shape::Split(
            SplitDirection::Horizontal,
            0.5,
            vec![tabs(&["%0"]), tabs(&["%7"])]
        )
    );
    assert_eq!(canvas.target(&opened).block, Some(id("%7")));
    assert_eq!(
        canvas.state.tab(&opened).map(|tab| tab.title.as_str()),
        Some("deploy")
    );
}

// what a host keeps sessions in

#[test]
fn is_named_after_what_was_found_and_tmux_only_where_it_keeps_something_or_is_all_there_is() {
    assert_eq!(server_name(SessionServer::Tmux), "tmux");
    assert_eq!(server_name(SessionServer::Rex), "Rex");
    assert_eq!(kept_servers_label(None), "Rex");
    // A record from before tmux was read.
    assert_eq!(kept_servers_label(Some(&record(json!({})))), "Rex");
    let label = |extra: Value| kept_servers_label(Some(&record(extra)));
    assert_eq!(
        label(json!({ "servers": ["tmux"], "sessions": [kept()] })),
        "tmux"
    );
    assert_eq!(label(json!({ "servers": ["tmux"] })), "tmux");
    assert_eq!(label(json!({ "servers": ["rex", "tmux"] })), "Rex");
    assert_eq!(
        label(json!({ "servers": ["rex", "tmux"], "sessions": [kept()] })),
        "Rex and tmux"
    );
}

#[test]
fn lists_a_host_for_its_rex_and_for_its_tmux_only_when_that_keeps_a_session() {
    let listed = |extra: Value| record_listed(Some(&record(extra)));
    assert!(listed(json!({ "servers": ["rex"] })));
    assert!(!listed(json!({ "servers": ["tmux"] })));
    assert!(listed(json!({ "servers": ["tmux"], "sessions": [kept()] })));
    assert!(!listed(
        json!({ "servers": ["tmux"], "sessions": [kept()], "hidden": true })
    ));
    let mut tmux = TmuxEnvironment {
        version: None,
        sessions: Vec::new(),
        unsupported: None,
    };
    assert!(!tmux_listable(&tmux));
    tmux.sessions.push(deploy());
    assert!(tmux_listable(&tmux));
}

#[test]
fn offers_a_new_terminal_in_each_server_tabs_can_attach_to() {
    use SessionServer::{Rex, Tmux};
    let servers = |extra: Value| session_servers_of(Some(&record(extra)));
    assert_eq!(session_servers_of(None), []);
    assert_eq!(servers(json!({})), [Rex]);
    assert_eq!(servers(json!({ "servers": ["rex", "tmux"] })), [Rex, Tmux]);
    assert_eq!(servers(json!({ "servers": ["tmux"] })), [Tmux]);
    // A tmux older than control mode needs, and a host reached with the system's ssh: listed, not attached to.
    assert_eq!(
        servers(
            json!({ "servers": ["tmux"], "tmux": { "version": "2.9", "unsupported": "too old" } })
        ),
        []
    );
    assert_eq!(
        servers(json!({ "servers": ["rex", "tmux"], "systemOpenSsh": true })),
        [Rex]
    );
    assert_eq!(
        servers(json!({ "servers": ["rex", "tmux"], "hidden": true })),
        []
    );
}

#[test]
fn starts_tmux_with_its_first_session_and_rex_only_where_its_server_runs_or_can_be_started() {
    use SessionServer::{Rex, Tmux};
    let both = record(json!({ "servers": ["rex", "tmux"] }));
    assert_eq!(startable_servers_of(Some(&both), true), [Tmux]);
    let running = record(json!({ "servers": ["rex", "tmux"], "running": true }));
    assert_eq!(startable_servers_of(Some(&running), true), [Rex, Tmux]);
    assert_eq!(startable_servers_of(Some(&both), false), [Rex, Tmux]);
}

#[test]
fn puts_new_terminals_in_tmux_where_they_are_set_to_be_and_tmux_was_found() {
    use SessionServer::{Rex, Tmux};
    let both = record(json!({ "servers": ["rex", "tmux"] }));
    let plain = record(json!({ "key": "config:plain", "servers": ["rex"] }));
    assert_eq!(new_terminals_server(Some(&both), Some(Tmux)), Some(Tmux));
    assert_eq!(new_terminals_server(Some(&plain), Some(Tmux)), None);
    assert_eq!(new_terminals_server(None, Some(Tmux)), None);
    assert_eq!(new_terminals_server(Some(&both), Some(Rex)), Some(Rex));
    assert_eq!(new_terminals_server(Some(&plain), Some(Rex)), Some(Rex));
    // New terminals set to be ordinary ones, or to ask.
    assert_eq!(new_terminals_server(Some(&both), None), None);
}

#[test]
fn names_a_tmux_pane_through_its_window_which_a_pane_that_shares_one_cannot_be() {
    let kept = deploy();
    let (alone, shared) = (&kept.windows[0], &kept.windows[1]);
    assert!(actions::can_rename_terminal(&kept, &alone.terminals[0]));
    assert!(!actions::can_rename_terminal(&kept, &shared.terminals[0]));
    let rex = TmuxSession {
        server: None,
        ..kept.clone()
    };
    assert!(actions::can_rename_terminal(&rex, &shared.terminals[0]));
    assert_eq!(
        actions::rename_terminal(&kept, &alone.terminals[0], " Shell ")
            .map(|action| action.to_wire()),
        Some(
            json!({ "kind": "tmux", "action": "rename-window", "session": id("$0"), "window": id("@0"), "name": "Shell" })
        )
    );
    assert_eq!(
        actions::rename_terminal(&kept, &shared.terminals[0], "Logs"),
        None
    );
    // The name it has asks for nothing; no name gives the window back to its program.
    assert_eq!(actions::rename_window(&kept, alone, ""), None);
    let named = TmuxWindow {
        named: Some(true),
        ..alone.clone()
    };
    assert_eq!(actions::rename_window(&kept, &named, "bash"), None);
    assert!(matches!(
        actions::rename_window(&kept, &named, ""),
        Some(TmuxAction::RenameWindow { name, .. }) if name.is_empty()
    ));
}

// a terminal drawn at the size its server gives it

const FITS: Option<TerminalCells> = Some(TerminalCells {
    cols: 120,
    rows: 40,
});

fn cells(cols: u32, rows: u32) -> TerminalCells {
    TerminalCells { cols, rows }
}

#[test]
fn says_so_when_it_is_larger_than_its_pane_in_either_direction() {
    assert!(pinned_size_noted(cells(121, 40), FITS));
    assert!(pinned_size_noted(cells(80, 41), FITS));
    // Before the pane was measured, nothing says the size is close.
    assert!(pinned_size_noted(cells(80, 24), None));
}

#[test]
fn says_nothing_when_it_is_a_few_cells_short_as_a_pane_beside_two_stacked_ones_is() {
    assert!(!pinned_size_noted(cells(120, 36), FITS));
    assert!(!pinned_size_noted(cells(117, 40), FITS));
    assert!(!pinned_size_noted(cells(120, 34), FITS));
    // In a small pane four cells are the most that goes without saying.
    assert!(!pinned_size_noted(cells(20, 6), Some(cells(20, 10))));
    assert!(pinned_size_noted(cells(20, 5), Some(cells(20, 10))));
}

#[test]
fn says_so_when_it_leaves_much_of_its_pane_empty() {
    assert!(pinned_size_noted(cells(120, 33), FITS));
    assert!(pinned_size_noted(cells(80, 40), FITS));
}

// what is remembered of a host

#[test]
fn remembers_a_host_s_tmux_beside_what_is_known_of_its_rex() {
    let host = build();
    let found = TmuxFound::Found(TmuxEnvironment {
        version: Some("3.3a".into()),
        sessions: vec![deploy()],
        unsupported: None,
    });
    // A host nothing was known of.
    let Remembered::Record(first) = remember_tmux(&host, None, &found, 5_000) else {
        panic!("a record");
    };
    assert_eq!(
        serde_json::to_value(&*first).expect("json"),
        json!({
            "key": "config:build-01",
            "label": "build-01",
            "profile": { "kind": "ssh", "target": "build-01", "useConfig": true },
            "running": false,
            "servers": ["tmux"],
            "tmux": { "version": "3.3a" },
            "sessions": [kept()],
            "seenAt": 5_000,
        })
    );
    assert_eq!(first.tmux_sessions(), [deploy()]);
    assert_eq!(first.host(), host);
    // The same again within the minute is nothing to write; later only the time is.
    assert_eq!(
        remember_tmux(&host, Some(&first), &found, 20_000),
        Remembered::Unchanged
    );
    let Remembered::Record(later) = remember_tmux(&host, Some(&first), &found, 70_000) else {
        panic!("a record");
    };
    assert_eq!(later.seen_at, 70_000);

    // A host with Rex: what is Rex's stays as it was read, whatever it holds.
    let rex =
        json!({ "id": "session:1", "label": "work", "windows": [], "pinned": { "by": "rex" } });
    let known = record(json!({
        "running": true,
        "version": "0.9.1",
        "sessions": [rex],
        "sessionOrder": ["session:1", "gone"],
        "monitorSessions": true,
        "asks": true,
    }));
    let Remembered::Record(both) = remember_tmux(&host, Some(&known), &found, 5_000) else {
        panic!("a record");
    };
    assert_eq!(
        both.servers,
        Some(vec![SessionServer::Rex, SessionServer::Tmux])
    );
    assert_eq!(both.sessions, [rex.clone(), kept()]);
    assert_eq!(both.rest.get("version"), Some(&json!("0.9.1")));
    assert_eq!(both.session_order, Some(vec!["session:1".to_string()]));
    assert!(both.running && both.monitors() && both.asks == Some(true));
    assert_eq!(kept_servers_label(Some(&both)), "Rex and tmux");

    // tmux could not be asked just now: what was known of it stays.
    let Remembered::Record(unread) = remember_tmux(&host, Some(&both), &TmuxFound::Unread, 90_000)
    else {
        panic!("a record");
    };
    assert_eq!(unread.sessions, both.sessions);
    assert_eq!(unread.tmux, both.tmux);
    // tmux is gone from the host: Rex's record reads as it always did.
    let Remembered::Record(rex_only) =
        remember_tmux(&host, Some(&both), &TmuxFound::Absent, 90_000)
    else {
        panic!("a record");
    };
    assert_eq!(
        (rex_only.servers.clone(), rex_only.tmux.clone()),
        (None, None)
    );
    assert_eq!(rex_only.sessions, [rex]);
    // And a host that had only tmux is forgotten with it.
    assert_eq!(
        remember_tmux(&host, Some(&first), &TmuxFound::Absent, 90_000),
        Remembered::Forgotten
    );
    assert_eq!(
        remember_tmux(&host, None, &TmuxFound::Unread, 90_000),
        Remembered::Forgotten
    );
}

#[test]
fn reads_what_a_reading_found_and_watches_only_hosts_that_were_opted_in() {
    let environment = TmuxEnvironment {
        version: None,
        sessions: Vec::new(),
        unsupported: None,
    };
    let reading =
        |environment: Option<TmuxEnvironment>, problem: Option<&str>| TmuxReadingResponse {
            environment,
            problem: problem.map(str::to_owned),
        };
    assert_eq!(found_of(&reading(None, None)), (TmuxFound::Absent, None));
    assert_eq!(
        found_of(&reading(Some(environment.clone()), None)),
        (TmuxFound::Found(environment.clone()), None)
    );
    assert_eq!(
        found_of(&reading(Some(environment), Some("no server"))),
        (TmuxFound::Unread, Some("tmux: no server".into()))
    );

    let listed = record(json!({ "servers": ["tmux"], "sessions": [kept()] }));
    assert!(!keeps_current(Some(&listed), false));
    assert!(keeps_current(Some(&listed), true));
    let watched = listed.with_monitoring(true).expect("a change");
    assert_eq!(
        serde_json::to_value(&watched).expect("json")["monitorSessions"],
        json!(true)
    );
    assert!(keeps_current(Some(&watched), false));
    assert_eq!(watched.with_monitoring(true), None);
    assert_eq!(watched.with_monitoring(false), Some(listed.clone()));
    // Nothing to list, taken out of the list, or reached with the system's ssh: not watched.
    assert!(!keeps_current(
        Some(&record(
            json!({ "servers": ["tmux"], "monitorSessions": true })
        )),
        true
    ));
    assert!(!keeps_current(None, true));
    let system =
        record(json!({ "servers": ["tmux"], "sessions": [kept()], "systemOpenSsh": true }));
    assert!(!keeps_current(Some(&system), true));

    // The person's own order of the sessions, then the ones that arrived since.
    let mut second = deploy();
    second.id = id("$1");
    second.label = "logs".into();
    let arranged = record(json!({
        "servers": ["tmux"],
        "sessions": [kept(), serde_json::to_value(&second).expect("json")],
        "sessionOrder": [id("$1")],
    }));
    let labels: Vec<String> = arranged
        .tmux_sessions()
        .into_iter()
        .map(|s| s.label)
        .collect();
    assert_eq!(labels, ["logs", "deploy"]);

    assert_eq!(
        nothing_listed(&build(), Some(&record(json!({ "servers": ["tmux"] })))),
        "tmux keeps no session on build-01, and Rex is not installed there."
    );
    assert_eq!(
        nothing_listed(&ListedHost::local(), None),
        "Neither Rex nor tmux is installed on this computer."
    );
}

// what the lists and the tabs call things

#[test]
fn calls_a_pane_by_its_window_s_name_its_program_s_title_or_its_program() {
    let mut session = deploy();
    let shell = session.windows[0].terminals[0].clone();
    assert_eq!(tab_title(&session, &shell), "deploy · bash");
    assert_eq!(window_name(&session, &session.windows[1]), "Window 2");
    // A title that only says where the shell is says nothing a list does not.
    let mut titled = shell.clone();
    titled.title = Some("clab@build-01: ~/src".into());
    assert_eq!(own_title(&titled), None);
    titled.title = Some("~/src".into());
    assert_eq!(own_title(&titled), None);
    titled.titled = Some(true);
    assert_eq!(own_title(&titled), Some("~/src"));
    titled.titled = None;
    titled.title = Some("make test".into());
    assert_eq!(terminal_name(&titled, None), "make test");
    assert_eq!(terminal_name(&shell, None), "bash");
    // A window with a name of its own names the pane that has it to itself.
    session.windows[0].named = Some(true);
    session.windows[0].label = "Tests".into();
    assert_eq!(given_name(&shell, Some(&session.windows[0])), Some("Tests"));
    assert_eq!(tab_title(&session, &shell), "deploy · Tests");
    assert_eq!(window_name(&session, &session.windows[0]), "Tests");
    assert_eq!(
        given_name(&session.windows[1].terminals[0], Some(&session.windows[1])),
        None
    );
    // A session of one pane needs no telling, and where it runs tells it from its neighbours.
    let mut only = deploy();
    only.windows.truncate(1);
    only.windows[0].terminals[0].cwd = Some("/srv/app".into());
    assert_eq!(tab_title(&only, &only.windows[0].terminals[0]), "deploy");
    assert_eq!(
        whereabouts(&only, only.windows[0].terminals.first()),
        "bash · /srv/app"
    );
    assert_eq!(whereabouts(&only, None), "");
}

#[test]
fn follows_a_session_s_name_and_the_program_in_its_pane() {
    let host = build();
    let mut session = deploy();
    session.label = "release".into();
    let followed = follow_reading(&host, &[session], &attached(), "deploy · bash · build-01");
    assert_eq!(followed.name.as_deref(), Some("release"));
    assert_eq!(followed.title.as_deref(), Some("release · bash · build-01"));
    assert_eq!(
        follow_reading(&host, &[deploy()], &attached(), "deploy · bash · build-01"),
        Followed::default()
    );
    assert_eq!(
        follow_reading(&host, &[], &attached(), "x"),
        Followed::default()
    );
    // Without a list of the host's sessions the name is all there is to follow.
    assert_eq!(
        renamed_title(Some("deploy"), "release", "deploy · build-01").as_deref(),
        Some("release · build-01")
    );
    assert_eq!(
        renamed_title(Some("deploy"), "release", "deploy").as_deref(),
        Some("release")
    );
    assert_eq!(
        renamed_title(Some("deploy"), "release", "deployments"),
        None
    );
    assert_eq!(renamed_title(None, "release", "deploy"), None);
    // A tab that started its session takes the session's name once it has attached.
    assert_eq!(
        attached_title(true, true, Some("0"), "Local").as_deref(),
        Some("0")
    );
    assert_eq!(
        attached_title(true, false, Some("0"), "build-01").as_deref(),
        Some("0 · build-01")
    );
    assert_eq!(attached_title(false, false, Some("0"), "build-01"), None);
    assert_eq!(attached_title(true, false, None, "build-01"), None);
}

#[test]
fn says_that_a_listed_session_or_pane_is_gone_instead_of_starting_it_again() {
    let (host, session) = (build(), deploy());
    let shell = &session.windows[0].terminals[0];
    let now = [deploy()];
    assert!(
        matches!(actions::listed_now(&host, &now, &session, None), Ok((current, None)) if current.id == session.id)
    );
    assert!(actions::listed_now(&host, &now, &session, Some(shell)).is_ok());
    assert_eq!(
        actions::listed_now(&host, &[], &session, None)
            .err()
            .as_deref(),
        Some("deploy no longer runs on build-01.")
    );
    assert_eq!(
        actions::listed_now(&host, &now, &session, Some(&pane("%9", "vim")))
            .err()
            .as_deref(),
        Some("That terminal of deploy has been closed.")
    );
    // Where the pane of a tab is, for a path clicked in it.
    let mut there = deploy();
    there.windows[0].terminals[0].cwd = Some("/srv/app".into());
    let reading = TmuxReadingResponse {
        environment: Some(TmuxEnvironment {
            version: None,
            sessions: vec![there],
            unsupported: None,
        }),
        problem: None,
    };
    assert_eq!(
        actions::pane_folder(&reading, &attached()).as_deref(),
        Some("/srv/app")
    );
    assert_eq!(actions::pane_folder(&reading, &new_session_target()), None);
}

// what the dialogs ask

#[test]
fn asks_for_a_name_tmux_takes_and_says_what_ending_a_session_ends() {
    assert_eq!(
        tmux_name_problem("build #2").as_deref(),
        Some("tmux reads # as the start of a format: leave it out.")
    );
    assert_eq!(tmux_name_problem("build 2"), None);

    let new = new_session_prompt(&build());
    assert_eq!(new.title, "New tmux session");
    assert_eq!(
        new.description.as_deref(),
        Some("A shell on build-01 that keeps running when the tab closes or the connection drops.")
    );
    assert_eq!(
        (new.label.as_str(), new.confirm_label.as_str()),
        ("Name", "Start")
    );
    assert_eq!(
        new.placeholder.as_deref(),
        Some("Leave empty and tmux picks one")
    );
    assert_eq!(new.evaluate(""), (String::new(), None, true));
    assert!(!new.evaluate("a#b").2);
    assert!(
        new_session_prompt(&ListedHost::local())
            .description
            .is_some_and(|text| text.starts_with("A shell on this computer that"))
    );

    let session = deploy();
    let rename = rename_session_prompt(&session);
    assert_eq!(
        (rename.title.as_str(), rename.confirm_label.as_str()),
        ("Rename deploy", "Rename")
    );
    assert_eq!(rename.initial_value, "deploy");
    assert!(!rename.evaluate(" ").2);

    let end = end_session_question(&session);
    assert_eq!(end.title, "End deploy?");
    assert_eq!(
        end.description,
        "Its 3 terminals close and the programs in them are ended, on the server and for every client. The tabs that show them close."
    );
    assert_eq!(
        (end.confirm_label, end.checkbox),
        ("End session", "Don’t ask again")
    );
    let mut only = deploy();
    only.windows.truncate(1);
    assert_eq!(
        end_session_question(&only).description,
        "Its terminal closes and the programs in it are ended, on the server and for every client. The tabs that show it close."
    );

    let asked = TmuxQuestion::NewSession { host: build() };
    assert_eq!(
        prompt_answer(&asked, Some("  ".into())),
        TmuxAnswer::NewSession { name: None }
    );
    assert_eq!(
        prompt_answer(&asked, Some(" api ".into())),
        TmuxAnswer::NewSession {
            name: Some("api".into())
        }
    );
    assert_eq!(prompt_answer(&asked, None), TmuxAnswer::Dismissed);
    let asked = TmuxQuestion::RenameSession {
        session: session.clone(),
    };
    assert_eq!(
        prompt_answer(&asked, Some("deploy".into())),
        TmuxAnswer::Dismissed
    );
    assert_eq!(
        prompt_answer(&asked, Some("release".into())),
        TmuxAnswer::RenameSession {
            name: "release".into()
        }
    );
    assert_eq!(
        actions::rename_session(&session, " release ").map(|action| action.to_wire()),
        Some(
            json!({ "kind": "tmux", "action": "rename-session", "session": id("$0"), "name": "release" })
        )
    );
    assert_eq!(actions::rename_session(&session, "deploy"), None);
    assert_eq!(
        actions::new_session(Some(" ")).to_wire(),
        json!({ "kind": "tmux", "action": "new-session" })
    );
    assert_eq!(
        actions::end_session(&session).to_wire(),
        json!({ "kind": "tmux", "action": "end-session", "session": id("$0") })
    );
}

#[test]
fn a_tab_of_a_pane_has_its_host_s_profile_and_is_found_on_that_host_only() {
    let target = attached();
    let local = ListedHost::local();
    let host = build();

    // This computer: a local profile with the pane as its environment, as upstream writes it.
    let here = tmux_profile(&local, &target).expect("a profile");
    let written = serde_json::to_value(&here).unwrap();
    assert_eq!(written["kind"], "local");
    assert_eq!(written["environment"]["kind"], "tmux");
    assert_eq!(written["environment"]["session"], json!(target.session));
    assert_eq!(written["environment"]["block"], json!(target.block));

    // A host: its own profile, which a new connection would be made with.
    let there = tmux_profile(&host, &target).expect("a profile");
    let written = serde_json::to_value(&there).unwrap();
    assert_eq!(written["kind"], "ssh");
    assert_eq!(written["target"], "build-01");
    assert_eq!(written["useConfig"], true);
    assert_eq!(written["environment"]["kind"], "tmux");

    let shell = TabShell::ThisComputer;
    assert_eq!(
        tmux_target_on(Some(&here), shell, &local),
        Some(target.clone())
    );
    assert_eq!(tmux_target_on(Some(&here), shell, &host), None);
    assert_eq!(
        tmux_target_on(Some(&there), shell, &host),
        Some(target.clone())
    );
    assert_eq!(tmux_target_on(Some(&there), shell, &local), None);
    assert_eq!(tmux_target_on(None, shell, &local), None);

    // Another host, a saved one, and tabs that are no pane of tmux.
    let other = ListedHost::remote(
        "config:db-01",
        "db-01",
        json!({ "kind": "ssh", "target": "db-01" }),
    );
    assert_eq!(tmux_target_on(Some(&there), shell, &other), None);
    let saved = ListedHost::remote(
        "profile:p1",
        "build",
        json!({ "kind": "ssh", "profileId": "p1", "target": "build-01" }),
    );
    assert_eq!(tmux_target_on(Some(&there), shell, &saved), None);
    let of_saved = tmux_profile(&saved, &target).expect("a profile");
    assert_eq!(
        tmux_target_on(Some(&of_saved), shell, &saved),
        Some(target.clone())
    );
    assert_eq!(tmux_target_on(Some(&of_saved), shell, &host), None);
    let plain = crate::model::local_profile();
    assert_eq!(tmux_target_on(Some(&plain), shell, &local), None);
    let rex: muxus_core::protocol::SessionProfile =
        serde_json::from_value(json!({ "kind": "local", "environment": { "kind": "rex" } }))
            .unwrap();
    assert_eq!(tmux_target_on(Some(&rex), shell, &local), None);

    // A shell in a WSL distribution is not this computer's tmux, and its profile is not made here.
    assert_eq!(
        tmux_target_on(Some(&here), TabShell::Wsl(Some("Ubuntu")), &local),
        None
    );
    let mut distribution = ListedHost::local();
    distribution.rest.insert("wsl".into(), json!("Ubuntu"));
    assert_eq!(tmux_profile(&distribution, &target), None);
    assert_eq!(
        tmux_target_on(Some(&here), TabShell::Wsl(Some("ubuntu")), &distribution),
        Some(target.clone())
    );
    assert_eq!(tmux_target_on(Some(&here), shell, &distribution), None);

    // Where the tab's tmux is asked: here, or over the connection the tab has.
    assert_eq!(
        tab_source(Some(&here), shell, None),
        Some(EnvironmentSource::Local)
    );
    assert_eq!(tab_source(Some(&here), TabShell::Wsl(None), None), None);
    assert_eq!(tab_source(Some(&there), shell, None), None);
    assert_eq!(
        tab_source(Some(&there), shell, Some("conn-1")),
        Some(EnvironmentSource::ssh("conn-1"))
    );
    assert_eq!(tab_source(None, shell, Some("conn-1")), None);
}
