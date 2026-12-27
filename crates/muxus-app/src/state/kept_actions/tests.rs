//! The cases of `tests/unit/client/rex-sessions.test.ts` ("closing attached terminals and
//! session groups") and `rex-session-tabs.test.ts` ("one more terminal from a tab") that are
//! decided without the window, for a tab of tmux and where both kinds of server share the
//! rule; the window's own tests run the flows. And what this module adds: when a listed host
//! that cannot be read says so.

use muxus_core::environments::{EnvironmentTarget, KeptTerminal};
use muxus_core::tmux::TmuxMade;
use serde_json::json;

use super::*;
use crate::features::tmux::plan::tmux_profile;
use crate::features::tmux::records::ListedHost;
use crate::state::tab_state::{IdGen, TabPatch, TabStatus};
use crate::state::tabs::TabsState;

fn store() -> TabsState {
    TabsState::with_pane("pane-test", IdGen::sequential())
}

fn build(user: &str) -> ListedHost {
    ListedHost::remote(
        "config:build-01",
        "build-01",
        json!({ "kind": "ssh", "target": "build-01", "useConfig": true, "user": user }),
    )
}

/// A connected tab attached to the terminal `block` of the session "work" (`attach`): on
/// this computer, or with `user` on build-01 over a login of their own.
fn attach(
    state: &mut TabsState,
    server: SessionServer,
    block: &str,
    user: Option<&str>,
) -> TerminalTab {
    let host = user.map_or_else(ListedHost::local, build);
    let target = TmuxTarget {
        session: Some("same-id".into()),
        block: Some(block.into()),
        name: Some("work".into()),
        start_new: false,
    };
    let mut profile = tmux_profile(&host, &target).expect("a profile");
    if server == SessionServer::Rex {
        let kept = KeptTerminal::from(&target);
        match &mut profile {
            SessionProfile::Local(local) => local.environment = Some(EnvironmentTarget::Rex(kept)),
            SessionProfile::Ssh(ssh) => ssh.environment = Some(EnvironmentTarget::Rex(kept)),
            _ => {}
        }
    }
    let id = state.open(profile, "work");
    state.update(
        &id,
        TabPatch {
            status: Some(TabStatus::Connected),
            conn_id: Some(user.map(|user| format!("connection-{user}"))),
            ..TabPatch::default()
        },
    );
    state.tab(&id).expect("the tab").clone()
}

fn ids(tabs: &[TerminalTab]) -> Vec<&str> {
    tabs.iter().map(|tab| tab.id.as_str()).collect()
}

#[test]
fn the_button_of_a_live_kept_terminal_follows_the_preference() {
    let mut state = store();
    for server in [SessionServer::Tmux, SessionServer::Rex] {
        let tab = attach(&mut state, server, "1", Some("alice"));
        let tabs = state.tabs.clone();
        // Asked whatever the setting about ending says: choosing End there confirms it.
        for confirm in [true, false] {
            let KeptClose::Choose(question) =
                close_by_button(&tab, &tabs, KeptTabCloseAction::Ask, confirm)
            else {
                panic!("a question");
            };
            // A terminal that carries only its session's name is "Terminal" among its session's.
            assert_eq!(question.heading(), "Close “Terminal”?");
            let name = server_name(server);
            assert_eq!(
                question.session,
                format!("{name} session “work” on build-01")
            );
        }
        assert_eq!(
            close_by_button(&tab, &tabs, KeptTabCloseAction::Detach, true),
            KeptClose::Detach
        );
        assert_eq!(
            close_by_button(&tab, &tabs, KeptTabCloseAction::End, false),
            KeptClose::End(None)
        );
        let KeptClose::End(Some(question)) =
            close_by_button(&tab, &tabs, KeptTabCloseAction::End, true)
        else {
            panic!("a question");
        };
        assert_eq!(question.title, "End terminal “Terminal”?");
        assert_eq!(
            question.description,
            format!(
                "This stops the program in this terminal of the {} session “work” on build-01 for everyone. Other terminals keep running.",
                server_name(server)
            )
        );
        assert_eq!(question.confirm_label, "End terminal");
        assert!(question.destructive && question.compact);
        assert_eq!(question.dont_ask_again, Some(DontAskAgain::EndOnServer));
        state.close(&tab.id);
    }
}

