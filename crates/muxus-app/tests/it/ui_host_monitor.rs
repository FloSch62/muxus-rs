//! The host monitor's view against a live backend, in a headless window: this computer is
//! read, a connected host that runs no commands (the test server answers them without a
//! shell) says so and is asked again when the user wants it, and a monitor nobody looks at
//! stops reading. The statistics pane of one host reads the same hosts while it is shown.
//!
//! And the hosts it keeps connected, against the test SSH server: one is dialed without a
//! question and waits where its login has one, the row's "Connect" asks and connects, a
//! connection that drops or is refused is dialed again after its wait, and a host taken
//! off the list is let go of.

use crate::support;

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
use muxus_app::features::forwarding::start::{DialAnswer, DialPrompt};
use muxus_app::features::host_monitor::keep::{
    KEPT_HOST_RETRY_DELAYS_MS, KeptHostState, KeptHostStatus,
};
use muxus_app::features::host_monitor::model::MonitorRowStatus;
use muxus_app::features::host_monitor::rows::{MonitorRow, NoteAction, row_note};
use muxus_app::features::host_monitor::stats_pane::{HostStatsPane, HostStatsState};
use muxus_app::features::host_monitor::view::{
    HostMonitorEvent, HostMonitorView, MonitorCatalog, MonitorInput, MonitorPrefs, MonitorTab,
};
use muxus_core::protocol::AuthPromptResponse;
use muxus_ssh::testing::server::{ServerSpec, TestServer, start as start_sshd};
use muxus_ui::gpui_kit::AppContext;
use support::{Fixture, allow_backend_threads, init_ui, settle, wait_until};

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

/// A question of a sign-in, and where it is answered.
type Question = (DialPrompt, async_channel::Sender<DialAnswer>);

/// The monitor on the fixture's backend with `hosts` added to its sidebar, each `Host
/// <alias>` on loopback at a port; and the sign-in questions it put to its window, with
/// where each is answered.
struct Kept {
    cx: VisualTestContext,
    view: Entity<HostMonitorView>,
    asked: Rc<RefCell<Vec<Question>>>,
    /// How each host's connection stood, in the order it changed.
    seen: Rc<RefCell<Vec<(String, KeptHostStatus)>>>,
}

