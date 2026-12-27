//! The lists of a pane that is still to be filled, and what picking from them does.
//! `EmptyPane.tsx` has no test of its own upstream: these follow its source, over the hosts
//! of the documentation's sandbox (`model::demo`), which are the ones its pictures show.

use std::collections::HashMap;
use std::time::Instant;

use muxus_core::tmux::{SessionLayout, TmuxPane, TmuxSession, TmuxWindow};

use crate::features::rex::hosts::RexHostRecord;
use serde_json::json;

use super::*;
use crate::model::Catalog;
use crate::model::demo::demo_catalog;
use crate::state::pane_actions::choose_pane;
use crate::state::tab_state::IdGen;

/// What the page reads besides the tabs.
struct World {
    catalog: Catalog,
    records: Vec<RexHostRecord>,
    statuses: HashMap<String, EnvironmentStatus>,
    preferred: NewTerminalKind,
    wsl: Vec<WslLauncher>,
    workspace_ready: bool,
}

impl World {
    fn demo() -> Self {
        Self {
            catalog: demo_catalog(),
            records: Vec::new(),
            statuses: HashMap::new(),
            preferred: NewTerminalKind::Ask,
            wsl: Vec::new(),
            workspace_ready: true,
        }
    }

    fn page(&self, tabs: &TabsState, place: &Place, query: &str) -> Page {
        self.page_at(tabs, place, query, 0)
    }

    fn page_at(&self, tabs: &TabsState, place: &Place, query: &str, cursor: usize) -> Page {
        page(&PageInput {
            tabs,
            place,
            query,
            cursor,
            ssh: &self.catalog.ssh,
            profiles: &self.catalog.profiles,
            records: &self.records,
            statuses: &self.statuses,
            preferred: self.preferred,
            wsl: &self.wsl,
            workspace_ready: self.workspace_ready,
        })
    }
}

/// An empty window with the one shared strip, as a window starts.
fn grouped() -> TabsState {
    let mut state = TabsState::new(IdGen::sequential());
    state.set_grouped(true);
    state
}

fn ssh(target: &str) -> SessionProfile {
    crate::model::ssh_profile(target)
}

fn tab<'a>(state: &'a TabsState, id: &str) -> &'a TerminalTab {
    state.tab(id).expect("the tab")
}

/// The pane that asks what to show, added beside `source`.
fn pane_beside(state: &mut TabsState, source: &str) -> Place {
    choose_pane(state, Some(source), PaneDirection::Right);
    let pending = state
        .tabs
        .iter()
        .find(|tab| tab.tool == Some(PaneTool::New))
        .expect("the pane that asks")
        .id
        .clone();
    Place {
        pending: Some(pending),
        replace: None,
    }
}

fn new_tab(state: &mut TabsState) -> Place {
    Place {
        pending: None,
        replace: Some(state.open_empty()),
    }
}

fn card_labels(page: &Page) -> Vec<Vec<&str>> {
    page.sections
        .iter()
        .map(|section| {
            section
                .cards
                .iter()
                .map(|card| card.label.as_str())
                .collect()
        })
        .collect()
}

fn titles(page: &Page) -> Vec<&str> {
    page.sections
        .iter()
        .map(|section| section.title.as_str())
        .collect()
}

fn labels(rows: &[Row]) -> Vec<&str> {
    rows.iter().map(|row| row.label.as_str()).collect()
}

fn row<'a>(rows: &'a [Row], label: &str) -> &'a Row {
    rows.iter()
        .find(|row| row.label == label)
        .unwrap_or_else(|| panic!("no row {label}"))
}

fn actions(row: &Row) -> Vec<&str> {
    row.actions
        .iter()
        .map(|action| action.label.as_str())
        .collect()
}

fn run(state: &mut TabsState, place: &Place, pick_of: &Pick) -> Rest {
    pick(
        state,
        &mut LaunchGuard::default(),
        &PrefsState::default(),
        place,
        pick_of,
        Instant::now(),
    )
}

fn terminal(id: &str) -> TmuxPane {
    TmuxPane {
        id: id.into(),
        label: "bash".into(),
        named: None,
        title: None,
        titled: None,
        process: Some("bash".into()),
        cwd: None,
        columns: None,
        rows: None,
        status: None,
    }
}

/// A tmux session of one window with these panes.
fn session(id: &str, label: &str, panes: &[&str]) -> TmuxSession {
    TmuxSession {
        id: id.into(),
        label: label.into(),
        server: Some(SessionServer::Tmux),
        active_window: Some(format!("{id}@0")),
        windows: vec![TmuxWindow {
            id: format!("{id}@0"),
            label: "bash".into(),
            named: None,
            focused: None,
            terminals: panes.iter().map(|pane| terminal(pane)).collect(),
            layout: Some(SessionLayout::Terminal {
                terminal: panes[0].into(),
            }),
        }],
    }
}

/// What was read of build-01: tmux, with these sessions.
fn build_record(sessions: &[TmuxSession]) -> RexHostRecord {
    serde_json::from_value(json!({
        "key": "ssh:build-01",
        "label": "build-01",
        "running": false,
        "servers": ["tmux"],
        "sessions": sessions,
        "seenAt": 0,
        "profile": { "kind": "ssh", "target": "build-01" },
    }))
    .expect("a record")
}

