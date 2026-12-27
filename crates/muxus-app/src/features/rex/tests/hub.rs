//! Cases of this port's own for what the hub does and no case of the client's unit tests
//! asks about: the looks at the hosts on screen (`useSidebarSessions` of the client), the
//! link a program asks to have opened as it goes through the window (`useTerminalSession`),
//! the terminal a kept tab asks its server for beside its own, and what is stored.

use gpui::TestAppContext;
use muxus_core::protocol::TerminalClientMessage;
use muxus_core::rex::{RexSplitSide, SessionServer};
use muxus_session::ApiError;
use muxus_store::prefs::state::RexOpenLinks;

use super::fixtures::{build, single};
use super::lab::{Lab, Said, host, made, offline, reading, refused, session};
use super::session_tabs::{kept, rex};
use crate::features::environments::model::EnvironmentHost;
use crate::features::rex::hosts::RexHosts;
use crate::features::rex::hub::ToastKind;
use crate::features::rex::open::{RexOpenContext, RexOpenResult};
use crate::features::rex::sessions::KeptAction;
use crate::features::rex::tabs::NOT_CONNECTED;
use crate::state::tabs::{TabPatch, TerminalTab};
use crate::state::workspace_layout::PaneDirection;

// looking at the hosts on screen

#[gpui::test]
fn looks_at_the_hosts_on_screen_now_and_every_few_seconds_while_the_window_shows(
    cx: &mut TestAppContext,
) {
    let lab = Lab::new(cx);
    let box_ = host("box");
    lab.listed(cx, &box_, vec![session("work")]);
    lab.connected_tab(cx, &box_, "conn-tab");
    lab.api.read("conn-tab", reading(vec![session("work")]));

    // A host two lists show is looked at once.
    lab.hub(cx, |hub, cx| {
        hub.watch(vec![box_.clone(), box_.clone()], cx)
    });
    assert_eq!(lab.reads(), 1);
    lab.advance(cx, 3_999);
    assert_eq!(lab.reads(), 1);
    lab.advance(cx, 1);
    assert_eq!(lab.reads(), 2);

    // Nothing is looked at behind a window nobody sees, and at once when it is back.
    lab.hub(cx, |hub, cx| hub.set_visible(false, cx));
    lab.advance(cx, 8_000);
    assert_eq!(lab.reads(), 2);
    lab.hub(cx, |hub, cx| hub.set_visible(true, cx));
    assert_eq!(lab.reads(), 3);

    // Nor for lists that show no host.
    lab.hub(cx, |hub, cx| hub.watch(Vec::new(), cx));
    lab.advance(cx, 12_000);
    assert_eq!(lab.reads(), 3);
}

// a link a program asks to have opened

fn far_tab() -> RexOpenContext {
    RexOpenContext {
        tab_id: "tab-2".into(),
        title: "work · build-01".into(),
        remote: true,
        conn_id: Some("conn-1".into()),
    }
}

fn near_tab() -> RexOpenContext {
    RexOpenContext {
        tab_id: "tab-1".into(),
        title: "work".into(),
        remote: false,
        conn_id: None,
    }
}

fn told(tab: &str, result: RexOpenResult, id: &str) -> Said {
    Said::Reply(tab.into(), Box::new(result.message(id)))
}

#[gpui::test]
fn opens_a_link_through_the_forward_of_its_port_and_tells_the_program(cx: &mut TestAppContext) {
    let lab = Lab::new(cx);
    lab.prefs(cx, |prefs| prefs.rex_open_links = RexOpenLinks::Open);
    lab.api.forwarded.borrow_mut().push_back(Ok(41_000));
    lab.hub(cx, |hub, cx| {
        hub.rex_open("ask-1", "http://localhost:3000/app", far_tab(), cx);
    });
    let forwards = lab.api.forwards.borrow().clone();
    assert_eq!(forwards.len(), 1);
    assert_eq!(
        (forwards[0].0.as_str(), forwards[0].1.port),
        ("conn-1", 3000)
    );
    let said = lab.window.said.borrow().clone();
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(
        matches!(&said[0], Said::OpenLink(link) if link.ends_with(":41000/app")),
        "{said:?}"
    );
    assert_eq!(said[1], told("tab-2", RexOpenResult::Ok, "ask-1"));
}