impl Kept {
    fn open(fx: &Fixture, hosts: &[(&str, u16)], cx: &mut TestAppContext) -> Self {
        allow_backend_threads(cx);
        cx.update(|cx| {
            init_ui(&fx.backend, cx);
        });
        let mut written = std::fs::read_to_string(fx.home.join(".ssh/config")).unwrap();
        for (alias, port) in hosts {
            written.push_str(&format!(
                "Host {alias}\n  HostName 127.0.0.1\n  User tester\n  Port {port}\n"
            ));
        }
        std::fs::write(fx.home.join(".ssh/config"), written).unwrap();
        let config = fx
            .runtime
            .block_on(fx.backend.ssh_config())
            .expect("ssh_config reads");
        let catalog = MonitorCatalog {
            ssh_hosts: config.hosts,
            files: config.files,
            root_file: Some(config.path),
            ..MonitorCatalog::default()
        };
        let input = MonitorInput {
            visible: true,
            prefs: MonitorPrefs::default(),
            keepalive_seconds: 0.,
            tabs: Vec::new(),
        };
        let backend = fx.backend.clone();
        let window = cx.add_window(move |window, cx| {
            let mut view = HostMonitorView::new(backend, input, window, cx);
            view.set_catalog(catalog, cx);
            view
        });
        let view = window.root(cx).expect("the monitor is the window's root");
        let asked: Rc<RefCell<Vec<_>>> = Rc::default();
        let seen: Rc<RefCell<Vec<(String, KeptHostStatus)>>> = Rc::default();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|_, cx| {
            let asked = asked.clone();
            cx.subscribe(&view, move |_, event: &HostMonitorEvent, _| {
                if let HostMonitorEvent::Prompt { prompt, reply } = event {
                    asked.borrow_mut().push((prompt.clone(), reply.clone()));
                }
            })
            .detach();
            let (seen, hosts) = (seen.clone(), view.read(cx).kept().clone());
            let mut last: Vec<(String, KeptHostStatus)> = Vec::new();
            cx.observe(&hosts, move |hosts, cx| {
                let mut now: Vec<(String, KeptHostStatus)> = hosts
                    .read(cx)
                    .states()
                    .iter()
                    .map(|(key, state)| (key.clone(), state.status))
                    .collect();
                now.sort_by(|a, b| a.0.cmp(&b.0));
                for entry in &now {
                    if !last.contains(entry) {
                        seen.borrow_mut().push(entry.clone());
                    }
                }
                last = now;
            })
            .detach();
        });
        cx.simulate_resize(size(px(1420.), px(880.)));
        cx.run_until_parked();
        Self {
            cx,
            view,
            asked,
            seen,
        }
    }

    fn state(&mut self, key: &str) -> Option<KeptHostState> {
        self.view.read_with(&self.cx, |view, cx| {
            view.kept().read(cx).states().get(key).cloned()
        })
    }

    /// Wait until the connection of `key` stands as `status`.
    fn wait_for(&mut self, key: &str, status: KeptHostStatus) -> KeptHostState {
        let view = self.view.clone();
        let what = format!("{key} to be {status:?}");
        wait_until(&mut self.cx, Duration::from_secs(30), &what, |cx| {
            view.read_with(cx, |view, cx| {
                view.kept()
                    .read(cx)
                    .states()
                    .get(key)
                    .is_some_and(|state| state.status == status)
            })
        });
        self.state(key).expect("the host is kept")
    }

    /// How often `key` was dialed.
    fn dials(&self, key: &str) -> usize {
        self.seen
            .borrow()
            .iter()
            .filter(|(host, status)| host == key && *status == KeptHostStatus::Connecting)
            .count()
    }

    fn row(&mut self, key: &str) -> Option<MonitorRow> {
        self.view.read_with(&self.cx, |view, cx| {
            view.rows(cx)
                .into_iter()
                .find(|row| row.source.as_ref().is_some_and(|host| host.key == key))
        })
    }

    /// Wait for the next question and answer it.
    fn answer(&mut self, answer: impl FnOnce(&DialPrompt) -> DialAnswer) {
        let asked = self.asked.clone();
        wait_until(&mut self.cx, Duration::from_secs(30), "a question", |_| {
            !asked.borrow().is_empty()
        });
        let (prompt, reply) = self.asked.borrow_mut().remove(0);
        reply
            .try_send(answer(&prompt))
            .expect("the dial waits for its answer");
    }

    fn press(&mut self, control: &str) {
        let bounds = self
            .cx
            .debug_bounds(Box::leak(control.to_string().into_boxed_str()))
            .unwrap_or_else(|| panic!("{control} is drawn"));
        self.cx.simulate_click(bounds.center(), Modifiers::none());
        self.cx.run_until_parked();
    }

    fn advance(&mut self, by: Duration) {
        self.cx.executor().advance_clock(by);
        self.cx.run_until_parked();
    }
}

/// A second server, with the same account as the fixture's and a key the backend has not
/// seen.
fn spare_server(fx: &Fixture) -> TestServer {
    fx.runtime.block_on(start_sshd(
        ServerSpec::new()
            .password("pw")
            .methods(&[russh::MethodKind::Password]),
    ))
}