fn local_record(servers: &[&str]) -> RexHostRecord {
    serde_json::from_value(json!({
        "key": "local",
        "label": "This computer",
        "running": true,
        "servers": servers,
        "sessions": [],
        "seenAt": 0,
    }))
    .expect("a record")
}

/// What Muxus keeps about a host of the SSH config.
fn metadata<'a>(world: &'a mut World, alias: &str) -> &'a mut crate::model::HostMetadata {
    world
        .catalog
        .ssh
        .hosts
        .iter_mut()
        .find(|host| host.alias == alias)
        .and_then(|host| host.metadata.as_mut())
        .expect("its metadata")
}

const SAVED: [&str; 11] = [
    "build-01",
    "design-vm",
    "lab-console",
    "win-build",
    "core-switch (console)",
    "bastion",
    "cache-01",
    "db-01",
    "db-primary (eu-central)",
    "web-01",
    "web-02",
];

#[test]
fn a_new_tab_offers_this_computer_and_the_saved_hosts() {
    let world = World::demo();
    let mut state = grouped();
    let place = new_tab(&mut state);
    let page = world.page(&state, &place, "");

    assert_eq!(titles(&page), ["On this computer"]);
    assert_eq!(
        card_labels(&page),
        [[
            "Terminal",
            "File browser",
            "Source control",
            "Workloads",
            "Host monitor"
        ]]
    );
    assert_eq!(
        page.sections[0].icon,
        Some(TabGlyph::Icon("ComputerOutlined"))
    );
    assert!(page.sessions.is_empty());
    // This computer is the cards above, so it is no row.
    assert_eq!(labels(&page.hosts), SAVED);
    let details: Vec<Option<&str>> = page.hosts.iter().map(|row| row.detail.as_deref()).collect();
    assert_eq!(
        details,
        [
            Some("Lab"),
            Some("Lab"),
            Some("Lab"),
            Some("Lab"),
            Some("Lab/Fabric"),
            Some("Production"),
            Some("Production"),
            Some("Production/Data"),
            Some("Production/Data"),
            Some("Production/Web"),
            Some("Production/Web"),
        ]
    );
    let hints: Vec<Option<&str>> = page.hosts.iter().map(|row| row.hint.as_deref()).collect();
    assert_eq!(
        hints[..5],
        [
            None,
            Some("VNC"),
            Some("Serial"),
            Some("RDP"),
            Some("Telnet")
        ]
    );
    assert!(hints[5..].iter().all(Option::is_none));
    assert!(!page.nothing());
    // Five cards, eleven hosts and "Add host…".
    assert_eq!(page.len(), 17);
    assert_eq!(page.key_at(0), "session");
    assert_eq!(page.key_at(1), "tool:files");
    assert_eq!(page.key_at(5), "ssh:build-01");
    assert_eq!(page.key_at(16), ADD_HOST_KEY);
    assert_eq!(page.pick_at(16), Pick::AddHost);
}

#[test]
fn the_saved_hosts_wait_for_the_workspace_in_a_window_without_tabs() {
    let mut world = World::demo();
    world.workspace_ready = false;
    let state = grouped();
    let place = Place::default();
    assert!(world.page(&state, &place, "").hosts.is_empty());
    // A search, or a step with the arrow keys, needs them at once.
    assert_eq!(world.page_at(&state, &place, "", 1).hosts.len(), 11);
    assert_eq!(
        labels(&world.page(&state, &place, "cache").hosts),
        ["cache-01", "cache"]
    );
    world.workspace_ready = true;
    assert_eq!(world.page(&state, &place, "").hosts.len(), 11);
}

#[test]
fn a_host_that_is_open_leads_the_list_and_is_shown_instead_of_opened() {
    let world = World::demo();
    let mut state = grouped();
    let web = state.open(ssh("web-01"), "web-01");
    let place = new_tab(&mut state);
    let page = world.page(&state, &place, "");

    assert_eq!(page.hosts[0].label, "web-01");
    assert_eq!(page.hosts[0].hint.as_deref(), Some("open"));
    assert_eq!(page.hosts[0].pick, Pick::Show { tab: web.clone() });
    assert_eq!(
        actions(&page.hosts[0]),
        [
            "New terminal",
            "File browser",
            "Port forwarding",
            "New Rex session",
            "New tmux session"
        ]
    );
    assert_eq!(
        labels(&page.hosts[1..]),
        SAVED[..9]
            .iter()
            .chain(&SAVED[10..])
            .copied()
            .collect::<Vec<_>>()
    );

    assert_eq!(run(&mut state, &place, &page.hosts[0].pick), Rest::Done);
    assert_eq!(state.active_id.as_deref(), Some(web.as_str()));
    assert!(state.tab(place.replace.as_deref().unwrap()).is_none());
}

