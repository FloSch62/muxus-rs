//! tests/unit/client/web-page-tabs.test.ts, `a web page as a tab`.
//!
//! `the keys a page leaves to the app` is ported with `web_page_reserved_chords` in
//! `keymap/dispatch.rs`.

use crate::hosts::ManagedHost;
use crate::sidebar::host_details::host_detail_lines;
use crate::state::pane_actions::{connection_protocol, disconnects_on_close, is_web_profile};
use crate::state::tab_groups::target_key;
use crate::state::tab_state::{TabStatus, TerminalTab};

use super::fixtures::*;

fn page() -> crate::model::SessionProfile {
    profile(serde_json::json!({ "kind": "web", "url": "https://ilo.lab/", "profileId": "w1" }))
}

fn host(page: serde_json::Value) -> ManagedHost {
    ManagedHost::profile(
        serde_json::from_value(serde_json::json!({
            "id": "w1",
            "kind": "web",
            "name": "iLO",
            "profile": page,
            "metadata": { "profileId": "w1", "connectCount": 0 },
            "createdAt": "2026-01-01T00:00:00Z",
            "updatedAt": "2026-01-01T00:00:00Z",
        }))
        .expect("a saved page"),
    )
}

#[test]
fn is_a_session_of_its_own_kind_not_a_terminal() {
    assert!(is_web_profile(&page()));
    assert!(!is_web_profile(&local()));
    assert_eq!(connection_protocol(Some(&page())), Some("Web"));
    // Its tabs group by the saved host, or by the address when it has none.
    assert_eq!(target_key(&page()), "profile:w1");
    assert_eq!(
        target_key(&profile(
            serde_json::json!({ "kind": "web", "url": "https://ilo.lab/" })
        )),
        "web:https://ilo.lab/"
    );
}

#[test]
fn closes_like_a_browser_tab_without_asking_about_a_connection() {
    let mut state = store();
    let id = state.open(page(), "iLO");
    let desktop_id = state.open(
        profile(serde_json::json!({ "kind": "rdp", "host": "win", "port": 3389 })),
        "win",
    );
    let connected = |state: &crate::state::tab_state::TabsState, id: &str| -> TerminalTab {
        let mut tab = state.tab(id).expect("the tab").clone();
        tab.status = TabStatus::Connected;
        tab
    };
    assert!(!disconnects_on_close(&connected(&state, &id)));
    assert!(disconnects_on_close(&connected(&state, &desktop_id)));
}

#[test]
fn shows_its_gateways_and_the_direct_first_choice_in_the_host_details() {
    let lines = |page: serde_json::Value| host_detail_lines(&host(page), None);
    assert!(lines(serde_json::json!({ "kind": "web", "url": "https://ilo.lab/" })).is_empty());
    assert_eq!(
        lines(serde_json::json!({
            "kind": "web",
            "url": "https://ilo.lab/",
            "sshGateway": { "target": "bastion-a" },
            "sshGatewayFallbacks": [{ "target": "bastion-b" }],
            "directFirst": true,
        })),
        [
            "via SOCKS5 on bastion-a (then bastion-b)",
            "Direct connection tried first"
        ]
    );
    assert_eq!(
        lines(
            serde_json::json!({ "kind": "web", "url": "https://ilo.lab/", "openInBrowser": true })
        ),
        ["Opens in the browser"]
    );
}
