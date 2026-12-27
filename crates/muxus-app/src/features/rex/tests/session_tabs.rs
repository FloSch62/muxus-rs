//! `tests/unit/client/rex-session-tabs.test.ts`, as far as it asks `rex-tabs.ts`. The
//! launcher's case is the launcher's, and what a server says while a tab shows its session
//! (`rexTabNews`) is read by the hub.

use muxus_core::environments::KeptTerminal;
use muxus_core::protocol::{SessionProfile, SshProfile};
use muxus_core::rex::{KeptActionResponse, KeptMade, RexEnvironment, RexSession, SessionServer};
use serde_json::{Value, json};

use super::GREEN;
use super::fixtures::{
    build, local, session, single, single_json, terminal, with, work, work_json,
};
use crate::features::environments::model::EnvironmentHost;
use crate::features::rex::hosts::{Found, KeptFound, RexHosts};
use crate::features::rex::tabs::{
    KeptSource, NOT_CONNECTED, close_tabs, connect_in_rex, ended_rex_tab_ids, follow_rex_reading,
    is_rex_tab, kept_cwd_question, kept_terminal_cwd, open_rex_session, open_rex_terminal,
    open_rex_window, rex_layout_terminals, rex_profile, rex_session_tab_ids, rex_session_tabs,
    rex_sibling, rex_sibling_made, rex_tab_ids, rex_tabs, shows_rex_terminal, tab_kept_source,
    tab_server,
};
use crate::state::pane_actions::{is_kept_tab, shows_kept_terminal};
use crate::state::session_actions::{duplicate_tab, split_active_pane};
use crate::state::tab_titles::rename_patch;
use crate::state::tabs::{IdGen, TabPatch, TabsState, TerminalTab};
use crate::state::workspace_layout::{PaneDirection, PaneNode, SplitDirection};

pub(super) fn store() -> TabsState {
    TabsState::with_pane("pane-test", IdGen::sequential())
}

pub(super) fn shell() -> SessionProfile {
    crate::model::local_profile()
}

fn titles<'a>(tabs: impl IntoIterator<Item = &'a TerminalTab>) -> Vec<&'a str> {
    tabs.into_iter().map(|tab| tab.title.as_str()).collect()
}

fn tab<'a>(tabs: &'a TabsState, title: &str) -> &'a TerminalTab {
    tabs.tabs
        .iter()
        .find(|tab| tab.title == title)
        .expect("a tab of that title")
}

fn environment_of(profile: Option<&SessionProfile>) -> Value {
    let profile = serde_json::to_value(profile).unwrap();
    profile.get("environment").cloned().unwrap_or(Value::Null)
}

pub(super) fn target_of(tabs: &TabsState, id: &str) -> Value {
    environment_of(tabs.tab(id).and_then(|tab| tab.profile.as_ref()))
}

fn targets(tabs: &TabsState) -> Vec<Value> {
    tabs.tabs
        .iter()
        .map(|tab| target_of(tabs, &tab.id))
        .collect()
}

/// The canvas as nested arrays of tab titles, with each split's direction and share.
pub(super) fn shape(tabs: &TabsState) -> Value {
    fn of(tabs: &TabsState, node: &PaneNode) -> Value {
        match node {
            PaneNode::Pane(pane) => {
                json!(titles(
                    tabs.tabs.iter().filter(|tab| tab.pane_id == pane.id)
                ))
            }
            PaneNode::Split(split) => {
                let mut said = serde_json::Map::new();
                let direction = match split.direction {
                    SplitDirection::Horizontal => "horizontal",
                    SplitDirection::Vertical => "vertical",
                };
                said.insert(direction.into(), json!((split.ratio * 100.).round() / 100.));
                let panes: Vec<Value> =
                    split.children.iter().map(|child| of(tabs, child)).collect();
                said.insert("panes".into(), json!(panes));
                Value::Object(said)
            }
        }
    }
    of(tabs, &tabs.root)
}

/// What the rename dialog of a tab does.
pub(super) fn rename(tabs: &mut TabsState, id: &str, name: &str) {
    let patch = rename_patch(tabs.tab(id).expect("the tab"), name);
    if let Some(patch) = patch {
        tabs.update(id, patch);
    }
}

pub(super) fn kept(session: Option<&str>, block: Option<&str>, name: Option<&str>) -> KeptTerminal {
    KeptTerminal {
        session: session.map(str::to_owned),
        block: block.map(str::to_owned),
        name: name.map(str::to_owned),
        ..KeptTerminal::default()
    }
}

pub(super) fn rex(host: &EnvironmentHost, target: KeptTerminal) -> SessionProfile {
    rex_profile(host, target, SessionServer::Rex)
}

fn work_target(block: &str) -> Value {
    json!({ "kind": "rex", "session": "session:work", "block": format!("block:{block}"), "name": "work" })
}

