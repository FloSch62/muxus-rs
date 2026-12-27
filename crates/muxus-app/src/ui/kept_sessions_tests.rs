//! The window with terminals a server keeps (`ui::kept_sessions`), in a headless window with
//! a server's answers stood in: the flows of `tests/unit/client/rex-sessions.test.ts`
//! ("closing attached terminals and session groups", "reading and acting"),
//! `rex-session-tabs.test.ts` ("one more terminal from a tab", "what a session’s server says
//! while a tab shows it") and `rex-host-actions.test.ts` ("reading a listed host", "opening a
//! session from the list", "adding a host by naming it") for a tab of tmux.

// The fixture of the window's tests (`ui/shell_tests.rs` brings it in the same way): a
// second module of one file, which the tests of a file of their own cannot avoid.
#[allow(clippy::duplicate_mod)]
#[path = "../../tests/it/support/mod.rs"]
mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use gpui::{TestAppContext, WindowHandle};
use muxus_app::data_source::{BackendSource, DataSource};
use muxus_app::features::settings::SettingsPrefs;
use muxus_app::features::tmux::plan::tmux_profile;
use muxus_app::features::wsl::WslFeed;
use muxus_app::hosts::sidebar_sessions::{KeptHostsInput, list_kept_hosts};
use muxus_app::session::LinkEvent;
use muxus_app::session::{BoxFuture, SessionLink};
use muxus_app::sidebar::folder_prefs::FolderPrefs;
use muxus_app::state::session_actions::DontAskAgain;
use muxus_app::state::tab_groups::kept_session;
use muxus_app::state::tab_menu::TabMenuAction;
use muxus_app::state::tabs::TabPatch;
use muxus_core::api::WslDistribution;
use muxus_core::protocol::{TerminalProfile, TerminalServerMessage};
use muxus_core::tmux::{SessionLayout, TmuxEnvironment, TmuxMade, TmuxWindow};
use muxus_session::tmux::terminal::TmuxTarget;
use muxus_store::prefs::PrefsState;
use serde_json::{Value, json};
use support::{Fixture, allow_backend_threads, wait_until};

use super::*;
use crate::ui::confirm::{ConfirmEvent, ConfirmRequest};

/// How long the end of a test waits for the fixture's runtime.
const END_OF_A_TEST: Duration = Duration::from_secs(2);

/// The fixture of one test, whose end has a bound of its own. A plain drop of the fixture's
/// runtime waits for its workers without end, and a worker can stand still for good where the
/// runtime ends at the moment the window's reading of this computer's statistics starts. So
/// the runtime is given a moment and then left behind, also where the test panics.
struct Bounded(Option<Fixture>);

impl Bounded {
    fn start() -> Self {
        Self(Some(Fixture::start(|_| {})))
    }
}

impl std::ops::Deref for Bounded {
    type Target = Fixture;

    fn deref(&self) -> &Fixture {
        self.0
            .as_ref()
            .expect("the fixture lives as long as its test")
    }
}

impl Drop for Bounded {
    fn drop(&mut self) {
        let Some(fixture) = self.0.take() else {
            return;
        };
        let Fixture {
            backend,
            server,
            session,
            runtime,
            scratch,
            ..
        } = fixture;
        drop(backend);
        drop(server);
        drop(session);
        runtime.shutdown_timeout(END_OF_A_TEST);
        drop(scratch);
    }
}

/// The window's source in these tests: the fixture's backend for what is stored, and no
/// terminal at all. A tab's session is never started here, whatever the tab stands for (a
/// shell of this computer, a login, a terminal that tmux keeps), so that no test runs a
/// program of the machine it runs on: what a server says is stood in ([`StandIn`]).
struct NoTerminals {
    stored: BackendSource,
    /// How many terminals the window asked for.
    asked: Arc<AtomicUsize>,
}

impl DataSource for NoTerminals {
    fn load_catalog(&self) -> BoxFuture<'static, Result<muxus_app::model::Catalog, String>> {
        self.stored.load_catalog()
    }

    fn open_terminal(&self, _connect: TerminalClientMessage) -> SessionLink {
        self.asked.fetch_add(1, Ordering::SeqCst);
        SessionLink::failed("No terminal starts in a test of kept sessions.")
    }

    fn supports(&self, profile: &TerminalProfile) -> bool {
        self.stored.supports(profile)
    }

    fn load_prefs(&self) -> BoxFuture<'static, Result<Option<PrefsState>, String>> {
        self.stored.load_prefs()
    }

    fn save_prefs(&self, prefs: PrefsState) -> BoxFuture<'static, Result<(), String>> {
        self.stored.save_prefs(prefs)
    }

    fn backend(&self) -> Option<muxus_session::Backend> {
        self.stored.backend()
    }
}

/// A main window on the fixture's backend, as `ui::run` opens one, with a server stood in.
fn kept_window(fx: &Fixture, cx: &mut TestAppContext) -> (WindowHandle<AppShell>, Arc<StandIn>) {
    allow_backend_threads(cx);
    let backend = fx.backend.clone();
    cx.update(|cx| {
        muxus_ui::init(muxus_ui::theme::Mode::Light, cx);
        SettingsPrefs::init(backend.clone(), Default::default(), cx);
        crate::ui::features::install(&backend, cx);
    });
    let backend = fx.backend.clone();
    let server = Arc::new(StandIn::default());
    let stand_in = server.clone();
    let window = cx.add_window(move |window, cx| {
        let source = NoTerminals {
            stored: BackendSource::new(backend),
            asked: Arc::default(),
        };
        let mut shell = AppShell::new(
            Arc::new(source),
            muxus_app::model::Catalog::default(),
            FolderPrefs::default(),
            Default::default(),
            window,
            cx,
        );
        shell.kept.stand_in = Some(stand_in);
        shell.install_window_features(None, window, cx);
        shell
    });
    // What was stored of the hosts is in before anything is remembered.
    wait_until(cx, Duration::from_secs(10), "the stored hosts", |cx| {
        cx.run_until_parked();
        let stored = |shell: &mut AppShell, _: &mut Window, _: &mut Context<AppShell>| {
            shell.kept.stored.is_some()
        };
        window.update(cx, stored).unwrap()
    });
    (window, server)
}

fn build(user: &str) -> ListedHost {
    ListedHost::remote(
        "config:build-01",
        "build-01",
        json!({ "kind": "ssh", "target": "build-01", "useConfig": true, "user": user }),
    )
}

/// A connected tab attached to the terminal `block` of the tmux session "work" (`attach`):
/// on this computer, or as `user` on build-01 over a login of their own. No session is
/// started for it.
fn attach(shell: &mut AppShell, block: &str, user: Option<&str>) -> String {
    let host = user.map_or_else(ListedHost::local, build);
    let target = TmuxTarget {
        session: Some("same-id".into()),
        block: Some(block.into()),
        name: Some("work".into()),
        start_new: false,
    };
    let id = shell
        .tabs
        .open(tmux_profile(&host, &target).unwrap(), "work");
    shell.tabs.update(
        &id,
        TabPatch {
            status: Some(TabStatus::Connected),
            conn_id: Some(user.map(|user| format!("connection-{user}"))),
            ..TabPatch::default()
        },
    );
    still(shell);
    id
}

/// The tabs made so far are no sessions to start: the tests say what they are connected to.
fn still(shell: &mut AppShell) {
    for tab in &mut shell.tabs.tabs {
        tab.connect_on_mount = false;
    }
}

/// Let the window draw, which mounts the terminals of the tabs made so far, and put the tabs
/// that [`attach`] made back to connected: a terminal that mounts without a session marks
/// its tab as closed, once.
fn settle(window: &WindowHandle<AppShell>, cx: &mut TestAppContext) {
    for _ in 0..2 {
        window.update(cx, |_, window, _| window.refresh()).unwrap();
        cx.run_until_parked();
    }
    window
        .update(cx, |shell, _, _| {
            let idle = shell.tabs.tabs.iter().filter(|tab| !tab.connect_on_mount);
            let idle: Vec<String> = idle.map(|tab| tab.id.clone()).collect();
            for id in idle {
                assert!(
                    shell.terminal_of(&id).is_some(),
                    "the terminal of {id} is mounted"
                );
                let connected = TabPatch {
                    status: Some(TabStatus::Connected),
                    ..TabPatch::default()
                };
                shell.tabs.update(&id, connected);
            }
        })
        .unwrap();
    cx.run_until_parked();
}

