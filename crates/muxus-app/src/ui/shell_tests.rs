//! The main window's shell in a headless window against a live SSH server: what only the
//! assembled window does (its top bar, its terminals' stored output, its dialogs).

#[path = "../../tests/it/support/mod.rs"]
mod support;

use std::sync::Arc;
use std::time::Duration;

use gpui::{TestAppContext, WindowHandle};
use muxus_app::data_source::BackendSource;
use muxus_app::features::settings::SettingsPrefs;
use muxus_app::sidebar::folder_prefs::FolderPrefs;
use muxus_ui::gpui_kit::AppContext as _;
use support::{Fixture, allow_backend_threads, wait_until};

use super::shell::AppShell;

/// A main window on the fixture's backend, as `ui::run` opens one.
fn main_window(fx: &Fixture, cx: &mut TestAppContext) -> WindowHandle<AppShell> {
    allow_backend_threads(cx);
    let backend = fx.backend.clone();
    cx.update(|cx| {
        muxus_ui::init(muxus_ui::theme::Mode::Light, cx);
        SettingsPrefs::init(backend.clone(), Default::default(), cx);
        super::features::install(&backend, cx);
    });
    let backend = fx.backend.clone();
    cx.add_window(move |window, cx| {
        let mut shell = AppShell::new(
            Arc::new(BackendSource::new(backend)),
            muxus_app::model::Catalog::default(),
            FolderPrefs::default(),
            Default::default(),
            window,
            cx,
        );
        shell.install_window_features(None, window, cx);
        shell
    })
}

/// Wait for a tab's session to connect. The session pump yields to frames on a timer once a
/// batch has kept it busy for a while, as the first ones of a debug build on a slower machine
/// (a CI Mac) do, and only a moving clock fires that timer.
fn wait_connected(window: &WindowHandle<AppShell>, tab_id: &str, cx: &mut TestAppContext) {
    wait_until(cx, Duration::from_secs(20), "the session", |cx| {
        cx.executor().advance_clock(Duration::from_millis(10));
        cx.run_until_parked();
        window
            .update(cx, |shell, window, _| {
                window.refresh();
                shell
                    .tabs
                    .tab(tab_id)
                    .is_some_and(|tab| tab.status == muxus_app::state::tabs::TabStatus::Connected)
            })
            .unwrap()
    });
}

/// The top bar's forwarding badge counted forwards only when the launcher started one: a
/// forward started anywhere else (the forwarding panel, a host's ssh-config lines) never
/// showed. It follows the backend's forward list now.
#[gpui::test]
fn the_forwarding_badge_follows_every_forward(cx: &mut TestAppContext) {
    let fx = Fixture::start(|_| {});
    let window = main_window(&fx, cx);
    let forwards = |cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, _| shell.forwards.total)
            .unwrap()
    };
    assert_eq!(forwards(cx), 0);
    let bind = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let request: muxus_core::api::ForwardRequest = serde_json::from_value(serde_json::json!({
        "connId": fx.conn_id,
        "type": "dynamic",
        "bindPort": bind,
    }))
    .unwrap();
    let started = fx
        .runtime
        .block_on(fx.backend.start_forward(request))
        .expect("the forward starts");
    wait_until(cx, Duration::from_secs(10), "the badge", |cx| {
        forwards(cx) == 1
    });
    let tooltip = window
        .update(cx, |shell, _, _| shell.forwards.tooltip())
        .unwrap();
    assert_eq!(tooltip, "Port forwarding & tunnels — 1 active");
    fx.runtime
        .block_on(fx.backend.stop_forward(&started.id))
        .unwrap();
    wait_until(cx, Duration::from_secs(10), "the badge to go", |cx| {
        forwards(cx) == 0
    });
}

/// Muxus-rs never stored a terminal's output: a restored tab came back empty. Output is
/// stored while it arrives (and before the window closes) and replays when the tab is
/// restored.
#[gpui::test]
fn terminal_output_is_stored_for_a_restore(cx: &mut TestAppContext) {
    let fx = Fixture::start(|_| {});
    let window = main_window(&fx, cx);
    let tab_id = window
        .update(cx, |shell, window, cx| {
            shell.prefs.restore_scrollback = true;
            let id = shell.tabs.open(muxus_app::model::ssh_profile("box"), "box");
            shell.tabs_changed(cx);
            window.refresh();
            id
        })
        .unwrap();
    wait_connected(&window, &tab_id, cx);
    // The test server's shell greets; that output is the tab's.
    wait_until(cx, Duration::from_secs(10), "some output", |cx| {
        window
            .update(cx, |shell, _, cx| {
                shell
                    .terminals
                    .get(&tab_id)
                    .is_some_and(|terminal| terminal.view.read(cx).snapshot(None).is_some())
            })
            .unwrap()
    });
    // Closing the window stores it before it goes.
    cx.update_window(window.into(), |_, window, cx| {
        muxus_ui::widgets::window_frame::request_close(window, cx)
    })
    .unwrap();
    let stored = fx
        .runtime
        .block_on(fx.backend.terminal_snapshot(&tab_id))
        .unwrap();
    assert!(stored.is_some_and(|snapshot| !snapshot.data.is_empty()));
}

/// What the server of a kept terminal says of it while a tab shows it (`terminal-size`,
/// `terminal-cwd`): the size tmux gives its pane is the terminal's until the pane's own is
/// given back, and the folder of the pane is the tab's.
#[gpui::test]
fn what_a_terminals_server_says_of_it_reaches_the_terminal_and_the_tab(cx: &mut TestAppContext) {
    use muxus_core::protocol::TerminalServerMessage;
    let fx = Fixture::start(|_| {});
    let window = main_window(&fx, cx);
    let tab_id = window
        .update(cx, |shell, window, cx| {
            let id = shell.tabs.open(muxus_app::model::ssh_profile("box"), "box");
            shell.tabs_changed(cx);
            window.refresh();
            id
        })
        .unwrap();
    wait_connected(&window, &tab_id, cx);
    let says = |cx: &mut TestAppContext, message: TerminalServerMessage| {
        let changed = window
            .update(cx, |shell, _, cx| {
                shell.on_session_message(&tab_id, message, cx)
            })
            .unwrap();
        cx.run_until_parked();
        changed
    };
    let view = window
        .update(cx, |shell, _, _| shell.terminal_of(&tab_id))
        .unwrap()
        .expect("the tab's terminal");
    let held = |cx: &mut TestAppContext| {
        view.read_with(cx, |view, _| {
            let size = view.size();
            let pinned = view.pinned_size();
            (
                (size.cols, size.rows),
                pinned.map(|pinned| (pinned.cols, pinned.rows, pinned.noted)),
            )
        })
    };
    let (fits, pinned) = held(cx);
    assert_eq!(pinned, None);
    // Another size than fits the pane is the terminal's from then on, and is said.
    let given = (fits.0 + 40, fits.1 + 10);
    let size = |(cols, rows): (u16, u16)| TerminalServerMessage::TerminalSize {
        cols: cols.into(),
        rows: rows.into(),
    };
    assert!(!says(cx, size(given)));
    assert_eq!(held(cx), (given, Some((given.0, given.1, true))));
    // The size that fits is the window's own again.
    assert!(!says(cx, size(fits)));
    assert_eq!(held(cx), (fits, None));

    let folder = |cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, _| {
                shell
                    .tabs
                    .tab(&tab_id)
                    .and_then(|tab| tab.terminal_cwd.clone())
            })
            .unwrap()
    };
    let cwd = |cwd: &str| TerminalServerMessage::TerminalCwd { cwd: cwd.into() };
    assert!(says(cx, cwd("/srv/app")));
    assert_eq!(folder(cx).as_deref(), Some("/srv/app"));
    // The same folder is no news, and only an absolute path is one.
    assert!(!says(cx, cwd("/srv/app")));
    assert!(!says(cx, cwd("app")));
    assert_eq!(folder(cx).as_deref(), Some("/srv/app"));
}

