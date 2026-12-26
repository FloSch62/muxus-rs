//! The host monitor's view against a live backend, in a headless window: this computer is
//! read, a connected host that runs no commands (the test server answers them without a
//! shell) says so and is asked again when the user wants it, and a monitor nobody looks at
//! stops reading. The statistics pane of one host reads the same hosts while it is shown.

use crate::support;

use std::time::Duration;

use gpui::TestAppContext;
use muxus_app::features::host_monitor::model::MonitorRowStatus;
use muxus_app::features::host_monitor::rows::{MonitorRow, NoteAction, row_note};
use muxus_app::features::host_monitor::stats_pane::{HostStatsPane, HostStatsState};
use muxus_app::features::host_monitor::view::{
    HostMonitorEvent, HostMonitorView, MonitorCatalog, MonitorInput, MonitorPrefs, MonitorTab,
};
use muxus_ui::gpui_kit::AppContext;
use support::{Fixture, allow_backend_threads, init_ui, wait_until};

#[gpui::test]
fn reads_this_computer_and_asks_a_host_again_that_gave_no_statistics(cx: &mut TestAppContext) {
    let fx = Fixture::start(|_| {});
    allow_backend_threads(cx);
    cx.update(|cx| {
        init_ui(&fx.backend, cx);
    });
    let config = fx
        .runtime
        .block_on(fx.backend.ssh_config())
        .expect("ssh_config reads");
    let input = MonitorInput {
        visible: true,
        prefs: MonitorPrefs::default(),
        keepalive_seconds: 0.,
        tabs: vec![MonitorTab {
            id: "tab-1".into(),
            conn_id: Some(fx.conn_id.clone()),
            plain_local: false,
        }],
    };
    let backend = fx.backend.clone();
    let window = cx.add_window({
        let input = input.clone();
        move |window, cx| HostMonitorView::new(backend, input, window, cx)
    });
    let view = window.update(cx, |_, _, cx| cx.entity()).unwrap();
    let changed = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    cx.update(|cx| {
        let changed = changed.clone();
        cx.subscribe(&view, move |_, event: &HostMonitorEvent, _| {
            if let HostMonitorEvent::PrefsChanged(prefs) = event {
                changed.borrow_mut().push(prefs.clone());
            }
        })
        .detach();
    });
    view.update(cx, |view, cx| {
        view.set_catalog(
            MonitorCatalog {
                ssh_hosts: config.hosts.clone(),
                ..MonitorCatalog::default()
            },
            cx,
        )
    });
    let rows = |cx: &mut TestAppContext| -> Vec<MonitorRow> {
        view.read_with(cx, |view, cx| view.rows(cx))
    };
    let draw = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx))
            .expect("the monitor draws");
    };

    // This computer is read at once; the connected host cannot be.
    let read = |cx: &mut TestAppContext| {
        let rows = rows(cx);
        rows.len() == 2
            && rows[0].reading.status == MonitorRowStatus::Ok
            && rows[1].reading.status == MonitorRowStatus::Unsupported
    };
    wait_until(cx, Duration::from_secs(30), "both rows", read);
    assert!(view.read_with(cx, |view, _| view.store().live));
    let listed = rows(cx);
    let (local, remote) = (&listed[0], &listed[1]);
    assert!(local.local && local.label == "This computer");
    assert!(local.reading.view.is_some());
    assert_eq!(remote.label, "box");
    assert_eq!(
        remote.address,
        Some(format!("tester@127.0.0.1:{}", fx.server.port()))
    );
    assert_eq!(
        row_note(remote).and_then(|note| note.action),
        Some(NoteAction::Retry)
    );
    draw(cx);

    // "Try again" forgets the answer at once and asks the host again.
    let id = remote.id.clone();
    view.update(cx, |view, cx| view.retry(&id, cx));
    assert_eq!(rows(cx)[1].reading.status, MonitorRowStatus::Waiting);
    wait_until(cx, Duration::from_secs(30), "the host's answer", read);
    draw(cx);

    // Keeping a host is a preference the window stores; the view shows it at once.
    view.update(cx, |view, cx| view.set_kept("ssh:box", true, cx));
    cx.run_until_parked();
    assert_eq!(
        changed
            .borrow()
            .last()
            .map(|prefs| prefs.kept_hosts.clone()),
        Some(vec!["ssh:box".to_string()])
    );
    assert!(rows(cx)[1].kept);
    view.update(cx, |view, cx| view.set_kept("ssh:box", false, cx));
    cx.run_until_parked();
    assert!(!rows(cx)[1].kept);

    // Another tab comes to the front: the stream closes, and the rows say so.
    view.update(cx, |view, cx| {
        view.sync(
            MonitorInput {
                visible: false,
                ..input.clone()
            },
            cx,
        )
    });
    cx.run_until_parked();
    assert!(!view.read_with(cx, |view, _| view.store().live));
    draw(cx);
}

#[gpui::test]
fn reads_one_host_while_its_pane_is_shown_and_keeps_what_it_read(cx: &mut TestAppContext) {
    let fx = Fixture::start(|_| {});
    allow_backend_threads(cx);
    cx.update(|cx| {
        init_ui(&fx.backend, cx);
    });
    let backend = fx.backend.clone();
    let window = cx.add_window(move |_, _| HostStatsPane::new(backend));
    let pane = window.update(cx, |_, _, cx| cx.entity()).unwrap();
    let state = |cx: &mut TestAppContext| pane.read_with(cx, |pane, _| pane.state().cloned());
    let draw = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx))
            .expect("the pane draws");
    };

    // A pane that is not shown reads nothing.
    assert_eq!(state(cx), None);
    draw(cx);

    pane.update(cx, |pane, cx| pane.sync("local", true, true, cx));
    assert_eq!(state(cx), Some(HostStatsState::Loading));
    wait_until(cx, Duration::from_secs(30), "this computer", |cx| {
        matches!(state(cx), Some(HostStatsState::Ok { .. }))
    });
    draw(cx);

    // The connected host runs no commands, and says so once.
    pane.update(cx, |pane, cx| pane.sync(&fx.conn_id, true, true, cx));
    wait_until(cx, Duration::from_secs(30), "the host's answer", |cx| {
        state(cx) == Some(HostStatsState::Unsupported)
    });
    draw(cx);

    // Hidden, the pane shows nothing; shown again it has its last values at once.
    pane.update(cx, |pane, cx| pane.sync("local", false, true, cx));
    assert_eq!(state(cx), None);
    pane.update(cx, |pane, cx| pane.sync("local", true, true, cx));
    assert!(matches!(state(cx), Some(HostStatsState::Ok { .. })));
}
