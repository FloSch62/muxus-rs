//! tests/unit/client/web-open-in-browser.test.ts
//!
//! `connectSavedHost` for a saved page, as far as the tabs go: whether a tab opens, which
//! one, and that none does where a browser takes the page. Handing the page to that browser
//! is the window's (`openPageInItsBrowser`, `ui/web_hosts.rs`); what it does to the tabs
//! afterwards is `close_picked_empty_tab` and a second `connect` with `inTab`, which the
//! last two cases run the way the window does.

use std::time::Instant;

use super::fixtures::*;
use crate::hosts::ManagedHost;
use crate::model::SessionProfile;
use crate::state::pane_actions::is_web_profile;
use crate::state::session_actions::{
    LaunchGuard, OpenOptions, close_picked_empty_tab, connect_managed_host_with,
};
use crate::state::tab_state::{NewPane, TabsState, TerminalTab};
use crate::state::workspace_layout::PaneDirection;

/// A saved page, with what a test sets on its profile.
fn page(id: &str, profile: serde_json::Value) -> ManagedHost {
    let mut entry = serde_json::json!({
        "id": id,
        "kind": "web",
        "name": "Grafana",
        "profile": { "kind": "web", "url": "https://grafana.internal/" },
        "metadata": { "profileId": id, "connectCount": 0 },
        "createdAt": "2026-01-01T00:00:00Z",
        "updatedAt": "2026-01-01T00:00:00Z",
    });
    if let (Some(base), Some(set)) = (entry["profile"].as_object_mut(), profile.as_object()) {
        base.extend(set.clone());
    }
    ManagedHost::profile(serde_json::from_value(entry).expect("a saved page"))
}

fn web_tabs(state: &TabsState) -> Vec<&TerminalTab> {
    let shows_page = |profile: &SessionProfile| is_web_profile(profile);
    state
        .tabs
        .iter()
        .filter(|tab| tab.profile.as_ref().is_some_and(shows_page))
        .collect()
}

/// The desktop app: pages are shown in tabs.
fn desktop() -> OpenOptions {
    OpenOptions {
        in_tab: false,
        page_tabs: true,
    }
}

fn connect(
    state: &mut TabsState,
    host: &ManagedHost,
    replace: Option<&str>,
    options: OpenOptions,
) -> String {
    connect_managed_host_with(
        state,
        &mut LaunchGuard::default(),
        host,
        replace,
        options,
        Instant::now(),
    )
}

// describe: a page set to open in the browser

#[test]
fn starts_the_browser_and_opens_no_tab() {
    let mut state = store();
    let host = page("page-1", serde_json::json!({ "openInBrowser": true }));
    assert_eq!(connect(&mut state, &host, None, desktop()), "");
    assert!(web_tabs(&state).is_empty());
}

#[test]
fn opens_in_a_tab_when_the_setting_is_off() {
    let mut state = store();
    let id = connect(
        &mut state,
        &page("page-2", serde_json::json!({})),
        None,
        desktop(),
    );
    let tabs: Vec<&str> = web_tabs(&state).iter().map(|tab| tab.id.as_str()).collect();
    assert_eq!(tabs, [id.as_str()]);
}

#[test]
fn opens_in_a_tab_when_it_was_given_a_place() {
    let mut state = store();
    let host = page("page-3", serde_json::json!({ "openInBrowser": true }));
    let id = connect(
        &mut state,
        &host,
        None,
        OpenOptions {
            in_tab: true,
            page_tabs: true,
        },
    );
    let tabs: Vec<&str> = web_tabs(&state).iter().map(|tab| tab.id.as_str()).collect();
    assert_eq!(tabs, [id.as_str()]);
}

#[test]
fn fills_the_pane_that_was_just_added_for_it() {
    let mut state = store();
    let asked = state.open_empty();
    if let Some(tab) = state.tabs.iter_mut().find(|tab| tab.id == asked) {
        tab.new_pane = Some(NewPane {
            group: "g".into(),
            source: asked.clone(),
            direction: PaneDirection::Right,
        });
    }
    let host = page("page-4", serde_json::json!({ "openInBrowser": true }));
    connect(&mut state, &host, Some(&asked), desktop());
    assert_eq!(web_tabs(&state).len(), 1);
}

#[test]
fn closes_the_new_tab_it_was_picked_in() {
    let mut state = store();
    let asked = state.open_empty();
    let host = page("page-5", serde_json::json!({ "openInBrowser": true }));
    // The browser takes the page: no tab is named for it.
    assert_eq!(connect(&mut state, &host, Some(&asked), desktop()), "");
    assert!(close_picked_empty_tab(&mut state, Some(&asked)));
    assert!(state.tabs.is_empty());
}

#[test]
fn opens_in_a_tab_after_all_when_no_browser_can_take_its_gateway() {
    let mut state = store();
    let host = page(
        "page-6",
        serde_json::json!({ "openInBrowser": true, "sshGateway": { "target": "bastion" } }),
    );
    assert_eq!(connect(&mut state, &host, None, desktop()), "");
    // Safari alone: the default browser is not one that takes a proxy for one profile.
    let ManagedHost::Profile(entry) = &host else {
        unreachable!("a saved page");
    };
    let browsers = muxus_core::web_pages::WebPageBrowsers::default();
    assert!(!crate::features::web_hosts::offer::web_host_opens_in_browser(entry, Some(&browsers)));
    connect(
        &mut state,
        &host,
        None,
        OpenOptions {
            in_tab: true,
            page_tabs: true,
        },
    );
    assert_eq!(web_tabs(&state).len(), 1);
}

// Beyond the upstream file: what `connectSavedHost` does around these cases.

#[test]
fn a_page_that_is_open_comes_to_the_front() {
    let mut state = store();
    let host = page("page-7", serde_json::json!({}));
    let first = connect(&mut state, &host, None, desktop());
    state.open(local(), "Local");
    assert_eq!(connect(&mut state, &host, None, desktop()), first);
    assert_eq!(state.active_id.as_deref(), Some(first.as_str()));
    assert_eq!(web_tabs(&state).len(), 1);
    // A place picked for another view of it gets one.
    let asked = state.open_empty();
    let second = connect(&mut state, &host, Some(&asked), desktop());
    assert_eq!(second, asked);
    assert_eq!(web_tabs(&state).len(), 2);
}

#[test]
fn a_build_without_page_views_opens_no_tab_for_a_page() {
    let mut state = store();
    let host = page("page-8", serde_json::json!({}));
    let options = OpenOptions {
        in_tab: true,
        page_tabs: false,
    };
    assert_eq!(connect(&mut state, &host, None, options), "");
    assert!(state.tabs.is_empty());
}
