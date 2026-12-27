//! `tests/unit/client/rex-connections.test.ts`: the connections Muxus keeps of its own to
//! the hosts whose sessions the lists show.

use gpui::TestAppContext;
use muxus_core::rex::{RexSession, SessionServer};
use muxus_core::tmux::{TmuxEnvironment, TmuxReadingResponse};

use super::fixtures::local;
use super::lab::{
    Lab, Said, host, host_key, live, login, offline, password, reading, refused, secret, session,
    unreachable,
};
use crate::features::environments::model::EnvironmentHost;
use crate::features::forwarding::start::DialAnswer;
use crate::features::rex::hosts::{Found, KeptFound, RexLinkReason, RexLinkState};
use crate::features::rex::hub::{Abort, DialError, DialHandlers};
use crate::features::rex::sessions::{KeptAction, KeptConnection, KeptReading};
use crate::state::tabs::{TabPatch, TabStatus};

fn reached() -> Option<KeptConnection> {
    Some(KeptConnection::reached())
}

fn not_reached(problem: &str, unanswered: bool) -> Option<KeptConnection> {
    Some(KeptConnection {
        reached: false,
        problem: Some(problem.into()),
        unanswered,
        cancelled: false,
    })
}

/// A host that connects with the computer's own ssh program.
fn kerberos() -> EnvironmentHost {
    EnvironmentHost {
        system_open_ssh: Some(true),
        ..host("kerberos")
    }
}

fn quiets(lab: &Lab) -> Vec<bool> {
    lab.api
        .dials
        .borrow()
        .iter()
        .map(|dial| dial.quiet)
        .collect()
}

fn closed(lab: &Lab) -> Vec<bool> {
    lab.api
        .dials
        .borrow()
        .iter()
        .map(|dial| dial.closed())
        .collect()
}

fn state(lab: &Lab, cx: &mut TestAppContext, host: &EnvironmentHost) -> Option<RexLinkState> {
    lab.link(cx, host).map(|link| link.state)
}

fn work() -> Vec<RexSession> {
    vec![session("work")]
}

// a connection kept for a host

#[gpui::test]
fn is_made_once_a_second_quiet_request_waits_for_the_first(cx: &mut TestAppContext) {
    let lab = Lab::staying_connected(cx);
    let box_ = host("box");
    let first = lab.keep(cx, &box_);
    let second = lab.keep(cx, &box_);
    assert_eq!(lab.api.dialed(), 1);
    assert!(lab.api.dial(0).quiet);
    lab.api.dial(0).reach();
    cx.run_until_parked();
    assert_eq!(first.get(), reached());
    assert_eq!(second.get(), reached());
    assert!(lab.kept(cx, &box_));
    assert!(lab.read(cx, |hub| hub.host_connected(&box_)));
    // Kept already: nothing is dialed for another request.
    assert_eq!(lab.keep(cx, &box_).get(), reached());
    assert_eq!(lab.api.dialed(), 1);
}

#[gpui::test]
fn gives_way_to_a_login_a_person_waits_for(cx: &mut TestAppContext) {
    let lab = Lab::staying_connected(cx);
    let box_ = host("box");
    let quiet = lab.keep(cx, &box_);
    let (questions, asked_of) = async_channel::unbounded();
    let asked = lab.hub(cx, |hub, cx| {
        hub.keep_connection(&box_, DialHandlers::Asked(questions), None, cx)
    });
    assert_eq!(quiets(&lab), [true, false]);
    let ended = quiet.get().expect("the quiet attempt ended");
    assert!(!ended.reached && ended.cancelled);
    // What the person's login is asked goes to their handlers.
    let answer = lab.api.dial(1).ask(host_key());
    let question = asked_of.try_recv().expect("the question of the login");
    question.reply.try_send(DialAnswer::HostKey(true)).unwrap();
    assert_eq!(answer.try_recv().ok(), Some(DialAnswer::HostKey(true)));
    // A further request for the host joins the person's login, quiet or not.
    let joined = lab.keep(cx, &box_);
    assert_eq!(lab.api.dialed(), 2);
    lab.api.dial(1).reach();
    cx.run_until_parked();
    assert_eq!(asked.get(), reached());
    assert_eq!(joined.get(), reached());
}