#[test]
fn what_is_typed_narrows_cards_and_rows_and_offers_to_connect_to_it() {
    let world = World::demo();
    let mut state = grouped();
    let place = new_tab(&mut state);

    let page = world.page(&state, &place, " Web ");
    assert_eq!(page.typed, "Web");
    assert!(page.sections.is_empty());
    assert_eq!(labels(&page.hosts), ["web-01", "web-02", "Web"]);
    assert_eq!(page.hosts[2].key, "quick");
    assert_eq!(page.hosts[2].detail.as_deref(), Some("connect as typed"));
    assert_eq!(page.hosts[2].icon, TabGlyph::Icon("DnsOutlined"));

    let page = world.page(&state, &place, "term");
    assert_eq!(card_labels(&page), [["Terminal"]]);
    assert_eq!(labels(&page.hosts), ["term"]);

    // A saved host of that very name is not offered twice.
    let page = world.page(&state, &place, "web-01");
    assert_eq!(labels(&page.hosts), ["web-01"]);

    // The protocol of a host is searched with its name.
    let page = world.page(&state, &place, "vnc");
    assert_eq!(labels(&page.hosts), ["design-vm", "vnc"]);
}

#[test]
fn an_address_that_was_typed_connects_in_the_tabs_place() {
    let world = World::demo();
    let mut state = grouped();
    let place = new_tab(&mut state);
    let page = world.page(&state, &place, "ops@staging-07:2222");

    assert!(page.sections.is_empty());
    assert_eq!(labels(&page.hosts), ["ops@staging-07:2222"]);
    assert_eq!(
        actions(&page.hosts[0]),
        [
            "File browser",
            "Port forwarding",
            "New Rex session",
            "New tmux session"
        ]
    );
    assert!(
        page.hosts[0]
            .actions
            .iter()
            .all(|action| !action.always_visible)
    );
    assert_eq!(page.len(), 2);
    assert_eq!(page.active(0), 0);

    assert_eq!(run(&mut state, &place, &page.pick_at(0)), Rest::Done);
    let id = place.replace.as_deref().unwrap();
    assert_eq!(tab(&state, id).profile, Some(ssh("ops@staging-07:2222")));
    assert_eq!(tab(&state, id).title, "ops@staging-07:2222");
    assert_eq!(state.tabs.len(), 1);
}

#[test]
fn says_that_nothing_matches_only_what_is_no_address() {
    let world = World::demo();
    let mut state = grouped();
    let place = new_tab(&mut state);

    let page = world.page(&state, &place, "no such host");
    assert!(page.sections.is_empty() && page.hosts.is_empty());
    assert_eq!(page.len(), 1);
    assert!(page.nothing());
    assert_eq!(page.typed, "no such host");
    assert_eq!(page.pick_at(page.active(3)), Pick::AddHost);

    // One word reads as a host to connect to.
    assert!(!world.page(&state, &place, "zzzz").nothing());
}

#[test]
fn the_arrow_keys_walk_every_entry_and_go_around_the_ends() {
    let world = World::demo();
    let mut state = grouped();
    let place = new_tab(&mut state);
    let page = world.page(&state, &place, "");
    let last = page.len() - 1;

    assert_eq!(page.step(0, true), 1);
    assert_eq!(page.step(0, false), last);
    assert_eq!(page.step(last, true), 0);
    assert_eq!(page.step(4, true), 5);
    // A cursor left beyond a list that got shorter counts from its end.
    assert_eq!(page.active(99), last);
    assert_eq!(page.step(99, false), last - 1);
}

#[test]
fn a_pane_beside_a_terminal_offers_its_host_first() {
    let world = World::demo();
    let mut state = grouped();
    let web = state.open(ssh("web-01"), "web-01");
    let place = pane_beside(&mut state, &web);
    let page = world.page(&state, &place, "");

    assert_eq!(titles(&page), ["On web-01"]);
    assert_eq!(
        card_labels(&page),
        [[
            "Terminal",
            "File browser",
            "Port forwarding",
            "Source control",
            "Workloads",
            "Host monitor"
        ]]
    );
    // The mark of the section is the host's: the icon chosen for it.
    assert_eq!(
        page.sections[0].icon,
        Some(TabGlyph::Host {
            chosen: Some("debian".into()),
            kind: "DnsOutlined"
        })
    );
    assert_eq!(
        page.sections[0].cards[0].pick,
        Pick::SplitSession { tab: web.clone() }
    );
    // Its own host is the cards: the rows are the others, this computer first.
    assert_eq!(page.hosts[0].label, "Local terminal");
    assert_eq!(page.hosts[0].detail.as_deref(), Some("this computer"));
    assert_eq!(page.hosts[0].icon, TabGlyph::Icon("Terminal"));
    assert_eq!(actions(&page.hosts[0]), ["File browser"]);
    assert!(!labels(&page.hosts).contains(&"web-01"));
    assert_eq!(page.hosts.len(), 11);

    // The terminal card is another terminal of the host, where the pane is.
    let pending = place.pending.clone().unwrap();
    assert_eq!(run(&mut state, &place, &page.pick_at(0)), Rest::Done);
    assert!(state.tab(&pending).is_none());
    let terminals: Vec<&TerminalTab> = state
        .tabs
        .iter()
        .filter(|tab| tab.profile == Some(ssh("web-01")) && tab.tool.is_none())
        .collect();
    assert_eq!(terminals.len(), 2);
}