#[test]
fn two_tabs_of_one_name_are_told_apart_in_the_question() {
    let mut state = store();
    let first = attach(&mut state, SessionServer::Tmux, "1", None);
    let second = attach(&mut state, SessionServer::Tmux, "2", None);
    let tabs = state.tabs.clone();
    let heading =
        |tab: &TerminalTab| match close_by_button(tab, &tabs, KeptTabCloseAction::Ask, true) {
            KeptClose::Choose(question) => (question.heading(), question.session),
            other => panic!("a question, not {other:?}"),
        };
    assert_eq!(
        heading(&first),
        (
            "Close “Terminal 1”?".to_owned(),
            "tmux session “work” on this computer".to_owned()
        )
    );
    assert_eq!(heading(&second).0, "Close “Terminal 2”?");
}

/// "keeps the normal terminal confirmation separate from one-click detach", and a kept tab
/// that is not connected: the window's own close decides.
#[test]
fn any_other_tab_closes_the_windows_way() {
    let mut state = store();
    let id = state.open(SessionProfile::Local(Default::default()), "zsh");
    state.update(
        &id,
        TabPatch {
            status: Some(TabStatus::Connected),
            ..TabPatch::default()
        },
    );
    let shell = state.tab(&id).expect("the tab").clone();
    let kept = attach(&mut state, SessionServer::Tmux, "1", None);
    state.update(
        &kept.id,
        TabPatch {
            status: Some(TabStatus::Closed),
            ..TabPatch::default()
        },
    );
    let ended = state.tab(&kept.id).expect("the tab").clone();
    for tab in [&shell, &ended] {
        for action in [
            KeptTabCloseAction::Ask,
            KeptTabCloseAction::Detach,
            KeptTabCloseAction::End,
        ] {
            assert_eq!(
                close_by_button(tab, &state.tabs, action, true),
                KeptClose::Plain
            );
        }
        assert_eq!(end_session_question(tab, true), None);
        assert!(!can_end(tab, KeptEnd::Detach));
    }
}

#[test]
fn ending_a_session_says_whose_it_is_and_where() {
    let mut state = store();
    let remote = attach(&mut state, SessionServer::Tmux, "1", Some("alice"));
    let question = end_session_question(&remote, true)
        .flatten()
        .expect("a question");
    assert_eq!(question.title, "End tmux session “work”?");
    assert_eq!(
        question.description,
        "All terminals in this session on alice@build-01 will stop for everyone."
    );
    assert_eq!(question.confirm_label, "End session");
    assert!(question.destructive && question.compact);
    assert_eq!(question.dont_ask_again, Some(DontAskAgain::EndOnServer));
    // Without the question once its box was ticked.
    assert_eq!(end_session_question(&remote, false), Some(None));

    let here = attach(&mut state, SessionServer::Rex, "1", None);
    let question = end_session_question(&here, true)
        .flatten()
        .expect("a question");
    assert_eq!(question.title, "End Rex session “work”?");
    assert_eq!(
        question.description,
        "All terminals in this session on this computer will stop for everyone."
    );
}