// opening

#[test]
fn attaches_a_tab_to_a_terminal_through_the_hosts_own_profile() {
    let mut tabs = store();
    let session = work();
    let id = open_rex_terminal(
        &mut tabs,
        &build(),
        &session,
        &session.windows[0].terminals[0],
    );
    let tab = tabs.tab(&id).unwrap();
    assert_eq!(tab.title, "work · notes.md · build-01");
    assert_eq!(tab.color.as_deref(), Some(GREEN));
    assert_eq!(
        serde_json::to_value(&tab.profile).unwrap(),
        json!({
            "kind": "ssh",
            "target": "build-01",
            "useConfig": true,
            "environment": work_target("a"),
        })
    );
    assert_eq!(
        serde_json::to_value(rex(&local(), kept(None, None, Some("x")))).unwrap(),
        json!({ "kind": "local", "environment": { "kind": "rex", "name": "x" } })
    );
}

#[test]
fn brings_the_tab_that_already_shows_a_terminal_forward_instead_of_a_second_one() {
    let mut tabs = store();
    let session = work();
    let terminals = &session.windows[0].terminals;
    let first = open_rex_terminal(&mut tabs, &build(), &session, &terminals[0]);
    let other = open_rex_terminal(&mut tabs, &build(), &session, &terminals[1]);
    assert_eq!(tabs.active_id.as_deref(), Some(other.as_str()));
    assert_eq!(
        open_rex_terminal(&mut tabs, &build(), &session, &terminals[0]),
        first
    );
    assert_eq!(tabs.tabs.len(), 2);
    assert_eq!(tabs.active_id.as_deref(), Some(first.as_str()));
    // The same ids on another host are another terminal.
    open_rex_terminal(&mut tabs, &local(), &session, &terminals[0]);
    assert_eq!(tabs.tabs.len(), 3);
}

#[test]
fn lays_a_window_out_as_the_server_has_it() {
    let mut tabs = store();
    let session = work();
    let opened = open_rex_window(&mut tabs, &local(), &session, &session.windows[0]);
    assert_eq!(opened.len(), 3);
    assert_eq!(
        shape(&tabs),
        json!({
            "horizontal": 0.3,
            "panes": [["work · notes.md"], { "vertical": 0.6, "panes": [["work · bash"], ["work · logs"]] }],
        })
    );
    assert_eq!(
        opened
            .iter()
            .map(|id| target_of(&tabs, id))
            .collect::<Vec<_>>(),
        [work_target("a"), work_target("b"), work_target("c")]
    );
    assert_eq!(tabs.active_id.as_deref(), Some(opened[0].as_str()));
}

#[test]
fn keeps_the_tabs_that_were_open_beside_a_window_it_lays_out() {
    let mut tabs = store();
    let before = tabs.open(shell(), "zsh");
    let session = work();
    open_rex_window(&mut tabs, &local(), &session, &session.windows[0]);
    assert_eq!(tabs.tabs.len(), 4);
    assert!(tabs.tab(&before).is_some());
    assert_eq!(
        shape(&tabs),
        json!({
            "horizontal": 0.3,
            "panes": [["zsh", "work · notes.md"], { "vertical": 0.6, "panes": [["work · bash"], ["work · logs"]] }],
        })
    );
}

#[test]
fn opens_terminals_outside_the_tiled_layout_as_tabs_beside_it() {
    let mut tabs = store();
    let mut session = work();
    session.windows[0].layout = serde_json::from_value(json!({ "terminal": "block:a" })).unwrap();
    let opened = open_rex_window(&mut tabs, &local(), &session, &session.windows[0]);
    assert_eq!(opened.len(), 3);
    assert_eq!(
        shape(&tabs),
        json!(["work · notes.md", "work · bash", "work · logs"])
    );
}

#[test]
fn opens_a_session_as_its_one_terminal_or_a_first_shell() {
    let mut tabs = store();
    open_rex_session(&mut tabs, &local(), &single());
    assert_eq!(titles(&tabs.tabs), ["deploys"]);

    let mut tabs = store();
    let empty = session(json!({ "id": "session:empty", "label": "empty", "windows": [] }));
    open_rex_session(&mut tabs, &build(), &empty);
    assert_eq!(titles(&tabs.tabs), ["empty · build-01"]);
    assert_eq!(
        targets(&tabs),
        [json!({ "kind": "rex", "session": "session:empty", "name": "empty" })]
    );
}