#[gpui::test]
fn tells_the_program_why_a_link_was_not_opened(cx: &mut TestAppContext) {
    let lab = Lab::new(cx);
    lab.prefs(cx, |prefs| prefs.rex_open_links = RexOpenLinks::Open);
    lab.api
        .forwarded
        .borrow_mut()
        .push_back(Err("no route".into()));
    lab.hub(cx, |hub, cx| {
        hub.rex_open("ask-1", "http://localhost:3000/app", far_tab(), cx);
    });
    assert_eq!(
        *lab.window.said.borrow(),
        [told(
            "tab-2",
            RexOpenResult::Refused(
                "Muxus could not forward port 3000 of the host: no route".into()
            ),
            "ask-1"
        )]
    );

    lab.window.said.borrow_mut().clear();
    lab.prefs(cx, |prefs| prefs.rex_open_links = RexOpenLinks::Never);
    lab.hub(cx, |hub, cx| {
        hub.rex_open("ask-2", "https://example.test/", near_tab(), cx);
    });
    let said = lab.window.said.borrow().clone();
    assert!(
        matches!(
            said.as_slice(),
            [Said::Reply(tab, message)] if tab == "tab-1"
                && matches!(**message, TerminalClientMessage::RexOpenResult { ok: false, .. })
        ),
        "{said:?}"
    );
}

#[gpui::test]
fn asks_about_a_link_and_opens_it_once_the_person_agrees(cx: &mut TestAppContext) {
    let lab = Lab::new(cx);
    let link = "https://example.test/device?code=ABCD";
    lab.hub(cx, |hub, cx| hub.rex_open("ask-1", link, near_tab(), cx));
    // The program does not wait for the person: it hears that the link is with them.
    let said = lab.window.said.borrow().clone();
    assert_eq!(said.len(), 2, "{said:?}");
    assert_eq!(said[0], told("tab-1", RexOpenResult::Ok, "ask-1"));
    assert!(
        matches!(&said[1], Said::AskLink(tab, question) if tab == "tab-1" && question.link == link),
        "{said:?}"
    );

    // Declined: nothing opens.
    lab.window.said.borrow_mut().clear();
    lab.hub(cx, |hub, cx| {
        hub.rex_open_answered("tab-1", false, true, cx)
    });
    assert!(lab.window.said.borrow().is_empty());

    // Agreed to, with the box ticked: the setting changes and the link opens.
    lab.hub(cx, |hub, cx| hub.rex_open("ask-2", link, near_tab(), cx));
    lab.window.said.borrow_mut().clear();
    lab.hub(cx, |hub, cx| hub.rex_open_answered("tab-1", true, true, cx));
    assert_eq!(
        *lab.window.said.borrow(),
        [Said::SetOpenLinks, Said::OpenLink(link.into())]
    );
}

// one more terminal from a tab

fn attached(lab: &Lab, cx: &mut TestAppContext, conn_id: Option<&str>) -> TerminalTab {
    let profile = rex(
        &build(),
        kept(Some("session:s"), Some("block:a"), Some("work")),
    );
    let id = lab.tabs(cx, |tabs| {
        let id = tabs.open(profile, "work");
        tabs.update(
            &id,
            TabPatch {
                conn_id: Some(conn_id.map(str::to_owned)),
                ..TabPatch::default()
            },
        );
        id
    });
    lab.tab_list()
        .into_iter()
        .find(|tab| tab.id == id)
        .expect("the tab")
}

#[gpui::test]
fn asks_the_server_of_a_tab_for_a_terminal_beside_the_one_it_shows(cx: &mut TestAppContext) {
    let lab = Lab::new(cx);
    let tab = attached(&lab, cx, Some("conn-7"));
    lab.api.answer_next(made("session:s", "block:b", None));
    let sibling = lab.hub(cx, |hub, cx| {
        hub.rex_sibling_profile(&tab, Some(PaneDirection::Left), cx)
    });
    assert_eq!(
        lab.actions(),
        [(
            "conn-7".to_owned(),
            KeptAction::split(
                SessionServer::Rex,
                "session:s",
                "block:a",
                RexSplitSide::Left
            )
        )]
    );
    assert_eq!(
        sibling.get(),
        Some(Some(rex(
            &build(),
            kept(Some("session:s"), Some("block:b"), Some("work"))
        )))
    );
    // Nothing of the list is read for it: the tab's own login carried the request.
    assert_eq!(lab.reads(), 0);

    // A refusal is shown, and leaves nothing to open.
    lab.api.answer_next(refused("no"));
    let none = lab.hub(cx, |hub, cx| hub.rex_sibling_profile(&tab, None, cx));
    assert_eq!(none.get(), Some(None));
    assert_eq!(
        lab.toast().map(|toast| (toast.kind, toast.message)),
        Some((ToastKind::Error, "no".to_owned()))
    );

    // So is a tab with no connection to ask over.
    let unconnected = attached(&lab, cx, None);
    let none = lab.hub(cx, |hub, cx| {
        hub.rex_sibling_profile(&unconnected, None, cx)
    });
    assert_eq!(none.get(), Some(None));
    assert_eq!(
        lab.toast().map(|toast| toast.message).as_deref(),
        Some(NOT_CONNECTED)
    );
    assert_eq!(lab.actions().len(), 2);
}