#[gpui::test]
fn answers_nothing_in_the_background(cx: &mut TestAppContext) {
    let lab = Lab::staying_connected(cx);
    let box_ = host("box");
    let _kept = lab.keep(cx, &box_);
    let sign_in = lab.api.dial(0).ask(password());
    let key = lab.api.dial(0).ask(host_key());
    cx.run_until_parked();
    assert_eq!(sign_in.try_recv().ok(), Some(DialAnswer::Auth(None)));
    assert_eq!(key.try_recv().ok(), Some(DialAnswer::HostKey(false)));
    lab.api.dial(0).fail(DialError::unanswered("nobody to ask"));
    cx.run_until_parked();
}

#[gpui::test]
fn closes_a_second_connection_when_another_got_there_first(cx: &mut TestAppContext) {
    let lab = Lab::staying_connected(cx);
    lab.api.ignore_abort.set(true);
    let box_ = host("box");
    let quiet = lab.keep(cx, &box_);
    let (questions, _asked_of) = async_channel::unbounded();
    let asked = lab.hub(cx, |hub, cx| {
        hub.keep_connection(&box_, DialHandlers::Asked(questions), None, cx)
    });
    lab.api.dial(1).reach();
    cx.run_until_parked();
    assert_eq!(asked.get(), reached());
    lab.api.dial(0).reach();
    cx.run_until_parked();
    assert_eq!(quiet.get(), reached());
    assert_eq!(closed(&lab), [true, false]);
}

#[gpui::test]
fn tells_how_a_login_ended(cx: &mut TestAppContext) {
    let lab = Lab::staying_connected(cx);
    let far = host("far");
    let timed_out = lab.keep(cx, &far);
    lab.api.dial(0).fail(DialError::new("timed out"));
    cx.run_until_parked();
    assert_eq!(timed_out.get(), not_reached("timed out", false));

    let locked = host("locked");
    let unanswered = lab.keep(cx, &locked);
    lab.api
        .dial(1)
        .fail(DialError::unanswered("a password is needed"));
    cx.run_until_parked();
    assert_eq!(unanswered.get(), not_reached("a password is needed", true));

    let abort = Abort::new();
    let slow = host("slow");
    let given_up = lab.hub(cx, |hub, cx| {
        hub.keep_connection(&slow, DialHandlers::Quiet, Some(abort.clone()), cx)
    });
    abort.abort();
    cx.run_until_parked();
    let ended = given_up.get().expect("the attempt ended");
    assert!(!ended.reached && ended.cancelled);
    assert!(!lab.kept(cx, &far) && !lab.kept(cx, &locked));
}

/// What the panel showed over the connection is its own to mark: it hears that the
/// connection is gone, with the reason the server gave.
#[gpui::test]
fn is_forgotten_when_it_goes_away_by_itself_and_what_it_showed_is_marked_as_not_connected(
    cx: &mut TestAppContext,
) {
    let lab = Lab::staying_connected(cx);
    let box_ = host("box");
    let kept = lab.keep(cx, &box_);
    lab.api.dial(0).reach();
    cx.run_until_parked();
    assert_eq!(kept.get(), reached());
    lab.window.said.borrow_mut().clear();
    lab.api.dial(0).lose();
    cx.run_until_parked();
    assert!(!lab.kept(cx, &box_));
    assert_eq!(
        *lab.window.said.borrow(),
        [Said::Disconnected(
            box_.key.clone(),
            Some("connection lost".into())
        )]
    );
}

#[gpui::test]
fn connects_to_nothing_for_this_computer_or_a_host_that_goes_through_the_systems_ssh(
    cx: &mut TestAppContext,
) {
    let lab = Lab::staying_connected(cx);
    assert_eq!(lab.keep(cx, &local()).get(), reached());
    assert_eq!(
        lab.keep(cx, &kerberos()).get(),
        Some(KeptConnection::not_reached())
    );
    assert_eq!(lab.api.dialed(), 0);
}

