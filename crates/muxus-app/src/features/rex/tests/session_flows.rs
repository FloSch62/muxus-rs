//! The cases of `tests/unit/client/rex-sessions.test.ts` that end, read or start something
//! on a server: closing attached terminals and session groups, and reading and acting.
//!
//! Upstream asks through the dialogs of the window and the close button of the shell
//! (`requestCloseTabTerminal`). Here the question is the data [`Asked`] holds, and what the
//! close button does for a tab of a kept terminal is [`close_kept_tab`] with the name the tab
//! has among its session's and the action of the settings, which is what the shell calls.

use gpui::TestAppContext;
use muxus_core::environments::{
    EnvironmentProblem, EnvironmentProvider, HostEnvironment, KeptTerminal,
};
use muxus_core::rex::{RexAction, RexEnvironment, RexReadingResponse, SessionServer};
use muxus_store::prefs::state::KeptTabCloseAction;
use serde_json::json;

use super::fixtures::{build, local, single};
use super::lab::{ActAnswer, Lab, failed, made, ok, refused, rex_of};
use super::session_tabs::{shape, target_of};
use crate::features::rex::RexPrefs;
use crate::features::rex::actions::{
    Answered, Asked, RexAnswer, RexQuestion, ask_end_group_session, close_kept_tab,
};
use crate::features::rex::hub::ToastKind;
use crate::features::rex::sessions::{
    KeptAction, KeptReading, TERMINAL_CHANGED, can_end_tab_terminal,
};
use crate::features::rex::tabs::{open_rex_terminal, rex_profile};
use crate::state::pane_actions::member_name;
use crate::state::tabs::{TabPatch, TabStatus, TerminalTab};
use crate::state::workspace_layout::PaneDirection;

// closing attached terminals and session groups

/// A tab attached to terminal `block` of the session `same-id`, on this computer or over
/// the login of `user` on the build host.
fn attach(
    lab: &Lab,
    cx: &mut TestAppContext,
    server: SessionServer,
    block: &str,
    user: Option<&str>,
) -> TerminalTab {
    let host = match user {
        Some(user) => {
            let mut host = build();
            if let Some(profile) = &mut host.profile {
                profile.user = Some(user.to_owned());
            }
            host
        }
        None => local(),
    };
    let target = KeptTerminal {
        session: Some("same-id".into()),
        block: Some(block.into()),
        name: Some("work".into()),
        ..KeptTerminal::default()
    };
    let profile = rex_profile(&host, target, server);
    let id = lab.tabs(cx, |tabs| {
        let id = tabs.open(profile, "work");
        tabs.update(
            &id,
            TabPatch {
                status: Some(TabStatus::Connected),
                conn_id: Some(user.map(|user| format!("connection-{user}"))),
                ..TabPatch::default()
            },
        );
        id
    });
    tab(lab, &id)
}

fn tab(lab: &Lab, id: &str) -> TerminalTab {
    lab.tab_list()
        .into_iter()
        .find(|tab| tab.id == id)
        .expect("the tab")
}

fn other(server: SessionServer) -> SessionServer {
    match server {
        SessionServer::Rex => SessionServer::Tmux,
        SessionServer::Tmux => SessionServer::Rex,
    }
}

fn prefs(lab: &Lab, cx: &mut TestAppContext) -> RexPrefs {
    lab.read(cx, |hub| hub.prefs().clone())
}

/// What the close button of a tab comes to (`requestCloseTabTerminal` for a tab of a kept
/// terminal).
fn request_close(lab: &Lab, cx: &mut TestAppContext, tab: &TerminalTab) -> Asked {
    let prefs = prefs(lab, cx);
    let title = member_name(tab, Some(&lab.tab_list()));
    close_kept_tab(tab, &title, prefs.kept_tab_close_action, &prefs)
}

fn end_group(lab: &Lab, cx: &mut TestAppContext, tab: &TerminalTab) -> Asked {
    ask_end_group_session(tab, &prefs(lab, cx))
}

/// Do what an answer came to.
fn carry_out(lab: &Lab, cx: &mut TestAppContext, answered: Answered) {
    if let Some(deed) = answered.deed {
        let done = lab.hub(cx, |hub, cx| hub.rex_do(deed, cx));
        assert!(done.get().is_some());
    }
}

