//! `tests/unit/client/rex-host-actions.test.ts`: reading a listed host, connecting to it
//! because the person asked, disconnecting, opening what is listed, and adding a host by
//! naming it.

use gpui::TestAppContext;
use muxus_core::environments::KeptTerminal;
use muxus_core::protocol::{SessionProfile, SshProfile};
use muxus_core::rex::{RexEnvironment, RexReadingResponse, RexSession, SessionServer};
use muxus_session::ApiError;
use serde_json::json;

use super::fixtures::local;
use super::lab::{
    FakeDial, Lab, failed, host, host_key, live, login, offline, password, reading, secret,
    session, session_of, terminal, terminal_with, unreachable,
};
use crate::features::environments::model::EnvironmentHost;
use crate::features::forwarding::start::DialAnswer;
use crate::features::rex::hosts::{RexLink, RexLinkState};
use crate::features::rex::hub::{DialError, Outcome, ToastKind};
use crate::features::rex::sessions::{KeptReading, RexHostAdded, typed_rex_host};
use crate::features::rex::tabs::rex_profile;

fn work() -> Vec<RexSession> {
    vec![session("work")]
}

/// What a host's Rex says, with the trouble it has.
fn rex_said(environment: Option<RexEnvironment>, problem: Option<&str>) -> KeptReading {
    KeptReading {
        rex: RexReadingResponse {
            environment,
            problem: problem.map(str::to_owned),
        },
        ..KeptReading::default()
    }
}

fn not_running() -> RexEnvironment {
    RexEnvironment {
        version: None,
        running: false,
        sessions: Vec::new(),
    }
}

fn told(lab: &Lab) -> Option<(ToastKind, String)> {
    lab.toast().map(|toast| (toast.kind, toast.message))
}

fn could_not_connect(host: &EnvironmentHost) -> Option<(ToastKind, String)> {
    Some((
        ToastKind::Error,
        format!("Could not connect to {}.", host.label),
    ))
}

fn asks(lab: &Lab, cx: &mut TestAppContext, host: &EnvironmentHost) -> Option<bool> {
    lab.record(cx, host).and_then(|record| record.asks)
}

fn profiles(lab: &Lab) -> Vec<Option<SessionProfile>> {
    lab.tab_list().into_iter().map(|tab| tab.profile).collect()
}

fn attached(host: &EnvironmentHost, session: &str, block: &str, name: &str) -> SessionProfile {
    rex_profile(
        host,
        KeptTerminal {
            session: Some(session.into()),
            block: Some(block.into()),
            name: Some(name.into()),
            ..KeptTerminal::default()
        },
        SessionServer::Rex,
    )
}

// reading a listed host

#[gpui::test]
fn lets_one_failed_reading_pass_and_says_after_two_that_the_list_is_not_current(
    cx: &mut TestAppContext,
) {
    let lab = Lab::staying_connected(cx);
    let box_ = host("box");
    lab.listed(cx, &box_, work());
    lab.connected_tab(cx, &box_, "conn-tab");
    lab.api.read("conn-tab", reading(work()));
    lab.refresh(cx, &box_);
    assert_eq!(lab.link(cx, &box_), Some(live()));

    lab.api
        .read("conn-tab", failed("Channel open failure: connect failed"));
    lab.refresh(cx, &box_);
    assert_eq!(lab.link(cx, &box_), Some(live()));
    lab.refresh(cx, &box_);
    assert_eq!(
        lab.link(cx, &box_),
        Some(RexLink {
            problem: Some(
                "The sessions could not be read just now: Channel open failure: connect failed"
                    .into()
            ),
            ..live()
        })
    );
    // The sessions stay listed as they were.
    assert_eq!(lab.labels(cx, &box_).len(), 1);

    lab.api.read("conn-tab", reading(work()));
    lab.refresh(cx, &box_);
    assert_eq!(lab.link(cx, &box_), Some(live()));
}