#[gpui::test]
fn takes_over_the_panels_connection_to_a_host_whose_sessions_the_sidebar_lists(
    cx: &mut TestAppContext,
) {
    let lab = Lab::staying_connected(cx);
    let pinned = host("pinned");
    let other = host("other");
    lab.listed(cx, &pinned, work());
    let first = lab.panel_dial(&pinned);
    let second = lab.panel_dial(&other);

    // The panel closes, and hands over what it dialed.
    assert!(lab.hub(cx, |hub, cx| hub.take_over(&pinned, first, cx)));
    assert!(!lab.hub(cx, |hub, cx| hub.take_over(&other, second, cx)));

    // The person logged in once in the panel: a session's tab does not ask again.
    assert_eq!(closed(&lab), [false, true]);
    assert!(lab.kept(cx, &pinned));
    assert!(!lab.kept(cx, &other));
}

#[gpui::test]
fn lets_the_panels_connection_go_when_the_sidebar_does_not_list_the_host_or_is_not_to_stay_connected(
    cx: &mut TestAppContext,
) {
    let lab = Lab::staying_connected(cx);
    let hidden = host("hidden");
    let off = host("off");
    lab.listed(cx, &hidden, work());
    lab.hub(cx, |hub, cx| hub.set_hidden(&hidden.key, true, cx));
    lab.listed(cx, &off, work());
    let first = lab.panel_dial(&hidden);
    assert!(!lab.hub(cx, |hub, cx| hub.take_over(&hidden, first, cx)));
    assert!(lab.api.dial(0).closed());

    lab.prefs(cx, |prefs| prefs.rex_stay_connected = false);
    let second = lab.panel_dial(&off);
    assert!(!lab.hub(cx, |hub, cx| hub.take_over(&off, second, cx)));
    assert!(lab.api.dial(1).closed());
}

// remembered sessions without background SSH

/// The setting is as it comes, off, and the window can ask.
fn asking_only(cx: &mut TestAppContext) -> Lab {
    let lab = Lab::new(cx);
    lab.prompt_host(cx);
    lab
}

#[gpui::test]
fn keeps_the_cache_offline_at_startup_and_after_closing_the_last_pane_including_on_network_changes(
    cx: &mut TestAppContext,
) {
    let lab = asking_only(cx);
    let box_ = host("box");
    lab.listed(cx, &box_, work());
    lab.tend(cx, &box_);
    assert_eq!(state(&lab, cx, &box_), Some(RexLinkState::Offline));
    let first = lab.connected_tab(cx, &box_, "shared");
    let second = lab.connected_tab(cx, &box_, "shared");
    lab.api.read("shared", reading(vec![session("new")]));
    lab.tend(cx, &box_);
    lab.tabs(cx, |tabs| tabs.close(&first));
    lab.tend(cx, &box_);
    assert_eq!(state(&lab, cx, &box_), Some(RexLinkState::Live));
    lab.tabs(cx, |tabs| tabs.close(&second));
    lab.advance(cx, 60_000);
    lab.hub(cx, |hub, _| hub.retry_unreachable_rex_hosts());
    lab.tend(cx, &box_);
    assert_eq!(state(&lab, cx, &box_), Some(RexLinkState::Offline));
    assert_eq!(
        lab.labels(cx, &box_).first().map(String::as_str),
        Some("new")
    );
    assert_eq!(lab.api.dialed(), 0);
}

#[gpui::test]
fn shares_one_manual_refresh_and_releases_it_after_both_readers_finish(cx: &mut TestAppContext) {
    let lab = asking_only(cx);
    let box_ = host("box");
    lab.listed(cx, &box_, work());
    let requests = [lab.connect(cx, &box_), lab.connect(cx, &box_)];
    let dial = lab.api.dial(0);
    lab.api
        .read(&dial.conn_id, reading(vec![session("latest")]));
    dial.reach();
    cx.run_until_parked();
    assert_eq!(
        requests.map(|request| request.get()),
        [Some(true), Some(true)]
    );
    assert!(dial.closed());
    lab.tend(cx, &box_);
    assert_eq!(lab.api.dialed(), 1);
    assert_eq!(state(&lab, cx, &box_), Some(RexLinkState::Offline));
    assert_eq!(
        lab.labels(cx, &box_).first().map(String::as_str),
        Some("latest")
    );
}