// what is kept for the next run

#[gpui::test]
fn keeps_what_it_reads_for_the_next_run_and_starts_from_what_was_kept(cx: &mut TestAppContext) {
    let lab = Lab::new(cx);
    assert!(lab.read(cx, |hub| hub.loaded()));
    assert_eq!(*lab.api.stored.borrow(), None);
    let box_ = host("box");
    lab.listed(cx, &box_, vec![single()]);
    let stored = lab.api.stored.borrow().clone().expect("the list, stored");
    assert_eq!(stored, lab.hosts(cx).stored());
    // How a host is connected is this run's: it is not stored.
    lab.tend(cx, &box_);
    assert_eq!(lab.api.stored.borrow().as_deref(), Some(stored.as_str()));

    // Another window wrote the list: this one takes it over.
    let mut other = RexHosts::default();
    other.rehydrate(Some(&stored));
    other.set_hidden(&box_.key, true);
    let written = other.stored();
    lab.hub(cx, |hub, cx| hub.stored_changed(Some(&written), cx));
    assert_eq!(
        lab.record(cx, &box_).and_then(|record| record.hidden),
        Some(true)
    );
}

// a WSL distribution

#[gpui::test]
fn reads_a_wsl_distribution_only_while_it_runs_and_starts_it_for_what_a_person_asks(
    cx: &mut TestAppContext,
) {
    let lab = Lab::new(cx);
    let ubuntu = EnvironmentHost::wsl("Ubuntu");
    let sessions = |lab: &Lab, cx: &mut TestAppContext| {
        lab.record(cx, &ubuntu).expect("a record").sessions.len()
    };
    lab.listed(cx, &ubuntu, vec![session("work")]);

    // Not known to run: nothing is read in it, and what it kept went with it.
    lab.refresh(cx, &ubuntu);
    cx.run_until_parked();
    assert_eq!(lab.reads(), 0);
    assert_eq!(sessions(&lab, cx), 0);

    // It runs, however its name was typed: it is read in the distribution.
    lab.hub(cx, |hub, cx| {
        hub.set_wsl_running(["ubuntu".to_string()], cx)
    });
    lab.api.read("wsl:Ubuntu", reading(vec![session("work")]));
    lab.refresh(cx, &ubuntu);
    cx.run_until_parked();
    assert_eq!(*lab.api.reads.borrow(), [("wsl:Ubuntu".to_string(), false)]);
    assert_eq!(sessions(&lab, cx), 1);

    // It stopped since it was listed: its sessions are gone, and the window is asked which
    // distributions run now.
    lab.api.read(
        "wsl:Ubuntu",
        Err(ApiError::new(409, "The distribution is not running.")),
    );
    lab.window.said.borrow_mut().clear();
    lab.refresh(cx, &ubuntu);
    cx.run_until_parked();
    assert_eq!(sessions(&lab, cx), 0);
    assert_eq!(lab.link(cx, &ubuntu), Some(offline()));
    assert_eq!(*lab.window.said.borrow(), [Said::ReadWsl]);

    // What a person asks of a stopped one goes to it all the same, which starts it.
    lab.hub(cx, |hub, cx| hub.set_wsl_running(Vec::new(), cx));
    lab.window.said.borrow_mut().clear();
    lab.hub(cx, |hub, cx| hub.start_rex_server(&ubuntu, cx));
    cx.run_until_parked();
    assert_eq!(
        lab.actions().last().map(|(source, _)| source.clone()),
        Some("wsl:Ubuntu".to_string())
    );
    assert!(lab.window.said.borrow().contains(&Said::ReadWsl));
}
