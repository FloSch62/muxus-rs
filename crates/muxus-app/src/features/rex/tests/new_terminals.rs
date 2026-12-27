//! `tests/unit/client/new-terminals.test.ts`. The launchers of `session-actions.ts` are the
//! window's; here they are the ones of the tab model, opening the profile this module names.

use std::time::Instant;

use muxus_core::protocol::{LocalProfile, SessionProfile};
use muxus_core::rex::{RexEnvironment, SessionServer};
use muxus_store::prefs::PrefsState;
use muxus_store::prefs::state::NewTerminalKind;
use serde_json::{Value, json};

use super::GREEN;
use crate::features::environments::model::EnvironmentHost;
use crate::features::rex::RexPrefs;
use crate::features::rex::hosts::{Found, KeptFound, RexHosts};
use crate::features::rex::tabs::{
    NewTerminals, new_kept_session, new_terminals_server, rex_tab_attached,
};
use crate::model::{local_profile, ssh_profile};
use crate::state::session_actions::{LaunchGuard, open_local_terminal, open_session_profile};
use crate::state::tabs::{IdGen, SessionSetEntry, SessionSetLayout, TabsState};

fn found(running: bool) -> KeptFound {
    KeptFound {
        rex: Found::Read(RexEnvironment {
            version: None,
            running,
            sessions: Vec::new(),
        }),
        ..KeptFound::default()
    }
}

fn ssh(key: &str, label: &str, profile: Value) -> EnvironmentHost {
    let Ok(SessionProfile::Ssh(profile)) = serde_json::from_value(profile) else {
        panic!("an SSH profile");
    };
    EnvironmentHost {
        key: key.into(),
        label: label.into(),
        profile: Some(profile),
        ..EnvironmentHost::default()
    }
}

fn build() -> EnvironmentHost {
    ssh(
        "ssh:build-01",
        "build-01",
        json!({ "kind": "ssh", "target": "build-01" }),
    )
}

fn typed() -> EnvironmentHost {
    ssh(
        "target:ops@jump.example.test",
        "ops@jump.example.test",
        json!({ "kind": "ssh", "target": "ops@jump.example.test" }),
    )
}

fn saved() -> EnvironmentHost {
    ssh("profile:lab", "Lab", saved_ssh())
}

fn saved_ssh() -> Value {
    json!({ "kind": "ssh", "target": "lab.example.test", "profileId": "lab" })
}

fn profile(value: Value) -> SessionProfile {
    serde_json::from_value(value).unwrap()
}

fn written(profile: &SessionProfile) -> Value {
    serde_json::to_value(profile).unwrap()
}

fn new_session() -> Value {
    serde_json::to_value(new_kept_session(SessionServer::Rex)).unwrap()
}

/// The hosts with Rex found on each of `found_on`.
fn remembered(found_on: &[EnvironmentHost]) -> RexHosts {
    let mut rex = RexHosts::default();
    for host in found_on {
        rex.remember(host, &found(true), 1);
    }
    rex
}

/// New terminals set to be Rex sessions, as every case starts.
fn in_rex(hosts: &RexHosts) -> NewTerminals<'_> {
    NewTerminals::new(hosts, NewTerminalKind::Rex)
}

/// A window's tabs and the launches it guards against a repeated click.
struct Window {
    tabs: TabsState,
    guard: LaunchGuard,
    now: Instant,
}

impl Window {
    fn new() -> Self {
        Self {
            tabs: TabsState::with_pane("pane-test", IdGen::sequential()),
            guard: LaunchGuard::default(),
            now: Instant::now(),
        }
    }

    fn local(&mut self, profile: Option<SessionProfile>) -> String {
        let profile = profile.unwrap_or_else(local_profile);
        open_local_terminal(
            &mut self.tabs,
            &mut self.guard,
            profile,
            "Local",
            None,
            self.now,
        )
    }

    fn connect(&mut self, profile: SessionProfile, title: &str, color: Option<&str>) -> String {
        let color = color.map(str::to_owned);
        open_session_profile(
            &mut self.tabs,
            &mut self.guard,
            profile,
            title,
            color,
            self.now,
        )
    }

    fn profile_of(&self, id: &str) -> Value {
        serde_json::to_value(&self.tabs.tab(id).expect("the tab").profile).unwrap()
    }

    fn title_of(&self, id: &str) -> &str {
        &self.tabs.tab(id).expect("the tab").title
    }
}

// where a new terminal is a Rex session