#[gpui::test]
fn hands_the_login_to_an_opening_tab(cx: &mut TestAppContext) {
    for result in ["connected", "cancelled", "failed"] {
        let lab = asking_only(cx);
        let box_ = host("box");
        let work = session("work");
        lab.listed(cx, &box_, vec![work.clone()]);
        let opening = lab.hub(cx, |hub, cx| {
            hub.open_listed_rex_session(&box_, &work, None, cx)
        });
        let dial = lab.api.dial(0);
        lab.api.read(&dial.conn_id, reading(vec![work.clone()]));
        dial.reach();
        cx.run_until_parked();
        assert!(opening.get().is_some(), "{result}");
        assert!(!dial.closed(), "{result}");
        let tab = lab.tab_list()[0].id.clone();
        match result {
            "cancelled" => lab.tabs(cx, |tabs| tabs.close(&tab)),
            "failed" => lab.tabs(cx, |tabs| {
                tabs.update(
                    &tab,
                    TabPatch {
                        status: Some(TabStatus::Closed),
                        ..TabPatch::default()
                    },
                );
            }),
            _ => lab.tabs(cx, |tabs| {
                tabs.update(
                    &tab,
                    TabPatch {
                        status: Some(TabStatus::Connected),
                        conn_id: Some(Some(dial.conn_id.clone())),
                        ..TabPatch::default()
                    },
                );
            }),
        }
        assert!(dial.closed(), "{result}");
        assert_eq!(
            lab.read(cx, |hub| hub.host_connected(&box_)),
            result == "connected",
            "{result}"
        );
        if result != "cancelled" {
            lab.tabs(cx, |tabs| tabs.close(&tab));
        }
        lab.tend(cx, &box_);
        assert_eq!(
            state(&lab, cx, &box_),
            Some(RexLinkState::Offline),
            "{result}"
        );
        assert_eq!(lab.api.dialed(), 1, "{result}");
    }
}

#[gpui::test]
fn releases_the_login_when_a_remembered_session_no_longer_exists(cx: &mut TestAppContext) {
    let lab = asking_only(cx);
    let box_ = host("box");
    let gone = session("gone");
    lab.listed(cx, &box_, vec![gone.clone()]);
    let opening = lab.hub(cx, |hub, cx| {
        hub.open_listed_rex_session(&box_, &gone, None, cx)
    });
    lab.api.read(&lab.api.dial(0).conn_id, reading(vec![]));
    lab.api.dial(0).reach();
    cx.run_until_parked();
    assert!(opening.get().is_some());
    assert!(lab.tab_list().is_empty());
    assert!(lab.api.dial(0).closed());
}

#[gpui::test]
fn releases_ssh_after_a_tmux_command_even_when_the_server_refuses_it(cx: &mut TestAppContext) {
    let lab = asking_only(cx);
    let box_ = host("box");
    let work = RexSession {
        server: Some(SessionServer::Tmux),
        ..session("work")
    };
    let tmux = TmuxEnvironment {
        version: None,
        sessions: vec![work.clone()],
        unsupported: None,
    };
    lab.hub(cx, |hub, cx| {
        hub.remember(
            &box_,
            &KeptFound {
                rex: Found::Absent,
                tmux: Found::Read(tmux.clone()),
            },
            cx,
        );
    });
    *lab.api.answer.borrow_mut() = refused("refused");
    *lab.api.reading.borrow_mut() = KeptReading {
        tmux: TmuxReadingResponse {
            environment: Some(tmux),
            problem: None,
        },
        ..KeptReading::default()
    };
    let run = lab.hub(cx, |hub, cx| {
        hub.rex_act(
            &box_,
            KeptAction::end_session(SessionServer::Tmux, &work.id),
            cx,
        )
    });
    lab.api.dial(0).reach();
    cx.run_until_parked();
    assert_eq!(run.get(), Some(None));
    assert_eq!(
        lab.toast().map(|toast| toast.message).as_deref(),
        Some("refused")
    );
    assert!(lab.api.dial(0).closed());
    assert_eq!(state(&lab, cx, &box_), Some(RexLinkState::Offline));
    assert_eq!(
        lab.record(cx, &box_).map(|record| record.sessions),
        Some(vec![work])
    );
}