const CONFIRMED: RexAnswer = RexAnswer::Confirmed {
    dont_ask_again: false,
};

#[gpui::test]
fn ends_a_whole_group_over_the_selected_login_only(cx: &mut TestAppContext) {
    for server in [SessionServer::Rex, SessionServer::Tmux] {
        let lab = Lab::new(cx);
        lab.prefs(cx, |prefs| {
            prefs.kept_tab_close_action = KeptTabCloseAction::Detach;
        });
        let other_login = attach(&lab, cx, server, "1", Some("bob"));
        let other_server = attach(&lab, cx, other(server), "1", Some("alice"));
        let other_session = attach(&lab, cx, server, "3", Some("alice"));
        lab.tabs(cx, |tabs| {
            tabs.set_rex_terminal(&other_session.id, "other", "3", None);
        });
        let selected = attach(&lab, cx, server, "1", Some("alice"));
        attach(&lab, cx, server, "2", Some("alice"));
        lab.api.answer_next(ok());

        let asked = end_group(&lab, cx, &selected);
        let Some(RexQuestion::End(question)) = asked.question() else {
            panic!("expected a confirmation, not {asked:?}");
        };
        assert!(question.destructive);
        assert_eq!(question.confirm_label, "End session");
        assert!(question.title.contains("“work”"), "{}", question.title);
        assert!(
            question.description.contains("alice@build-01"),
            "{}",
            question.description
        );
        assert!(lab.actions().is_empty());

        carry_out(&lab, cx, asked.answered(CONFIRMED));
        assert_eq!(
            lab.actions(),
            [(
                "connection-alice".to_owned(),
                KeptAction::end_session(server, "same-id")
            )]
        );
        assert_eq!(
            lab.tab_ids(),
            [other_login.id, other_server.id, other_session.id]
        );
    }
}

#[gpui::test]
fn leaves_the_group_open_on_cancel_changed_login_or_server_refusal(cx: &mut TestAppContext) {
    let lab = Lab::new(cx);
    let tab = attach(&lab, cx, SessionServer::Rex, "1", Some("alice"));
    attach(&lab, cx, SessionServer::Rex, "2", Some("alice"));
    let cancel = end_group(&lab, cx, &tab);
    carry_out(&lab, cx, cancel.answered(RexAnswer::Dismissed));

    let stale = end_group(&lab, cx, &tab);
    lab.tabs(cx, |tabs| {
        tabs.update(
            &tab.id,
            TabPatch {
                conn_id: Some(Some("another-connection".into())),
                ..TabPatch::default()
            },
        );
    });
    carry_out(&lab, cx, stale.answered(CONFIRMED));
    assert!(lab.actions().is_empty());
    assert_eq!(
        lab.toast().map(|toast| (toast.kind, toast.message)),
        Some((ToastKind::Warning, TERMINAL_CHANGED.to_owned()))
    );

    lab.prefs(cx, |prefs| prefs.confirm_rex_end = false);
    lab.api.answer_next(refused("session not found"));
    let unasked = end_group(&lab, cx, &lab.tab_list()[0]);
    assert_eq!(unasked.question(), None);
    carry_out(&lab, cx, unasked.answered(RexAnswer::Dismissed));
    assert_eq!(lab.actions().len(), 1);
    assert_eq!(lab.tab_list().len(), 2);
}

/// The question about the unsaved files is the editor's: it is asked about the sibling's
/// too, and its refusal ends nothing.
#[gpui::test]
fn protects_unsaved_files_on_sibling_tabs_before_ending_the_session_even_with_confirmations_disabled(
    cx: &mut TestAppContext,
) {
    let lab = Lab::new(cx);
    lab.prefs(cx, |prefs| prefs.confirm_rex_end = false);
    let tab = attach(&lab, cx, SessionServer::Tmux, "1", None);
    let sibling = attach(&lab, cx, SessionServer::Tmux, "2", None);
    lab.window.discard.set(Some(false));
    let end = end_group(&lab, cx, &tab);
    carry_out(&lab, cx, end.answered(RexAnswer::Dismissed));
    assert_eq!(*lab.window.discards.borrow(), [vec![tab.id, sibling.id]]);
    assert_eq!(lab.tab_list().len(), 2);
    assert!(lab.actions().is_empty());
}