#[test]
fn a_pane_beside_a_terminal_opens_a_tool_of_the_host_in_its_place() {
    let world = World::demo();
    let mut state = grouped();
    let web = state.open(ssh("web-01"), "web-01");
    let place = pane_beside(&mut state, &web);
    let page = world.page(&state, &place, "");
    let files = &page.sections[0].cards[1];
    assert_eq!(files.key, "tool:files");
    assert_eq!(files.pick, Pick::OwnTool(PaneTool::Files));

    assert_eq!(run(&mut state, &place, &files.pick), Rest::Done);
    assert!(state.tab(place.pending.as_deref().unwrap()).is_none());
    let tool = state
        .tabs
        .iter()
        .find(|tab| tab.tool == Some(PaneTool::Files))
        .expect("the file browser");
    assert_eq!(tool.profile, Some(ssh("web-01")));
    assert_eq!(state.active_id.as_deref(), Some(tool.id.as_str()));
}

#[test]
fn a_pane_beside_a_tool_leaves_that_tool_out_and_opens_a_plain_session() {
    let world = World::demo();
    let mut state = grouped();
    let web = state.open(ssh("web-01"), "web-01");
    let ports = open_tool(
        &mut state,
        &ssh("web-01"),
        PaneTool::Ports,
        "web-01",
        None,
        None,
        None,
    )
    .expect("the forwards");
    let place = pane_beside(&mut state, &ports);
    let page = world.page(&state, &place, "");

    assert_eq!(
        card_labels(&page),
        [[
            "Terminal",
            "File browser",
            "Source control",
            "Workloads",
            "Host monitor"
        ]]
    );
    assert_eq!(page.sections[0].cards[0].pick, Pick::OwnSession);
    assert_eq!(run(&mut state, &place, &Pick::OwnSession), Rest::Done);
    let terminals = state
        .tabs
        .iter()
        .filter(|tab| tab.profile == Some(ssh("web-01")) && tab.tool.is_none())
        .count();
    assert_eq!(terminals, 2);
    assert!(state.tab(&web).is_some());
}

#[test]
fn a_pane_of_another_kind_of_session_names_what_it_opens() {
    let world = World::demo();
    let mut state = grouped();
    let vnc = world.catalog.profiles[3].profile.to_session_profile();
    let desktop = state.open(vnc, "design-vm");
    let place = pane_beside(&mut state, &desktop);
    let page = world.page(&state, &place, "");
    assert_eq!(titles(&page), ["On design-vm"]);
    assert_eq!(card_labels(&page), [["VNC desktop"]]);
    assert_eq!(
        page.sections[0].cards[0].icon,
        TabGlyph::Icon("ScreenShareOutlined")
    );
    assert_eq!(session_name(ProfileKind::Serial), "Serial console");
    assert_eq!(session_name(ProfileKind::Telnet), "Telnet console");
    assert_eq!(session_name(ProfileKind::Rdp), "RDP desktop");
    assert_eq!(session_name(ProfileKind::Gnmi), "gNMI workbench");
    assert_eq!(session_name(ProfileKind::Netconf), "NETCONF workbench");
    assert_eq!(session_name(ProfileKind::Web), "Web page");
}

#[test]
fn a_local_pane_is_this_computers() {
    let world = World::demo();
    let mut state = grouped();
    let shell = state.open(crate::model::local_profile(), "Local");
    let place = pane_beside(&mut state, &shell);
    let page = world.page(&state, &place, "");
    assert_eq!(titles(&page), ["On this computer"]);
    assert_eq!(
        card_labels(&page),
        [[
            "Terminal",
            "File browser",
            "Source control",
            "Workloads",
            "Host monitor"
        ]]
    );
    assert_eq!(
        page.sections[0].icon,
        Some(TabGlyph::Icon("ComputerOutlined"))
    );
    assert!(!labels(&page.hosts).contains(&"Local terminal"));
}

#[test]
fn the_cards_of_a_new_tab_open_in_its_place() {
    let world = World::demo();
    let mut state = grouped();
    let place = new_tab(&mut state);
    let id = place.replace.clone().unwrap();
    let page = world.page(&state, &place, "");

    assert_eq!(run(&mut state, &place, &page.pick_at(0)), Rest::Done);
    assert!(matches!(
        tab(&state, &id).profile,
        Some(SessionProfile::Local(_))
    ));
    assert_eq!(state.tabs.len(), 1);

    let mut state = grouped();
    let place = new_tab(&mut state);
    let page = world.page(&state, &place, "");
    assert_eq!(run(&mut state, &place, &page.pick_at(1)), Rest::Done);
    assert_eq!(state.tabs.len(), 1);
    assert_eq!(state.tabs[0].tool, Some(PaneTool::Files));
    assert!(matches!(
        state.tabs[0].profile,
        Some(SessionProfile::Local(_))
    ));
}