#[gpui::test]
fn monitors_only_the_selected_host_preserving_the_choice_across_readings(cx: &mut TestAppContext) {
    let lab = asking_only(cx);
    let box_ = host("box");
    let other = host("other");
    lab.listed(cx, &box_, work());
    lab.listed(cx, &other, work());
    lab.hub(cx, |hub, cx| hub.set_rex_monitoring(&box_, true, cx));
    let dial = lab.api.dial(0);
    lab.api
        .read(&dial.conn_id, reading(vec![session("latest")]));
    dial.reach();
    cx.run_until_parked();
    lab.tend(cx, &other);
    assert_eq!(lab.api.dialed(), 1);
    assert_eq!(
        lab.record(cx, &box_)
            .and_then(|record| record.monitor_sessions),
        Some(true)
    );
    assert_eq!(state(&lab, cx, &box_), Some(RexLinkState::Live));
    assert!(!dial.closed());
    lab.hub(cx, |hub, cx| hub.set_rex_monitoring(&box_, false, cx));
    assert!(dial.closed());
    lab.tend(cx, &box_);
    assert_eq!(lab.api.dialed(), 1);
    assert_eq!(state(&lab, cx, &box_), Some(RexLinkState::Offline));
}

#[gpui::test]
fn releases_a_background_login_that_finishes_after_opting_out(cx: &mut TestAppContext) {
    let lab = asking_only(cx);
    let box_ = host("box");
    lab.listed(cx, &box_, work());
    lab.hub(cx, |hub, cx| hub.set_rex_monitoring(&box_, true, cx));
    lab.hub(cx, |hub, cx| hub.set_rex_monitoring(&box_, false, cx));
    lab.api.dial(0).reach();
    cx.run_until_parked();
    assert!(lab.api.dial(0).closed());
    assert!(!lab.kept(cx, &box_));
}

// keeping the listed sessions current

#[gpui::test]
fn connects_in_the_background_where_the_login_asks_nothing_and_reads_the_sessions(
    cx: &mut TestAppContext,
) {
    let lab = Lab::staying_connected(cx);
    let box_ = host("box");
    lab.listed(cx, &box_, vec![session("old")]);
    let tended = lab.tend(cx, &box_);
    assert_eq!(lab.api.dialed(), 1);
    assert!(lab.api.dial(0).quiet);
    // Nothing on screen says a background login is under way.
    assert_eq!(lab.link(cx, &box_), Some(offline()));
    lab.api.read(
        &lab.api.dial(0).conn_id,
        reading(vec![session("work"), session("logs")]),
    );
    lab.api.dial(0).reach();
    cx.run_until_parked();
    assert!(tended.get().is_some());
    assert_eq!(lab.link(cx, &box_), Some(live()));
    assert_eq!(lab.labels(cx, &box_), ["work", "logs"]);
    assert_eq!(lab.record(cx, &box_).and_then(|record| record.asks), None);
    assert_eq!(lab.toast(), None);

    // From then on a look reads over the kept connection.
    lab.api.read(&lab.api.dial(0).conn_id, reading(work()));
    lab.tend(cx, &box_);
    assert_eq!(lab.api.dialed(), 1);
    assert_eq!(lab.labels(cx, &box_), ["work"]);
}

#[gpui::test]
fn asks_nothing_in_the_background_a_login_that_needs_a_person_waits_for_them(
    cx: &mut TestAppContext,
) {
    let lab = Lab::staying_connected(cx);
    let locked = host("locked");
    lab.listed(cx, &locked, work());
    let tended = lab.tend(cx, &locked);
    lab.api
        .dial(0)
        .fail(DialError::unanswered("a password is needed"));
    cx.run_until_parked();
    assert!(tended.get().is_some());
    assert_eq!(lab.link(cx, &locked), Some(login()));
    assert_eq!(
        lab.record(cx, &locked).and_then(|record| record.asks),
        Some(true)
    );
    assert_eq!(lab.toast(), None);

    // It is not knocked at again, however long the window stays open.
    for _ in 0..5 {
        lab.advance(cx, 10 * 60_000);
        lab.hub(cx, |hub, _| hub.retry_unreachable_rex_hosts());
        lab.tend(cx, &locked);
    }
    assert_eq!(lab.api.dialed(), 1);
    assert_eq!(lab.link(cx, &locked), Some(login()));
}