#[test]
fn opens_every_terminal_of_a_session_the_window_it_shows_laid_out_its_other_windows_as_tabs_behind()
{
    let mut tabs = store();
    let session = work();
    open_rex_session(&mut tabs, &local(), &session);
    assert_eq!(
        shape(&tabs),
        json!({
            "horizontal": 0.3,
            "panes": [
                ["work · notes.md", "work · shell"],
                { "vertical": 0.6, "panes": [["work · bash"], ["work · logs"]] },
            ],
        })
    );
    // The window the server shows is the one on screen.
    assert_eq!(
        tabs.active_id.as_ref(),
        Some(&tab(&tabs, "work · notes.md").id)
    );
    assert_eq!(targets(&tabs), ["a", "b", "c", "d"].map(work_target));

    // Another window in front on the server: its terminal is, and the tabs keep the server's order.
    let mut tabs = store();
    let other = RexSession {
        active_window: Some("window:2".into()),
        ..session
    };
    open_rex_session(&mut tabs, &local(), &other);
    assert_eq!(
        shape(&tabs),
        json!([
            "work · notes.md",
            "work · bash",
            "work · logs",
            "work · shell"
        ])
    );
    assert_eq!(
        tabs.active_id.as_ref(),
        Some(&tab(&tabs, "work · shell").id)
    );
}

#[test]
fn opens_both_terminals_of_a_session_that_has_them_in_a_window_each() {
    let test = session(json!({
        "id": "session:test",
        "label": "test",
        "activeWindow": "window:2",
        "windows": [
            {
                "id": "window:1",
                "label": "Window 1",
                "terminals": [{ "id": "block:p", "label": "shell", "process": "zsh", "cwd": "/home/alice" }],
                "layout": { "terminal": "block:p" },
            },
            {
                "id": "window:2",
                "label": "Window 2",
                "terminals": [{ "id": "block:q", "label": "shell", "process": "zsh", "cwd": "/home/alice/projects" }],
                "layout": { "terminal": "block:q" },
            },
        ],
    }));
    // Beside what is open in another pane, in the pane that has the focus.
    let mut tabs = store();
    tabs.open(shell(), "shell");
    let side = tabs.split("pane-test", PaneDirection::Right).unwrap();
    tabs.focus_pane(&side);
    open_rex_session(&mut tabs, &build(), &test);
    assert_eq!(
        shape(&tabs)["panes"],
        json!([
            ["shell"],
            ["test · zsh · build-01", "test · zsh · build-01"]
        ])
    );
    let opened: Vec<&TerminalTab> = tabs.tabs.iter().filter(|tab| tab.pane_id == side).collect();
    let blocks: Vec<Value> = opened
        .iter()
        .map(|tab| target_of(&tabs, &tab.id)["block"].clone())
        .collect();
    assert_eq!(blocks, [json!("block:p"), json!("block:q")]);
    assert_eq!(tabs.active_id.as_ref(), Some(&opened[1].id));
}

#[test]
fn opens_the_rest_of_a_session_that_has_only_some_of_its_terminals_in_tabs() {
    let mut tabs = store();
    let session = work();
    let logs = open_rex_terminal(
        &mut tabs,
        &build(),
        &session,
        &session.windows[0].terminals[2],
    );
    // Something else has the focus, in another pane.
    let side = tabs.split("pane-test", PaneDirection::Right).unwrap();
    tabs.focus_pane(&side);
    let shell = tabs.open(shell(), "shell");

    open_rex_session(&mut tabs, &build(), &session);
    assert_eq!(
        shape(&tabs)["panes"],
        json!([
            [
                "work · logs · build-01",
                "work · notes.md · build-01",
                "work · bash · build-01",
                "work · shell · build-01"
            ],
            ["shell"],
        ])
    );
    // The first of what was added is in front; what was open stays as it was.
    assert_eq!(
        tabs.active_id.as_ref(),
        Some(&tab(&tabs, "work · notes.md · build-01").id)
    );
    assert!(tabs.tab(&logs).is_some());

    // All of it is open now: asked again, nothing more opens.
    tabs.activate(&shell);
    open_rex_session(&mut tabs, &build(), &session);
    assert_eq!(tabs.tabs.len(), 5);
    assert_eq!(tabs.active_id.as_deref(), Some(logs.as_str()));
}

#[test]
fn connects_straight_into_rex_without_naming_a_session() {
    let mut tabs = store();
    let id = connect_in_rex(&mut tabs, &build(), SessionServer::Rex);
    assert_eq!(tabs.tabs[0].title, "Rex · build-01");
    assert_eq!(target_of(&tabs, &id), json!({ "kind": "rex" }));
}

// the tabs of a session

fn other() -> EnvironmentHost {
    EnvironmentHost {
        key: "config:build-02".into(),
        label: "build-02".into(),
        profile: Some(SshProfile {
            use_config: Some(true),
            ..SshProfile::new("build-02")
        }),
        ..EnvironmentHost::default()
    }
}

fn saved() -> EnvironmentHost {
    EnvironmentHost {
        key: "profile:p1".into(),
        label: "saved".into(),
        profile: Some(SshProfile {
            profile_id: Some("p1".into()),
            ..SshProfile::new("build-01")
        }),
        ..EnvironmentHost::default()
    }
}