#[gpui::test]
fn leaves_a_tab_that_joined_another_session_while_the_server_was_responding(
    cx: &mut TestAppContext,
) {
    let lab = Lab::new(cx);
    lab.prefs(cx, |prefs| prefs.confirm_rex_end = false);
    let tab = attach(&lab, cx, SessionServer::Rex, "1", None);
    let sibling = attach(&lab, cx, SessionServer::Rex, "2", None);
    let (window, joining) = (lab.window.clone(), sibling.id.clone());
    lab.api.answers.borrow_mut().push_back(ActAnswer {
        result: Ok(ok()),
        meanwhile: Some(Box::new(move || {
            window
                .tabs
                .borrow_mut()
                .set_rex_terminal(&joining, "other", "2", None);
        })),
    });
    let end = end_group(&lab, cx, &tab);
    carry_out(&lab, cx, end.answered(RexAnswer::Dismissed));
    assert_eq!(
        lab.actions(),
        [(
            "local".to_owned(),
            KeptAction::end_session(SessionServer::Rex, "same-id")
        )]
    );
    assert_eq!(lab.tab_ids(), [sibling.id]);
}

#[gpui::test]
fn offers_detach_on_x_even_with_end_confirmations_disabled(cx: &mut TestAppContext) {
    for server in [SessionServer::Rex, SessionServer::Tmux] {
        let lab = Lab::new(cx);
        lab.prefs(cx, |prefs| prefs.confirm_rex_end = false);
        let tab = attach(&lab, cx, server, "1", None);
        let sibling = attach(&lab, cx, server, "2", None);
        let cancel = request_close(&lab, cx, &tab);
        assert!(
            matches!(cancel.question(), Some(RexQuestion::Close(_))),
            "{cancel:?}"
        );
        carry_out(&lab, cx, cancel.answered(RexAnswer::Dismissed));
        assert_eq!(lab.tab_list().len(), 2);
        let detach = request_close(&lab, cx, &tab);
        carry_out(&lab, cx, detach.answered(RexAnswer::Detach));
        assert_eq!(lab.tab_ids(), [sibling.id]);
        assert!(lab.actions().is_empty());
    }
}

#[gpui::test]
fn detaches_immediately_when_selected_in_settings_and_still_offers_an_explicit_end_from_the_menu(
    cx: &mut TestAppContext,
) {
    let lab = Lab::new(cx);
    lab.prefs(cx, |prefs| {
        prefs.kept_tab_close_action = KeptTabCloseAction::Detach;
    });
    let tab = attach(&lab, cx, SessionServer::Rex, "1", None);
    let other = attach(&lab, cx, SessionServer::Tmux, "2", None);
    let detach = request_close(&lab, cx, &tab);
    assert_eq!(detach.question(), None);
    carry_out(&lab, cx, detach.answered(RexAnswer::Dismissed));
    assert_eq!(lab.tab_ids(), std::slice::from_ref(&other.id));

    let end = close_kept_tab(&other, "zsh", KeptTabCloseAction::End, &prefs(&lab, cx));
    let Some(RexQuestion::End(question)) = end.question() else {
        panic!("expected a confirmation, not {end:?}");
    };
    assert_eq!(question.confirm_label, "End terminal");
    carry_out(&lab, cx, end.answered(RexAnswer::Dismissed));
    assert_eq!(lab.tab_list().len(), 1);
    assert!(lab.actions().is_empty());
}