#[gpui::test]
fn lets_go_of_a_kept_connection_the_server_no_longer_knows(cx: &mut TestAppContext) {
    let lab = Lab::staying_connected(cx);
    let box_ = host("box");
    lab.listed(cx, &box_, work());
    let kept = lab.keep(cx, &box_);
    lab.api.dial(0).reach();
    cx.run_until_parked();
    assert!(kept.get().is_some());
    lab.api.read(
        &lab.api.dial(0).conn_id,
        Err(ApiError::new(404, "Not Found")),
    );
    lab.refresh(cx, &box_);
    assert!(lab.api.dial(0).closed());
    assert!(!lab.kept(cx, &box_));
    // The sessions stay listed from memory.
    assert!(lab.record(cx, &box_).is_some());
}

#[gpui::test]
fn shows_what_the_rex_server_reports_and_takes_a_host_off_the_list_when_rex_is_gone_from_it(
    cx: &mut TestAppContext,
) {
    let lab = Lab::staying_connected(cx);
    let box_ = host("box");
    lab.listed(cx, &box_, work());
    let kept = lab.keep(cx, &box_);
    lab.api.dial(0).reach();
    cx.run_until_parked();
    assert!(kept.get().is_some());
    lab.api.read(
        &lab.api.dial(0).conn_id,
        Ok(rex_said(Some(not_running()), Some("cannot reach it"))),
    );
    lab.refresh(cx, &box_);
    assert_eq!(
        lab.link(cx, &box_),
        Some(RexLink {
            problem: Some("cannot reach it".into()),
            ..live()
        })
    );

    lab.api
        .read(&lab.api.dial(0).conn_id, Ok(KeptReading::default()));
    lab.refresh(cx, &box_);
    assert_eq!(lab.record(cx, &box_), None);
    assert!(lab.hosts(cx).order.is_empty());
    // Nothing left to keep a connection for.
    assert!(lab.api.dial(0).closed());
}

#[gpui::test]
fn marks_a_host_as_not_connected_when_there_is_nothing_to_read_it_over(cx: &mut TestAppContext) {
    let lab = Lab::staying_connected(cx);
    let box_ = host("box");
    lab.listed(cx, &box_, work());
    lab.arrange(cx, |hosts| {
        hosts.set_link(&box_.key, live());
    });
    lab.refresh(cx, &box_);
    assert_eq!(lab.link(cx, &box_), Some(offline()));
    assert_eq!(lab.reads(), 0);
}

// connecting because the person asked

/// A hub that keeps the lists current, in a window that can ask.
fn asking(cx: &mut TestAppContext) -> Lab {
    let lab = Lab::staying_connected(cx);
    lab.prompt_host(cx);
    lab
}

#[gpui::test]
fn asks_in_the_window_reads_the_host_and_remembers_that_its_login_asks(cx: &mut TestAppContext) {
    let lab = asking(cx);
    let locked = host("locked");
    lab.listed(cx, &locked, vec![session("old")]);

    let connected = lab.connect(cx, &locked);
    assert_eq!(
        lab.link(cx, &locked),
        Some(RexLink::new(RexLinkState::Connecting))
    );
    assert_eq!(lab.api.dialed(), 1);
    assert!(!lab.api.dial(0).quiet);
    // Asking again while it is under way is the same login.
    let again = lab.connect(cx, &locked);
    assert_eq!(lab.api.dialed(), 1);
    // Tending leaves it alone.
    lab.tend(cx, &locked);
    assert_eq!(lab.api.dialed(), 1);

    let answer = lab.api.dial(0).ask(password());
    cx.run_until_parked();
    assert_eq!(lab.window.prompts.borrow().len(), 1);
    assert_eq!(lab.window.prompts.borrow()[0].prompt, password());
    lab.answer_prompt(cx, secret("secret"));
    assert_eq!(answer.try_recv().ok(), Some(secret("secret")));
    lab.api.read(&lab.api.dial(0).conn_id, reading(work()));
    lab.api.dial(0).reach();
    cx.run_until_parked();

    assert_eq!(connected.get(), Some(true));
    assert_eq!(again.get(), Some(true));
    assert_eq!(lab.link(cx, &locked), Some(live()));
    assert_eq!(asks(&lab, cx, &locked), Some(true));
    assert_eq!(lab.labels(cx, &locked), ["work"]);
    assert!(lab.kept(cx, &locked));
    assert_eq!(lab.toast(), None);
}