fn ids(tabs: &TabsState) -> Vec<String> {
    tabs.tabs.iter().map(|tab| tab.id.clone()).collect()
}

#[test]
fn comes_to_the_front_when_the_session_is_opened_again_instead_of_a_second_set() {
    let mut tabs = store();
    open_rex_session(&mut tabs, &build(), &work());
    let first = ids(&tabs);
    let shell = tabs.open(shell(), "shell");
    assert_eq!(tabs.active_id.as_deref(), Some(shell.as_str()));

    open_rex_session(&mut tabs, &build(), &work());
    let mut all = first.clone();
    all.push(shell);
    assert_eq!(ids(&tabs), all);
    assert_eq!(tabs.active_id.as_ref(), Some(&first[0]));

    // One of its tabs is in front already: that one stays there.
    tabs.activate(&first[2]);
    open_rex_session(&mut tabs, &build(), &work());
    assert_eq!(tabs.active_id.as_ref(), Some(&first[2]));
}

#[test]
fn are_the_sessions_on_that_host_only() {
    let mut tabs = store();
    open_rex_session(&mut tabs, &build(), &work());
    open_rex_session(&mut tabs, &build(), &single());
    open_rex_session(&mut tabs, &other(), &work());
    open_rex_session(&mut tabs, &local(), &work());
    open_rex_session(&mut tabs, &saved(), &work());
    tabs.open(SessionProfile::Ssh(build().profile.unwrap()), "build-01");

    assert_eq!(
        titles(rex_tabs(&tabs.tabs, &build(), None)),
        [
            "work · notes.md · build-01",
            "work · bash · build-01",
            "work · logs · build-01",
            "work · shell · build-01",
            "deploys · build-01",
        ]
    );
    assert_eq!(
        titles(rex_tabs(&tabs.tabs, &build(), Some(&single()))),
        ["deploys · build-01"]
    );
    assert_eq!(rex_tabs(&tabs.tabs, &local(), None).len(), 4);
    assert_eq!(rex_tabs(&tabs.tabs, &saved(), None).len(), 4);

    // From one of its tabs: the others of the same session on the same host.
    let logs = tab(&tabs, "work · logs · build-01");
    assert_eq!(
        titles(rex_session_tabs(&tabs.tabs, logs)),
        [
            "work · notes.md · build-01",
            "work · bash · build-01",
            "work · logs · build-01",
            "work · shell · build-01",
        ]
    );
    let here = rex_tabs(&tabs.tabs, &local(), None)[0];
    assert_eq!(rex_session_tabs(&tabs.tabs, here).len(), 4);
    let of_saved = rex_session_tabs(&tabs.tabs, rex_tabs(&tabs.tabs, &saved(), None)[0]);
    assert_eq!(of_saved.len(), 4);
    assert!(of_saved.iter().all(|tab| tab.title.ends_with("saved")));
    // A tab that shows no Rex session has none.
    assert!(rex_session_tabs(&tabs.tabs, tabs.tabs.last().unwrap()).is_empty());
    let unnamed = TerminalTab::fresh(
        "tab-x",
        "",
        "x",
        Some(rex(&build(), kept(None, None, None))),
    );
    assert!(rex_session_tabs(&tabs.tabs, &unnamed).is_empty());
    let blank = TerminalTab::fresh("tab-y", "", "y", None);
    assert!(rex_session_tabs(&tabs.tabs, &blank).is_empty());
}

#[test]
fn close_together_and_leave_the_session_running() {
    let mut tabs = store();
    open_rex_session(&mut tabs, &build(), &work());
    open_rex_session(&mut tabs, &build(), &single());
    open_rex_session(&mut tabs, &other(), &work());

    let of_work = rex_tab_ids(&tabs, &build(), Some(&work()));
    assert_eq!(close_tabs(&mut tabs, &of_work), 4);
    assert_eq!(
        titles(&tabs.tabs),
        [
            "deploys · build-01",
            "work · notes.md · build-02",
            "work · bash · build-02",
            "work · logs · build-02",
            "work · shell · build-02",
        ]
    );
    let of_work = rex_tab_ids(&tabs, &build(), Some(&work()));
    assert_eq!(close_tabs(&mut tabs, &of_work), 0);

    let of_other = rex_tab_ids(&tabs, &other(), None);
    assert_eq!(close_tabs(&mut tabs, &of_other), 4);
    assert_eq!(titles(&tabs.tabs), ["deploys · build-01"]);
}

