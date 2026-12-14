//! The host monitor against a live SSH connection, in a headless window: it reads hosts only
//! while its tab is shown, and keeps a host connected without asking anything.

mod support;

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gpui::TestAppContext;
use muxus_app::features::host_monitor::keep::KeptHostStatus;
use muxus_app::features::host_monitor::view::{HostMonitorEvent, HostMonitorView, MonitorInput};
use muxus_app::model::Catalog;
use muxus_core::host_monitor::MonitoredHostKind;
use muxus_ui::gpui_kit::Entity;
use support::{Fixture, allow_backend_threads, init_ui, settle, wait_until};

fn open_monitor(fx: &Fixture, cx: &mut TestAppContext) -> Entity<HostMonitorView> {
    allow_backend_threads(cx);
    cx.update(|cx| {
        init_ui(&fx.backend, cx);
    });
    let backend = fx.backend.clone();
    let window = cx.add_window(move |window, cx| HostMonitorView::new(Some(backend), window, cx));
    window.root(cx).expect("the monitor opens")
}

fn shown(shown: bool) -> MonitorInput {
    MonitorInput {
        shown,
        ..MonitorInput::default()
    }
}

#[gpui::test]
fn reads_hosts_only_while_its_tab_is_shown(cx: &mut TestAppContext) {
    let fx = Fixture::start(|_| {});
    let view = open_monitor(&fx, cx);

    view.update(cx, |view, cx| view.set_input(shown(false), cx));
    settle(cx, Duration::from_millis(200));
    view.read_with(cx, |view, _| assert!(view.watching().is_none()));

    view.update(cx, |view, cx| view.set_input(shown(true), cx));
    view.read_with(cx, |view, _| {
        let watch = view.watching().expect("a shown monitor reads");
        assert_eq!(watch.interval_ms, 5000.);
        assert_eq!(watch.gpu, Some(false));
    });
    let conn_id = fx.conn_id.clone();
    wait_until(
        cx,
        Duration::from_secs(30),
        "the connected host's row",
        |cx| {
            // Readings reach the table in batches, on the test's clock.
            cx.executor().advance_clock(Duration::from_millis(100));
            view.read_with(cx, |view, _| {
                view.hosts().iter().any(|host| {
                    host.kind == MonitoredHostKind::Ssh && host.conn_ids.contains(&conn_id)
                })
            })
        },
    );

    // Hidden again, the backend is asked for nothing; the rows keep what they showed.
    view.update(cx, |view, cx| view.set_input(shown(false), cx));
    view.read_with(cx, |view, _| {
        assert!(view.watching().is_none());
        assert!(!view.hosts().is_empty());
    });
}

#[gpui::test]
fn keeps_a_host_connected_without_asking_anything(cx: &mut TestAppContext) {
    let fx = Fixture::start(|_| {});
    let view = open_monitor(&fx, cx);
    let prompts = Rc::new(RefCell::new(0));
    let counted = prompts.clone();
    let _subscription = cx.update(|cx| {
        cx.subscribe(&view, move |_, event: &HostMonitorEvent, _| {
            if matches!(event, HostMonitorEvent::Prompt { .. }) {
                *counted.borrow_mut() += 1;
            }
        })
    });
    let config = fx
        .runtime
        .block_on(fx.backend.ssh_config())
        .expect("ssh_config reads");
    view.update(cx, |view, cx| {
        view.set_catalog(
            Catalog {
                ssh: config,
                profiles: Vec::new(),
            },
            cx,
        );
        view.set_input(
            MonitorInput {
                kept_keys: vec!["target:tester@127.0.0.1:1".into(), "ssh:box".into()],
                ..shown(true)
            },
            cx,
        );
    });

    // `box` wants a password the monitor may not ask for, unless it shares the session's
    // connection; nothing listens on port 1.
    wait_until(cx, Duration::from_secs(30), "both dials to settle", |cx| {
        view.read_with(cx, |view, _| {
            let states = view.kept_states();
            let settled = |key: &str| {
                states
                    .get(key)
                    .is_some_and(|state| state.status != KeptHostStatus::Connecting)
            };
            settled("ssh:box") && settled("target:tester@127.0.0.1:1")
        })
    });
    view.read_with(cx, |view, _| {
        let states = view.kept_states();
        assert!(matches!(
            states["ssh:box"].status,
            KeptHostStatus::Connected | KeptHostStatus::SignIn
        ));
        assert_eq!(
            states["target:tester@127.0.0.1:1"].status,
            KeptHostStatus::Failed
        );
    });
    assert_eq!(*prompts.borrow(), 0);

    // Off the list, the monitor lets go of the host.
    view.update(cx, |view, cx| view.set_input(shown(true), cx));
    view.read_with(cx, |view, _| assert!(view.kept_states().is_empty()));
}