fn ids(window: &WindowHandle<AppShell>, cx: &mut TestAppContext) -> Vec<String> {
    cx.run_until_parked();
    let ids = |shell: &mut AppShell, _: &mut Window, _: &mut Context<AppShell>| {
        shell.tabs.tabs.iter().map(|tab| tab.id.clone()).collect()
    };
    window.update(cx, ids).unwrap()
}

/// The question about closing a kept terminal's tab, while it is on screen.
fn choice(window: &WindowHandle<AppShell>, cx: &mut TestAppContext) -> Option<TerminalClose> {
    window
        .update(cx, |shell, _, cx| {
            let closing = shell.kept.closing.as_ref();
            closing.map(|(dialog, _, _)| dialog.read(cx).question.clone())
        })
        .unwrap()
}

fn choose(window: &WindowHandle<AppShell>, answer: TerminalCloseAnswer, cx: &mut TestAppContext) {
    window
        .update(cx, |shell, _, cx| {
            let (dialog, _, _) = shell.kept.closing.as_ref().expect("a question on screen");
            dialog.clone().update(cx, |_, cx| cx.emit(answer));
        })
        .unwrap();
    cx.run_until_parked();
}

/// The yes-or-no question on screen: its words, whether it is the short one, and what its
/// tick box is bound to.
fn asked(
    window: &WindowHandle<AppShell>,
    cx: &mut TestAppContext,
) -> Option<(ConfirmRequest, bool, Option<DontAskAgain>)> {
    window
        .update(cx, |shell, _, cx| {
            shell.confirm.as_ref().map(|(dialog, _)| {
                let dialog = dialog.read(cx);
                (
                    dialog.request.clone(),
                    dialog.is_compact(),
                    dialog.dont_ask_again(),
                )
            })
        })
        .unwrap()
}

fn answer(window: &WindowHandle<AppShell>, event: ConfirmEvent, cx: &mut TestAppContext) {
    window
        .update(cx, |shell, _, cx| {
            let (dialog, _) = shell.confirm.as_ref().expect("a question on screen");
            dialog.clone().update(cx, |_, cx| cx.emit(event));
        })
        .unwrap();
    cx.run_until_parked();
}

const YES: ConfirmEvent = ConfirmEvent::Confirmed { checked: false };

fn toast(window: &WindowHandle<AppShell>, cx: &mut TestAppContext) -> Option<(Status, String)> {
    cx.run_until_parked();
    window
        .update(cx, |shell, _, _| {
            let toast = shell.toast.take();
            toast.map(|toast| (toast.status, toast.message.to_string()))
        })
        .unwrap()
}

fn done(output: &str) -> Result<TmuxActionResponse, String> {
    Ok(TmuxActionResponse {
        ok: output.is_empty(),
        output: output.into(),
        made: None,
    })
}

fn made(block: &str) -> Result<TmuxActionResponse, String> {
    Ok(TmuxActionResponse {
        ok: true,
        output: String::new(),
        made: Some(TmuxMade {
            session: "same-id".into(),
            block: Some(block.into()),
            name: None,
        }),
    })
}

fn answers(server: &StandIn, given: impl IntoIterator<Item = Result<TmuxActionResponse, String>>) {
    server.answers.lock().unwrap().extend(given);
}

/// What the server was asked since the last look: over which login, and the request.
fn requests(server: &StandIn) -> Vec<(EnvironmentSource, Value)> {
    std::mem::take(&mut *server.asked.lock().unwrap())
}

fn over(user: &str) -> EnvironmentSource {
    EnvironmentSource::ssh(format!("connection-{user}"))
}

fn press_close(window: &WindowHandle<AppShell>, id: &str, cx: &mut TestAppContext) {
    window
        .update(cx, |shell, window, cx| {
            shell.request_close_tab_terminal(id, window, cx)
        })
        .unwrap();
    cx.run_until_parked();
}

fn set_close(
    window: &WindowHandle<AppShell>,
    action: KeptTabCloseAction,
    confirm: bool,
    cx: &mut TestAppContext,
) {
    window
        .update(cx, |shell, _, _| {
            shell.prefs.kept_tab_close_action = action;
            shell.prefs.confirm_rex_end = confirm;
        })
        .unwrap();
}

/// "offers detach on × for tmux even with end confirmations disabled".
#[gpui::test]
fn the_close_button_asks_whether_to_detach_or_to_end(cx: &mut TestAppContext) {
    let fx = Bounded::start();
    let (window, server) = kept_window(&fx, cx);
    set_close(&window, KeptTabCloseAction::Ask, false, cx);
    let (tab, sibling) = window
        .update(cx, |shell, _, _| {
            (attach(shell, "1", None), attach(shell, "2", None))
        })
        .unwrap();
    settle(&window, cx);
    press_close(&window, &tab, cx);
    let question = choice(&window, cx).expect("a question");
    assert_eq!(question.heading(), "Close “Terminal 1”?");
    assert_eq!(question.session, "tmux session “work” on this computer");
    // Dismissed: the tab stays.
    choose(&window, TerminalCloseAnswer::Dismissed, cx);
    assert!(choice(&window, cx).is_none());
    assert_eq!(ids(&window, cx).len(), 2);
    // Detached: the tab closes, and the server hears nothing.
    press_close(&window, &tab, cx);
    choose(&window, TerminalCloseAnswer::Detach, cx);
    assert_eq!(ids(&window, cx), [sibling]);
    assert!(requests(&server).is_empty());
}

/// "ends only the selected tmux terminal over the exact SSH login".
#[gpui::test]
fn ending_from_the_question_ends_that_terminal_over_its_own_login(cx: &mut TestAppContext) {
    let fx = Bounded::start();
    let (window, server) = kept_window(&fx, cx);
    let (other_login, selected, sibling) = window
        .update(cx, |shell, _, _| {
            let other = attach(shell, "1", Some("bob"));
            (
                other,
                attach(shell, "1", Some("alice")),
                attach(shell, "2", Some("alice")),
            )
        })
        .unwrap();
    settle(&window, cx);
    answers(&server, [done("")]);
    press_close(&window, &selected, cx);
    let question = choice(&window, cx).expect("a question");
    assert!(
        question.session.ends_with("“work” on build-01"),
        "{}",
        question.session
    );
    assert!(requests(&server).is_empty());
    // Choosing End here already confirms it: no second question.
    choose(&window, TerminalCloseAnswer::End, cx);
    assert!(asked(&window, cx).is_none());
    let wire =
        json!({ "kind": "tmux", "action": "close-terminal", "session": "same-id", "block": "1" });
    assert_eq!(requests(&server), [(over("alice"), wire)]);
    assert_eq!(ids(&window, cx), [other_login, sibling]);
}