#[test]
fn close_from_one_of_them() {
    let mut tabs = store();
    open_rex_session(&mut tabs, &build(), &work());
    open_rex_session(&mut tabs, &build(), &single());
    let shell = tabs.open(shell(), "shell");

    let of_session = rex_session_tab_ids(&tabs, &tabs.tabs[1].id);
    close_tabs(&mut tabs, &of_session);
    assert_eq!(titles(&tabs.tabs), ["deploys · build-01", "shell"]);
    // A tab without a session closes nothing, and neither does one that is gone.
    assert!(rex_session_tab_ids(&tabs, &shell).is_empty());
    assert!(rex_session_tab_ids(&tabs, "no-such-tab").is_empty());
    assert_eq!(tabs.tabs.len(), 2);
}

// the terminal a tab ended up with

#[test]
fn is_kept_in_the_tabs_profile_so_reconnecting_returns_to_it() {
    let mut tabs = store();
    let id = connect_in_rex(&mut tabs, &build(), SessionServer::Rex);
    tabs.set_rex_terminal(&id, "session:s", "block:b", None);
    assert_eq!(
        target_of(&tabs, &id),
        json!({ "kind": "rex", "session": "session:s", "block": "block:b" })
    );
    let before = tabs.tabs.clone();
    tabs.set_rex_terminal(&id, "session:s", "block:b", None);
    assert_eq!(tabs.tabs, before);
    // A name the tab was opened with stays.
    let named = tabs.open(rex(&local(), kept(None, None, Some("ops"))), "ops");
    tabs.set_rex_terminal(&named, "session:o", "block:p", None);
    assert_eq!(
        target_of(&tabs, &named),
        json!({ "kind": "rex", "name": "ops", "session": "session:o", "block": "block:p" })
    );
}

#[test]
fn learns_the_sessions_name_from_the_server_for_the_day_it_has_to_ask_for_it_by_name() {
    let mut tabs = store();
    let id = connect_in_rex(&mut tabs, &build(), SessionServer::Rex);
    tabs.set_rex_terminal(&id, "session:s", "block:b", Some("main"));
    assert_eq!(
        target_of(&tabs, &id),
        json!({ "kind": "rex", "session": "session:s", "block": "block:b", "name": "main" })
    );
    tabs.set_rex_terminal(&id, "session:s", "block:b", Some("renamed"));
    assert_eq!(target_of(&tabs, &id)["name"], json!("renamed"));
    let before = tabs.tabs.clone();
    tabs.set_rex_terminal(&id, "session:s", "block:b", None);
    assert_eq!(tabs.tabs, before);
}

#[test]
fn leaves_other_tabs_alone() {
    let mut tabs = store();
    let shell = tabs.open(shell(), "zsh");
    let in_container: SessionProfile = serde_json::from_value(json!({
        "kind": "local",
        "environment": { "kind": "container", "runtime": "docker", "container": "web" },
    }))
    .unwrap();
    let container = tabs.open(in_container, "web");
    let before = tabs.tabs.clone();
    tabs.set_rex_terminal(&shell, "session:s", "block:b", None);
    tabs.set_rex_terminal(&container, "session:s", "block:b", None);
    tabs.set_rex_terminal("no-such-tab", "session:s", "block:b", None);
    assert_eq!(tabs.tabs, before);
}

// tabs of what was ended from here

#[test]
fn close_with_the_session_and_leave_the_other_sessions_tabs_open() {
    let mut tabs = store();
    open_rex_session(&mut tabs, &build(), &work());
    open_rex_session(&mut tabs, &build(), &single());
    let ended = ended_rex_tab_ids(&tabs, &build(), &work(), None);
    close_tabs(&mut tabs, &ended);
    assert_eq!(titles(&tabs.tabs), ["deploys · build-01"]);
}

#[test]
fn close_with_the_terminals_named_and_no_others_of_the_session() {
    let mut tabs = store();
    open_rex_session(&mut tabs, &build(), &work());
    let named = ["block:b".to_owned(), "block:d".to_owned()];
    let ended = ended_rex_tab_ids(&tabs, &build(), &work(), Some(&named));
    close_tabs(&mut tabs, &ended);
    assert_eq!(
        titles(&tabs.tabs),
        ["work · notes.md · build-01", "work · logs · build-01"]
    );
    // The same session on another host is another session.
    open_rex_session(&mut tabs, &local(), &single());
    let ended = ended_rex_tab_ids(&tabs, &build(), &single(), None);
    close_tabs(&mut tabs, &ended);
    assert_eq!(tabs.tabs.len(), 3);
}

// tabs that follow what is read

/// A window and the hosts it remembers. A reading of build-01 goes to the hosts, and the tabs
/// follow the record it leaves, as they do whenever a host's sessions change.
struct Window {
    tabs: TabsState,
    hosts: RexHosts,
}

impl Window {
    fn new() -> Self {
        Self {
            tabs: store(),
            hosts: RexHosts::default(),
        }
    }

