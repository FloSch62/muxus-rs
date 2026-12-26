//! `tests/unit/client/rex-actions.test.ts`: what is asked before something changes on a
//! server, and what the answer does.

use gpui::TestAppContext;
use muxus_core::rex::{RexAction, RexSession, SessionServer};
use serde_json::json;

use super::fixtures::{local, session as session_of, window};
use super::lab::{Lab, ok, refused};
use crate::features::rex::RexPrefs;
use crate::features::rex::actions::{
    Answered, Asked, EndQuestion, EndedTabs, NameQuestion, RexAnswer, RexDeed, RexQuestion,
    ask_close_rex_terminal, ask_close_rex_window, ask_end_rex_session, ask_rename_rex_terminal,
    ask_rename_rex_window,
};
use crate::features::rex::sessions::KeptAction;
use crate::features::rex::tabs::open_rex_session;

fn work() -> RexSession {
    session_of(json!({
        "id": "session:work",
        "label": "work",
        "windows": [{
            "id": "window:1",
            "label": "Window ddea9ec8",
            "terminals": [
                { "id": "block:a", "label": "shell" },
                { "id": "block:b", "label": "logs" },
            ],
            "layout": { "terminal": "block:a" },
        }],
    }))
}

/// The session with a second window that holds one terminal.
fn with_tests(named: bool) -> RexSession {
    let mut session = work();
    let mut tests = json!({
        "id": "window:2",
        "label": if named { "Tests" } else { "Window 0a1b2c3d" },
        "terminals": [{ "id": "block:t", "label": "shell", "process": "vitest" }],
        "layout": { "terminal": "block:t" },
    });
    if named {
        tests["named"] = json!(true);
    }
    session.windows.push(window(tests));
    session
}

fn asking() -> RexPrefs {
    RexPrefs {
        confirm_rex_end: true,
        ..RexPrefs::default()
    }
}

fn not_asking() -> RexPrefs {
    RexPrefs {
        confirm_rex_end: false,
        ..RexPrefs::default()
    }
}

fn question(asked: &Asked) -> &EndQuestion {
    match asked.question() {
        Some(RexQuestion::End(question)) => question,
        other => panic!("expected a confirmation, not {other:?}"),
    }
}

fn prompt(asked: &Asked) -> &NameQuestion {
    match asked.question() {
        Some(RexQuestion::Name(question)) => question,
        other => panic!("expected a question for a name, not {other:?}"),
    }
}

/// What typing a name into the dialog and confirming does.
fn typed(asked: Asked, text: &str) -> Answered {
    let name = prompt(&asked)
        .submitted(text)
        .expect("a name the dialog hands back");
    asked.answered(RexAnswer::Name(name))
}

fn confirmed(asked: Asked, dont_ask_again: bool) -> Answered {
    asked.answered(RexAnswer::Confirmed { dont_ask_again })
}

/// The server is asked for `action`, and nothing else happens.
fn acts(action: RexAction) -> Answered {
    Answered {
        deed: Some(RexDeed::Act {
            host: local(),
            action: KeptAction::Rex(action),
            ended: None,
        }),
        stop_asking: false,
    }
}

fn action_of(answered: &Answered) -> Option<&KeptAction> {
    match &answered.deed {
        Some(RexDeed::Act { action, .. }) => Some(action),
        _ => None,
    }
}

// ending something on a Rex server

#[gpui::test]
fn asks_first_and_says_what_ends(cx: &mut TestAppContext) {
    let lab = Lab::new(cx);
    let (host, session) = (local(), work());
    lab.tabs(cx, |tabs| open_rex_session(tabs, &host, &session));
    assert!(!lab.tab_list().is_empty());

    let asked = ask_end_rex_session(&host, &session, &asking());
    let shown = question(&asked);
    assert_eq!(shown.title, "End work?");
    assert_eq!(shown.confirm_label, "End session");
    assert!(shown.destructive);
    assert!(shown.description.contains("Its 2 terminals close"));
    assert_eq!(shown.checkbox, "Don’t ask again");
    assert!(lab.actions().is_empty());

    lab.api.answer_next(ok());
    let answered = confirmed(asked, false);
    let end = KeptAction::end_session(SessionServer::Rex, "session:work");
    assert_eq!(
        answered.deed,
        Some(RexDeed::Act {
            host: host.clone(),
            action: end.clone(),
            ended: Some(EndedTabs {
                session: session.clone(),
                terminals: None,
            }),
        })
    );
    // Agreeing once is not agreeing for good.
    assert!(!answered.stop_asking);

    let done = lab.hub(cx, |hub, cx| {
        hub.rex_do(answered.deed.expect("something to do"), cx)
    });
    assert!(done.get().is_some());
    assert_eq!(lab.actions(), [("local".to_owned(), end)]);
    // The tabs that showed the session close with it.
    assert!(lab.tab_list().is_empty());
}

#[test]
fn ends_nothing_when_the_question_is_declined() {
    let session = work();
    let asked = ask_close_rex_terminal(
        &local(),
        &session,
        &session.windows[0].terminals[0],
        &asking(),
    );
    assert_eq!(question(&asked).title, "Close shell?");
    assert_eq!(asked.answered(RexAnswer::Dismissed), Answered::default());
}