/// "detaches immediately when selected in settings and still offers an explicit End from
/// the menu" and "keeps the normal terminal confirmation separate from one-click detach".
#[gpui::test]
fn a_detaching_close_button_asks_nothing_and_the_menu_still_ends(cx: &mut TestAppContext) {
    let fx = Bounded::start();
    let (window, server) = kept_window(&fx, cx);
    set_close(&window, KeptTabCloseAction::Detach, true, cx);
    let (tab, other, shell_tab) = window
        .update(cx, |shell, _, _| {
            let (tab, other) = (attach(shell, "1", None), attach(shell, "2", None));
            let plain = shell.tabs.open(
                serde_json::from_value(json!({ "kind": "local" })).unwrap(),
                "zsh",
            );
            let connected = TabPatch {
                status: Some(TabStatus::Connected),
                ..TabPatch::default()
            };
            shell.tabs.update(&plain, connected);
            still(shell);
            (tab, other, plain)
        })
        .unwrap();
    settle(&window, cx);
    press_close(&window, &tab, cx);
    assert!(choice(&window, cx).is_none() && asked(&window, cx).is_none());
    assert_eq!(ids(&window, cx), [other.clone(), shell_tab.clone()]);

    // "End terminal…" of the tab's menu asks first, and No keeps the terminal.
    window
        .update(cx, |shell, window, cx| {
            shell.run_tab_menu_action(&other, TabMenuAction::EndTerminal, window, cx)
        })
        .unwrap();
    let (request, compact, bound) = asked(&window, cx).expect("a question");
    assert_eq!(request.title, "End terminal “Terminal”?");
    assert_eq!(
        request.description.as_deref(),
        Some(
            "This stops the program in this terminal of the tmux session “work” on this computer for everyone. Other terminals keep running."
        )
    );
    assert_eq!(request.confirm_label, "End terminal");
    assert!(request.destructive && compact);
    assert_eq!(request.checkbox.as_deref(), Some("Don’t ask again"));
    assert_eq!(bound, Some(DontAskAgain::EndOnServer));
    answer(&window, ConfirmEvent::Cancelled, cx);
    assert_eq!(ids(&window, cx).len(), 2);

    // A shell that is no kept terminal keeps the window's own question.
    press_close(&window, &shell_tab, cx);
    let (request, _, _) = asked(&window, cx).expect("a question");
    assert_eq!(request.title, "Close this tab?");
    answer(&window, ConfirmEvent::Cancelled, cx);
    assert_eq!(ids(&window, cx).len(), 2);
    assert!(requests(&server).is_empty());
}

/// "respects confirmation settings, a changed connection and server refusal when × means
/// End".
#[gpui::test]
fn an_ending_close_button_asks_first_and_leaves_what_changed_or_was_refused(
    cx: &mut TestAppContext,
) {
    let fx = Bounded::start();
    let (window, server) = kept_window(&fx, cx);
    set_close(&window, KeptTabCloseAction::End, true, cx);
    let tab = window
        .update(cx, |shell, _, _| attach(shell, "1", None))
        .unwrap();
    settle(&window, cx);
    press_close(&window, &tab, cx);
    let (request, _, _) = asked(&window, cx).expect("a question");
    assert_eq!(request.confirm_label, "End terminal");
    assert!(request.destructive);
    answer(&window, ConfirmEvent::Cancelled, cx);
    assert_eq!(ids(&window, cx), std::slice::from_ref(&tab));

    // The terminal ended by itself while the question was open: nothing is asked of the
    // server, and the window says that the tab changed.
    press_close(&window, &tab, cx);
    window
        .update(cx, |shell, _, _| {
            let closed = TabPatch {
                status: Some(TabStatus::Closed),
                ..TabPatch::default()
            };
            shell.tabs.update(&tab, closed);
        })
        .unwrap();
    answer(&window, YES, cx);
    assert_eq!(
        toast(&window, cx),
        Some((Status::Warning, TERMINAL_CHANGED.to_owned()))
    );
    assert_eq!(ids(&window, cx), std::slice::from_ref(&tab));
    // What is left is a tab like any other.
    press_close(&window, &tab, cx);
    assert!(ids(&window, cx).is_empty());
    assert!(requests(&server).is_empty());

    // Without the question, and with a server that refuses: the tab stays.
    set_close(&window, KeptTabCloseAction::End, false, cx);
    let live = window
        .update(cx, |shell, _, _| attach(shell, "1", None))
        .unwrap();
    settle(&window, cx);
    answers(&server, [done("session not found")]);
    press_close(&window, &live, cx);
    assert!(asked(&window, cx).is_none());
    assert_eq!(
        toast(&window, cx),
        Some((Status::Error, "session not found".to_owned()))
    );
    assert_eq!(requests(&server)[0].0, EnvironmentSource::Local);
    assert_eq!(ids(&window, cx), [live]);
}

/// "does not end/detach a replacement block while the dialog is open".
#[gpui::test]
fn a_terminal_that_was_replaced_while_the_question_was_open_is_left(cx: &mut TestAppContext) {
    let fx = Bounded::start();
    let (window, server) = kept_window(&fx, cx);
    for chosen in [TerminalCloseAnswer::End, TerminalCloseAnswer::Detach] {
        let tab = window
            .update(cx, |shell, _, _| attach(shell, "1", None))
            .unwrap();
        settle(&window, cx);
        press_close(&window, &tab, cx);
        window
            .update(cx, |shell, _, _| {
                shell.tabs.set_rex_terminal(&tab, "same-id", "2", None)
            })
            .unwrap();
        choose(&window, chosen, cx);
        assert_eq!(
            toast(&window, cx),
            Some((Status::Warning, TERMINAL_CHANGED.to_owned()))
        );
        assert_eq!(ids(&window, cx), std::slice::from_ref(&tab));
        // Any other close of such a tab only detaches, and asks nothing.
        window
            .update(cx, |shell, window, cx| {
                shell.request_close_tabs(vec![tab.clone()], window, cx)
            })
            .unwrap();
        assert!(ids(&window, cx).is_empty());
    }
    assert!(requests(&server).is_empty());
}

/// "ends a whole tmux group over the selected login only", and the box that stops the
/// question (`confirmEndingOnServer`).
#[gpui::test]
fn a_group_ends_its_session_for_the_tabs_of_that_login(cx: &mut TestAppContext) {
    let fx = Bounded::start();
    let (window, server) = kept_window(&fx, cx);
    let (other_login, other_session, selected) = window
        .update(cx, |shell, _, _| {
            let other_login = attach(shell, "1", Some("bob"));
            let other_session = attach(shell, "3", Some("alice"));
            shell
                .tabs
                .set_rex_terminal(&other_session, "other", "3", None);
            let selected = attach(shell, "1", Some("alice"));
            attach(shell, "2", Some("alice"));
            (other_login, other_session, selected)
        })
        .unwrap();
    settle(&window, cx);
    answers(&server, [done("")]);
    window
        .update(cx, |shell, window, cx| {
            shell.ask_end_group_session(&selected, window, cx)
        })
        .unwrap();
    let (request, compact, bound) = asked(&window, cx).expect("a question");
    assert_eq!(request.title, "End tmux session “work”?");
    assert_eq!(
        request.description.as_deref(),
        Some("All terminals in this session on alice@build-01 will stop for everyone.")
    );
    assert_eq!(request.confirm_label, "End session");
    assert!(request.destructive && compact);
    assert_eq!(bound, Some(DontAskAgain::EndOnServer));
    assert!(requests(&server).is_empty());
    // Yes, with the box ticked: the session ends, and the setting stops the question.
    answer(&window, ConfirmEvent::Confirmed { checked: true }, cx);
    let wire = json!({ "kind": "tmux", "action": "end-session", "session": "same-id" });
    assert_eq!(requests(&server), [(over("alice"), wire)]);
    assert_eq!(ids(&window, cx), [other_login, other_session]);
    let confirm = window
        .update(cx, |shell, _, _| shell.prefs.confirm_rex_end)
        .unwrap();
    assert!(!confirm);
}

/// "leaves the group open on cancel, changed login or server refusal" and "leaves a tab
/// that joined another session while the server was responding".
#[gpui::test]
fn a_group_stays_open_on_no_on_a_changed_login_and_on_a_refusal(cx: &mut TestAppContext) {
    let fx = Bounded::start();
    let (window, server) = kept_window(&fx, cx);
    let (tab, sibling) = window
        .update(cx, |shell, _, _| {
            (
                attach(shell, "1", Some("alice")),
                attach(shell, "2", Some("alice")),
            )
        })
        .unwrap();
    settle(&window, cx);
    let end = |cx: &mut TestAppContext| {
        window
            .update(cx, |shell, window, cx| {
                shell.ask_end_group_session(&tab, window, cx)
            })
            .unwrap();
        cx.run_until_parked();
    };
    end(cx);
    answer(&window, ConfirmEvent::Cancelled, cx);
    end(cx);
    window
        .update(cx, |shell, _, _| {
            let moved = TabPatch {
                conn_id: Some(Some("another-connection".into())),
                ..TabPatch::default()
            };
            shell.tabs.update(&tab, moved);
        })
        .unwrap();
    answer(&window, YES, cx);
    assert_eq!(
        toast(&window, cx),
        Some((Status::Warning, TERMINAL_CHANGED.to_owned()))
    );
    assert!(requests(&server).is_empty());

    set_close(&window, KeptTabCloseAction::Ask, false, cx);
    answers(&server, [done("session not found")]);
    end(cx);
    assert_eq!(
        toast(&window, cx),
        Some((Status::Error, "session not found".to_owned()))
    );
    assert_eq!(requests(&server).len(), 1);
    assert_eq!(ids(&window, cx).len(), 2);

    // The server ends it, and meanwhile one of its tabs went to another session.
    answers(&server, [done("")]);
    window
        .update(cx, |shell, window, cx| {
            shell.ask_end_group_session(&tab, window, cx);
            shell.tabs.set_rex_terminal(&sibling, "other", "2", None);
        })
        .unwrap();
    assert_eq!(ids(&window, cx), [sibling]);
}