    fn read(&mut self, sessions: Vec<RexSession>) {
        let found = KeptFound {
            rex: Found::Read(RexEnvironment {
                version: None,
                running: true,
                sessions,
            }),
            ..KeptFound::default()
        };
        let host = build();
        self.hosts.remember(&host, &found, 1);
        if let Some(record) = self.hosts.hosts.get(&host.key) {
            follow_rex_reading(&mut self.tabs, record);
        }
    }

    fn titles(&self) -> Vec<&str> {
        titles(&self.tabs.tabs)
    }
}

fn renamed(label: &str) -> RexSession {
    session(with(single_json(), json!({ "label": label })))
}

/// The session of one terminal, with a program in it that titled the terminal.
fn busy(title: &str) -> RexSession {
    let mut busy = single();
    busy.windows[0].terminals[0] = terminal(
        "x",
        json!({ "process": "tool", "title": title, "titled": true }),
    );
    busy
}

#[test]
fn take_the_new_name_of_a_session_renamed_on_the_server() {
    let mut window = Window::new();
    window.read(vec![single()]);
    open_rex_session(&mut window.tabs, &build(), &single());
    window.read(vec![renamed("rollouts")]);
    assert_eq!(window.titles(), ["rollouts · build-01"]);
    let target = &targets(&window.tabs)[0];
    assert_eq!(target["session"], json!("session:one"));
    assert_eq!(target["name"], json!("rollouts"));
}

#[test]
fn say_which_program_runs_in_their_terminal_now() {
    let mut window = Window::new();
    window.read(vec![work()]);
    open_rex_window(&mut window.tabs, &build(), &work(), &work().windows[0]);
    assert_eq!(
        window.titles(),
        [
            "work · notes.md · build-01",
            "work · bash · build-01",
            "work · logs · build-01",
        ]
    );
    let mut later = work();
    later.windows[0].terminals[1] = terminal("b", json!({ "process": "make" }));
    window.read(vec![later]);
    assert_eq!(
        window.titles(),
        [
            "work · notes.md · build-01",
            "work · make · build-01",
            "work · logs · build-01",
        ]
    );
}

#[test]
fn take_up_the_title_a_program_sets_in_a_sessions_only_terminal_and_drop_it_when_the_program_is_gone()
 {
    let mut window = Window::new();
    window.read(vec![single()]);
    open_rex_session(&mut window.tabs, &build(), &single());
    assert_eq!(window.titles(), ["deploys · build-01"]);
    window.read(vec![busy("Fix the login redirect")]);
    assert_eq!(
        window.titles(),
        ["deploys · Fix the login redirect · build-01"]
    );
    window.read(vec![busy("Write the tests")]);
    assert_eq!(window.titles(), ["deploys · Write the tests · build-01"]);
    window.read(vec![single()]);
    assert_eq!(window.titles(), ["deploys · build-01"]);
}

#[test]
fn follow_from_a_title_that_is_the_sessions_name_alone_as_tabs_were_titled_before() {
    let mut window = Window::new();
    let first = busy("Fix the login redirect");
    window.read(vec![first.clone()]);
    open_rex_session(&mut window.tabs, &build(), &first);
    let id = window.tabs.tabs[0].id.clone();
    window.tabs.update(
        &id,
        TabPatch {
            title: Some("deploys · build-01".into()),
            ..TabPatch::default()
        },
    );
    window.read(vec![busy("Write the tests")]);
    assert_eq!(window.titles(), ["deploys · Write the tests · build-01"]);
}

#[test]
fn keep_a_title_the_person_gave_them_and_still_learn_the_new_name() {
    let mut window = Window::new();
    window.read(vec![single()]);
    open_rex_session(&mut window.tabs, &build(), &single());
    let id = window.tabs.tabs[0].id.clone();
    rename(&mut window.tabs, &id, "my deploys");
    window.read(vec![renamed("rollouts")]);
    assert_eq!(window.tabs.tabs[0].title, "my deploys");
    assert_eq!(target_of(&window.tabs, &id)["name"], json!("rollouts"));
    rename(&mut window.tabs, &id, "");
    assert_eq!(window.tabs.tabs[0].title, "rollouts · build-01");
}

#[test]
fn keep_a_title_the_person_gave_them_also_one_that_muxus_would_have_given() {
    let mut window = Window::new();
    window.read(vec![single()]);
    open_rex_session(&mut window.tabs, &build(), &single());
    let id = window.tabs.tabs[0].id.clone();
    rename(&mut window.tabs, &id, "prod");
    rename(&mut window.tabs, &id, "deploys · build-01");
    window.read(vec![renamed("rollouts")]);
    assert_eq!(window.tabs.tabs[0].title, "deploys · build-01");
}