/// `kept-session` with a name: the session a tab shows was renamed, and the tab asks for it
/// by that name and is called by it at once.
#[gpui::test]
fn a_kept_session_that_is_renamed_renames_the_tab_that_shows_it(cx: &mut TestAppContext) {
    use muxus_app::features::rex::tabs::kept_target;
    use muxus_core::protocol::{SshProfile, TerminalServerMessage};
    let fx = Fixture::start(|_| {});
    let window = main_window(&fx, cx);
    let target = serde_json::json!({
        "kind": "rex", "session": "session:one", "block": "block:x", "name": "deploys"
    });
    let profile = muxus_app::model::SessionProfile::Ssh(SshProfile {
        environment: Some(serde_json::from_value(target).expect("a target")),
        ..SshProfile::new("box")
    });
    let tab_id = window
        .update(cx, |shell, window, cx| {
            let id = shell.tabs.open(profile, "deploys · box");
            shell.tabs_changed(cx);
            window.refresh();
            id
        })
        .unwrap();
    wait_until(cx, Duration::from_secs(10), "the tab's terminal", |cx| {
        cx.run_until_parked();
        window
            .update(cx, |shell, window, _| {
                window.refresh();
                shell.terminals.contains_key(&tab_id)
            })
            .unwrap()
    });
    let shown = |cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, _| {
                let tab = shell.tabs.tab(&tab_id).expect("the tab");
                let name = kept_target(tab.profile.as_ref())
                    .and_then(|target| target.terminal.name.clone());
                (tab.title.clone(), name)
            })
            .unwrap()
    };
    assert_eq!(shown(cx), ("deploys · box".into(), Some("deploys".into())));
    let changed = window
        .update(cx, |shell, _, cx| {
            let renamed = TerminalServerMessage::KeptSession {
                name: Some("rollouts".into()),
            };
            shell.on_session_message(&tab_id, renamed, cx)
        })
        .unwrap();
    cx.run_until_parked();
    // The hub changed the tabs itself.
    assert!(!changed);
    assert_eq!(
        shown(cx),
        ("rollouts · box".into(), Some("rollouts".into()))
    );
}

/// A tab restored from a workspace replays its stored output first, then offers to
/// reconnect below it.
#[gpui::test]
fn a_restored_tab_replays_its_stored_output(cx: &mut TestAppContext) {
    let fx = Fixture::start(|_| {});
    let window = main_window(&fx, cx);
    let tab_id = window
        .update(cx, |shell, _, _| {
            shell.prefs.restore_scrollback = true;
            let id = shell.tabs.open(muxus_app::model::ssh_profile("box"), "box");
            if let Some(tab) = shell.tabs.tabs.iter_mut().find(|tab| tab.id == id) {
                tab.restored = true;
                tab.connect_on_mount = false;
            }
            id
        })
        .unwrap();
    fx.runtime
        .block_on(fx.backend.save_terminal_snapshot(
            &tab_id,
            "remembered output\r\n",
            Some(muxus_term::scrollback::TERMINAL_SNAPSHOT_FORMAT_VERSION),
        ))
        .unwrap();
    window
        .update(cx, |shell, window, cx| {
            shell.tabs_changed(cx);
            window.refresh();
        })
        .unwrap();
    wait_until(cx, Duration::from_secs(10), "the replay", |cx| {
        window
            .update(cx, |shell, window, cx| {
                window.refresh();
                shell.terminals.get(&tab_id).is_some_and(|terminal| {
                    let text = terminal.view.read(cx).emulator().buffer_text();
                    text.contains("remembered output") && text.contains("Press any key")
                })
            })
            .unwrap()
    });
    let text = window
        .update(cx, |shell, _, cx| {
            shell.terminals[&tab_id]
                .view
                .read(cx)
                .emulator()
                .buffer_text()
        })
        .unwrap();
    let replay = text.find("remembered output").unwrap();
    let notice = text.find("[restored session]").unwrap();
    assert!(replay < notice, "{text}");
}

/// A paced paste shows its progress on the tab and over the terminal while the backend types
/// it, and cancelling it there stops it.
#[gpui::test]
fn a_paced_paste_shows_its_progress_until_it_is_cancelled(cx: &mut TestAppContext) {
    let fx = Fixture::start(|_| {});
    let window = main_window(&fx, cx);
    let tab_id = window
        .update(cx, |shell, window, cx| {
            let id = shell.tabs.open(muxus_app::model::ssh_profile("box"), "box");
            shell.tabs_changed(cx);
            window.refresh();
            id
        })
        .unwrap();
    wait_connected(&window, &tab_id, cx);
    let progress = |cx: &mut TestAppContext| {
        // The session pump yields to frames on a timer, which only a moving clock fires.
        cx.executor().advance_clock(Duration::from_millis(20));
        cx.run_until_parked();
        window
            .update(cx, |shell, window, _| {
                // The tab's ring and the overlay draw from it.
                window.refresh();
                shell.paste_progress(&tab_id)
            })
            .unwrap()
    };
    assert_eq!(progress(cx), None);
    // Two seconds after each line: the paste is still running when it is looked at.
    window
        .update(cx, |shell, _, cx| {
            shell.paste_into_session(&tab_id, "true\ntrue\ntrue\n", Some(2_000), true, cx)
        })
        .unwrap();
    wait_until(cx, Duration::from_secs(10), "the progress", |cx| {
        progress(cx).is_some()
    });
    let running = progress(cx).unwrap();
    assert_eq!(running.lines, 3);
    assert!(running.label().starts_with("Pasting line "));
    window
        .update(cx, |shell, _, cx| shell.cancel_paste(&tab_id, cx))
        .unwrap();
    wait_until(cx, Duration::from_secs(10), "the cancel", |cx| {
        progress(cx).is_none()
    });
}

