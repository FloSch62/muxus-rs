//! tests/unit/client/open-several-hosts.test.ts
//!
//! `openManagedHosts` asks before it opens more than ten hosts, and opens them once that was
//! confirmed: the question is `session_actions::open_hosts_question`, what follows a yes
//! `session_actions::open_managed_hosts`.

use std::time::Instant;

use super::fixtures::*;
use crate::features::launcher::sessions::tab_host_key;
use crate::hosts::ManagedHost;
use crate::state::session_actions::{
    LaunchGuard, Question, open_hosts_question, open_managed_hosts,
};
use crate::state::tab_state::{SessionSetEntry, TabPatch, TabStatus, TabsState};
use crate::state::workspace_layout::PaneTool;

fn host(name: &str) -> ManagedHost {
    let entry = serde_json::json!({
        "id": name,
        "kind": "telnet",
        "name": name,
        "profile": {
            "kind": "telnet",
            "profileId": name,
            "host": format!("{name}.example.test"),
            "port": 23,
        },
        "metadata": { "profileId": name, "connectCount": 0 },
        "createdAt": "2026-01-01T00:00:00Z",
        "updatedAt": "2026-01-01T00:00:00Z",
    });
    ManagedHost::profile(serde_json::from_value(entry).expect("a saved host"))
}

fn many(count: usize) -> Vec<ManagedHost> {
    (1..=count)
        .map(|index| host(&format!("host-{index}")))
        .collect()
}

fn titles(state: &TabsState) -> Vec<&str> {
    state.tabs.iter().map(|tab| tab.title.as_str()).collect()
}

fn in_front(state: &TabsState) -> Option<&str> {
    state.active_tab().map(|tab| tab.title.as_str())
}

/// `openManagedHosts`: the hosts opened, or the question it asks first. A question is left
/// unanswered here, so nothing opens, as when it is answered with no.
fn open_hosts(
    state: &mut TabsState,
    guard: &mut LaunchGuard,
    hosts: &[ManagedHost],
) -> Option<Question> {
    let question = open_hosts_question(state, hosts, &tab_host_key);
    if question.is_none() {
        open_managed_hosts(
            state,
            guard,
            hosts,
            &tab_host_key,
            Instant::now(),
            &|profile, _| profile,
        );
    }
    question
}

// describe: openManagedHosts

/// A host that has no tab yet opens what new terminals are set to be, as it does from its
/// row (`connectManagedHost(host)`); one that has a tab keeps to it as it is.
#[test]
fn opens_a_host_without_a_tab_as_new_terminals_are_set_to_be() {
    use crate::features::rex::tabs::{is_rex_tab, new_kept_session};
    use crate::hosts::test_support::ssh_host;
    use muxus_core::protocol::SessionProfile;
    use muxus_core::rex::SessionServer;

    let (mut state, mut guard) = (store(), LaunchGuard::default());
    let hosts = [
        ManagedHost::ssh(ssh_host("web", None)),
        ManagedHost::ssh(ssh_host("db", None)),
    ];
    let ordinary = |profile: SessionProfile, _: Option<&str>| profile;
    let kept = |profile: SessionProfile, _: Option<&str>| match profile {
        SessionProfile::Ssh(mut ssh) => {
            ssh.environment = Some(new_kept_session(SessionServer::Rex));
            SessionProfile::Ssh(ssh)
        }
        other => other,
    };
    let now = Instant::now();
    open_managed_hosts(
        &mut state,
        &mut guard,
        &hosts[..1],
        &tab_host_key,
        now,
        &ordinary,
    );
    open_managed_hosts(&mut state, &mut guard, &hosts, &tab_host_key, now, &kept);
    assert_eq!(titles(&state), ["web", "db"]);
    let rex: Vec<bool> = state.tabs.iter().map(is_rex_tab).collect();
    assert_eq!(rex, [false, true]);
}

#[test]
fn gives_each_host_a_tab_with_the_first_in_front() {
    let (mut state, mut guard) = (store(), LaunchGuard::default());
    let hosts = [host("web"), host("db"), host("cache")];
    assert_eq!(open_hosts(&mut state, &mut guard, &hosts), None);

    assert_eq!(titles(&state), ["web", "db", "cache"]);
    assert_eq!(in_front(&state), Some("web"));
}

#[test]
fn does_not_open_a_host_again_that_has_a_session() {
    let (mut state, mut guard) = (store(), LaunchGuard::default());
    assert_eq!(open_hosts(&mut state, &mut guard, &[host("db")]), None);
    assert_eq!(
        open_hosts(&mut state, &mut guard, &[host("db"), host("web")]),
        None
    );

    assert_eq!(titles(&state), ["db", "web"]);
    assert_eq!(in_front(&state), Some("db"));
}

#[test]
fn connects_a_host_whose_session_ended_in_the_tab_it_has() {
    let (mut state, mut guard) = (store(), LaunchGuard::default());
    assert_eq!(open_hosts(&mut state, &mut guard, &[host("db")]), None);
    let id = state.tabs[0].id.clone();
    state.update(
        &id,
        TabPatch {
            status: Some(TabStatus::Closed),
            ..TabPatch::default()
        },
    );

    assert_eq!(
        open_hosts(&mut state, &mut guard, &[host("db"), host("web")]),
        None
    );

    assert_eq!(titles(&state), ["db", "web"]);
    assert_eq!(state.tabs[0].status, TabStatus::Connecting);
}

#[test]
fn opens_a_host_that_has_only_a_file_browser() {
    let (mut state, mut guard) = (store(), LaunchGuard::default());
    let files = host("db");
    let ManagedHost::Profile(entry) = &files else {
        panic!("unexpected kind");
    };
    let profile = entry.profile.session_profile().expect("a session");
    state.open_pane(
        SessionSetEntry {
            profile,
            title: "db".into(),
            color: None,
        },
        Some(PaneTool::Files),
        None,
        None,
    );

    assert_eq!(
        open_hosts(&mut state, &mut guard, std::slice::from_ref(&files)),
        None
    );

    let tools: Vec<_> = state.tabs.iter().map(|tab| tab.tool).collect();
    assert_eq!(tools, [Some(PaneTool::Files), None]);
}

#[test]
fn asks_before_it_opens_more_than_ten() {
    let (mut state, mut guard) = (store(), LaunchGuard::default());
    assert_eq!(open_hosts(&mut state, &mut guard, &many(10)), None);

    // The ten that are open do not count.
    let question = open_hosts(&mut state, &mut guard, &many(21)).expect("a question");
    assert_eq!(question.title, "Open 11 hosts?");
    // Answered with no.
    assert_eq!(titles(&state).len(), 10);
}