#[gpui::test]
fn remembers_between_runs_that_a_login_asks_and_does_not_try_it(cx: &mut TestAppContext) {
    let lab = Lab::staying_connected(cx);
    let locked = host("locked");
    lab.listed(cx, &locked, work());
    lab.arrange(cx, |hosts| {
        hosts.set_asks(&locked.key, true);
    });
    lab.tend(cx, &locked);
    assert_eq!(lab.api.dialed(), 0);
    assert_eq!(lab.link(cx, &locked), Some(login()));
}

/// One look at a host whose login does not get through.
fn fail(lab: &Lab, cx: &mut TestAppContext, host: &EnvironmentHost, message: &str) {
    let tended = lab.tend(cx, host);
    lab.api.last_dial().fail(DialError::new(message));
    cx.run_until_parked();
    assert!(tended.get().is_some());
}

#[gpui::test]
fn says_that_a_host_cannot_be_reached_and_tries_it_again_with_growing_waits(
    cx: &mut TestAppContext,
) {
    let lab = Lab::staying_connected(cx);
    let far = host("far");
    lab.listed(cx, &far, work());
    fail(&lab, cx, &far, "timed out after 20 s");
    assert_eq!(
        lab.link(cx, &far),
        Some(unreachable("timed out after 20 s"))
    );
    assert_eq!(lab.record(cx, &far).and_then(|record| record.asks), None);
    assert_eq!(lab.toast(), None);

    // Not before its wait is over.
    lab.advance(cx, 14_000);
    lab.tend(cx, &far);
    assert_eq!(lab.api.dialed(), 1);
    // What the last try said stays on screen meanwhile.
    assert_eq!(
        lab.link(cx, &far).and_then(|link| link.reason),
        Some(RexLinkReason::Unreachable)
    );
    lab.advance(cx, 1_000);
    fail(&lab, cx, &far, "no route to host");
    assert_eq!(lab.api.dialed(), 2);
    assert_eq!(lab.link(cx, &far), Some(unreachable("no route to host")));

    // The second wait is twice the first.
    lab.advance(cx, 29_000);
    lab.tend(cx, &far);
    assert_eq!(lab.api.dialed(), 2);
    lab.advance(cx, 1_000);
    fail(&lab, cx, &far, "no route to host");
    assert_eq!(lab.api.dialed(), 3);
}

#[gpui::test]
fn tries_unreachable_hosts_at_once_when_the_network_may_have_changed_but_not_a_host_tried_seconds_ago(
    cx: &mut TestAppContext,
) {
    let lab = Lab::staying_connected(cx);
    let far = host("far");
    lab.listed(cx, &far, work());
    for _ in 0..3 {
        lab.advance(cx, 10 * 60_000);
        fail(&lab, cx, &far, "no route to host");
    }
    assert_eq!(lab.api.dialed(), 3);

    // Coming and going between windows is not a reason for a login each time.
    lab.advance(cx, 5_000);
    lab.hub(cx, |hub, _| hub.retry_unreachable_rex_hosts());
    lab.tend(cx, &far);
    assert_eq!(lab.api.dialed(), 3);

    // The wait would be a minute by now; the VPN came up after twenty seconds.
    lab.advance(cx, 15_000);
    lab.tend(cx, &far);
    assert_eq!(lab.api.dialed(), 3);
    lab.hub(cx, |hub, _| hub.retry_unreachable_rex_hosts());
    let tended = lab.tend(cx, &far);
    assert_eq!(lab.api.dialed(), 4);
    lab.api.read(&lab.api.dial(3).conn_id, reading(work()));
    lab.api.dial(3).reach();
    cx.run_until_parked();
    assert!(tended.get().is_some());
    assert_eq!(lab.link(cx, &far), Some(live()));
}