/// A paced paste follows the output like typing does: the selection goes as it is sent.
#[gpui::test]
fn a_paced_paste_drops_the_selection(cx: &mut TestAppContext) {
    let fx = Fixture::start(|_| {});
    let window = main_window(&fx, cx);
    let tab_id = window
        .update(cx, |shell, window, cx| {
            let id = shell.tabs.open(muxus_app::model::ssh_profile("box"), "box");
            shell.tabs_changed(cx);
            window.refresh();
            id
        })
        .unwrap();
    wait_connected(&window, &tab_id, cx);
    let selected = window
        .update(cx, |shell, _, cx| {
            let view = shell.terminals[&tab_id].view.clone();
            view.update(cx, |view, cx| {
                view.write_output(b"some output\r\n", cx);
                view.select_all(cx);
            });
            let selected = view.read(cx).has_selection();
            shell.paste_into_session(&tab_id, "true\n", Some(2_000), true, cx);
            (selected, view.read(cx).has_selection())
        })
        .unwrap();
    assert_eq!(selected, (true, false));
    window
        .update(cx, |shell, _, cx| shell.cancel_paste(&tab_id, cx))
        .unwrap();
}

/// A paste the host takes at once waits for a paced paste that is running instead of landing
/// between its lines. The test server echoes, and the host's Enter is a bare CR: in order the
/// line reads "twothree", while "three" sent early would have gone out after "one".
#[gpui::test]
fn an_unpaced_paste_waits_for_a_running_paced_paste(cx: &mut TestAppContext) {
    let fx = Fixture::start(|_| {});
    let window = main_window(&fx, cx);
    let tab_id = window
        .update(cx, |shell, window, cx| {
            let id = shell.tabs.open(muxus_app::model::ssh_profile("box"), "box");
            shell.tabs_changed(cx);
            window.refresh();
            id
        })
        .unwrap();
    wait_connected(&window, &tab_id, cx);
    window
        .update(cx, |shell, _, cx| {
            shell.paste_into_session(&tab_id, "one\ntwo", Some(300), true, cx);
            shell.paste_into_session(&tab_id, "three", None, true, cx);
        })
        .unwrap();
    wait_until(cx, Duration::from_secs(10), "both pastes", |cx| {
        cx.executor().advance_clock(Duration::from_millis(20));
        cx.run_until_parked();
        window
            .update(cx, |shell, _, cx| {
                let text = shell.terminals[&tab_id]
                    .view
                    .read(cx)
                    .emulator()
                    .buffer_text();
                text.contains("twothree")
            })
            .unwrap()
    });
}