#[test]
fn is_nowhere_while_new_terminals_are_normal_ones_or_asked_for_at_the_plus() {
    let rex = remembered(&[build()]);
    let server = |wanted| new_terminals_server(&rex, "ssh:build-01", wanted);
    assert_eq!(server(NewTerminalKind::Normal), None);
    assert_eq!(server(NewTerminalKind::Ask), None);
    assert_eq!(server(NewTerminalKind::Rex), Some(SessionServer::Rex));
    // Asked for at the + is what the preferences start with.
    assert_eq!(RexPrefs::default().new_terminals, NewTerminalKind::Ask);
    assert_eq!(RexPrefs::from(&PrefsState::default()), RexPrefs::default());
}

#[test]
fn is_only_where_rex_was_found() {
    let rex = remembered(&[build()]);
    assert_eq!(in_rex(&rex).server("ssh:edge-router"), None);
    assert_eq!(in_rex(&rex).server("local"), None);
}

#[test]
fn counts_a_server_that_is_not_running_which_the_tab_starts() {
    let mut rex = RexHosts::default();
    rex.remember(&build(), &found(false), 1);
    assert_eq!(
        in_rex(&rex).server("ssh:build-01"),
        Some(SessionServer::Rex)
    );
}

#[test]
fn leaves_out_a_host_whose_rex_sessions_were_taken_out_of_the_sidebar() {
    let mut rex = remembered(&[build()]);
    rex.set_hidden("ssh:build-01", true);
    assert_eq!(in_rex(&rex).server("ssh:build-01"), None);
}

// opening a terminal on this computer

#[test]
fn starts_a_rex_session_of_its_own_where_rex_runs_here() {
    let rex = remembered(&[EnvironmentHost::local()]);
    let mut window = Window::new();
    let id = window.local(in_rex(&rex).local_profile());
    assert_eq!(
        window.profile_of(&id),
        json!({ "kind": "local", "environment": { "kind": "rex", "startNew": true } })
    );
}

#[test]
fn stays_an_ordinary_shell_without_rex_or_with_new_terminals_set_to_normal_or_to_be_asked_for() {
    let nowhere = RexHosts::default();
    assert_eq!(in_rex(&nowhere).local_profile(), None);
    let mut window = Window::new();
    let id = window.local(in_rex(&nowhere).local_profile());
    assert_eq!(window.profile_of(&id), json!({ "kind": "local" }));
    let rex = remembered(&[EnvironmentHost::local()]);
    for wanted in [NewTerminalKind::Normal, NewTerminalKind::Ask] {
        assert_eq!(NewTerminals::new(&rex, wanted).local_profile(), None);
    }
}

#[test]
fn opens_an_ordinary_shell_when_that_is_what_was_asked_for() {
    let rex = remembered(&[EnvironmentHost::local()]);
    assert_eq!(NewTerminals::plain(&rex).local_profile(), None);
    let mut window = Window::new();
    let id = window.local(NewTerminals::plain(&rex).local_profile());
    assert_eq!(window.profile_of(&id), json!({ "kind": "local" }));
}

#[test]
fn does_not_take_a_normal_terminal_asked_for_right_after_a_rex_one_for_a_repeated_click() {
    let rex = remembered(&[EnvironmentHost::local()]);
    let mut window = Window::new();
    let first = window.local(in_rex(&rex).local_profile());
    let second = window.local(NewTerminals::plain(&rex).local_profile());
    assert_ne!(second, first);
    assert_eq!(window.tabs.tabs.len(), 2);
}

// opening a shell that stands for a WSL distribution

fn wsl_shell(args: &[&str]) -> LocalProfile {
    LocalProfile {
        shell: Some("wsl.exe".into()),
        args: Some(args.iter().map(|argument| argument.to_string()).collect()),
        ..LocalProfile::default()
    }
}

#[test]
fn starts_a_rex_session_of_its_own_in_a_wsl_distribution_that_has_rex() {
    let rex = remembered(&[EnvironmentHost::wsl("Ubuntu")]);
    let opened = in_rex(&rex)
        .wsl_shell_profile(&wsl_shell(&["-d", "ubuntu"]))
        .expect("a session");
    assert_eq!(
        written(&opened),
        json!({
            "kind": "local", "shell": "wsl.exe", "args": ["-d", "ubuntu"],
            "environment": { "kind": "rex", "startNew": true },
        })
    );
}