/// "ends a whole … group over the selected login only" and "ends only the selected …
/// terminal over the exact SSH login": which tabs, and what the server is asked.
#[test]
fn an_ending_takes_the_tabs_of_that_session_on_that_login() {
    let mut state = store();
    let other_login = attach(&mut state, SessionServer::Tmux, "1", Some("bob"));
    let other_server = attach(&mut state, SessionServer::Rex, "1", Some("alice"));
    let other_session = attach(&mut state, SessionServer::Tmux, "3", Some("alice"));
    state.set_rex_terminal(&other_session.id, "other", "3", None);
    let selected = attach(&mut state, SessionServer::Tmux, "1", Some("alice"));
    let sibling = attach(&mut state, SessionServer::Tmux, "2", Some("alice"));

    let whole = affected_tabs(&state.tabs, &selected, KeptEnd::EndSession);
    assert_eq!(ids(&whole), [selected.id.as_str(), sibling.id.as_str()]);
    let one = affected_tabs(&state.tabs, &selected, KeptEnd::CloseTerminal);
    assert_eq!(ids(&one), [selected.id.as_str()]);

    let wire = |how| match end_request(&selected, how) {
        Some(KeptRequest::Tmux(action)) => action.to_wire(),
        None => json!(null),
    };
    assert_eq!(
        wire(KeptEnd::EndSession),
        json!({ "kind": "tmux", "action": "end-session", "session": "same-id" })
    );
    assert_eq!(
        wire(KeptEnd::CloseTerminal),
        json!({ "kind": "tmux", "action": "close-terminal", "session": "same-id", "block": "1" })
    );
    assert_eq!(wire(KeptEnd::Detach), json!(null));
    assert!(can_end(&selected, KeptEnd::EndSession) && can_end(&selected, KeptEnd::Detach));
    // The others stay whatever is ended.
    assert_eq!(
        ended_now(&state.tabs, &whole),
        [selected.id.clone(), sibling.id.clone()]
    );
    let _ = (other_login, other_server);
}

/// "leaves the group open on … changed login", "does not … a replacement block while the
/// dialog is open", "respects … a changed connection …".
#[test]
fn a_tab_that_changed_while_the_question_was_open_is_left_alone() {
    let mut state = store();
    let tab = attach(&mut state, SessionServer::Tmux, "1", Some("alice"));
    assert!(still_attached(&state.tabs, &tab));

    let conn = |state: &mut TabsState, conn: &str| {
        state.update(
            &tab.id,
            TabPatch {
                conn_id: Some(Some(conn.into())),
                ..TabPatch::default()
            },
        )
    };
    conn(&mut state, "another-connection");
    assert!(!still_attached(&state.tabs, &tab));
    conn(&mut state, "connection-alice");
    assert!(still_attached(&state.tabs, &tab));

    state.set_rex_terminal(&tab.id, "same-id", "2", None);
    assert!(!still_attached(&state.tabs, &tab));
    state.set_rex_terminal(&tab.id, "same-id", "1", None);
    assert!(still_attached(&state.tabs, &tab));

    state.update(
        &tab.id,
        TabPatch {
            status: Some(TabStatus::Closed),
            ..TabPatch::default()
        },
    );
    assert!(!still_attached(&state.tabs, &tab));
    state.close(&tab.id);
    assert!(!still_attached(&state.tabs, &tab));
}

/// "leaves a tab that joined another session while the server was responding".
#[test]
fn a_tab_that_joined_another_session_meanwhile_stays_open() {
    let mut state = store();
    let tab = attach(&mut state, SessionServer::Tmux, "1", None);
    let sibling = attach(&mut state, SessionServer::Tmux, "2", None);
    let affected = affected_tabs(&state.tabs, &tab, KeptEnd::EndSession);
    assert_eq!(affected.len(), 2);
    state.set_rex_terminal(&sibling.id, "other", "2", None);
    assert_eq!(
        ended_now(&state.tabs, &affected),
        std::slice::from_ref(&tab.id)
    );
    // An exit that cleared the connection before the answer came does not keep a tab open.
    state.update(
        &tab.id,
        TabPatch {
            conn_id: Some(None),
            status: Some(TabStatus::Closed),
            ..TabPatch::default()
        },
    );
    assert_eq!(
        ended_now(&state.tabs, &affected),
        std::slice::from_ref(&tab.id)
    );
}

#[test]
fn a_group_ends_its_session_through_a_tab_that_is_connected() {
    let mut state = store();
    let first = attach(&mut state, SessionServer::Tmux, "1", None);
    let second = attach(&mut state, SessionServer::Tmux, "2", None);
    state.update(
        &first.id,
        TabPatch {
            status: Some(TabStatus::Closed),
            ..TabPatch::default()
        },
    );
    let first = state.tab(&first.id).expect("the tab").clone();
    let members = [&first, &second];
    assert_eq!(
        session_tab(&first, &members).map(|tab| tab.id.as_str()),
        Some(second.id.as_str())
    );
    assert_eq!(
        session_tab(&second, &members).map(|tab| tab.id.as_str()),
        Some(second.id.as_str())
    );
    assert_eq!(session_tab(&first, &[&first]), None);
    let shell = TerminalTab::fresh(
        "shell",
        "pane-test",
        "zsh",
        Some(SessionProfile::Local(Default::default())),
    );
    assert_eq!(session_tab(&shell, &[&second]), None);
}