/// A program reporting with OSC 7501 marks its tab: work in progress until the next prompt,
/// a finished result until the tab is looked at.
#[gpui::test]
fn programs_mark_their_tab_until_it_is_looked_at(cx: &mut TestAppContext) {
    use muxus_term::program_status::ProgramState;

    let fx = Fixture::start(|_| {});
    let window = main_window(&fx, cx);
    let build = window
        .update(cx, |shell, window, cx| {
            let build = shell
                .tabs
                .open(muxus_app::model::ssh_profile("box"), "build");
            shell.tabs_changed(cx);
            window.refresh();
            build
        })
        .unwrap();
    wait_connected(&window, &build, cx);
    // The user is in another window.
    window
        .update(cx, |shell, _, _| shell.window_active = false)
        .unwrap();
    let output = |cx: &mut TestAppContext, data: &str| {
        window
            .update(cx, |shell, window, cx| {
                let view = shell.terminals[&build].view.clone();
                view.update(cx, |view, cx| view.write_output(data.as_bytes(), cx));
                window.refresh();
            })
            .unwrap();
        cx.run_until_parked();
    };
    let shown = |cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, _| {
                shell
                    .program_status
                    .summary(&build)
                    .map(|record| (record.state, record.app))
            })
            .unwrap()
    };

    output(cx, "\x1b]7501;state=working:app=make\x07");
    assert_eq!(
        shown(cx),
        Some((ProgramState::Working, Some("make".into())))
    );
    // A new prompt ends the work in progress.
    output(cx, "\x1b]133;A\x07");
    assert_eq!(shown(cx), None);

    // The build finishes while nobody looks: the result stays, past the next prompt.
    output(cx, "\x1b]7501;state=error:app=make\x07\x1b]133;A\x07");
    assert_eq!(shown(cx), Some((ProgramState::Error, Some("make".into()))));
    // Coming back to the window with the tab active is looking at it.
    window
        .update(cx, |shell, window, _| {
            shell.window_active = true;
            window.refresh();
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(shown(cx), None);
    // A result that finishes in the tab being watched never shows.
    output(cx, "\x1b]7501;state=done:id=again\x07");
    assert_eq!(shown(cx), None);

    // Turned off, reports are not taken in.
    window
        .update(cx, |shell, _, cx| {
            shell.prefs.show_program_status = false;
            shell.refresh_terminal_settings(cx);
        })
        .unwrap();
    output(cx, "\x1b]7501;state=blocked:id=x\x07");
    assert_eq!(shown(cx), None);
}

/// Open `count` blank tabs titled "t0", "t1"... in the active pane, laid out once.
fn blank_tabs(
    window: &WindowHandle<AppShell>,
    count: usize,
    cx: &mut TestAppContext,
) -> Vec<String> {
    let ids = window
        .update(cx, |shell, window, cx| {
            let ids: Vec<String> = (0..count)
                .map(|index| {
                    let id = shell.tabs.open_empty();
                    shell.tabs.update(
                        &id,
                        muxus_app::state::tabs::TabPatch {
                            title: Some(format!("t{index}")),
                            ..Default::default()
                        },
                    );
                    id
                })
                .collect();
            shell.tabs_changed(cx);
            window.refresh();
            ids
        })
        .unwrap();
    cx.run_until_parked();
    ids
}

/// The titles of the active pane's tabs, in order.
fn strip_titles(window: &WindowHandle<AppShell>, cx: &mut TestAppContext) -> Vec<String> {
    window
        .update(cx, |shell, _, _| {
            let pane = shell.tabs.active_pane_id.clone();
            shell
                .tabs
                .pane_tabs(&pane)
                .iter()
                .map(|tab| tab.title.clone())
                .collect()
        })
        .unwrap()
}

type PxBounds = muxus_ui::gpui_kit::Bounds<muxus_ui::gpui_kit::Pixels>;

/// Where tab `id` is painted once every slide has arrived.
fn tab_bounds(window: &WindowHandle<AppShell>, id: &str, cx: &mut TestAppContext) -> PxBounds {
    // Tests have no clock to run the slides: land them.
    window
        .update(cx, |shell, window, _| {
            shell.tab_motion.slides.clear();
            window.refresh();
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |shell, _, _| shell.geometry.tabs.borrow()[id])
        .unwrap()
}

/// A strip from `first`'s top-left, `width` wide.
fn strip_from(first: PxBounds, width: f32) -> PxBounds {
    muxus_ui::gpui_kit::Bounds {
        origin: first.origin,
        size: muxus_ui::gpui_kit::size(muxus_ui::gpui_kit::px(width), first.size.height),
    }
}

/// `TabStrip.tsx` drags: a tab dragged along its own strip resorts it live (a pinned
/// tab stays among the pinned ones), and a tab from another pane shows where it lands
/// and goes there when dropped.
#[gpui::test]
fn dragged_tabs_resort_live_and_land_where_the_line_shows(cx: &mut TestAppContext) {
    use muxus_app::state::tabs::Edge;
    use muxus_app::state::workspace_layout::PaneDirection;
    use muxus_ui::gpui_kit::{point, px};

    let fx = Fixture::start(|_| {});
    let window = main_window(&fx, cx);
    let ids = blank_tabs(&window, 3, cx);
    let over = |cx: &mut TestAppContext, dragged: &str, x: muxus_ui::gpui_kit::Pixels| {
        let mut first = tab_bounds(&window, &ids[0], cx);
        first.origin.x = px(0.);
        let strip = strip_from(first, 4000.);
        window
            .update(cx, |shell, window, cx| {
                // No slide is settling in a test.
                shell.tab_motion.settle_until = None;
                let pane = shell.tabs.active_pane_id.clone();
                shell.tab_dragged_over(&pane, dragged, point(x, strip.center().y), strip, cx);
                window.refresh();
            })
            .unwrap();
        cx.run_until_parked();
    };
    assert_eq!(strip_titles(&window, cx), ["t0", "t1", "t2"]);
    // "t0" dragged over the right half of "t2" moves behind it, live.
    let third = tab_bounds(&window, &ids[2], cx);
    over(cx, &ids[0], third.right() - px(5.));
    assert_eq!(strip_titles(&window, cx), ["t1", "t2", "t0"]);
    // Past the last tab: to the end of its group.
    let last = tab_bounds(&window, &ids[0], cx);
    over(cx, &ids[1], last.right() + px(40.));
    assert_eq!(strip_titles(&window, cx), ["t2", "t0", "t1"]);

    // A pinned tab never mixes with the others.
    window
        .update(cx, |shell, window, cx| {
            shell.tabs.set_pinned(&ids[2], true);
            shell.tabs_changed(cx);
            window.refresh();
        })
        .unwrap();
    cx.run_until_parked();
    let pinned = tab_bounds(&window, &ids[2], cx);
    over(cx, &ids[1], pinned.left() + px(5.));
    assert_eq!(strip_titles(&window, cx), ["t2", "t0", "t1"]);

    // A second pane: "t1" dragged over its strip shows the line, and the drop lands there.
    let (left_pane, right_pane) = window
        .update(cx, |shell, window, cx| {
            let left = shell.tabs.active_pane_id.clone();
            shell
                .tabs
                .move_tab_to_new_pane(&ids[0], PaneDirection::Right);
            let right = shell.tabs.active_pane_id.clone();
            shell.tabs_changed(cx);
            window.refresh();
            (left, right)
        })
        .unwrap();
    cx.run_until_parked();
    let target = tab_bounds(&window, &ids[0], cx);
    window
        .update(cx, |shell, _, cx| {
            shell.tab_dragged_over(
                &right_pane,
                &ids[1],
                point(target.left() + px(5.), target.center().y),
                strip_from(target, 400.),
                cx,
            );
            assert_eq!(
                shell.tab_motion.drop,
                Some(super::tab_drag::TabDropIndicator {
                    pane_id: right_pane.clone(),
                    target: Some(ids[0].clone()),
                    edge: Edge::Before,
                })
            );
            shell.drop_tab(&ids[1], &right_pane, Some(&ids[0]), Edge::Before, cx);
            assert_eq!(shell.tab_motion.drop, None);
            let titles = |pane: &str| -> Vec<String> {
                shell
                    .tabs
                    .pane_tabs(pane)
                    .iter()
                    .map(|tab| tab.title.clone())
                    .collect()
            };
            assert_eq!(titles(&right_pane), ["t1", "t0"]);
            assert_eq!(titles(&left_pane), ["t2"]);
        })
        .unwrap();
}

/// A tab from another window lands beside the tab it was let go over, keeping its
/// title and flag (`adoptTransferredTab`).
#[gpui::test]
fn a_tab_from_another_window_lands_beside_the_tab_under_the_pointer(cx: &mut TestAppContext) {
    use muxus_ui::gpui_kit::{point, px};

    let fx = Fixture::start(|_| {});
    let window = main_window(&fx, cx);
    let ids = blank_tabs(&window, 2, cx);
    let first = tab_bounds(&window, &ids[0], cx);
    window
        .update(cx, |shell, _, cx| {
            let mut moved = shell.tabs.tab(&ids[1]).unwrap().clone();
            moved.title = "router".into();
            moved.color = Some(muxus_ui::theme::TAB_FLAG_COLORS[0].into());
            shell.adopt_tab(
                moved,
                None,
                point(first.right() - px(4.), first.center().y),
                cx,
            );
        })
        .unwrap();
    assert_eq!(strip_titles(&window, cx), ["t0", "router", "t1"]);
    let adopted = window
        .update(cx, |shell, _, _| shell.tabs.active_tab().cloned())
        .unwrap()
        .unwrap();
    assert_eq!(
        adopted.color.as_deref(),
        Some(muxus_ui::theme::TAB_FLAG_COLORS[0])
    );
}

/// `ToastHost`: errors and warnings can be copied; details unfold below the message and
/// keep the toast up until it is dismissed.
#[gpui::test]
fn toasts_offer_copy_and_details(cx: &mut TestAppContext) {
    use muxus_ui::theme::Status;

    let fx = Fixture::start(|_| {});
    let window = main_window(&fx, cx);
    window
        .update(cx, |shell, _, cx| {
            shell.show_toast_with_details(
                Status::Error,
                "Could not save 3 hosts.",
                Some("router-1: permission denied".into()),
                cx,
            );
            let toast = shell.toast.clone().unwrap();
            assert!(toast.copyable() && toast.sticky());
            assert_eq!(
                toast.copy_text(),
                "Could not save 3 hosts.\n\nrouter-1: permission denied"
            );
            shell.show_toast(Status::Success, "Saved.", cx);
            let toast = shell.toast.clone().unwrap();
            assert!(!toast.copyable() && !toast.sticky() && toast.details.is_none());
        })
        .unwrap();
}

/// Ctrl+Space closed the app instead of showing the command menu: the menu asked the window
/// for the terminal's caret while the window was still opening it, and reading the window
/// mid-update panicked. The window hands the caret to the menu now.
#[gpui::test]
fn the_command_menu_opens_over_a_connected_terminal(cx: &mut TestAppContext) {
    let fx = Fixture::start(|_| {});
    let window = main_window(&fx, cx);
    let tab_id = window
        .update(cx, |shell, window, cx| {
            let id = shell.tabs.open(muxus_app::model::ssh_profile("box"), "box");
            shell.tabs_changed(cx);
            window.refresh();
            id
        })
        .unwrap();
    wait_connected(&window, &tab_id, cx);
    let opened = window
        .update(cx, |shell, window, cx| shell.open_command_menu(window, cx))
        .unwrap();
    assert!(opened);
    let mounted = window
        .update(cx, |shell, _, _| {
            shell
                .overlays
                .iter()
                .any(|overlay| overlay.key == "command-menu")
        })
        .unwrap();
    assert!(mounted);
}

/// `tests/unit/client/dial-prompts.test.ts`. The window's prompt host is its queue of
/// questions: one that a dial outside any tab asks is answered over its reply
/// (`AppShell::queue_prompt`), and a dial that gives up takes its questions back
/// (`AppShell::close_prompts_of`), which drops the reply: its asker reads that as a cancel.
mod window_dial_prompts {
    use async_channel::{Receiver, TryRecvError};
    use muxus_app::features::forwarding::start::DialAnswer;
    use muxus_core::protocol::AuthPromptResponse;

    use super::*;
    use crate::ui::prompts::{PromptAnswer, PromptReply, SessionPrompt};

    fn request() -> SessionPrompt {
        let request = serde_json::json!({
            "name": "Sign in",
            "instructions": "",
            "prompts": [{ "prompt": "Password:", "echo": false }],
        });
        SessionPrompt::Auth(serde_json::from_value(request).unwrap())
    }

    fn key() -> SessionPrompt {
        let key = serde_json::json!({
            "host": "h",
            "port": 22,
            "fingerprint": "SHA256:test",
            "keyType": "ed25519",
            "state": "new",
        });
        SessionPrompt::HostKey(serde_json::from_value(key).unwrap())
    }

    /// Ask the window a question as the dial named `dial` does; its answer arrives on what
    /// is returned.
    fn ask(
        window: &WindowHandle<AppShell>,
        dial: &str,
        prompt: SessionPrompt,
        cx: &mut TestAppContext,
    ) -> Receiver<DialAnswer> {
        let (reply, answer) = async_channel::bounded(1);
        window
            .update(cx, |shell, _, cx| {
                shell.queue_prompt(dial.into(), prompt, Some(PromptReply::Tunnel(reply)), cx);
            })
            .unwrap();
        answer
    }

    /// The questions that wait in the window, oldest first.
    fn shown(window: &WindowHandle<AppShell>, cx: &mut TestAppContext) -> Vec<SessionPrompt> {
        window
            .update(cx, |shell, _, _| {
                shell
                    .prompts
                    .iter()
                    .map(|(_, prompt)| prompt.clone())
                    .collect()
            })
            .unwrap()
    }

    /// Answer the question on screen, as its dialog does.
    fn resolve(window: &WindowHandle<AppShell>, answer: PromptAnswer, cx: &mut TestAppContext) {
        window
            .update(cx, |shell, window, cx| {
                shell.sync_prompt_dialog(window, cx);
                let (dialog, _) = shell.prompt_dialog.as_ref().expect("a question on screen");
                dialog.clone().update(cx, |_, cx| cx.emit(answer));
            })
            .unwrap();
        cx.run_until_parked();
    }

    #[gpui::test]
    fn queues_a_prompt_and_passes_the_answer_back(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let window = main_window(&fx, cx);
        let answer = ask(&window, "dial", request(), cx);
        let waiting = shown(&window, cx);
        assert_eq!(waiting.len(), 1);
        assert!(matches!(waiting[0], SessionPrompt::Auth(_)));
        let response = AuthPromptResponse {
            answers: vec!["x".into()],
            ..AuthPromptResponse::default()
        };
        resolve(&window, PromptAnswer::Auth(Some(response.clone())), cx);
        assert_eq!(answer.try_recv(), Ok(DialAnswer::Auth(Some(response))));
    }

    #[gpui::test]
    fn closing_one_panel_leaves_a_different_panels_prompt_answerable(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let window = main_window(&fx, cx);
        let cancelled = ask(&window, "panel", request(), cx);
        let other = ask(&window, "other", key(), cx);
        window
            .update(cx, |shell, _, cx| shell.close_prompts_of("panel", cx))
            .unwrap();
        assert_eq!(cancelled.try_recv(), Err(TryRecvError::Closed));
        let waiting = shown(&window, cx);
        assert_eq!(waiting.len(), 1);
        assert!(matches!(waiting[0], SessionPrompt::HostKey(_)));
        resolve(&window, PromptAnswer::HostKey(true), cx);
        assert_eq!(other.try_recv(), Ok(DialAnswer::HostKey(true)));
    }

    /// A dial asks one question at a time here, so the one that waits is taken back, where the
    /// TypeScript test has two of one dial waiting. And a dial that gave up asks nothing more:
    /// the window has no question of it to refuse.
    #[gpui::test]
    fn takes_back_waiting_prompts_and_answers_them_as_cancelled_when_the_dial_gives_up(
        cx: &mut TestAppContext,
    ) {
        let fx = Fixture::start(|_| {});
        let window = main_window(&fx, cx);
        let auth = ask(&window, "dial", request(), cx);
        assert_eq!(shown(&window, cx).len(), 1);

        window
            .update(cx, |shell, _, cx| shell.close_prompts_of("dial", cx))
            .unwrap();

        assert_eq!(auth.try_recv(), Err(TryRecvError::Closed));
        assert_eq!(shown(&window, cx).len(), 0);
    }
}

/// A host dragged out of the Hosts panel and let go over a tab strip opens in that strip's
/// pane; over a tab, it is shown beside it (`useTabDrop.ts`, `openDraggedHosts`).
#[gpui::test]
fn hosts_dragged_out_of_the_panel_open_where_they_are_dropped(cx: &mut TestAppContext) {
    use muxus_app::hosts::ManagedHost;
    use muxus_app::model::{Catalog, ResolvedHostSettings, SshHostEntry};
    use muxus_app::sidebar::tree_dnd::{DragSource, DraggedHost};

    let fx = Fixture::start(|_| {});
    let window = main_window(&fx, cx);
    let entry = |alias: &str| SshHostEntry {
        alias: alias.into(),
        aliases: vec![alias.into()],
        file: "/home/test/.ssh/config".into(),
        resolved: ResolvedHostSettings {
            hostname: "127.0.0.1".into(),
            port: 1,
            ..Default::default()
        },
        metadata: None,
        description: None,
        options: Default::default(),
    };
    let keys: Vec<String> = ["alpha", "beta"]
        .iter()
        .map(|alias| ManagedHost::ssh(entry(alias)).key())
        .collect();
    let drag = |keys: &[String]| DragSource::Host {
        hosts: keys
            .iter()
            .map(|key| DraggedHost {
                host_key: key.clone(),
                parent_key: String::new(),
            })
            .collect(),
    };
    let (pane, first) = window
        .update(cx, |shell, _, cx| {
            let mut catalog = Catalog::default();
            catalog.ssh.hosts = vec![entry("alpha"), entry("beta")];
            shell.set_catalog(catalog, cx);
            let pane = shell.tabs.active_pane_id.clone();
            // Past the last tab of the strip: a tab in that pane.
            shell.sidebar.update(cx, |sidebar, _| {
                sidebar.drag.source = Some(drag(&keys[..1]))
            });
            shell.drop_sidebar_hosts(&pane, None, cx);
            let first = shell.tabs.tabs.last().expect("a tab").clone();
            (pane, first)
        })
        .unwrap();
    assert_eq!(first.pane_id, pane);
    assert_eq!(first.title, "alpha");
    window
        .update(cx, |shell, _, cx| {
            assert!(
                shell.sidebar.read(cx).drag.source.is_none(),
                "the drag is over"
            );
            // On a tab: beside it, in a view of its own.
            shell.sidebar.update(cx, |sidebar, _| {
                sidebar.drag.source = Some(drag(&keys[1..]))
            });
            shell.drop_sidebar_hosts(&pane, Some(&first.id), cx);
            let second = shell.tabs.tabs.last().expect("a tab");
            assert_eq!(second.title, "beta");
            assert_eq!(shell.tabs.tabs.len(), 2);
            // Nothing dragged, nothing opened.
            shell.drop_sidebar_hosts(&pane, None, cx);
            assert_eq!(shell.tabs.tabs.len(), 2);
        })
        .unwrap();
}

/// A tab of the hosts gets its view when the window is next drawn, and what the view asks
/// for is the window's to do: the layout it switches to is the preference `hostsTabView`.
#[gpui::test]
fn the_hosts_tab_is_mounted_and_its_layout_is_the_preference(cx: &mut TestAppContext) {
    use muxus_app::features::hosts_tab::HostsTabEvent;
    use muxus_store::prefs::state::HostsTabView;

    let fx = Fixture::start(|_| {});
    let window = main_window(&fx, cx);
    let id = window
        .update(cx, |shell, window, cx| {
            let id = shell.tabs.open_hosts();
            shell.tabs_changed(cx);
            window.refresh();
            id
        })
        .unwrap();
    cx.run_until_parked();
    let view = window
        .update(cx, |shell, _, _| shell.hosts_tab_of(&id))
        .unwrap()
        .expect("the view of the hosts tab");
    assert_eq!(
        window
            .update(cx, |shell, _, _| shell.prefs.hosts_tab_view)
            .unwrap(),
        HostsTabView::Cards
    );
    view.update(cx, |_, cx| {
        cx.emit(HostsTabEvent::SetView(HostsTabView::Table))
    });
    cx.run_until_parked();
    assert_eq!(
        window
            .update(cx, |shell, _, _| shell.prefs.hosts_tab_view)
            .unwrap(),
        HostsTabView::Table
    );
}

// The window's Rex hub (`ui/rex.rs`).

const KEPT_HOST: &str = "ssh:box";

/// What a hub keeps of a host its Rex server was read on, with one session, as it is stored.
fn stored_rex_host() -> String {
    stored_rex_host_with(&["work"])
}

/// A Rex server that runs and keeps these sessions, each of one terminal.
fn rex_with(sessions: &[&str]) -> muxus_core::rex::RexEnvironment {
    let sessions = sessions
        .iter()
        .map(|name| {
            serde_json::from_value(serde_json::json!({
                "id": format!("session:{name}"),
                "label": name,
                "windows": [{
                    "id": format!("window:{name}"),
                    "label": "w",
                    "terminals": [{ "id": format!("block:{name}"), "label": "shell" }],
                    "layout": { "terminal": format!("block:{name}") },
                }],
            }))
            .unwrap()
        })
        .collect();
    muxus_core::rex::RexEnvironment {
        version: None,
        running: true,
        sessions,
    }
}

/// The same host with these sessions.
fn stored_rex_host_with(sessions: &[&str]) -> String {
    use muxus_app::features::environments::model::EnvironmentHost;
    use muxus_app::features::rex::hosts::{Found, KeptFound, RexHosts};
    let host = EnvironmentHost {
        key: KEPT_HOST.into(),
        label: "box".into(),
        profile: Some(muxus_core::protocol::SshProfile::new("box")),
        ..EnvironmentHost::default()
    };
    let mut hosts = RexHosts::default();
    hosts.remember(
        &host,
        &KeptFound {
            rex: Found::Read(rex_with(sessions)),
            ..KeptFound::default()
        },
        1_796_724_000_000,
    );
    hosts.stored()
}

/// The window's hub, once it has read what is stored, holding one remembered host.
fn hub_with_a_host(
    window: &WindowHandle<AppShell>,
    cx: &mut TestAppContext,
) -> gpui::Entity<muxus_app::features::rex::hub::RexHub> {
    let hub = window
        .update(cx, |shell, _, cx| shell.rex_hub(cx))
        .unwrap()
        .expect("a window on a backend has a hub");
    wait_until(cx, Duration::from_secs(10), "the stored hosts", |cx| {
        cx.run_until_parked();
        hub.read_with(cx, |hub, _| hub.loaded())
    });
    let stored = stored_rex_host();
    hub.update(cx, |hub, cx| hub.stored_changed(Some(&stored), cx));
    cx.run_until_parked();
    hub
}

fn listed_hosts(window: &WindowHandle<AppShell>, cx: &mut TestAppContext) -> Vec<String> {
    window
        .update(cx, |shell, _, cx| {
            let (listings, _) = shell.kept_listings(cx);
            listings
                .iter()
                .map(|listing| listing.host.key.clone())
                .collect()
        })
        .unwrap()
}

/// The Hosts panel lists what the window's hub holds, and what the panel and a host's menu
/// change goes through the hub, which keeps it in the client state.
#[gpui::test]
fn the_hosts_panel_lists_what_the_rex_hub_holds_and_changes_it_through_the_hub(
    cx: &mut TestAppContext,
) {
    use super::sidebar::SidebarAction;
    use super::sidebar_menus::KeptAsk;
    let fx = Fixture::start(|_| {});
    let window = main_window(&fx, cx);
    let hub = hub_with_a_host(&window, cx);
    assert_eq!(listed_hosts(&window, cx), [KEPT_HOST]);

    // Folding the sessions beneath the row is the hub's to keep.
    window
        .update(cx, |shell, window, cx| {
            shell.on_hosts_panel_action(
                SidebarAction::FoldSessions {
                    key: KEPT_HOST.into(),
                    folded: true,
                },
                window,
                cx,
            )
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(
        hub.read_with(cx, |hub, _| hub.hosts().collapsed.clone()),
        [KEPT_HOST]
    );
    let folded = window
        .update(cx, |shell, _, cx| shell.kept_listings(cx).1)
        .unwrap();
    assert!(folded.contains(KEPT_HOST));

    // "Hide its Rex sessions" takes the host out of the list, and the hub writes it.
    window
        .update(cx, |shell, _, cx| {
            shell.on_kept_ask(KEPT_HOST, KeptAsk::Hide(true), cx)
        })
        .unwrap();
    cx.run_until_parked();
    assert!(listed_hosts(&window, cx).is_empty());
    assert_eq!(
        hub.read_with(cx, |hub, _| hub.hosts().hosts[KEPT_HOST].hidden),
        Some(true)
    );
    wait_until(cx, Duration::from_secs(10), "the stored item", |cx| {
        cx.run_until_parked();
        fx.runtime
            .block_on(fx.backend.client_state_item("muxus-rex-hosts"))
            .ok()
            .flatten()
            .is_some_and(|stored| stored.contains("\"hidden\":true"))
    });
}

/// What the hosts tab asks for a host that keeps sessions is the window's to do, as it is
/// for the rows of the Hosts panel: the place of a session among its neighbours, and for a
/// host that is not saved its menu and opening it as it was typed.
#[gpui::test]
fn the_hosts_tab_asks_the_window_for_what_a_host_that_keeps_sessions_offers(
    cx: &mut TestAppContext,
) {
    use super::sidebar_menus::SidebarMenu;
    use muxus_app::features::hosts_tab::{HostsTabEvent, UnsavedAsk};
    use muxus_app::features::rex::hosts::{Found, KeptFound, RexHosts};
    use muxus_app::features::rex::sessions::typed_rex_host;
    use muxus_app::state::tab_state::Edge;
    const TYPED: &str = "target:ops@staging";

    let fx = Fixture::start(|_| {});
    let window = main_window(&fx, cx);
    let hub = hub_with_a_host(&window, cx);
    // The saved host keeps two sessions, and beside it a host that was only typed keeps one.
    let mut hosts = RexHosts::from_stored(Some(&stored_rex_host_with(&["work", "logs"])));
    hosts.remember(
        &typed_rex_host("ops@staging").expect("a destination"),
        &KeptFound {
            rex: Found::Read(rex_with(&["rollout"])),
            ..KeptFound::default()
        },
        1_796_724_000_000,
    );
    hub.update(cx, |hub, cx| hub.stored_changed(Some(&hosts.stored()), cx));
    cx.run_until_parked();
    assert_eq!(listed_hosts(&window, cx), [KEPT_HOST, TYPED]);
    let id = window
        .update(cx, |shell, window, cx| {
            let id = shell.tabs.open_hosts();
            shell.tabs_changed(cx);
            window.refresh();
            id
        })
        .unwrap();
    cx.run_until_parked();
    let view = window
        .update(cx, |shell, _, _| shell.hosts_tab_of(&id))
        .unwrap()
        .expect("the view of the hosts tab");
    let order = |cx: &mut TestAppContext| {
        hub.read_with(cx, |hub, _| {
            hub.hosts().hosts[KEPT_HOST].session_order.clone()
        })
    };
    assert_eq!(order(cx), None);

    // A session dropped before another goes there, and the hub keeps the order.
    view.update(cx, |_, cx| {
        cx.emit(HostsTabEvent::PlaceSession {
            host: KEPT_HOST.into(),
            session: "session:logs".into(),
            target: "session:work".into(),
            edge: Edge::Before,
        })
    });
    cx.run_until_parked();
    assert_eq!(
        order(cx),
        Some(vec!["session:logs".to_string(), "session:work".to_string()])
    );

    // The menu of a host that is not saved is the one its row has in the panel.
    view.update(cx, |_, cx| {
        cx.emit(HostsTabEvent::UnsavedHost {
            key: TYPED.into(),
            ask: UnsavedAsk::Menu(gpui::Point::default()),
        })
    });
    cx.run_until_parked();
    window
        .update(cx, |shell, _, cx| {
            let sidebar = shell.sidebar.read(cx);
            assert!(matches!(
                &sidebar.menu,
                Some(SidebarMenu::KeptHost { key, .. }) if key == TYPED
            ));
        })
        .unwrap();

    // Its + opens one more session on what was typed.
    let titles = |cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, _| {
                let titles = shell.tabs.tabs.iter().map(|tab| tab.title.clone());
                titles.collect::<Vec<_>>()
            })
            .unwrap()
    };
    let before = titles(cx);
    view.update(cx, |_, cx| {
        cx.emit(HostsTabEvent::UnsavedHost {
            key: TYPED.into(),
            ask: UnsavedAsk::Open { new_session: true },
        })
    });
    cx.run_until_parked();
    let after = titles(cx);
    assert_eq!(after.len(), before.len() + 1, "{before:?} then {after:?}");
    assert_eq!(after.last().map(String::as_str), Some("ops@staging"));
}

/// What one window's hub writes, the hub of every other window reads again.
#[gpui::test]
fn a_second_window_follows_what_the_first_one_wrote_of_the_rex_hosts(cx: &mut TestAppContext) {
    use super::sidebar_menus::KeptAsk;
    let fx = Fixture::start(|_| {});
    let first = main_window(&fx, cx);
    let backend = fx.backend.clone();
    let second = cx.add_window(move |window, cx| {
        let mut shell = AppShell::new(
            Arc::new(BackendSource::new(backend)),
            muxus_app::model::Catalog::default(),
            FolderPrefs::default(),
            Default::default(),
            window,
            cx,
        );
        shell.install_window_features(None, window, cx);
        shell
    });
    let other = second
        .update(cx, |shell, _, cx| shell.rex_hub(cx))
        .unwrap()
        .expect("a hub");
    wait_until(
        cx,
        Duration::from_secs(10),
        "the second window's hub",
        |cx| {
            cx.run_until_parked();
            other.read_with(cx, |hub, _| hub.loaded())
        },
    );
    hub_with_a_host(&first, cx);
    assert!(other.read_with(cx, |hub, _| hub.hosts().hosts.is_empty()));

    // A change the first window writes reaches the second.
    first
        .update(cx, |shell, _, cx| {
            shell.on_kept_ask(KEPT_HOST, KeptAsk::Monitor(true), cx)
        })
        .unwrap();
    wait_until(cx, Duration::from_secs(10), "the other window", |cx| {
        cx.run_until_parked();
        other.read_with(cx, |hub, _| {
            hub.hosts()
                .hosts
                .get(KEPT_HOST)
                .is_some_and(|record| record.monitor_sessions == Some(true))
        })
    });
    assert_eq!(listed_hosts(&second, cx), [KEPT_HOST]);
}

/// New terminals are sessions of the server the setting names where that server was found on
/// the host, and an ordinary session where the launch asks for one.
#[gpui::test]
fn a_connect_starts_a_kept_session_where_new_terminals_are_set_to_be_one(cx: &mut TestAppContext) {
    use muxus_app::features::rex::tabs::{is_rex_tab, tab_server};
    use muxus_core::rex::SessionServer;
    use muxus_store::prefs::state::NewTerminalKind;
    let fx = Fixture::start(|_| {});
    let window = main_window(&fx, cx);
    hub_with_a_host(&window, cx);
    let (asked, kept, plain, tmux) = window
        .update(cx, |shell, _, cx| {
            let box_profile = || muxus_app::model::ssh_profile("box");
            // Set to ask: connecting itself opens the ordinary session.
            let asked = shell.new_terminals(false, cx).profile(box_profile(), None);
            shell.prefs.new_terminals = NewTerminalKind::Rex;
            let kept = shell.connect_to_target("box", "box", None, cx);
            let plain = shell.new_terminals(true, cx).profile(box_profile(), None);
            // No tmux was found there.
            shell.prefs.new_terminals = NewTerminalKind::Tmux;
            let tmux = shell.new_terminals(false, cx).profile(box_profile(), None);
            (asked, shell.tabs.tab(&kept).cloned(), plain, tmux)
        })
        .unwrap();
    assert_eq!(asked, muxus_app::model::ssh_profile("box"));
    assert_eq!(plain, muxus_app::model::ssh_profile("box"));
    assert_eq!(tmux, muxus_app::model::ssh_profile("box"));
    let kept = kept.expect("the tab");
    assert!(is_rex_tab(&kept));
    assert_eq!(tab_server(&kept), Some(SessionServer::Rex));
}

/// A host dropped on a pane, and hosts opened several at once, open what new terminals are
/// set to be, as a host does from its row; its files are browsed over an ordinary session.
#[gpui::test]
fn dropped_hosts_and_hosts_opened_together_follow_what_new_terminals_are_set_to_be(
    cx: &mut TestAppContext,
) {
    use super::sidebar::SidebarAction;
    use muxus_app::features::rex::tabs::is_rex_tab;
    use muxus_app::hosts::ManagedHost;
    use muxus_app::model::{Catalog, ResolvedHostSettings, SshHostEntry};
    use muxus_app::sidebar::tree_dnd::{DragSource, DraggedHost};
    use muxus_store::prefs::state::NewTerminalKind;

    let fx = Fixture::start(|_| {});
    let window = main_window(&fx, cx);
    hub_with_a_host(&window, cx);
    let entry = SshHostEntry {
        alias: "box".into(),
        aliases: vec!["box".into()],
        file: "/home/test/.ssh/config".into(),
        resolved: ResolvedHostSettings {
            hostname: "127.0.0.1".into(),
            port: 1,
            ..Default::default()
        },
        metadata: None,
        description: None,
        options: Default::default(),
    };
    let host = ManagedHost::ssh(entry.clone());
    assert_eq!(host.key(), KEPT_HOST);
    let (dropped, opened, files) = window
        .update(cx, |shell, window, cx| {
            let mut catalog = Catalog::default();
            catalog.ssh.hosts = vec![entry];
            shell.set_catalog(catalog, cx);
            shell.prefs.new_terminals = NewTerminalKind::Rex;
            // What the last tab is, which is then closed again.
            let last = |shell: &mut AppShell| {
                let tab = shell.tabs.tabs.last().expect("a tab").clone();
                shell.tabs.close(&tab.id);
                assert!(shell.tabs.tab(&tab.id).is_none());
                tab
            };
            // Dropped on the pane.
            let pane = shell.tabs.active_pane_id.clone();
            shell.sidebar.update(cx, |sidebar, _| {
                sidebar.drag.source = Some(DragSource::Host {
                    hosts: vec![DraggedHost {
                        host_key: host.key(),
                        parent_key: String::new(),
                    }],
                })
            });
            shell.drop_sidebar_hosts(&pane, None, cx);
            let dropped = last(shell);
            // Opened with others from the menu of a selection.
            shell.on_sidebar_action(&SidebarAction::OpenHosts(vec![host.clone()]), window, cx);
            let opened = last(shell);
            // Its files are browsed over an ordinary session, whatever new terminals are.
            shell.on_sidebar_action(&SidebarAction::OpenSftp(host.clone()), window, cx);
            let files = last(shell);
            (dropped, opened, files)
        })
        .unwrap();
    for tab in [&dropped, &opened, &files] {
        assert_eq!(tab.title, "box");
    }
    assert!(is_rex_tab(&dropped), "a dropped host");
    assert!(is_rex_tab(&opened), "a host opened with others");
    assert!(
        !is_rex_tab(&files),
        "the session its files are browsed over"
    );
}

#[test]
fn a_restored_tab_and_an_automatic_reconnect_connect_unattended() {
    use muxus_app::state::tabs::{IdGen, TabsState};
    let mut tabs = TabsState::with_pane("pane", IdGen::sequential());
    let id = tabs.open(muxus_app::model::ssh_profile("box"), "box");
    let mut tab = tabs.tab(&id).unwrap().clone();
    assert!(!super::rex::connects_unattended(&tab));
    tab.restored = true;
    assert!(super::rex::connects_unattended(&tab));
    // A reconnect the person asked for is theirs, also on a restored tab.
    tab.reconnect_request = 1;
    assert!(!super::rex::connects_unattended(&tab));
    tab.reconnect_unattended = true;
    assert!(super::rex::connects_unattended(&tab));
}