fn kept_of(
    window: &WindowHandle<AppShell>,
    id: &str,
    cx: &mut TestAppContext,
) -> (String, String, String) {
    window
        .update(cx, |shell, _, _| {
            let tab = shell.tabs.tab(id).expect("the tab");
            let kept = kept_session(tab.profile.as_ref()).expect("a kept terminal");
            (
                kept.session.unwrap(),
                kept.block.unwrap(),
                tab.pane_id.clone(),
            )
        })
        .unwrap()
}

/// "is what duplicating a Rex tab opens" and "shows why there is none", from the tab's menu
/// and from the keyboard.
#[gpui::test]
fn a_duplicate_is_a_new_terminal_of_the_session(cx: &mut TestAppContext) {
    let fx = Bounded::start();
    let (window, server) = kept_window(&fx, cx);
    let tab = window
        .update(cx, |shell, _, _| attach(shell, "1", Some("alice")))
        .unwrap();
    settle(&window, cx);
    answers(&server, [made("7")]);
    window
        .update(cx, |shell, window, cx| {
            shell.run_tab_menu_action(&tab, TabMenuAction::Duplicate, window, cx)
        })
        .unwrap();
    let open = ids(&window, cx);
    assert_eq!(open.len(), 2);
    let wire = json!({ "kind": "tmux", "action": "new-window", "session": "same-id" });
    assert_eq!(requests(&server), [(over("alice"), wire.clone())]);
    let (session, block, _) = kept_of(&window, &open[1], cx);
    assert_eq!((session.as_str(), block.as_str()), ("same-id", "7"));

    // The shortcut asks the same of the server; a refusal is said and opens nothing.
    answers(&server, [done("no space for new pane")]);
    let ran = window
        .update(cx, |shell, window, cx| {
            shell.tabs.activate(&tab);
            shell.run_command("tab.duplicate", window, cx)
        })
        .unwrap();
    assert!(ran);
    assert_eq!(
        toast(&window, cx),
        Some((Status::Error, "no space for new pane".to_owned()))
    );
    assert_eq!(requests(&server), [(over("alice"), wire)]);
    assert_eq!(ids(&window, cx).len(), 2);

    // A tab without a connection says so.
    window
        .update(cx, |shell, _, cx| {
            let lost = TabPatch {
                conn_id: Some(None),
                ..TabPatch::default()
            };
            shell.tabs.update(&tab, lost);
            shell.duplicate_tab_here(&tab, cx);
        })
        .unwrap();
    assert_eq!(
        toast(&window, cx),
        Some((Status::Error, "The session is not connected.".to_owned()))
    );
    assert!(requests(&server).is_empty());
}

/// "splits the terminal on the server the way the pane is split", "is what splitting a Rex
/// tab opens in the new pane" and "leaves the new pane empty when the server refuses, and
/// when the pane is gone by then": a window whose panes each have a strip.
#[gpui::test]
fn a_split_opens_the_half_the_server_split_off(cx: &mut TestAppContext) {
    let fx = Bounded::start();
    let (window, server) = kept_window(&fx, cx);
    let tab = window
        .update(cx, |shell, _, _| {
            shell.tabs.set_grouped(false);
            shell.prefs.split_inherits_session = true;
            attach(shell, "1", None)
        })
        .unwrap();
    settle(&window, cx);
    let split = |cx: &mut TestAppContext| {
        window
            .update(cx, |shell, window, cx| {
                shell.tabs.activate(&tab);
                assert!(shell.run_command("pane.split.down", window, cx));
                // The pane is there at once, before the server has answered.
                shell.tabs.active_pane_id.clone()
            })
            .unwrap()
    };
    answers(&server, [made("8")]);
    let (_, _, first_pane) = kept_of(&window, &tab, cx);
    let pane = split(cx);
    assert_ne!(pane, first_pane);
    let open = ids(&window, cx);
    assert_eq!(open.len(), 2);
    let wire = json!({ "kind": "tmux", "action": "split", "session": "same-id", "block": "1", "direction": "down" });
    assert_eq!(requests(&server), [(EnvironmentSource::Local, wire)]);
    let (_, block, in_pane) = kept_of(&window, &open[1], cx);
    assert_eq!((block.as_str(), in_pane), ("8", pane));

    // A refusal leaves the new pane empty.
    answers(&server, [done("no space for new pane")]);
    split(cx);
    assert_eq!(
        toast(&window, cx),
        Some((Status::Error, "no space for new pane".to_owned()))
    );
    assert_eq!(ids(&window, cx).len(), 2);

    // A pane that is gone by the time the server answers gets nothing.
    answers(&server, [made("9")]);
    let gone = split(cx);
    window
        .update(cx, |shell, _, _| shell.tabs.close_pane(&gone))
        .unwrap();
    assert_eq!(ids(&window, cx).len(), 2);
    assert_eq!(requests(&server).len(), 2);
}

/// The one shared strip: a split beside a tab, a new tab view and the new tab page's
/// "another terminal of this session" ask the server first (`splitSession`,
/// `splitSessionToTabView`).
#[gpui::test]
fn the_shared_strip_asks_the_server_for_every_copy_of_a_session(cx: &mut TestAppContext) {
    let fx = Bounded::start();
    let (window, server) = kept_window(&fx, cx);
    let tab = window
        .update(cx, |shell, _, _| {
            shell.tabs.set_grouped(true);
            shell.prefs.split_inherits_session = true;
            attach(shell, "1", Some("alice"))
        })
        .unwrap();
    settle(&window, cx);
    answers(&server, [made("4"), made("5"), made("6")]);
    window
        .update(cx, |shell, window, cx| {
            shell.run_tab_menu_action(&tab, TabMenuAction::Split(PaneDirection::Right), window, cx)
        })
        .unwrap();
    assert_eq!(ids(&window, cx).len(), 2);
    window
        .update(cx, |shell, _, cx| shell.split_tab_view_here(Some(&tab), cx))
        .unwrap();
    assert_eq!(ids(&window, cx).len(), 3);
    window
        .update(cx, |shell, _, cx| {
            shell.split_kept_session(tab.clone(), PaneDirection::Down, None, cx)
        })
        .unwrap();
    let open = ids(&window, cx);
    assert_eq!(open.len(), 4);
    let split = |direction: &str| json!({ "kind": "tmux", "action": "split", "session": "same-id", "block": "1", "direction": direction });
    let window_of_its_own = json!({ "kind": "tmux", "action": "new-window", "session": "same-id" });
    assert_eq!(
        requests(&server),
        [
            (over("alice"), split("right")),
            (over("alice"), window_of_its_own),
            (over("alice"), split("down")),
        ]
    );
    let blocks: Vec<String> = open[1..]
        .iter()
        .map(|id| kept_of(&window, id, cx).1)
        .collect();
    assert_eq!(blocks, ["4", "5", "6"]);
    let views = window
        .update(cx, |shell, _, _| shell.tabs.tab_views.len())
        .unwrap();
    assert_eq!(views, 2);
}