/// The question an ordinary terminal's close button asks is the shell's own
/// ("Close this tab?"): the close of a kept tab has nothing to say about it.
#[gpui::test]
fn keeps_the_normal_terminal_confirmation_separate_from_one_click_detach(cx: &mut TestAppContext) {
    let lab = Lab::new(cx);
    lab.prefs(cx, |prefs| {
        prefs.kept_tab_close_action = KeptTabCloseAction::Detach;
    });
    let id = lab.tabs(cx, |tabs| {
        let id = tabs.open(crate::model::local_profile(), "zsh");
        tabs.update(
            &id,
            TabPatch {
                status: Some(TabStatus::Connected),
                ..TabPatch::default()
            },
        );
        id
    });
    let plain = tab(&lab, &id);
    assert!(!can_end_tab_terminal(&plain));
    let close = request_close(&lab, cx, &plain);
    assert_eq!(close, Asked::Nothing);
    carry_out(&lab, cx, close.answered(CONFIRMED));
    assert_eq!(lab.tab_list().len(), 1);
    assert!(lab.actions().is_empty());
}

#[gpui::test]
fn protects_unsaved_files_even_on_one_click_detach(cx: &mut TestAppContext) {
    let lab = Lab::new(cx);
    lab.prefs(cx, |prefs| {
        prefs.kept_tab_close_action = KeptTabCloseAction::Detach;
    });
    let tab = attach(&lab, cx, SessionServer::Tmux, "1", None);
    lab.window.discard.set(Some(false));
    let detach = request_close(&lab, cx, &tab);
    carry_out(&lab, cx, detach.answered(RexAnswer::Dismissed));
    assert_eq!(*lab.window.discards.borrow(), [vec![tab.id]]);
    assert_eq!(lab.tab_list().len(), 1);
    assert!(lab.actions().is_empty());
}

#[gpui::test]
fn ends_only_the_selected_terminal_over_the_exact_ssh_login(cx: &mut TestAppContext) {
    for server in [SessionServer::Rex, SessionServer::Tmux] {
        let lab = Lab::new(cx);
        let other_login = attach(&lab, cx, server, "1", Some("bob"));
        let other_server = attach(&lab, cx, other(server), "1", Some("alice"));
        let selected = attach(&lab, cx, server, "1", Some("alice"));
        let sibling = attach(&lab, cx, server, "2", Some("alice"));
        lab.api.answer_next(ok());
        let request = request_close(&lab, cx, &selected);
        let Some(RexQuestion::Close(question)) = request.question() else {
            panic!("expected the choice between detaching and ending, not {request:?}");
        };
        assert!(
            question.session.contains("“work” on build-01"),
            "{}",
            question.session
        );
        assert!(lab.actions().is_empty());
        carry_out(&lab, cx, request.answered(RexAnswer::End));
        assert_eq!(
            lab.actions(),
            [(
                "connection-alice".to_owned(),
                KeptAction::close_terminal(server, "same-id", "1")
            )]
        );
        assert_eq!(lab.tab_ids(), [other_login.id, other_server.id, sibling.id]);
    }
}

#[gpui::test]
fn respects_confirmation_settings_a_changed_connection_and_server_refusal_when_x_means_end(
    cx: &mut TestAppContext,
) {
    let lab = Lab::new(cx);
    lab.prefs(cx, |prefs| {
        prefs.kept_tab_close_action = KeptTabCloseAction::End;
    });
    let tab = attach(&lab, cx, SessionServer::Rex, "1", None);
    let cancel = request_close(&lab, cx, &tab);
    let Some(RexQuestion::End(question)) = cancel.question() else {
        panic!("expected a confirmation, not {cancel:?}");
    };
    assert!(question.destructive);
    assert_eq!(question.confirm_label, "End terminal");
    carry_out(&lab, cx, cancel.answered(RexAnswer::Dismissed));

    let stale = request_close(&lab, cx, &tab);
    lab.tabs(cx, |tabs| {
        tabs.update(
            &tab.id,
            TabPatch {
                status: Some(TabStatus::Closed),
                ..TabPatch::default()
            },
        );
    });
    carry_out(&lab, cx, stale.answered(CONFIRMED));
    assert_eq!(lab.tab_list().len(), 1);
    // A tab whose session ended closes as any other tab does, which is the shell's to do.
    assert_eq!(request_close(&lab, cx, &lab.tab_list()[0]), Asked::Nothing);
    lab.tabs(cx, |tabs| tabs.close(&tab.id));
    assert!(lab.tab_list().is_empty());
    assert!(lab.actions().is_empty());

    lab.prefs(cx, |prefs| prefs.confirm_rex_end = false);
    let live = attach(&lab, cx, SessionServer::Tmux, "1", None);
    lab.api.answer_next(refused("session not found"));
    let end = request_close(&lab, cx, &live);
    assert_eq!(end.question(), None);
    carry_out(&lab, cx, end.answered(RexAnswer::Dismissed));
    assert_eq!(
        lab.actions(),
        [(
            "local".to_owned(),
            KeptAction::close_terminal(SessionServer::Tmux, "same-id", "1")
        )]
    );
    assert_eq!(lab.tab_ids(), [live.id]);
}

