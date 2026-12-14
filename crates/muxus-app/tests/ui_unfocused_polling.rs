//! `unfocused-polling.test.ts`, the containers and VMs half: connected hosts are read again only
//! while the window shows and has the focus. The status bar half is with the bar
//! (`ui/status_bar.rs`).

mod support;

use std::time::Duration;

use gpui::TestAppContext;
use muxus_app::features::environments::hub::{EnvironmentsHub, HubInput};
use muxus_app::features::environments::model::{EnvironmentStatus, LOCAL_ENVIRONMENT_KEY};
use muxus_ui::gpui_kit::{AppContext, Entity};
use support::{Fixture, allow_backend_threads, init_ui, wait_until};

fn input(visible: bool) -> HubInput {
    HubInput {
        tabs: Vec::new(),
        discover: true,
        refresh_seconds: 0.,
        keepalive_seconds: 0.,
        visible,
    }
}

/// A hub that has read this computer once.
fn hub_with_this_computer(fx: &Fixture, cx: &mut TestAppContext) -> Entity<EnvironmentsHub> {
    allow_backend_threads(cx);
    cx.update(|cx| {
        init_ui(&fx.backend, cx);
    });
    let backend = fx.backend.clone();
    let hub = cx.update(|cx| cx.new(|_| EnvironmentsHub::new(backend)));
    hub.update(cx, |hub, cx| {
        hub.set_catalog(Vec::new(), Vec::new(), cx);
        hub.sync(input(true), cx);
    });
    wait_until(
        cx,
        Duration::from_secs(30),
        "this computer to be read",
        |cx| {
            hub.read_with(cx, |hub, _| {
                hub.entry(LOCAL_ENVIRONMENT_KEY)
                    .is_some_and(|entry| entry.status != EnvironmentStatus::Loading)
                    && !hub.is_reading(LOCAL_ENVIRONMENT_KEY)
            })
        },
    );
    hub
}

#[gpui::test]
fn reads_this_computer_again_while_the_window_has_focus(cx: &mut TestAppContext) {
    let fx = Fixture::start(|_| {});
    let hub = hub_with_this_computer(&fx, cx);
    hub.update(cx, |hub, cx| {
        hub.refresh_connected_hosts(cx);
        assert!(hub.is_reading(LOCAL_ENVIRONMENT_KEY));
    });
}

#[gpui::test]
fn reads_nothing_while_the_window_is_not_focused_or_hidden(cx: &mut TestAppContext) {
    let fx = Fixture::start(|_| {});
    let hub = hub_with_this_computer(&fx, cx);
    let before = hub.read_with(cx, |hub, _| hub.entry(LOCAL_ENVIRONMENT_KEY).cloned());
    // The window reports a hidden window and one without the focus alike.
    hub.update(cx, |hub, cx| {
        hub.sync(input(false), cx);
        hub.refresh_connected_hosts(cx);
        assert!(!hub.is_reading(LOCAL_ENVIRONMENT_KEY));
    });
    cx.run_until_parked();
    hub.read_with(cx, |hub, _| {
        assert_eq!(hub.entry(LOCAL_ENVIRONMENT_KEY).cloned(), before);
    });
}