fn session(id: &str, label: &str, panes: &[&str]) -> TmuxSession {
    let pane = |own: &&str| TmuxPane {
        id: (*own).to_owned(),
        label: "bash".into(),
        named: None,
        title: None,
        titled: None,
        process: Some("bash".into()),
        cwd: None,
        columns: None,
        rows: None,
        status: None,
    };
    let window = |own: &&str| TmuxWindow {
        id: format!("@{own}"),
        label: "bash".into(),
        named: None,
        focused: None,
        terminals: vec![pane(own)],
        layout: Some(SessionLayout::Terminal {
            terminal: (*own).to_owned(),
        }),
    };
    TmuxSession {
        id: id.into(),
        label: label.into(),
        server: Some(SessionServer::Tmux),
        active_window: panes.first().map(|own| format!("@{own}")),
        windows: panes.iter().map(window).collect(),
    }
}

fn keeps(server: &StandIn, source: EnvironmentSource, sessions: Option<Vec<TmuxSession>>) {
    let reading = TmuxReadingResponse {
        environment: sessions.map(|sessions| TmuxEnvironment {
            version: Some("3.3a".into()),
            sessions,
            unsupported: None,
        }),
        problem: None,
    };
    server.kept.lock().unwrap().insert(source, Ok(reading));
}

fn readings(server: &StandIn) -> usize {
    std::mem::take(&mut *server.read.lock().unwrap()).len()
}

fn read_local(window: &WindowHandle<AppShell>, cx: &mut TestAppContext) {
    window
        .update(cx, |shell, _, cx| {
            shell.refresh_kept(&ListedHost::local(), false, cx).detach()
        })
        .unwrap();
    cx.run_until_parked();
}

fn link(window: &WindowHandle<AppShell>, key: &str, cx: &mut TestAppContext) -> Option<KeptLink> {
    window
        .update(cx, |_, _, cx| kept_hosts(cx).links.get(key).cloned())
        .unwrap()
}

/// "reads … and puts it in place of the last reading", "lets one failed reading pass and
/// says after two that the list is not current", and the list kept between runs.
#[gpui::test]
fn what_this_computer_keeps_is_read_listed_and_stored(cx: &mut TestAppContext) {
    let fx = Bounded::start();
    let (window, server) = kept_window(&fx, cx);
    keeps(
        &server,
        EnvironmentSource::Local,
        Some(vec![session("$0", "deploy", &["%0"])]),
    );
    read_local(&window, cx);
    let listed = window
        .update(cx, |shell, _, cx| {
            let records = shell.kept_host_records(cx);
            let labels = |record: &muxus_app::features::tmux::records::TmuxHostRecord| {
                let sessions = record.tmux_sessions();
                (
                    record.key.clone(),
                    sessions
                        .iter()
                        .map(|session| session.label.clone())
                        .collect::<Vec<_>>(),
                )
            };
            records.iter().map(labels).collect::<Vec<_>>()
        })
        .unwrap();
    assert_eq!(listed, [("local".to_owned(), vec!["deploy".to_owned()])]);
    assert_eq!(
        link(&window, "local", cx),
        Some(KeptLink::of(KeptLinkState::Live))
    );

    // The list is written to the client state, where the next run finds it.
    let backend = fx.backend.clone();
    wait_until(cx, Duration::from_secs(10), "the stored list", |cx| {
        cx.run_until_parked();
        let item = fx
            .runtime
            .block_on(backend.client_state_item(HOSTS_STORAGE_NAME));
        item.ok()
            .flatten()
            .is_some_and(|item| item.contains("deploy"))
    });

    // One failed reading passes; the second says that the list is not current.
    server
        .kept
        .lock()
        .unwrap()
        .insert(EnvironmentSource::Local, Err("timed out".into()));
    read_local(&window, cx);
    assert_eq!(
        link(&window, "local", cx).and_then(|link| link.problem),
        None
    );
    read_local(&window, cx);
    assert_eq!(
        link(&window, "local", cx)
            .and_then(|link| link.problem)
            .as_deref(),
        Some("The sessions could not be read just now: timed out")
    );
    // A tmux that was there and cannot be read keeps what it was known to have.
    let problem = TmuxReadingResponse {
        environment: None,
        problem: Some("server exited".into()),
    };
    server
        .kept
        .lock()
        .unwrap()
        .insert(EnvironmentSource::Local, Ok(problem));
    read_local(&window, cx);
    assert_eq!(
        link(&window, "local", cx)
            .and_then(|link| link.problem)
            .as_deref(),
        Some("tmux: server exited")
    );
    let kept = window
        .update(cx, |shell, _, cx| shell.kept_host_records(cx).len())
        .unwrap();
    assert_eq!(kept, 1);
    assert_eq!(readings(&server), 4);
}

/// "reads the host once for news that comes in a burst, and once more for what came
/// meanwhile", and the host is read again after something was ended on it.
#[gpui::test]
fn a_servers_news_and_an_ending_read_the_host_again(cx: &mut TestAppContext) {
    let fx = Bounded::start();
    let (window, server) = kept_window(&fx, cx);
    keeps(
        &server,
        EnvironmentSource::Local,
        Some(vec![session("same-id", "work", &["1", "2"])]),
    );
    read_local(&window, cx);
    let tab = window
        .update(cx, |shell, _, _| attach(shell, "1", None))
        .unwrap();
    settle(&window, cx);
    assert_eq!(readings(&server), 1);
    let news = |cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, cx| {
                let host = shell.kept_news_host(&tab, cx).expect("the tab's host");
                shell.read_kept_for_news(&host, cx);
            })
            .unwrap();
        cx.run_until_parked();
    };
    news(cx);
    news(cx);
    news(cx);
    assert_eq!(readings(&server), 1);
    cx.executor()
        .advance_clock(Duration::from_millis(NEWS_READ_MS));
    cx.run_until_parked();
    assert_eq!(readings(&server), 1);
    cx.executor()
        .advance_clock(Duration::from_millis(NEWS_READ_MS));
    cx.run_until_parked();
    assert_eq!(readings(&server), 0);

    // A session renamed on the server: the reading names its tabs.
    keeps(
        &server,
        EnvironmentSource::Local,
        Some(vec![session("same-id", "release", &["1", "2"])]),
    );
    read_local(&window, cx);
    let name = window
        .update(cx, |shell, _, _| {
            kept_session(shell.tabs.tab(&tab).unwrap().profile.as_ref())
                .unwrap()
                .name
        })
        .unwrap();
    assert_eq!(name.as_deref(), Some("release"));
    readings(&server);

    // Ending the terminal reads the host again without waiting for the next look.
    set_close(&window, KeptTabCloseAction::End, false, cx);
    answers(&server, [done("")]);
    press_close(&window, &tab, cx);
    assert!(ids(&window, cx).is_empty());
    assert_eq!(readings(&server), 1);
}

/// "opens at once from a list that is current", "shows the tabs a session already has
/// without connecting", "says that a session has ended instead of starting one under its
/// name" and "says that a terminal was closed in the meantime".
#[gpui::test]
fn a_listed_session_opens_as_it_is_now(cx: &mut TestAppContext) {
    let fx = Bounded::start();
    let (window, server) = kept_window(&fx, cx);
    let work = session("$1", "work", &["%1", "%2"]);
    keeps(&server, EnvironmentSource::Local, Some(vec![work.clone()]));
    read_local(&window, cx);
    let local = ListedHost::local();
    let open = |pane: Option<usize>, cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, cx| {
                let panes: Vec<TmuxPane> = work.terminals().cloned().collect();
                shell.open_listed_kept(&local, &work, pane.map(|at| &panes[at]), cx);
            })
            .unwrap();
        ids(&window, cx)
    };
    // One terminal of it, then the whole session: the tab that is there is not opened twice.
    let one = open(Some(1), cx);
    assert_eq!(one.len(), 1);
    assert_eq!(kept_of(&window, &one[0], cx).1, "%2");
    let all = open(None, cx);
    assert_eq!(all.len(), 2);
    assert_eq!(open(Some(1), cx).len(), 2);
    assert!(requests(&server).is_empty());

    // On a host nothing is connected to the list is what was last read: this computer is
    // always read, so make the list stale the way a dropped link does.
    window
        .update(cx, |shell, window, cx| {
            let ids: Vec<String> = shell.tabs.tabs.iter().map(|tab| tab.id.clone()).collect();
            shell.request_close_tabs(ids, window, cx);
            kept_hosts(cx).set_link("local", KeptLink::of(KeptLinkState::Offline));
        })
        .unwrap();
    assert!(ids(&window, cx).is_empty());
    keeps(
        &server,
        EnvironmentSource::Local,
        Some(vec![session("$1", "work", &["%1"])]),
    );
    assert!(open(Some(1), cx).is_empty());
    assert_eq!(
        toast(&window, cx),
        Some((
            Status::Info,
            "That terminal of work has been closed.".to_owned()
        ))
    );
    window
        .update(cx, |_, _, cx| {
            kept_hosts(cx).set_link("local", KeptLink::of(KeptLinkState::Offline))
        })
        .unwrap();
    keeps(&server, EnvironmentSource::Local, Some(Vec::new()));
    assert!(open(None, cx).is_empty());
    assert_eq!(
        toast(&window, cx),
        Some((
            Status::Info,
            "work no longer runs on This computer.".to_owned()
        ))
    );
}

