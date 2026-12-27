//! The launcher's cases of `tests/unit/client/rex-sessions.test.ts` and
//! `rex-session-tabs.test.ts`: the terminals of the hosts read in this run, and the
//! sessions remembered for the others.

use gpui::TestAppContext;
use muxus_core::environments::HostEnvironment;
use muxus_core::rex::RexSession;

use super::fixtures::{build, local, single, work};
use super::lab::{Lab, rex_of};
use crate::features::environments::launcher::{
    EnvironmentLaunch, EnvironmentLaunchItem, environment_launch_items, remembered_rex_launch_items,
};
use crate::features::environments::model::{
    EnvironmentHost, EnvironmentKind, EnvironmentStatus, HostEnvironmentsEntry,
};
use crate::features::rex::hosts::{Found, KeptFound, RexHosts};
use crate::features::rex::hub::{DialError, ToastKind};
use crate::features::rex::section::RexRequest;

fn entry(host: EnvironmentHost, sessions: Option<Vec<RexSession>>) -> HostEnvironmentsEntry {
    HostEnvironmentsEntry {
        host,
        status: EnvironmentStatus::Ready,
        message: None,
        environments: sessions
            .map(|sessions| HostEnvironment::Rex(rex_of(sessions)))
            .into_iter()
            .collect(),
        problems: Vec::new(),
        sampled_at: None,
        automatic: true,
    }
}

fn found(sessions: Vec<RexSession>) -> KeptFound {
    KeptFound {
        rex: Found::Read(rex_of(sessions)),
        tmux: Found::Absent,
    }
}

fn request(item: &EnvironmentLaunchItem) -> RexRequest {
    match &item.launch {
        EnvironmentLaunch::Kept(request) => (**request).clone(),
        other => panic!("a kept terminal is attached to, not {other:?}"),
    }
}

#[gpui::test]
fn offers_every_terminal_in_the_launcher(cx: &mut TestAppContext) {
    let mut session = work();
    let first = &mut session.windows[0].terminals[0];
    first.status = Some(
        serde_json::from_value(serde_json::json!({ "state": "working", "progress": 10 })).unwrap(),
    );
    first.cwd = Some("/src".into());
    let items = environment_launch_items(&[entry(build(), Some(vec![session, single()]))]);
    let rows: Vec<(&str, &str)> = items
        .iter()
        .map(|item| (item.label.as_str(), item.detail.as_str()))
        .collect();
    assert_eq!(
        rows,
        [
            (
                "work · notes.md",
                "build-01 › Rex session · vim · /src · working 10%"
            ),
            ("work · bash", "build-01 › Rex session · bash"),
            ("work · logs", "build-01 › Rex session"),
            ("work · shell", "build-01 › Rex session"),
            ("deploys", "build-01 › Rex session · bash"),
        ]
    );
    assert_eq!(
        items[0].id,
        "environment:config:build-01:rex:session:work:block:a"
    );
    assert!(items.iter().all(|item| item.kind == EnvironmentKind::Rex));
    let lab = Lab::new(cx);
    let asked = lab.hub(cx, |hub, cx| hub.request(request(&items[4]), cx));
    assert!(asked.is_none());
    assert_eq!(lab.titles(), ["deploys · build-01"]);
}

#[gpui::test]
fn offers_the_sessions_of_hosts_not_read_in_this_run_and_reads_the_host_before_opening_one(
    cx: &mut TestAppContext,
) {
    let hidden = EnvironmentHost {
        key: "config:hidden".into(),
        label: "hidden".into(),
        ..build()
    };
    let mut rex = RexHosts::default();
    rex.remember(&build(), &found(vec![work(), single()]), 1);
    rex.remember(&local(), &found(vec![single()]), 1);
    rex.remember(&hidden, &found(vec![single()]), 1);
    rex.set_hidden(&hidden.key, true);

    // This computer was read in this run: its terminals are offered as they are now, elsewhere.
    let read = entry(local(), Some(vec![single()]));
    let items = remembered_rex_launch_items(rex.hosts.values(), std::slice::from_ref(&read));
    let rows: Vec<(&str, EnvironmentKind, &str, &str)> = items
        .iter()
        .map(|item| {
            (
                item.id.as_str(),
                item.kind,
                item.label.as_str(),
                item.detail.as_str(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            (
                "environment:config:build-01:rex:session:work",
                EnvironmentKind::Rex,
                "work",
                "build-01 › Rex session · 4 terminals"
            ),
            (
                "environment:config:build-01:rex:session:one",
                EnvironmentKind::Rex,
                "deploys",
                "build-01 › Rex session · bash"
            ),
        ]
    );
    for keyword in ["rex", "work", "build-01", "vim", "notes.md"] {
        assert!(
            items[0].keywords.iter().any(|known| known == keyword),
            "{keyword}"
        );
    }
    // A host read without Rex in its reading is still offered from memory.
    assert_eq!(
        remembered_rex_launch_items(rex.hosts.values(), &[entry(local(), None)]).len(),
        3
    );

    // Nothing is connected to build-01, so opening does not start a tab blindly.
    let lab = Lab::new(cx);
    lab.prompt_host(cx);
    lab.listed(cx, &build(), vec![work(), single()]);
    let asked = lab.hub(cx, |hub, cx| hub.request(request(&items[1]), cx));
    assert!(asked.is_none());
    assert!(lab.tab_list().is_empty());
    lab.api
        .last_dial()
        .fail(DialError::new("connect ECONNREFUSED 127.0.0.1:1"));
    cx.run_until_parked();
    assert!(lab.tab_list().is_empty());
    let toast = lab.toast().expect("a toast");
    assert_eq!(toast.kind, ToastKind::Error);
    assert_eq!(toast.message, "Could not connect to build-01.");
}