#[gpui::test]
fn does_not_end_or_detach_a_replacement_block_while_the_dialog_is_open(cx: &mut TestAppContext) {
    for answer in [RexAnswer::End, RexAnswer::Detach] {
        let lab = Lab::new(cx);
        let tab = attach(&lab, cx, SessionServer::Rex, "1", None);
        let pending = request_close(&lab, cx, &tab);
        lab.tabs(cx, |tabs| {
            tabs.set_rex_terminal(&tab.id, "same-id", "2", None);
        });
        carry_out(&lab, cx, pending.answered(answer));
        assert_eq!(lab.tab_list().len(), 1);
        assert!(lab.actions().is_empty());
    }
}

// reading and acting

fn rex_said(environment: Option<RexEnvironment>, problem: Option<&str>) -> KeptReading {
    KeptReading {
        rex: RexReadingResponse {
            environment,
            problem: problem.map(str::to_owned),
        },
        ..KeptReading::default()
    }
}

fn trouble(provider: EnvironmentProvider, message: &str) -> EnvironmentProblem {
    EnvironmentProblem {
        provider,
        message: message.into(),
    }
}

/// The panel's entry for the host is the panel's: it hears what was read, and this is what
/// its entry shows from then on.
#[gpui::test]
fn reads_rex_alone_and_puts_it_in_place_of_the_last_reading(cx: &mut TestAppContext) {
    let lab = Lab::new(cx);
    let proxmox: HostEnvironment =
        serde_json::from_value(json!({ "kind": "proxmox", "guests": [] })).unwrap();
    let mut environments = vec![proxmox.clone(), HostEnvironment::Rex(rex_of(Vec::new()))];
    let mut problems = vec![
        trouble(EnvironmentProvider::Docker, "permission denied"),
        trouble(EnvironmentProvider::Rex, "old trouble"),
    ];
    let mut read = |cx: &mut TestAppContext, said: KeptReading| {
        lab.api.read("local", Ok(said));
        lab.refresh(cx, &local());
        let heard = lab
            .window
            .readings
            .borrow()
            .last()
            .cloned()
            .expect("a reading");
        (environments, problems) = heard.panel_after(&environments, &problems);
        (environments.clone(), problems.clone())
    };

    let (shown, told) = read(cx, rex_said(Some(rex_of(vec![single()])), None));
    assert_eq!(*lab.api.reads.borrow(), [("local".to_owned(), false)]);
    assert_eq!(
        shown,
        [
            proxmox.clone(),
            HostEnvironment::Rex(rex_of(vec![single()]))
        ]
    );
    assert_eq!(
        told,
        [trouble(EnvironmentProvider::Docker, "permission denied")]
    );
    assert_eq!(lab.hosts(cx).order, ["local"]);

    let (_, told) = read(
        cx,
        rex_said(Some(rex_of(Vec::new())), Some("cannot reach it")),
    );
    assert_eq!(
        told,
        [
            trouble(EnvironmentProvider::Docker, "permission denied"),
            trouble(EnvironmentProvider::Rex, "cannot reach it"),
        ]
    );

    // Rex was removed from the host.
    let (shown, _) = read(cx, KeptReading::default());
    assert_eq!(shown, [proxmox]);
}

#[gpui::test]
fn keeps_the_last_reading_when_a_refresh_fails_and_reads_nothing_for_a_host_it_does_not_show(
    cx: &mut TestAppContext,
) {
    let lab = Lab::new(cx);
    lab.api.read("local", failed("offline"));
    lab.refresh(cx, &local());
    // Nothing was read, so the panel's entry is told nothing new.
    assert!(lab.window.readings.borrow().is_empty());
    // Not connected: nothing to ask, and nothing dialed for a background refresh.
    lab.refresh(cx, &build());
    assert_eq!(lab.reads(), 1);
    assert_eq!(lab.api.dialed(), 0);
}

