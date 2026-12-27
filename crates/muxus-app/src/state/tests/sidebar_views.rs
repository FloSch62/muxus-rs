//! tests/unit/client/sidebar-views.test.ts
//!
//! Upstream's actions switch the `sidebarCollapsed` preference off themselves; here each
//! says whether the hidden sidebar has to come back ([`ShowsSidebar`]) and the window does it.

use crate::state::ui::{EnvironmentsScope, ShowsSidebar, SidebarState, SidebarView};

fn scope(host_key: &str) -> EnvironmentsScope {
    EnvironmentsScope {
        host_key: Some(host_key.into()),
    }
}

// describe: the sidebar panel and its views

#[test]
fn opens_a_view_and_closes_the_panel_when_the_view_in_front_is_clicked_again() {
    let mut ui = SidebarState::default();
    ui.toggle_sidebar_view(SidebarView::Files);
    assert_eq!(
        (ui.sidebar_view, ui.sidebar_panel_open),
        (SidebarView::Files, true)
    );
    ui.toggle_sidebar_view(SidebarView::Files);
    assert_eq!(
        (ui.sidebar_view, ui.sidebar_panel_open),
        (SidebarView::Files, false)
    );
    // The rail remembers the view: the same click brings it back.
    ui.toggle_sidebar_view(SidebarView::Files);
    assert_eq!(
        (ui.sidebar_view, ui.sidebar_panel_open),
        (SidebarView::Files, true)
    );
}

#[test]
fn switches_straight_to_another_view_without_closing_in_between() {
    let mut ui = SidebarState::default();
    ui.toggle_sidebar_view(SidebarView::Forwarding);
    ui.toggle_sidebar_view(SidebarView::Environments);
    assert_eq!(ui.sidebar_view, SidebarView::Environments);
    assert!(ui.sidebar_panel_open);
    assert!(!ui.forwarding_open);
    assert_eq!(ui.environments_panel, Some(EnvironmentsScope::default()));
}

#[test]
fn keeps_forwarding_open_in_step_with_what_is_on_screen() {
    let mut ui = SidebarState::default();
    ui.set_forwarding_open(true);
    assert_eq!(ui.sidebar_view, SidebarView::Forwarding);
    assert!(ui.forwarding_open);
    ui.set_sidebar_panel_open(false);
    assert!(!ui.forwarding_open);
    ui.set_sidebar_panel_open(true);
    assert_eq!(ui.sidebar_view, SidebarView::Forwarding);
    assert!(ui.forwarding_open);
}

#[test]
fn brings_the_hosts_back_when_a_view_is_put_away_from_its_own_control() {
    let mut ui = SidebarState::default();
    ui.set_forwarding_open(true);
    ui.set_forwarding_open(false);
    assert_eq!(ui.sidebar_view, SidebarView::Hosts);
    assert!(ui.sidebar_panel_open);
    assert!(!ui.forwarding_open);

    ui.set_environments_panel(Some(scope("ssh:web-01")));
    assert_eq!(ui.sidebar_view, SidebarView::Environments);
    assert_eq!(ui.environments_panel, Some(scope("ssh:web-01")));
    ui.set_environments_panel(None);
    assert_eq!(ui.sidebar_view, SidebarView::Hosts);
    assert_eq!(ui.environments_panel, None);
}

#[test]
fn leaves_another_view_alone_when_a_view_that_is_not_in_front_is_put_away() {
    let mut ui = SidebarState::default();
    ui.set_sidebar_view(SidebarView::Files);
    ui.set_forwarding_open(false);
    ui.set_environments_panel(None);
    assert_eq!(ui.sidebar_view, SidebarView::Files);
    assert!(ui.sidebar_panel_open);
}

#[test]
fn keeps_the_host_the_containers_view_is_narrowed_to_while_the_panel_closes_and_reopens() {
    let mut ui = SidebarState::default();
    ui.set_environments_panel(Some(scope("ssh:web-01")));
    ui.set_environments_panel(Some(EnvironmentsScope::default()));
    assert_eq!(ui.environments_panel, Some(EnvironmentsScope::default()));
    ui.set_environments_panel(Some(scope("ssh:db-01")));
    ui.toggle_sidebar_view(SidebarView::Environments);
    assert!(!ui.sidebar_panel_open);
    assert_eq!(ui.environments_panel, None);
}

#[test]
fn brings_a_hidden_sidebar_back_when_a_view_is_asked_for() {
    let mut ui = SidebarState::default();
    assert_eq!(ui.set_forwarding_open(true), ShowsSidebar(true));
    // Closing the panel asks for no view: a hidden sidebar stays hidden.
    assert_eq!(ui.set_sidebar_panel_open(false), ShowsSidebar(false));
    // So does every other way of asking for a view.
    assert_eq!(ui.set_sidebar_view(SidebarView::Files), ShowsSidebar(true));
    assert_eq!(
        ui.set_environments_panel(Some(EnvironmentsScope::default())),
        ShowsSidebar(true)
    );
    assert_eq!(ui.set_sidebar_panel_open(true), ShowsSidebar(true));
    assert_eq!(
        ui.toggle_sidebar_view(SidebarView::Hosts),
        ShowsSidebar(true)
    );
    // Putting a view away does not.
    assert_eq!(ui.set_forwarding_open(false), ShowsSidebar(false));
    assert_eq!(ui.set_environments_panel(None), ShowsSidebar(false));
    assert_eq!(
        ui.toggle_sidebar_view(SidebarView::Hosts),
        ShowsSidebar(false)
    );
}