#[gpui::test]
fn does_not_take_a_host_for_one_that_asks_because_its_key_was_new(cx: &mut TestAppContext) {
    let lab = asking(cx);
    let box_ = host("box");
    lab.listed(cx, &box_, work());
    lab.arrange(cx, |hosts| {
        hosts.set_asks(&box_.key, true);
    });
    let connected = lab.connect(cx, &box_);
    let accepted = lab.api.dial(0).ask(host_key());
    cx.run_until_parked();
    lab.answer_prompt(cx, DialAnswer::HostKey(true));
    assert_eq!(accepted.try_recv().ok(), Some(DialAnswer::HostKey(true)));
    lab.api.read(&lab.api.dial(0).conn_id, reading(work()));
    lab.api.dial(0).reach();
    cx.run_until_parked();
    assert_eq!(connected.get(), Some(true));
    // The key is known now and nothing else was asked: the background may connect from here
    // on.
    assert_eq!(asks(&lab, cx, &box_), None);
}

#[gpui::test]
fn says_when_the_host_cannot_be_reached(cx: &mut TestAppContext) {
    let lab = asking(cx);
    let far = host("far");
    lab.listed(cx, &far, work());
    let connected = lab.connect(cx, &far);
    lab.api
        .dial(0)
        .fail(DialError::new("connect ECONNREFUSED 127.0.0.1:1"));
    cx.run_until_parked();
    assert_eq!(connected.get(), Some(false));
    assert_eq!(
        lab.link(cx, &far),
        Some(unreachable("connect ECONNREFUSED 127.0.0.1:1"))
    );
    let toast = lab.toast().expect("a toast");
    assert_eq!(toast.kind, ToastKind::Error);
    assert_eq!(
        toast.message,
        format!("Could not connect to {}.", far.label)
    );
    assert_eq!(
        toast.details.as_deref(),
        Some("connect ECONNREFUSED 127.0.0.1:1")
    );
    // Asking again tries again.
    lab.connect(cx, &far);
    assert_eq!(lab.api.dialed(), 2);
    lab.api.dial(1).fail(DialError::new("still refused"));
    cx.run_until_parked();
}

#[gpui::test]
fn says_when_the_sign_in_is_turned_down(cx: &mut TestAppContext) {
    let lab = asking(cx);
    let locked = host("locked");
    lab.listed(cx, &locked, work());
    let connected = lab.connect(cx, &locked);
    let answer = lab.api.dial(0).ask(password());
    cx.run_until_parked();
    lab.answer_prompt(cx, secret("wrong"));
    assert_eq!(answer.try_recv().ok(), Some(secret("wrong")));
    lab.api.dial(0).fail(DialError::new(
        "All configured authentication methods failed",
    ));
    cx.run_until_parked();
    assert_eq!(connected.get(), Some(false));
    assert_eq!(
        lab.link(cx, &locked),
        Some(RexLink {
            problem: Some("All configured authentication methods failed".into()),
            ..login()
        })
    );
    assert_eq!(asks(&lab, cx, &locked), Some(true));
    assert_eq!(lab.toast().map(|toast| toast.kind), Some(ToastKind::Error));
}

#[gpui::test]
fn takes_closing_the_sign_in_as_the_persons_own_choice(cx: &mut TestAppContext) {
    let lab = asking(cx);
    let locked = host("locked");
    lab.listed(cx, &locked, work());
    let connected = lab.connect(cx, &locked);
    let answer = lab.api.dial(0).ask(password());
    cx.run_until_parked();
    lab.answer_prompt(cx, DialAnswer::Auth(None));
    assert_eq!(answer.try_recv().ok(), Some(DialAnswer::Auth(None)));
    lab.api
        .dial(0)
        .fail(DialError::new("authentication cancelled"));
    cx.run_until_parked();
    assert_eq!(connected.get(), Some(false));
    assert_eq!(lab.link(cx, &locked), Some(login()));
    assert_eq!(asks(&lab, cx, &locked), Some(true));
    assert_eq!(lab.toast(), None);
}

