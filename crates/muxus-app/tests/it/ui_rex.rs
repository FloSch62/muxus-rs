//! The questions about kept sessions and about a link, in a headless window: a key or a
//! button ends a question with the answer the client gives, and a name is typed into its
//! prompt. No server is asked.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use gpui::{Modifiers, TestAppContext, VisualTestContext, point, px, size};
use muxus_app::features::environments::model::EnvironmentHost;
use muxus_app::features::rex::RexPrefs;
use muxus_app::features::rex::actions::{
    Asked, RexAnswer, ask_end_rex_session, ask_new_rex_session, close_kept_tab,
};
use muxus_app::features::rex::dialogs::{RexDialog, RexDialogEvent, RexDialogQuestion};
use muxus_app::features::rex::open::{RexOpenContext, RexOpenDecision, RexOpenGate};
use muxus_app::features::rex::tabs::rex_profile;
use muxus_app::model::SshProfile;
use muxus_app::state::tabs::{TabStatus, TerminalTab};
use muxus_core::environments::KeptTerminal;
use muxus_core::rex::{RexSession, SessionServer};
use muxus_store::prefs::state::{KeptTabCloseAction, RexOpenLinks};

fn build() -> EnvironmentHost {
    EnvironmentHost {
        key: "ssh:build-01".into(),
        label: "build-01".into(),
        profile: Some(SshProfile::new("build-01")),
        ..EnvironmentHost::default()
    }
}

fn notes() -> RexSession {
    serde_json::from_value(serde_json::json!({
        "id": "session:notes", "label": "notes", "windows": [
            {"id": "window:notes", "label": "Window 1", "terminals": [
                {"id": "block:notes", "label": "shell", "title": "runbook.md",
                 "process": "nvim", "cwd": "~/notes"}
            ]}
        ]
    }))
    .expect("a session of the Rex server")
}

fn question(asked: Asked) -> RexDialogQuestion {
    match asked {
        Asked::Ask(ask) => ask.question.into(),
        _ => panic!("a question is asked"),
    }
}

/// A window that shows the question, and how it ended each time it said so.
fn ask(
    cx: &mut TestAppContext,
    asked: RexDialogQuestion,
) -> (VisualTestContext, Rc<RefCell<Vec<RexDialogEvent>>>) {
    let window = cx.add_window(move |window, cx| RexDialog::new(asked, window, cx));
    let dialog = window.root(cx).expect("the dialog is the window's root");
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    let ended: Rc<RefCell<Vec<RexDialogEvent>>> = Rc::default();
    cx.update(|_, cx| {
        let ended = ended.clone();
        cx.subscribe(&dialog, move |_, event: &RexDialogEvent, _| {
            ended.borrow_mut().push(event.clone());
        })
        .detach();
    });
    cx.simulate_resize(size(px(1000.), px(700.)));
    cx.run_until_parked();
    (cx, ended)
}

fn press(cx: &mut VisualTestContext, control: &'static str) {
    let bounds = cx
        .debug_bounds(control)
        .unwrap_or_else(|| panic!("{control} is drawn"));
    cx.simulate_click(bounds.center(), Modifiers::none());
    cx.run_until_parked();
}

fn key(cx: &mut VisualTestContext, keys: &str) {
    cx.simulate_keystrokes(keys);
    cx.run_until_parked();
}

fn answered(answer: RexAnswer) -> RexDialogEvent {
    RexDialogEvent::Answered(answer)
}

#[gpui::test]
fn ends_a_confirmation_with_the_key_or_the_button(cx: &mut TestAppContext) {
    cx.update(|cx| muxus_ui::init(muxus_ui::theme::Mode::Light, cx));
    let asked = question(ask_end_rex_session(
        &build(),
        &notes(),
        &RexPrefs::default(),
    ));
    let (mut cx, ended) = ask(cx, asked);
    let cx = &mut cx;
    let take = || std::mem::take(&mut *ended.borrow_mut());
    let confirmed = |dont_ask_again| answered(RexAnswer::Confirmed { dont_ask_again });

    // The question has the keyboard as it opens: Enter ends the session, Escape keeps it.
    key(cx, "enter");
    assert_eq!(take(), [confirmed(false)]);
    key(cx, "escape");
    assert_eq!(take(), [answered(RexAnswer::Dismissed)]);

    press(cx, "rex-end-confirm");
    assert_eq!(take(), [confirmed(false)]);
    // The box is handed on with the confirmation, and never with a refusal.
    press(cx, "rex-end-check");
    assert_eq!(take(), []);
    press(cx, "rex-end-confirm");
    assert_eq!(take(), [confirmed(true)]);
    press(cx, "rex-end-cancel");
    assert_eq!(take(), [answered(RexAnswer::Dismissed)]);
    // A click beside the paper leaves things as they are.
    cx.simulate_click(point(px(6.), px(6.)), Modifiers::none());
    cx.run_until_parked();
    assert_eq!(take(), [answered(RexAnswer::Dismissed)]);
}