#[test]
fn leave_the_tabs_of_other_hosts_and_of_sessions_that_are_gone_alone() {
    let mut window = Window::new();
    window.read(vec![single()]);
    open_rex_session(&mut window.tabs, &build(), &single());
    open_rex_session(&mut window.tabs, &local(), &single());
    let before = window.tabs.tabs.clone();
    window.read(Vec::new());
    window.read(vec![session(with(
        single_json(),
        json!({ "id": "session:other", "label": "rollouts" }),
    ))]);
    assert_eq!(window.tabs.tabs, before);
}

// one more terminal from a tab

fn attached(tabs: &mut TabsState, host: &EnvironmentHost, conn_id: Option<&str>) -> TerminalTab {
    let target = kept(Some("session:s"), Some("block:a"), Some("work"));
    let id = tabs.open(rex(host, target), "work");
    if let Some(conn_id) = conn_id {
        tabs.update(
            &id,
            TabPatch {
                conn_id: Some(Some(conn_id.to_owned())),
                ..TabPatch::default()
            },
        );
    }
    tabs.tab(&id).unwrap().clone()
}

fn made(block: &str) -> KeptActionResponse {
    KeptActionResponse {
        ok: true,
        output: String::new(),
        made: Some(KeptMade {
            session: "session:s".into(),
            block: Some(block.into()),
            name: None,
        }),
    }
}

fn refused(output: &str) -> KeptActionResponse {
    KeptActionResponse {
        ok: false,
        output: output.into(),
        made: None,
    }
}

fn s_target(block: &str) -> Value {
    json!({ "kind": "rex", "session": "session:s", "block": block, "name": "work" })
}

#[test]
fn knows_a_tab_that_shows_a_terminal_the_server_has_named() {
    let mut tabs = store();
    assert!(shows_rex_terminal(&attached(&mut tabs, &local(), None)));
    let only_named = rex(&local(), kept(None, None, Some("work")));
    assert!(!shows_rex_terminal(&TerminalTab::fresh(
        "a",
        "",
        "a",
        Some(only_named)
    )));
    assert!(!shows_rex_terminal(&TerminalTab::fresh(
        "b",
        "",
        "b",
        Some(shell())
    )));
    assert!(!shows_rex_terminal(&TerminalTab::fresh("c", "", "c", None)));
}

/// The tab model has copies of two of these rules for its own use; they say the same.
#[test]
fn says_of_a_tab_what_the_tab_model_says_of_it() {
    let mut tabs = store();
    let mut every = vec![
        attached(&mut tabs, &local(), None),
        attached(&mut tabs, &build(), Some("conn-7")),
        TerminalTab::fresh(
            "a",
            "",
            "a",
            Some(rex(&local(), kept(None, None, Some("work")))),
        ),
        TerminalTab::fresh("b", "", "b", Some(shell())),
        TerminalTab::fresh("c", "", "c", None),
    ];
    let id = connect_in_rex(&mut tabs, &build(), SessionServer::Tmux);
    every.push(tabs.tab(&id).unwrap().clone());
    for tab in &every {
        assert_eq!(is_rex_tab(tab), is_kept_tab(tab), "{}", tab.title);
        assert_eq!(
            shows_rex_terminal(tab),
            shows_kept_terminal(tab),
            "{}",
            tab.title
        );
    }
    assert_eq!(tab_server(&every[5]), Some(SessionServer::Tmux));
    assert_eq!(tab_server(&every[3]), None);
}

#[test]
fn splits_the_terminal_on_the_server_the_way_the_pane_is_split() {
    let mut tabs = store();
    let tab = attached(&mut tabs, &build(), Some("conn-7"));
    let sibling = rex_sibling(&tab, Some(PaneDirection::Left)).unwrap();
    assert_eq!(
        tab_kept_source(&tab),
        Some(KeptSource::Ssh {
            conn_id: "conn-7".into()
        })
    );
    assert_eq!(sibling.server, SessionServer::Rex);
    assert_eq!(
        serde_json::to_value(sibling.rex_action()).unwrap(),
        json!({ "action": "split", "session": "session:s", "block": "block:a", "direction": "left" })
    );
    let profile = rex_sibling_made(&tab, &made("block:b")).unwrap();
    assert_eq!(
        serde_json::to_value(profile).unwrap(),
        json!({
            "kind": "ssh",
            "target": "build-01",
            "useConfig": true,
            "environment": s_target("block:b"),
        })
    );
}

#[test]
fn asks_for_a_window_of_its_own_without_a_direction() {
    let mut tabs = store();
    let tab = attached(&mut tabs, &local(), None);
    let sibling = rex_sibling(&tab, None).unwrap();
    assert_eq!(tab_kept_source(&tab), Some(KeptSource::Local));
    assert_eq!(sibling.server, SessionServer::Rex);
    assert_eq!(
        serde_json::to_value(sibling.rex_action()).unwrap(),
        json!({ "action": "new-window", "session": "session:s" })
    );
    // tmux is asked for the same.
    assert_eq!(
        serde_json::to_value(sibling.tmux_action()).unwrap(),
        json!({ "action": "new-window", "session": "session:s" })
    );
}