#[gpui::test]
fn gives_up_on_a_login_when_asked_to_taking_back_its_question(cx: &mut TestAppContext) {
    let lab = asking(cx);
    let locked = host("locked");
    lab.listed(cx, &locked, work());
    let connected = lab.connect(cx, &locked);
    let answer = lab.api.dial(0).ask(password());
    cx.run_until_parked();
    assert_eq!(lab.window.prompts.borrow().len(), 1);
    lab.hub(cx, |hub, _| hub.cancel_rex_connect(&locked.key));
    assert_eq!(answer.try_recv().ok(), Some(DialAnswer::Auth(None)));
    assert_eq!(lab.window.prompts.borrow().len(), 0);
    assert_eq!(connected.get(), Some(false));
    assert_eq!(lab.link(cx, &locked), Some(login()));
    assert_eq!(lab.toast(), None);
}

#[gpui::test]
fn takes_the_place_of_a_background_login_under_way(cx: &mut TestAppContext) {
    let lab = asking(cx);
    let box_ = host("box");
    lab.listed(cx, &box_, work());
    let tended = lab.tend(cx, &box_);
    let connected = lab.connect(cx, &box_);
    let quiet: Vec<bool> = lab
        .api
        .dials
        .borrow()
        .iter()
        .map(|dial| dial.quiet)
        .collect();
    assert_eq!(quiet, [true, false]);
    assert!(tended.get().is_some());
    // The background's cancelled try says nothing about the host.
    assert_eq!(
        lab.link(cx, &box_),
        Some(RexLink::new(RexLinkState::Connecting))
    );
    lab.api.read(&lab.api.dial(1).conn_id, reading(work()));
    lab.api.dial(1).reach();
    cx.run_until_parked();
    assert_eq!(connected.get(), Some(true));
    assert_eq!(lab.link(cx, &box_), Some(live()));
}

#[gpui::test]
fn needs_nothing_for_a_host_that_can_be_read_already_and_cannot_connect_where_it_has_no_way(
    cx: &mut TestAppContext,
) {
    let lab = Lab::staying_connected(cx);
    let box_ = host("box");
    lab.connected_tab(cx, &box_, "conn-tab");
    assert_eq!(lab.connect(cx, &box_).get(), Some(true));
    assert_eq!(lab.connect(cx, &local()).get(), Some(true));
    let kerberos = EnvironmentHost {
        system_open_ssh: Some(true),
        ..host("kerberos")
    };
    assert_eq!(lab.connect(cx, &kerberos).get(), Some(false));
    assert_eq!(lab.api.dialed(), 0);
}

#[gpui::test]
fn says_so_when_the_window_cannot_ask_yet(cx: &mut TestAppContext) {
    let lab = Lab::staying_connected(cx);
    let box_ = host("box");
    lab.listed(cx, &box_, work());
    assert_eq!(lab.connect(cx, &box_).get(), Some(false));
    assert_eq!(lab.api.dialed(), 0);
    assert_eq!(told(&lab), could_not_connect(&box_));
}

// disconnecting

/// The background connected to the host and read it.
fn connected(
    lab: &Lab,
    cx: &mut TestAppContext,
    target: &EnvironmentHost,
) -> std::rc::Rc<FakeDial> {
    let tended = lab.tend(cx, target);
    let dial = lab.api.last_dial();
    lab.api.read(&dial.conn_id, reading(work()));
    dial.reach();
    cx.run_until_parked();
    assert!(tended.get().is_some());
    dial
}

#[gpui::test]
fn closes_the_kept_connection_and_leaves_it_closed_until_the_host_is_asked_for(
    cx: &mut TestAppContext,
) {
    let lab = asking(cx);
    let box_ = host("box");
    lab.listed(cx, &box_, work());
    let dial = connected(&lab, cx, &box_);

    lab.hub(cx, |hub, cx| hub.disconnect_rex_host(&box_, cx));
    assert!(dial.closed());
    assert!(!lab.kept(cx, &box_));
    assert_eq!(lab.link(cx, &box_), Some(offline()));
    // The sessions run on and stay listed.
    assert_eq!(lab.labels(cx, &box_).len(), 1);
    for _ in 0..3 {
        lab.advance(cx, 10 * 60_000);
        lab.hub(cx, |hub, _| hub.retry_unreachable_rex_hosts());
        lab.tend(cx, &box_);
    }
    assert_eq!(lab.api.dialed(), 1);

    let again = lab.connect(cx, &box_);
    assert_eq!(lab.api.dialed(), 2);
    lab.api.read(&lab.api.dial(1).conn_id, reading(work()));
    lab.api.dial(1).reach();
    cx.run_until_parked();
    assert_eq!(again.get(), Some(true));
    // Asking for the host took the disconnect back: the background keeps it up again.
    lab.api.dial(1).lose();
    cx.run_until_parked();
    lab.advance(cx, 3_000);
    lab.tend(cx, &box_);
    assert_eq!(lab.api.dialed(), 3);
    lab.api.dial(2).fail(DialError::new("timed out"));
    cx.run_until_parked();
}