#[test]
fn a_saved_host_is_left_to_the_window_to_connect() {
    let world = World::demo();
    let mut state = grouped();
    let place = new_tab(&mut state);
    let page = world.page(&state, &place, "");
    let bastion = row(&page.hosts, "bastion");
    let rest = run(&mut state, &place, &bastion.pick);
    let Rest::Connect { host, replace } = rest else {
        panic!("the window connects a saved host");
    };
    assert_eq!(host.key(), "ssh:bastion");
    assert_eq!(replace, place.replace);
    // A tool of it opens here, in the host's color.
    let files = &bastion.actions[0];
    assert_eq!(files.label, "File browser");
    assert_eq!(run(&mut state, &place, &files.pick), Rest::Done);
    assert_eq!(state.tabs.len(), 1);
    assert_eq!(state.tabs[0].tool, Some(PaneTool::Files));
    assert_eq!(state.tabs[0].profile, Some(ssh("bastion")));
    assert_eq!(state.tabs[0].title, "bastion");
    assert_eq!(
        pick(
            &mut state,
            &mut LaunchGuard::default(),
            &PrefsState::default(),
            &place,
            &Pick::AddHost,
            Instant::now(),
        ),
        Rest::AddHost
    );
}

#[test]
fn hosts_other_than_shells_have_no_buttons() {
    let world = World::demo();
    let mut state = grouped();
    let place = new_tab(&mut state);
    let page = world.page(&state, &place, "");
    for label in [
        "design-vm",
        "lab-console",
        "win-build",
        "core-switch (console)",
    ] {
        assert!(row(&page.hosts, label).actions.is_empty(), "{label}");
    }
    let vnc = row(&page.hosts, "design-vm");
    assert_eq!(
        vnc.icon,
        TabGlyph::Host {
            chosen: None,
            kind: "ScreenShareOutlined"
        }
    );
    assert!(matches!(
        run(&mut state, &place, &vnc.pick),
        Rest::Connect { .. }
    ));
}

#[test]
fn a_host_reached_with_the_systems_ssh_or_in_console_mode_offers_less() {
    let mut world = World::demo();
    metadata(&mut world, "bastion").system_open_ssh = Some(true);
    metadata(&mut world, "cache-01").console_compatibility = Some(true);
    metadata(&mut world, "db-01").disable_sftp = Some(true);
    let mut state = grouped();
    let place = new_tab(&mut state);
    let page = world.page(&state, &place, "");
    assert!(row(&page.hosts, "bastion").actions.is_empty());
    assert_eq!(actions(row(&page.hosts, "cache-01")), ["Port forwarding"]);
    assert_eq!(
        actions(row(&page.hosts, "db-01")),
        ["Port forwarding", "New Rex session", "New tmux session"]
    );
}

#[test]
fn an_open_host_that_is_not_saved_is_listed_too() {
    let world = World::demo();
    let mut state = grouped();
    let adhoc = state.open(ssh("ops@staging-07"), "ops@staging-07");
    let telnet = state.open(crate::model::telnet_profile("192.0.2.9", 23), "old-switch");
    let place = new_tab(&mut state);
    let page = world.page(&state, &place, "");
    assert_eq!(labels(&page.hosts[..2]), ["ops@staging-07", "old-switch"]);
    assert_eq!(page.hosts[0].pick, Pick::Show { tab: adhoc });
    assert_eq!(page.hosts[1].pick, Pick::Show { tab: telnet });
    assert_eq!(page.hosts[1].icon, TabGlyph::Icon("LanguageOutlined"));
    assert!(page.hosts[1].actions.is_empty());
    // Its protocol finds it.
    let page = world.page(&state, &place, "telnet");
    assert_eq!(
        labels(&page.hosts),
        ["old-switch", "core-switch (console)", "telnet"]
    );
}

#[test]
fn a_new_session_of_tmux_is_a_terminal_its_server_keeps() {
    let world = World::demo();
    let mut state = grouped();
    let place = new_tab(&mut state);
    let page = world.page(&state, &place, "");
    let build = row(&page.hosts, "build-01");
    // Before the host was read either server may be there, and either can be asked for.
    assert_eq!(
        actions(build),
        [
            "File browser",
            "Port forwarding",
            "New Rex session",
            "New tmux session"
        ]
    );
    let rex = &build.actions[2];
    assert_eq!(rex.icon, TabGlyph::Kept(SessionServer::Rex));
    let tmux = &build.actions[3];
    assert_eq!(tmux.icon, TabGlyph::Kept(SessionServer::Tmux));
    assert!(!tmux.always_visible);
    assert_eq!(run(&mut state, &place, &tmux.pick), Rest::Done);
    assert_eq!(state.tabs.len(), 1);
    let kept = kept_session(state.tabs[0].profile.as_ref()).expect("a kept session");
    assert_eq!(kept.kind, SessionServer::Tmux);
    assert!(kept.start_new);
    assert_eq!(state.tabs[0].title, "build-01");
}