/// What a host's menu asks: "Look for Rex and tmux sessions" ("says that this computer has
/// neither Rex nor tmux, and lists nothing", "brings back a host that was taken out of the
/// sidebar, unfolded"), "New tmux session…" ("opens the session it started"), "Connect in
/// tmux session", hiding and monitoring.
#[gpui::test]
fn a_hosts_menu_reaches_what_keeps_sessions_on_it(cx: &mut TestAppContext) {
    let fx = Bounded::start();
    let (window, server) = kept_window(&fx, cx);
    let ask = |ask: KeptAsk, cx: &mut TestAppContext| {
        window
            .update(cx, |shell, window, cx| {
                shell.on_kept_ask("local", ask, window, cx)
            })
            .unwrap();
        cx.run_until_parked();
    };
    keeps(&server, EnvironmentSource::Local, None);
    ask(KeptAsk::Look, cx);
    assert_eq!(
        toast(&window, cx),
        Some((
            Status::Info,
            "Neither Rex nor tmux is installed on this computer.".to_owned()
        ))
    );
    keeps(&server, EnvironmentSource::Local, Some(Vec::new()));
    ask(KeptAsk::Look, cx);
    assert_eq!(
        toast(&window, cx),
        Some((
            Status::Info,
            "tmux keeps no session on this computer, and Rex is not installed there.".to_owned()
        ))
    );
    keeps(
        &server,
        EnvironmentSource::Local,
        Some(vec![session("$0", "deploy", &["%0"])]),
    );
    ask(KeptAsk::Look, cx);
    assert_eq!(toast(&window, cx), None);
    let flags = |cx: &mut TestAppContext| {
        window
            .update(cx, |_, _, cx| {
                let record = kept_hosts(cx)
                    .hosts
                    .get("local")
                    .cloned()
                    .expect("a record");
                (record.hidden == Some(true), record.monitors())
            })
            .unwrap()
    };
    ask(KeptAsk::Hide(true), cx);
    ask(KeptAsk::Monitor(true), cx);
    assert_eq!(flags(cx), (true, true));
    // Looking again brings the host back into the lists.
    ask(KeptAsk::Look, cx);
    ask(KeptAsk::Monitor(false), cx);
    assert_eq!(flags(cx), (false, false));

    // "New tmux session…": the name is asked for, tmux starts it, and its tab opens.
    ask(KeptAsk::NewSession(SessionServer::Tmux), cx);
    let made = TmuxActionResponse {
        ok: true,
        output: String::new(),
        made: Some(TmuxMade {
            session: "$5".into(),
            block: Some("%9".into()),
            name: Some("notes".into()),
        }),
    };
    answers(&server, [Ok(made)]);
    window
        .update(cx, |shell, _, cx| {
            let (dialog, _, _) = shell.kept.naming.as_ref().expect("the name is asked for");
            let named = TmuxAnswer::NewSession {
                name: Some("notes".into()),
            };
            dialog.clone().update(cx, |_, cx| cx.emit(named));
        })
        .unwrap();
    let open = ids(&window, cx);
    assert_eq!(open.len(), 1);
    let wire = json!({ "kind": "tmux", "action": "new-session", "name": "notes" });
    assert_eq!(requests(&server), [(EnvironmentSource::Local, wire)]);
    assert_eq!(kept_of(&window, &open[0], cx).1, "%9");
    let title = window
        .update(cx, |shell, _, _| shell.tabs.tabs[0].title.clone())
        .unwrap();
    assert_eq!(title, "notes");

    // "Connect in tmux session": a tab straight into the server's first session.
    ask(KeptAsk::Connect(SessionServer::Tmux), cx);
    let open = ids(&window, cx);
    assert_eq!(open.len(), 2);
    let straight = window
        .update(cx, |shell, _, _| {
            let tab = shell.tabs.tab(&open[1]).unwrap();
            let kept = kept_session(tab.profile.as_ref()).expect("a kept terminal");
            (tab.title.clone(), kept.session, kept.start_new)
        })
        .unwrap();
    assert_eq!(straight, ("tmux".to_owned(), None, false));
}

/// No test of the window reaches a real server: a terminal that a server keeps never
/// starts, whatever source the window has, and a window whose test stood nothing in has
/// its requests refused instead of sent to the backend.
#[gpui::test]
fn a_test_of_the_window_reaches_no_real_server(cx: &mut TestAppContext) {
    /// A source that must not be asked for a terminal.
    struct Untouched;
    impl DataSource for Untouched {
        fn load_catalog(&self) -> BoxFuture<'static, Result<muxus_app::model::Catalog, String>> {
            Box::pin(async { Ok(muxus_app::model::Catalog::default()) })
        }
        fn open_terminal(&self, _connect: TerminalClientMessage) -> SessionLink {
            panic!("a terminal that a server keeps was started in a test")
        }
        fn supports(&self, _profile: &TerminalProfile) -> bool {
            true
        }
    }
    let connect = |profile: SessionProfile| {
        let profile = match profile {
            SessionProfile::Local(local) => TerminalProfile::Local(local),
            SessionProfile::Ssh(ssh) => TerminalProfile::Ssh(ssh),
            _ => unreachable!("a terminal's profile"),
        };
        TerminalClientMessage::Connect {
            profile,
            fresh_transport: None,
            title: None,
            cwd: None,
            cols: 80,
            rows: 24,
            logging: None,
            unattended: None,
        }
    };
    let new_session = TmuxTarget {
        start_new: true,
        ..TmuxTarget::default()
    };
    let attached = TmuxTarget {
        session: Some("$1".into()),
        block: Some("%1".into()),
        name: Some("work".into()),
        start_new: false,
    };
    for host in [ListedHost::local(), build("alice")] {
        for target in [&new_session, &attached, &TmuxTarget::default()] {
            let profile = tmux_profile(&host, target).expect("a profile");
            let mut link = start_session(&Untouched, connect(profile));
            // It failed to start, and says why.
            let said = match link.reader.try_next_event() {
                Some(LinkEvent::Message(message)) => match *message {
                    TerminalServerMessage::Exit { message, .. } => message,
                    _ => None,
                },
                _ => None,
            };
            assert_eq!(said.as_deref(), Some(KEPT_TERMINAL_IN_A_TEST));
        }
    }

    // A window without answers of its own: every request is refused, none is sent on.
    let fx = Bounded::start();
    let (window, server) = kept_window(&fx, cx);
    let tab = window
        .update(cx, |shell, _, _| {
            shell.kept.stand_in = None;
            attach(shell, "1", None)
        })
        .unwrap();
    settle(&window, cx);
    set_close(&window, KeptTabCloseAction::End, false, cx);
    press_close(&window, &tab, cx);
    assert_eq!(
        toast(&window, cx),
        Some((
            Status::Error,
            "no answer stands in for this request".to_owned()
        ))
    );
    assert_eq!(ids(&window, cx), [tab]);
    assert!(requests(&server).is_empty());
}