#[gpui::test]
fn dials_a_kept_host_without_asking_and_connects_it_by_hand(cx: &mut TestAppContext) {
    let fx = Fixture::start(|_| {});
    let spare = spare_server(&fx);
    let mut kept = Kept::open(&fx, &[("spare", spare.port())], cx);
    let key = "ssh:spare";

    // Ticked, the host is dialed at once. Its key is unknown and its login wants a
    // password, and nobody is asked: it waits for the user.
    kept.view
        .update(&mut kept.cx, |view, cx| view.set_kept(key, true, cx));
    assert_eq!(
        kept.state(key).map(|state| state.status),
        Some(KeptHostStatus::Connecting)
    );
    let waiting = kept.wait_for(key, KeptHostStatus::SignIn);
    assert_eq!(waiting.message.as_deref(), Some("Sign-in needed"));
    assert_eq!(waiting.conn_id, None);
    assert!(kept.asked.borrow().is_empty());
    assert_eq!(spare.auth_events(), Vec::<String>::new());
    // It is not dialed again by itself.
    kept.advance(Duration::from_millis(
        *KEPT_HOST_RETRY_DELAYS_MS.last().unwrap(),
    ));
    settle(&mut kept.cx, Duration::from_millis(300));
    assert_eq!(kept.dials(key), 1);
    // The row says so and offers to connect.
    let row = kept.row(key).expect("a kept host has a row");
    assert!(row.kept && row.host.is_none());
    assert_eq!(row.id, "kept:ssh:spare");
    let note = row_note(&row).expect("the row says why it has no numbers");
    assert_eq!(note.text, "Sign-in needed");
    assert_eq!(note.action, Some(NoteAction::Connect));

    // "Connect" dials again and puts the login's questions to the window: the host key
    // first, then the password.
    kept.press("monitor-note-action-kept:ssh:spare");
    assert_eq!(kept.dials(key), 2);
    kept.answer(|prompt| {
        assert!(matches!(prompt, DialPrompt::HostKey(_)), "{prompt:?}");
        DialAnswer::HostKey(true)
    });
    kept.answer(|prompt| {
        assert!(matches!(prompt, DialPrompt::Auth(_)), "{prompt:?}");
        DialAnswer::Auth(Some(AuthPromptResponse {
            answers: vec!["pw".into()],
            remember_password: None,
            skipped: None,
        }))
    });
    let connected = kept.wait_for(key, KeptHostStatus::Connected);
    let conn_id = connected
        .conn_id
        .expect("a connected host has its connection");
    assert_ne!(conn_id, fx.conn_id);
    assert!(kept.asked.borrow().is_empty());
    assert!(
        spare
            .auth_events()
            .iter()
            .any(|event| event.contains("password"))
    );

    // The connection has the backend's row now, under the host's name, and is read
    // without a command having run on it (the test server runs none, and says so).
    let view = kept.view.clone();
    wait_until(
        &mut kept.cx,
        Duration::from_secs(30),
        "the host's row",
        |cx| {
            view.read_with(cx, |view, cx| {
                view.rows(cx).iter().any(|row| {
                    row.kept
                        && row.host.is_some()
                        && row.reading.status == MonitorRowStatus::Unsupported
                })
            })
        },
    );
    let row = kept.row(key).expect("the kept host's row");
    assert_eq!(row.label, "spare");
    assert_eq!(
        row.address,
        Some(format!("tester@127.0.0.1:{}", spare.port()))
    );
    assert_eq!(
        row.kept_state.as_ref().map(|state| state.status),
        Some(KeptHostStatus::Connected)
    );
    assert_eq!(
        kept.view
            .read_with(&kept.cx, |view, cx| view.rows(cx).len()),
        3
    );

    // The host goes down: the row says so, and after 15 s the host is dialed again, by
    // itself and so without a question. Its key is known now; the password is not.
    fx.runtime.block_on(spare.disconnect_all());
    let lost = kept.wait_for(key, KeptHostStatus::Failed);
    assert!(lost.message.is_some_and(|message| !message.is_empty()));
    assert_eq!(lost.conn_id, None);
    assert_eq!(kept.dials(key), 2);
    let wait = Duration::from_millis(KEPT_HOST_RETRY_DELAYS_MS[0]);
    kept.advance(wait - Duration::from_millis(1));
    settle(&mut kept.cx, Duration::from_millis(300));
    assert_eq!(kept.dials(key), 2);
    kept.advance(Duration::from_millis(1));
    kept.wait_for(key, KeptHostStatus::SignIn);
    assert_eq!(kept.dials(key), 3);
    assert!(kept.asked.borrow().is_empty());

    // Taken off the list, the host is let go of and has no row.
    kept.view
        .update(&mut kept.cx, |view, cx| view.set_kept(key, false, cx));
    assert_eq!(kept.state(key), None);
    let view = kept.view.clone();
    wait_until(
        &mut kept.cx,
        Duration::from_secs(30),
        "the row to go",
        |cx| view.read_with(cx, |view, cx| view.rows(cx).len() == 2),
    );
    assert!(kept.row(key).is_none());
}