#[gpui::test]
fn gives_up_on_a_host_after_many_tries_until_the_network_changes(cx: &mut TestAppContext) {
    let lab = Lab::staying_connected(cx);
    let gone = host("gone");
    lab.listed(cx, &gone, work());
    for look in 0..30 {
        lab.advance(cx, 10 * 60_000);
        let tended = lab.tend(cx, &gone);
        if lab.api.dialed() > look {
            lab.api.last_dial().fail(DialError::new("no route to host"));
        }
        cx.run_until_parked();
        assert!(tended.get().is_some());
    }
    assert_eq!(lab.api.dialed(), 12);
    lab.hub(cx, |hub, _| hub.retry_unreachable_rex_hosts());
    lab.tend(cx, &gone);
    assert_eq!(lab.api.dialed(), 13);
    lab.api.dial(12).fail(DialError::new("no route to host"));
    cx.run_until_parked();
}

#[gpui::test]
fn holds_only_so_many_background_logins_at_once(cx: &mut TestAppContext) {
    let lab = Lab::staying_connected(cx);
    let hosts: Vec<EnvironmentHost> = (0..8).map(|index| host(&format!("far{index}"))).collect();
    for target in &hosts {
        lab.listed(cx, target, work());
    }
    let tended: Vec<_> = hosts.iter().map(|target| lab.tend(cx, target)).collect();
    assert_eq!(lab.api.dialed(), 6);
    for index in 0..6 {
        lab.api.dial(index).fail(DialError::new("timed out"));
    }
    cx.run_until_parked();
    assert!(tended.iter().all(|look| look.get().is_some()));
    // The rest get their turn at the next look.
    let next: Vec<_> = hosts[6..]
        .iter()
        .map(|target| lab.tend(cx, target))
        .collect();
    assert_eq!(lab.api.dialed(), 8);
    for index in 6..8 {
        lab.api.dial(index).fail(DialError::new("timed out"));
    }
    cx.run_until_parked();
    assert!(next.iter().all(|look| look.get().is_some()));
}

#[gpui::test]
fn connects_to_nothing_while_the_setting_is_off(cx: &mut TestAppContext) {
    let lab = Lab::staying_connected(cx);
    lab.prefs(cx, |prefs| prefs.rex_stay_connected = false);
    let box_ = host("box");
    let locked = host("locked");
    lab.listed(cx, &box_, work());
    lab.listed(cx, &locked, work());
    lab.arrange(cx, |hosts| {
        hosts.set_asks(&locked.key, true);
    });
    lab.tend(cx, &box_);
    lab.tend(cx, &locked);
    assert_eq!(lab.api.dialed(), 0);
    assert_eq!(lab.link(cx, &box_), Some(offline()));
    assert_eq!(lab.link(cx, &locked), Some(login()));
}

#[gpui::test]
fn connects_to_nothing_for_a_host_that_goes_through_the_systems_ssh(cx: &mut TestAppContext) {
    let lab = Lab::staying_connected(cx);
    let kerberos = kerberos();
    lab.listed(cx, &kerberos, work());
    lab.tend(cx, &kerberos);
    assert_eq!(lab.api.dialed(), 0);
    assert_eq!(lab.link(cx, &kerberos), Some(offline()));
}

#[gpui::test]
fn makes_a_connection_that_dropped_again_after_a_moment(cx: &mut TestAppContext) {
    let lab = Lab::staying_connected(cx);
    let box_ = host("box");
    lab.listed(cx, &box_, work());
    let tended = lab.tend(cx, &box_);
    lab.api.read(&lab.api.dial(0).conn_id, reading(work()));
    lab.api.dial(0).reach();
    cx.run_until_parked();
    assert!(tended.get().is_some());

    lab.api.dial(0).lose();
    cx.run_until_parked();
    assert_eq!(lab.link(cx, &box_), Some(offline()));
    assert!(!lab.kept(cx, &box_));
    lab.tend(cx, &box_);
    assert_eq!(lab.api.dialed(), 1);
    lab.advance(cx, 3_000);
    lab.tend(cx, &box_);
    assert_eq!(lab.api.dialed(), 2);
    lab.api.dial(1).fail(DialError::new("timed out"));
    cx.run_until_parked();
}