#[test]
fn what_was_found_on_a_host_decides_what_its_row_offers() {
    let mut world = World::demo();
    world.records = vec![build_record(&[])];
    world
        .statuses
        .insert("ssh:web-01".into(), EnvironmentStatus::Ready);
    let mut state = grouped();
    let place = new_tab(&mut state);
    let page = world.page(&state, &place, "");
    // A server that was found stays in sight.
    let build = row(&page.hosts, "build-01");
    assert_eq!(
        actions(build),
        ["File browser", "Port forwarding", "New tmux session"]
    );
    assert!(build.actions[2].always_visible);
    // A host that was read and has none offers none.
    assert_eq!(
        actions(row(&page.hosts, "web-01")),
        ["File browser", "Port forwarding"]
    );

    // Where new terminals are sessions of tmux, the row starts one and keeps a plain one at hand.
    world.preferred = NewTerminalKind::Tmux;
    let page = world.page(&state, &place, "");
    let build = row(&page.hosts, "build-01");
    assert_eq!(
        actions(build),
        [
            "New terminal",
            "File browser",
            "Port forwarding",
            "New tmux session"
        ]
    );
    assert!(matches!(
        build.pick,
        Pick::Open {
            server: Some(SessionServer::Tmux),
            ..
        }
    ));
}

#[test]
fn this_computers_tmux_is_a_card_and_comes_first_where_new_terminals_are_its_sessions() {
    let mut world = World::demo();
    world.records = vec![local_record(&["rex", "tmux"])];
    let mut state = grouped();
    let place = new_tab(&mut state);
    let page = world.page(&state, &place, "");
    assert_eq!(
        card_labels(&page)[0][..4],
        ["Terminal", "Rex session", "tmux session", "File browser"]
    );
    assert_eq!(page.key_at(1), "session:rex");
    assert_eq!(page.key_at(2), "session:tmux");
    assert_eq!(
        page.sections[0].cards[2].icon,
        TabGlyph::Kept(SessionServer::Tmux)
    );

    world.preferred = NewTerminalKind::Tmux;
    let page = world.page(&state, &place, "");
    assert_eq!(
        card_labels(&page)[0][..3],
        ["tmux session", "Terminal", "Rex session"]
    );
    assert_eq!(run(&mut state, &place, &page.pick_at(0)), Rest::Done);
    let kept = kept_session(state.tabs[0].profile.as_ref()).expect("a kept session");
    assert_eq!(kept.kind, SessionServer::Tmux);
    assert!(matches!(
        state.tabs[0].profile,
        Some(SessionProfile::Local(_))
    ));

    // And Rex's where they are its: Enter starts a session of this computer's Rex.
    world.preferred = NewTerminalKind::Rex;
    let mut state = grouped();
    let place = new_tab(&mut state);
    let page = world.page(&state, &place, "");
    assert_eq!(
        card_labels(&page)[0][..3],
        ["Rex session", "Terminal", "tmux session"]
    );
    assert_eq!(run(&mut state, &place, &page.pick_at(0)), Rest::Done);
    let kept = kept_session(state.tabs[0].profile.as_ref()).expect("a kept session");
    assert_eq!(kept.kind, SessionServer::Rex);
    assert!(kept.start_new);
    // The plain terminal beside it stays an ordinary one.
    let mut state = grouped();
    let place = new_tab(&mut state);
    assert_eq!(run(&mut state, &place, &page.pick_at(1)), Rest::Done);
    assert_eq!(kept_session(state.tabs[0].profile.as_ref()), None);
}

