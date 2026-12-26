//! tests/unit/client/web-open-in-browser.test.ts
//!
//! A saved page is the web package's. `muxus_core` has no session profile of the kind `web`
//! yet, and a saved page has no `openInBrowser` there, so a page cannot be a tab: the model
//! opens none for it and leaves the page to the window, which shows it in a window of its own.
//!
//! Ported in part:
//! - `starts the browser and opens no tab`: that no tab opens and none is named. Starting the
//!   browser is the desktop bridge's (`openWebPageInBrowser`).
//!
//! Not ported: web package
//! - `opens in a tab when the setting is off`: needs a tab that shows a page.
//! - `opens in a tab when it was given a place`: the same, and `OpenOptions.inTab`.
//! - `fills the pane that was just added for it`: needs a tab that shows a page.
//! - `closes the New tab it was picked in`: follows the bridge's answer
//!   (`webHostOpensInBrowser`), which the model does not hear.
//! - `opens in a tab after all when no browser can take its gateway`: the same, and a tab
//!   that shows a page.

use std::time::Instant;

use super::fixtures::*;
use crate::hosts::ManagedHost;
use crate::model::SessionProfile;
use crate::state::pane_actions::is_web_profile;
use crate::state::session_actions::{LaunchGuard, connect_managed_host};
use crate::state::tab_state::{TabsState, TerminalTab};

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

// describe: a page set to open in the browser

#[test]
fn starts_the_browser_and_opens_no_tab() {
    let mut state = store();
    let host = page("page-1", serde_json::json!({ "openInBrowser": true }));
    let id = connect_managed_host(
        &mut state,
        &mut LaunchGuard::default(),
        &host,
        None,
        Instant::now(),
    );
    assert_eq!(id, "");
    assert!(web_tabs(&state).is_empty());
}