#[test]
fn shows_why_there_is_none() {
    let mut tabs = store();
    let tab = attached(&mut tabs, &local(), None);
    assert!(rex_sibling(&tab, Some(PaneDirection::Down)).is_some());
    assert_eq!(
        rex_sibling_made(&tab, &refused("too many terminals")),
        Err("too many terminals".into())
    );
    assert_eq!(
        rex_sibling_made(&tab, &refused("")),
        Err("Rex refused.".into())
    );
    // An SSH tab that is not connected has nothing to ask through.
    let far = attached(&mut tabs, &build(), None);
    assert!(rex_sibling(&far, Some(PaneDirection::Down)).is_some());
    assert_eq!(tab_kept_source(&far), None);
    assert_eq!(NOT_CONNECTED, "The session is not connected.");
    let plain = TerminalTab::fresh("a", "", "a", Some(shell()));
    assert_eq!(rex_sibling(&plain, None), None);
}

#[test]
fn is_what_splitting_a_rex_tab_opens_in_the_new_pane() {
    let mut tabs = store();
    let tab = attached(&mut tabs, &local(), None);
    let sibling = rex_sibling_made(&tab, &made("block:b")).ok();
    assert!(split_active_pane(
        &mut tabs,
        PaneDirection::Right,
        true,
        sibling
    ));
    assert_eq!(
        shape(&tabs),
        json!({ "horizontal": 0.5, "panes": [["work"], ["work"]] })
    );
    assert_eq!(targets(&tabs), [s_target("block:a"), s_target("block:b")]);
}

#[test]
fn leaves_the_new_pane_empty_when_the_server_refuses() {
    let mut tabs = store();
    let tab = attached(&mut tabs, &local(), None);
    let sibling = rex_sibling_made(&tab, &refused("no")).ok();
    split_active_pane(&mut tabs, PaneDirection::Down, true, sibling);
    assert_eq!(tabs.tabs.len(), 1);
}

#[test]
fn is_what_duplicating_a_rex_tab_opens() {
    let mut tabs = store();
    let tab = attached(&mut tabs, &local(), None);
    let sibling = rex_sibling_made(&tab, &made("block:d")).ok();
    assert!(duplicate_tab(&mut tabs, &tab.id, sibling));
    assert_eq!(targets(&tabs), [s_target("block:a"), s_target("block:d")]);
}

// rex-sessions.test.ts: reading a layout, and working directories for relative terminal links

#[test]
fn reads_a_layout_in_reading_order() {
    assert_eq!(
        rex_layout_terminals(work().windows[0].layout.as_ref()),
        ["block:a", "block:b", "block:c"]
    );
    assert!(rex_layout_terminals(None).is_empty());
}

#[test]
fn uses_the_live_pane_on_the_selected_host() {
    for server in [SessionServer::Rex, SessionServer::Tmux] {
        let (host, source) = match server {
            SessionServer::Rex => (local(), KeptSource::Local),
            SessionServer::Tmux => (
                build(),
                KeptSource::Ssh {
                    conn_id: "live".into(),
                },
            ),
        };
        let target = kept(Some("session:work"), Some("block:d"), None);
        let mut tab = TerminalTab::fresh("a", "", "a", Some(rex_profile(&host, target, server)));
        tab.conn_id = Some("live".into());
        let listing = |cwd: &str| {
            let mut listed = with(work_json(), json!({}));
            listed["windows"][0]["terminals"][0]["cwd"] = json!("/other-pane");
            listed["windows"][1]["terminals"][0]["cwd"] = json!(cwd);
            vec![session(listed)]
        };
        // The server that keeps the terminal is the one asked, where the tab is.
        assert_eq!(kept_cwd_question(&tab), Some((source, server)));
        let said = match server {
            SessionServer::Rex => listing("/rex-dir"),
            SessionServer::Tmux => listing("/tmux-dir"),
        };
        assert_eq!(
            kept_terminal_cwd(&tab, &said),
            Some(format!("/{}-dir", server.as_str()).as_str())
        );
    }
}

#[test]
fn does_not_guess_a_directory_for_a_disconnected_or_unrelated_shell() {
    let target = kept(Some("session:work"), Some("block:a"), None);
    let far = TerminalTab::fresh("a", "", "a", Some(rex(&build(), target)));
    assert_eq!(kept_cwd_question(&far), None);
    let plain = TerminalTab::fresh("b", "", "b", Some(shell()));
    assert_eq!(kept_cwd_question(&plain), None);
    assert_eq!(kept_terminal_cwd(&plain, &[work()]), None);
}