#[gpui::test]
fn waits_for_the_person_again_when_the_connection_of_a_host_that_asks_drops(
    cx: &mut TestAppContext,
) {
    let lab = Lab::staying_connected(cx);
    lab.prompt_host(cx);
    let locked = host("locked");
    lab.listed(cx, &locked, work());
    let connected = lab.connect(cx, &locked);
    let answer = lab.api.dial(0).ask(password());
    cx.run_until_parked();
    lab.answer_prompt(cx, secret("secret"));
    assert_eq!(answer.try_recv().ok(), Some(secret("secret")));
    lab.api.read(&lab.api.dial(0).conn_id, reading(work()));
    lab.api.dial(0).reach();
    cx.run_until_parked();
    assert_eq!(connected.get(), Some(true));

    lab.api.dial(0).lose();
    cx.run_until_parked();
    assert_eq!(lab.link(cx, &locked), Some(login()));
    lab.advance(cx, 60_000);
    lab.tend(cx, &locked);
    assert_eq!(lab.api.dialed(), 1);
}

#[gpui::test]
fn holds_on_to_a_tabs_login_so_the_sessions_stay_current_after_the_tab_closes(
    cx: &mut TestAppContext,
) {
    let lab = Lab::staying_connected(cx);
    let locked = host("locked");
    lab.listed(cx, &locked, work());
    lab.arrange(cx, |hosts| {
        hosts.set_asks(&locked.key, true);
    });
    let tab = lab.connected_tab(cx, &locked, "conn-tab");
    lab.api
        .read("conn-tab", reading(vec![session("work"), session("logs")]));

    lab.tend(cx, &locked);
    // Read over the tab's connection, and one quiet request to share it.
    assert_eq!(lab.labels(cx, &locked).len(), 2);
    assert_eq!(lab.link(cx, &locked), Some(live()));
    assert_eq!(quiets(&lab), [true]);
    lab.api.read(&lab.api.dial(0).conn_id, reading(work()));
    lab.api.dial(0).reach();
    cx.run_until_parked();
    assert!(lab.kept(cx, &locked));

    lab.tabs(cx, |tabs| tabs.close(&tab));
    lab.tend(cx, &locked);
    assert_eq!(lab.api.dialed(), 1);
    assert_eq!(lab.link(cx, &locked), Some(live()));
    assert_eq!(lab.labels(cx, &locked).len(), 1);
}

#[gpui::test]
fn asks_to_share_a_tabs_connection_once_not_at_every_look(cx: &mut TestAppContext) {
    let lab = Lab::staying_connected(cx);
    let locked = host("locked");
    lab.listed(cx, &locked, work());
    lab.connected_tab(cx, &locked, "conn-tab");
    lab.api.read("conn-tab", reading(work()));
    lab.tend(cx, &locked);
    // The server could not share it (the login would have asked).
    lab.api
        .dial(0)
        .fail(DialError::unanswered("a password is needed"));
    cx.run_until_parked();
    for _ in 0..3 {
        lab.advance(cx, 60_000);
        lab.tend(cx, &locked);
    }
    assert_eq!(lab.api.dialed(), 1);
    assert_eq!(lab.link(cx, &locked), Some(live()));
}

#[gpui::test]
fn reads_over_a_tabs_connection_without_keeping_one_when_the_setting_is_off(
    cx: &mut TestAppContext,
) {
    let lab = Lab::staying_connected(cx);
    lab.prefs(cx, |prefs| prefs.rex_stay_connected = false);
    let box_ = host("box");
    lab.listed(cx, &box_, work());
    lab.connected_tab(cx, &box_, "conn-tab");
    lab.api
        .read("conn-tab", reading(vec![session("work"), session("logs")]));
    lab.tend(cx, &box_);
    assert_eq!(lab.labels(cx, &box_).len(), 2);
    assert_eq!(lab.api.dialed(), 0);
}