/// "splits the terminal on the server the way the pane is split" and "asks for a window of
/// its own without a direction".
#[test]
fn one_more_terminal_is_split_off_or_gets_a_window_of_its_own() {
    let mut state = store();
    let tab = attach(&mut state, SessionServer::Tmux, "1", Some("alice"));
    let wire = |direction| match sibling_request(&tab, direction) {
        Some(KeptRequest::Tmux(action)) => action.to_wire(),
        None => json!(null),
    };
    assert_eq!(
        wire(Some(PaneDirection::Down)),
        json!({ "kind": "tmux", "action": "split", "session": "same-id", "block": "1", "direction": "down" })
    );
    assert_eq!(
        wire(None),
        json!({ "kind": "tmux", "action": "new-window", "session": "same-id" })
    );
    assert_eq!(
        sibling_request(&tab, None).map(|request| request.server()),
        Some(SessionServer::Tmux)
    );

    // A tab that has not attached yet shows no terminal the server has named.
    let host = ListedHost::local();
    let waiting = tmux_profile(&host, &TmuxTarget::default()).expect("a profile");
    let waiting = TerminalTab::fresh("waiting", "pane-test", "tmux", Some(waiting));
    assert_eq!(sibling_request(&waiting, None), None);
    let shell = TerminalTab::fresh(
        "shell",
        "pane-test",
        "zsh",
        Some(SessionProfile::Local(Default::default())),
    );
    assert_eq!(sibling_request(&shell, Some(PaneDirection::Right)), None);
}

/// "is what splitting a … tab opens in the new pane" and "shows why there is none".
#[test]
fn the_new_terminal_opens_with_the_tabs_own_login_and_the_sessions_name() {
    let mut state = store();
    let tab = attach(&mut state, SessionServer::Tmux, "1", Some("alice"));
    let profile = tab.profile.clone().expect("a profile");
    let made = TmuxActionResponse {
        ok: true,
        output: String::new(),
        made: Some(TmuxMade {
            session: "same-id".into(),
            block: Some("7".into()),
            name: None,
        }),
    };
    let sibling = sibling_profile(&profile, &made).expect("a profile");
    let SessionProfile::Ssh(ssh) = &sibling else {
        panic!("an SSH profile");
    };
    assert_eq!(ssh.target, "build-01");
    assert_eq!(ssh.user.as_deref(), Some("alice"));
    let kept = kept_session(Some(&sibling)).expect("a kept terminal");
    assert_eq!(
        (
            kept.kind,
            kept.session.as_deref(),
            kept.block.as_deref(),
            kept.name.as_deref()
        ),
        (
            SessionServer::Tmux,
            Some("same-id"),
            Some("7"),
            Some("work")
        )
    );

    let refused = |ok: bool, output: &str| {
        let answer = TmuxActionResponse {
            ok,
            output: output.into(),
            made: None,
        };
        sibling_profile(&profile, &answer).expect_err("a refusal")
    };
    assert_eq!(
        refused(false, "no space for new pane"),
        "no space for new pane"
    );
    assert_eq!(refused(false, ""), "tmux refused.");
    // An answer without the terminal it made is a refusal too.
    assert_eq!(refused(true, ""), "tmux refused.");
    assert_eq!(refusal(SessionServer::Rex, " "), "Rex refused.");
}