#[test]
fn leaves_a_shell_alone_that_is_no_distribution_or_whose_distribution_has_no_rex() {
    let rex = remembered(&[EnvironmentHost::wsl("Ubuntu"), EnvironmentHost::local()]);
    let new = in_rex(&rex);
    // Another distribution, where no Rex was found.
    assert_eq!(new.wsl_shell_profile(&wsl_shell(&["-d", "Debian"])), None);
    // Something in the distribution, not the distribution: another user, a command.
    assert_eq!(
        new.wsl_shell_profile(&wsl_shell(&["-d", "Ubuntu", "-u", "root"])),
        None
    );
    assert_eq!(
        new.wsl_shell_profile(&wsl_shell(&["-d", "Ubuntu", "--", "htop"])),
        None
    );
    // The default distribution is not named, so nothing is known of it.
    assert_eq!(new.wsl_shell_profile(&wsl_shell(&[])), None);
    // A shell of this computer, though Rex runs here.
    let bash = LocalProfile {
        shell: Some("bash".into()),
        ..LocalProfile::default()
    };
    assert_eq!(new.wsl_shell_profile(&bash), None);
    // An ordinary terminal was asked for, or new terminals are no sessions of a server.
    let ubuntu = wsl_shell(&["-d", "Ubuntu"]);
    assert_eq!(NewTerminals::plain(&rex).wsl_shell_profile(&ubuntu), None);
    for wanted in [NewTerminalKind::Normal, NewTerminalKind::Ask] {
        assert_eq!(
            NewTerminals::new(&rex, wanted).wsl_shell_profile(&ubuntu),
            None
        );
    }
}

// connecting to a host

#[test]
fn starts_a_rex_session_on_a_host_from_the_ssh_config_that_has_rex() {
    let rex = remembered(&[build()]);
    let mut window = Window::new();
    let id = window.connect(in_rex(&rex).target_profile("build-01"), "build-01", None);
    assert_eq!(
        window.profile_of(&id),
        json!({ "kind": "ssh", "target": "build-01", "environment": new_session() })
    );
    let id = window.connect(
        in_rex(&rex).target_profile("edge-router"),
        "edge-router",
        None,
    );
    assert_eq!(
        window.profile_of(&id),
        json!({ "kind": "ssh", "target": "edge-router" })
    );
}

#[test]
fn starts_one_on_a_destination_that_was_only_typed() {
    let rex = remembered(&[typed()]);
    assert_eq!(
        written(&in_rex(&rex).target_profile("ops@jump.example.test")),
        json!({ "kind": "ssh", "target": "ops@jump.example.test", "environment": new_session() })
    );
}

#[test]
fn keeps_the_hosts_name_and_color_on_the_tab() {
    let rex = remembered(&[build()]);
    let mut window = Window::new();
    let id = window.connect(
        in_rex(&rex).target_profile("build-01"),
        "Build box",
        Some(GREEN),
    );
    let tab = window.tabs.tab(&id).unwrap();
    assert_eq!(tab.title, "Build box");
    assert_eq!(tab.color.as_deref(), Some(GREEN));
    assert_eq!(window.profile_of(&id)["environment"], new_session());
}

#[test]
fn starts_one_on_a_saved_ssh_host() {
    let rex = remembered(&[saved()]);
    let opened = in_rex(&rex).saved_host_profile("lab", profile(saved_ssh()));
    assert_eq!(
        written(&opened),
        json!({
            "kind": "ssh",
            "target": "lab.example.test",
            "profileId": "lab",
            "environment": new_session(),
        })
    );
}

#[test]
fn leaves_a_saved_host_alone_that_opens_in_an_environment_of_its_own_or_is_no_ssh_host() {
    let rex = remembered(&[saved()]);
    let in_container = json!({
        "kind": "ssh",
        "target": "lab.example.test",
        "profileId": "lab",
        "environment": { "kind": "container", "runtime": "docker", "container": "web" },
    });
    let opened = in_rex(&rex).saved_host_profile("lab", profile(in_container.clone()));
    assert_eq!(written(&opened), in_container);
    let telnet =
        json!({ "kind": "telnet", "profileId": "lab", "host": "lab.example.test", "port": 23 });
    let opened = in_rex(&rex).saved_host_profile("lab", profile(telnet.clone()));
    assert_eq!(written(&opened), telnet);
}

#[test]
fn opens_an_ordinary_session_when_that_is_what_was_asked_for() {
    let rex = remembered(&[build(), saved()]);
    let plain = NewTerminals::plain(&rex);
    assert_eq!(plain.target_profile("build-01"), ssh_profile("build-01"));
    assert_eq!(
        plain.config_host_profile("build-01"),
        ssh_profile("build-01")
    );
    assert_eq!(
        written(&plain.saved_host_profile("lab", profile(saved_ssh()))),
        saved_ssh()
    );
}