#[test]
fn stops_asking_once_the_box_is_ticked_for_sessions_windows_and_terminals_alike() {
    let (host, session) = (local(), work());
    let window = &session.windows[0];
    let asked = ask_close_rex_terminal(&host, &session, &window.terminals[0], &asking());
    let answered = confirmed(asked, true);
    // The window turns the preference off on this.
    assert!(answered.stop_asking);
    assert_eq!(
        action_of(&answered),
        Some(&KeptAction::Rex(RexAction::CloseTerminal {
            session: "session:work".into(),
            block: "block:a".into(),
        }))
    );

    let prefs = not_asking();
    for asked in [
        ask_end_rex_session(&host, &session, &prefs),
        ask_close_rex_window(&host, &session, window, &prefs),
        ask_close_rex_terminal(&host, &session, &window.terminals[1], &prefs),
    ] {
        assert!(
            matches!(&asked, Asked::Do(deed) if matches!(**deed, RexDeed::Act { .. })),
            "{asked:?}"
        );
        assert_eq!(asked.question(), None);
    }
}

#[test]
fn asks_again_once_the_setting_is_back_on() {
    let (host, session) = (local(), work());
    let unasked = ask_end_rex_session(&host, &session, &not_asking());
    assert!(matches!(unasked, Asked::Do(_)));

    let asked = ask_end_rex_session(&host, &session, &asking());
    assert!(asked.question().is_some());
    assert_eq!(
        confirmed(asked.clone(), false).deed,
        unasked.answered(RexAnswer::Dismissed).deed
    );
    assert_eq!(asked.answered(RexAnswer::Dismissed), Answered::default());
}

#[gpui::test]
fn leaves_the_tabs_open_when_the_server_refused(cx: &mut TestAppContext) {
    let lab = Lab::new(cx);
    let (host, session) = (local(), work());
    lab.tabs(cx, |tabs| open_rex_session(tabs, &host, &session));
    let before = lab.tab_ids();
    *lab.api.answer.borrow_mut() = refused("");

    let Asked::Do(deed) = ask_end_rex_session(&host, &session, &not_asking()) else {
        panic!("nothing is asked while the setting is off");
    };
    let done = lab.hub(cx, |hub, cx| hub.rex_do(*deed, cx));
    assert!(done.get().is_some());
    assert_eq!(lab.actions().len(), 1);
    assert!(lab.window.discards.borrow().is_empty());
    assert_eq!(lab.tab_ids(), before);
}

// naming a window or a terminal

#[test]
fn calls_a_window_nobody_named_by_its_place_and_names_it() {
    let session = work();
    let asked = ask_rename_rex_window(&local(), &session, &session.windows[0]);
    // Rex's own name for the window is no name to start from.
    let shown = prompt(&asked);
    assert_eq!(shown.title, "Rename Window 1");
    assert_eq!(shown.initial, "");
    assert!(shown.allow_empty);
    assert_eq!(
        typed(asked, " Tests "),
        acts(RexAction::RenameWindow {
            session: "session:work".into(),
            window: "window:1".into(),
            name: "Tests".into(),
        })
    );
}

#[test]
fn takes_a_windows_name_away_with_an_empty_one_and_changes_nothing_without_a_change() {
    let session = with_tests(true);
    let asked = ask_rename_rex_window(&local(), &session, &session.windows[1]);
    let shown = prompt(&asked);
    assert_eq!(shown.title, "Rename Tests");
    assert_eq!(shown.initial, "Tests");
    assert_eq!(typed(asked.clone(), "Tests"), Answered::default());
    assert_eq!(
        asked.clone().answered(RexAnswer::Dismissed),
        Answered::default()
    );
    assert_eq!(
        typed(asked, ""),
        acts(RexAction::RenameWindow {
            session: "session:work".into(),
            window: "window:2".into(),
            name: String::new(),
        })
    );
}

#[test]
fn names_a_terminal_that_shares_its_window_itself() {
    let session = work();
    let asked = ask_rename_rex_terminal(&local(), &session, &session.windows[0].terminals[0]);
    let shown = prompt(&asked);
    assert_eq!(shown.title, "Rename shell");
    assert_eq!(shown.initial, "");
    assert_eq!(
        typed(asked, "Server"),
        acts(RexAction::RenameTerminal {
            session: "session:work".into(),
            block: "block:a".into(),
            name: "Server".into(),
        })
    );
}

#[test]
fn names_a_terminal_that_has_its_window_to_itself_through_the_window_as_rexs_own_tabs_are_named() {
    let session = with_tests(true);
    let asked = ask_rename_rex_terminal(&local(), &session, &session.windows[1].terminals[0]);
    let shown = prompt(&asked);
    assert_eq!(shown.title, "Rename Tests");
    assert_eq!(shown.initial, "Tests");
    assert_eq!(
        typed(asked, "Unit tests"),
        acts(RexAction::RenameWindow {
            session: "session:work".into(),
            window: "window:2".into(),
            name: "Unit tests".into(),
        })
    );
}

#[test]
fn renames_a_terminal_that_has_a_name_of_its_own_whatever_its_window_is_called() {
    let mut session = with_tests(true);
    session.windows[1].terminals[0] = serde_json::from_value(json!({
        "id": "block:t",
        "label": "Watcher",
        "named": true,
    }))
    .unwrap();
    let asked = ask_rename_rex_terminal(&local(), &session, &session.windows[1].terminals[0]);
    let shown = prompt(&asked);
    assert_eq!(shown.title, "Rename Watcher");
    assert_eq!(shown.initial, "Watcher");
    assert_eq!(
        typed(asked, ""),
        acts(RexAction::RenameTerminal {
            session: "session:work".into(),
            block: "block:t".into(),
            name: String::new(),
        })
    );
}

#[test]
fn asks_before_closing_a_window_by_the_name_the_list_shows() {
    let session = work();
    let asked = ask_close_rex_window(&local(), &session, &session.windows[0], &asking());
    assert_eq!(question(&asked).title, "Close Window 1?");
    assert_eq!(asked.answered(RexAnswer::Dismissed), Answered::default());
}