#[gpui::test]
fn stops_a_login_under_way(cx: &mut TestAppContext) {
    let lab = asking(cx);
    let box_ = host("box");
    lab.listed(cx, &box_, work());
    let connecting = lab.connect(cx, &box_);
    lab.hub(cx, |hub, cx| hub.disconnect_rex_host(&box_, cx));
    assert_eq!(connecting.get(), Some(false));
    assert_eq!(lab.link(cx, &box_), Some(offline()));
    assert_eq!(lab.toast(), None);
}

#[gpui::test]
fn leaves_a_host_current_while_a_tab_is_connected_to_it_without_holding_on_to_the_tabs_login(
    cx: &mut TestAppContext,
) {
    let lab = Lab::staying_connected(cx);
    let box_ = host("box");
    lab.listed(cx, &box_, work());
    connected(&lab, cx, &box_);
    lab.connected_tab(cx, &box_, "conn-tab");
    lab.api.read("conn-tab", reading(work()));
    lab.hub(cx, |hub, cx| hub.disconnect_rex_host(&box_, cx));
    assert_eq!(lab.link(cx, &box_), Some(live()));
    lab.tend(cx, &box_);
    assert_eq!(lab.link(cx, &box_), Some(live()));
    assert_eq!(lab.api.dialed(), 1);
    assert!(!lab.kept(cx, &box_));
}

#[gpui::test]
fn closes_every_connection_kept_for_the_list_when_the_setting_is_turned_off(
    cx: &mut TestAppContext,
) {
    let lab = Lab::staying_connected(cx);
    let one = host("one");
    let two = host("two");
    let elsewhere = host("elsewhere");
    lab.listed(cx, &one, work());
    lab.listed(cx, &two, work());
    let first = connected(&lab, cx, &one);
    let second = connected(&lab, cx, &two);
    // A connection kept for something else than the list is not the list's to close.
    let other = lab.keep(cx, &elsewhere);
    lab.api.dial(2).reach();
    cx.run_until_parked();
    assert!(other.get().is_some());

    lab.prefs(cx, |prefs| prefs.rex_stay_connected = false);
    assert_eq!(
        [first.closed(), second.closed(), lab.api.dial(2).closed()],
        [true, true, false]
    );
    assert_eq!(lab.link(cx, &one), Some(offline()));
    assert_eq!(lab.link(cx, &two), Some(offline()));
    lab.tend(cx, &one);
    assert_eq!(lab.api.dialed(), 3);
}

// opening a session from the list

/// A session of two terminals, the first running an editor.
fn pair(label: &str) -> RexSession {
    session_of(
        "work",
        label,
        vec![
            terminal_with("a", json!({ "process": "vim" })),
            terminal("b"),
        ],
    )
}

fn open(
    lab: &Lab,
    cx: &mut TestAppContext,
    host: &EnvironmentHost,
    session: &RexSession,
    terminal: Option<usize>,
) -> Outcome<()> {
    let terminal = terminal.map(|index| session.windows[0].terminals[index].clone());
    lab.hub(cx, |hub, cx| {
        hub.open_listed_rex_session(host, session, terminal.as_ref(), cx)
    })
}

#[gpui::test]
fn reads_a_host_nothing_is_connected_to_first_and_opens_the_session_as_it_is_now(
    cx: &mut TestAppContext,
) {
    let lab = asking(cx);
    let box_ = host("box");
    let remembered = pair("work");
    lab.listed(cx, &box_, vec![remembered.clone()]);
    let opening = open(&lab, cx, &box_, &remembered, None);
    assert!(lab.tab_list().is_empty());
    // Renamed and down to one terminal since it was last read.
    lab.api.read(
        &lab.api.dial(0).conn_id,
        reading(vec![session_of(
            "work",
            "release",
            vec![terminal_with("a", json!({ "process": "vim" }))],
        )]),
    );
    lab.api.dial(0).reach();
    cx.run_until_parked();
    assert!(opening.get().is_some());
    assert_eq!(lab.titles(), [format!("release · {}", box_.label)]);
    assert_eq!(
        profiles(&lab),
        [Some(attached(&box_, "session:work", "block:a", "release"))]
    );
}