fn set_new_terminals(
    window: &WindowHandle<AppShell>,
    kind: NewTerminalKind,
    cx: &mut TestAppContext,
) {
    window
        .update(cx, |shell, _, cx| {
            shell.prefs.new_terminals = kind;
            shell.prefs_changed(cx);
        })
        .unwrap();
    cx.run_until_parked();
}

fn kept_now(
    window: &WindowHandle<AppShell>,
    cx: &mut TestAppContext,
) -> Vec<Option<(Option<String>, bool)>> {
    cx.run_until_parked();
    window
        .update(cx, |shell, _, _| {
            let kept = |tab: &TerminalTab| {
                kept_session(tab.profile.as_ref()).map(|kept| (kept.session, kept.start_new))
            };
            shell.tabs.tabs.iter().map(kept).collect()
        })
        .unwrap()
}

/// The + of a row (`NewOnHost.tsx`, `openLocalTerminal`, `connectManagedHost`): a terminal
/// of the kind new terminals are set to be where that server was found, an ordinary one
/// where it was not, and an ordinary one whatever they are set to be when the row beside
/// "New tmux session…" asks for it.
#[gpui::test]
fn the_plus_of_a_row_opens_the_kind_new_terminals_are_set_to_be(cx: &mut TestAppContext) {
    let fx = Bounded::start();
    let (window, server) = kept_window(&fx, cx);
    let new = |plain: bool, cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, cx| {
                // Each of these is a click of its own, not the burst that opens one tab.
                shell.launch_guard = Default::default();
                shell.new_on_host(None, plain, cx)
            })
            .unwrap();
        kept_now(&window, cx)
    };
    // tmux was not found here yet: an ordinary terminal, whatever new terminals are.
    set_new_terminals(&window, NewTerminalKind::Tmux, cx);
    assert_eq!(new(false, cx), [None]);
    keeps(&server, EnvironmentSource::Local, Some(Vec::new()));
    read_local(&window, cx);
    // Found: a session of its own, which tmux starts for the tab and names.
    assert_eq!(new(false, cx), [None, Some((None, true))]);
    let title = window
        .update(cx, |shell, _, _| shell.tabs.tabs[1].title.clone())
        .unwrap();
    assert_eq!(title, "Local");
    // The plain row, and every kind that is not tmux.
    assert_eq!(new(true, cx)[2..], [None]);
    let kinds = [
        NewTerminalKind::Normal,
        NewTerminalKind::Ask,
        NewTerminalKind::Rex,
    ];
    for (at, kind) in kinds.into_iter().enumerate() {
        set_new_terminals(&window, kind, cx);
        let open = new(false, cx);
        assert_eq!((open.len(), open.last()), (4 + at, Some(&None)), "{kind:?}");
    }
    // Nothing was asked of the server: the tab's own connection starts the session.
    assert!(requests(&server).is_empty());
}

/// The menu of the + where new terminals are asked for: its rows and words, and what each
/// row asks of the window.
#[gpui::test]
fn the_menu_of_the_plus_offers_an_ordinary_terminal_or_a_session(cx: &mut TestAppContext) {
    use crate::ui::sidebar::{SidebarAction, SidebarEvent};
    use crate::ui::sidebar_menus::{MenuCommand, MenuRow, new_on_host_menu_rows};
    use muxus_app::sidebar::open_host::{OpenableHost, typed_host};

    let typed = typed_host("alice@build-01");
    let servers = [SessionServer::Rex, SessionServer::Tmux];
    let rows = new_on_host_menu_rows(
        "New session",
        Some(&typed),
        "target:alice@build-01",
        &servers,
    );
    let read = |row: &MenuRow| match row {
        MenuRow::Item(entry) => {
            let MenuCommand::Emit(SidebarEvent::Action(action)) = &entry.command else {
                panic!("a row that asks the window");
            };
            assert!(entry.icon.is_none() && !entry.disabled && !entry.destructive);
            (entry.label.clone(), action.clone())
        }
        _ => panic!("a row"),
    };
    let rows: Vec<(String, SidebarAction)> = rows.iter().map(read).collect();
    let labels: Vec<&str> = rows.iter().map(|(label, _)| label.as_str()).collect();
    assert_eq!(
        labels,
        ["New session", "New Rex session…", "New tmux session…"]
    );
    assert!(matches!(
        &rows[0].1,
        SidebarAction::NewOnHost { host: Some(OpenableHost::Typed(target)), plain: true }
            if target == "alice@build-01"
    ));
    assert!(matches!(
        &rows[2].1,
        SidebarAction::KeptSessions { key, ask: KeptAsk::NewSession(SessionServer::Tmux) }
            if key == "target:alice@build-01"
    ));
    // This computer: its ordinary terminal is called a terminal.
    let local = new_on_host_menu_rows("New terminal", None, "local", &[SessionServer::Tmux]);
    let local: Vec<String> = local.iter().map(|row| read(row).0).collect();
    assert_eq!(local, ["New terminal", "New tmux session…"]);

    // The row of the menu asks for the name, and tmux starts the session under it.
    let fx = Bounded::start();
    let (window, server) = kept_window(&fx, cx);
    keeps(&server, EnvironmentSource::Local, Some(Vec::new()));
    read_local(&window, cx);
    let ask = SidebarAction::KeptSessions {
        key: "local".into(),
        ask: KeptAsk::NewSession(SessionServer::Tmux),
    };
    window
        .update(cx, |shell, window, cx| {
            shell.on_sidebar_action(&ask, window, cx)
        })
        .unwrap();
    let asked = window
        .update(cx, |shell, _, _| shell.kept.naming.is_some())
        .unwrap();
    assert!(asked);
    assert!(requests(&server).is_empty());
}

/// The distributions of a computer with WSL as they were just listed, each running or not,
/// handed to the list every view of them reads.
fn distributions(
    window: &WindowHandle<AppShell>,
    listed: &[(&str, bool)],
    cx: &mut TestAppContext,
) {
    let listed: Vec<WslDistribution> = listed
        .iter()
        .map(|(name, running)| WslDistribution {
            name: (*name).to_owned(),
            is_default: false,
            running: Some(*running),
            kept: None,
            sessions: None,
            icon: None,
        })
        .collect();
    window
        .update(cx, |shell, _, cx| match WslFeed::global(cx) {
            Some(feed) => feed.update(cx, |feed, cx| feed.publish(listed, cx)),
            None => {
                shell
                    .sidebar
                    .update(cx, |sidebar, cx| sidebar.set_wsl_distributions(listed, cx));
                shell.follow_wsl(cx);
            }
        })
        .unwrap();
    cx.run_until_parked();
}

/// What the rows list beneath them: each host's key with the labels of its sessions.
fn listed_beneath(
    window: &WindowHandle<AppShell>,
    cx: &mut TestAppContext,
) -> Vec<(String, Vec<String>)> {
    window
        .update(cx, |shell, _, cx| {
            let hosts = shell.kept_rows(cx);
            let kept = kept_hosts(cx);
            let listings = list_kept_hosts(KeptHostsInput {
                order: &kept.order,
                records: &kept.hosts,
                links: &kept.links,
                hosts: &hosts,
                local: &ListedHost::local(),
                config_ready: true,
                saved_ready: true,
            });
            let beneath = |listing: &muxus_app::hosts::sidebar_sessions::KeptListing| {
                let sessions = listing.record.tmux_sessions();
                let labels = sessions.iter().map(|session| session.label.clone());
                (listing.host.key.clone(), labels.collect())
            };
            listings.iter().map(beneath).collect()
        })
        .unwrap()
}

/// The distributions were asked for again, and the answer is in: here that of a computer
/// without WSL, which takes the rows of the distributions away.
fn listed_again(cx: &mut TestAppContext) {
    wait_until(cx, Duration::from_secs(10), "the list read again", |cx| {
        cx.run_until_parked();
        cx.update(|cx| {
            WslFeed::global(cx).is_none_or(|feed| feed.read(cx).distributions().is_empty())
        })
    });
}