#[gpui::test]
fn asks_what_closing_a_kept_tab_does(cx: &mut TestAppContext) {
    cx.update(|cx| muxus_ui::init(muxus_ui::theme::Mode::Light, cx));
    let attached = rex_profile(
        &build(),
        KeptTerminal {
            session: Some("session:notes".into()),
            block: Some("block:notes".into()),
            name: Some("notes".into()),
            ..KeptTerminal::default()
        },
        SessionServer::Rex,
    );
    let mut tab = TerminalTab::fresh("tab-notes", "pane-1", "notes", Some(attached));
    tab.status = TabStatus::Connected;
    tab.conn_id = Some("conn-1".into());
    let asked = question(close_kept_tab(
        &tab,
        "runbook.md",
        KeptTabCloseAction::Ask,
        &RexPrefs::default(),
    ));
    let (mut cx, ended) = ask(cx, asked);
    let cx = &mut cx;
    let take = || std::mem::take(&mut *ended.borrow_mut());

    // Detach has the keyboard: the terminal keeps running unless the person says otherwise.
    key(cx, "enter");
    assert_eq!(take(), [answered(RexAnswer::Detach)]);
    key(cx, "escape");
    assert_eq!(take(), [answered(RexAnswer::Dismissed)]);

    press(cx, "rex-close-end");
    assert_eq!(take(), [answered(RexAnswer::End)]);
    press(cx, "rex-close-detach");
    assert_eq!(take(), [answered(RexAnswer::Detach)]);
    press(cx, "rex-close-cancel");
    assert_eq!(take(), [answered(RexAnswer::Dismissed)]);
    press(cx, "rex-close-settings");
    assert_eq!(take(), [RexDialogEvent::ChangeDefault]);
}

#[gpui::test]
fn asks_before_a_link_opens(cx: &mut TestAppContext) {
    cx.update(|cx| muxus_ui::init(muxus_ui::theme::Mode::Light, cx));
    let context = RexOpenContext {
        tab_id: "tab-notes".into(),
        title: "notes".into(),
        remote: true,
        conn_id: Some("conn-1".into()),
    };
    let asked = match RexOpenGate::default().decide(
        "http://localhost:5173/",
        &context,
        RexOpenLinks::Ask,
        Instant::now(),
    ) {
        RexOpenDecision::Ask(question) => RexDialogQuestion::from(question),
        other => panic!("the link is asked about, not {other:?}"),
    };
    let (mut cx, ended) = ask(cx, asked);
    let cx = &mut cx;
    let take = || std::mem::take(&mut *ended.borrow_mut());
    let link = |confirmed, ticked| RexDialogEvent::Link { confirmed, ticked };

    key(cx, "enter");
    assert_eq!(take(), [link(true, false)]);
    key(cx, "escape");
    assert_eq!(take(), [link(false, false)]);

    press(cx, "rex-link-open");
    assert_eq!(take(), [link(true, false)]);
    // The box turns the question off only together with a yes.
    press(cx, "rex-link-check");
    press(cx, "rex-link-open");
    assert_eq!(take(), [link(true, true)]);
    press(cx, "rex-link-cancel");
    assert_eq!(take(), [link(false, false)]);
}

#[gpui::test]
fn takes_a_name_from_its_prompt(cx: &mut TestAppContext) {
    cx.update(|cx| muxus_ui::init(muxus_ui::theme::Mode::Light, cx));
    let new_session = || question(ask_new_rex_session(&build(), SessionServer::Rex));

    let (mut typed, ended) = ask(cx, new_session());
    typed.simulate_input("deploy");
    key(&mut typed, "enter");
    assert_eq!(
        *ended.borrow(),
        [answered(RexAnswer::Name("deploy".into()))]
    );

    let (mut closed, ended) = ask(cx, new_session());
    key(&mut closed, "escape");
    assert_eq!(*ended.borrow(), [answered(RexAnswer::Dismissed)]);
}