#[gpui::test]
fn says_that_a_session_has_ended_instead_of_starting_one_under_its_name(cx: &mut TestAppContext) {
    let lab = asking(cx);
    let box_ = host("box");
    let remembered = session("ghost");
    lab.listed(cx, &box_, vec![remembered.clone()]);
    let opening = open(&lab, cx, &box_, &remembered, None);
    lab.api.read(&lab.api.dial(0).conn_id, reading(work()));
    lab.api.dial(0).reach();
    cx.run_until_parked();
    assert!(opening.get().is_some());
    assert!(lab.tab_list().is_empty());
    assert_eq!(
        told(&lab),
        Some((
            ToastKind::Info,
            format!("ghost no longer runs on {}.", box_.label)
        ))
    );
    // The list is current now.
    assert_eq!(lab.labels(cx, &box_), ["work"]);
}

#[gpui::test]
fn says_that_a_terminal_was_closed_in_the_meantime(cx: &mut TestAppContext) {
    let lab = asking(cx);
    let box_ = host("box");
    let remembered = pair("work");
    lab.listed(cx, &box_, vec![remembered.clone()]);
    let opening = open(&lab, cx, &box_, &remembered, Some(1));
    lab.api.read(
        &lab.api.dial(0).conn_id,
        reading(vec![session_of("work", "work", vec![terminal("a")])]),
    );
    lab.api.dial(0).reach();
    cx.run_until_parked();
    assert!(opening.get().is_some());
    assert!(lab.tab_list().is_empty());
    assert_eq!(
        told(&lab),
        Some((
            ToastKind::Info,
            "That terminal of work has been closed.".into()
        ))
    );
}

#[gpui::test]
fn opens_one_terminal_of_a_session_that_is_still_there(cx: &mut TestAppContext) {
    let lab = asking(cx);
    let box_ = host("box");
    let remembered = pair("work");
    lab.listed(cx, &box_, vec![remembered.clone()]);
    let opening = open(&lab, cx, &box_, &remembered, Some(1));
    lab.api
        .read(&lab.api.dial(0).conn_id, reading(vec![pair("work")]));
    lab.api.dial(0).reach();
    cx.run_until_parked();
    assert!(opening.get().is_some());
    assert_eq!(
        profiles(&lab),
        [Some(attached(&box_, "session:work", "block:b", "work"))]
    );
}

#[gpui::test]
fn opens_nothing_when_the_host_cannot_be_reached(cx: &mut TestAppContext) {
    let lab = asking(cx);
    let far = host("far");
    let remembered = pair("work");
    lab.listed(cx, &far, vec![remembered.clone()]);
    let opening = open(&lab, cx, &far, &remembered, None);
    lab.api.dial(0).fail(DialError::new("no route to host"));
    cx.run_until_parked();
    assert!(opening.get().is_some());
    assert!(lab.tab_list().is_empty());
    assert_eq!(told(&lab), could_not_connect(&far));
}

#[gpui::test]
fn opens_at_once_from_a_list_that_is_current(cx: &mut TestAppContext) {
    let lab = asking(cx);
    let box_ = host("box");
    let current = pair("work");
    lab.listed(cx, &box_, vec![current.clone()]);
    let tended = lab.tend(cx, &box_);
    lab.api
        .read(&lab.api.dial(0).conn_id, reading(vec![current.clone()]));
    lab.api.dial(0).reach();
    cx.run_until_parked();
    assert!(tended.get().is_some());
    lab.api.reads.borrow_mut().clear();

    assert!(open(&lab, cx, &box_, &current, None).get().is_some());
    assert_eq!(lab.tab_list().len(), 2);
    assert_eq!(lab.reads(), 0);
    assert_eq!(lab.api.dialed(), 1);
}

