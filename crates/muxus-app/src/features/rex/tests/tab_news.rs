//! The cases of `tests/unit/client/rex-session-tabs.test.ts` about what a session's server
//! says while a tab shows it (`rexTabNews`).

use gpui::TestAppContext;
use muxus_core::rex::RexSession;
use serde_json::json;

use super::fixtures::{build, local, session, single, single_json, with, work};
use super::lab::{Lab, reading};
use super::session_tabs::{kept, rename, rex, target_of};
use crate::features::rex::tabs::{open_rex_session, open_rex_terminal};

fn renamed(label: &str) -> RexSession {
    session(with(single_json(), json!({ "label": label })))
}

fn news(lab: &Lab, cx: &mut TestAppContext, tab: &str, name: Option<&str>) {
    lab.hub(cx, |hub, cx| hub.rex_tab_news(tab, name, cx));
}

fn target(lab: &Lab, id: &str) -> serde_json::Value {
    target_of(&lab.window.tabs.borrow(), id)
}

#[gpui::test]
fn renames_the_tab_at_once_when_a_program_renames_its_session_and_reads_the_host_again(
    cx: &mut TestAppContext,
) {
    let lab = Lab::new(cx);
    lab.listed(cx, &local(), vec![single()]);
    lab.tabs(cx, |tabs| open_rex_session(tabs, &local(), &single()));
    let id = lab.tab_list()[0].id.clone();
    assert_eq!(lab.titles(), ["deploys"]);
    lab.api
        .read("local", reading(vec![renamed("fix-login-redirect")]));
    let (answer, held) = async_channel::bounded::<()>(1);
    *lab.api.held.borrow_mut() = Some(held);
    news(&lab, cx, &id, Some("fix-login-redirect"));
    // The tab asks for the session by its new name before anything was read.
    let asks = target(&lab, &id);
    assert_eq!(asks["session"], "session:one");
    assert_eq!(asks["name"], "fix-login-redirect");
    answer.close();
    cx.run_until_parked();
    assert_eq!(*lab.api.reads.borrow(), [("local".to_owned(), false)]);
    assert_eq!(lab.titles(), ["fix-login-redirect"]);
    assert_eq!(lab.labels(cx, &local()), ["fix-login-redirect"]);
}

#[gpui::test]
fn keeps_a_title_the_person_typed_and_still_knows_the_new_name(cx: &mut TestAppContext) {
    let lab = Lab::new(cx);
    lab.listed(cx, &local(), vec![single()]);
    lab.tabs(cx, |tabs| open_rex_session(tabs, &local(), &single()));
    let id = lab.tab_list()[0].id.clone();
    lab.tabs(cx, |tabs| rename(tabs, &id, "my deploys"));
    lab.api.read("local", reading(vec![renamed("rollouts")]));
    news(&lab, cx, &id, Some("rollouts"));
    assert_eq!(lab.titles(), ["my deploys"]);
    assert_eq!(target(&lab, &id)["name"], "rollouts");
}

#[gpui::test]
fn reads_the_host_once_for_news_that_comes_in_a_burst_and_once_more_for_what_came_meanwhile(
    cx: &mut TestAppContext,
) {
    let lab = Lab::new(cx);
    lab.listed(cx, &local(), vec![work()]);
    lab.tabs(cx, |tabs| {
        open_rex_terminal(tabs, &local(), &work(), &work().windows[0].terminals[0]);
    });
    let id = lab.tab_list()[0].id.clone();
    lab.api.read("local", reading(vec![work()]));
    lab.hub(cx, |hub, cx| {
        for _ in 0..3 {
            hub.rex_tab_news(&id, None, cx);
        }
    });
    lab.advance(cx, 10);
    assert_eq!(lab.reads(), 1);
    lab.advance(cx, 1_000);
    assert_eq!(lab.reads(), 2);
    lab.advance(cx, 3_000);
    assert_eq!(lab.reads(), 2);
}

#[gpui::test]
fn renames_a_tab_of_a_host_whose_sessions_are_not_listed_from_the_name_alone(
    cx: &mut TestAppContext,
) {
    let lab = Lab::new(cx);
    let shown = rex(
        &build(),
        kept(Some("session:one"), Some("block:x"), Some("deploys")),
    );
    let id = lab.tabs(cx, |tabs| tabs.open(shown, "deploys · build-01"));
    news(&lab, cx, &id, Some("rollouts"));
    assert_eq!(lab.titles(), ["rollouts · build-01"]);
    assert_eq!(target(&lab, &id)["name"], "rollouts");
    assert_eq!(lab.reads(), 0);
    // A title of the person's own stays.
    lab.tabs(cx, |tabs| rename(tabs, &id, "prod"));
    news(&lab, cx, &id, Some("releases"));
    assert_eq!(lab.titles(), ["prod"]);
    // Taken away again, the tab is called what the session is called by now.
    lab.tabs(cx, |tabs| rename(tabs, &id, ""));
    assert_eq!(lab.titles(), ["releases · build-01"]);
}

#[gpui::test]
fn leaves_tabs_that_show_no_rex_terminal_alone(cx: &mut TestAppContext) {
    let lab = Lab::new(cx);
    let id = lab.tabs(cx, |tabs| {
        tabs.open(crate::model::ssh_profile("build-01"), "build-01")
    });
    let before = lab.window.tabs.borrow().clone();
    news(&lab, cx, &id, Some("rollouts"));
    news(&lab, cx, "no-such-tab", Some("rollouts"));
    assert_eq!(*lab.window.tabs.borrow(), before);
}