#[test]
fn does_not_take_an_ordinary_session_asked_for_right_after_a_rex_one_for_a_repeated_click() {
    let rex = remembered(&[build()]);
    // What tells the two launches apart is the server the first is a session of.
    assert_eq!(
        in_rex(&rex).target_server("build-01"),
        Some(SessionServer::Rex)
    );
    assert_eq!(NewTerminals::plain(&rex).target_server("build-01"), None);
    let mut window = Window::new();
    let first = window.connect(in_rex(&rex).target_profile("build-01"), "build-01", None);
    let second = window.connect(
        NewTerminals::plain(&rex).target_profile("build-01"),
        "build-01",
        None,
    );
    assert_ne!(second, first);
    assert_eq!(window.tabs.tabs.len(), 2);
}

#[test]
fn opens_a_whole_group_the_same_way_host_by_host() {
    let rex = remembered(&[build(), saved()]);
    let new = in_rex(&rex);
    let entry = |profile: SessionProfile, title: &str| SessionSetEntry {
        profile,
        title: title.into(),
        color: None,
    };
    let mut window = Window::new();
    let ids = window.tabs.launch_set(
        &[
            entry(new.config_host_profile("build-01"), "build-01"),
            entry(new.config_host_profile("edge-router"), "edge-router"),
            entry(new.saved_host_profile("lab", profile(saved_ssh())), "Lab"),
        ],
        SessionSetLayout::Grid,
    );
    let opened: Vec<Value> = ids.iter().map(|id| window.profile_of(id)).collect();
    assert_eq!(
        opened,
        [
            json!({ "kind": "ssh", "target": "build-01", "environment": new_session() }),
            json!({ "kind": "ssh", "target": "edge-router" }),
            json!({
                "kind": "ssh",
                "target": "lab.example.test",
                "profileId": "lab",
                "environment": new_session(),
            }),
        ]
    );
}

// a tab that started its session

#[test]
fn comes_back_to_that_session_from_then_on_and_is_named_after_it() {
    let rex = remembered(&[build()]);
    let mut window = Window::new();
    let id = window.connect(in_rex(&rex).target_profile("build-01"), "Build box", None);
    rex_tab_attached(
        &mut window.tabs,
        &id,
        "session:7",
        "block:7",
        Some("session-3"),
    );
    assert_eq!(
        window.profile_of(&id),
        json!({
            "kind": "ssh",
            "target": "build-01",
            "environment": { "kind": "rex", "session": "session:7", "block": "block:7", "name": "session-3" },
        })
    );
    assert_eq!(window.title_of(&id), "session-3 · Build box");
}

#[test]
fn is_named_after_the_session_alone_on_this_computer() {
    let rex = remembered(&[EnvironmentHost::local()]);
    let mut window = Window::new();
    let id = window.local(in_rex(&rex).local_profile());
    rex_tab_attached(
        &mut window.tabs,
        &id,
        "session:7",
        "block:7",
        Some("session-3"),
    );
    assert_eq!(
        window.profile_of(&id),
        json!({
            "kind": "local",
            "environment": { "kind": "rex", "session": "session:7", "block": "block:7", "name": "session-3" },
        })
    );
    assert_eq!(window.title_of(&id), "session-3");
}

#[test]
fn keeps_its_title_when_it_attached_to_a_session_it_was_opened_for() {
    let mut window = Window::new();
    let opened_for = profile(json!({
        "kind": "ssh",
        "target": "build-01",
        "environment": { "kind": "rex", "name": "work" },
    }));
    let id = window.tabs.open(opened_for, "work · build-01");
    rex_tab_attached(&mut window.tabs, &id, "session:1", "block:1", Some("work"));
    assert_eq!(window.title_of(&id), "work · build-01");
    // Attached again after a reconnect: still its own title.
    rex_tab_attached(&mut window.tabs, &id, "session:1", "block:2", Some("work"));
    assert_eq!(window.title_of(&id), "work · build-01");
}

#[test]
fn does_not_rename_itself_a_second_time_after_reconnecting() {
    let rex = remembered(&[build()]);
    let mut window = Window::new();
    let id = window.connect(in_rex(&rex).target_profile("build-01"), "build-01", None);
    rex_tab_attached(
        &mut window.tabs,
        &id,
        "session:7",
        "block:7",
        Some("session-3"),
    );
    rex_tab_attached(
        &mut window.tabs,
        &id,
        "session:7",
        "block:8",
        Some("session-3"),
    );
    assert_eq!(window.title_of(&id), "session-3 · build-01");
}