#[gpui::test]
fn shows_the_tabs_a_session_already_has_without_connecting(cx: &mut TestAppContext) {
    let lab = asking(cx);
    let box_ = host("box");
    let remembered = session("work");
    lab.listed(cx, &box_, vec![remembered.clone()]);
    let shown = attached(&box_, "session:work", "block:work-a", "work");
    let id = lab.tabs(cx, |tabs| tabs.open(shown, "work"));
    lab.tabs(cx, |tabs| tabs.open(crate::model::local_profile(), "shell"));
    assert!(open(&lab, cx, &box_, &remembered, None).get().is_some());
    assert_eq!(lab.api.dialed(), 0);
    assert_eq!(lab.tab_list().len(), 2);
    assert_eq!(
        lab.window.tabs.borrow().active_id.as_deref(),
        Some(id.as_str())
    );
}

#[gpui::test]
fn opens_a_session_on_this_computer_after_one_more_look(cx: &mut TestAppContext) {
    let lab = asking(cx);
    let remembered = session("notes");
    lab.listed(cx, &local(), vec![remembered.clone()]);
    lab.api.read("local", reading(vec![remembered.clone()]));
    assert!(open(&lab, cx, &local(), &remembered, None).get().is_some());
    assert_eq!(
        profiles(&lab),
        [Some(attached(
            &local(),
            "session:notes",
            "block:notes-a",
            "notes"
        ))]
    );
}

// adding a host by naming it

fn add(lab: &Lab, cx: &mut TestAppContext, host: &EnvironmentHost) -> Outcome<RexHostAdded> {
    lab.hub(cx, |hub, cx| hub.add_rex_host(host, cx))
}

fn not_added(problem: &str) -> Option<RexHostAdded> {
    Some(RexHostAdded::NotAdded {
        problem: Some(problem.into()),
    })
}

#[gpui::test]
fn lists_this_computer_when_it_has_rex(cx: &mut TestAppContext) {
    let lab = Lab::staying_connected(cx);
    lab.api.read("local", reading(vec![session("notes")]));
    assert_eq!(add(&lab, cx, &local()).get(), Some(RexHostAdded::Added));
    assert_eq!(lab.hosts(cx).order, ["local"]);
    let record = lab.record(cx, &local()).expect("this computer, listed");
    assert_eq!(record.label, "This computer");
    assert!(record.running);
    assert_eq!(record.profile, None);
    assert_eq!(lab.api.dialed(), 0);
}

#[gpui::test]
fn lists_a_server_that_is_installed_but_not_running_so_it_can_be_started_from_the_list(
    cx: &mut TestAppContext,
) {
    let lab = Lab::staying_connected(cx);
    lab.api
        .read("local", Ok(rex_said(Some(not_running()), None)));
    assert_eq!(add(&lab, cx, &local()).get(), Some(RexHostAdded::Added));
    let record = lab.record(cx, &local()).expect("this computer, listed");
    assert!(!record.running);
    assert!(record.sessions.is_empty());
}

#[gpui::test]
fn says_that_this_computer_has_neither_rex_nor_tmux_and_lists_nothing(cx: &mut TestAppContext) {
    let lab = Lab::staying_connected(cx);
    assert_eq!(
        add(&lab, cx, &local()).get(),
        not_added("Neither Rex nor tmux is installed on this computer.")
    );
    assert!(lab.hosts(cx).order.is_empty());
}

#[gpui::test]
fn connects_to_a_host_asking_what_its_login_needs_and_lists_what_it_reads(cx: &mut TestAppContext) {
    let lab = asking(cx);
    let typed = typed_rex_host(" alice@build-7:2222 ").expect("a host");
    let adding = add(&lab, cx, &typed);
    assert_eq!(
        lab.api.dial(0).profile,
        SshProfile::new("alice@build-7:2222")
    );
    let answer = lab.api.dial(0).ask(password());
    cx.run_until_parked();
    lab.answer_prompt(cx, secret("secret"));
    assert_eq!(answer.try_recv().ok(), Some(secret("secret")));
    lab.api.read(&lab.api.dial(0).conn_id, reading(work()));
    lab.api.dial(0).reach();
    cx.run_until_parked();
    assert_eq!(adding.get(), Some(RexHostAdded::Added));
    let record = lab.record(cx, &typed).expect("the host, listed");
    assert_eq!(record.label, "alice@build-7:2222");
    assert_eq!(record.asks, Some(true));
    assert_eq!(lab.link(cx, &typed), Some(live()));
    assert!(lab.kept(cx, &typed));
}