fn in_wsl(distribution: &str) -> EnvironmentSource {
    EnvironmentSource::wsl(distribution)
}

fn sources_read(server: &StandIn) -> Vec<EnvironmentSource> {
    std::mem::take(&mut *server.read.lock().unwrap())
}

/// A WSL distribution listed as a host (`environmentSource`, `refreshRex`, `tendRexHost`
/// and the WSL effect of `useEnvironmentDiscovery`): what it keeps is read through WSL
/// when it is first seen to run and listed beneath its row; one that is stopped is never
/// started to look into it, and what it kept is gone with it.
#[gpui::test]
fn what_a_distribution_keeps_is_read_while_it_runs_and_gone_when_it_stops(cx: &mut TestAppContext) {
    let fx = Bounded::start();
    let (window, server) = kept_window(&fx, cx);
    window
        .update(cx, |shell, _, _| shell.prefs.discover_environments = false)
        .unwrap();
    keeps(
        &server,
        in_wsl("Ubuntu"),
        Some(vec![session("$0", "deploy", &["%0"])]),
    );
    keeps(
        &server,
        in_wsl("Debian"),
        Some(vec![session("$0", "never read", &["%0"])]),
    );
    distributions(&window, &[("Ubuntu", true), ("Debian", false)], cx);
    assert_eq!(sources_read(&server), [in_wsl("Ubuntu")]);
    let deploy = [("wsl:ubuntu".to_owned(), vec!["deploy".to_owned()])];
    assert_eq!(listed_beneath(&window, cx), deploy);
    assert_eq!(
        link(&window, "wsl:ubuntu", cx),
        Some(KeptLink::of(KeptLinkState::Live))
    );

    // A look at the rows reads the one that runs again, and starts no other.
    window
        .update(cx, |shell, _, cx| {
            let rows = shell.kept_rows(cx);
            for key in ["wsl:ubuntu", "wsl:debian"] {
                shell.tend_kept_host(&rows[key], cx);
            }
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(sources_read(&server), [in_wsl("Ubuntu")]);

    // It stopped since it was last listed: the reading is refused (409), what it kept went
    // with it, and the distributions are listed again.
    let stopped = window
        .update(cx, |shell, _, cx| {
            let host = shell.kept_rows(cx)["wsl:ubuntu"].clone();
            let refused = ReadingFailed {
                said: "The distribution is stopped.".into(),
                status: Some(409),
            };
            shell.kept_was_read(&host, &in_wsl("Ubuntu"), Err(refused), cx);
            let kept = kept_hosts(cx);
            let sessions = kept.hosts["wsl:ubuntu"].tmux_sessions().len();
            (sessions, kept.links.get("wsl:ubuntu").cloned())
        })
        .unwrap();
    assert_eq!(stopped, (0, Some(KeptLink::of(KeptLinkState::Offline))));
    listed_again(cx);
    assert_eq!(listed_beneath(&window, cx), []);

    // Listed as stopped, it is not asked at all; running again, it is read at once.
    distributions(&window, &[("Ubuntu", false), ("Debian", false)], cx);
    window
        .update(cx, |shell, _, cx| {
            let host = shell.kept_rows(cx)["wsl:ubuntu"].clone();
            shell.refresh_kept(&host, false, cx).detach()
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(sources_read(&server), []);
    distributions(&window, &[("Ubuntu", true), ("Debian", false)], cx);
    assert_eq!(sources_read(&server), [in_wsl("Ubuntu")]);
    assert_eq!(listed_beneath(&window, cx), deploy);
}

/// `rexSource` and `performKeptAction`: a distribution that is stopped is started by what
/// is asked of it, what its tmux made opens as a shell of the distribution, and it is read
/// as running from there on.
#[gpui::test]
fn a_distribution_is_started_by_what_is_asked_of_it(cx: &mut TestAppContext) {
    let fx = Bounded::start();
    let (window, server) = kept_window(&fx, cx);
    window
        .update(cx, |shell, _, _| shell.prefs.discover_environments = false)
        .unwrap();
    distributions(&window, &[("Debian", false)], cx);
    keeps(
        &server,
        in_wsl("Debian"),
        Some(vec![session("$1", "lab", &["%3"])]),
    );
    answers(&server, [made("%3")]);
    window
        .update(cx, |shell, _, cx| {
            let host = shell.kept_rows(cx)["wsl:debian"].clone();
            shell.kept_act(&host, new_session(Some("lab")), cx)
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(requests(&server)[0].0, in_wsl("Debian"));
    let opened = window
        .update(cx, |shell, _, _| {
            let tab = shell.tabs.tabs.last().expect("a tab");
            let Some(SessionProfile::Local(local)) = &tab.profile else {
                panic!("a shell of this computer");
            };
            let kept = kept_session(tab.profile.as_ref()).expect("a kept terminal");
            (local.shell.clone(), local.args.clone(), kept.block)
        })
        .unwrap();
    let launch = vec!["-d".to_owned(), "Debian".to_owned()];
    assert_eq!(
        opened,
        (Some("wsl.exe".into()), Some(launch), Some("%3".into()))
    );
    // Read at once, although the list still said that it is stopped, and the distributions
    // are listed again: as running, what it keeps is beneath its row.
    assert_eq!(sources_read(&server), [in_wsl("Debian")]);
    listed_again(cx);
    distributions(&window, &[("Debian", true)], cx);
    assert_eq!(
        listed_beneath(&window, cx),
        [("wsl:debian".to_owned(), vec!["lab".to_owned()])]
    );
}

/// `localShellSession`: the + of a distribution, a click that opens it and the shell that
/// stands for it start a session of its own on the server new terminals are kept by
/// there, and the plain shell where that is asked for or no such server was found.
#[gpui::test]
fn a_distribution_opens_as_the_kind_new_terminals_are_set_to_be(cx: &mut TestAppContext) {
    let fx = Bounded::start();
    let (window, server) = kept_window(&fx, cx);
    window
        .update(cx, |shell, _, _| shell.prefs.discover_environments = false)
        .unwrap();
    distributions(&window, &[("Ubuntu", true)], cx);
    set_new_terminals(&window, NewTerminalKind::Tmux, cx);
    let open = |plain: bool, cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, cx| {
                shell.launch_guard = Default::default();
                let hosts = shell.sidebar.read(cx).wsl_listing().hosts.clone();
                let host = OpenableHost::Saved(hosts[0].clone());
                shell.new_on_host(Some(&host), plain, cx);
                let tab = shell.tabs.tabs.last().expect("a tab");
                let Some(SessionProfile::Local(local)) = &tab.profile else {
                    panic!("a shell of this computer");
                };
                let kept = kept_session(tab.profile.as_ref()).map(|kept| kept.start_new);
                (
                    local.shell.clone(),
                    local.args.clone(),
                    kept,
                    tab.title.clone(),
                )
            })
            .unwrap()
    };
    let launch = Some(vec!["-d".to_owned(), "Ubuntu".to_owned()]);
    // tmux was not found in it: the shell that enters it, in its home folder.
    let (shell, args, kept, title) = open(false, cx);
    let entered = args.unwrap_or_default();
    assert_eq!((shell.as_deref(), kept), (Some("wsl.exe"), None));
    assert_eq!(entered, ["-d", "Ubuntu", "--cd", "~"]);
    assert_eq!(title, "Ubuntu");
    // Found: a session of its own in the distribution.
    keeps(&server, in_wsl("Ubuntu"), Some(Vec::new()));
    window
        .update(cx, |shell, _, cx| {
            let host = shell.kept_rows(cx)["wsl:ubuntu"].clone();
            shell.refresh_kept(&host, false, cx).detach()
        })
        .unwrap();
    cx.run_until_parked();
    let (shell, args, kept, title) = open(false, cx);
    assert_eq!(
        (shell.as_deref(), &args, kept),
        (Some("wsl.exe"), &launch, Some(true))
    );
    assert_eq!(title, "Ubuntu");
    // The plain row beside it.
    let (_, args, kept, _) = open(true, cx);
    assert_eq!((args.unwrap_or_default(), kept), (entered, None));
    assert!(requests(&server).is_empty());
}