#[gpui::test]
fn does_not_ask_twice_at_once(cx: &mut TestAppContext) {
    let lab = Lab::new(cx);
    let (answer, held) = async_channel::bounded::<()>(1);
    *lab.api.held.borrow_mut() = Some(held);
    let first = lab.refresh(cx, &local());
    let second = lab.refresh(cx, &local());
    assert_eq!(first.get(), None);
    assert_eq!(second.get(), Some(()));
    answer.close();
    cx.run_until_parked();
    assert_eq!(first.get(), Some(()));
    assert_eq!(lab.reads(), 1);
}

#[gpui::test]
fn shows_a_refusal_and_hands_back_nothing(cx: &mut TestAppContext) {
    let lab = Lab::new(cx);
    lab.api.answer_next(refused("session not found"));
    let end = KeptAction::Rex(RexAction::EndSession {
        session: "session:x".into(),
    });
    let acted = lab.hub(cx, |hub, cx| hub.rex_act(&local(), end.clone(), cx));
    assert_eq!(acted.get(), Some(None));
    assert_eq!(
        lab.toast().map(|toast| (toast.kind, toast.message)),
        Some((ToastKind::Error, "session not found".to_owned()))
    );
    assert_eq!(lab.actions(), [("local".to_owned(), end)]);
}

#[gpui::test]
fn opens_the_session_it_started(cx: &mut TestAppContext) {
    let lab = Lab::new(cx);
    lab.api
        .answer_next(made("session:new", "block:new", Some("ops")));
    let started = lab.hub(cx, |hub, cx| {
        hub.new_rex_session(&local(), Some("ops".into()), SessionServer::Rex, cx)
    });
    assert!(started.get().is_some());
    assert_eq!(lab.titles(), ["ops"]);
    let id = lab.tab_list()[0].id.clone();
    assert_eq!(
        target_of(&lab.window.tabs.borrow(), &id),
        json!({ "kind": "rex", "session": "session:new", "block": "block:new", "name": "ops" })
    );
    assert_eq!(
        lab.actions(),
        [(
            "local".to_owned(),
            KeptAction::Rex(RexAction::NewSession {
                name: Some("ops".into())
            })
        )]
    );
}

#[gpui::test]
fn puts_a_terminal_it_split_off_beside_the_tab_it_was_split_from(cx: &mut TestAppContext) {
    let lab = Lab::new(cx);
    let session = single();
    let source = session.windows[0].terminals[0].clone();
    lab.tabs(cx, |tabs| {
        open_rex_terminal(tabs, &local(), &session, &source);
    });
    lab.api.answer_next(made(&session.id, "block:y", None));
    let split = lab.hub(cx, |hub, cx| {
        hub.split_rex_terminal(&local(), &session, &source, PaneDirection::Down, cx)
    });
    assert!(split.get().is_some());
    assert_eq!(
        shape(&lab.window.tabs.borrow()),
        json!({ "vertical": 0.5, "panes": [["deploys"], ["deploys"]] })
    );
    let id = lab.tab_list()[1].id.clone();
    assert_eq!(
        target_of(&lab.window.tabs.borrow(), &id),
        json!({ "kind": "rex", "session": session.id, "block": "block:y", "name": "deploys" })
    );
}

#[gpui::test]
fn opens_a_split_off_terminal_as_a_tab_when_its_neighbour_is_not_on_screen(
    cx: &mut TestAppContext,
) {
    let lab = Lab::new(cx);
    let session = single();
    lab.api.answer_next(made(&session.id, "block:y", None));
    let split = lab.hub(cx, |hub, cx| {
        hub.split_rex_terminal(
            &local(),
            &session,
            &session.windows[0].terminals[0],
            PaneDirection::Right,
            cx,
        )
    });
    assert!(split.get().is_some());
    assert_eq!(shape(&lab.window.tabs.borrow()), json!(["deploys"]));
}