#[gpui::test]
fn says_that_a_host_has_neither_rex_nor_tmux_and_keeps_no_connection_to_it(
    cx: &mut TestAppContext,
) {
    let lab = asking(cx);
    let plain = host("plain");
    let adding = add(&lab, cx, &plain);
    lab.api.dial(0).reach();
    cx.run_until_parked();
    assert_eq!(
        adding.get(),
        not_added(&format!(
            "Neither Rex nor tmux is installed on {}.",
            plain.label
        ))
    );
    assert_eq!(lab.record(cx, &plain), None);
    assert!(lab.api.dial(0).closed());
}

#[gpui::test]
fn passes_on_why_a_rex_server_that_is_there_could_not_be_read(cx: &mut TestAppContext) {
    let lab = asking(cx);
    let strict = host("strict");
    let adding = add(&lab, cx, &strict);
    let why = "The SSH server did not open a connection to the Rex socket.";
    lab.api
        .read(&lab.api.dial(0).conn_id, Ok(rex_said(None, Some(why))));
    lab.api.dial(0).reach();
    cx.run_until_parked();
    assert_eq!(adding.get(), not_added(why));
    assert_eq!(lab.record(cx, &strict), None);
    assert!(lab.api.dial(0).closed());
}

#[gpui::test]
fn leaves_it_at_the_message_about_the_connection_when_the_host_cannot_be_reached(
    cx: &mut TestAppContext,
) {
    let lab = asking(cx);
    let far = host("far");
    let adding = add(&lab, cx, &far);
    lab.api.dial(0).fail(DialError::new("no route to host"));
    cx.run_until_parked();
    assert_eq!(adding.get(), Some(RexHostAdded::NotAdded { problem: None }));
    assert_eq!(told(&lab), could_not_connect(&far));
    assert_eq!(lab.record(cx, &far), None);
}

#[gpui::test]
fn reads_a_host_a_tab_is_connected_to_without_another_login(cx: &mut TestAppContext) {
    let lab = Lab::staying_connected(cx);
    let box_ = host("box");
    lab.connected_tab(cx, &box_, "conn-tab");
    lab.api.read("conn-tab", reading(work()));
    assert_eq!(add(&lab, cx, &box_).get(), Some(RexHostAdded::Added));
    assert_eq!(lab.api.dialed(), 0);
    assert_eq!(lab.labels(cx, &box_).len(), 1);
}

#[gpui::test]
fn brings_back_a_host_that_was_taken_out_of_the_sidebar_unfolded(cx: &mut TestAppContext) {
    let lab = Lab::staying_connected(cx);
    lab.api.read("local", reading(vec![session("notes")]));
    lab.listed(cx, &local(), vec![session("notes")]);
    lab.arrange(cx, |hosts| {
        hosts.set_hidden("local", true);
        hosts.set_collapsed("local", true);
    });
    assert_eq!(add(&lab, cx, &local()).get(), Some(RexHostAdded::Added));
    assert_eq!(
        lab.record(cx, &local()).and_then(|record| record.hidden),
        None
    );
    assert!(lab.hosts(cx).collapsed.is_empty());
}

#[test]
fn takes_a_typed_destination_for_a_host_keyed_like_a_tab_opened_by_typing_it() {
    assert_eq!(
        typed_rex_host("alice@build-01"),
        Some(EnvironmentHost {
            key: "target:alice@build-01".into(),
            label: "alice@build-01".into(),
            profile: Some(SshProfile::new("alice@build-01")),
            ..EnvironmentHost::default()
        })
    );
    assert_eq!(
        typed_rex_host("  build-01:2222 ")
            .map(|host| host.key)
            .as_deref(),
        Some("target:build-01:2222")
    );
    assert_eq!(typed_rex_host(""), None);
    assert_eq!(typed_rex_host("   "), None);
    assert_eq!(typed_rex_host("ssh build-01"), None);
}