#[test]
fn the_sessions_a_host_keeps_are_listed_and_come_back_in_the_tabs_place() {
    let mut world = World::demo();
    world.records = vec![build_record(&[
        session("$0", "deploy", &["%0", "%1"]),
        session("$1", "logs", &["%5"]),
    ])];
    let mut state = grouped();
    let place = new_tab(&mut state);
    let page = world.page(&state, &place, "");

    assert_eq!(labels(&page.sessions), ["deploy", "logs"]);
    let deploy = &page.sessions[0];
    assert_eq!(deploy.key, r#"["ssh:build-01","tmux","$0"]"#);
    assert_eq!(deploy.detail.as_deref(), Some("tmux · build-01"));
    assert_eq!(deploy.hint.as_deref(), Some("2 terminals"));
    assert_eq!(deploy.icon, TabGlyph::Kept(SessionServer::Tmux));
    assert_eq!(page.sessions[1].hint.as_deref(), Some("1 terminal"));
    // The cards, then the sessions, then the hosts.
    assert_eq!(page.key_at(5), deploy.key);
    assert_eq!(page.key_at(7), "ssh:build-01");

    // The host, the server and the name of a session find it.
    assert_eq!(
        labels(&world.page(&state, &place, "logs").sessions),
        ["logs"]
    );
    assert_eq!(world.page(&state, &place, "tmux").sessions.len(), 2);
    assert_eq!(world.page(&state, &place, "build").sessions.len(), 2);
    assert!(world.page(&state, &place, "web").sessions.is_empty());

    assert_eq!(run(&mut state, &place, &page.sessions[1].pick), Rest::Done);
    assert!(state.tab(place.replace.as_deref().unwrap()).is_none());
    assert_eq!(state.tabs.len(), 1);
    let kept = kept_session(state.tabs[0].profile.as_ref()).expect("a kept session");
    assert_eq!(kept.session.as_deref(), Some("$1"));

    // It says so once it is open.
    let place = new_tab(&mut state);
    let page = world.page(&state, &place, "");
    assert_eq!(page.sessions[1].hint.as_deref(), Some("open"));
}

/// The page lists what a host keeps as it was read. The order a person gave the sessions in
/// the Hosts panel (Alt+Up there, `sessionOrder` of the record) is the panel's alone:
/// `EmptyPane.tsx` walks `record.sessions`, and only `sidebar-sessions.ts` asks
/// `orderRexSessions`.
#[test]
fn a_session_moved_in_the_hosts_panel_keeps_its_place_on_the_page() {
    use crate::features::rex::hosts::order_rex_sessions;

    let mut world = World::demo();
    let mut record = build_record(&[
        session("$0", "deploy", &["%0"]),
        session("$1", "logs", &["%5"]),
    ]);
    record.session_order = Some(vec!["$1".into(), "$0".into()]);
    let panel: Vec<&str> = order_rex_sessions(&record.sessions, record.session_order.as_deref())
        .into_iter()
        .map(|session| session.label.as_str())
        .collect();
    assert_eq!(panel, ["logs", "deploy"]);
    world.records = vec![record];
    let mut state = grouped();
    let place = new_tab(&mut state);

    assert_eq!(
        labels(&world.page(&state, &place, "").sessions),
        ["deploy", "logs"]
    );
}

/// A session of Rex with one terminal, as its server lists it.
fn rex_session(name: &str) -> TmuxSession {
    serde_json::from_value(json!({
        "id": format!("session:{name}"),
        "label": name,
        "windows": [{
            "id": format!("window:{name}"),
            "label": "w",
            "terminals": [{ "id": format!("block:{name}"), "label": "shell" }],
            "layout": { "terminal": format!("block:{name}") },
        }],
    }))
    .expect("a session")
}

#[test]
fn the_sessions_of_both_servers_are_listed_and_open_as_the_hub_opens_them() {
    let mut world = World::demo();
    let mut record = build_record(&[session("$0", "deploy", &["%0"])]);
    record.servers = Some(vec![SessionServer::Rex, SessionServer::Tmux]);
    record.running = true;
    record.sessions.insert(0, rex_session("work"));
    world.records = vec![record];
    let mut state = grouped();
    let place = new_tab(&mut state);
    let page = world.page(&state, &place, "");

    assert_eq!(labels(&page.sessions), ["work", "deploy"]);
    let work = &page.sessions[0];
    assert_eq!(work.key, r#"["ssh:build-01","rex","session:work"]"#);
    assert_eq!(work.detail.as_deref(), Some("Rex · build-01"));
    assert_eq!(work.hint.as_deref(), Some("1 terminal"));
    assert_eq!(work.icon, TabGlyph::Kept(SessionServer::Rex));
    assert_eq!(page.sessions[1].detail.as_deref(), Some("tmux · build-01"));
    // The server finds its sessions.
    assert_eq!(
        labels(&world.page(&state, &place, "rex").sessions),
        ["work"]
    );
    // The host's row offers a new session of either.
    assert_eq!(
        actions(row(&page.hosts, "build-01")),
        [
            "File browser",
            "Port forwarding",
            "New Rex session",
            "New tmux session"
        ]
    );

    assert_eq!(run(&mut state, &place, &work.pick), Rest::Done);
    assert!(state.tab(place.replace.as_deref().unwrap()).is_none());
    assert_eq!(state.tabs.len(), 1);
    let kept = kept_session(state.tabs[0].profile.as_ref()).expect("a kept session");
    assert_eq!(kept.kind, SessionServer::Rex);
    assert_eq!(kept.session.as_deref(), Some("session:work"));
    assert_eq!(kept.block.as_deref(), Some("block:work"));
    let place = new_tab(&mut state);
    let page = world.page(&state, &place, "");
    assert_eq!(page.sessions[0].hint.as_deref(), Some("open"));
    assert_eq!(page.sessions[1].hint.as_deref(), Some("1 terminal"));
}

#[test]
fn a_host_taken_out_of_the_lists_shows_no_sessions() {
    let mut world = World::demo();
    let mut record = build_record(&[session("$0", "deploy", &["%0"])]);
    record.hidden = Some(true);
    world.records = vec![record];
    let mut state = grouped();
    let place = new_tab(&mut state);
    assert!(world.page(&state, &place, "").sessions.is_empty());
}

#[test]
fn a_pane_added_to_a_kept_session_offers_the_session_and_its_host() {
    let mut world = World::demo();
    let deploy = session("$0", "deploy", &["%0"]);
    world.records = vec![build_record(std::slice::from_ref(&deploy))];
    let mut state = grouped();
    open_rex_session(&mut state, &rex_record_host(&world.records[0]), &deploy);
    let attached = state.active_id.clone().expect("the session's tab");
    let place = pane_beside(&mut state, &attached);
    let page = world.page(&state, &place, "");

    assert_eq!(titles(&page), ["In deploy · build-01", "On build-01"]);
    assert_eq!(
        card_labels(&page),
        [
            vec!["Terminal"],
            vec![
                "Terminal",
                "File browser",
                "Port forwarding",
                "Source control",
                "Workloads",
                "Host monitor"
            ]
        ]
    );
    assert_eq!(
        page.sections[0].icon,
        Some(TabGlyph::Kept(SessionServer::Tmux))
    );
    assert_eq!(page.key_at(0), "session");
    assert_eq!(page.key_at(1), "host");
    // The session the pane was added to is the first section, and no row.
    assert!(page.sessions.is_empty());

    // Another terminal of the session is the server's to make.
    let pending = place.pending.clone().unwrap();
    assert_eq!(
        run(&mut state, &place, &page.pick_at(0)),
        Rest::Sibling {
            tab: attached,
            direction: PaneDirection::Right,
            replace: Some(pending.clone()),
        }
    );
    // A plain terminal on the host takes the pane.
    assert_eq!(run(&mut state, &place, &page.pick_at(1)), Rest::Done);
    assert!(state.tab(&pending).is_none());
    assert!(
        state
            .tabs
            .iter()
            .any(|tab| tab.profile == Some(ssh("build-01")))
    );
}

#[test]
fn a_wsl_distribution_is_a_host_of_its_own() {
    let mut world = World::demo();
    world.wsl = vec![WslLauncher {
        launcher: LocalShellProfileConfig {
            id: "wsl-ubuntu".into(),
            name: " ".into(),
            shell: "wsl.exe".into(),
            args: vec!["-d".into(), "Ubuntu".into()],
            cwd: String::new(),
            startup_command: String::new(),
        },
        key: "wsl:ubuntu".into(),
        label: "Ubuntu".into(),
        distribution: "Ubuntu".into(),
    }];
    let mut state = grouped();
    let place = new_tab(&mut state);
    let page = world.page(&state, &place, "");
    // Not this computer's cards, though its shell is a local one.
    let ubuntu = &page.hosts[0];
    assert_eq!(ubuntu.label, "Ubuntu");
    assert_eq!(ubuntu.hint.as_deref(), Some("WSL"));
    assert!(ubuntu.actions.is_empty());
    assert_eq!(
        labels(&world.page(&state, &place, "wsl").hosts),
        ["Ubuntu", "wsl"]
    );

    assert_eq!(run(&mut state, &place, &ubuntu.pick), Rest::Done);
    let Some(SessionProfile::Local(local)) = &state.tabs[0].profile else {
        panic!("a local shell");
    };
    assert_eq!(local.shell.as_deref(), Some("wsl.exe"));
    assert_eq!(local.environment, None);

    // What was found in the distribution is offered on its row, and where new terminals are
    // sessions of that server the row starts one in the distribution, with an ordinary
    // terminal beside it.
    world.records = vec![
        serde_json::from_value(json!({
            "key": "wsl:ubuntu",
            "label": "Ubuntu",
            "wsl": "Ubuntu",
            "running": false,
            "servers": ["tmux"],
            "sessions": [],
            "seenAt": 0,
        }))
        .expect("a record"),
    ];
    let mut state = grouped();
    let place = new_tab(&mut state);
    let page = world.page(&state, &place, "");
    assert_eq!(actions(&page.hosts[0]), ["New tmux session"]);
    assert!(page.hosts[0].actions[0].always_visible);
    world.preferred = NewTerminalKind::Tmux;
    let page = world.page(&state, &place, "");
    let ubuntu = &page.hosts[0];
    assert_eq!(actions(ubuntu), ["New terminal", "New tmux session"]);
    assert_eq!(run(&mut state, &place, &ubuntu.pick), Rest::Done);
    let Some(SessionProfile::Local(local)) = &state.tabs[0].profile else {
        panic!("a local shell");
    };
    assert_eq!(local.shell.as_deref(), Some("wsl.exe"));
    assert_eq!(
        local.args.as_deref(),
        Some(&["-d".to_owned(), "Ubuntu".to_owned()][..])
    );
    let kept = kept_session(state.tabs[0].profile.as_ref()).expect("a kept session");
    assert_eq!(kept.kind, SessionServer::Tmux);
    assert!(kept.start_new);
    let mut state = grouped();
    let place = new_tab(&mut state);
    assert_eq!(run(&mut state, &place, &ubuntu.actions[0].pick), Rest::Done);
    assert_eq!(kept_session(state.tabs[0].profile.as_ref()), None);
}

#[test]
fn escape_gives_the_pane_back() {
    let mut state = grouped();
    // The window's only tab stays.
    let place = new_tab(&mut state);
    assert!(!give_back(&mut state, &place));
    assert_eq!(state.tabs.len(), 1);

    let web = state.open(ssh("web-01"), "web-01");
    assert!(give_back(&mut state, &place));
    assert_eq!(state.tabs.len(), 1);

    let place = pane_beside(&mut state, &web);
    assert_eq!(state.tabs.len(), 2);
    assert!(give_back(&mut state, &place));
    assert_eq!(state.tabs.len(), 1);
    assert_eq!(state.active_id.as_deref(), Some(web.as_str()));

    // A pane without tabs has nothing to give back.
    assert!(!give_back(&mut state, &Place::default()));
}