#[gpui::test]
fn a_kept_host_with_a_session_shares_it_and_one_that_refuses_is_dialed_again(
    cx: &mut TestAppContext,
) {
    let fx = Fixture::start(|_| {});
    // A port nothing listens on.
    let refused = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let mut kept = Kept::open(&fx, &[("gone", refused)], cx);

    // The fixture's session is to "box": keeping it asks nothing and signs in nowhere,
    // the connection is the session's.
    let signed_in = fx.server.auth_events().len();
    kept.view
        .update(&mut kept.cx, |view, cx| view.set_kept("ssh:box", true, cx));
    let shared = kept.wait_for("ssh:box", KeptHostStatus::Connected);
    assert_eq!(shared.conn_id.as_deref(), Some(fx.conn_id.as_str()));
    assert!(kept.asked.borrow().is_empty());
    assert_eq!(fx.server.auth_events().len(), signed_in);
    assert_eq!(fx.server.connections(), 1);
    let row = kept.row("ssh:box").expect("the row of box");
    assert!(row.kept && row.host.is_some());

    // A host that refuses the connection: the row says why, and it is dialed again after
    // 15 s, then after 30 s.
    let key = "ssh:gone";
    kept.view
        .update(&mut kept.cx, |view, cx| view.set_kept(key, true, cx));
    let failed = kept.wait_for(key, KeptHostStatus::Failed);
    assert!(failed.message.is_some_and(|message| !message.is_empty()));
    assert_eq!(kept.dials(key), 1);
    let row = kept.row(key).expect("a kept host has a row");
    let note = row_note(&row).expect("the row says what happened");
    assert_eq!(note.action, Some(NoteAction::Connect));
    for (dials, wait) in KEPT_HOST_RETRY_DELAYS_MS[..2].iter().enumerate() {
        let wait = Duration::from_millis(*wait);
        kept.advance(wait - Duration::from_millis(1));
        settle(&mut kept.cx, Duration::from_millis(300));
        assert_eq!(kept.dials(key), dials + 1, "not before {wait:?}");
        kept.advance(Duration::from_millis(1));
        let seen = kept.seen.clone();
        wait_until(
            &mut kept.cx,
            Duration::from_secs(30),
            "the next dial to fail",
            |_| {
                let seen = seen.borrow();
                let dialed = seen
                    .iter()
                    .rposition(|entry| entry == &(key.to_string(), KeptHostStatus::Connecting));
                let failed = seen
                    .iter()
                    .rposition(|entry| entry == &(key.to_string(), KeptHostStatus::Failed));
                dialed < failed
            },
        );
        assert_eq!(kept.dials(key), dials + 2);
    }
    assert!(kept.asked.borrow().is_empty());

    // "Connect" dials at once, whatever the wait.
    kept.press("monitor-note-action-kept:ssh:gone");
    assert_eq!(kept.dials(key), 4);
    kept.wait_for(key, KeptHostStatus::Failed);

    // Off the list: nothing is dialed any more, and box keeps its session.
    kept.view
        .update(&mut kept.cx, |view, cx| view.set_kept(key, false, cx));
    kept.view
        .update(&mut kept.cx, |view, cx| view.set_kept("ssh:box", false, cx));
    kept.advance(Duration::from_millis(
        *KEPT_HOST_RETRY_DELAYS_MS.last().unwrap(),
    ));
    settle(&mut kept.cx, Duration::from_millis(300));
    assert_eq!(kept.dials(key), 4);
    assert_eq!(kept.state(key), None);
    assert_eq!(kept.state("ssh:box"), None);
    let row = kept.row("ssh:box").expect("box is still connected");
    assert!(!row.kept && row.host.is_some());
}