/// "lets one failed reading pass and says after two that the list is not current".
#[test]
fn one_failed_reading_passes_and_the_second_says_so() {
    let mut failed = FailedReadings::default();
    assert_eq!(failed.failed("build", "timed out"), None);
    let link = failed.failed("build", "timed out").expect("a link");
    assert_eq!(link.state, KeptLinkState::Live);
    assert_eq!(
        link.problem.as_deref(),
        Some("The sessions could not be read just now: timed out")
    );
    assert_eq!(failed.failed("other", "timed out"), None);
    failed.read("build");
    assert_eq!(failed.failed("build", "timed out"), None);
}

/// `tendRexHost` for a host nothing is connected to: "keeps the cache offline …", "asks
/// nothing in the background: a login that needs a person waits for them".
#[test]
fn a_host_that_cannot_be_read_says_that_it_is_not_connected() {
    let live = KeptLink::of(KeptLinkState::Live);
    let offline = KeptLink::of(KeptLinkState::Offline);
    let connecting = KeptLink::of(KeptLinkState::Connecting);
    let login = KeptLink {
        state: KeptLinkState::Offline,
        reason: Some(KeptLinkReason::Login),
        problem: None,
    };
    // A login under way is left alone.
    assert_eq!(unreachable_link(Some(&connecting), true, true), None);
    // Not kept current: offline, waiting for a sign-in where the host asks.
    assert_eq!(
        unreachable_link(Some(&live), false, false),
        Some(offline.clone())
    );
    assert_eq!(unreachable_link(None, true, false), Some(login.clone()));
    assert_eq!(unreachable_link(Some(&offline), true, false), None);
    // Kept current: a host that asks waits for the person and says so once.
    assert_eq!(
        unreachable_link(Some(&offline), true, true),
        Some(login.clone())
    );
    assert_eq!(unreachable_link(Some(&login), true, true), None);
    assert_eq!(unreachable_link(Some(&live), false, true), Some(offline));
    // What the last try said stays on screen.
    let unreachable = KeptLink {
        state: KeptLinkState::Offline,
        reason: Some(KeptLinkReason::Unreachable),
        problem: Some("no route to host".into()),
    };
    assert_eq!(unreachable_link(Some(&unreachable), false, true), None);
}

/// "says when the host cannot be reached", "says when the sign-in is turned down", "takes
/// closing the sign-in as the person’s own choice".
#[test]
fn a_login_that_did_not_get_through_says_why() {
    let unreachable = link_after_failed_login(false, false, false, Some("no route to host".into()));
    assert_eq!(unreachable.reason, Some(KeptLinkReason::Unreachable));
    assert_eq!(unreachable.problem.as_deref(), Some("no route to host"));
    let refused = link_after_failed_login(true, false, false, Some("permission denied".into()));
    assert_eq!(refused.reason, Some(KeptLinkReason::Login));
    assert_eq!(refused.problem.as_deref(), Some("permission denied"));
    let closed =
        link_after_failed_login(true, false, true, Some("authentication cancelled".into()));
    assert_eq!(
        (closed.reason, closed.problem),
        (Some(KeptLinkReason::Login), None)
    );
    let given_up = link_after_failed_login(false, false, true, None);
    assert_eq!(
        (given_up.state, given_up.reason),
        (KeptLinkState::Offline, None)
    );
    assert_eq!(
        link_after_failed_login(false, true, true, None).reason,
        Some(KeptLinkReason::Login)
    );
}

/// What a host is read over: this computer itself, a tab's own connection, or nothing.
#[test]
fn a_host_is_read_over_a_connected_tab_that_runs_commands() {
    let mut state = store();
    assert_eq!(
        reading_source(&state.tabs, &ListedHost::local()),
        Some(EnvironmentSource::Local)
    );
    let host = build("alice");
    assert_eq!(reading_source(&state.tabs, &host), None);
    let tab = attach(&mut state, SessionServer::Tmux, "1", Some("alice"));
    assert!(tab_on_host(&tab, &host) && !tab_on_host(&tab, &ListedHost::local()));
    assert_eq!(
        reading_source(&state.tabs, &host),
        Some(EnvironmentSource::ssh("connection-alice"))
    );
    // A session of the computer's own ssh that runs no commands is nothing to read over.
    state.update(
        &tab.id,
        TabPatch {
            system_open_ssh: Some(Some(true)),
            sftp_available: Some(Some(false)),
            ..TabPatch::default()
        },
    );
    assert_eq!(reading_source(&state.tabs, &host), None);
    let other = ListedHost::remote(
        "config:web-01",
        "web-01",
        json!({ "kind": "ssh", "target": "web-01", "useConfig": true }),
    );
    assert_eq!(reading_source(&state.tabs, &other), None);
}

/// "says that a host cannot be reached and tries it again with growing waits", "gives up on
/// a host after many tries until the network changes", "tries unreachable hosts at once when
/// the network may have changed, but not a host tried seconds ago".
#[test]
fn the_background_tries_an_unreachable_host_again_with_growing_waits() {
    assert!(quiet_try_due(None, 0));
    let up = QuietTries::reached(1_000);
    assert!(!quiet_try_due(Some(&up), 1_000 + QUIET_REDIAL_MS - 1));
    assert!(quiet_try_due(Some(&up), 1_000 + QUIET_REDIAL_MS));
    let once = QuietTries::failed(None, 0);
    assert_eq!((once.reached, once.failures), (false, 1));
    assert!(!quiet_try_due(Some(&once), QUIET_RETRY_MS - 1));
    assert!(quiet_try_due(Some(&once), QUIET_RETRY_MS));
    let thrice = QuietTries::failed(Some(QuietTries::failed(Some(once), 0)), 0);
    assert!(!quiet_try_due(Some(&thrice), 4 * QUIET_RETRY_MS - 1));
    assert!(quiet_try_due(Some(&thrice), 4 * QUIET_RETRY_MS));
    let mut many = QuietTries::failed(Some(up), 0);
    assert!(many.reached);
    many.failures = QUIET_RETRY_LIMIT - 1;
    assert!(!quiet_try_due(Some(&many), QUIET_RETRY_MAX_MS - 1));
    assert!(quiet_try_due(Some(&many), QUIET_RETRY_MAX_MS));
    many.failures = QUIET_RETRY_LIMIT;
    assert!(!quiet_try_due(Some(&many), i64::MAX));

    let mut tries = HashMap::from([
        ("gone".to_owned(), many),
        ("recent".to_owned(), QuietTries::failed(None, 100_000)),
        ("up".to_owned(), QuietTries::reached(0)),
    ]);
    retry_unreachable(&mut tries, 100_000 + QUIET_RETRY_MS - 1);
    assert!(quiet_try_due(tries.get("gone"), 100_000 + QUIET_RETRY_MS));
    assert_eq!(tries["gone"].failures, 1);
    assert_eq!(tries["recent"], QuietTries::failed(None, 100_000));
    assert_eq!(tries["up"], QuietTries::reached(0));
}

/// `tabKeptSource`: this computer, the tab's WSL distribution once it is known, or the
/// tab's own connection.
#[test]
fn a_tabs_server_is_asked_where_the_tab_is() {
    let mut state = store();
    let here = attach(&mut state, SessionServer::Tmux, "1", None);
    assert_eq!(tab_kept_source(&here), Some(EnvironmentSource::Local));
    let there = attach(&mut state, SessionServer::Tmux, "2", Some("alice"));
    assert_eq!(
        tab_kept_source(&there),
        Some(EnvironmentSource::ssh("connection-alice"))
    );
    let wsl = |args: &[&str]| -> SessionProfile {
        serde_json::from_value(json!({
            "kind": "local",
            "shell": "wsl.exe",
            "args": args,
            "environment": { "kind": "tmux", "session": "$0", "block": "%0" },
        }))
        .expect("a profile")
    };
    let named = state.open(wsl(&["-d", "Ubuntu"]), "Ubuntu");
    let named = state.tab(&named).expect("the tab").clone();
    assert_eq!(
        tab_kept_source(&named),
        Some(EnvironmentSource::wsl("Ubuntu"))
    );
    // Plain `wsl.exe` is the default distribution, which the server names once the tab is
    // open.
    let default = state.open(wsl(&[]), "WSL");
    let default = state.tab(&default).expect("the tab").clone();
    assert_eq!(tab_kept_source(&default), None);
}
