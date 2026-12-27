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
            // The tests of these tabs are about the row of tabs a pane has of its own.
            shell.tabs.set_grouped(false);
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
                    group: false,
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
            moved.id = "tab-of-another-window".into();
            moved.title = "router".into();
            moved.color = Some(muxus_ui::theme::TAB_FLAG_COLORS[0].into());
            let place = point(first.right() - px(4.), first.center().y);
            assert!(shell.adopt_tab(moved.clone(), None, place, cx));
            // It arrives as it is, and a window holds a tab once.
            assert!(!shell.adopt_tab(moved, None, place, cx));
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

/// The window's bars: `layout/TopBar.tsx`, `components/WorkspaceMenu.tsx` and
/// `components/StatusBar.tsx`.
mod bars {
    use gpui::{Modifiers, MouseButton, VisualTestContext};
    use muxus_core::api::{CpuTime, DiskStats, HostStatsSample, MemoryStats, NetworkStats};
    use muxus_store::prefs::layout::StatusBarItem;
    use muxus_ui::gpui_kit::{point, px, size};

    use super::*;

    const GIB: u64 = 1 << 30;

    /// A host with a long name, `seconds` after its counters started.
    fn reading(seconds: u64) -> HostStatsSample {
        HostStatsSample {
            hostname: Some("edge-gateway-frankfurt-01.example.net".into()),
            os: Some("Debian GNU/Linux 12 (bookworm)".into()),
            kernel: Some("Linux 6.1.0-27-amd64".into()),
            uptime_seconds: Some(13. * 86_400. + seconds as f64),
            cpu_time: Some(CpuTime {
                total: seconds as f64 * 400.,
                idle: seconds as f64 * 304.,
            }),
            cores: Some(4),
            load_average: Some([0.31, 0.28, 0.22]),
            memory: Some(MemoryStats {
                total_bytes: 8 * GIB,
                available_bytes: 3 * GIB,
                swap_total_bytes: None,
                swap_free_bytes: None,
            }),
            network: Some(NetworkStats {
                interface: "eth0".into(),
                received_bytes: seconds * 1_840_000,
                sent_bytes: seconds * 2_610_000,
            }),
            users: Some(vec!["deploy".into()]),
            disk: Some(DiskStats {
                mount: "/".into(),
                total_bytes: 80 * GIB,
                used_bytes: 37 * GIB,
                available_bytes: 43 * GIB,
            }),
            disk_io: None,
            gpus: None,
        }
    }

    /// What the bar shows in a window `width` wide: every reading on its line with its width.
    fn readings_at(
        window: &WindowHandle<AppShell>,
        width: f32,
        cx: &mut TestAppContext,
    ) -> Vec<(StatusBarItem, f32)> {
        cx.simulate_window_resize((*window).into(), size(px(width), px(600.)));
        // One frame lays the row out, the next has the bounds it was painted at.
        for _ in 0..2 {
            window.update(cx, |_, window, _| window.refresh()).unwrap();
            cx.run_until_parked();
        }
        window
            .update(cx, |shell, _, _| shell.status_bar_readings())
            .unwrap()
    }

    /// `Stat` of `StatusBar.tsx`: no reading is cut in half. The system's name gives way
    /// first (`flex: 1 1 0px`), the host's keeps 80px (`flex: 1000 0 80px`) and is the first
    /// to get room back, and what still does not fit leaves from the end of the row, whole
    /// (`flex-wrap` in a row as high as the bar).
    #[gpui::test]
    fn a_narrow_window_drops_the_names_first_and_then_readings_from_the_end(
        cx: &mut TestAppContext,
    ) {
        let fx = Fixture::start(|_| {});
        let window = main_window(&fx, cx);
        let tab_id = window
            .update(cx, |shell, window, cx| {
                let id = shell.tabs.open(muxus_app::model::local_profile(), "bash");
                shell.tabs_changed(cx);
                window.refresh();
                id
            })
            .unwrap();
        wait_connected(&window, &tab_id, cx);
        window
            .update(cx, |shell, window, _| {
                shell.host_stats.pin_reading(600_000, reading(600));
                shell.host_stats.pin_reading(601_000, reading(601));
                window.refresh();
            })
            .unwrap();

        let all = window
            .update(cx, |shell, _, _| shell.prefs.status_bar_items.clone())
            .unwrap();
        assert_eq!(all.len(), 8, "every reading is on by default");
        let width_of = |shown: &[(StatusBarItem, f32)], item: StatusBarItem| {
            shown
                .iter()
                .find(|(shown, _)| *shown == item)
                .map(|(_, width)| *width)
        };

        let wide = readings_at(&window, 1600., cx);
        assert_eq!(
            wide.iter().map(|(item, _)| *item).collect::<Vec<_>>(),
            all,
            "a wide window shows every reading"
        );
        let host_name = width_of(&wide, StatusBarItem::Hostname).unwrap();
        let system_name = width_of(&wide, StatusBarItem::Os).unwrap();
        assert!(host_name > 80. && system_name > 24.);
        let fixed: Vec<(StatusBarItem, f32)> = wide
            .iter()
            .filter(|(item, _)| !matches!(item, StatusBarItem::Hostname | StatusBarItem::Os))
            .copied()
            .collect();

        let mut names_gave_way = false;
        let mut dropped = false;
        let mut count = all.len();
        let mut width = 1600.;
        while width >= 240. {
            let shown = readings_at(&window, width, cx);
            let items: Vec<StatusBarItem> = shown.iter().map(|(item, _)| *item).collect();
            assert_eq!(
                items,
                all[..items.len()],
                "readings leave from the end at {width}"
            );
            assert!(
                items.len() <= count,
                "a narrower window shows no more at {width}"
            );
            count = items.len();
            let host = width_of(&shown, StatusBarItem::Hostname).expect("the host's name stays");
            let system = width_of(&shown, StatusBarItem::Os).unwrap_or(0.);
            assert!(host >= 79.5 && host <= host_name + 0.5, "{host} at {width}");
            // The host's name has all of its room before the system's gets any.
            if system > 1. {
                assert!(host > host_name - 1.5, "{host} beside {system} at {width}");
            }
            // The other readings are whole or not there.
            for (item, full) in &fixed {
                if let Some(now) = width_of(&shown, *item) {
                    assert!(
                        (now - full).abs() < 0.5,
                        "{item:?} is {now} wide at {width}"
                    );
                }
            }
            if items.len() == all.len() && system < system_name - 1. {
                names_gave_way = true;
            }
            if items.len() < all.len() {
                assert!(names_gave_way, "the names give way before a reading leaves");
                dropped = true;
            }
            width -= 20.;
        }
        assert!(dropped && count < all.len());
    }

    use muxus_app::features::launcher::kit::{AskAnswer, AskDialog, AskRequest};
    use muxus_app::features::workspaces::actions::{NamedWorkspace, WorkspaceNameAction};
    use muxus_core::api::WorkspaceSummary;
    use muxus_ui::gpui_kit::Entity;

    use crate::ui::shell::ShellMenu;

    const NAME_DIALOG: &str = "workspace-name";
    const OPEN_DIALOG: &str = "workspace-open";

    /// A main window whose catalog of workspaces is read.
    fn window_with_workspaces(fx: &Fixture, cx: &mut TestAppContext) -> WindowHandle<AppShell> {
        let window = main_window(fx, cx);
        wait_until(cx, Duration::from_secs(20), "the workspaces", |cx| {
            window
                .update(cx, |shell, _, cx| {
                    let workspaces = shell.workspaces.as_ref().expect("a workspace runtime");
                    workspaces.read(cx).state().ready
                })
                .unwrap()
        });
        window
    }

    /// The question of kind `key` on screen: its dialog and what it asks.
    fn question(
        window: &WindowHandle<AppShell>,
        key: &str,
        cx: &mut TestAppContext,
    ) -> Option<(Entity<AskDialog>, AskRequest)> {
        cx.run_until_parked();
        window
            .update(cx, |shell, _, cx| {
                let overlay = shell.overlays.iter().find(|overlay| overlay.key == key)?;
                let dialog = overlay.view.clone().downcast::<AskDialog>().ok()?;
                let request = dialog.read(cx).request.clone();
                Some((dialog, request))
            })
            .unwrap()
    }

    /// Answer the question of kind `key`, as its dialog does.
    fn answer(
        window: &WindowHandle<AppShell>,
        key: &str,
        answer: AskAnswer,
        cx: &mut TestAppContext,
    ) {
        let (dialog, _) = question(window, key, cx).expect("a question on screen");
        window
            .update(cx, |_, _, cx| dialog.update(cx, |_, cx| cx.emit(answer)))
            .unwrap();
        cx.run_until_parked();
        assert!(question(window, key, cx).is_none(), "the question is gone");
    }

    /// The workspace this window shows and the catalog's names, sorted.
    fn workspaces_of(
        window: &WindowHandle<AppShell>,
        cx: &mut TestAppContext,
    ) -> (Option<WorkspaceSummary>, Vec<String>) {
        window
            .update(cx, |shell, _, cx| {
                let state = shell.workspaces.as_ref().unwrap().read(cx).state().clone();
                let mut names: Vec<String> = state
                    .workspaces
                    .iter()
                    .map(|workspace| workspace.name.clone())
                    .collect();
                names.sort();
                (state.active().cloned(), names)
            })
            .unwrap()
    }

    fn wait_for_active(window: &WindowHandle<AppShell>, name: &str, cx: &mut TestAppContext) {
        wait_until(cx, Duration::from_secs(20), name, |cx| {
            let (active, _) = workspaces_of(window, cx);
            let busy = window
                .update(cx, |shell, _, cx| {
                    shell.workspaces.as_ref().unwrap().read(cx).state().busy
                })
                .unwrap();
            !busy && active.is_some_and(|active| active.name == name)
        });
    }

    fn toast(window: &WindowHandle<AppShell>, cx: &mut TestAppContext) -> Option<String> {
        cx.run_until_parked();
        window
            .update(cx, |shell, _, _| {
                shell.toast.as_ref().map(|toast| toast.message.to_string())
            })
            .unwrap()
    }

    /// Save what the window shows under `name`, as "Save a copy as…" does once it has the name.
    fn save_as(window: &WindowHandle<AppShell>, name: &str, cx: &mut TestAppContext) {
        window
            .update(cx, |shell, _, cx| {
                shell.name_workspace(NamedWorkspace::SaveAs { name: name.into() }, cx)
            })
            .unwrap();
        wait_for_active(window, name, cx);
    }

    /// `tests/unit/client/workspace-actions.test.ts`, "naming a workspace", carried out by
    /// the window against the backend: a copy is saved under the name given and nothing when
    /// the question is dismissed, and a rename starts from the present name.
    #[gpui::test]
    fn the_workspace_menu_names_what_the_window_shows(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let window = window_with_workspaces(&fx, cx);
        let ask = |action: WorkspaceNameAction, cx: &mut TestAppContext| {
            window
                .update(cx, |shell, window, cx| {
                    shell.ask_workspace_name(action, window, cx)
                })
                .unwrap();
        };

        ask(WorkspaceNameAction::SaveAs, cx);
        let (_, asked) = question(&window, NAME_DIALOG, cx).expect("the name is asked for");
        assert_eq!(asked.title, "Save a copy of “Unsaved workspace”");
        assert_eq!(asked.confirm_label, "Save");
        let field = asked.prompt.expect("a field for the name");
        assert_eq!(field.label, "Workspace name");
        assert_eq!(field.initial_value, "Unsaved workspace copy");
        answer(&window, NAME_DIALOG, AskAnswer::Cancelled, cx);
        support::settle(cx, Duration::from_millis(200));
        assert_eq!(workspaces_of(&window, cx), (None, Vec::new()));

        ask(WorkspaceNameAction::SaveAs, cx);
        answer(&window, NAME_DIALOG, AskAnswer::Value("Lab".into()), cx);
        wait_for_active(&window, "Lab", cx);
        assert_eq!(
            toast(&window, cx).as_deref(),
            Some("Saved workspace “Lab”.")
        );

        let (lab, _) = workspaces_of(&window, cx);
        let lab = lab.unwrap();
        ask(
            WorkspaceNameAction::Rename {
                id: lab.id.clone(),
                previous_name: lab.name,
            },
            cx,
        );
        let (_, asked) = question(&window, NAME_DIALOG, cx).expect("the name is asked for");
        assert_eq!(asked.title, "Rename “Lab”");
        assert_eq!(asked.confirm_label, "Rename");
        assert_eq!(asked.prompt.unwrap().initial_value, "Lab");
        answer(
            &window,
            NAME_DIALOG,
            AskAnswer::Value("Laboratory".into()),
            cx,
        );
        wait_for_active(&window, "Laboratory", cx);
        assert_eq!(
            toast(&window, cx).as_deref(),
            Some("Renamed workspace to “Laboratory”.")
        );
        let (active, names) = workspaces_of(&window, cx);
        assert_eq!(active.unwrap().id, lab.id);
        assert_eq!(names, ["Laboratory"]);
    }

    /// `workspace-actions.test.ts`, "switching to a workspace": it opens at once when
    /// nothing would end, the one the window shows is left alone, and sessions that would
    /// end are asked about first: a no keeps them, a yes opens the workspace.
    #[gpui::test]
    fn switching_to_a_workspace_asks_first_when_sessions_would_end(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let window = window_with_workspaces(&fx, cx);
        save_as(&window, "Lab", cx);
        let lab = workspaces_of(&window, cx).0.unwrap();
        save_as(&window, "Night", cx);
        let night = workspaces_of(&window, cx).0.unwrap();
        let switch_to = |workspace: &WorkspaceSummary, cx: &mut TestAppContext| {
            window
                .update(cx, |shell, window, cx| {
                    shell.switch_workspace(workspace, window, cx)
                })
                .unwrap();
        };

        // Nothing would end: no question.
        switch_to(&lab, cx);
        assert!(question(&window, OPEN_DIALOG, cx).is_none());
        wait_for_active(&window, "Lab", cx);
        assert_eq!(
            toast(&window, cx).as_deref(),
            Some("Opened workspace “Lab”.")
        );

        // A session that would end.
        let tab_id = window
            .update(cx, |shell, window, cx| {
                let id = shell.tabs.open(muxus_app::model::local_profile(), "bash");
                shell.tabs_changed(cx);
                window.refresh();
                id
            })
            .unwrap();
        wait_connected(&window, &tab_id, cx);

        // The one this window shows is left alone.
        switch_to(&lab, cx);
        assert!(question(&window, OPEN_DIALOG, cx).is_none());

        switch_to(&night, cx);
        let (_, asked) = question(&window, OPEN_DIALOG, cx).expect("it asks first");
        assert_eq!(asked.title, "Open “Night”?");
        assert_eq!(
            asked.description.as_deref(),
            Some("This ends 1 live or connecting session.")
        );
        assert_eq!(asked.confirm_label, "Open");
        assert!(asked.prompt.is_none());
        answer(&window, OPEN_DIALOG, AskAnswer::Cancelled, cx);
        support::settle(cx, Duration::from_millis(200));
        assert_eq!(workspaces_of(&window, cx).0.unwrap().name, "Lab");
        let still_open = window
            .update(cx, |shell, _, _| shell.tabs.tab(&tab_id).is_some())
            .unwrap();
        assert!(still_open, "a no keeps the session");

        switch_to(&night, cx);
        answer(&window, OPEN_DIALOG, AskAnswer::Confirmed, cx);
        wait_for_active(&window, "Night", cx);
        assert_eq!(
            toast(&window, cx).as_deref(),
            Some("Opened workspace “Night”.")
        );
    }

    /// `TopBar.tsx`: entering focus mode closes the bar's open menu whichever way it is
    /// entered, the bar draws in both modes, and a hint names the chord the user bound.
    #[gpui::test]
    fn focus_mode_closes_the_bars_menu_and_hints_follow_the_keymap(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let window = window_with_workspaces(&fx, cx);
        window
            .update(cx, |shell, window, cx| {
                shell.open_workspace_menu(point(px(120.), px(44.)), cx);
                assert!(matches!(shell.menu, Some(ShellMenu::Workspaces { .. })));
                window.refresh();
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |shell, window, cx| {
                assert!(shell.run_command("app.focus-mode", window, cx));
                assert!(shell.focus_mode && shell.menu.is_none());
                window.refresh();
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |shell, window, cx| {
                assert!(shell.run_command("app.focus-mode", window, cx));
                assert!(!shell.focus_mode);

                let usual = shell.chord_tooltip("Enter focus mode", "app.focus-mode");
                assert_eq!(
                    usual,
                    crate::ui::top_bar::with_chord("Enter focus mode", "app.focus-mode")
                );
                shell
                    .prefs
                    .keybindings
                    .insert("app.focus-mode".into(), vec!["Ctrl+Alt+KeyJ".into()]);
                let bound = shell.chord_tooltip("Enter focus mode", "app.focus-mode");
                assert!(bound.starts_with("Enter focus mode · ") && bound != usual);
                assert!(bound.ends_with('J'), "{bound}");
                window.refresh();
            })
            .unwrap();
        cx.run_until_parked();
    }

    /// `keepFocusOnPress` of the two bars: a press on a bar is no reason to take the
    /// keyboard out of the terminal. Nothing around the bars takes the keyboard on a press
    /// today, so this holds with and without the bars' own guard; the test keeps it so
    /// when something around them becomes focusable.
    #[gpui::test]
    fn a_press_on_a_bar_leaves_the_keyboard_in_the_terminal(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let window = main_window(&fx, cx);
        let tab_id = window
            .update(cx, |shell, window, cx| {
                let id = shell.tabs.open(muxus_app::model::local_profile(), "bash");
                shell.tabs_changed(cx);
                window.refresh();
                id
            })
            .unwrap();
        wait_connected(&window, &tab_id, cx);
        window
            .update(cx, |shell, window, cx| {
                shell.focus_terminal(&tab_id, window, cx);
                window.refresh();
            })
            .unwrap();
        cx.run_until_parked();
        let (in_terminal, area) = window
            .update(cx, |_, window, cx| {
                (window.focused(cx), window.viewport_size())
            })
            .unwrap();
        assert!(in_terminal.is_some(), "the terminal has the keyboard");

        // Between the workspace's name and the buttons at the right; and on the status bar.
        let top = point(area.width / 2., px(26.));
        let bottom = point(area.width / 2., area.height - px(13.));
        // (The main button on the top bar starts the platform's window move, which the
        // test platform does not have.)
        for (at, button) in [(top, MouseButton::Right), (bottom, MouseButton::Left)] {
            let mut visual = VisualTestContext::from_window(window.into(), cx);
            visual.simulate_mouse_down(at, button, Modifiers::none());
            visual.simulate_mouse_up(at, button, Modifiers::none());
            cx.run_until_parked();
            let focused = window
                .update(cx, |_, window, cx| window.focused(cx))
                .unwrap();
            assert_eq!(focused, in_terminal, "a press of {button:?} at {at:?}");
        }
    }
}

/// The pane canvas: `layout/PaneCanvas.tsx`, `layout/SplitDivider.tsx`, `PaneHeading` of
/// `components/GroupControls.tsx` and `components/ToolPane.tsx`.
mod canvas {
    use gpui::{Entity, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, VisualTestContext};
    use muxus_app::features::host_monitor::view::HostMonitorEvent;
    use muxus_app::features::sftp::panel::{SftpPanel, SftpPanelEvent};
    use muxus_app::state::pane_actions::{self, ToolSource};
    use muxus_app::state::pane_canvas::{
        CanvasPlan, PaneHeader, ToolPaneShows, plan_canvas, tool_pane_shows,
    };
    use muxus_app::state::tab_views::TabViewPlace;
    use muxus_app::state::tabs::{TabPatch, TabStatus};
    use muxus_app::state::window_prefs;
    use muxus_app::state::workspace_layout::{PaneDirection, PaneTool, ViewSide};
    use muxus_core::protocol::AuthPromptResponse;
    use muxus_ui::gpui_kit::{Pixels, Point, point, px, size};

    use super::*;
    use crate::ui::prompts::{PromptAnswer, SessionPrompt};

    /// Two frames: one lays the canvas out, the next is drawn with the size it had.
    fn frames(window: &WindowHandle<AppShell>, cx: &mut TestAppContext) {
        for _ in 0..2 {
            window.update(cx, |_, window, _| window.refresh()).unwrap();
            cx.run_until_parked();
        }
    }

    /// A window of 1200 by 800 with nothing open.
    fn canvas_window(fx: &Fixture, cx: &mut TestAppContext) -> WindowHandle<AppShell> {
        let window = main_window(fx, cx);
        cx.simulate_window_resize(window.into(), size(px(1200.), px(800.)));
        frames(&window, cx);
        window
    }

    /// A tab of the host "box" that does not connect, so that no test waits for a session.
    fn idle_tab(shell: &mut AppShell, title: &str) -> String {
        let id = shell.tabs.open(muxus_app::model::ssh_profile("box"), title);
        if let Some(tab) = shell.tabs.tabs.iter_mut().find(|tab| tab.id == id) {
            tab.connect_on_mount = false;
        }
        id
    }

    /// Tabs "a", "b"... that do not connect, each alone on the canvas until it is shown
    /// beside another.
    fn idle_tabs<const N: usize>(
        window: &WindowHandle<AppShell>,
        cx: &mut TestAppContext,
    ) -> [String; N] {
        let ids = window
            .update(cx, |shell, _, cx| {
                let ids = std::array::from_fn(|index| {
                    idle_tab(shell, &char::from(b'a' + index as u8).to_string())
                });
                shell.tabs_changed(cx);
                ids
            })
            .unwrap();
        frames(window, cx);
        ids
    }

    /// Change the window's tabs and draw them.
    fn change(
        window: &WindowHandle<AppShell>,
        cx: &mut TestAppContext,
        change: impl FnOnce(&mut AppShell),
    ) {
        window
            .update(cx, |shell, _, cx| {
                change(shell);
                shell.tabs_changed(cx);
            })
            .unwrap();
        frames(window, cx);
    }

    /// Where the element named `selector` was painted in the last frame, if it was.
    fn painted(
        window: &WindowHandle<AppShell>,
        selector: impl Into<String>,
        cx: &mut TestAppContext,
    ) -> Option<PxBounds> {
        let selector: &'static str = Box::leak(selector.into().into_boxed_str());
        VisualTestContext::from_window((*window).into(), cx).debug_bounds(selector)
    }

    fn plan(window: &WindowHandle<AppShell>, cx: &mut TestAppContext) -> CanvasPlan {
        window
            .update(cx, |shell, _, _| {
                plan_canvas(&shell.tabs, None, shell.focus_mode)
            })
            .unwrap()
    }

    fn pane_of(window: &WindowHandle<AppShell>, tab: &str, cx: &mut TestAppContext) -> String {
        window
            .update(cx, |shell, _, _| {
                shell.tabs.tab(tab).expect("the tab").pane_id.clone()
            })
            .unwrap()
    }

    fn press(window: &WindowHandle<AppShell>, at: Point<Pixels>, cx: &mut TestAppContext) {
        VisualTestContext::from_window((*window).into(), cx).simulate_mouse_down(
            at,
            MouseButton::Left,
            Modifiers::none(),
        );
        frames(window, cx);
    }

    fn drag_to(window: &WindowHandle<AppShell>, at: Point<Pixels>, cx: &mut TestAppContext) {
        VisualTestContext::from_window((*window).into(), cx).simulate_mouse_move(
            at,
            MouseButton::Left,
            Modifiers::none(),
        );
        frames(window, cx);
    }

    fn release(window: &WindowHandle<AppShell>, at: Point<Pixels>, cx: &mut TestAppContext) {
        VisualTestContext::from_window((*window).into(), cx).simulate_mouse_up(
            at,
            MouseButton::Left,
            Modifiers::none(),
        );
        frames(window, cx);
    }

    fn click(window: &WindowHandle<AppShell>, at: Point<Pixels>, cx: &mut TestAppContext) {
        press(window, at, cx);
        release(window, at, cx);
    }

    fn double_click(window: &WindowHandle<AppShell>, at: Point<Pixels>, cx: &mut TestAppContext) {
        let mut visual = VisualTestContext::from_window((*window).into(), cx);
        visual.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: at,
            modifiers: Modifiers::none(),
            click_count: 2,
            first_mouse: false,
        });
        visual.simulate_event(MouseUpEvent {
            button: MouseButton::Left,
            position: at,
            modifiers: Modifiers::none(),
            click_count: 2,
        });
        frames(window, cx);
    }

    fn close_to(left: Pixels, right: Pixels) -> bool {
        (left - right).abs() <= px(1.)
    }

    /// `useLayoutEffect(() => setGrouped(groupTabs))` of `AppShell.tsx`: a window has the
    /// one shared strip unless the preference turns it off, and changing the preference
    /// changes the window that is open, tabs and panes kept.
    #[gpui::test]
    fn the_one_shared_strip_follows_its_preference(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let window = canvas_window(&fx, cx);
        assert!(
            window
                .update(cx, |shell, _, _| shell.tabs.is_grouped())
                .unwrap()
        );
        let [a, b] = idle_tabs(&window, cx);
        change(&window, cx, |shell| {
            shell
                .tabs
                .show_beside(&b, PaneDirection::Right, Some(&a), None);
        });
        // One row of tabs over the canvas, and a heading on each of the two panes.
        let row = painted(&window, "tab-views", cx).expect("the row of tabs");
        let canvas = painted(&window, "pane-canvas", cx).unwrap();
        assert_eq!(row.size.height, px(38.));
        assert_eq!(row.bottom(), canvas.top());
        let headers = |cx: &mut TestAppContext| -> Vec<PaneHeader> {
            plan(&window, cx)
                .panes
                .iter()
                .filter(|pane| pane.in_view)
                .map(|pane| pane.header)
                .collect()
        };
        assert_eq!(headers(cx), [PaneHeader::Heading, PaneHeader::Heading]);

        // Turned off: every pane has its own row of tabs, and the canvas has the row's room.
        let set = |cx: &mut TestAppContext, on: bool| {
            window
                .update(cx, |shell, window, cx| {
                    let mut prefs = shell.prefs.clone();
                    window_prefs::set_group_tabs(&mut prefs, on);
                    shell.apply_prefs(prefs, window, cx);
                })
                .unwrap();
            frames(&window, cx);
        };
        set(cx, false);
        assert!(
            !window
                .update(cx, |shell, _, _| shell.tabs.is_grouped())
                .unwrap()
        );
        assert_eq!(painted(&window, "tab-views", cx), None);
        assert_eq!(headers(cx), [PaneHeader::Strip, PaneHeader::Strip]);
        assert_eq!(
            painted(&window, "pane-canvas", cx).unwrap().top(),
            row.top()
        );
        assert_eq!(painted(&window, format!("pane-heading-{a}"), cx), None);
        // A split, a new tab and a closed one work on the panes' own rows.
        change(&window, cx, |shell| {
            assert!(shell.tabs.split_active_pane(PaneDirection::Down, false));
            idle_tab(shell, "c");
        });
        assert_eq!(headers(cx).len(), 3);
        change(&window, cx, |shell| {
            let c = shell.tabs.active_id.clone().unwrap();
            shell.tabs.close(&c);
        });
        assert_eq!(
            window
                .update(cx, |shell, _, _| shell.tabs.tabs.len())
                .unwrap(),
            2
        );

        // Turned on again: the tabs are in the one row, each pane still on screen.
        set(cx, true);
        assert!(
            window
                .update(cx, |shell, _, _| shell.tabs.is_grouped())
                .unwrap()
        );
        assert!(painted(&window, "tab-views", cx).is_some());
        assert_eq!(
            window
                .update(cx, |shell, _, _| shell.tabs.tabs.len())
                .unwrap(),
            2
        );
        assert!(
            headers(cx)
                .iter()
                .all(|header| *header != PaneHeader::Strip)
        );
    }

    /// `SplitDivider`: a press that does not move leaves the split as it is, a drag shows
    /// the split as it would be and resizes it when the button is let go, within a tenth
    /// and nine tenths, and a double click evens it out.
    #[gpui::test]
    fn a_divider_is_dragged_with_a_preview_and_let_go_to_resize(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let window = canvas_window(&fx, cx);
        let [a, b] = idle_tabs(&window, cx);
        change(&window, cx, |shell| {
            shell
                .tabs
                .show_beside(&b, PaneDirection::Right, Some(&a), None);
        });
        let divider = |cx: &mut TestAppContext| plan(&window, cx).dividers[0].clone();
        let split = divider(cx).split_id;
        let canvas = painted(&window, "pane-canvas", cx).unwrap();
        let handle = painted(&window, format!("split-divider-{split}"), cx).expect("the handle");
        // The gap between the two sheets is the handle.
        assert_eq!(handle.size.width, px(6.));
        assert!(close_to(handle.center().x, canvas.center().x));
        let sheet = |cx: &mut TestAppContext, tab: &str| {
            let pane = pane_of(&window, tab, cx);
            painted(&window, format!("pane-sheet-{pane}"), cx).expect("the sheet")
        };
        assert!(close_to(sheet(cx, &a).right(), handle.left()));
        assert!(close_to(sheet(cx, &b).left(), handle.right()));

        // A click is no resize.
        let root = window
            .update(cx, |shell, _, _| shell.tabs.root.clone())
            .unwrap();
        click(&window, handle.center(), cx);
        window
            .update(cx, |shell, _, _| {
                assert!(shell.canvas.drag.is_none());
                assert_eq!(shell.tabs.root, root);
            })
            .unwrap();

        // A drag shows the split where the pointer is, and the window's tabs do not change
        // before it is let go.
        let before = sheet(cx, &a);
        let to = point(handle.center().x + px(120.), handle.center().y);
        press(&window, handle.center(), cx);
        drag_to(&window, to, cx);
        window
            .update(cx, |shell, _, _| {
                assert!(
                    shell
                        .canvas
                        .drag
                        .as_ref()
                        .is_some_and(|drag| drag.previewing)
                );
                assert_eq!(shell.tabs.root, root);
            })
            .unwrap();
        assert!(close_to(
            sheet(cx, &a).size.width,
            before.size.width + px(120.)
        ));
        release(&window, to, cx);
        let expected = f64::from((to.x - canvas.left()) / canvas.size.width);
        assert!((divider(cx).ratio - expected).abs() < 0.002);
        assert!(
            window
                .update(cx, |shell, _, _| shell.canvas.drag.is_none())
                .unwrap()
        );
        assert!(close_to(
            sheet(cx, &a).size.width,
            before.size.width + px(120.)
        ));

        // No pane is squeezed below a tenth of the split.
        let handle = painted(&window, format!("split-divider-{split}"), cx).unwrap();
        let edge = point(canvas.left() + px(2.), handle.center().y);
        press(&window, handle.center(), cx);
        drag_to(&window, edge, cx);
        release(&window, edge, cx);
        assert!((divider(cx).ratio - 0.1).abs() < 1e-9);

        // A double click gives both halves the same room.
        let handle = painted(&window, format!("split-divider-{split}"), cx).unwrap();
        double_click(&window, handle.center(), cx);
        assert!((divider(cx).ratio - 0.5).abs() < 1e-9);
        assert!(
            window
                .update(cx, |shell, _, _| shell.canvas.drag.is_none())
                .unwrap()
        );
    }

    /// The keys of `SplitDivider`: the arrows along the split move it by a twentieth, Home
    /// evens it out, and the arrows across it are not the divider's.
    #[gpui::test]
    fn a_divider_moves_with_the_keys(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let window = canvas_window(&fx, cx);
        let [a, b] = idle_tabs(&window, cx);
        change(&window, cx, |shell| {
            shell
                .tabs
                .show_beside(&b, PaneDirection::Right, Some(&a), None);
        });
        let ratio = |cx: &mut TestAppContext| plan(&window, cx).dividers[0].ratio;
        let split = plan(&window, cx).dividers[0].split_id.clone();
        window
            .update(cx, |shell, window, cx| {
                shell
                    .divider_focus(&split)
                    .expect("the divider's stop")
                    .focus(window, cx);
            })
            .unwrap();
        let key = |cx: &mut TestAppContext, key: &str| {
            cx.simulate_keystrokes(window.into(), key);
            frames(&window, cx);
        };
        key(cx, "right");
        assert!((ratio(cx) - 0.55).abs() < 1e-9);
        key(cx, "left");
        key(cx, "left");
        assert!((ratio(cx) - 0.45).abs() < 1e-9);
        key(cx, "down");
        assert!((ratio(cx) - 0.45).abs() < 1e-9);
        key(cx, "home");
        assert!((ratio(cx) - 0.5).abs() < 1e-9);
    }

    /// The row of tabs of each tab view is as wide as the part of the canvas the view has,
    /// and the gap between two tab views resizes the views.
    #[gpui::test]
    fn a_tab_view_has_its_row_of_tabs_over_its_part_of_the_canvas(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let window = canvas_window(&fx, cx);
        let [a, b] = idle_tabs(&window, cx);
        change(&window, cx, |shell| {
            assert!(shell.tabs.move_tab_to_new_view(
                &a,
                &TabViewPlace::Beside {
                    side: ViewSide::Left,
                    beside: None,
                },
            ));
        });
        let views: Vec<String> = window
            .update(cx, |shell, _, _| {
                shell
                    .tabs
                    .tab_views
                    .iter()
                    .map(|view| view.id.clone())
                    .collect()
            })
            .unwrap();
        assert_eq!(views.len(), 2);
        let canvas = painted(&window, "pane-canvas", cx).unwrap();
        let rows = |cx: &mut TestAppContext| -> Vec<PxBounds> {
            views
                .iter()
                .map(|view| painted(&window, format!("tab-view-{view}"), cx).expect("a row"))
                .collect()
        };
        let sheet = |cx: &mut TestAppContext, tab: &str| {
            let pane = pane_of(&window, tab, cx);
            painted(&window, format!("pane-sheet-{pane}"), cx).expect("the sheet")
        };
        let first = rows(cx);
        assert_eq!(first[0].left(), canvas.left());
        assert!(close_to(first[0].right(), canvas.center().x));
        assert!(close_to(first[1].right(), canvas.right()));
        assert_eq!(first[0].bottom(), canvas.top());
        // Each row ends where the sheet under it ends: half the gap from the middle.
        assert!(close_to(sheet(cx, &a).right(), first[0].right() - px(3.)));
        assert!(close_to(sheet(cx, &b).left(), first[1].left() + px(3.)));
        // Neither pane has a heading: each is alone in its tab view.
        assert_eq!(painted(&window, format!("pane-heading-{a}"), cx), None);

        let split = plan(&window, cx).dividers[0].split_id.clone();
        let handle = painted(&window, format!("split-divider-{split}"), cx).expect("the handle");
        let to = point(handle.center().x + px(100.), handle.center().y);
        press(&window, handle.center(), cx);
        drag_to(&window, to, cx);
        release(&window, to, cx);
        let second = rows(cx);
        assert!(close_to(
            second[0].size.width,
            first[0].size.width + px(100.)
        ));
        assert!(close_to(
            second[1].size.width,
            first[1].size.width - px(100.)
        ));
        assert!(close_to(sheet(cx, &a).right(), second[0].right() - px(3.)));
    }

    /// `PaneHeading`: a pane that shares its tab view has a heading 30 high on its sheet. A
    /// click on it brings its tab into focus, a double click and "Maximize pane" let the pane
    /// fill the tab view, "Add pane beside this one" opens the pane that asks what to show,
    /// the eye takes the pane out of the split with its tab kept, and the cross closes the
    /// tab.
    #[gpui::test]
    fn a_pane_in_a_split_has_a_heading_with_its_buttons(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let window = canvas_window(&fx, cx);
        let [a, b] = idle_tabs(&window, cx);
        change(&window, cx, |shell| {
            shell
                .tabs
                .show_beside(&b, PaneDirection::Right, Some(&a), None);
        });
        let heading = |cx: &mut TestAppContext, tab: &str| {
            painted(&window, format!("pane-heading-{tab}"), cx)
        };
        let button = |cx: &mut TestAppContext, name: &str, tab: &str| {
            painted(&window, format!("pane-{name}-{tab}"), cx)
                .unwrap_or_else(|| panic!("the {name} button"))
                .center()
        };
        let active = |cx: &mut TestAppContext| {
            window
                .update(cx, |shell, _, _| shell.tabs.active_id.clone())
                .unwrap()
        };
        let zoomed = |cx: &mut TestAppContext| {
            window
                .update(cx, |shell, _, _| shell.tabs.zoomed_pane_id.clone())
                .unwrap()
        };
        let pane_a = pane_of(&window, &a, cx);
        let sheet = painted(&window, format!("pane-sheet-{pane_a}"), cx).unwrap();
        let of_a = heading(cx, &a).expect("the heading of a");
        assert_eq!(of_a.size.height, px(30.));
        // Inside the sheet's hairline.
        assert_eq!(of_a.top(), sheet.top() + px(1.));
        assert_eq!(of_a.left(), sheet.left() + px(1.));
        assert_eq!(of_a.right(), sheet.right() - px(1.));

        // A click on the name of a pane brings it into focus.
        assert_eq!(active(cx), Some(b.clone()));
        click(&window, point(of_a.left() + px(60.), of_a.center().y), cx);
        assert_eq!(active(cx), Some(a.clone()));

        // Maximize: the pane fills its tab view, without a heading, over the other.
        let canvas = painted(&window, "pane-canvas", cx).unwrap();
        let at = button(cx, "maximize", &a);
        click(&window, at, cx);
        assert_eq!(zoomed(cx), Some(pane_a.clone()));
        assert_eq!(painted(&window, format!("pane-{pane_a}"), cx), Some(canvas));
        assert_eq!(heading(cx, &a), None);
        assert_eq!(heading(cx, &b), None);
        assert!(plan(&window, cx).dividers.is_empty());
        change(&window, cx, |shell| {
            shell.tabs.toggle_zoom(None);
        });
        // A double click on the heading does the same.
        let of_a = heading(cx, &a).expect("the heading is back");
        double_click(&window, point(of_a.left() + px(60.), of_a.center().y), cx);
        assert_eq!(zoomed(cx), Some(pane_a.clone()));
        change(&window, cx, |shell| {
            shell.tabs.toggle_zoom(None);
        });

        // Add: a pane beside this one that asks what it should show of the host.
        let at = button(cx, "add", &a);
        click(&window, at, cx);
        let asking = window
            .update(cx, |shell, _, _| {
                shell
                    .tabs
                    .tabs
                    .iter()
                    .find(|tab| tab.tool == Some(PaneTool::New))
                    .map(|tab| (tab.id.clone(), tab.new_pane.clone().map(|pane| pane.source)))
            })
            .unwrap()
            .expect("the pane that asks");
        assert_eq!(asking.1, Some(a.clone()));
        assert!(heading(cx, &asking.0).is_some());
        // It has no pane to add of its own, and it closes without a question.
        assert_eq!(painted(&window, format!("pane-add-{}", asking.0), cx), None);
        let at = button(cx, "close", &asking.0);
        click(&window, at, cx);
        assert!(
            window
                .update(cx, |shell, _, _| shell.tabs.tab(&asking.0).is_none())
                .unwrap()
        );

        // The eye: out of the split, the tab stays open.
        let at = button(cx, "hide", &b);
        click(&window, at, cx);
        assert_eq!(plan(&window, cx).panes_in_view(), 1);
        assert!(
            window
                .update(cx, |shell, _, _| shell.tabs.tab(&b).is_some())
                .unwrap()
        );
        // The one pane left has the canvas, and no heading.
        assert_eq!(heading(cx, &a), None);
    }

    /// `tabLinksSx`: with the pointer on a pane's heading the pane's tab in the row of tabs
    /// and the pane's sheet are outlined, and no longer once the pointer has left.
    #[gpui::test]
    fn the_pointer_on_a_heading_marks_the_panes_tab_and_its_sheet(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let window = canvas_window(&fx, cx);
        let [a, b] = idle_tabs(&window, cx);
        change(&window, cx, |shell| {
            shell
                .tabs
                .show_beside(&b, PaneDirection::Right, Some(&a), None);
        });
        let pane_a = pane_of(&window, &a, cx);
        let pane_b = pane_of(&window, &b, cx);
        let pointed = |cx: &mut TestAppContext, tab: &str| {
            window
                .update(cx, |shell, _, _| shell.strip.is_hovered(tab))
                .unwrap()
        };
        let move_to = |cx: &mut TestAppContext, at: Point<Pixels>| {
            VisualTestContext::from_window(window.into(), cx).simulate_mouse_move(
                at,
                None::<MouseButton>,
                Modifiers::none(),
            );
            frames(&window, cx);
        };
        let linked = |cx: &mut TestAppContext, pane: &str| {
            painted(&window, format!("pane-linked-{pane}"), cx)
        };
        let of_a = painted(&window, format!("pane-heading-{a}"), cx).expect("the heading of a");
        let of_b = painted(&window, format!("pane-heading-{b}"), cx).expect("the heading of b");
        assert!(!pointed(cx, &a));
        assert_eq!(linked(cx, &pane_a), None);

        move_to(cx, point(of_a.left() + px(60.), of_a.center().y));
        assert!(pointed(cx, &a));
        let sheet = painted(&window, format!("pane-sheet-{pane_a}"), cx).unwrap();
        assert_eq!(linked(cx, &pane_a), Some(sheet));
        assert_eq!(linked(cx, &pane_b), None);

        // On the other heading the other pane is the one.
        move_to(cx, point(of_b.left() + px(60.), of_b.center().y));
        assert!(pointed(cx, &b) && !pointed(cx, &a));
        assert_eq!(linked(cx, &pane_a), None);
        assert!(linked(cx, &pane_b).is_some());

        // Off the headings nothing is marked.
        move_to(cx, point(of_b.center().x, of_b.bottom() + px(120.)));
        assert!(!pointed(cx, &a) && !pointed(cx, &b));
        assert_eq!(linked(cx, &pane_b), None);
    }

    /// A zoomed pane fills the part of the canvas its tab view has: the other tab view and
    /// the gap between the two stay, the pane's neighbour and their divider are covered.
    #[gpui::test]
    fn a_zoomed_pane_fills_its_tab_view(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let window = canvas_window(&fx, cx);
        let [a, b, c] = idle_tabs(&window, cx);
        change(&window, cx, |shell| {
            shell
                .tabs
                .show_beside(&b, PaneDirection::Down, Some(&a), None);
            assert!(
                shell
                    .tabs
                    .move_tab_to_new_view(&c, &TabViewPlace::Edge(ViewSide::Right))
            );
        });
        let place = |cx: &mut TestAppContext, tab: &str| {
            let pane = pane_of(&window, tab, cx);
            painted(&window, format!("pane-{pane}"), cx)
        };
        let canvas = painted(&window, "pane-canvas", cx).unwrap();
        let (of_a, of_b, of_c) = (
            place(cx, &a).unwrap(),
            place(cx, &b).unwrap(),
            place(cx, &c).unwrap(),
        );
        assert_eq!(plan(&window, cx).dividers.len(), 2);
        assert!(close_to(of_a.bottom(), of_b.top()));
        let pane_a = pane_of(&window, &a, cx);
        change(&window, cx, |shell| {
            assert!(shell.tabs.toggle_zoom(Some(&pane_a)));
        });
        let zoomed = place(cx, &a).unwrap();
        assert_eq!(zoomed.top(), canvas.top());
        assert!(close_to(zoomed.bottom(), canvas.bottom()));
        assert_eq!((zoomed.left(), zoomed.right()), (of_a.left(), of_a.right()));
        assert_eq!(place(cx, &b), None);
        assert_eq!(place(cx, &c), Some(of_c));
        let dividers = plan(&window, cx).dividers;
        assert_eq!(dividers.len(), 1);
        assert!(
            painted(
                &window,
                format!("split-divider-{}", dividers[0].split_id),
                cx
            )
            .is_some()
        );
    }

    /// `hideChrome`: in the focus mode the canvas has no rows of tabs and no headings, and
    /// the panes stand edge to edge with a hairline between them.
    #[gpui::test]
    fn the_focus_mode_shows_the_panes_edge_to_edge(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let window = canvas_window(&fx, cx);
        let [a, b] = idle_tabs(&window, cx);
        change(&window, cx, |shell| {
            shell
                .tabs
                .show_beside(&b, PaneDirection::Right, Some(&a), None);
            shell.focus_mode = true;
        });
        assert_eq!(painted(&window, "tab-views", cx), None);
        assert_eq!(painted(&window, format!("pane-heading-{a}"), cx), None);
        let canvas = painted(&window, "pane-canvas", cx).unwrap();
        let sheet = |cx: &mut TestAppContext, tab: &str| {
            let pane = pane_of(&window, tab, cx);
            painted(&window, format!("pane-sheet-{pane}"), cx).expect("the sheet")
        };
        let (of_a, of_b) = (sheet(cx, &a), sheet(cx, &b));
        assert_eq!((of_a.left(), of_a.top()), (canvas.left(), canvas.top()));
        assert_eq!(
            (of_b.right(), of_b.bottom()),
            (canvas.right(), canvas.bottom())
        );
        assert!(close_to(of_a.right(), of_b.left()));
        // The divider is still there to be dragged.
        let split = plan(&window, cx).dividers[0].split_id.clone();
        assert!(painted(&window, format!("split-divider-{split}"), cx).is_some());
    }

    /// Answer what a dial asks in the window, as its dialogs do, until `done` holds.
    fn answer_until(
        window: &WindowHandle<AppShell>,
        what: &str,
        cx: &mut TestAppContext,
        mut done: impl FnMut(&AppShell) -> bool,
    ) {
        wait_until(cx, Duration::from_secs(30), what, |cx| {
            cx.executor().advance_clock(Duration::from_millis(10));
            cx.run_until_parked();
            window
                .update(cx, |shell, window, cx| {
                    window.refresh();
                    let answer = match shell.prompts.first().map(|(_, prompt)| prompt) {
                        Some(SessionPrompt::HostKey(_)) => Some(PromptAnswer::HostKey(true)),
                        Some(SessionPrompt::Auth(_)) => {
                            Some(PromptAnswer::Auth(Some(AuthPromptResponse {
                                answers: vec!["pw".into()],
                                ..AuthPromptResponse::default()
                            })))
                        }
                        _ => None,
                    };
                    if let Some(answer) = answer {
                        shell.sync_prompt_dialog(window, cx);
                        if let Some((dialog, _)) = shell.prompt_dialog.as_ref() {
                            dialog.clone().update(cx, |_, cx| cx.emit(answer));
                        }
                    }
                    done(shell)
                })
                .unwrap()
        });
    }

    /// A pane beside `source` with a tool of the SSH host `target`.
    fn tool_pane(
        window: &WindowHandle<AppShell>,
        target: &str,
        source: &str,
        cx: &mut TestAppContext,
    ) -> String {
        let id = window
            .update(cx, |shell, _, cx| {
                let id = pane_actions::open_tool(
                    &mut shell.tabs,
                    &muxus_app::model::ssh_profile(target),
                    PaneTool::Files,
                    target,
                    None,
                    Some(&ToolSource {
                        source: source.to_owned(),
                        direction: Some(PaneDirection::Right),
                    }),
                    None,
                )
                .expect("the tool pane");
                shell.tabs_changed(cx);
                id
            })
            .unwrap();
        frames(window, cx);
        id
    }

    /// `useToolConnection`: a tool pane starts no shell. A tool of an SSH host dials a
    /// connection of its own, asks what the dial asks in the window, tells its tab once it
    /// has the connection, and lets go of it when the pane closes.
    #[gpui::test]
    fn a_tool_pane_holds_a_connection_of_its_own(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let window = canvas_window(&fx, cx);
        let [a] = idle_tabs(&window, cx);
        let target = format!("tester@127.0.0.1:{}", fx.server.port());
        let tool = tool_pane(&window, &target, &a, cx);
        answer_until(&window, "the pane's connection", cx, |shell| {
            shell.tabs.tab(&tool).unwrap().status == TabStatus::Connected
        });
        let connection = window
            .update(cx, |shell, _, _| {
                let tab = shell.tabs.tab(&tool).unwrap();
                assert_eq!(tab.sftp_available, Some(true));
                assert_eq!(tab.failure_reason, None);
                assert!(!shell.terminals.contains_key(&tool));
                assert!(shell.prompts.is_empty());
                tab.conn_id.clone().expect("the connection")
            })
            .unwrap();
        let held = || -> Vec<String> {
            fx.runtime
                .block_on(fx.backend.connections_list())
                .unwrap()
                .connections
                .into_iter()
                .map(|connection| connection.id)
                .collect()
        };
        assert!(held().contains(&connection));
        // The host's files are in the pane, under its heading.
        frames(&window, cx);
        assert!(painted(&window, format!("pane-heading-{tool}"), cx).is_some());
        assert_eq!(
            window
                .update(cx, |shell, _, _| tool_pane_shows(
                    shell.tabs.tab(&tool).unwrap()
                ))
                .unwrap(),
            ToolPaneShows::Tool {
                tool: PaneTool::Files,
                conn_id: connection.clone(),
            }
        );

        // The pane holds the connection by itself: it outlives the terminal it was shared
        // with, and goes when the pane closes.
        fx.session.close();
        support::settle(cx, Duration::from_millis(600));
        assert!(held().contains(&connection));
        change(&window, cx, |shell| shell.tabs.close(&tool));
        wait_until(cx, Duration::from_secs(20), "the connection to go", |cx| {
            cx.executor().advance_clock(Duration::from_millis(10));
            cx.run_until_parked();
            !held().contains(&connection)
        });
    }

    /// A tool pane whose dial fails says why and offers to connect, and dials again when it
    /// is asked to (`reconnectRequest`).
    #[gpui::test]
    fn a_tool_pane_that_cannot_connect_says_why_and_dials_again_when_asked(
        cx: &mut TestAppContext,
    ) {
        let fx = Fixture::start(|_| {});
        let window = canvas_window(&fx, cx);
        let [a] = idle_tabs(&window, cx);
        // Nothing listens there.
        let free = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let tool = tool_pane(&window, &format!("tester@127.0.0.1:{free}"), &a, cx);
        let closed = |shell: &AppShell| {
            let tab = shell.tabs.tab(&tool).unwrap();
            tab.status == TabStatus::Closed && tab.conn_id.is_none()
        };
        answer_until(&window, "the dial to fail", cx, closed);
        let attempts = window
            .update(cx, |shell, _, _| {
                let tab = shell.tabs.tab(&tool).unwrap();
                let reason = tab.failure_reason.clone().expect("a reason");
                assert_eq!(
                    tool_pane_shows(tab),
                    ToolPaneShows::Notice {
                        message: reason,
                        connect: true,
                    }
                );
                tab.reconnect_request
            })
            .unwrap();
        // "Connect".
        window
            .update(cx, |shell, _, cx| {
                shell.tabs.reconnect(&[tool.as_str()], None);
                shell.tabs_changed(cx);
                let tab = shell.tabs.tab(&tool).unwrap();
                assert_eq!(tab.status, TabStatus::Connecting);
                assert_eq!(tab.reconnect_request, attempts + 1);
            })
            .unwrap();
        answer_until(&window, "the second dial to fail", cx, closed);
    }

    /// A tool of this computer needs no connection: its tab is connected as it is.
    #[gpui::test]
    fn a_tool_of_this_computer_is_connected_as_it_is(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let window = canvas_window(&fx, cx);
        let tool = window
            .update(cx, |shell, _, cx| {
                let profile = muxus_app::model::local_profile();
                let id = pane_actions::open_tool(
                    &mut shell.tabs,
                    &profile,
                    PaneTool::Git,
                    "This computer",
                    None,
                    None,
                    None,
                )
                .expect("the tool pane");
                shell.tabs_changed(cx);
                id
            })
            .unwrap();
        frames(&window, cx);
        window
            .update(cx, |shell, _, _| {
                assert_eq!(shell.tabs.tab(&tool).unwrap().status, TabStatus::Connected);
                assert!(!shell.terminals.contains_key(&tool));
            })
            .unwrap();
    }

    /// A pane with `tool` of this computer, in the folder `cwd`.
    fn local_tool(
        window: &WindowHandle<AppShell>,
        tool: PaneTool,
        cwd: Option<String>,
        cx: &mut TestAppContext,
    ) -> String {
        let id = window
            .update(cx, |shell, _, cx| {
                let id = pane_actions::open_tool(
                    &mut shell.tabs,
                    &muxus_app::model::local_profile(),
                    tool,
                    "This computer",
                    None,
                    None,
                    None,
                )
                .expect("the tool pane");
                shell.tabs.update(
                    &id,
                    TabPatch {
                        terminal_cwd: Some(cwd),
                        ..TabPatch::default()
                    },
                );
                shell.tabs_changed(cx);
                id
            })
            .unwrap();
        frames(window, cx);
        id
    }

    /// Wait until the file browser of the files pane `tool` lists `name`.
    fn lists(
        window: &WindowHandle<AppShell>,
        tool: &str,
        name: &str,
        cx: &mut TestAppContext,
    ) -> Entity<SftpPanel> {
        wait_until(cx, Duration::from_secs(30), "the listing", |cx| {
            cx.executor().advance_clock(Duration::from_millis(10));
            cx.run_until_parked();
            window
                .update(cx, |shell, window, cx| {
                    window.refresh();
                    shell.files_pane(tool).is_some_and(|panel| {
                        panel
                            .read(cx)
                            .entry_names()
                            .iter()
                            .any(|entry| entry == name)
                    })
                })
                .unwrap()
        });
        window
            .update(cx, |shell, _, _| shell.files_pane(tool))
            .unwrap()
            .expect("the browser")
    }

    fn place_of(
        window: &WindowHandle<AppShell>,
        tab: &str,
        cx: &mut TestAppContext,
    ) -> Option<String> {
        window
            .update(cx, |shell, _, _| {
                let place = shell.tabs.tab(tab)?.sftp_place.as_ref()?;
                Some(place.path.clone())
            })
            .unwrap()
    }

    /// `Files` of `ToolPane`: the file browser lists over the pane's own connection, the
    /// pane's heading wears the browser's actions, where the browser is, is kept on its tab
    /// (`keepPlace`), and a file picked in it opens above the pane.
    #[gpui::test]
    fn a_files_pane_browses_over_its_connection_and_keeps_its_place(cx: &mut TestAppContext) {
        let fx = Fixture::start(|root| {
            std::fs::create_dir(root.join("logs")).unwrap();
            std::fs::write(root.join("notes.txt"), "x").unwrap();
        });
        let window = canvas_window(&fx, cx);
        let [a] = idle_tabs(&window, cx);
        let target = format!("tester@127.0.0.1:{}", fx.server.port());
        let tool = tool_pane(&window, &target, &a, cx);
        answer_until(&window, "the pane's connection", cx, |shell| {
            shell.tabs.tab(&tool).unwrap().status == TabStatus::Connected
        });
        let panel = lists(&window, &tool, "logs", cx);
        frames(&window, cx);
        assert!(
            painted(&window, format!("pane-actions-{tool}"), cx).is_some(),
            "the browser's actions stand in the pane's heading"
        );
        let root = panel.read_with(cx, |panel, _| panel.current_path());
        assert_eq!(place_of(&window, &tool, cx), Some(root.clone()));

        let logs = format!("{}/logs", root.trim_end_matches('/'));
        window
            .update(cx, |_, window, cx| {
                panel.update(cx, |panel, cx| panel.navigate_to(logs.clone(), window, cx))
            })
            .unwrap();
        wait_until(cx, Duration::from_secs(30), "the place to be kept", |cx| {
            cx.executor().advance_clock(Duration::from_millis(10));
            cx.run_until_parked();
            place_of(&window, &tool, cx).as_deref() == Some(logs.as_str())
        });

        let notes = format!("{}/notes.txt", root.trim_end_matches('/'));
        panel.update(cx, |_, cx| cx.emit(SftpPanelEvent::OpenFile(notes.clone())));
        cx.run_until_parked();
        window
            .update(cx, |shell, _, _| {
                let tab = shell.tabs.tab(&tool).unwrap();
                assert_eq!(tab.active_editor_path.as_deref(), Some(notes.as_str()));
            })
            .unwrap();
    }

    /// A local session's files are this computer's: the pane needs no connection, starts in
    /// the folder of its session, and opens a file under the name this computer has for it.
    #[gpui::test]
    fn a_files_pane_of_a_local_session_shows_this_computers_files(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        std::fs::write(fx.scratch.path().join("here.txt"), "x").unwrap();
        let window = canvas_window(&fx, cx);
        let folder = fx.scratch.path().to_string_lossy().into_owned();
        let tool = local_tool(&window, PaneTool::Files, Some(folder.clone()), cx);
        let panel = lists(&window, &tool, "here.txt", cx);
        assert!(panel.read_with(cx, |panel, _| panel.is_local()));
        assert_eq!(place_of(&window, &tool, cx), Some(folder.clone()));

        let file = format!("{folder}/here.txt");
        panel.update(cx, |_, cx| {
            cx.emit(SftpPanelEvent::PreviewFile(file.clone()))
        });
        cx.run_until_parked();
        window
            .update(cx, |shell, _, _| {
                let tab = shell.tabs.tab(&tool).unwrap();
                assert_eq!(tab.active_editor_path.as_deref(), Some(file.as_str()));
            })
            .unwrap();
    }

    /// `HostStatsPane connId visible`: the readings of a host are taken while its pane is
    /// looked at, and the pane goes with its tab.
    #[gpui::test]
    fn a_statistics_pane_reads_while_it_is_looked_at(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let window = canvas_window(&fx, cx);
        let tool = local_tool(&window, PaneTool::Stats, None, cx);
        let pane = window
            .update(cx, |shell, _, _| shell.stats_pane(&tool))
            .unwrap()
            .expect("the readings");
        assert!(pane.read_with(cx, |pane, _| pane.state().is_some()));

        // Behind another tab it reads nothing.
        let [other] = idle_tabs(&window, cx);
        assert!(pane.read_with(cx, |pane, _| pane.state().is_none()));
        change(&window, cx, |shell| shell.tabs.activate(&tool));
        assert!(pane.read_with(cx, |pane, _| pane.state().is_some()));

        change(&window, cx, |shell| shell.tabs.close(&tool));
        window
            .update(cx, |shell, _, _| {
                assert!(shell.stats_pane(&tool).is_none());
                assert_eq!(shell.tabs.active_id.as_deref(), Some(other.as_str()));
            })
            .unwrap();
    }

    /// The monitor tab shows the host monitor of `features::host_monitor`: it reads the
    /// window's preferences, the window keeps what is changed in it and goes to the tab it
    /// names, and the monitor goes with its tab.
    #[gpui::test]
    fn the_monitor_tab_shows_the_host_monitor(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let window = canvas_window(&fx, cx);
        let [a] = idle_tabs(&window, cx);
        let monitor = window
            .update(cx, |shell, _, cx| {
                shell.prefs.monitor_interval_ms = 10_000.;
                shell.open_host_monitor(cx);
                shell.tabs.active_id.clone().expect("the monitor's tab")
            })
            .unwrap();
        frames(&window, cx);
        let view = window
            .update(cx, |shell, _, _| shell.monitor_of(&monitor))
            .unwrap()
            .expect("the monitor");
        let mut prefs = view.read_with(cx, |view, _| view.prefs().clone());
        assert_eq!(prefs.interval_ms, 10_000);

        prefs.interval_ms = 30_000;
        view.update(cx, |_, cx| cx.emit(HostMonitorEvent::PrefsChanged(prefs)));
        cx.run_until_parked();
        window
            .update(cx, |shell, _, _| {
                assert_eq!(shell.prefs.monitor_interval_ms, 30_000.)
            })
            .unwrap();

        view.update(cx, |_, cx| {
            cx.emit(HostMonitorEvent::ActivateTab(a.clone()))
        });
        frames(&window, cx);
        window
            .update(cx, |shell, _, _| {
                assert_eq!(shell.tabs.active_id.as_deref(), Some(a.as_str()))
            })
            .unwrap();

        change(&window, cx, |shell| shell.tabs.close(&monitor));
        window
            .update(cx, |shell, _, _| {
                assert!(shell.monitor_of(&monitor).is_none())
            })
            .unwrap();
    }

    /// `comeToFront('unattended', …)`: a tab that comes to the front because the one before
    /// it closed by itself leaves the keyboard with whoever types elsewhere. Where the
    /// keyboard was in the tab that went, nobody types elsewhere, and the next tab has it.
    #[gpui::test]
    fn a_tab_that_closes_by_itself_leaves_the_keyboard_where_someone_types(
        cx: &mut TestAppContext,
    ) {
        let fx = Fixture::start(|_| {});
        let window = canvas_window(&fx, cx);
        let [a, b, c] = idle_tabs(&window, cx);
        // Someone types in a place of the window (what is not in it cannot keep the keyboard).
        let elsewhere = window
            .update(cx, |shell, window, cx| {
                let settings = muxus_app::state::sidebar_rail::RailItemId::Button(
                    muxus_app::state::sidebar_rail::RailAction::Settings,
                );
                let handle = shell.rail_focus(settings, cx);
                window.focus(&handle, cx);
                handle
            })
            .unwrap();
        frames(&window, cx);
        let closes_by_itself = |tab: &str, cx: &mut TestAppContext| {
            window
                .update(cx, |shell, window, cx| {
                    shell.tab_closes_by_itself(tab, window, cx);
                    shell.request_close_tabs(vec![tab.to_owned()], window, cx);
                })
                .unwrap();
            frames(&window, cx);
        };
        let has_keyboard = |tab: &str, cx: &mut TestAppContext| {
            window
                .update(cx, |shell, window, cx| {
                    let terminal = shell.terminal_of(tab).expect("the terminal");
                    terminal.read(cx).focus_handle().is_focused(window)
                })
                .unwrap()
        };

        closes_by_itself(&c, cx);
        let front = window
            .update(cx, |shell, window, _| {
                assert!(shell.tabs.tab(&c).is_none());
                assert!(elsewhere.is_focused(window), "the typing goes on elsewhere");
                shell.tabs.active_id.clone().expect("a tab in front")
            })
            .unwrap();
        assert!(!has_keyboard(&front, cx));

        // The keyboard is in the tab that goes.
        window
            .update(cx, |shell, window, cx| {
                shell.focus_terminal(&front, window, cx)
            })
            .unwrap();
        frames(&window, cx);
        assert!(has_keyboard(&front, cx));
        closes_by_itself(&front, cx);
        let last = if front == a { b } else { a };
        window
            .update(cx, |shell, _, _| {
                assert_eq!(shell.tabs.active_id.as_deref(), Some(last.as_str()))
            })
            .unwrap();
        assert!(has_keyboard(&last, cx));
    }
}

/// The questions before a tab or a pane closes and before a session is replaced
/// (`client/src/session-actions.ts`, `ConfirmBody` of `components/DialogHost.tsx`): what the
/// model asks is what the window shows, and "Don’t ask again" switches off the preference the
/// question was asked under.
mod closing {
    use muxus_app::state::session_actions::DontAskAgain;
    use muxus_app::state::tabs::{TabPatch, TabStatus};
    use muxus_app::state::workspace_layout::PaneDirection;
    use serde_json::json;

    use super::*;
    use crate::ui::confirm::{ConfirmEvent, ConfirmRequest};

    /// A tab the model holds as connected. No session is started for it: the questions read
    /// the model.
    fn live_tab(shell: &mut AppShell, profile: serde_json::Value, title: &str) -> String {
        let id = shell
            .tabs
            .open(serde_json::from_value(profile).unwrap(), title);
        shell.tabs.update(
            &id,
            TabPatch {
                status: Some(TabStatus::Connected),
                ..TabPatch::default()
            },
        );
        id
    }

    fn ssh() -> serde_json::Value {
        json!({ "kind": "ssh", "target": "box" })
    }

    /// The question on screen: its words, whether it is the short one, and what its tick box
    /// is bound to.
    fn asked(
        window: &WindowHandle<AppShell>,
        cx: &mut TestAppContext,
    ) -> Option<(ConfirmRequest, bool, Option<DontAskAgain>)> {
        window
            .update(cx, |shell, _, cx| {
                shell.confirm.as_ref().map(|(dialog, _)| {
                    let dialog = dialog.read(cx);
                    (
                        dialog.request.clone(),
                        dialog.is_compact(),
                        dialog.dont_ask_again(),
                    )
                })
            })
            .unwrap()
    }

    /// Answer the question on screen, as its buttons do.
    fn answer(window: &WindowHandle<AppShell>, event: ConfirmEvent, cx: &mut TestAppContext) {
        window
            .update(cx, |shell, _, cx| {
                let (dialog, _) = shell.confirm.as_ref().expect("a question on screen");
                dialog.clone().update(cx, |_, cx| cx.emit(event));
            })
            .unwrap();
        cx.run_until_parked();
    }

    const YES_AND_NEVER_AGAIN: ConfirmEvent = ConfirmEvent::Confirmed { checked: true };

    #[gpui::test]
    fn a_live_terminal_asks_before_it_closes_until_dont_ask_again_is_ticked(
        cx: &mut TestAppContext,
    ) {
        let fx = Fixture::start(|_| {});
        let window = main_window(&fx, cx);
        let id = window
            .update(cx, |shell, window, cx| {
                let id = live_tab(shell, ssh(), "box");
                shell.request_close_tabs(vec![id.clone()], window, cx);
                id
            })
            .unwrap();
        let (request, compact, bound) = asked(&window, cx).expect("a question");
        assert_eq!(request.title, "Close this tab?");
        assert_eq!(
            request.description.as_deref(),
            Some("This ends the terminal in “box”.")
        );
        assert_eq!(request.confirm_label, "Close");
        assert!(request.destructive && compact);
        assert_eq!(request.checkbox.as_deref(), Some("Don’t ask again"));
        assert_eq!(bound, Some(DontAskAgain::CloseConnected));

        // No keeps the tab, and the question for next time.
        answer(&window, ConfirmEvent::Cancelled, cx);
        assert!(asked(&window, cx).is_none());
        window
            .update(cx, |shell, window, cx| {
                assert!(shell.tabs.tab(&id).is_some());
                assert!(shell.prefs.confirm_close_connected);
                shell.request_close_tabs(vec![id.clone()], window, cx);
            })
            .unwrap();

        // Yes with the box ticked closes it and asks no more, about terminals only.
        answer(&window, YES_AND_NEVER_AGAIN, cx);
        window
            .update(cx, |shell, window, cx| {
                assert!(shell.tabs.tab(&id).is_none());
                assert!(!shell.prefs.confirm_close_connected);
                assert!(shell.prefs.confirm_disconnect_on_close);
                let next = live_tab(shell, ssh(), "box");
                shell.request_close_tabs(vec![next.clone()], window, cx);
                assert!(shell.confirm.is_none());
                assert!(shell.tabs.tab(&next).is_none());
            })
            .unwrap();
    }

    #[gpui::test]
    fn a_connection_asks_to_disconnect_under_a_preference_of_its_own(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let window = main_window(&fx, cx);
        let telnet = || json!({ "kind": "telnet", "host": "lab", "port": 23 });
        let id = window
            .update(cx, |shell, window, cx| {
                let id = live_tab(shell, telnet(), "lab");
                shell.request_close_tabs(vec![id.clone()], window, cx);
                id
            })
            .unwrap();
        let (request, compact, bound) = asked(&window, cx).expect("a question");
        assert_eq!(request.title, "Disconnect from “lab”?");
        assert_eq!(request.description.as_deref(), Some("Telnet · lab:23"));
        assert_eq!(request.confirm_label, "Disconnect");
        assert!(!request.destructive && compact);
        assert_eq!(bound, Some(DontAskAgain::DisconnectOnClose));

        answer(&window, YES_AND_NEVER_AGAIN, cx);
        window
            .update(cx, |shell, window, cx| {
                assert!(shell.tabs.tab(&id).is_none());
                assert!(!shell.prefs.confirm_disconnect_on_close);
                assert!(shell.prefs.confirm_close_connected);
                let next = live_tab(shell, telnet(), "lab");
                shell.request_close_tabs(vec![next.clone()], window, cx);
                assert!(shell.confirm.is_none());
                assert!(shell.tabs.tab(&next).is_none());
            })
            .unwrap();
    }

    /// A terminal and a connection together: one question names both, and it has no tick box,
    /// as one box must not switch off two preferences.
    #[gpui::test]
    fn a_mixed_close_names_both_and_has_no_tick_box(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let window = main_window(&fx, cx);
        let ids = window
            .update(cx, |shell, window, cx| {
                let ids = vec![
                    live_tab(shell, ssh(), "box"),
                    live_tab(
                        shell,
                        json!({ "kind": "vnc", "host": "lab", "port": 5900 }),
                        "lab",
                    ),
                ];
                shell.request_close_tabs(ids.clone(), window, cx);
                ids
            })
            .unwrap();
        let (request, _, bound) = asked(&window, cx).expect("a question");
        assert_eq!(request.title, "Close 2 tabs?");
        assert_eq!(
            request.description.as_deref(),
            Some("This will end 1 terminal and disconnect 1 session.")
        );
        assert_eq!(request.confirm_label, "Close");
        assert_eq!((request.checkbox, bound), (None, None));

        answer(&window, ConfirmEvent::Confirmed { checked: false }, cx);
        window
            .update(cx, |shell, _, _| {
                assert!(ids.iter().all(|id| shell.tabs.tab(id).is_none()));
                assert!(shell.prefs.confirm_close_connected);
                assert!(shell.prefs.confirm_disconnect_on_close);
            })
            .unwrap();
    }

    #[gpui::test]
    fn a_pane_asks_once_for_what_is_live_in_it(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let window = main_window(&fx, cx);
        let (pane, kept, closing) = window
            .update(cx, |shell, window, cx| {
                // Panes with strips of their own: the window `requestClosePane` is for.
                shell.tabs.set_grouped(false);
                let kept = live_tab(shell, ssh(), "kept");
                let first = shell.tabs.active_pane_id.clone();
                // The only pane of a window does not close.
                shell.request_close_pane(&first, window, cx);
                assert!(shell.confirm.is_none());
                let pane = shell
                    .tabs
                    .split(&first, PaneDirection::Right)
                    .expect("a second pane");
                shell.tabs.focus_pane(&pane);
                let closing = live_tab(shell, ssh(), "router");
                shell.request_close_pane(&pane, window, cx);
                (pane, kept, closing)
            })
            .unwrap();
        let (request, compact, bound) = asked(&window, cx).expect("a question");
        assert_eq!(request.title, "Close this pane?");
        assert_eq!(
            request.description.as_deref(),
            Some("This ends the terminal in “router”.")
        );
        assert_eq!(request.confirm_label, "Close");
        assert!(compact);
        assert_eq!(bound, Some(DontAskAgain::CloseConnected));

        answer(&window, ConfirmEvent::Confirmed { checked: false }, cx);
        window
            .update(cx, |shell, _, _| {
                assert!(shell.tabs.tab(&closing).is_none());
                assert!(shell.tabs.tab(&kept).is_some());
                assert!(shell.tabs.tabs.iter().all(|tab| tab.pane_id != pane));
                assert!(shell.prefs.confirm_close_connected);
            })
            .unwrap();
    }

    #[gpui::test]
    fn a_live_session_asks_before_it_is_replaced(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let window = main_window(&fx, cx);
        let id = window
            .update(cx, |shell, window, cx| {
                let id = live_tab(shell, ssh(), "box");
                shell.request_force_reconnect(&id, window, cx);
                id
            })
            .unwrap();
        let (request, compact, bound) = asked(&window, cx).expect("a question");
        assert_eq!(request.title, "Force reconnect box?");
        assert_eq!(
            request.description.as_deref(),
            Some(
                "This starts a fresh connection in the same tab. Programs in an ordinary SSH \
                 shell may stop."
            )
        );
        assert_eq!(request.confirm_label, "Force reconnect");
        assert!(request.destructive && !compact);
        assert_eq!((request.checkbox, bound), (None, None));
        answer(&window, ConfirmEvent::Cancelled, cx);

        // Every remote session of the window at once.
        let asked_all = window
            .update(cx, |shell, window, cx| {
                assert_eq!(
                    shell.tabs.tab(&id).map(|tab| tab.status),
                    Some(TabStatus::Connected)
                );
                shell.request_force_reconnect_all(window, cx)
            })
            .unwrap();
        assert!(asked_all);
        let (request, compact, _) = asked(&window, cx).expect("a question");
        assert_eq!(request.title, "Force reconnect 1 remote session?");
        assert_eq!(
            request.description.as_deref(),
            Some(
                "This replaces 1 live or connecting session in the same tabs. Programs in \
                 ordinary SSH shells may stop."
            )
        );
        assert_eq!(request.confirm_label, "Force reconnect all");
        assert!(request.destructive && !compact);

        answer(&window, ConfirmEvent::Confirmed { checked: false }, cx);
        window
            .update(cx, |shell, _, _| {
                assert!(shell.confirm.is_none());
                let said = shell.toast.as_ref().map(|toast| toast.message.to_string());
                assert_eq!(said.as_deref(), Some("Reconnecting 1 remote session…"));
            })
            .unwrap();
    }

    /// Without a remote session there is nothing to replace, and nothing is asked.
    #[gpui::test]
    fn a_window_without_remote_sessions_asks_nothing(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let window = main_window(&fx, cx);
        let asked_all = window
            .update(cx, |shell, window, cx| {
                shell.request_force_reconnect_all(window, cx)
            })
            .unwrap();
        assert!(!asked_all);
        assert!(asked(&window, cx).is_none());
    }
}

/// `useDialPrompts` of `components/WindowDialPrompts.tsx`: the questions a panel started
/// share the window's queue and leave it when the panel closes.
mod panel_prompts {
    use async_channel::TryRecvError;
    use muxus_app::features::forwarding::start::DialAnswer;

    use super::*;
    use crate::ui::prompts::{PromptReply, SessionPrompt};

    fn key_of(host: &str) -> SessionPrompt {
        let key = serde_json::json!({
            "host": host,
            "port": 22,
            "fingerprint": "SHA256:test",
            "keyType": "ed25519",
            "state": "new",
        });
        SessionPrompt::HostKey(serde_json::from_value(key).unwrap())
    }

    #[gpui::test]
    fn a_panel_that_closes_takes_its_questions_and_no_others(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let window = main_window(&fx, cx);
        let ask = |key: &str, host: &str, cx: &mut TestAppContext| {
            let (reply, answer) = async_channel::bounded::<DialAnswer>(1);
            window
                .update(cx, |shell, _, cx| {
                    let reply = Some(PromptReply::Tunnel(reply));
                    shell.queue_prompt(key.into(), key_of(host), reply, cx);
                })
                .unwrap();
            answer
        };
        let first = ask("tunnel-prompt:1", "a", cx);
        let other = ask("environment-prompt:2", "b", cx);
        let second = ask("tunnel-prompt:3", "c", cx);
        // The first of them is on screen by now.
        window
            .update(cx, |shell, window, cx| {
                shell.sync_prompt_dialog(window, cx);
                assert!(shell.prompt_dialog.is_some());
                shell.close_prompts_under("tunnel-prompt:", cx);
                assert!(shell.prompt_dialog.is_none());
                let waiting: Vec<&str> = shell.prompts.iter().map(|(key, _)| &**key).collect();
                assert_eq!(waiting, ["environment-prompt:2"]);
            })
            .unwrap();
        assert_eq!(first.try_recv(), Err(TryRecvError::Closed));
        assert_eq!(second.try_recv(), Err(TryRecvError::Closed));
        assert_eq!(other.try_recv(), Err(TryRecvError::Empty));
    }
}

/// The sidebar: its rail and the one panel beside it (`layout/Sidebar.tsx`,
/// `components/sidebar/RailItem.tsx`).
mod rail {
    use gpui::{KeyUpEvent, Keystroke, Modifiers, MouseButton, VisualTestContext};
    use muxus_app::features::environments::hub::PanelScope;
    use muxus_app::state::flow_geometry::{RAIL_PINNED_WIDTH, RAIL_WIDTH, rail_height};
    use muxus_app::state::sidebar_rail::{RailAction, RailItemId};
    use muxus_app::state::ui::SidebarView;
    use muxus_app::state::window_prefs;
    use muxus_ui::gpui_kit::{point, px, size};
    use muxus_ui::theme::{ActiveTheme, ThemeId};

    use super::*;

    /// Two frames: one lays the window out, the next is drawn with what the first measured.
    fn frames(window: &WindowHandle<AppShell>, cx: &mut TestAppContext) {
        for _ in 0..2 {
            window.update(cx, |_, window, _| window.refresh()).unwrap();
            cx.run_until_parked();
        }
    }

    /// A window of 1200 by 800 with nothing open.
    fn rail_window(fx: &Fixture, cx: &mut TestAppContext) -> WindowHandle<AppShell> {
        let window = main_window(fx, cx);
        cx.simulate_window_resize(window.into(), size(px(1200.), px(800.)));
        frames(&window, cx);
        window
    }

    /// Click the middle of an item of the rail.
    fn click(window: &WindowHandle<AppShell>, cx: &mut TestAppContext, id: RailItemId) {
        let at = window
            .update(cx, |shell, _, _| {
                shell
                    .rail
                    .item_bounds(id)
                    .expect("the item is drawn")
                    .center()
            })
            .unwrap();
        VisualTestContext::from_window((*window).into(), cx).simulate_click(at, Modifiers::none());
        frames(window, cx);
    }

    /// The view in front, and whether the panel is open on it.
    fn sidebar(window: &WindowHandle<AppShell>, cx: &mut TestAppContext) -> (SidebarView, bool) {
        window
            .update(cx, |shell, _, _| {
                (shell.sidebar_view(), shell.rail.sidebar.sidebar_panel_open)
            })
            .unwrap()
    }

    /// Whether an item of the rail has the keyboard.
    fn focused(window: &WindowHandle<AppShell>, cx: &mut TestAppContext, id: RailItemId) -> bool {
        window
            .update(cx, |shell, window, cx| {
                shell.rail_focus(id, cx).is_focused(window)
            })
            .unwrap()
    }

    #[gpui::test]
    fn a_click_on_the_view_in_front_closes_the_panel_and_the_rail_remembers_the_view(
        cx: &mut TestAppContext,
    ) {
        let fx = Fixture::start(|_| {});
        let window = rail_window(&fx, cx);
        assert_eq!(sidebar(&window, cx), (SidebarView::Hosts, true));
        click(&window, cx, RailItemId::View(SidebarView::Hosts));
        assert_eq!(sidebar(&window, cx), (SidebarView::Hosts, false));
        // Another view opens the panel on it; the same click again closes it, and once more
        // brings the same view back.
        let files = RailItemId::View(SidebarView::Files);
        click(&window, cx, files);
        assert_eq!(sidebar(&window, cx), (SidebarView::Files, true));
        click(&window, cx, files);
        assert_eq!(sidebar(&window, cx), (SidebarView::Files, false));
        click(&window, cx, files);
        assert_eq!(sidebar(&window, cx), (SidebarView::Files, true));
        // Straight to another view, without closing in between; its panel is made for it.
        click(&window, cx, RailItemId::View(SidebarView::Forwarding));
        assert_eq!(sidebar(&window, cx), (SidebarView::Forwarding, true));
        let (made, open) = window
            .update(cx, |shell, _, _| {
                (
                    shell.features.forwarding.is_some(),
                    shell.rail.sidebar.forwarding_open,
                )
            })
            .unwrap();
        assert!(made && open);
    }

    #[gpui::test]
    fn arrow_keys_walk_the_views_and_the_keyboard_stays_on_the_rail(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let window = rail_window(&fx, cx);
        let view = RailItemId::View;
        window
            .update(cx, |shell, window, cx| {
                let focus = shell.rail_focus(view(SidebarView::Hosts), cx);
                window.focus(&focus, cx);
            })
            .unwrap();
        frames(&window, cx);
        let press = |key: &str, cx: &mut TestAppContext| {
            cx.simulate_keystrokes(window.into(), key);
            frames(&window, cx);
            sidebar(&window, cx)
        };
        // Each arrow brings the view it lands on to the front, and the keyboard goes with it.
        assert_eq!(press("down", cx), (SidebarView::Files, true));
        assert!(focused(&window, cx, view(SidebarView::Files)));
        assert_eq!(press("up", cx), (SidebarView::Hosts, true));
        // The walk wraps at its ends.
        assert_eq!(press("up", cx), (SidebarView::Forwarding, true));
        assert!(focused(&window, cx, view(SidebarView::Forwarding)));
        assert_eq!(press("home", cx), (SidebarView::Hosts, true));
        assert_eq!(press("end", cx), (SidebarView::Forwarding, true));
        // Enter on the view in front closes the panel; the keyboard stays where it is. A key
        // presses an item when it is let go.
        let enter = |cx: &mut TestAppContext| {
            cx.simulate_keystrokes(window.into(), "enter");
            VisualTestContext::from_window(window.into(), cx).simulate_event(KeyUpEvent {
                keystroke: Keystroke::parse("enter").unwrap(),
            });
            frames(&window, cx);
            sidebar(&window, cx)
        };
        assert_eq!(enter(cx), (SidebarView::Forwarding, false));
        assert!(focused(&window, cx, view(SidebarView::Forwarding)));
        assert_eq!(enter(cx), (SidebarView::Forwarding, true));
        assert!(focused(&window, cx, view(SidebarView::Forwarding)));
    }

    #[gpui::test]
    fn the_pin_shows_the_names_beside_the_icons_and_is_remembered(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let window = rail_window(&fx, cx);
        let pin = RailItemId::Button(RailAction::Pin);
        let width = |cx: &mut TestAppContext| {
            window
                .update(cx, |shell, _, _| {
                    let bounds = shell.rail.item_bounds(pin).expect("the pin is drawn");
                    (
                        f32::from(bounds.size.width),
                        window_prefs::sidebar_rail_pinned(&shell.prefs),
                    )
                })
                .unwrap()
        };
        // An icon's square less the pixel of the card's edge, then a row of the pinned rail
        // (`mx: 6px` in a rail of 196px).
        assert_eq!(width(cx), (35., false));
        click(&window, cx, pin);
        assert_eq!(width(cx), (RAIL_PINNED_WIDTH - 1. - 12., true));
        click(&window, cx, pin);
        assert_eq!(width(cx), (35., false));
    }

    #[gpui::test]
    fn a_short_window_leaves_out_the_last_icons_of_the_rail_the_pin_first(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let window = rail_window(&fx, cx);
        let left_out = |height: f32, cx: &mut TestAppContext| {
            cx.simulate_window_resize(window.into(), size(px(1200.), px(height)));
            frames(&window, cx);
            window
                .update(cx, |shell, _, _| shell.rail_left_out().to_vec())
                .unwrap()
        };
        assert!(left_out(800., cx).is_empty());
        // Five views, the monitor and five buttons need 480px between the bars. What is
        // around the rail is the top bar and the status bar.
        let around = 800.
            - window
                .update(cx, |shell, _, _| {
                    let top = shell
                        .rail
                        .item_bounds(RailItemId::View(SidebarView::Hosts))
                        .unwrap();
                    let bottom = shell
                        .rail
                        .item_bounds(RailItemId::Button(RailAction::Pin))
                        .unwrap();
                    f32::from(bottom.bottom() - top.top()) + 12.
                })
                .unwrap();
        assert!(left_out(around + rail_height(11), cx).is_empty());
        assert_eq!(
            left_out(around + rail_height(11) - 1., cx),
            [RailAction::Pin]
        );
        assert_eq!(
            left_out(around + rail_height(9), cx),
            [RailAction::Pin, RailAction::Shortcuts]
        );
        // The views and the settings always stay.
        assert_eq!(
            left_out(around + 100., cx),
            [
                RailAction::Pin,
                RailAction::Shortcuts,
                RailAction::Appearance,
                RailAction::History,
                RailAction::Monitor
            ]
        );
    }

    #[gpui::test]
    fn asking_for_a_view_brings_a_hidden_sidebar_back(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let window = rail_window(&fx, cx);
        window
            .update(cx, |shell, _, cx| {
                shell.prefs.sidebar_collapsed = true;
                shell.set_forwarding_open(true, cx);
            })
            .unwrap();
        frames(&window, cx);
        assert_eq!(sidebar(&window, cx), (SidebarView::Forwarding, true));
        let collapsed = window
            .update(cx, |shell, _, _| shell.prefs.sidebar_collapsed)
            .unwrap();
        assert!(!collapsed);
        // Put away from its own control, the view leaves the hosts in its place.
        window
            .update(cx, |shell, _, cx| shell.set_forwarding_open(false, cx))
            .unwrap();
        frames(&window, cx);
        assert_eq!(sidebar(&window, cx), (SidebarView::Hosts, true));
    }

    #[gpui::test]
    fn the_workloads_view_and_what_reads_the_hosts_follow_each_other(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let window = rail_window(&fx, cx);
        let scope = |cx: &mut TestAppContext| {
            window
                .update(cx, |shell, _, cx| {
                    let hub = shell.environments_hub(cx).expect("the window has a hub");
                    hub.read(cx).panel().clone()
                })
                .unwrap()
        };
        assert_eq!(scope(cx), PanelScope::Closed);
        // The rail opens the view: the hub starts reading every host.
        click(&window, cx, RailItemId::View(SidebarView::Environments));
        assert_eq!(sidebar(&window, cx), (SidebarView::Environments, true));
        assert_eq!(scope(cx), PanelScope::All);
        // Another view in front: the hub lets go.
        click(&window, cx, RailItemId::View(SidebarView::Hosts));
        assert_eq!(scope(cx), PanelScope::Closed);
        // A host's row asks for its workloads: the view comes to the front, narrowed to it.
        window
            .update(cx, |shell, _, cx| {
                let hub = shell.environments_hub(cx).unwrap();
                hub.update(cx, |hub, cx| hub.toggle_host("ssh:box", cx));
            })
            .unwrap();
        frames(&window, cx);
        assert_eq!(sidebar(&window, cx), (SidebarView::Environments, true));
        let narrowed = window
            .update(cx, |shell, _, _| {
                shell
                    .rail
                    .sidebar
                    .environments_panel
                    .clone()
                    .and_then(|scope| scope.host_key)
            })
            .unwrap();
        assert_eq!(narrowed.as_deref(), Some("ssh:box"));
        // Closed from the panel's own control, the hosts come back.
        window
            .update(cx, |shell, _, cx| {
                let hub = shell.environments_hub(cx).unwrap();
                hub.update(cx, |hub, cx| hub.set_panel(PanelScope::Closed, cx));
            })
            .unwrap();
        frames(&window, cx);
        assert_eq!(sidebar(&window, cx), (SidebarView::Hosts, true));
    }

    #[gpui::test]
    fn the_keyboard_leaves_the_sidebar_when_it_is_put_away(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let window = rail_window(&fx, cx);
        let settings = RailItemId::Button(RailAction::Settings);
        window
            .update(cx, |shell, window, cx| {
                let focus = shell.rail_focus(settings, cx);
                window.focus(&focus, cx);
            })
            .unwrap();
        frames(&window, cx);
        assert!(focused(&window, cx, settings));
        window
            .update(cx, |shell, _, cx| {
                shell.prefs.sidebar_collapsed = true;
                cx.notify();
            })
            .unwrap();
        frames(&window, cx);
        assert!(!focused(&window, cx, settings));
        let on_body = window
            .update(cx, |shell, window, _| shell.body_focus.is_focused(window))
            .unwrap();
        assert!(on_body);
    }

    #[gpui::test]
    fn the_grip_between_panel_and_panes_resizes_the_panel_and_the_width_is_remembered(
        cx: &mut TestAppContext,
    ) {
        let fx = Fixture::start(|_| {});
        let window = rail_window(&fx, cx);
        let width = |cx: &mut TestAppContext| {
            window
                .update(cx, |shell, _, _| shell.prefs.sidebar_width)
                .unwrap()
        };
        let before = width(cx);
        // The grip is the last 8px of the panel's frame, which starts a pixel inside the rail.
        let grip = point(px(RAIL_WIDTH - 1. + before as f32 - 4.), px(400.));
        let mut visual = VisualTestContext::from_window(window.into(), cx);
        visual.simulate_mouse_down(grip, MouseButton::Left, Modifiers::none());
        let dragged = point(grip.x + px(60.), grip.y);
        visual.simulate_mouse_move(dragged, MouseButton::Left, Modifiers::none());
        frames(&window, cx);
        // While it is dragged the panel follows, and nothing is written yet.
        assert_eq!(width(cx), before);
        let mut visual = VisualTestContext::from_window(window.into(), cx);
        visual.simulate_mouse_up(dragged, MouseButton::Left, Modifiers::none());
        frames(&window, cx);
        assert_eq!(width(cx), before + 60.);
        // The Workloads view has a width of its own, which the hosts' width leaves alone.
        click(&window, cx, RailItemId::View(SidebarView::Environments));
        let workloads = window
            .update(cx, |shell, _, _| shell.prefs.environments_panel_width)
            .unwrap();
        let grip = point(px(RAIL_WIDTH - 1. + workloads as f32 - 4.), px(400.));
        let mut visual = VisualTestContext::from_window(window.into(), cx);
        visual.simulate_mouse_down(grip, MouseButton::Left, Modifiers::none());
        let dragged = point(grip.x - px(40.), grip.y);
        visual.simulate_mouse_move(dragged, MouseButton::Left, Modifiers::none());
        visual.simulate_mouse_up(dragged, MouseButton::Left, Modifiers::none());
        frames(&window, cx);
        let (hosts, now) = window
            .update(cx, |shell, _, _| {
                (
                    shell.prefs.sidebar_width,
                    shell.prefs.environments_panel_width,
                )
            })
            .unwrap();
        assert_eq!((hosts, now), (before + 60., workloads - 40.));
    }

    #[gpui::test]
    fn a_view_that_fills_the_window_gives_it_back_on_escape_and_when_it_leaves_the_front(
        cx: &mut TestAppContext,
    ) {
        let fx = Fixture::start(|_| {});
        let window = rail_window(&fx, cx);
        let workloads = RailItemId::View(SidebarView::Environments);
        click(&window, cx, workloads);
        let fill = |cx: &mut TestAppContext| {
            window
                .update(cx, |shell, window, cx| {
                    shell.set_sidebar_full(true, cx);
                    // The keyboard is in the panel, as after a click on its button.
                    let panel = shell.rail.panel_scope(cx);
                    window.focus(&panel, cx);
                })
                .unwrap();
            frames(&window, cx);
        };
        let full = |cx: &mut TestAppContext| {
            window
                .update(cx, |shell, _, _| shell.sidebar_full())
                .unwrap()
        };
        fill(cx);
        assert!(full(cx));
        cx.simulate_keystrokes(window.into(), "escape");
        frames(&window, cx);
        assert!(!full(cx));
        // Another view in front, or the panel closed: the next view starts beside the panes.
        fill(cx);
        click(&window, cx, RailItemId::View(SidebarView::Hosts));
        assert!(!full(cx));
        click(&window, cx, workloads);
        assert!(!full(cx));
        fill(cx);
        click(&window, cx, workloads);
        click(&window, cx, workloads);
        assert_eq!(sidebar(&window, cx), (SidebarView::Environments, true));
        assert!(!full(cx));
    }

    /// "Fill the window" of the file browser with a session that has files: a local session
    /// that is connected shows this computer's. Without one there is nothing to fill the
    /// window with; with one the browser fills it, Escape gives the room back, and so does
    /// the session when it leaves.
    #[gpui::test]
    fn the_file_browser_fills_the_window_while_its_session_has_files(cx: &mut TestAppContext) {
        use muxus_app::state::tabs::{TabPatch, TabStatus};

        let fx = Fixture::start(|_| {});
        let window = rail_window(&fx, cx);
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("notes.txt"), "kept").unwrap();
        click(&window, cx, RailItemId::View(SidebarView::Files));
        let fill = |cx: &mut TestAppContext| {
            window
                .update(cx, |shell, window, cx| {
                    shell.set_sidebar_full(true, cx);
                    let panel = shell.rail.panel_scope(cx);
                    window.focus(&panel, cx);
                })
                .unwrap();
            frames(&window, cx);
        };
        // Whether the browser fills the window, and whether it has files to show.
        let state = |cx: &mut TestAppContext| {
            window
                .update(cx, |shell, _, cx| {
                    let files = shell
                        .docked_file_browser()
                        .is_some_and(|docked| docked.read(cx).has_files());
                    (shell.sidebar_full(), files)
                })
                .unwrap()
        };
        fill(cx);
        assert_eq!(state(cx), (false, false));

        // The session's folder is a scratch one: the browser follows the terminal there.
        let cwd = folder.path().to_string_lossy().into_owned();
        let tab = window
            .update(cx, |shell, _, cx| {
                let local = serde_json::from_value(serde_json::json!({ "kind": "local" }));
                let id = shell.tabs.open(local.unwrap(), "shell");
                shell.tabs.update(
                    &id,
                    TabPatch {
                        status: Some(TabStatus::Connected),
                        terminal_cwd: Some(Some(cwd.clone())),
                        ..TabPatch::default()
                    },
                );
                shell.tabs_changed(cx);
                id
            })
            .unwrap();
        frames(&window, cx);
        assert_eq!(state(cx), (false, true));
        fill(cx);
        assert_eq!(state(cx), (true, true));
        // Drawn again with the same session in front, it stays.
        frames(&window, cx);
        assert_eq!(state(cx), (true, true));
        cx.simulate_keystrokes(window.into(), "escape");
        frames(&window, cx);
        assert_eq!(state(cx), (false, true));

        fill(cx);
        assert_eq!(state(cx), (true, true));
        window
            .update(cx, |shell, _, cx| {
                shell.tabs.close(&tab);
                shell.tabs_changed(cx);
            })
            .unwrap();
        frames(&window, cx);
        assert_eq!(state(cx), (false, false));
    }

    #[gpui::test]
    fn a_theme_of_the_appearance_menu_chooses_its_mode_and_leaves_the_other_modes_theme(
        cx: &mut TestAppContext,
    ) {
        let fx = Fixture::start(|_| {});
        let window = rail_window(&fx, cx);
        click(&window, cx, RailItemId::Button(RailAction::Appearance));
        let open = window
            .update(cx, |shell, _, _| {
                matches!(
                    shell.menu,
                    Some(super::super::shell::ShellMenu::RailAppearance)
                )
            })
            .unwrap();
        assert!(open);
        let chosen = |cx: &mut TestAppContext| {
            window
                .update(cx, |shell, _, cx| {
                    (
                        cx.theme().app.id,
                        window_prefs::light_theme(&shell.prefs),
                        window_prefs::dark_theme(&shell.prefs),
                        shell.menu.is_some(),
                    )
                })
                .unwrap()
        };
        window
            .update(cx, |shell, window, cx| {
                shell.choose_theme(Some(ThemeId::Fjord.theme()), window, cx)
            })
            .unwrap();
        frames(&window, cx);
        assert_eq!(chosen(cx), (ThemeId::Fjord, "light", "fjord", false));
        window
            .update(cx, |shell, window, cx| {
                shell.choose_theme(Some(ThemeId::Latte.theme()), window, cx)
            })
            .unwrap();
        frames(&window, cx);
        assert_eq!(chosen(cx), (ThemeId::Latte, "latte", "fjord", false));
    }
}

/// The rows of tabs (`components/TabStrip.tsx`, `GroupControls.tsx`, `TabPaneActions.tsx`) and
/// the name a far end gives a tab (`attachProgramTitle` in `terminal-session.ts`).
mod tab_rows {
    use gpui::{Modifiers, MouseButton, VisualTestContext};
    use muxus_app::state::tab_groups::tabs_in_strip;
    use muxus_app::state::tab_strip::{FLAT_TAB_WIDTH, TAB_MARGIN};
    use muxus_app::state::tab_views::view_of_pane;
    use muxus_app::state::tabs::Edge;
    use muxus_ui::gpui_kit::{Pixels, Point, point, px, size};

    use super::*;
    use crate::ui::prefs::TabNumberVisibility;
    use crate::ui::shell::ShellMenu;
    use crate::ui::strip::StripMenu;
    use crate::ui::tab_drag::TabDropIndicator;

    /// A few frames: a row is laid out by what the one before it measured.
    fn frames(window: &WindowHandle<AppShell>, cx: &mut TestAppContext) {
        for _ in 0..4 {
            window.update(cx, |_, window, _| window.refresh()).unwrap();
            cx.run_until_parked();
        }
    }

    /// A window of 1200 by 800 with one tab for each of `hosts`, none of which connects.
    fn window_with(
        fx: &Fixture,
        hosts: &[&str],
        cx: &mut TestAppContext,
    ) -> (WindowHandle<AppShell>, Vec<String>) {
        let window = main_window(fx, cx);
        cx.simulate_window_resize(window.into(), size(px(1200.), px(800.)));
        let ids = window
            .update(cx, |shell, _, cx| {
                let ids: Vec<String> = hosts
                    .iter()
                    .map(|host| {
                        let id = shell.tabs.open(muxus_app::model::ssh_profile(*host), *host);
                        if let Some(tab) = shell.tabs.tabs.iter_mut().find(|tab| tab.id == id) {
                            tab.connect_on_mount = false;
                        }
                        id
                    })
                    .collect();
                shell.tabs_changed(cx);
                ids
            })
            .unwrap();
        frames(&window, cx);
        (window, ids)
    }

    fn change(
        window: &WindowHandle<AppShell>,
        cx: &mut TestAppContext,
        change: impl FnOnce(&mut AppShell),
    ) {
        window
            .update(cx, |shell, _, cx| {
                change(shell);
                shell.tabs_changed(cx);
            })
            .unwrap();
        frames(window, cx);
    }

    fn painted(
        window: &WindowHandle<AppShell>,
        selector: String,
        cx: &mut TestAppContext,
    ) -> Option<PxBounds> {
        let selector: &'static str = Box::leak(selector.into_boxed_str());
        VisualTestContext::from_window((*window).into(), cx).debug_bounds(selector)
    }

    fn click(
        window: &WindowHandle<AppShell>,
        at: Point<Pixels>,
        button: MouseButton,
        cx: &mut TestAppContext,
    ) {
        let mut visual = VisualTestContext::from_window((*window).into(), cx);
        visual.simulate_mouse_down(at, button, Modifiers::none());
        visual.simulate_mouse_up(at, button, Modifiers::none());
        frames(window, cx);
    }

    fn front(window: &WindowHandle<AppShell>, cx: &mut TestAppContext) -> Option<String> {
        window
            .update(cx, |shell, _, _| shell.tabs.active_id.clone())
            .unwrap()
    }

    /// The row the window's panes share, by its key, and its tabs in the order it shows them.
    fn row(window: &WindowHandle<AppShell>, cx: &mut TestAppContext) -> (String, Vec<String>) {
        window
            .update(cx, |shell, _, _| {
                let pane = shell.tabs.active_pane_id.clone();
                let groups = match view_of_pane(&shell.tabs.tab_views, &pane) {
                    Some(view) => view.groups.clone(),
                    None => shell.tabs.groups.clone().unwrap_or_default(),
                };
                let order = tabs_in_strip(&groups, &shell.tabs.tabs, false)
                    .into_iter()
                    .map(|tab| tab.id.clone())
                    .collect();
                (shell.row_of_pane(&pane), order)
            })
            .unwrap()
    }

    /// `flatTabWidth` and `showTab`: in the row all panes share, tabs are equally wide with
    /// 4px between them, and a press on one brings it to the front.
    #[gpui::test]
    fn tabs_of_the_shared_row_are_equally_wide_and_a_press_brings_one_to_the_front(
        cx: &mut TestAppContext,
    ) {
        let fx = Fixture::start(|_| {});
        let (window, ids) = window_with(&fx, &["a", "b", "c"], cx);
        let places: Vec<PxBounds> = ids.iter().map(|id| tab_bounds(&window, id, cx)).collect();
        for place in &places {
            assert_eq!(place.size.width, px(FLAT_TAB_WIDTH));
            assert_eq!(place.size.height, px(29.));
        }
        assert_eq!(places[1].left() - places[0].right(), px(TAB_MARGIN));
        assert_eq!(places[2].left() - places[1].right(), px(TAB_MARGIN));
        assert_eq!(front(&window, cx).as_ref(), Some(&ids[2]));
        click(&window, places[0].center(), MouseButton::Left, cx);
        assert_eq!(front(&window, cx).as_ref(), Some(&ids[0]));
    }

    /// `useTabViewport`: a row with more tabs than it has room for keeps the tab in front in
    /// view and shows an arrow where tabs are out of sight. A press on an arrow scrolls the
    /// row and is not a press on the tab beneath it; a right click lists every tab.
    #[gpui::test]
    fn a_full_row_scrolls_under_its_arrows_and_lists_its_tabs(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let hosts: Vec<String> = (0..12).map(|index| format!("h{index}")).collect();
        let hosts: Vec<&str> = hosts.iter().map(String::as_str).collect();
        let (window, ids) = window_with(&fx, &hosts, cx);
        let (key, _) = row(&window, cx);
        let earlier = format!("tabs-scroll-earlier-{key}");
        let later = format!("tabs-scroll-later-{key}");
        // The last tab is in front, at the end of the row.
        assert!(painted(&window, earlier.clone(), cx).is_some());
        assert_eq!(painted(&window, later.clone(), cx), None);

        change(&window, cx, |shell| shell.tabs.activate(&ids[0]));
        assert_eq!(painted(&window, earlier.clone(), cx), None);
        let arrow = painted(&window, later.clone(), cx).expect("the arrow to later tabs");
        let before = tab_bounds(&window, &ids[0], cx).left();
        click(&window, arrow.center(), MouseButton::Left, cx);
        assert_eq!(front(&window, cx).as_ref(), Some(&ids[0]));
        assert!(tab_bounds(&window, &ids[0], cx).left() < before);

        // The arrow is round, as the client's button is: in a corner of its square the
        // pointer is on the tab beneath, and a press there brings that tab to the front.
        let arrow = painted(&window, later.clone(), cx).expect("the arrow to later tabs");
        let corners = [
            arrow.origin + point(px(1.), px(1.)),
            point(arrow.left() + px(1.), arrow.bottom() - px(1.)),
        ];
        let (corner, beneath) = window
            .update(cx, |shell, _, _| {
                let tabs = shell.geometry.tabs.borrow();
                corners.iter().find_map(|corner| {
                    ids.iter()
                        .find(|id| {
                            tabs.get(id.as_str())
                                .is_some_and(|tab| tab.contains(corner))
                        })
                        .map(|id| (*corner, id.clone()))
                })
            })
            .unwrap()
            .expect("a tab lies under a corner of the arrow");
        VisualTestContext::from_window(*window, cx).simulate_mouse_move(
            corner,
            None,
            Modifiers::none(),
        );
        frames(&window, cx);
        click(&window, corner, MouseButton::Left, cx);
        assert_eq!(front(&window, cx), Some(beneath.clone()));
        // On its disc the press is the arrow's again.
        if let Some(arrow) = painted(&window, later, cx) {
            VisualTestContext::from_window(*window, cx).simulate_mouse_move(
                arrow.center(),
                None,
                Modifiers::none(),
            );
            frames(&window, cx);
            click(&window, arrow.center(), MouseButton::Left, cx);
            assert_eq!(front(&window, cx), Some(beneath));
        }

        let arrow = painted(&window, earlier, cx).expect("the arrow to earlier tabs");
        click(&window, arrow.center(), MouseButton::Right, cx);
        let listed = window
            .update(cx, |shell, _, _| {
                matches!(shell.menu, Some(ShellMenu::AllTabs { .. }))
            })
            .unwrap();
        assert!(listed);
    }

    /// `GroupControls`: with the tab groups shown, the tabs of a host stand under its name.
    /// The group in front shows its tabs, another one its name alone; a press on that name
    /// brings the group's tab to the front, and the button at its end lists what the group
    /// can do.
    #[gpui::test]
    fn tab_groups_stand_under_the_name_of_their_host(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let (window, ids) = window_with(&fx, &["a", "a", "b"], cx);
        change(&window, cx, |shell| {
            if !shell.tabs.group_headers {
                shell.tabs.toggle_group_headers();
            }
        });
        let (key, _) = row(&window, cx);
        let spots = |cx: &mut TestAppContext| -> Vec<(String, PxBounds, PxBounds)> {
            window
                .update(cx, |shell, _, _| {
                    shell.strip.spots[&key]
                        .iter()
                        .map(|spot| {
                            (
                                spot.front.clone(),
                                spot.header.get().expect("the name was drawn"),
                                spot.field.get().expect("the group was drawn"),
                            )
                        })
                        .collect()
                })
                .unwrap()
        };
        let groups = spots(cx);
        assert_eq!(groups.len(), 2);
        let (of_a, name, field) = groups[0].clone();
        assert!(ids[..2].contains(&of_a));
        assert_eq!(groups[1].0, ids[2]);
        // Behind the group in front it is its name and no more: 2px around it.
        assert!(field.size.width - name.size.width <= px(4.));
        assert!(groups[1].2.size.width > groups[1].1.size.width + px(100.));

        click(
            &window,
            point(name.left() + px(20.), name.center().y),
            MouseButton::Left,
            cx,
        );
        assert_eq!(front(&window, cx), Some(of_a.clone()));
        let unfolded = spots(cx)[0].clone();
        assert!(unfolded.2.size.width > unfolded.1.size.width + px(100.));

        click(
            &window,
            point(unfolded.1.right() - px(13.), unfolded.1.center().y),
            MouseButton::Left,
            cx,
        );
        let menu = window
            .update(cx, |shell, _, _| match &shell.menu {
                Some(ShellMenu::Strip(StripMenu::Group { front, .. })) => Some(front.clone()),
                _ => None,
            })
            .unwrap();
        assert_eq!(menu, Some(of_a));
    }

    /// `useTabDrop` within a row all panes share: the row keeps its order while a tab is
    /// dragged along it, a line shows where the tab would stand, and it goes there when it
    /// is let go.
    #[gpui::test]
    fn a_tab_let_go_in_the_shared_row_lands_where_the_line_shows(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let (window, ids) = window_with(&fx, &["a", "b", "c"], cx);
        let third = tab_bounds(&window, &ids[2], cx);
        let mut whole = tab_bounds(&window, &ids[0], cx);
        whole.origin.x = px(0.);
        let whole = strip_from(whole, 4000.);
        let (_, order) = row(&window, cx);
        assert_eq!(order, ids);
        window
            .update(cx, |shell, _, cx| {
                let pane = shell.tabs.active_pane_id.clone();
                shell.tab_motion.settle_until = None;
                shell.tab_drag_started(&ids[0], cx);
                shell.tab_dragged_over(
                    &pane,
                    &ids[0],
                    point(third.right() - px(5.), third.center().y),
                    whole,
                    cx,
                );
                assert_eq!(
                    shell.tab_motion.drop,
                    Some(TabDropIndicator {
                        pane_id: pane.clone(),
                        target: Some(ids[2].clone()),
                        edge: Edge::After,
                        group: false,
                    })
                );
            })
            .unwrap();
        assert_eq!(row(&window, cx).1, ids);
        window
            .update(cx, |shell, _, cx| {
                let pane = shell.tabs.active_pane_id.clone();
                shell.drop_tab(&ids[0], &pane, Some(&ids[2]), Edge::After, cx);
                assert_eq!(shell.tab_motion.drop, None);
            })
            .unwrap();
        assert_eq!(
            row(&window, cx).1,
            [ids[1].clone(), ids[2].clone(), ids[0].clone()]
        );
    }

    /// `tabNumberVisibility`: a tab shows its number in place of its icon while the modifier
    /// of the shortcut that goes to it is held, or always.
    #[gpui::test]
    fn the_numbers_of_the_tabs_show_while_their_modifier_is_held(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let (window, ids) = window_with(&fx, &["a", "b"], cx);
        let numbered = |cx: &mut TestAppContext| -> Vec<bool> {
            ids.iter()
                .map(|id| painted(&window, format!("tab-number-{id}"), cx).is_some())
                .collect()
        };
        assert_eq!(numbered(cx), [false, false]);
        window
            .update(cx, |shell, _, cx| {
                shell.alt_held = true;
                cx.notify();
            })
            .unwrap();
        frames(&window, cx);
        assert_eq!(numbered(cx), [true, true]);
        window
            .update(cx, |shell, _, cx| {
                shell.alt_held = false;
                cx.notify();
            })
            .unwrap();
        frames(&window, cx);
        assert_eq!(numbered(cx), [false, false]);
        window
            .update(cx, |shell, _, cx| {
                shell.prefs.tab_number_visibility = TabNumberVisibility::Always;
                cx.notify();
            })
            .unwrap();
        frames(&window, cx);
        assert_eq!(numbered(cx), [true, true]);
    }

    /// The pointer on a tab is known to the window: its close button gets its room in the
    /// row of equal tabs, and the tab is linked with its pane (`tabLinksSx`).
    #[gpui::test]
    fn the_window_knows_the_tab_under_the_pointer(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let (window, ids) = window_with(&fx, &["a", "b"], cx);
        let first = tab_bounds(&window, &ids[0], cx);
        let over = |cx: &mut TestAppContext, at: Point<Pixels>| -> Vec<bool> {
            VisualTestContext::from_window(window.into(), cx).simulate_mouse_move(
                at,
                None,
                Modifiers::none(),
            );
            frames(&window, cx);
            window
                .update(cx, |shell, _, _| {
                    ids.iter().map(|id| shell.strip.is_hovered(id)).collect()
                })
                .unwrap()
        };
        assert_eq!(over(cx, first.center()), [true, false]);
        assert_eq!(over(cx, point(px(600.), px(600.))), [false, false]);
    }

    /// `attachProgramTitle` and its use in `terminal-session.ts`: a session opened by its
    /// address is called what its far end says it is, by the last title of every 200ms. A
    /// program's own title says nothing over SSH, and the name is forgotten when the next
    /// session of the tab starts to speak.
    #[gpui::test]
    fn a_session_opened_by_its_address_takes_the_name_its_far_end_gives(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let (window, ids) = window_with(&fx, &["10.0.0.7"], cx);
        let id = ids[0].clone();
        let named = |cx: &mut TestAppContext| -> Option<String> {
            window
                .update(cx, |shell, _, _| {
                    shell
                        .tabs
                        .tab(&id)
                        .and_then(|tab| tab.program_title.clone())
                })
                .unwrap()
        };
        let titled = |cx: &mut TestAppContext, titles: &[&str]| {
            window
                .update(cx, |shell, _, cx| {
                    for title in titles {
                        shell.on_program_title(&id, title, cx);
                    }
                })
                .unwrap();
            cx.run_until_parked();
        };
        let later = |cx: &mut TestAppContext| {
            cx.executor().advance_clock(Duration::from_millis(250));
            cx.run_until_parked();
        };
        // Until the OpenSSH configuration is read, an alias cannot be told from an address.
        let read = window
            .update(cx, |shell, _, _| {
                std::mem::take(&mut shell.catalog.ssh.path)
            })
            .unwrap();
        assert!(!read.is_empty());
        titled(cx, &["root@edge-7: ~"]);
        later(cx);
        assert_eq!(named(cx), None);
        window
            .update(cx, |shell, _, _| shell.catalog.ssh.path = read)
            .unwrap();
        titled(cx, &["vim notes.txt", "root@edge-7: ~/src"]);
        assert_eq!(named(cx), None);
        later(cx);
        assert_eq!(named(cx).as_deref(), Some("edge-7"));
        titled(cx, &["htop"]);
        later(cx);
        assert_eq!(named(cx).as_deref(), Some("edge-7"));
        // A title that waits is dropped with the session that set it.
        titled(cx, &["root@edge-8: ~"]);
        let renamed = window
            .update(cx, |shell, _, _| shell.session_output_began(&id))
            .unwrap();
        assert!(renamed);
        assert_eq!(named(cx), None);
        later(cx);
        assert_eq!(named(cx), None);
    }

    /// A tab of a shell in a WSL distribution wears the distribution's own picture in the
    /// place of its icon (`LocalShellIcon` of `TabMark`); a shell of this computer keeps
    /// its icon.
    #[gpui::test]
    fn a_tab_in_a_wsl_distribution_wears_its_picture(cx: &mut TestAppContext) {
        use muxus_app::features::wsl::WslFeed;
        use muxus_app::model::{LocalProfile, SessionProfile};
        use muxus_core::api::WslDistribution;

        let fx = Fixture::start(|_| {});
        let (window, _) = window_with(&fx, &[], cx);
        let (inside, plain) = window
            .update(cx, |shell, _, cx| {
                let local = |program: &str, args: &[&str]| {
                    SessionProfile::Local(LocalProfile {
                        shell: Some(program.to_owned()),
                        args: Some(args.iter().map(|arg| (*arg).to_owned()).collect()),
                        ..LocalProfile::default()
                    })
                };
                let inside = shell
                    .tabs
                    .open(local("wsl.exe", &["-d", "Ubuntu"]), "Ubuntu");
                let plain = shell.tabs.open(local("/bin/sh", &[]), "sh");
                for tab in shell.tabs.tabs.iter_mut() {
                    tab.connect_on_mount = false;
                }
                shell.tabs_changed(cx);
                (inside, plain)
            })
            .unwrap();
        frames(&window, cx);
        // Nothing is known of the distributions yet: every tab has its icon.
        let pictured = |cx: &mut TestAppContext, id: &str| {
            window
                .update(cx, |shell, _, _| shell.has_shell_picture(id))
                .unwrap()
        };
        assert!(!pictured(cx, &inside));
        cx.update(|cx| {
            let feed = WslFeed::global(cx).expect("the list of distributions every window shares");
            feed.update(cx, |feed, cx| {
                feed.publish(
                    vec![WslDistribution {
                        name: "Ubuntu".into(),
                        is_default: true,
                        running: Some(true),
                        kept: None,
                        sessions: None,
                        // A 1x1 PNG.
                        icon: Some("data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=".into()),
                    }],
                    cx,
                )
            });
        });
        frames(&window, cx);
        assert!(pictured(cx, &inside));
        assert!(!pictured(cx, &plain));
    }
}

mod tab_menu {
    use muxus_app::state::tab_canvas::{is_on_screen, tab_layout};
    use muxus_app::state::tab_groups::SplitRequest;
    use muxus_app::state::tab_menu::TabMenuAction;
    use muxus_app::state::tabs::SessionSetEntry;
    use muxus_app::state::workspace_layout::PaneDirection;
    use muxus_ui::gpui_kit::{Entity, point, px, size};

    use super::*;
    use crate::ui::shell::ShellMenu;
    use crate::ui::tab_placement::SaveSplitDialog;

    const SAVE_SPLIT: &str = "save-split";

    /// A few frames: a menu is laid out by what the frame before it measured.
    fn frames(window: &WindowHandle<AppShell>, cx: &mut TestAppContext) {
        for _ in 0..4 {
            window.update(cx, |_, window, _| window.refresh()).unwrap();
            cx.run_until_parked();
        }
    }

    /// A window of 1200 by 800 with one tab for each of `hosts`, none of which connects.
    fn window_with(
        fx: &Fixture,
        hosts: &[&str],
        cx: &mut TestAppContext,
    ) -> (WindowHandle<AppShell>, Vec<String>) {
        let window = main_window(fx, cx);
        cx.simulate_window_resize(window.into(), size(px(1200.), px(800.)));
        let ids = window
            .update(cx, |shell, _, cx| {
                let ids: Vec<String> = hosts
                    .iter()
                    .map(|host| shell.tabs.open(muxus_app::model::ssh_profile(*host), *host))
                    .collect();
                for tab in &mut shell.tabs.tabs {
                    tab.connect_on_mount = false;
                }
                shell.tabs_changed(cx);
                ids
            })
            .unwrap();
        frames(&window, cx);
        (window, ids)
    }

    /// Choose a row of the menu of `tab`.
    fn choose(
        window: &WindowHandle<AppShell>,
        tab: &str,
        action: TabMenuAction,
        cx: &mut TestAppContext,
    ) {
        window
            .update(cx, |shell, window, cx| {
                shell.run_tab_menu_action(tab, action, window, cx);
                for tab in &mut shell.tabs.tabs {
                    tab.connect_on_mount = false;
                }
            })
            .unwrap();
        frames(window, cx);
    }

    fn read<T>(
        window: &WindowHandle<AppShell>,
        cx: &mut TestAppContext,
        read: impl FnOnce(&AppShell) -> T,
    ) -> T {
        window.update(cx, |shell, _, _| read(shell)).unwrap()
    }

    /// The question about a split, while it is on screen.
    fn question(
        window: &WindowHandle<AppShell>,
        cx: &mut TestAppContext,
    ) -> Option<Entity<SaveSplitDialog>> {
        cx.run_until_parked();
        read(window, cx, |shell| {
            let overlay = shell
                .overlays
                .iter()
                .find(|overlay| overlay.key == SAVE_SPLIT)?;
            overlay.view.clone().downcast::<SaveSplitDialog>().ok()
        })
    }

    /// Type a name into the question and tell whether it can be saved under it, and why not.
    fn typed(
        window: &WindowHandle<AppShell>,
        dialog: &Entity<SaveSplitDialog>,
        name: &str,
        cx: &mut TestAppContext,
    ) -> (bool, Option<&'static str>) {
        window
            .update(cx, |_, window, cx| {
                let input = dialog.read(cx).input.clone();
                input.update(cx, |input, cx| input.set_value(name.to_owned(), window, cx));
                let dialog = dialog.read(cx);
                (dialog.can_submit(cx), dialog.problem(cx))
            })
            .unwrap()
    }

    fn workspace_names(window: &WindowHandle<AppShell>, cx: &mut TestAppContext) -> Vec<String> {
        window
            .update(cx, |shell, _, cx| {
                let workspaces = shell.workspaces.as_ref().expect("a workspace runtime");
                let mut names: Vec<String> = workspaces
                    .read(cx)
                    .state()
                    .workspaces
                    .iter()
                    .map(|workspace| workspace.name.clone())
                    .collect();
                names.sort();
                names
            })
            .unwrap()
    }

    /// `TabContextMenu`: the menu of a tab is drawn for every kind of row it has, and what
    /// a row does is done to the tab the menu was opened on, in focus or behind another.
    #[gpui::test]
    fn the_rows_of_a_tab_menu_act_on_the_tab_it_was_opened_on(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let (window, ids) = window_with(&fx, &["web-01", "db-01"], cx);
        let (web, db) = (ids[0].clone(), ids[1].clone());
        // A right click on the tab behind the one in focus: its menu is drawn, flags and
        // submenus and all, and stays until a row is chosen.
        window
            .update(cx, |shell, _, cx| {
                shell.menu = Some(ShellMenu::Tab {
                    tab_id: web.clone(),
                    position: point(px(300.), px(90.)),
                });
                cx.notify();
            })
            .unwrap();
        frames(&window, cx);
        assert!(read(&window, cx, |shell| matches!(
            &shell.menu,
            Some(ShellMenu::Tab { tab_id, .. }) if *tab_id == web
        )));

        choose(&window, &web, TabMenuAction::SetPinned(true), cx);
        let (menu_open, pinned, front) = read(&window, cx, |shell| {
            (
                shell.menu.is_some(),
                shell.tabs.tab(&web).is_some_and(|tab| tab.pinned),
                shell.tabs.active_id.clone(),
            )
        });
        assert!(!menu_open, "choosing a row closes the menu");
        assert!(pinned);
        assert_eq!(front.as_deref(), Some(db.as_str()), "the focus stays");

        // A flag is set, and the one that is set is taken off again.
        let blue = muxus_ui::theme::TAB_FLAG_COLORS[5];
        choose(
            &window,
            &web,
            TabMenuAction::SetColor(Some(blue.to_owned())),
            cx,
        );
        let color = |cx: &mut TestAppContext| {
            read(&window, cx, |shell| {
                shell.tabs.tab(&web).and_then(|tab| tab.color.clone())
            })
        };
        assert_eq!(color(cx).as_deref(), Some(blue));
        choose(&window, &web, TabMenuAction::SetColor(None), cx);
        assert_eq!(color(cx), None);

        // "Add pane to the right": a pane beside the tab that asks what to show. The menu
        // with the rows of a tab in a split is drawn as well.
        choose(
            &window,
            &db,
            TabMenuAction::AddPane(PaneDirection::Right),
            cx,
        );
        let asking = read(&window, cx, |shell| {
            shell
                .tabs
                .tabs
                .iter()
                .find(|tab| tab.new_pane.is_some())
                .map(|tab| tab.id.clone())
        })
        .expect("a pane that asks what to show");
        assert!(read(&window, cx, |shell| {
            tab_layout(&shell.tabs.tab_views, &db).is_some()
                && is_on_screen(&shell.tabs.tab_views, &asking)
        }));
        window
            .update(cx, |shell, _, cx| {
                shell.menu = Some(ShellMenu::Tab {
                    tab_id: db.clone(),
                    position: point(px(500.), px(90.)),
                });
                cx.notify();
            })
            .unwrap();
        frames(&window, cx);

        // "Show alone": the split is left for the tab by itself.
        choose(&window, &db, TabMenuAction::ShowAlone, cx);
        assert!(read(&window, cx, |shell| {
            tab_layout(&shell.tabs.tab_views, &db).is_none()
                && is_on_screen(&shell.tabs.tab_views, &db)
        }));

        // "Close tab" of a tab that is not in focus closes that tab.
        choose(
            &window,
            &web,
            TabMenuAction::CloseTabs(vec![web.clone()]),
            cx,
        );
        let (gone, kept) = read(&window, cx, |shell| {
            (
                shell.tabs.tab(&web).is_none(),
                shell.tabs.tab(&db).is_some(),
            )
        });
        assert!(gone && kept);
        // A row of a menu whose tab is gone does nothing.
        choose(&window, &web, TabMenuAction::Duplicate, cx);
        assert!(read(&window, cx, |shell| shell.tabs.tab(&web).is_none()));
    }

    /// `saveSplit`: the split of a tab is saved as a workspace of its own under a name
    /// no workspace has, and the window keeps the workspace it shows.
    #[gpui::test]
    fn a_split_is_saved_as_a_workspace_under_a_name_that_is_free(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let (window, ids) = window_with(&fx, &["web-01"], cx);
        let web = ids[0].clone();
        wait_until(cx, Duration::from_secs(20), "the workspaces", |cx| {
            window
                .update(cx, |shell, _, cx| shell.can_save_split(cx))
                .unwrap()
        });
        // A tab that is in no split has none to save: nothing is asked.
        choose(&window, &web, TabMenuAction::SaveSplit, cx);
        assert!(question(&window, cx).is_none());

        let db = window
            .update(cx, |shell, _, cx| {
                let entry = SessionSetEntry {
                    profile: muxus_app::model::ssh_profile("db-01"),
                    title: "db-01".to_owned(),
                    color: None,
                };
                let beside = SplitRequest {
                    source: web.clone(),
                    direction: PaneDirection::Right,
                };
                let id = shell.tabs.open_pane(entry, None, Some(beside), None);
                for tab in &mut shell.tabs.tabs {
                    tab.connect_on_mount = false;
                }
                shell.tabs_changed(cx);
                id
            })
            .unwrap();
        frames(&window, cx);
        let before = workspace_names(&window, cx);

        // The question names a workspace nobody has yet; without a name there is nothing
        // to save, and nothing is said about it.
        choose(&window, &db, TabMenuAction::SaveSplit, cx);
        let dialog = question(&window, cx).expect("the question about the split");
        frames(&window, cx);
        assert_eq!(typed(&window, &dialog, "  ", cx), (false, None));
        assert_eq!(
            typed(&window, &dialog, &"n".repeat(201), cx),
            (false, Some("Use at most 200 characters."))
        );
        assert_eq!(typed(&window, &dialog, " Lab pair ", cx), (true, None));
        window
            .update(cx, |_, _, cx| {
                dialog.update(cx, |dialog, cx| dialog.submit(cx))
            })
            .unwrap();
        wait_until(cx, Duration::from_secs(20), "the saved split", |cx| {
            workspace_names(&window, cx)
                .iter()
                .any(|name| name == "Lab pair")
        });
        assert!(question(&window, cx).is_none(), "the question is gone");
        assert_eq!(workspace_names(&window, cx).len(), before.len() + 1);
        wait_until(
            cx,
            Duration::from_secs(20),
            "the word that it is saved",
            |cx| {
                read(&window, cx, |shell| {
                    shell.toast.as_ref().is_some_and(|toast| {
                        toast.message.as_ref() == "Saved workspace “Lab pair”."
                    })
                })
            },
        );
        // The window still shows both panes: a split saved is a copy.
        assert!(read(&window, cx, |shell| {
            tab_layout(&shell.tabs.tab_views, &web).is_some()
        }));

        // The same name again, in any case, is taken; the question stays until it is left.
        choose(&window, &web, TabMenuAction::SaveSplit, cx);
        let dialog = question(&window, cx).expect("the question again");
        assert_eq!(
            typed(&window, &dialog, "lab PAIR", cx),
            (false, Some("A workspace with this name already exists."))
        );
        window
            .update(cx, |_, _, cx| {
                dialog.update(cx, |dialog, cx| dialog.submit(cx))
            })
            .unwrap();
        assert!(question(&window, cx).is_some());
        window
            .update(cx, |_, _, cx| {
                dialog.update(cx, |_, cx| {
                    cx.emit(crate::ui::tab_placement::SaveSplitAnswer::Cancelled)
                })
            })
            .unwrap();
        assert!(question(&window, cx).is_none());
        assert_eq!(workspace_names(&window, cx).len(), before.len() + 1);
    }
}

mod new_tab_page {
    use gpui::{Modifiers, MouseButton, VisualTestContext};
    use muxus_app::model::demo::demo_catalog;
    use muxus_app::state::new_pane::ADD_HOST_KEY;
    use muxus_app::state::pane_actions;
    use muxus_app::state::workspace_layout::{PaneDirection, PaneTool};
    use muxus_ui::gpui_kit::{px, size};

    use super::*;
    use crate::ui::new_tab::NewPaneShown;

    /// A few frames: the page is laid out by the width its pane had in the frame before.
    fn frames(window: &WindowHandle<AppShell>, cx: &mut TestAppContext) {
        for _ in 0..4 {
            window.update(cx, |_, window, _| window.refresh()).unwrap();
            cx.run_until_parked();
        }
    }

    /// A window of 1200 by 800 over the demo's hosts, with nothing open. This computer keeps
    /// nothing for as long as the test holds what comes with the window: a server found on
    /// the machine the tests run on would put a card of its own on the page some time after
    /// it opened, and the entries a test counts would move.
    fn page_window(
        fx: &Fixture,
        cx: &mut TestAppContext,
    ) -> (WindowHandle<AppShell>, crate::ui::rex::stand_in::StoodIn) {
        let kept = crate::ui::rex::stand_in::start();
        crate::ui::rex::stand_in::with(|servers| servers.keeps = Some(Default::default()));
        let window = main_window(fx, cx);
        cx.simulate_window_resize(window.into(), size(px(1200.), px(800.)));
        // The hosts the backend lists arrive first; the demo's take their place.
        wait_until(cx, Duration::from_secs(20), "the hosts", |cx| {
            window
                .update(cx, |shell, _, _| !shell.catalog.ssh.path.is_empty())
                .unwrap()
        });
        window
            .update(cx, |shell, _, cx| shell.set_catalog(demo_catalog(), cx))
            .unwrap();
        frames(&window, cx);
        (window, kept)
    }

    /// A tab of the host "box" that does not connect.
    fn idle_tab(window: &WindowHandle<AppShell>, cx: &mut TestAppContext) -> String {
        let id = window
            .update(cx, |shell, _, cx| {
                let id = shell.tabs.open(muxus_app::model::ssh_profile("box"), "box");
                if let Some(tab) = shell.tabs.tabs.iter_mut().find(|tab| tab.id == id) {
                    tab.connect_on_mount = false;
                }
                shell.tabs_changed(cx);
                id
            })
            .unwrap();
        frames(window, cx);
        id
    }

    /// "New tab" (`source` none) or "Add pane to the right" of a tab: the tab that asks.
    fn ask(
        window: &WindowHandle<AppShell>,
        source: Option<&str>,
        cx: &mut TestAppContext,
    ) -> String {
        let id = window
            .update(cx, |shell, _, cx| {
                pane_actions::choose_pane(&mut shell.tabs, source, PaneDirection::Right);
                shell.tabs_changed(cx);
                shell.tabs.active_id.clone().expect("the tab that asks")
            })
            .unwrap();
        frames(window, cx);
        id
    }

    fn shown(window: &WindowHandle<AppShell>, key: &str, cx: &mut TestAppContext) -> NewPaneShown {
        window
            .update(cx, |shell, window, cx| {
                shell.new_pane_shown(key, window, cx)
            })
            .unwrap()
            .expect("the page")
    }

    fn cards(shown: &NewPaneShown) -> Vec<&str> {
        let sections = shown.page.sections.iter();
        sections
            .flat_map(|section| section.cards.iter().map(|card| card.label.as_str()))
            .collect()
    }

    fn hosts(shown: &NewPaneShown) -> Vec<&str> {
        let rows = shown.page.hosts.iter();
        rows.map(|row| row.label.as_str()).collect()
    }

    fn press(window: &WindowHandle<AppShell>, keys: &str, cx: &mut TestAppContext) {
        cx.simulate_keystrokes((*window).into(), keys);
        frames(window, cx);
    }

    fn painted(
        window: &WindowHandle<AppShell>,
        selector: impl Into<String>,
        cx: &mut TestAppContext,
    ) -> Option<PxBounds> {
        let selector: &'static str = Box::leak(selector.into().into_boxed_str());
        VisualTestContext::from_window((*window).into(), cx).debug_bounds(selector)
    }

    fn tabs_of(window: &WindowHandle<AppShell>, cx: &mut TestAppContext) -> Vec<String> {
        window
            .update(cx, |shell, _, _| {
                let tabs = shell.tabs.tabs.iter();
                tabs.map(|tab| tab.id.clone()).collect()
            })
            .unwrap()
    }

    fn tools_of(window: &WindowHandle<AppShell>, cx: &mut TestAppContext) -> Vec<Option<PaneTool>> {
        window
            .update(cx, |shell, _, _| {
                let tabs = shell.tabs.tabs.iter();
                tabs.map(|tab| tab.tool).collect()
            })
            .unwrap()
    }

    /// `NewPane` of `EmptyPane.tsx`: the search field has the keyboard as soon as the page
    /// shows, what is typed narrows the page to what matches, the first Escape clears it and
    /// the next gives the tab back.
    #[gpui::test]
    fn typing_filters_the_page_and_escape_gives_the_tab_back(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let (window, _kept) = page_window(&fx, cx);
        let kept = idle_tab(&window, cx);
        let tab = ask(&window, None, cx);
        let page = shown(&window, &tab, cx);
        assert!(page.focused);
        assert_eq!(page.page.sections[0].title, "On this computer");
        assert_eq!(
            cards(&page),
            [
                "Terminal",
                "File browser",
                "Source control",
                "Workloads",
                "Host monitor"
            ]
        );
        let all = hosts(&page).len();
        assert!(all >= 11, "{:?}", hosts(&page));
        assert!(painted(&window, "new-pane-entry-session", cx).is_some());
        assert!(painted(&window, "new-pane-entry-ssh:bastion", cx).is_some());

        cx.simulate_input(window.into(), "web-0");
        frames(&window, cx);
        let page = shown(&window, &tab, cx);
        assert_eq!(page.typed, "web-0");
        assert!(cards(&page).is_empty());
        assert_eq!(hosts(&page)[..2], ["web-01", "web-02"]);
        assert!(painted(&window, "new-pane-entry-session", cx).is_none());
        assert!(painted(&window, "new-pane-entry-ssh:bastion", cx).is_none());
        assert!(painted(&window, "new-pane-entry-ssh:web-02", cx).is_some());

        press(&window, "escape", cx);
        let page = shown(&window, &tab, cx);
        assert_eq!(page.typed, "");
        assert_eq!(hosts(&page).len(), all);
        assert_eq!(tabs_of(&window, cx), [kept.clone(), tab.clone()]);

        press(&window, "escape", cx);
        assert_eq!(tabs_of(&window, cx), [kept]);
    }

    /// The arrow keys walk the cards and then the rows, around the ends, and Enter opens
    /// what is chosen in the tab's place.
    #[gpui::test]
    fn the_arrows_choose_and_enter_opens_in_the_tabs_place(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let (window, _kept) = page_window(&fx, cx);
        let tab = ask(&window, None, cx);
        let chosen = |cx: &mut TestAppContext| shown(&window, &tab, cx).chosen;
        assert_eq!(chosen(cx), "session");
        press(&window, "down", cx);
        assert_eq!(chosen(cx), "tool:files");
        press(&window, "up up", cx);
        assert_eq!(chosen(cx), ADD_HOST_KEY);
        press(&window, "down", cx);
        assert_eq!(chosen(cx), "session");
        // Typing starts over at the first entry.
        press(&window, "down down", cx);
        cx.simulate_input(window.into(), "o");
        frames(&window, cx);
        assert_eq!(shown(&window, &tab, cx).typed, "o");
        let first = shown(&window, &tab, cx);
        assert_eq!(first.chosen, first.page.key_at(0));
        press(&window, "backspace", cx);
        press(&window, "down down down down", cx);
        assert_eq!(chosen(cx), "tool:stats");

        press(&window, "enter", cx);
        assert_eq!(tools_of(&window, cx), [Some(PaneTool::Stats)]);
        // The page went with the tab it stood in.
        let left = window
            .update(cx, |shell, window, cx| {
                shell.new_pane_shown(&tab, window, cx).is_some()
            })
            .unwrap();
        assert!(!left);
    }

    /// Enter on "Add host…" opens the host editor on a new host and leaves the page.
    #[gpui::test]
    fn add_host_opens_the_host_editor(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let (window, _kept) = page_window(&fx, cx);
        let tab = ask(&window, None, cx);
        press(&window, "up", cx);
        assert_eq!(shown(&window, &tab, cx).chosen, ADD_HOST_KEY);
        press(&window, "enter", cx);
        let (editor, tabs) = window
            .update(cx, |shell, _, _| {
                let editor = shell.overlays.iter().any(|open| open.key == "host-editor");
                (editor, shell.tabs.tabs.len())
            })
            .unwrap();
        assert!(editor);
        assert_eq!(tabs, 1);
    }

    /// A pane added beside a session offers that session's host first (`EmptyPane` with
    /// `pending`), lists this computer among the hosts, and Escape takes the pane away.
    #[gpui::test]
    fn a_pane_beside_a_session_offers_its_host_first(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let (window, _kept) = page_window(&fx, cx);
        let session = idle_tab(&window, cx);
        let pending = ask(&window, Some(&session), cx);
        assert_ne!(pending, session);
        let page = shown(&window, &pending, cx);
        assert!(page.focused);
        assert_eq!(page.place.pending.as_deref(), Some(pending.as_str()));
        assert_eq!(page.page.sections[0].title, "On box");
        assert_eq!(
            cards(&page),
            [
                "Terminal",
                "File browser",
                "Port forwarding",
                "Source control",
                "Workloads",
                "Host monitor"
            ]
        );
        assert_eq!(hosts(&page)[0], "Local terminal");
        assert!(painted(&window, "new-pane-entry-tool:ports", cx).is_some());
        // The page is as wide as its pane, which is half the canvas here: 20px on each side
        // of the field.
        let field = painted(&window, "new-pane-search", cx).expect("the field");
        let root = painted(&window, format!("new-pane-{pending}"), cx).expect("the page");
        assert!(field.size.width < px(560.), "{field:?}");
        assert!((root.size.width - field.size.width - px(40.)).abs() <= px(1.));

        press(&window, "escape", cx);
        assert_eq!(tabs_of(&window, cx), [session]);
    }

    /// What else a host offers shows at the end of its row while the pointer is on it, or
    /// while it is the chosen one; a press on a card opens it.
    #[gpui::test]
    fn the_pointer_shows_what_else_a_host_offers_and_a_press_opens(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let (window, _kept) = page_window(&fx, cx);
        let tab = ask(&window, None, cx);
        let files = "File browser on build-01";
        assert!(painted(&window, files, cx).is_none());
        let row = painted(&window, "new-pane-entry-ssh:build-01", cx).expect("the row");
        VisualTestContext::from_window(window.into(), cx).simulate_mouse_move(
            row.center(),
            None,
            Modifiers::none(),
        );
        frames(&window, cx);
        assert!(painted(&window, files, cx).is_some());
        assert!(painted(&window, "Port forwarding on build-01", cx).is_some());
        let card = painted(&window, "new-pane-entry-tool:stats", cx).expect("the card");
        VisualTestContext::from_window(window.into(), cx).simulate_mouse_move(
            card.center(),
            None,
            Modifiers::none(),
        );
        frames(&window, cx);
        assert!(painted(&window, files, cx).is_none());
        // The chosen row shows them without the pointer.
        let page = shown(&window, &tab, cx);
        let at = 5 + hosts(&page)
            .iter()
            .position(|host| *host == "build-01")
            .expect("build-01");
        press(&window, &vec!["down"; at].join(" "), cx);
        assert_eq!(shown(&window, &tab, cx).chosen, "ssh:build-01");
        assert!(painted(&window, files, cx).is_some());

        let mut visual = VisualTestContext::from_window(window.into(), cx);
        visual.simulate_mouse_down(card.center(), MouseButton::Left, Modifiers::none());
        visual.simulate_mouse_up(card.center(), MouseButton::Left, Modifiers::none());
        frames(&window, cx);
        assert_eq!(tools_of(&window, cx), [Some(PaneTool::Stats)]);
    }

    /// The sessions a host keeps are listed from the store the Hosts panel lists from
    /// (`useRexHostsStore`), and one of them comes back in the tab's place.
    #[gpui::test]
    fn the_sessions_a_host_keeps_are_listed_and_come_back(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let (window, _kept) = page_window(&fx, cx);
        let tab = ask(&window, None, cx);
        assert!(shown(&window, &tab, cx).page.sessions.is_empty());
        window
            .update(cx, |_, _, cx| {
                let record = crate::ui::scenes::demo_kept_host().expect("the record");
                let window = cx.entity_id();
                crate::ui::sidebar_feed::kept_hosts(cx, window).keep(record);
                cx.notify();
            })
            .unwrap();
        frames(&window, cx);
        let page = shown(&window, &tab, cx);
        let sessions = page.page.sessions.iter();
        let labels: Vec<&str> = sessions.map(|row| row.label.as_str()).collect();
        assert_eq!(labels, ["deploy", "logs"]);
        let logs = &page.page.sessions[1];
        assert!(painted(&window, format!("new-pane-entry-{}", logs.key), cx).is_some());
        // The host's row says what was found on it.
        assert!(painted(&window, "New tmux session on build-01", cx).is_some());

        let pick = logs.pick.clone();
        let kept = window
            .update(cx, |shell, window, cx| {
                shell.run_new_pane_pick(&page.place, pick, window, cx);
                // Nothing dials in a test.
                for tab in &mut shell.tabs.tabs {
                    tab.connect_on_mount = false;
                }
                let tabs = shell.tabs.tabs.iter();
                tabs.filter_map(|tab| {
                    muxus_app::state::tab_groups::kept_session(tab.profile.as_ref())
                        .and_then(|kept| kept.session.clone())
                })
                .collect::<Vec<_>>()
            })
            .unwrap();
        assert_eq!(kept, ["$1"]);
        assert_eq!(tabs_of(&window, cx).len(), 1);
    }

    /// `open` of `NewPane`: the page lists what the window's Rex hub holds, of Rex as of
    /// tmux. The row of a host starts a session of the server new terminals are set to be
    /// where that server was found on the host, "New terminal" beside it opens an ordinary
    /// session whatever the setting, and a session that is still running comes back.
    #[gpui::test]
    fn a_host_opens_what_its_row_chose_and_an_ordinary_session_otherwise(cx: &mut TestAppContext) {
        use muxus_app::features::rex::hosts::{Found, KeptFound, RexHosts};
        use muxus_app::state::tab_groups::kept_session;
        use muxus_core::rex::SessionServer;
        use muxus_store::prefs::state::NewTerminalKind;
        let fx = Fixture::start(|_| {});
        let (window, _kept) = page_window(&fx, cx);
        let hub = window
            .update(cx, |shell, _, cx| shell.rex_hub(cx))
            .unwrap()
            .expect("a window on a backend has a hub");
        wait_until(cx, Duration::from_secs(10), "the stored hosts", |cx| {
            cx.run_until_parked();
            hub.read_with(cx, |hub, _| hub.loaded())
        });
        // build-01 was read, and its Rex server keeps the session "work".
        let stored = window
            .update(cx, |shell, _, cx| {
                let host = shell.rex_host("ssh:build-01", cx).expect("the host");
                let mut hosts = RexHosts::default();
                let found = KeptFound {
                    rex: Found::Read(super::rex::rex_with(&["work"])),
                    ..KeptFound::default()
                };
                hosts.remember(&host, &found, 1_796_724_000_000);
                shell.prefs.new_terminals = NewTerminalKind::Rex;
                hosts.stored()
            })
            .unwrap();
        hub.update(cx, |hub, cx| hub.stored_changed(Some(&stored), cx));
        let tab = ask(&window, None, cx);
        let page = shown(&window, &tab, cx);
        let sessions = page.page.sessions.iter();
        let listed: Vec<(&str, Option<&str>)> = sessions
            .map(|row| (row.label.as_str(), row.detail.as_deref()))
            .collect();
        assert_eq!(listed, [("work", Some("Rex · build-01"))]);
        let row = page.page.hosts.iter().find(|row| row.label == "build-01");
        let row = row.expect("the host's row").clone();
        let offered: Vec<&str> = row
            .actions
            .iter()
            .map(|action| action.label.as_str())
            .collect();
        assert_eq!(
            offered,
            [
                "New terminal",
                "File browser",
                "Port forwarding",
                "New Rex session"
            ]
        );
        // What a pick opens in a new tab: the server that keeps its terminal, if one does.
        let opens = |pick: muxus_app::state::new_pane::Pick, cx: &mut TestAppContext| {
            let asking = ask(&window, None, cx);
            let place = shown(&window, &asking, cx).place;
            window
                .update(cx, |shell, window, cx| {
                    shell.run_new_pane_pick(&place, pick, window, cx);
                    // Nothing dials in a test.
                    for tab in &mut shell.tabs.tabs {
                        tab.connect_on_mount = false;
                    }
                    let opened = shell.tabs.active_id.clone().expect("a tab in front");
                    let profile = shell.tabs.tab(&opened).and_then(|tab| tab.profile.clone());
                    let kept = kept_session(profile.as_ref());
                    kept.map(|kept| (kept.kind, kept.start_new, kept.session))
                })
                .unwrap()
        };
        // The row itself: a session of the host's Rex, started for the tab.
        assert_eq!(
            opens(row.pick.clone(), cx),
            Some((SessionServer::Rex, true, None))
        );
        // "New terminal": an ordinary session, though new terminals are Rex sessions.
        assert_eq!(opens(row.actions[0].pick.clone(), cx), None);
        // The session that is still running: attached to as its server lists it.
        assert_eq!(
            opens(page.page.sessions[0].pick.clone(), cx),
            Some((SessionServer::Rex, false, Some("session:work".into())))
        );
    }

    /// The window's shortcuts go on working while the search field has the keyboard
    /// (`data-app-shortcuts`), and the keyboard stays in the field.
    #[gpui::test]
    fn the_windows_shortcuts_work_while_the_field_has_the_keyboard(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let (window, _kept) = page_window(&fx, cx);
        let tab = ask(&window, None, cx);
        assert!(shown(&window, &tab, cx).focused);
        let sidebar = |cx: &mut TestAppContext| {
            window
                .update(cx, |shell, _, _| shell.prefs.sidebar_collapsed)
                .unwrap()
        };
        let before = sidebar(cx);
        // "Toggle sidebar".
        let chord = if cfg!(target_os = "macos") {
            "cmd-b"
        } else {
            "ctrl-alt-b"
        };
        press(&window, chord, cx);
        assert_eq!(sidebar(cx), !before);
        let page = shown(&window, &tab, cx);
        assert!(page.focused);
        assert_eq!(page.typed, "");
    }

    /// A host of the list opens in the tab's place, and the keyboard goes back to the search
    /// field of a tab that still asks when that tab comes to the front again (`focusTab`).
    #[gpui::test]
    fn a_host_takes_the_tabs_place_and_the_field_gets_the_keyboard_back(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let (window, _kept) = page_window(&fx, cx);
        idle_tab(&window, cx);
        let first = ask(&window, None, cx);
        assert!(shown(&window, &first, cx).focused);
        window.update(cx, |_, window, cx| window.blur(cx)).unwrap();
        frames(&window, cx);
        assert!(!shown(&window, &first, cx).focused);
        window
            .update(cx, |shell, window, cx| {
                shell.focus_tab_content(&first, window, cx)
            })
            .unwrap();
        frames(&window, cx);
        assert!(shown(&window, &first, cx).focused);

        let page = shown(&window, &first, cx);
        let row = page.page.hosts.iter().find(|row| row.label == "web-02");
        let pick = row.expect("web-02").pick.clone();
        let titles = window
            .update(cx, |shell, window, cx| {
                shell.run_new_pane_pick(&page.place, pick, window, cx);
                // Nothing dials in a test.
                for tab in &mut shell.tabs.tabs {
                    tab.connect_on_mount = false;
                }
                let tabs = shell.tabs.tabs.iter();
                tabs.map(|tab| tab.title.clone()).collect::<Vec<_>>()
            })
            .unwrap();
        assert_eq!(titles, ["box", "web-02"]);
        let asks = window
            .update(cx, |shell, window, cx| {
                shell.focus_tab_content(&first, window, cx);
                shell.new_pane_shown(&first, window, cx).is_some()
            })
            .unwrap();
        assert!(!asks);
    }
}

/// What is dragged lands where the pointer lets it go (`useTabDrop.ts`, `PaneCanvas.tsx`,
/// `canvas-drop.ts`, `PaneExitDrop`): each test holds the button down on what is dragged,
/// carries it, looks at what the window shows of it and lets go.
mod drops {
    use gpui::{Modifiers, MouseButton, VisualTestContext};
    use muxus_app::features::tmux::records::ListedHost;
    use muxus_app::hosts::sidebar_sessions::{HostSessionRow, SessionNode};
    use muxus_app::hosts::{ManagedHost, RowNode};
    use muxus_app::model::{Catalog, ResolvedHostSettings, SshHostEntry};
    use muxus_app::sidebar::row_style::{TREE_ROW_HEIGHT, TREE_ROW_PITCH};
    use muxus_app::state::pane_canvas::plan_canvas;
    use muxus_app::state::sidebar_rail::{RailAction, RailItemId};
    use muxus_app::state::tab_views::view_labels;
    use muxus_app::state::tabs::Edge;
    use muxus_app::state::ui::SidebarView;
    use muxus_app::state::workspace_layout::{
        DropZone, PaneDirection, PaneTool, ViewKind, ViewSide,
    };
    use muxus_ui::gpui_kit::{Pixels, Point, point, px, size};

    use super::*;
    use crate::ui::canvas_drop::DraggedSession;
    use crate::ui::tab_drag::StripAction;

    /// Two frames: one lays the window out, the next is drawn with what the first measured.
    fn frames(window: &WindowHandle<AppShell>, cx: &mut TestAppContext) {
        for _ in 0..2 {
            window.update(cx, |_, window, _| window.refresh()).unwrap();
            cx.run_until_parked();
        }
    }

    /// A window of 1200 by 800 with nothing open.
    fn drop_window(fx: &Fixture, cx: &mut TestAppContext) -> WindowHandle<AppShell> {
        let window = main_window(fx, cx);
        // The window lists the backend's hosts once at its start, whenever the backend has
        // answered: the hosts a test lists after that are not replaced by it.
        wait_until(
            cx,
            Duration::from_secs(20),
            "the first list of hosts",
            |cx| {
                cx.run_until_parked();
                window
                    .update(cx, |shell, _, _| shell.panels.catalog_loaded)
                    .unwrap()
            },
        );
        cx.simulate_window_resize(window.into(), size(px(1200.), px(800.)));
        frames(&window, cx);
        window
    }

    /// Tabs "a", "b"... of the host "box" that do not connect, each alone on the canvas until
    /// it is shown beside another. The last one is in front.
    fn idle_tabs<const N: usize>(
        window: &WindowHandle<AppShell>,
        cx: &mut TestAppContext,
    ) -> [String; N] {
        let ids = window
            .update(cx, |shell, _, cx| {
                let ids = std::array::from_fn(|index| {
                    let title = char::from(b'a' + index as u8).to_string();
                    let id = shell.tabs.open(muxus_app::model::ssh_profile("box"), title);
                    if let Some(tab) = shell.tabs.tabs.iter_mut().find(|tab| tab.id == id) {
                        tab.connect_on_mount = false;
                    }
                    id
                });
                shell.tabs_changed(cx);
                ids
            })
            .unwrap();
        frames(window, cx);
        ids
    }

    /// Where the element named `selector` was painted in the last frame, if it was.
    fn painted(
        window: &WindowHandle<AppShell>,
        selector: impl Into<String>,
        cx: &mut TestAppContext,
    ) -> Option<PxBounds> {
        let selector: &'static str = Box::leak(selector.into().into_boxed_str());
        VisualTestContext::from_window((*window).into(), cx).debug_bounds(selector)
    }

    fn press(window: &WindowHandle<AppShell>, at: Point<Pixels>, cx: &mut TestAppContext) {
        VisualTestContext::from_window((*window).into(), cx).simulate_mouse_down(
            at,
            MouseButton::Left,
            Modifiers::none(),
        );
        frames(window, cx);
    }

    fn drag_to(window: &WindowHandle<AppShell>, at: Point<Pixels>, cx: &mut TestAppContext) {
        VisualTestContext::from_window((*window).into(), cx).simulate_mouse_move(
            at,
            MouseButton::Left,
            Modifiers::none(),
        );
        frames(window, cx);
    }

    fn release(window: &WindowHandle<AppShell>, at: Point<Pixels>, cx: &mut TestAppContext) {
        VisualTestContext::from_window((*window).into(), cx).simulate_mouse_up(
            at,
            MouseButton::Left,
            Modifiers::none(),
        );
        frames(window, cx);
    }

    /// Pick up what is at `from` and hold it over `to`: the press, the move that makes it a
    /// drag, and the moves that take it there. The last one is made twice, as a hand that
    /// rests does: what the first one changed on screen is what the second one is over.
    fn carry(
        window: &WindowHandle<AppShell>,
        from: Point<Pixels>,
        to: Point<Pixels>,
        cx: &mut TestAppContext,
    ) {
        press(window, from, cx);
        drag_to(window, from + point(px(6.), px(0.)), cx);
        drag_to(window, to, cx);
        drag_to(window, to, cx);
    }

    /// The canvas, and the point at the shares `x` and `y` of it.
    fn canvas_at(
        window: &WindowHandle<AppShell>,
        x: f32,
        y: f32,
        cx: &mut TestAppContext,
    ) -> Point<Pixels> {
        let canvas = window
            .update(cx, |shell, _, _| shell.geometry.canvas.get())
            .unwrap();
        point(
            canvas.origin.x + canvas.size.width * x,
            canvas.origin.y + canvas.size.height * y,
        )
    }

    /// The place the canvas aims at, and what it calls letting go there.
    fn aim(
        window: &WindowHandle<AppShell>,
        cx: &mut TestAppContext,
    ) -> Option<(DropZone, Option<String>)> {
        window
            .update(cx, |shell, _, _| {
                let (_, aim) = shell.tab_motion.canvas.aim.as_ref()?;
                Some((aim.zone.clone(), aim.label.clone()))
            })
            .unwrap()
    }

    /// What the row of tabs names over a tab: the tab and what letting go there does.
    fn hint(
        window: &WindowHandle<AppShell>,
        cx: &mut TestAppContext,
    ) -> Option<(Option<String>, StripAction)> {
        window
            .update(cx, |shell, _, _| {
                let hint = shell.tab_motion.hint.as_ref()?;
                Some((hint.target.clone(), hint.action))
            })
            .unwrap()
    }

    /// The panes in view, left to right and top to bottom, by the tab each shows.
    fn in_view(
        window: &WindowHandle<AppShell>,
        cx: &mut TestAppContext,
    ) -> Vec<(String, f64, f64)> {
        window
            .update(cx, |shell, _, _| {
                let mut panes: Vec<(String, f64, f64)> =
                    plan_canvas(&shell.tabs, None, shell.focus_mode)
                        .panes
                        .iter()
                        .filter(|pane| pane.in_view)
                        .filter_map(|pane| {
                            let tab = pane.pane.active_tab_id.clone()?;
                            Some((tab, pane.within.x, pane.within.y))
                        })
                        .collect();
                panes.sort_by(|a, b| (a.1, a.2).partial_cmp(&(b.1, b.2)).unwrap());
                panes
            })
            .unwrap()
    }

    /// Whether two tabs are in one split.
    fn tiled(window: &WindowHandle<AppShell>, a: &str, b: &str, cx: &mut TestAppContext) -> bool {
        window
            .update(cx, |shell, _, _| {
                let tabs = &shell.tabs;
                let labels = view_labels(&tabs.tab_views, &tabs.tabs, tabs.group_headers);
                let tile = |id: &str| labels.get(id).and_then(|label| label.tile.clone());
                tile(a).is_some() && tile(a) == tile(b)
            })
            .unwrap()
    }

    /// The insertion line of a row: the tab it stands beside, and on which side.
    fn line(
        window: &WindowHandle<AppShell>,
        cx: &mut TestAppContext,
    ) -> Option<(Option<String>, Edge)> {
        window
            .update(cx, |shell, _, _| {
                let line = shell.tab_motion.drop.as_ref()?;
                Some((line.target.clone(), line.edge))
            })
            .unwrap()
    }

    /// The tabs of a row as they stand in it, left to right.
    fn row_order(
        window: &WindowHandle<AppShell>,
        ids: &[&String],
        cx: &mut TestAppContext,
    ) -> Vec<String> {
        let mut placed: Vec<(f32, String)> = ids
            .iter()
            .map(|id| (f32::from(tab_bounds(window, id, cx).left()), (*id).clone()))
            .collect();
        placed.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
        placed.into_iter().map(|(_, id)| id).collect()
    }

    /// The middle of the row `key` of the tree of hosts in the sidebar.
    fn tree_row(
        window: &WindowHandle<AppShell>,
        key: &str,
        cx: &mut TestAppContext,
    ) -> Point<Pixels> {
        let tree = painted(window, "host-tree", cx).expect("the tree of hosts");
        let index = window
            .update(cx, |shell, _, cx| {
                let rows = &shell.sidebar.read(cx).rows;
                rows.iter().position(|row| row.key == key)
            })
            .unwrap()
            .unwrap_or_else(|| panic!("no row {key}"));
        let top = index as f32 * TREE_ROW_PITCH + TREE_ROW_HEIGHT / 2.;
        point(tree.left() + px(120.), tree.top() + px(top))
    }

    /// The middle of an item of the rail.
    fn rail_item(
        window: &WindowHandle<AppShell>,
        id: RailItemId,
        cx: &mut TestAppContext,
    ) -> Point<Pixels> {
        window
            .update(cx, |shell, _, _| shell.rail.item_bounds(id))
            .unwrap()
            .expect("the item is drawn")
            .center()
    }

    fn ssh_entry(alias: &str) -> SshHostEntry {
        SshHostEntry {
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
        }
    }

    /// The hosts "alpha" and "beta" in the Hosts panel; the keys of their rows.
    fn listed_hosts(window: &WindowHandle<AppShell>, cx: &mut TestAppContext) -> [String; 2] {
        window
            .update(cx, |shell, _, cx| {
                let mut catalog = Catalog::default();
                catalog.ssh.hosts = vec![ssh_entry("alpha"), ssh_entry("beta")];
                shell.set_catalog(catalog, cx);
            })
            .unwrap();
        frames(window, cx);
        ["alpha", "beta"].map(|alias| ManagedHost::ssh(ssh_entry(alias)).key())
    }

    fn tab_titled(
        window: &WindowHandle<AppShell>,
        title: &str,
        cx: &mut TestAppContext,
    ) -> Option<String> {
        window
            .update(cx, |shell, _, _| {
                let tab = shell.tabs.tabs.iter().find(|tab| tab.title == title)?;
                Some(tab.id.clone())
            })
            .unwrap()
    }

    /// `stripDrop` and `dropTab`: the middle third of a tab is that tab's split, where a tab
    /// stands at its right or trades places with it; the ends of a tab are places in the row.
    #[gpui::test]
    fn the_middle_of_a_tab_is_its_split_and_its_ends_are_places_in_the_row(
        cx: &mut TestAppContext,
    ) {
        let fx = Fixture::start(|_| {});
        let window = drop_window(&fx, cx);
        let [a, b, c] = idle_tabs(&window, cx);
        assert_eq!(
            in_view(&window, cx).len(),
            1,
            "each tab is alone on the canvas"
        );

        // On the middle of another tab: at its right, in one split.
        let onto = tab_bounds(&window, &b, cx).center();
        carry(&window, tab_bounds(&window, &a, cx).center(), onto, cx);
        assert_eq!(
            hint(&window, cx),
            Some((Some(b.clone()), StripAction::Join))
        );
        let named = painted(&window, "strip-hint-join", cx).expect("the hint over the tab");
        assert!(named.contains(&onto), "the hint lies over the tab it names");
        assert!(
            line(&window, cx).is_none(),
            "a hint and the line exclude each other"
        );
        release(&window, onto, cx);
        assert_eq!(hint(&window, cx), None);
        assert!(tiled(&window, &a, &b, cx));
        let shown = in_view(&window, cx);
        assert_eq!(shown, [(b.clone(), 0., 0.), (a.clone(), 0.5, 0.)]);

        // On the middle of a tab of its own split: the two trade places.
        let onto = tab_bounds(&window, &b, cx).center();
        carry(&window, tab_bounds(&window, &a, cx).center(), onto, cx);
        assert_eq!(
            hint(&window, cx),
            Some((Some(b.clone()), StripAction::Swap))
        );
        assert!(painted(&window, "strip-hint-swap", cx).is_some());
        release(&window, onto, cx);
        assert_eq!(
            in_view(&window, cx),
            [(a.clone(), 0., 0.), (b.clone(), 0.5, 0.)]
        );

        // On an end of a tab: a place in the row, shown by the line.
        let first = row_order(&window, &[&a, &b, &c], cx)[0].clone();
        let before = tab_bounds(&window, &first, cx);
        let onto = point(before.left() + px(4.), before.center().y);
        carry(&window, tab_bounds(&window, &c, cx).center(), onto, cx);
        assert_eq!(hint(&window, cx), None);
        assert_eq!(line(&window, cx), Some((Some(first.clone()), Edge::Before)));
        release(&window, onto, cx);
        assert_eq!(row_order(&window, &[&a, &b, &c], cx)[0], c);
        assert!(tiled(&window, &a, &b, cx), "the split is as it was");
    }

    /// `canSeparate` and the `separate` of `stripDrop`: a tab of a split is offered the way out
    /// of it over the buttons at the end of its row for as long as it is dragged, and takes it
    /// where the row is empty; a tab that is in no split goes last there.
    #[gpui::test]
    fn the_empty_end_of_the_row_takes_a_tab_out_of_its_split(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let window = drop_window(&fx, cx);
        let [a, b, c] = idle_tabs(&window, cx);
        window
            .update(cx, |shell, _, cx| {
                shell
                    .tabs
                    .show_beside(&a, PaneDirection::Right, Some(&b), None);
                shell.tabs_changed(cx);
            })
            .unwrap();
        frames(&window, cx);
        assert!(tiled(&window, &a, &b, cx));

        let last = row_order(&window, &[&a, &b, &c], cx)[2].clone();
        let end = tab_bounds(&window, &last, cx);
        let empty = point(end.right() + px(60.), end.center().y);
        let from = tab_bounds(&window, &a, cx).center();
        press(&window, from, cx);
        drag_to(&window, from + point(px(6.), px(0.)), cx);
        drag_to(&window, from + point(px(8.), px(0.)), cx);
        let offer = painted(&window, "strip-hint-separate", cx).expect("the offer");
        assert_ne!(
            hint(&window, cx).map(|(_, action)| action),
            Some(StripAction::Separate)
        );
        drag_to(&window, empty, cx);
        drag_to(&window, empty, cx);
        assert_eq!(hint(&window, cx), Some((None, StripAction::Separate)));
        release(&window, empty, cx);
        assert!(!tiled(&window, &a, &b, cx));
        assert!(painted(&window, "strip-hint-separate", cx).is_none());
        let kept = window
            .update(cx, |shell, _, _| shell.tabs.tab(&a).is_some())
            .unwrap();
        assert!(kept, "the tab is kept");

        // Over the buttons, where the offer stands, is the row's end as well.
        window
            .update(cx, |shell, _, cx| {
                shell
                    .tabs
                    .show_beside(&a, PaneDirection::Right, Some(&b), None);
                shell.tabs_changed(cx);
            })
            .unwrap();
        frames(&window, cx);
        carry(
            &window,
            tab_bounds(&window, &a, cx).center(),
            offer.center(),
            cx,
        );
        assert_eq!(hint(&window, cx), Some((None, StripAction::Separate)));
        release(&window, offer.center(), cx);
        assert!(!tiled(&window, &a, &b, cx));

        // A tab that is in no split has nothing to leave: it goes last.
        let order = row_order(&window, &[&a, &b, &c], cx);
        let (first, last) = (order[0].clone(), order[2].clone());
        let end = tab_bounds(&window, &last, cx);
        let empty = point(end.right() + px(60.), end.center().y);
        carry(&window, tab_bounds(&window, &first, cx).center(), empty, cx);
        assert_eq!(hint(&window, cx), None);
        assert_eq!(line(&window, cx), Some((None, Edge::After)));
        release(&window, empty, cx);
        assert_eq!(row_order(&window, &[&a, &b, &c], cx)[2], first);
    }

    /// `aimAt` and `dropOnCanvas` for a tab on a side of a pane: the two share the pane's room,
    /// and the box of the aim is the room the tab would take.
    #[gpui::test]
    fn a_tab_on_a_side_of_a_pane_shares_its_room(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let window = drop_window(&fx, cx);
        let [a, b] = idle_tabs(&window, cx);
        let pane = window
            .update(cx, |shell, _, _| {
                shell.tabs.tab(&b).unwrap().pane_id.clone()
            })
            .unwrap();

        let right = canvas_at(&window, 0.9, 0.5, cx);
        carry(&window, tab_bounds(&window, &a, cx).center(), right, cx);
        let (zone, label) = aim(&window, cx).expect("an aim");
        assert!(
            matches!(&zone, DropZone::Side { pane_id, direction: PaneDirection::Right, .. } if *pane_id == pane),
            "{zone:?}"
        );
        assert_eq!(label.as_deref(), Some("Place right"));
        let room = painted(&window, "drop-aim", cx).expect("the box of the aim");
        let middle = canvas_at(&window, 0.5, 0.5, cx);
        assert!(room.left() > middle.x && room.contains(&right), "{room:?}");
        assert!(painted(&window, "drop-aim-label", cx).is_some());
        release(&window, right, cx);
        assert_eq!(aim(&window, cx), None);
        assert!(painted(&window, "drop-aim", cx).is_none());
        assert_eq!(
            in_view(&window, cx),
            [(b.clone(), 0., 0.), (a.clone(), 0.5, 0.)]
        );

        // Under it, above it and at its left.
        let below = canvas_at(&window, 0.25, 0.9, cx);
        carry(&window, tab_bounds(&window, &a, cx).center(), below, cx);
        let (zone, label) = aim(&window, cx).expect("an aim");
        assert!(
            matches!(
                zone,
                DropZone::Side {
                    direction: PaneDirection::Down,
                    ..
                }
            ),
            "{zone:?}"
        );
        assert_eq!(label.as_deref(), Some("Place below"));
        release(&window, below, cx);
        assert_eq!(
            in_view(&window, cx),
            [(b.clone(), 0., 0.), (a.clone(), 0., 0.5)]
        );

        let above = canvas_at(&window, 0.5, 0.1, cx);
        carry(&window, tab_bounds(&window, &a, cx).center(), above, cx);
        let (zone, label) = aim(&window, cx).expect("an aim");
        assert!(
            matches!(
                zone,
                DropZone::Side {
                    direction: PaneDirection::Up,
                    ..
                }
            ),
            "{zone:?}"
        );
        assert_eq!(label.as_deref(), Some("Place above"));
        release(&window, above, cx);
        assert_eq!(
            in_view(&window, cx),
            [(a.clone(), 0., 0.), (b.clone(), 0., 0.5)]
        );

        let left = canvas_at(&window, 0.1, 0.75, cx);
        carry(&window, tab_bounds(&window, &a, cx).center(), left, cx);
        let (zone, label) = aim(&window, cx).expect("an aim");
        assert!(
            matches!(
                zone,
                DropZone::Side {
                    direction: PaneDirection::Left,
                    ..
                }
            ),
            "{zone:?}"
        );
        assert_eq!(label.as_deref(), Some("Place left"));
        release(&window, left, cx);
        assert_eq!(
            in_view(&window, cx),
            [(a.clone(), 0., 0.), (b.clone(), 0.5, 0.)]
        );

        // On its own pane a tab has nowhere to go.
        let own = canvas_at(&window, 0.25, 0.5, cx);
        carry(&window, tab_bounds(&window, &a, cx).center(), own, cx);
        assert_eq!(aim(&window, cx), None);
        release(&window, own, cx);
        assert_eq!(in_view(&window, cx), [(a, 0., 0.), (b, 0.5, 0.)]);
    }

    /// The middle of a pane and its heading: a tab shown beside it trades places with it, one
    /// from elsewhere takes its place; and the heading is that place even along the border of
    /// the canvas, but for the narrow band at its very top.
    #[gpui::test]
    fn the_middle_and_the_heading_of_a_pane_take_a_tab_in_its_place(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let window = drop_window(&fx, cx);
        let [a, b, c] = idle_tabs(&window, cx);
        window
            .update(cx, |shell, _, cx| {
                shell
                    .tabs
                    .show_beside(&a, PaneDirection::Right, Some(&b), None);
                shell.tabs_changed(cx);
            })
            .unwrap();
        frames(&window, cx);
        assert_eq!(
            in_view(&window, cx),
            [(b.clone(), 0., 0.), (a.clone(), 0.5, 0.)]
        );

        // From elsewhere: in its place.
        let middle = canvas_at(&window, 0.75, 0.5, cx);
        carry(&window, tab_bounds(&window, &c, cx).center(), middle, cx);
        let (zone, label) = aim(&window, cx).expect("an aim");
        assert!(matches!(zone, DropZone::Center { .. }), "{zone:?}");
        assert_eq!(label.as_deref(), Some("Replace pane"));
        release(&window, middle, cx);
        assert_eq!(
            in_view(&window, cx),
            [(b.clone(), 0., 0.), (c.clone(), 0.5, 0.)]
        );

        // Shown beside it: the two trade places, by the heading as well, which is that place
        // also inside the band along the top of the tab view.
        let heading = painted(&window, format!("pane-heading-{b}"), cx).expect("the heading");
        let border = point(heading.center().x, heading.top() + px(12.));
        carry(&window, tab_bounds(&window, &c, cx).center(), border, cx);
        let (zone, label) = aim(&window, cx).expect("an aim");
        assert!(matches!(zone, DropZone::Center { .. }), "{zone:?}");
        assert_eq!(label.as_deref(), Some("Swap panes"));
        release(&window, border, cx);
        assert_eq!(
            in_view(&window, cx),
            [(c.clone(), 0., 0.), (b.clone(), 0.5, 0.)]
        );

        // The band at the very top of the canvas is the top of the tab view, over a heading
        // too.
        let heading = painted(&window, format!("pane-heading-{c}"), cx).expect("the heading");
        let band = point(heading.center().x, heading.top() + px(2.));
        carry(&window, tab_bounds(&window, &a, cx).center(), band, cx);
        let (zone, _) = aim(&window, cx).expect("an aim");
        assert!(
            matches!(
                zone,
                DropZone::Edge {
                    direction: PaneDirection::Up,
                    ..
                }
            ),
            "{zone:?}"
        );
        release(&window, band, cx);
        let shown = in_view(&window, cx);
        assert_eq!(shown.len(), 3);
        assert!(shown.contains(&(a, 0., 0.)), "{shown:?}");
    }

    /// The top and the bottom of a tab view take a tab along the whole of it, and the left
    /// and the right side of the window open one more tab view.
    #[gpui::test]
    fn the_edges_of_a_tab_view_and_the_sides_of_the_window_take_a_tab(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let window = drop_window(&fx, cx);
        let [a, b, c] = idle_tabs(&window, cx);
        window
            .update(cx, |shell, _, cx| {
                shell
                    .tabs
                    .show_beside(&a, PaneDirection::Right, Some(&b), None);
                shell.tabs_changed(cx);
            })
            .unwrap();
        frames(&window, cx);

        let bottom = canvas_at(&window, 0.5, 0.995, cx);
        carry(&window, tab_bounds(&window, &c, cx).center(), bottom, cx);
        let (zone, label) = aim(&window, cx).expect("an aim");
        assert!(
            matches!(
                zone,
                DropZone::Edge {
                    direction: PaneDirection::Down,
                    ..
                }
            ),
            "{zone:?}"
        );
        assert_eq!(label.as_deref(), Some("Move to bottom edge"));
        let room = painted(&window, "drop-aim", cx).expect("the box of the aim");
        let (left, right) = (
            canvas_at(&window, 0.02, 0.9, cx),
            canvas_at(&window, 0.98, 0.9, cx),
        );
        assert!(
            room.contains(&left) && room.contains(&right),
            "the whole width: {room:?}"
        );
        release(&window, bottom, cx);
        assert_eq!(
            in_view(&window, cx),
            [
                (b.clone(), 0., 0.),
                (c.clone(), 0., 0.5),
                (a.clone(), 0.5, 0.)
            ]
        );

        // The left side of the window: a tab view of its own.
        let views = |cx: &mut TestAppContext| {
            window
                .update(cx, |shell, _, _| {
                    let views = &shell.tabs.tab_views;
                    views
                        .iter()
                        .map(|view| view.front.clone())
                        .collect::<Vec<_>>()
                })
                .unwrap()
        };
        assert_eq!(views(cx).len(), 1);
        let side = canvas_at(&window, 0.004, 0.5, cx);
        carry(&window, tab_bounds(&window, &c, cx).center(), side, cx);
        let (zone, label) = aim(&window, cx).expect("an aim");
        assert!(
            matches!(
                zone,
                DropZone::View {
                    side: ViewSide::Left,
                    ..
                }
            ),
            "{zone:?}"
        );
        assert_eq!(label.as_deref(), Some("New tab view on the left"));
        let room = painted(&window, "drop-aim", cx).expect("the box of the aim");
        assert!(
            room.right() < canvas_at(&window, 0.51, 0.5, cx).x,
            "{room:?}"
        );
        release(&window, side, cx);
        assert_eq!(
            views(cx)[0],
            c,
            "the new tab view is the first, with the tab in it"
        );
        assert_eq!(views(cx).len(), 2);

        // And the right side: the tab view of a tab that is alone in it moves there.
        let side = canvas_at(&window, 0.996, 0.5, cx);
        carry(&window, tab_bounds(&window, &c, cx).center(), side, cx);
        let (zone, label) = aim(&window, cx).expect("an aim");
        assert!(
            matches!(
                zone,
                DropZone::View {
                    side: ViewSide::Right,
                    ..
                }
            ),
            "{zone:?}"
        );
        assert_eq!(label.as_deref(), Some("Move tab view to the right"));
        release(&window, side, cx);
        assert_eq!(views(cx).len(), 2);
        assert_eq!(views(cx)[1], c);
    }

    /// `PaneExitDrop`: the heading of a pane dragged outside the layout says what letting go
    /// does there, and does it: the pane leaves its split and its tab is kept.
    #[gpui::test]
    fn the_heading_of_a_pane_let_go_outside_the_layout_leaves_its_split(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let window = drop_window(&fx, cx);
        let [a, b] = idle_tabs(&window, cx);
        window
            .update(cx, |shell, _, cx| {
                shell
                    .tabs
                    .show_beside(&a, PaneDirection::Right, Some(&b), None);
                shell.tabs_changed(cx);
            })
            .unwrap();
        frames(&window, cx);
        let exit = |cx: &mut TestAppContext| {
            window
                .update(cx, |shell, _, _| shell.tab_motion.canvas.exit)
                .unwrap()
        };

        // A tab dragged by its tab is no pane leaving: no badge, and nothing happens.
        let outside = point(px(20.), px(400.));
        carry(&window, tab_bounds(&window, &a, cx).center(), outside, cx);
        assert_eq!(exit(cx), None);
        release(&window, outside, cx);
        assert!(tiled(&window, &a, &b, cx));

        let heading = painted(&window, format!("pane-heading-{a}"), cx).expect("the heading");
        // Over the layout the heading is a tab like any other.
        let other = canvas_at(&window, 0.25, 0.5, cx);
        carry(&window, heading.center(), other, cx);
        assert_eq!(
            aim(&window, cx).and_then(|(_, label)| label).as_deref(),
            Some("Swap panes")
        );
        assert_eq!(exit(cx), None);
        assert!(painted(&window, "pane-exit-badge", cx).is_none());
        // Outside of it, the badge stands beside the pointer.
        drag_to(&window, outside, cx);
        drag_to(&window, outside, cx);
        assert_eq!(aim(&window, cx), None);
        assert_eq!(exit(cx), Some(outside));
        let badge = painted(&window, "pane-exit-badge", cx).expect("the badge");
        assert!(
            badge.left() >= outside.x && badge.bottom() <= outside.y,
            "{badge:?}"
        );
        // A row of tabs is part of the layout.
        let row = tab_bounds(&window, &b, cx);
        let over_row = point(row.right() + px(300.), row.center().y);
        drag_to(&window, over_row, cx);
        drag_to(&window, over_row, cx);
        assert_eq!(exit(cx), None);
        drag_to(&window, outside, cx);
        drag_to(&window, outside, cx);
        release(&window, outside, cx);
        assert_eq!(exit(cx), None);
        assert!(painted(&window, "pane-exit-badge", cx).is_none());
        assert!(!tiled(&window, &a, &b, cx));
        assert_eq!(in_view(&window, cx).len(), 1);
        let kept = window
            .update(cx, |shell, _, _| {
                shell.tabs.tab(&a).is_some() && shell.tabs.tab(&b).is_some()
            })
            .unwrap();
        assert!(kept, "both tabs are kept");
    }

    /// `handleRailDrag` and the rail's part of `aimCanvasDrop`: a tool of the rail opens in a
    /// tab for the host of the tab it is let go on, or in a pane where the canvas aims.
    #[gpui::test]
    fn a_tool_of_the_rail_opens_in_the_row_or_the_pane_it_is_let_go_on(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let window = drop_window(&fx, cx);
        let [a, b] = idle_tabs(&window, cx);
        let files = RailItemId::View(SidebarView::Files);
        let tools = |cx: &mut TestAppContext| {
            window
                .update(cx, |shell, _, _| {
                    let tabs = &shell.tabs.tabs;
                    tabs.iter()
                        .filter(|tab| tab.tool == Some(PaneTool::Files))
                        .count()
                })
                .unwrap()
        };
        let lit = |cx: &mut TestAppContext| {
            window
                .update(cx, |shell, _, _| shell.tab_motion.open_in.is_some())
                .unwrap()
        };

        // The whole of a tab picks its host, also one in the background.
        let tab = tab_bounds(&window, &a, cx);
        let onto = point(tab.left() + px(6.), tab.center().y);
        carry(&window, rail_item(&window, files, cx), onto, cx);
        assert_eq!(
            hint(&window, cx),
            Some((Some(a.clone()), StripAction::Open))
        );
        assert!(painted(&window, "strip-hint-open", cx).is_some());
        assert!(!lit(cx));
        release(&window, onto, cx);
        assert_eq!(hint(&window, cx), None);
        assert_eq!(tools(cx), 1);

        // The empty row stands for the tab its pane shows, and lights up.
        let last = tab_bounds(&window, &b, cx);
        let empty = point(last.right() + px(400.), last.center().y);
        carry(
            &window,
            rail_item(&window, RailItemId::Button(RailAction::Monitor), cx),
            empty,
            cx,
        );
        assert_eq!(hint(&window, cx), None);
        assert!(lit(cx));
        assert!(painted(&window, "strip-open-in", cx).is_some());
        release(&window, empty, cx);
        assert!(!lit(cx));
        let monitor = window
            .update(cx, |shell, _, _| {
                shell.tabs.active_tab().map(|tab| tab.view)
            })
            .unwrap();
        assert_eq!(monitor, Some(Some(ViewKind::Monitor)));

        // On the canvas: a pane beside the one of a session.
        window
            .update(cx, |shell, _, cx| {
                shell.tabs.activate(&b);
                shell.tabs_changed(cx);
            })
            .unwrap();
        frames(&window, cx);
        let right = canvas_at(&window, 0.9, 0.5, cx);
        carry(&window, rail_item(&window, files, cx), right, cx);
        let (zone, _) = aim(&window, cx).expect("an aim");
        assert!(
            matches!(
                zone,
                DropZone::Side {
                    direction: PaneDirection::Right,
                    ..
                }
            ),
            "{zone:?}"
        );
        assert!(painted(&window, "drop-aim", cx).is_some());
        release(&window, right, cx);
        assert_eq!(tools(cx), 2);
        assert_eq!(in_view(&window, cx).len(), 2);
    }

    /// `host-drop.ts` and the hosts of `useTabDrop.ts` and `PaneCanvas.tsx`: hosts dragged out
    /// of the Hosts panel open where they are let go, on the canvas with the aim and the box
    /// of a dragged tab, and in a row of tabs, which lights up.
    #[gpui::test]
    fn hosts_out_of_the_panel_open_where_they_are_let_go(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let window = drop_window(&fx, cx);
        let [a] = idle_tabs(&window, cx);
        let [alpha, beta] = listed_hosts(&window, cx);
        let in_the_air = |cx: &mut TestAppContext| {
            window
                .update(cx, |shell, _, cx| {
                    shell.sidebar.read(cx).drag.source.is_some()
                })
                .unwrap()
        };

        // On a side of a pane: beside it.
        let right = canvas_at(&window, 0.9, 0.5, cx);
        carry(&window, tree_row(&window, &alpha, cx), right, cx);
        assert!(in_the_air(cx));
        let (zone, label) = aim(&window, cx).expect("an aim");
        assert!(
            matches!(
                zone,
                DropZone::Side {
                    direction: PaneDirection::Right,
                    ..
                }
            ),
            "{zone:?}"
        );
        assert_eq!(label, None);
        assert!(painted(&window, "drop-aim", cx).is_some());
        release(&window, right, cx);
        assert!(!in_the_air(cx), "the drag is over");
        assert_eq!(aim(&window, cx), None);
        let opened = tab_titled(&window, "alpha", cx).expect("a tab of the host");
        assert_eq!(
            in_view(&window, cx),
            [(a.clone(), 0., 0.), (opened.clone(), 0.5, 0.)]
        );

        // In a row of tabs, off the middle of a tab: in the row's pane, and the row lights up.
        let tab = tab_bounds(&window, &a, cx);
        let end = point(tab.left() + px(6.), tab.center().y);
        carry(&window, tree_row(&window, &beta, cx), end, cx);
        assert_eq!(hint(&window, cx), None);
        assert!(painted(&window, "strip-open-in", cx).is_some());
        assert_eq!(aim(&window, cx), None, "a row of tabs is not the canvas");
        // On the middle of a tab: at that tab's right.
        let onto = tab_bounds(&window, &a, cx).center();
        drag_to(&window, onto, cx);
        drag_to(&window, onto, cx);
        assert_eq!(
            hint(&window, cx),
            Some((Some(a.clone()), StripAction::Join))
        );
        assert!(painted(&window, "strip-open-in", cx).is_none());
        release(&window, onto, cx);
        assert!(!in_the_air(cx));
        let second = tab_titled(&window, "beta", cx).expect("a tab of the host");
        assert!(tiled(&window, &a, &second, cx));
    }

    /// `leftToHostsTab`: over a hosts tab the hosts in the air are that tab's, which files
    /// them in its folders, but at the sides of the window, where one more tab view opens.
    #[gpui::test]
    fn hosts_over_a_hosts_tab_are_left_to_it_but_at_the_sides_of_the_window(
        cx: &mut TestAppContext,
    ) {
        let fx = Fixture::start(|_| {});
        let window = drop_window(&fx, cx);
        let [alpha, _] = listed_hosts(&window, cx);
        window
            .update(cx, |shell, _, cx| {
                shell.tabs.open_hosts();
                shell.tabs_changed(cx);
            })
            .unwrap();
        frames(&window, cx);

        let over = canvas_at(&window, 0.5, 0.5, cx);
        carry(&window, tree_row(&window, &alpha, cx), over, cx);
        assert_eq!(aim(&window, cx), None);
        let side = canvas_at(&window, 0.996, 0.5, cx);
        drag_to(&window, side, cx);
        drag_to(&window, side, cx);
        let (zone, label) = aim(&window, cx).expect("an aim");
        assert!(
            matches!(
                zone,
                DropZone::View {
                    side: ViewSide::Right,
                    ..
                }
            ),
            "{zone:?}"
        );
        assert_eq!(label.as_deref(), Some("New tab view on the right"));
        release(&window, side, cx);
        let views = window
            .update(cx, |shell, _, _| shell.tabs.tab_views.len())
            .unwrap();
        assert_eq!(views, 2);
        assert!(tab_titled(&window, "alpha", cx).is_some());
    }

    /// `sidebar/SessionRow.tsx`: the row of a session that has a tab here acts as that tab
    /// once it leaves the list, on the canvas and in a row of tabs.
    #[gpui::test]
    fn the_row_of_a_session_acts_as_its_tab(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let window = drop_window(&fx, cx);
        let [a, b] = idle_tabs(&window, cx);
        let row = format!("tab:{a}");

        let right = canvas_at(&window, 0.9, 0.5, cx);
        carry(&window, tree_row(&window, &row, cx), right, cx);
        let dragging = window
            .update(cx, |shell, _, _| shell.tab_motion.dragging.clone())
            .unwrap();
        assert_eq!(dragging, Some(a.clone()));
        let (zone, label) = aim(&window, cx).expect("an aim");
        assert!(
            matches!(
                zone,
                DropZone::Side {
                    direction: PaneDirection::Right,
                    ..
                }
            ),
            "{zone:?}"
        );
        assert_eq!(label.as_deref(), Some("Place right"));
        release(&window, right, cx);
        assert_eq!(
            in_view(&window, cx),
            [(b.clone(), 0., 0.), (a.clone(), 0.5, 0.)]
        );

        // In the row of tabs: on the middle of the other tab of its split, the two trade places.
        let onto = tab_bounds(&window, &b, cx).center();
        carry(&window, tree_row(&window, &row, cx), onto, cx);
        assert_eq!(
            hint(&window, cx),
            Some((Some(b.clone()), StripAction::Swap))
        );
        release(&window, onto, cx);
        assert_eq!(in_view(&window, cx), [(a, 0., 0.), (b, 0.5, 0.)]);
    }

    /// A window of 1200 by 800 whose servers are stood in, with the host "box" in its Hosts
    /// panel: two tabs of it that connect nowhere, the first of which counts as connected so
    /// that the host can be read over it, and the sessions "work" and "play" its Rex server
    /// keeps. The tabs, and the rows of the two sessions.
    fn kept_drop_window(
        fx: &Fixture,
        cx: &mut TestAppContext,
    ) -> (
        WindowHandle<AppShell>,
        crate::ui::rex::stand_in::StoodIn,
        [String; 2],
    ) {
        use muxus_app::features::rex::sessions::KeptReading;
        use muxus_app::state::tabs::{TabPatch, TabStatus};
        let (window, stood_in) = super::rex::kept_window(fx, cx);
        wait_until(
            cx,
            Duration::from_secs(20),
            "the first list of hosts",
            |cx| {
                cx.run_until_parked();
                window
                    .update(cx, |shell, _, _| shell.panels.catalog_loaded)
                    .unwrap()
            },
        );
        cx.simulate_window_resize(window.into(), size(px(1200.), px(800.)));
        window
            .update(cx, |shell, _, cx| {
                let mut catalog = Catalog::default();
                catalog.ssh.hosts = vec![ssh_entry("box")];
                shell.set_catalog(catalog, cx);
            })
            .unwrap();
        let tabs: [String; 2] = idle_tabs(&window, cx);
        // A terminal that mounts without a session marks its tab as closed, once: the first
        // tab is connected from here on.
        window
            .update(cx, |shell, _, cx| {
                let connected = TabPatch {
                    status: Some(TabStatus::Connected),
                    conn_id: Some(Some("connection-box".into())),
                    ..TabPatch::default()
                };
                shell.tabs.update(&tabs[0], connected);
                shell.tabs_changed(cx);
            })
            .unwrap();
        crate::ui::rex::stand_in::with(|servers| {
            servers.keeps = Some(KeptReading {
                rex: muxus_core::rex::RexReadingResponse {
                    environment: Some(super::rex::rex_with(&["work", "play"])),
                    problem: None,
                },
                ..KeptReading::default()
            });
        });
        (window, stood_in, tabs)
    }

    /// The rows of the sessions a server keeps, as the Hosts panel lists them: the key of
    /// each row and the name of its session.
    fn kept_rows(
        window: &WindowHandle<AppShell>,
        cx: &mut TestAppContext,
    ) -> Vec<(String, String)> {
        frames(window, cx);
        window
            .update(cx, |shell, _, cx| {
                let rows = &shell.sidebar.read(cx).rows;
                rows.iter()
                    .filter_map(|row| match &row.node {
                        RowNode::Session(node)
                            if matches!(node.row, HostSessionRow::KeptSession { .. }) =>
                        {
                            Some((row.key.clone(), node.label.clone()))
                        }
                        _ => None,
                    })
                    .collect()
            })
            .unwrap()
    }

    /// The tabs attached to a terminal a server keeps, by the session each shows.
    fn kept_tabs(
        window: &WindowHandle<AppShell>,
        cx: &mut TestAppContext,
    ) -> Vec<(String, String)> {
        window
            .update(cx, |shell, _, _| {
                let kept = |tab: &muxus_app::state::tabs::TerminalTab| {
                    let kept = muxus_app::state::tab_groups::kept_session(tab.profile.as_ref())?;
                    Some((kept.session?, tab.id.clone()))
                };
                shell.tabs.tabs.iter().filter_map(kept).collect()
            })
            .unwrap()
    }

    /// `resumeDroppedSession`: a session a server keeps, let go on the middle of a tab, opens
    /// as a press on its row opens it, and what opened is shown at that tab's right. The
    /// window's Rex hub reads a host it has not read yet before it opens anything of it, so
    /// the place is kept until the hub is done.
    #[gpui::test]
    fn a_listed_session_is_put_where_it_is_let_go_once_it_opened(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let (window, _stood_in, [b, c]) = kept_drop_window(&fx, cx);
        let rex = super::rex::rex_with(&["work"]);
        let node = Arc::new(SessionNode {
            key: "kept".into(),
            host_key: super::rex::KEPT_HOST.into(),
            label: "work".into(),
            row: HostSessionRow::KeptSession {
                host: ListedHost {
                    key: super::rex::KEPT_HOST.into(),
                    ..ListedHost::default()
                },
                session: rex.sessions[0].clone(),
                terminals: Vec::new(),
                tab_ids: Vec::new(),
                fallback_tab_ids: Vec::new(),
                live: false,
                current: false,
            },
            children: Vec::new(),
        });
        let onto = tab_bounds(&window, &c, cx).center();
        window
            .update(cx, |shell, _, cx| {
                let pane = shell.tabs.tab(&c).unwrap().pane_id.clone();
                let session = DraggedSession { node };
                shell.drop_session_on_strip(&pane, &session, onto, cx);
                // Nothing is open yet: the hub reads the host first.
                assert_eq!(shell.tabs.tabs.len(), 2);
            })
            .unwrap();
        frames(&window, cx);
        let read = crate::ui::rex::stand_in::with(|servers| servers.read.clone());
        assert!(
            read.contains(&muxus_session::environments::EnvironmentSource::ssh(
                "connection-box"
            )),
            "{read:?}"
        );
        let opened = kept_tabs(&window, cx);
        assert_eq!(opened.len(), 1, "{opened:?}");
        let (session, opened) = opened[0].clone();
        assert_eq!(session, "session:work");
        let front = window
            .update(cx, |shell, _, _| shell.tabs.active_id.clone())
            .unwrap();
        assert_eq!(front.as_deref(), Some(opened.as_str()));
        assert_eq!(in_view(&window, cx), [(c, 0., 0.), (opened, 0.5, 0.)]);
        let _ = b;
    }

    /// `sidebar/SessionRow.tsx`: the row of a session a server keeps has one drag. Let go on
    /// a row of the same host, the session is put there among its neighbours; let go on a
    /// row of tabs or on the canvas, it leaves the list and opens there.
    #[gpui::test]
    fn the_row_of_a_kept_session_is_put_in_order_or_opens_where_it_leaves_the_list(
        cx: &mut TestAppContext,
    ) {
        let fx = Fixture::start(|_| {});
        let (window, _stood_in, [_, c]) = kept_drop_window(&fx, cx);
        let stored = super::rex::stored_rex_host_with(&["work", "play"]);
        let hub = window
            .update(cx, |shell, _, cx| shell.rex_hub(cx))
            .unwrap()
            .expect("a hub");
        wait_until(cx, Duration::from_secs(10), "the stored hosts", |cx| {
            cx.run_until_parked();
            hub.read_with(cx, |hub, _| hub.loaded())
        });
        hub.update(cx, |hub, cx| hub.stored_changed(Some(&stored), cx));
        let rows = kept_rows(&window, cx);
        let names: Vec<&str> = rows.iter().map(|(_, name)| name.as_str()).collect();
        assert_eq!(names, ["work", "play"]);
        let row = |name: &str, rows: &[(String, String)]| {
            let found = rows.iter().find(|(_, label)| label == name);
            found.expect("the row").0.clone()
        };

        // Among its neighbours: over the upper half of the session before it, it goes there.
        let (work, play) = (row("work", &rows), row("play", &rows));
        let upper = tree_row(&window, &work, cx) - point(px(0.), px(8.));
        carry(&window, tree_row(&window, &play, cx), upper, cx);
        let aimed = window
            .update(cx, |shell, _, cx| {
                shell.sidebar.read(cx).kept.drag.target.clone()
            })
            .unwrap()
            .expect("a place among the sessions");
        assert_eq!(
            (aimed.session.as_str(), aimed.edge),
            ("session:work", Edge::Before)
        );
        assert_eq!(
            aim(&window, cx),
            None,
            "the canvas takes nothing over the list"
        );
        release(&window, upper, cx);
        let rows = kept_rows(&window, cx);
        let names: Vec<&str> = rows.iter().map(|(_, name)| name.as_str()).collect();
        assert_eq!(names, ["play", "work"]);
        assert_eq!(kept_tabs(&window, cx), []);

        // Out of the list, onto the middle of a tab: the session opens at that tab's right.
        let onto = tab_bounds(&window, &c, cx).center();
        carry(
            &window,
            tree_row(&window, &row("work", &rows), cx),
            onto,
            cx,
        );
        release(&window, onto, cx);
        let opened = kept_tabs(&window, cx);
        assert_eq!(opened.len(), 1, "{opened:?}");
        let (session, work_tab) = opened[0].clone();
        assert_eq!(session, "session:work");
        assert_eq!(
            in_view(&window, cx),
            [(c.clone(), 0., 0.), (work_tab.clone(), 0.5, 0.)]
        );
        let left = window
            .update(cx, |shell, _, cx| shell.sidebar.read(cx).kept.drag.clone())
            .unwrap();
        assert_eq!(
            left,
            Default::default(),
            "nothing of the drag is left in the list"
        );

        // And onto the canvas, where it is named and lands as anything dragged there does.
        let rows = kept_rows(&window, cx);
        let below = canvas_at(&window, 0.25, 0.9, cx);
        carry(
            &window,
            tree_row(&window, &row("play", &rows), cx),
            below,
            cx,
        );
        let (zone, label) = aim(&window, cx).expect("an aim");
        assert!(
            matches!(
                zone,
                DropZone::Side {
                    direction: PaneDirection::Down,
                    ..
                }
            ),
            "{zone:?}"
        );
        assert_eq!(label.as_deref(), Some("Resume session"));
        release(&window, below, cx);
        let opened = kept_tabs(&window, cx);
        assert_eq!(opened.len(), 2, "{opened:?}");
        let play_tab = opened
            .iter()
            .find(|(session, _)| session == "session:play")
            .expect("the tab of the other session")
            .1
            .clone();
        assert_eq!(
            in_view(&window, cx),
            [(c, 0., 0.), (play_tab, 0., 0.5), (work_tab, 0.5, 0.)]
        );
    }

    /// The rows beneath a host of a hosts tab have the same one drag. The tab is a part of
    /// the canvas, which takes what is in the air ahead of the tab's rows wherever it aims
    /// (`onDragOverCapture` of `PaneCanvas`); a row with a tab here acts as that tab, and a
    /// row of tabs takes a session as it takes one out of the Hosts panel.
    #[gpui::test]
    fn the_row_of_a_session_in_a_hosts_tab_opens_where_it_is_let_go(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let (window, _stood_in, [_, c]) = kept_drop_window(&fx, cx);
        let stored = super::rex::stored_rex_host_with(&["work", "play"]);
        let hub = window
            .update(cx, |shell, _, cx| shell.rex_hub(cx))
            .unwrap()
            .expect("a hub");
        wait_until(cx, Duration::from_secs(10), "the stored hosts", |cx| {
            cx.run_until_parked();
            hub.read_with(cx, |hub, _| hub.loaded())
        });
        hub.update(cx, |hub, cx| hub.stored_changed(Some(&stored), cx));
        let hosts = window
            .update(cx, |shell, _, cx| {
                shell.tabs.open_hosts();
                shell.tabs_changed(cx);
                shell.tabs.active_id.clone()
            })
            .unwrap()
            .expect("the hosts tab");
        frames(&window, cx);
        let view = window
            .update(cx, |shell, _, _| shell.hosts_tab_of(&hosts))
            .unwrap()
            .expect("the view of the hosts tab");
        // The middle of the row of a kept session in the tab, by the session's name.
        let row = |name: &str, cx: &mut TestAppContext| {
            frames(&window, cx);
            let key = view.read_with(cx, |tab, _| {
                let sessions = tab.sessions().by_key.values();
                sessions
                    .flat_map(|entry| entry.rows.iter())
                    .find(|node| {
                        node.label == name && matches!(node.row, HostSessionRow::KeptSession { .. })
                    })
                    .map(|node| node.key.clone())
            });
            let key = key.unwrap_or_else(|| panic!("no row {name}"));
            painted(&window, format!("hosts-tab-session-row-{key}"), cx)
                .unwrap_or_else(|| panic!("the row of {name} is not painted"))
                .center()
        };

        // Over a row of the same host the canvas still aims, as over anything a pane shows:
        // the tab's rows show no place among them, and the panel's would take it too.
        let (work, play) = (row("work", cx), row("play", cx));
        carry(&window, work, play + point(px(0.), px(6.)), cx);
        assert!(aim(&window, cx).is_some());
        let in_tab = view.read_with(cx, |tab, _| tab.session_drag().clone());
        assert_eq!(
            in_tab.source.as_ref().map(|source| source.session.as_str()),
            Some("session:work")
        );
        assert_eq!(in_tab.target, None);
        let in_panel = window
            .update(cx, |shell, _, cx| shell.sidebar.read(cx).kept.drag.clone())
            .unwrap();
        assert_eq!(in_panel.source, in_tab.source);
        // On the middle of the pane: at its right.
        let middle = canvas_at(&window, 0.5, 0.5, cx);
        drag_to(&window, middle, cx);
        drag_to(&window, middle, cx);
        let (_, label) = aim(&window, cx).expect("an aim");
        assert_eq!(label.as_deref(), Some("Place right"));
        release(&window, middle, cx);
        let opened = kept_tabs(&window, cx);
        assert_eq!(opened.len(), 1, "{opened:?}");
        let (session, work_tab) = opened[0].clone();
        assert_eq!(session, "session:work");
        assert_eq!(
            in_view(&window, cx),
            [(hosts.clone(), 0., 0.), (work_tab.clone(), 0.5, 0.)]
        );
        // The order of the sessions is as it was, and nothing of the drag is left.
        let names: Vec<String> = kept_rows(&window, cx)
            .into_iter()
            .map(|(_, name)| name)
            .collect();
        assert_eq!(names, ["work", "play"]);
        assert_eq!(
            view.read_with(cx, |tab, _| tab.session_drag().clone()),
            Default::default()
        );

        // The row of the session that is open now acts as its tab.
        let left = canvas_at(&window, 0.25, 0.5, cx);
        let work = row("work", cx);
        carry(&window, work, left, cx);
        let dragging = window
            .update(cx, |shell, _, _| shell.tab_motion.dragging.clone())
            .unwrap();
        assert_eq!(dragging, Some(work_tab.clone()));
        let (_, label) = aim(&window, cx).expect("an aim");
        assert_eq!(label.as_deref(), Some("Swap panes"));
        release(&window, left, cx);
        assert_eq!(
            in_view(&window, cx),
            [(work_tab.clone(), 0., 0.), (hosts.clone(), 0.5, 0.)]
        );

        // Onto the middle of a tab in the row of tabs: the session opens at that tab's right.
        let onto = tab_bounds(&window, &c, cx).center();
        let play = row("play", cx);
        carry(&window, play, onto, cx);
        assert_eq!(aim(&window, cx), None, "a row of tabs is not the canvas");
        release(&window, onto, cx);
        let opened = kept_tabs(&window, cx);
        assert_eq!(opened.len(), 2, "{opened:?}");
        let play_tab = opened
            .iter()
            .find(|(session, _)| session == "session:play")
            .expect("the tab of the other session")
            .1
            .clone();
        assert_eq!(in_view(&window, cx), [(c, 0., 0.), (play_tab, 0.5, 0.)]);
    }

    /// `focusActiveTab` and the end of a drag: the press that picked a tab up took the
    /// keyboard, and the tab in front has it again once the tab is let go; Escape calls a
    /// drag off, and nothing of it stays on screen.
    #[gpui::test]
    fn the_tab_in_front_has_the_keyboard_again_and_escape_calls_a_drag_off(
        cx: &mut TestAppContext,
    ) {
        let fx = Fixture::start(|_| {});
        let window = drop_window(&fx, cx);
        let [a, b] = idle_tabs(&window, cx);
        let typing_in = |cx: &mut TestAppContext| {
            window
                .update(cx, |shell, window, cx| {
                    let tab = shell.tabs.active_id.clone()?;
                    let terminal = shell.terminal_of(&tab)?;
                    terminal
                        .read(cx)
                        .focus_handle()
                        .is_focused(window)
                        .then_some(tab)
                })
                .unwrap()
        };
        assert_eq!(typing_in(cx), Some(b.clone()));

        // The keyboard is elsewhere, as after a press on the heading of a pane or in a list.
        // Let go where nothing takes the tab, the tab in front has it again all the same.
        window.update(cx, |_, window, cx| window.blur(cx)).unwrap();
        frames(&window, cx);
        assert_eq!(typing_in(cx), None);
        let nowhere = point(px(20.), px(400.));
        carry(&window, tab_bounds(&window, &a, cx).center(), nowhere, cx);
        release(&window, nowhere, cx);
        assert_eq!(in_view(&window, cx).len(), 1);
        assert_eq!(typing_in(cx), Some(b.clone()));

        // And where the canvas takes it. The press that picks a tab up takes the keyboard
        // itself: the terminal has it no more while the tab is in the air.
        let right = canvas_at(&window, 0.9, 0.5, cx);
        carry(&window, tab_bounds(&window, &a, cx).center(), right, cx);
        assert_eq!(typing_in(cx), None, "the press took the keyboard");
        release(&window, right, cx);
        assert_eq!(in_view(&window, cx).len(), 2);
        let front = window
            .update(cx, |shell, _, _| shell.tabs.active_id.clone())
            .unwrap();
        assert!(front.is_some());
        assert_eq!(typing_in(cx), front);

        // Escape: no aim, no tab in the air, and letting go does nothing.
        let below = canvas_at(&window, 0.25, 0.9, cx);
        carry(&window, tab_bounds(&window, &a, cx).center(), below, cx);
        assert!(aim(&window, cx).is_some());
        assert_eq!(typing_in(cx), None);
        VisualTestContext::from_window(window.into(), cx).simulate_keystrokes("escape");
        frames(&window, cx);
        let (dragging, active) = window
            .update(cx, |shell, _, cx| {
                (shell.tab_motion.dragging.clone(), cx.has_active_drag())
            })
            .unwrap();
        assert_eq!((dragging, active), (None, false));
        assert_eq!(aim(&window, cx), None);
        assert!(painted(&window, "drop-aim", cx).is_none());
        assert_eq!(typing_in(cx), front, "the keyboard is back");
        let before = in_view(&window, cx);
        release(&window, below, cx);
        assert_eq!(in_view(&window, cx), before);
    }

    /// `receiveTabTransfer`: a tab of another window arrives where it is let go, by the rules
    /// of the row or of the canvas it is let go on, and stays in its window where this one
    /// has no place for it.
    #[gpui::test]
    fn a_tab_of_another_window_arrives_where_it_is_let_go_or_stays(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let window = drop_window(&fx, cx);
        let [a, b] = idle_tabs(&window, cx);
        let foreign = |id: &str, cx: &mut TestAppContext| {
            window
                .update(cx, |shell, _, _| {
                    let mut tab = shell.tabs.tab(&a).unwrap().clone();
                    tab.id = id.into();
                    tab.title = id.into();
                    tab
                })
                .unwrap()
        };

        // On a side of a pane.
        let right = canvas_at(&window, 0.9, 0.5, cx);
        let first = foreign("from-the-right", cx);
        let arrived = window
            .update(cx, |shell, _, cx| shell.adopt_tab(first, None, right, cx))
            .unwrap();
        frames(&window, cx);
        assert!(arrived);
        assert_eq!(
            in_view(&window, cx),
            [(b.clone(), 0., 0.), ("from-the-right".to_owned(), 0.5, 0.)]
        );

        // On the middle of a tab in the row: at that tab's right.
        let onto = tab_bounds(&window, &a, cx).center();
        let second = foreign("onto-a-tab", cx);
        let arrived = window
            .update(cx, |shell, _, cx| shell.adopt_tab(second, None, onto, cx))
            .unwrap();
        frames(&window, cx);
        assert!(arrived);
        assert!(tiled(&window, &a, "onto-a-tab", cx));
    }

    /// Change the window's tabs and draw them.
    fn change(
        window: &WindowHandle<AppShell>,
        cx: &mut TestAppContext,
        change: impl FnOnce(&mut AppShell),
    ) {
        window
            .update(cx, |shell, _, cx| {
                change(shell);
                shell.tabs_changed(cx);
            })
            .unwrap();
        frames(window, cx);
    }

    /// A saved web page among the hosts.
    fn saved_page() -> muxus_core::api::SavedHostProfile {
        serde_json::from_value(serde_json::json!({
            "id": "wiki",
            "kind": "web",
            "name": "wiki",
            "profile": { "kind": "web", "url": "https://wiki.example.test/" },
            "metadata": { "profileId": "wiki", "connectCount": 0 },
            "createdAt": "2026-01-01T00:00:00Z",
            "updatedAt": "2026-01-01T00:00:00Z",
        }))
        .expect("a saved page")
    }

    /// `connectManagedHost(host, undefined, { inTab: true })` of `dropOnCanvas`, and a page in
    /// a tab among the others: a saved web page out of the Hosts panel belongs where it is let
    /// go, and its tab is picked up by itself and by the heading of its pane like any other.
    /// Nothing of a drag stays over the canvas once it ended, where the page would cover it.
    /// A build that shows no pages in tabs has no tab to place: a browser shows the page.
    #[gpui::test]
    fn a_saved_page_lands_where_it_is_let_go_and_its_tab_moves_like_any_other(
        cx: &mut TestAppContext,
    ) {
        use muxus_app::features::web_hosts::web_tabs_available;
        use muxus_app::model::SessionProfile;

        let fx = Fixture::start(|_| {});
        let window = drop_window(&fx, cx);
        let [a] = idle_tabs(&window, cx);
        let key = window
            .update(cx, |shell, _, cx| {
                let catalog = Catalog {
                    profiles: vec![saved_page()],
                    ..Default::default()
                };
                shell.set_catalog(catalog, cx);
                ManagedHost::profile(saved_page()).key()
            })
            .unwrap();
        frames(&window, cx);
        let page_tab = |cx: &mut TestAppContext| {
            window
                .update(cx, |shell, _, _| {
                    let mut tabs = shell.tabs.tabs.iter();
                    tabs.find(|tab| matches!(&tab.profile, Some(SessionProfile::Web(_))))
                        .map(|tab| tab.id.clone())
                })
                .unwrap()
        };
        let over_the_canvas = |cx: &mut TestAppContext| {
            let drawn = ["drop-aim", "pane-exit-badge"]
                .into_iter()
                .any(|name| painted(&window, name, cx).is_some());
            let held = window
                .update(cx, |shell, _, cx| {
                    let motion = &shell.tab_motion;
                    motion.dragging.is_some()
                        || motion.canvas.aim.is_some()
                        || motion.canvas.exit.is_some()
                        || cx.has_active_drag()
                })
                .unwrap();
            drawn || held
        };

        // Out of the panel on a side of a pane.
        let right = canvas_at(&window, 0.9, 0.5, cx);
        carry(&window, tree_row(&window, &key, cx), right, cx);
        let (zone, _) = aim(&window, cx).expect("an aim");
        assert!(
            matches!(
                zone,
                DropZone::Side {
                    direction: PaneDirection::Right,
                    ..
                }
            ),
            "{zone:?}"
        );
        release(&window, right, cx);
        frames(&window, cx);
        assert!(!over_the_canvas(cx));
        if web_tabs_available() {
            let page = page_tab(cx).expect("a tab of the page");
            assert_eq!(
                in_view(&window, cx),
                [(a.clone(), 0., 0.), (page.clone(), 0.5, 0.)]
            );
            // By itself again, for what follows.
            change(&window, cx, |shell| shell.tabs.separate_tab(&page));
        } else {
            assert_eq!(page_tab(cx), None, "a browser shows the page");
            change(&window, cx, |shell| {
                let page = saved_page().profile.to_session_profile();
                shell.tabs.open(page, "wiki");
            });
        }
        let page = page_tab(cx).expect("a tab of the page");
        change(&window, cx, |shell| shell.tabs.activate(&a));
        assert_eq!(in_view(&window, cx), [(a.clone(), 0., 0.)]);

        // By its tab, to the side of the pane in view.
        carry(&window, tab_bounds(&window, &page, cx).center(), right, cx);
        assert_eq!(
            aim(&window, cx).and_then(|(_, label)| label).as_deref(),
            Some("Place right")
        );
        release(&window, right, cx);
        frames(&window, cx);
        assert!(!over_the_canvas(cx));
        assert_eq!(
            in_view(&window, cx),
            [(a.clone(), 0., 0.), (page.clone(), 0.5, 0.)]
        );

        // By the heading of its pane: over the other pane the two trade places, and let go
        // outside the layout the page leaves the split.
        let heading = painted(&window, format!("pane-heading-{page}"), cx).expect("the heading");
        let other = canvas_at(&window, 0.25, 0.5, cx);
        carry(&window, heading.center(), other, cx);
        assert_eq!(
            aim(&window, cx).and_then(|(_, label)| label).as_deref(),
            Some("Swap panes")
        );
        release(&window, other, cx);
        frames(&window, cx);
        assert!(!over_the_canvas(cx));
        assert_eq!(
            in_view(&window, cx),
            [(page.clone(), 0., 0.), (a.clone(), 0.5, 0.)]
        );
        let heading = painted(&window, format!("pane-heading-{page}"), cx).expect("the heading");
        let outside = point(px(20.), px(400.));
        carry(&window, heading.center(), outside, cx);
        assert!(painted(&window, "pane-exit-badge", cx).is_some());
        release(&window, outside, cx);
        frames(&window, cx);
        assert!(!over_the_canvas(cx));
        assert!(!tiled(&window, &a, &page, cx));
        assert_eq!(in_view(&window, cx).len(), 1);
    }
}

/// The open ends the window's parts left, closed one by one.
mod polish {
    use muxus_app::state::tab_menu::TabMenuAction;
    use muxus_app::state::workspace_layout::PaneDirection;
    use muxus_ui::gpui_kit::{
        KeyUpEvent, Keystroke, Pixels, Point, VisualTestContext, point, px, size,
    };

    use super::*;
    use crate::ui::shell::ShellMenu;

    /// A few frames: a menu is laid out by what the frame before it measured.
    fn frames(window: &WindowHandle<AppShell>, cx: &mut TestAppContext) {
        for _ in 0..4 {
            window.update(cx, |_, window, _| window.refresh()).unwrap();
            cx.run_until_parked();
        }
    }

    /// A window of 1200 by 800 with one tab for each of `hosts`, none of which connects.
    fn window_with(
        fx: &Fixture,
        hosts: &[&str],
        cx: &mut TestAppContext,
    ) -> (WindowHandle<AppShell>, Vec<String>) {
        let window = main_window(fx, cx);
        cx.simulate_window_resize(window.into(), size(px(1200.), px(800.)));
        let ids = window
            .update(cx, |shell, _, cx| {
                let ids: Vec<String> = hosts
                    .iter()
                    .map(|host| shell.tabs.open(muxus_app::model::ssh_profile(*host), *host))
                    .collect();
                for tab in &mut shell.tabs.tabs {
                    tab.connect_on_mount = false;
                }
                shell.tabs_changed(cx);
                ids
            })
            .unwrap();
        frames(&window, cx);
        (window, ids)
    }

    /// Choose a row of the menu of `tab`.
    fn choose(
        window: &WindowHandle<AppShell>,
        tab: &str,
        action: TabMenuAction,
        cx: &mut TestAppContext,
    ) {
        window
            .update(cx, |shell, window, cx| {
                shell.run_tab_menu_action(tab, action, window, cx);
                for tab in &mut shell.tabs.tabs {
                    tab.connect_on_mount = false;
                }
            })
            .unwrap();
        frames(window, cx);
    }

    /// Where the menu of `tab` opens: for the menu key, or for a right click at `pointer`.
    fn menu_at(
        window: &WindowHandle<AppShell>,
        tab: &str,
        pointer: Option<Point<Pixels>>,
        cx: &mut TestAppContext,
    ) -> Point<Pixels> {
        window
            .update(cx, |shell, _, cx| {
                shell.open_tab_menu(tab, pointer, cx);
                let at = match &shell.menu {
                    Some(ShellMenu::Tab { position, .. }) => *position,
                    _ => panic!("the menu of the tab is open"),
                };
                shell.menu = None;
                at
            })
            .unwrap()
    }

    /// `openMenu` of `TabStrip.tsx` puts a tab's menu 3px under the tab's box, and a tab
    /// of a split has the box of any other tab, its outline included: in the client both
    /// are 29px tall from 4px under the top of their row, and both menus open at the same
    /// height. Here the box of a tab in a split was measured inside its outline, a pixel
    /// short on every outlined side, and its menu opened a pixel higher.
    #[gpui::test]
    fn the_menu_of_a_tab_in_a_split_opens_as_far_under_it_as_any_other(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let (window, ids) = window_with(&fx, &["web-01"], cx);
        let alone = tab_bounds(&window, &ids[0], cx);
        assert_eq!(alone.size.height, px(29.));
        let under = alone.bottom() + px(3.);
        assert_eq!(
            menu_at(&window, &ids[0], None, cx),
            point(alone.left(), under)
        );

        choose(
            &window,
            &ids[0],
            TabMenuAction::Split(PaneDirection::Right),
            cx,
        );
        let tiled: Vec<String> = window
            .update(cx, |shell, _, _| {
                shell.tabs.tabs.iter().map(|tab| tab.id.clone()).collect()
            })
            .unwrap();
        assert_eq!(tiled.len(), 2);
        let boxes: Vec<PxBounds> = tiled.iter().map(|id| tab_bounds(&window, id, cx)).collect();
        for bounds in &boxes {
            assert_eq!(bounds.top(), alone.top());
            assert_eq!(bounds.bottom(), alone.bottom());
        }
        // The two share one outline: the second starts where the first ends.
        assert_eq!(boxes[0].left(), alone.left());
        assert_eq!(boxes[1].left(), boxes[0].right());
        for (id, bounds) in tiled.iter().zip(&boxes) {
            assert_eq!(menu_at(&window, id, None, cx), point(bounds.left(), under));
            let pointer = point(bounds.left() + px(40.5), bounds.top() + px(9.));
            assert_eq!(
                menu_at(&window, id, Some(pointer), cx),
                point(pointer.x, under)
            );
        }
    }

    /// `TabFlags`: the flags in the menu of a tab are items of the menu. In the client Down
    /// from "Pin tab" lands on the first flag and the next Down on the row under the flags;
    /// Up from that row lands on "Remove tab flag", the last choice, and the next Up on "Pin
    /// tab"; Left and Right go round the nine choices; Enter and Space choose. Here the row
    /// took the pointer alone and the arrows walked past it.
    #[gpui::test]
    fn the_flags_in_the_menu_of_a_tab_are_walked_and_chosen_with_the_keyboard(
        cx: &mut TestAppContext,
    ) {
        use muxus_app::state::tab_menu::{FLAGS, TabMenuRow, tab_menu};

        let fx = Fixture::start(|_| {});
        let (window, ids) = window_with(&fx, &["web-01"], cx);
        let web = ids[0].clone();
        // The rows the arrows stop at ahead of the flags, the last of them "Pin tab".
        let ahead = window
            .update(cx, |shell, _, cx| {
                let facts = shell.tab_menu_facts(&web, cx);
                let rows = tab_menu(&shell.tabs, &web, &facts);
                let ahead: Vec<String> = rows
                    .iter()
                    .take_while(|row| !matches!(row, TabMenuRow::Flags { .. }))
                    .filter_map(|row| match row {
                        TabMenuRow::Item(item) if !item.disabled => Some(item.label.clone()),
                        TabMenuRow::Submenu { label, .. } => Some((*label).to_owned()),
                        _ => None,
                    })
                    .collect();
                assert!(rows.len() > ahead.len() + 2, "rows follow the flags");
                ahead
            })
            .unwrap();
        assert_eq!(ahead.last().map(String::as_str), Some("Pin tab"));
        // The menu opened with the menu key, then the keys of `walk` from the first flag on,
        // then `press` pressed and let go: a key presses an item when it is let go.
        let from_first_flag = |walk: &str, press: Option<&'static str>, cx: &mut TestAppContext| {
            window
                .update(cx, |shell, _, cx| {
                    shell.open_tab_menu(&web, None, cx);
                    cx.notify();
                })
                .unwrap();
            frames(&window, cx);
            // Tests have no frame loop: the frame after the one that drew the menu, in
            // which the menu takes the keyboard.
            window
                .update(cx, |_, window, cx| window.simulate_next_frame(cx))
                .unwrap();
            cx.run_until_parked();
            cx.simulate_keystrokes(window.into(), "home");
            for _ in 0..ahead.len() {
                cx.simulate_keystrokes(window.into(), "down");
            }
            cx.simulate_keystrokes(window.into(), walk);
            if let Some(press) = press {
                cx.simulate_keystrokes(window.into(), press);
                VisualTestContext::from_window(window.into(), cx).simulate_event(KeyUpEvent {
                    keystroke: Keystroke::parse(press).unwrap(),
                });
            }
            frames(&window, cx);
            window
                .update(cx, |shell, _, _| {
                    let tab = shell.tabs.tab(&web).expect("the tab");
                    let state = (shell.menu.is_some(), tab.color.clone(), tab.pinned);
                    shell.menu = None;
                    state
                })
                .unwrap()
        };
        let flag = |index: usize| Some(FLAGS[index].1.to_owned());
        let last = FLAGS.len() - 1;

        // Enter and Space choose the flag under the keyboard, and the menu closes.
        let (enter, space) = (Some("enter"), Some("space"));
        assert_eq!(from_first_flag("", enter, cx), (false, flag(0), false));
        assert_eq!(
            from_first_flag("right right", space, cx),
            (false, flag(2), false)
        );
        // Left of the first choice is the last, which takes the flag off; left of that,
        // the last color.
        assert_eq!(from_first_flag("left", enter, cx), (false, None, false));
        assert_eq!(
            from_first_flag("left left", enter, cx),
            (false, flag(last), false)
        );
        // Right of the last choice is the first again.
        let round = "right ".repeat(FLAGS.len() + 2);
        assert_eq!(from_first_flag(&round, enter, cx), (false, flag(1), false));
        // Down leaves the row in one step from wherever in it, and Up comes back to its
        // last choice; one Up more is "Pin tab".
        assert_eq!(
            from_first_flag("right right down up left", enter, cx),
            (false, flag(last), false)
        );
        assert_eq!(
            from_first_flag("right right right up", enter, cx),
            (false, flag(last), true)
        );
        // Home is the first row of the menu, not of the flags.
        let again = "down ".repeat(ahead.len());
        assert_eq!(
            from_first_flag(&format!("right home {again}right"), enter, cx),
            (false, flag(1), true)
        );
        // The arrows alone choose nothing.
        let (open, color, _) = from_first_flag("right left down up", None, cx);
        assert!(open);
        assert_eq!(color, flag(1));
    }

    /// The window that `open_main_window` opened since `known` were listed.
    fn opened_window(
        known: &mut Vec<gpui::WindowId>,
        cx: &mut TestAppContext,
    ) -> WindowHandle<AppShell> {
        cx.run_until_parked();
        let new = cx
            .windows()
            .into_iter()
            .filter_map(|window| window.downcast::<AppShell>())
            .find(|window| !known.contains(&window.window_id()))
            .expect("a window of its own");
        known.push(new.window_id());
        new
    }

    /// Further windows open on the backend of the first, as `ui::run` sets them up.
    fn allow_further_windows(fx: &Fixture, cx: &mut TestAppContext) {
        let backend = fx.backend.clone();
        cx.update(|cx| cx.set_global(crate::ui::MainWindowEnv { backend }));
    }

    /// `moveTabToNewWindow` hands the tab itself to the new window (the `tab-transfer`
    /// launch), whatever it shows. Here only a session was handed over, as a new tab of
    /// its profile: the hosts and the host monitor, which have none, left their window for
    /// an empty one, and a terminal arrived without its pin.
    #[gpui::test]
    fn a_tab_moves_to_a_window_of_its_own_as_it_is(cx: &mut TestAppContext) {
        use muxus_app::state::tabs::{TabPatch, ViewKind};

        let fx = Fixture::start(|_| {});
        let (window, ids) = window_with(&fx, &["web-01", "db-01"], cx);
        allow_further_windows(&fx, cx);
        let red = muxus_ui::theme::TAB_FLAG_COLORS[0];
        let (hosts, monitor) = window
            .update(cx, |shell, _, cx| {
                let hosts = shell.tabs.open_hosts();
                let monitor = shell.tabs.open_monitor();
                shell.tabs.update(
                    &hosts,
                    TabPatch {
                        color: Some(Some(red.to_owned())),
                        ..TabPatch::default()
                    },
                );
                shell.tabs.set_pinned(&ids[0], true);
                shell.tabs_changed(cx);
                (hosts, monitor)
            })
            .unwrap();
        frames(&window, cx);
        let mut known = vec![window.window_id()];
        let mut moved = |id: &str, cx: &mut TestAppContext| {
            choose(&window, id, TabMenuAction::MoveToNewWindow, cx);
            let new = opened_window(&mut known, cx);
            let left = window
                .update(cx, |shell, _, _| shell.tabs.tab(id).is_none())
                .unwrap();
            assert!(left, "the tab left its window");
            new.update(cx, |shell, _, _| {
                assert_eq!(shell.tabs.active_id.as_deref(), Some(id));
                shell.tabs.tab(id).cloned().expect("the tab arrived")
            })
            .unwrap()
        };

        let arrived = moved(&hosts, cx);
        assert_eq!(arrived.view, Some(ViewKind::Hosts));
        assert_eq!(arrived.color.as_deref(), Some(red));
        let arrived = moved(&monitor, cx);
        assert_eq!(arrived.view, Some(ViewKind::Monitor));
        // A terminal keeps what a new tab of its profile would not have: its pin.
        let arrived = moved(&ids[0], cx);
        assert_eq!(arrived.title, "web-01");
        assert!(arrived.pinned);
        assert!(arrived.profile.is_some());
        let stayed: Vec<String> = window
            .update(cx, |shell, _, _| {
                shell.tabs.tabs.iter().map(|tab| tab.id.clone()).collect()
            })
            .unwrap();
        assert_eq!(stayed, [ids[1].clone()]);
    }

    /// `programTitleCurrent` of `terminal-session.ts` starts out true for a session that is
    /// attached to: what its program called the tab is still its word. Here the first output
    /// in the new window took the name away, as it does for a session that starts.
    #[gpui::test]
    fn a_session_moved_to_another_window_keeps_the_name_its_program_gave_the_tab(
        cx: &mut TestAppContext,
    ) {
        use muxus_app::session::LinkInput;
        use muxus_app::state::tabs::TabPatch;

        let fx = Fixture::start(|_| {});
        let window = main_window(&fx, cx);
        allow_further_windows(&fx, cx);
        let id = window
            .update(cx, |shell, window, cx| {
                let id = shell.tabs.open(muxus_app::model::ssh_profile("box"), "box");
                shell.tabs_changed(cx);
                window.refresh();
                id
            })
            .unwrap();
        wait_connected(&window, &id, cx);
        let named = |window: &WindowHandle<AppShell>, cx: &mut TestAppContext| {
            window
                .update(cx, |shell, _, _| {
                    shell
                        .tabs
                        .tab(&id)
                        .and_then(|tab| tab.program_title.clone())
                })
                .unwrap()
        };
        // The session speaks: the shell of the test server says back what is typed.
        let speak = |window: &WindowHandle<AppShell>,
                     word: &'static str,
                     cx: &mut TestAppContext| {
            let sent = window
                .update(cx, |shell, _, cx| {
                    let typed = word.as_bytes().to_vec();
                    shell.send_to_session(&id, LinkInput::Data(typed), cx)
                })
                .unwrap();
            assert!(sent, "the session takes input");
            wait_until(cx, Duration::from_secs(10), "the answer", |cx| {
                cx.executor().advance_clock(Duration::from_millis(10));
                cx.run_until_parked();
                window
                    .update(cx, |shell, _, cx| {
                        shell.terminals.get(&id).is_some_and(|terminal| {
                            let shown = terminal.view.read(cx).snapshot(None).unwrap_or_default();
                            shown.contains(word)
                        })
                    })
                    .unwrap()
            });
        };
        speak(&window, "first-window", cx);
        window
            .update(cx, |shell, _, cx| {
                shell.tabs.update(
                    &id,
                    TabPatch {
                        program_title: Some(Some("edge-7".to_owned())),
                        ..TabPatch::default()
                    },
                );
                shell.tabs_changed(cx);
            })
            .unwrap();
        assert_eq!(named(&window, cx).as_deref(), Some("edge-7"));

        let mut known = vec![window.window_id()];
        window
            .update(cx, |shell, window, cx| {
                shell.run_tab_menu_action(&id, TabMenuAction::MoveToNewWindow, window, cx);
            })
            .unwrap();
        let new = opened_window(&mut known, cx);
        wait_connected(&new, &id, cx);
        assert_eq!(named(&new, cx).as_deref(), Some("edge-7"));
        // The session speaks in its new window: the name stays.
        speak(&new, "second-window", cx);
        assert_eq!(named(&new, cx).as_deref(), Some("edge-7"));
    }

    /// The sessions the second side of a file browser offers are each window's own: two
    /// windows with different tabs each list theirs, whichever was drawn last, and neither
    /// list is written again once the windows are at rest. (They were one list for the whole
    /// program once, and two windows took it from each other with every frame.)
    #[gpui::test]
    fn two_windows_with_different_tabs_come_to_rest(cx: &mut TestAppContext) {
        use muxus_app::features::sftp::file_side::{FileSideStore, side_store};

        fn side<V: 'static + gpui::Render>(
            window: &gpui::WindowHandle<V>,
            cx: &mut TestAppContext,
        ) -> gpui::Entity<FileSideStore> {
            window
                .update(cx, |_, window, cx| side_store(window, cx))
                .unwrap()
        }
        fn listed<V: 'static + gpui::Render>(
            window: &gpui::WindowHandle<V>,
            cx: &mut TestAppContext,
        ) -> Vec<String> {
            let side = side(window, cx);
            cx.update(|cx| {
                side.read(cx)
                    .tabs()
                    .iter()
                    .map(|tab| tab.id.clone())
                    .collect()
            })
        }

        let fx = Fixture::start(|_| {});
        let (window, ids) = window_with(&fx, &["web-01", "db-01"], cx);
        allow_further_windows(&fx, cx);
        assert_eq!(listed(&window, cx), ids);

        let mut known = vec![window.window_id()];
        window
            .update(cx, |shell, window, cx| {
                let tab = shell.tabs.tab(&ids[0]).cloned().expect("the tab");
                shell.open_tab_in_new_window(&tab, false, cx);
                window.refresh();
            })
            .unwrap();
        let new = opened_window(&mut known, cx);
        frames(&window, cx);
        frames(&new, cx);
        let others: Vec<String> = new
            .update(cx, |shell, _, _| {
                shell.tabs.tabs.iter().map(|tab| tab.id.clone()).collect()
            })
            .unwrap();
        assert_eq!(others.len(), 1);
        assert!(!ids.contains(&others[0]));
        // Each window offers its own sessions.
        assert_eq!(listed(&new, cx), others);
        assert_eq!(listed(&window, cx), ids);

        // At rest neither list is handed over again, however often the windows are drawn.
        let handed = std::rc::Rc::new(std::cell::Cell::new(0usize));
        let (first, second) = (side(&window, cx), side(&new, cx));
        let _watch = cx.update(|cx| {
            let (one, two) = (handed.clone(), handed.clone());
            [
                cx.observe(&first, move |_, _| one.set(one.get() + 1)),
                cx.observe(&second, move |_, _| two.set(two.get() + 1)),
            ]
        });
        for _ in 0..3 {
            window
                .update(cx, |_, window, cx| {
                    cx.notify();
                    window.refresh();
                })
                .unwrap();
            frames(&window, cx);
            frames(&new, cx);
        }
        assert_eq!(handed.get(), 0);
        assert_eq!(listed(&new, cx), others);
        assert_eq!(listed(&window, cx), ids);
    }
}

/// The window's Rex hub (`ui/rex.rs`): what the lists show of the hosts it holds and change
/// through it, how a launch becomes a session a server keeps, and where the terminal a server
/// made beside a tab's own opens.
mod rex {
    use muxus_app::data_source::DataSource;
    use muxus_app::features::rex::actions::RexQuestion;
    use muxus_app::features::rex::sessions::{KeptAction, KeptReading};
    use muxus_app::session::{BoxFuture, SessionLink};
    use muxus_app::state::tab_groups::kept_session;
    use muxus_app::state::tab_menu::{TabMenuAction, TabMenuItem, TabMenuRow, tab_menu};
    use muxus_app::state::tabs::{TabPatch, TabStatus};
    use muxus_app::state::workspace_layout::PaneDirection;
    use muxus_core::protocol::{TerminalClientMessage, TerminalProfile};
    use muxus_core::rex::{KeptActionResponse, KeptMade};
    use muxus_session::environments::EnvironmentSource;
    use muxus_store::prefs::PrefsState;
    use muxus_store::prefs::state::KeptTabCloseAction;
    use muxus_ui::theme::Status;
    use serde_json::{Value, json};

    use super::*;
    use crate::ui::rex::stand_in::{self, StoodIn};

    pub(super) const KEPT_HOST: &str = "ssh:box";

    /// What a hub keeps of a host its Rex server was read on, with one session, as it is stored.
    fn stored_rex_host() -> String {
        stored_rex_host_with(&["work"])
    }

    /// A Rex server that runs and keeps these sessions, each of one terminal.
    pub(super) fn rex_with(sessions: &[&str]) -> muxus_core::rex::RexEnvironment {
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
    pub(super) fn stored_rex_host_with(sessions: &[&str]) -> String {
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

    /// The window's hub, once it has read what is stored, holding what `remember` put in.
    fn hub_holding(
        window: &WindowHandle<AppShell>,
        cx: &mut TestAppContext,
        remember: impl FnOnce(&mut muxus_app::features::rex::hosts::RexHosts),
    ) -> gpui::Entity<muxus_app::features::rex::hub::RexHub> {
        let hub = window
            .update(cx, |shell, _, cx| shell.rex_hub(cx))
            .unwrap()
            .expect("a window on a backend has a hub");
        wait_until(cx, Duration::from_secs(10), "the stored hosts", |cx| {
            cx.run_until_parked();
            hub.read_with(cx, |hub, _| hub.loaded())
        });
        let mut hosts = muxus_app::features::rex::hosts::RexHosts::default();
        remember(&mut hosts);
        let stored = hosts.stored();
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
        use crate::ui::sidebar::SidebarAction;
        use crate::ui::sidebar_menus::KeptAsk;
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
        use crate::ui::sidebar_menus::SidebarMenu;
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

    /// `SessionRowMenu` of `HostsViewImpl.tsx` is given the tab's own `sessions`: "Move up"
    /// and "Move down" of a row of the hosts tab trade the session's place with the one listed
    /// next to it there, where the tab's search may have left out what the panel lists
    /// between the two.
    #[gpui::test]
    fn the_menu_of_a_row_of_the_hosts_tab_moves_a_session_among_the_rows_listed_there(
        cx: &mut TestAppContext,
    ) {
        use crate::ui::sidebar_menus::{MenuCommand, MenuEntry, MenuRow, SidebarMenu};
        use muxus_app::features::hosts_tab::HostsTabEvent;
        use muxus_app::features::rex::hosts::RexHosts;
        use muxus_app::hosts::sidebar_sessions::{SessionNode, SidebarSessions};
        use muxus_app::model::{Catalog, ResolvedHostSettings, SshHostEntry};

        /// The sessions listed beneath the host, by name.
        fn listed(sessions: &SidebarSessions) -> Vec<Arc<SessionNode>> {
            sessions
                .by_key
                .get(KEPT_HOST)
                .map(|host| host.rows.clone())
                .unwrap_or_default()
        }
        fn names(rows: &[Arc<SessionNode>]) -> Vec<&str> {
            rows.iter().map(|row| row.label.as_str()).collect()
        }

        let fx = Fixture::start(|_| {});
        let window = main_window(&fx, cx);
        let hub = hub_with_a_host(&window, cx);
        let hosts = RexHosts::from_stored(Some(&stored_rex_host_with(&["alpha", "beta", "alto"])));
        hub.update(cx, |hub, cx| hub.stored_changed(Some(&hosts.stored()), cx));
        let id = window
            .update(cx, |shell, window, cx| {
                let mut catalog = Catalog::default();
                catalog.ssh.hosts = vec![SshHostEntry {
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
                }];
                shell.set_catalog(catalog, cx);
                let id = shell.tabs.open_hosts();
                shell.tabs_changed(cx);
                window.refresh();
                id
            })
            .unwrap();
        drawn(&window, cx);
        let view = window
            .update(cx, |shell, _, _| shell.hosts_tab_of(&id))
            .unwrap()
            .expect("the view of the hosts tab");

        // The tab's search finds two of the three sessions; the panel lists them all.
        window
            .update(cx, |_, window, cx| {
                view.update(cx, |tab, cx| tab.focus_search(window, cx))
            })
            .unwrap();
        cx.simulate_input(window.into(), "al");
        drawn(&window, cx);
        let in_tab = view.read_with(cx, |tab, _| listed(tab.sessions()));
        assert_eq!(names(&in_tab), ["alpha", "alto"]);
        let in_panel = window
            .update(cx, |shell, _, cx| listed(&shell.sidebar.read(cx).sessions))
            .unwrap();
        assert_eq!(names(&in_panel), ["alpha", "beta", "alto"]);

        // The menu of a session's row: what "Move up" and "Move down" say and do.
        let moves = |cx: &mut TestAppContext| -> Vec<MenuEntry> {
            window
                .update(cx, |shell, _, cx| {
                    let sidebar = shell.sidebar.read(cx);
                    let menu = sidebar.menu.clone().expect("a menu");
                    assert!(matches!(menu, SidebarMenu::Session { .. }));
                    let rows = sidebar.menu_rows(&menu, cx);
                    let moves = rows.into_iter().filter_map(|row| match row {
                        MenuRow::Item(entry)
                            if matches!(entry.command, MenuCommand::MoveSession { .. }) =>
                        {
                            Some(*entry)
                        }
                        _ => None,
                    });
                    moves.collect()
                })
                .unwrap()
        };
        let order = |cx: &mut TestAppContext| {
            hub.read_with(cx, |hub, _| {
                hub.hosts().hosts[KEPT_HOST].session_order.clone()
            })
        };
        let ordered = |names: [&str; 3]| Some(names.map(|name| format!("session:{name}")).to_vec());

        // Asked for in the tab, "alto" has "alpha" above it and nothing below it.
        let alto = in_tab[1].clone();
        view.update(cx, |_, cx| {
            cx.emit(HostsTabEvent::SessionMenu {
                node: alto.clone(),
                position: gpui::Point::default(),
            })
        });
        cx.run_until_parked();
        let rows = moves(cx);
        assert_eq!(
            rows.iter()
                .map(|row| (row.label.as_str(), row.disabled))
                .collect::<Vec<_>>(),
            [("Move up", false), ("Move down", true)]
        );
        // "Move up" puts it before "alpha", not before "beta" as the panel would.
        let up = rows[0].command.clone();
        window
            .update(cx, |shell, _, cx| {
                shell
                    .sidebar
                    .update(cx, |sidebar, cx| sidebar.run_menu_command(up, cx))
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(order(cx), ordered(["alto", "alpha", "beta"]));
        // The menu is gone, and with it where it was asked for: the next one is the panel's.
        window
            .update(cx, |shell, _, cx| {
                let sidebar = shell.sidebar.read(cx);
                assert!(sidebar.menu.is_none());
                assert!(!sidebar.menu_outside);
                assert!(sidebar.outside_tab.is_none());
                assert!(sidebar.outside_selection.is_none());
            })
            .unwrap();

        // Asked for in the panel, the same row moves among the rows the panel lists: "alto"
        // is the first of three there now, and goes below "alpha".
        drawn(&window, cx);
        window
            .update(cx, |shell, _, cx| {
                shell.sidebar.update(cx, |sidebar, cx| {
                    let alto = listed(&sidebar.sessions)[0].clone();
                    assert_eq!(alto.label, "alto");
                    sidebar.open_session_menu(alto, gpui::Point::default(), cx);
                })
            })
            .unwrap();
        let rows = moves(cx);
        assert_eq!(
            rows.iter()
                .map(|row| (row.label.as_str(), row.disabled))
                .collect::<Vec<_>>(),
            [("Move up", true), ("Move down", false)]
        );
        let down = rows[1].command.clone();
        window
            .update(cx, |shell, _, cx| {
                shell
                    .sidebar
                    .update(cx, |sidebar, cx| sidebar.run_menu_command(down, cx))
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(order(cx), ordered(["alpha", "alto", "beta"]));
    }

    /// A host of the SSH config that keeps sessions is listed from what was remembered of it
    /// until the hosts were read, as a window is that has just opened; only then is one that
    /// is missing from them gone, and its sessions with it (`configReady` of `listRexHosts`).
    #[gpui::test]
    fn a_remembered_host_is_listed_until_the_hosts_were_read_without_it(cx: &mut TestAppContext) {
        use muxus_app::features::environments::model::EnvironmentHost;
        use muxus_app::features::rex::hosts::{Found, KeptFound};
        const GONE: &str = "ssh:gone";
        let fx = Fixture::start(|_| {});
        let window = main_window(&fx, cx);
        wait_until(cx, Duration::from_secs(20), "the list of hosts", |cx| {
            cx.run_until_parked();
            window
                .update(cx, |shell, _, _| shell.panels.catalog_loaded)
                .unwrap()
        });
        hub_holding(&window, cx, |hosts| {
            let host = EnvironmentHost {
                key: GONE.into(),
                label: "gone".into(),
                profile: Some(muxus_core::protocol::SshProfile::new("gone")),
                ..EnvironmentHost::default()
            };
            let found = KeptFound {
                rex: Found::Read(rex_with(&["work"])),
                ..KeptFound::default()
            };
            hosts.remember(&host, &found, 1_796_724_000_000);
        });
        // The hosts were read, and this one is not among them.
        assert!(listed_hosts(&window, cx).is_empty());

        // Before they were read nothing says that it is gone.
        window
            .update(cx, |shell, _, _| shell.panels.catalog_loaded = false)
            .unwrap();
        assert_eq!(listed_hosts(&window, cx), [GONE]);
    }

    /// What one window's hub writes, the hub of every other window reads again.
    #[gpui::test]
    fn a_second_window_follows_what_the_first_one_wrote_of_the_rex_hosts(cx: &mut TestAppContext) {
        use crate::ui::sidebar_menus::KeptAsk;
        let fx = Fixture::start(|_| {});
        // Watching a host logs in to it and reads it, and a host that keeps nothing is
        // forgotten again: whenever the host is read here, its Rex is found with the session.
        let _stood_in = stand_in::start();
        stand_in::with(|servers| {
            servers.keeps = Some(KeptReading {
                rex: muxus_core::rex::RexReadingResponse {
                    environment: Some(rex_with(&["work"])),
                    problem: None,
                },
                ..KeptReading::default()
            });
        });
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
    fn a_connect_starts_a_kept_session_where_new_terminals_are_set_to_be_one(
        cx: &mut TestAppContext,
    ) {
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

    /// `openLocalTerminal(undefined, { plain: true })` of the host monitor's row of this
    /// computer: the shell of this computer, though a new terminal here is a session of its
    /// Rex.
    #[gpui::test]
    fn the_host_monitor_opens_an_ordinary_terminal_of_this_computer(cx: &mut TestAppContext) {
        use muxus_app::features::environments::model::EnvironmentHost;
        use muxus_app::features::host_monitor::view::HostMonitorEvent;
        use muxus_app::features::rex::hosts::{Found, KeptFound};
        use muxus_app::features::rex::tabs::tab_server;
        use muxus_app::model::SessionProfile;
        use muxus_core::rex::SessionServer;
        use muxus_store::prefs::state::NewTerminalKind;
        let fx = Fixture::start(|_| {});
        let (window, _stood_in) = kept_window(&fx, cx);
        // Whenever this computer is read, its Rex is found again.
        stand_in::with(|servers| {
            servers.keeps = Some(KeptReading {
                rex: muxus_core::rex::RexReadingResponse {
                    environment: Some(rex_with(&[])),
                    problem: None,
                },
                ..KeptReading::default()
            });
        });
        hub_holding(&window, cx, |hosts| {
            let found = KeptFound {
                rex: Found::Read(rex_with(&[])),
                ..KeptFound::default()
            };
            hosts.remember(&EnvironmentHost::local(), &found, 1_796_724_000_000);
        });
        let front = |shell: &AppShell| {
            let id = shell.tabs.active_id.clone().expect("a tab in front");
            shell.tabs.tab(&id).cloned().expect("the tab")
        };
        let (kept, monitor) = window
            .update(cx, |shell, _, cx| {
                shell.prefs.new_terminals = NewTerminalKind::Rex;
                shell.open_local(None, cx);
                let kept = front(shell);
                shell.open_host_monitor(cx);
                (kept, front(shell).id)
            })
            .unwrap();
        assert_eq!(tab_server(&kept), Some(SessionServer::Rex));
        settle(&window, cx);
        let view = window
            .update(cx, |shell, _, _| shell.monitor_of(&monitor))
            .unwrap()
            .expect("the monitor");
        view.update(cx, |_, cx| cx.emit(HostMonitorEvent::OpenLocalTerminal));
        cx.run_until_parked();
        let opened = window.update(cx, |shell, _, _| front(shell)).unwrap();
        assert_ne!(opened.id, monitor);
        assert_ne!(opened.id, kept.id);
        assert_eq!(tab_server(&opened), None);
        assert!(
            matches!(&opened.profile, Some(SessionProfile::Local(local)) if local.environment.is_none()),
            "{:?}",
            opened.profile
        );
    }

    /// tmux in a WSL distribution (`localShellSession`): where new terminals are tmux
    /// sessions and tmux was found in the distribution, its row starts a session of that
    /// tmux through the shell that enters it, "Connect without tmux" is that shell alone,
    /// and "Open in new window" starts as the row does (`openManagedHostInNewWindow`). A
    /// host over SSH starts an ordinary session in its new window.
    #[gpui::test]
    fn a_distribution_with_tmux_opens_its_sessions_also_in_a_new_window(cx: &mut TestAppContext) {
        use muxus_app::features::environments::model::EnvironmentHost;
        use muxus_app::features::rex::hosts::{Found, KeptFound};
        use muxus_app::hosts::ManagedHost;
        use muxus_app::hosts::managed::WslHostEntry;
        use muxus_app::model::{SessionProfile, SshHostEntry};
        use muxus_core::api::AppWindowLaunch;
        use muxus_core::preferences::LocalShellProfileConfig;
        use muxus_core::tmux::TmuxEnvironment;
        use muxus_store::prefs::state::NewTerminalKind;
        let fx = Fixture::start(|_| {});
        let (window, _stood_in) = kept_window(&fx, cx);
        hub_holding(&window, cx, |hosts| {
            let tmux = KeptFound {
                tmux: Found::Read(TmuxEnvironment {
                    version: None,
                    sessions: Vec::new(),
                    unsupported: None,
                }),
                ..KeptFound::default()
            };
            hosts.remember(&EnvironmentHost::wsl("Ubuntu"), &tmux, 1_796_724_000_000);
            let build = EnvironmentHost {
                key: "ssh:build-01".into(),
                label: "build-01".into(),
                profile: Some(muxus_core::protocol::SshProfile::new("build-01")),
                ..EnvironmentHost::default()
            };
            hosts.remember(&build, &tmux, 1_796_724_000_000);
        });
        let distribution = |name: &str| {
            ManagedHost::wsl(WslHostEntry {
                name: name.into(),
                launcher: LocalShellProfileConfig {
                    id: format!("wsl:{name}"),
                    shell: "wsl.exe".into(),
                    args: vec!["-d".into(), name.into()],
                    ..Default::default()
                },
                automatic: true,
                metadata: Default::default(),
                sort_order: None,
            })
        };
        let (ubuntu, debian) = (distribution("Ubuntu"), distribution("Debian"));
        let build = ManagedHost::ssh(SshHostEntry {
            alias: "build-01".into(),
            aliases: vec!["build-01".into()],
            file: "/home/test/.ssh/config".into(),
            resolved: Default::default(),
            metadata: None,
            description: None,
            options: Default::default(),
        });
        let written = |profile: Option<&SessionProfile>| serde_json::to_value(profile).unwrap();
        let (row, plain, other, build_row, windows) = window
            .update(cx, |shell, _, cx| {
                shell.prefs.new_terminals = NewTerminalKind::Tmux;
                let profile_of = |shell: &AppShell, id: String| {
                    written(shell.tabs.tab(&id).and_then(|tab| tab.profile.as_ref()))
                };
                let row = shell.connect_host(&ubuntu, None, cx);
                let row = profile_of(shell, row);
                let plain = shell.connect_host_plain(&ubuntu, cx);
                let plain = profile_of(shell, plain);
                let other = shell.connect_host(&debian, None, cx);
                let other = profile_of(shell, other);
                let build_row = shell.connect_host(&build, None, cx);
                let build_row = profile_of(shell, build_row);
                let windows = [&ubuntu, &debian, &build].map(|host| {
                    let AppWindowLaunch::Session { profile, title, .. } =
                        shell.host_window_launch(host, cx)
                    else {
                        panic!("a session");
                    };
                    (written(Some(&profile)), title)
                });
                for tab in &mut shell.tabs.tabs {
                    tab.connect_on_mount = false;
                }
                (row, plain, other, build_row, windows)
            })
            .unwrap();
        let shell_of =
            |name: &str| json!({ "kind": "local", "shell": "wsl.exe", "args": ["-d", name] });
        let session_in = |name: &str| {
            json!({
                "kind": "local", "shell": "wsl.exe", "args": ["-d", name],
                "environment": { "kind": "tmux", "startNew": true },
            })
        };
        assert_eq!(row, session_in("Ubuntu"));
        assert_eq!(plain, shell_of("Ubuntu"));
        // Nothing keeps sessions in Debian.
        assert_eq!(other, shell_of("Debian"));
        assert_eq!(
            build_row,
            json!({
                "kind": "ssh", "target": "build-01",
                "environment": { "kind": "tmux", "startNew": true },
            })
        );
        let [ubuntu_window, debian_window, build_window] = windows;
        assert_eq!(ubuntu_window, (session_in("Ubuntu"), "Ubuntu".to_owned()));
        assert_eq!(debian_window, (shell_of("Debian"), "Local".to_owned()));
        assert_eq!(
            build_window,
            (
                json!({ "kind": "ssh", "target": "build-01" }),
                "build-01".to_owned()
            )
        );
    }

    /// A host dropped on a pane, and hosts opened several at once, open what new terminals are
    /// set to be, as a host does from its row; its files are browsed over an ordinary session.
    #[gpui::test]
    fn dropped_hosts_and_hosts_opened_together_follow_what_new_terminals_are_set_to_be(
        cx: &mut TestAppContext,
    ) {
        use crate::ui::sidebar::SidebarAction;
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
        assert!(!crate::ui::rex::connects_unattended(&tab));
        tab.restored = true;
        assert!(crate::ui::rex::connects_unattended(&tab));
        // A reconnect the person asked for is theirs, also on a restored tab.
        tab.reconnect_request = 1;
        assert!(!crate::ui::rex::connects_unattended(&tab));
        tab.reconnect_unattended = true;
        assert!(crate::ui::rex::connects_unattended(&tab));
    }

    // Where the terminal a server made beside a tab's own opens: the cases of
    // `rex-session-tabs.test.ts`, "one more terminal from a tab", in the window, whose panes
    // each have a strip or share the one strip. The hub's own tests have the rest.

    /// The window's source in these tests: the fixture's backend for what is stored, and no
    /// terminal at all. A tab's session is never started here, whatever the tab stands for,
    /// so that no test runs a program of the machine it runs on: what a server says is stood
    /// in (`crate::ui::rex::stand_in`).
    struct NoTerminals(BackendSource);

    impl DataSource for NoTerminals {
        fn load_catalog(&self) -> BoxFuture<'static, Result<muxus_app::model::Catalog, String>> {
            self.0.load_catalog()
        }

        fn open_terminal(&self, _connect: TerminalClientMessage) -> SessionLink {
            SessionLink::failed("No terminal starts in a test of kept sessions.")
        }

        fn supports(&self, profile: &TerminalProfile) -> bool {
            self.0.supports(profile)
        }

        fn load_prefs(&self) -> BoxFuture<'static, Result<Option<PrefsState>, String>> {
            self.0.load_prefs()
        }

        fn save_prefs(&self, prefs: PrefsState) -> BoxFuture<'static, Result<(), String>> {
            self.0.save_prefs(prefs)
        }

        fn backend(&self) -> Option<muxus_session::Backend> {
            self.0.backend()
        }
    }

    /// A main window on the fixture's backend that starts no terminal, with its servers
    /// stood in for as long as the test holds on to the second part.
    pub(super) fn kept_window(
        fx: &Fixture,
        cx: &mut TestAppContext,
    ) -> (WindowHandle<AppShell>, StoodIn) {
        allow_backend_threads(cx);
        let backend = fx.backend.clone();
        cx.update(|cx| {
            muxus_ui::init(muxus_ui::theme::Mode::Light, cx);
            SettingsPrefs::init(backend.clone(), Default::default(), cx);
            crate::ui::features::install(&backend, cx);
        });
        let stood_in = stand_in::start();
        let backend = fx.backend.clone();
        let window = cx.add_window(move |window, cx| {
            let mut shell = AppShell::new(
                Arc::new(NoTerminals(BackendSource::new(backend))),
                muxus_app::model::Catalog::default(),
                FolderPrefs::default(),
                Default::default(),
                window,
                cx,
            );
            shell.install_window_features(None, window, cx);
            shell
        });
        (window, stood_in)
    }

    /// A connected tab attached to the terminal `block` of the tmux session "work": on this
    /// computer, or as `user` on build-01 over a login of their own. No session is started
    /// for it.
    fn attach(shell: &mut AppShell, block: &str, user: Option<&str>) -> String {
        let environment = json!({
            "kind": "tmux", "session": "same-id", "block": block, "name": "work",
        });
        let profile = match user {
            Some(user) => json!({
                "kind": "ssh", "target": "build-01", "useConfig": true, "user": user,
                "environment": environment,
            }),
            None => json!({ "kind": "local", "environment": environment }),
        };
        let id = shell
            .tabs
            .open(serde_json::from_value(profile).unwrap(), "work");
        shell.tabs.update(
            &id,
            TabPatch {
                status: Some(TabStatus::Connected),
                conn_id: Some(user.map(|user| format!("connection-{user}"))),
                ..TabPatch::default()
            },
        );
        for tab in &mut shell.tabs.tabs {
            tab.connect_on_mount = false;
        }
        id
    }

    /// Let the window draw, which mounts the terminals of the tabs made so far, and put the
    /// tabs that [`attach`] made back to connected: a terminal that mounts without a session
    /// marks its tab as closed, once.
    fn settle(window: &WindowHandle<AppShell>, cx: &mut TestAppContext) {
        for _ in 0..2 {
            window.update(cx, |_, window, _| window.refresh()).unwrap();
            cx.run_until_parked();
        }
        window
            .update(cx, |shell, _, _| {
                let idle = shell.tabs.tabs.iter().filter(|tab| !tab.connect_on_mount);
                let idle: Vec<String> = idle.map(|tab| tab.id.clone()).collect();
                for id in idle {
                    let connected = TabPatch {
                        status: Some(TabStatus::Connected),
                        ..TabPatch::default()
                    };
                    shell.tabs.update(&id, connected);
                }
            })
            .unwrap();
        cx.run_until_parked();
    }

    fn ids(window: &WindowHandle<AppShell>, cx: &mut TestAppContext) -> Vec<String> {
        cx.run_until_parked();
        window
            .update(cx, |shell, _, _| {
                shell.tabs.tabs.iter().map(|tab| tab.id.clone()).collect()
            })
            .unwrap()
    }

    /// The session and the terminal a tab is attached to, and the pane the tab is in.
    fn kept_of(
        window: &WindowHandle<AppShell>,
        id: &str,
        cx: &mut TestAppContext,
    ) -> (String, String, String) {
        window
            .update(cx, |shell, _, _| {
                let tab = shell.tabs.tab(id).expect("the tab");
                let kept = kept_session(tab.profile.as_ref()).expect("a kept terminal");
                (
                    kept.session.unwrap_or_default(),
                    kept.block.unwrap_or_default(),
                    tab.pane_id.clone(),
                )
            })
            .unwrap()
    }

    /// The toast on screen, which is taken down.
    fn said(window: &WindowHandle<AppShell>, cx: &mut TestAppContext) -> Option<(Status, String)> {
        cx.run_until_parked();
        window
            .update(cx, |shell, _, _| {
                let toast = shell.toast.take();
                toast.map(|toast| (toast.status, toast.message.to_string()))
            })
            .unwrap()
    }

    /// The server made the terminal `block` in the session.
    fn made(block: &str) -> KeptActionResponse {
        KeptActionResponse::done(Some(KeptMade {
            session: "same-id".into(),
            block: Some(block.into()),
            name: None,
        }))
    }

    fn refused(output: &str) -> KeptActionResponse {
        KeptActionResponse {
            ok: false,
            output: output.into(),
            made: None,
        }
    }

    fn answers(given: impl IntoIterator<Item = KeptActionResponse>) {
        stand_in::with(|servers| servers.answers.extend(given));
    }

    /// What the servers were asked since the last look: over which login, and the request
    /// as it is sent.
    fn requests() -> Vec<(EnvironmentSource, Value)> {
        let asked = stand_in::with(|servers| std::mem::take(&mut servers.asked));
        let wire = |action| match action {
            KeptAction::Tmux(action) => action.to_wire(),
            KeptAction::Rex(action) => serde_json::to_value(action).expect("json"),
        };
        asked
            .into_iter()
            .map(|(source, action)| (source, wire(action)))
            .collect()
    }

    fn over(user: &str) -> EnvironmentSource {
        EnvironmentSource::ssh(format!("connection-{user}"))
    }

    // Closing and ending through the window: the cases of `rex-session-flows.test.ts` as
    // the × of a tab, the × of a pane's heading, the rows of the menus and the keys of the
    // question reach them. The hub's own tests have every branch of what an answer does.

    /// A few frames: the question that waits is drawn in one, what its answer changed in
    /// the next.
    fn drawn(window: &WindowHandle<AppShell>, cx: &mut TestAppContext) {
        for _ in 0..3 {
            window.update(cx, |_, window, _| window.refresh()).unwrap();
            cx.run_until_parked();
        }
    }

    fn painted(
        window: &WindowHandle<AppShell>,
        selector: impl Into<String>,
        cx: &mut TestAppContext,
    ) -> Option<PxBounds> {
        let selector: &'static str = Box::leak(selector.into().into_boxed_str());
        gpui::VisualTestContext::from_window((*window).into(), cx).debug_bounds(selector)
    }

    /// A click on what is painted under `selector`.
    fn click(
        window: &WindowHandle<AppShell>,
        selector: impl Into<String>,
        cx: &mut TestAppContext,
    ) {
        let selector = selector.into();
        let Some(bounds) = painted(window, selector.clone(), cx) else {
            panic!("{selector} is not on screen");
        };
        click_at(window, bounds.center(), cx);
    }

    fn click_at(
        window: &WindowHandle<AppShell>,
        at: gpui::Point<gpui::Pixels>,
        cx: &mut TestAppContext,
    ) {
        gpui::VisualTestContext::from_window((*window).into(), cx)
            .simulate_click(at, gpui::Modifiers::none());
        drawn(window, cx);
    }

    fn press(window: &WindowHandle<AppShell>, keys: &str, cx: &mut TestAppContext) {
        cx.simulate_keystrokes((*window).into(), keys);
        drawn(window, cx);
    }

    /// The × of a tab in its row of tabs: the button at the tab's end.
    fn press_strip_close(window: &WindowHandle<AppShell>, id: &str, cx: &mut TestAppContext) {
        let tab = tab_bounds(window, id, cx);
        let at = gpui::point(tab.right() - gpui::px(15.), tab.center().y);
        click_at(window, at, cx);
    }

    /// The question of the hub that is on screen.
    fn question(window: &WindowHandle<AppShell>, cx: &mut TestAppContext) -> Option<RexQuestion> {
        window
            .update(cx, |shell, _, cx| shell.rex_question_shown(cx))
            .unwrap()
    }

    fn set_close(
        window: &WindowHandle<AppShell>,
        action: KeptTabCloseAction,
        confirm: bool,
        cx: &mut TestAppContext,
    ) {
        window
            .update(cx, |shell, _, _| {
                shell.prefs.kept_tab_close_action = action;
                shell.prefs.confirm_rex_end = confirm;
            })
            .unwrap();
    }

    fn close_terminal(block: &str) -> Value {
        json!({ "kind": "tmux", "action": "close-terminal", "session": "same-id", "block": block })
    }

    /// "offers detach on × even with end confirmations disabled" and "ends only the selected
    /// terminal over the exact SSH login": the × of a tab in the row of tabs and the × of a
    /// pane's heading ask the same question, which is drawn; Escape keeps the tab, Enter is
    /// Detach, the button in focus, and "End terminal" ends that terminal and no other.
    #[gpui::test]
    fn the_close_buttons_of_a_kept_tab_ask_and_the_keys_answer(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let (window, _stood_in) = kept_window(&fx, cx);
        cx.simulate_window_resize(window.into(), gpui::size(gpui::px(1200.), gpui::px(800.)));
        set_close(&window, KeptTabCloseAction::Ask, false, cx);
        let (first, second) = window
            .update(cx, |shell, _, cx| {
                let tabs = (attach(shell, "1", None), attach(shell, "2", None));
                shell.tabs_changed(cx);
                tabs
            })
            .unwrap();
        settle(&window, cx);
        requests();

        press_strip_close(&window, &second, cx);
        let Some(RexQuestion::Close(asked)) = question(&window, cx) else {
            panic!("the choice between detaching and ending");
        };
        assert_eq!(asked.title, "Close “Terminal 2”?");
        assert_eq!(asked.session, "tmux session “work” on this computer");
        for control in ["rex-close-detach", "rex-close-end", "rex-close-cancel"] {
            assert!(painted(&window, control, cx).is_some(), "{control}");
        }
        press(&window, "escape", cx);
        assert_eq!(question(&window, cx), None);
        assert!(painted(&window, "rex-close-detach", cx).is_none());
        assert_eq!(ids(&window, cx), [first.clone(), second.clone()]);

        // Detached: the tab closes, and the server hears nothing.
        press_strip_close(&window, &second, cx);
        assert!(question(&window, cx).is_some());
        press(&window, "enter", cx);
        assert_eq!(ids(&window, cx), std::slice::from_ref(&first));
        assert!(requests().is_empty());

        // Two terminals of alice's login side by side, and the same terminal over bob's.
        let (bob, alice, beside) = window
            .update(cx, |shell, _, cx| {
                shell.tabs.close(&first);
                let bob = attach(shell, "1", Some("bob"));
                let alice = attach(shell, "1", Some("alice"));
                let beside = attach(shell, "2", Some("alice"));
                shell
                    .tabs
                    .show_beside(&beside, PaneDirection::Right, Some(&alice), None);
                shell.tabs_changed(cx);
                (bob, alice, beside)
            })
            .unwrap();
        settle(&window, cx);
        requests();
        click(&window, format!("pane-close-{alice}"), cx);
        let Some(RexQuestion::Close(asked)) = question(&window, cx) else {
            panic!("the choice between detaching and ending");
        };
        assert!(
            asked.session.ends_with("“work” on build-01"),
            "{}",
            asked.session
        );
        assert!(requests().is_empty());
        // Choosing End here already confirms it: no second question.
        answers([KeptActionResponse::done(None)]);
        click(&window, "rex-close-end", cx);
        assert_eq!(question(&window, cx), None);
        assert_eq!(requests(), [(over("alice"), close_terminal("1"))]);
        assert_eq!(ids(&window, cx), [bob, beside]);
    }

    fn menu_items(rows: &[TabMenuRow]) -> Vec<TabMenuItem> {
        let mut items = Vec::new();
        for row in rows {
            match row {
                TabMenuRow::Item(item) => items.push(item.clone()),
                TabMenuRow::Submenu { rows, .. } => items.extend(menu_items(rows)),
                _ => {}
            }
        }
        items
    }

    /// The row called `label` of a tab's menu as the window would open it now, chosen.
    fn choose_of_tab_menu(
        window: &WindowHandle<AppShell>,
        tab: &str,
        label: &str,
        cx: &mut TestAppContext,
    ) {
        window
            .update(cx, |shell, window, cx| {
                let facts = shell.tab_menu_facts(tab, cx);
                let rows = tab_menu(&shell.tabs, tab, &facts);
                let items = menu_items(&rows);
                let Some(item) = items.iter().find(|item| item.label == label) else {
                    let labels: Vec<&str> = items.iter().map(|item| item.label.as_str()).collect();
                    panic!("no row {label} among {labels:?}");
                };
                assert!(!item.disabled, "{label}");
                shell.run_tab_menu_action(tab, item.action.clone(), window, cx);
            })
            .unwrap();
        drawn(window, cx);
    }

    /// "detaches immediately when selected in settings and still offers an explicit End from
    /// the menu", "keeps the normal terminal confirmation separate from one-click detach" and
    /// "respects confirmation settings, a changed connection and server refusal when × means
    /// End", from the × of the row of tabs and the rows of the tab's menu.
    #[gpui::test]
    fn the_close_button_does_what_it_is_set_to_and_the_menu_still_ends(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let (window, _stood_in) = kept_window(&fx, cx);
        cx.simulate_window_resize(window.into(), gpui::size(gpui::px(1200.), gpui::px(800.)));
        set_close(&window, KeptTabCloseAction::Detach, true, cx);
        let (plain, other, tab) = window
            .update(cx, |shell, _, cx| {
                let plain = shell.tabs.open(
                    serde_json::from_value(json!({ "kind": "local" })).unwrap(),
                    "zsh",
                );
                let connected = TabPatch {
                    status: Some(TabStatus::Connected),
                    ..TabPatch::default()
                };
                shell.tabs.update(&plain, connected);
                let tabs = (plain, attach(shell, "2", None), attach(shell, "1", None));
                shell.tabs_changed(cx);
                tabs
            })
            .unwrap();
        settle(&window, cx);
        requests();
        // Set to detach: the × asks nothing, and the server hears nothing.
        press_strip_close(&window, &tab, cx);
        assert_eq!(question(&window, cx), None);
        assert_eq!(ids(&window, cx), [plain.clone(), other.clone()]);
        assert!(requests().is_empty());

        // "End terminal…" of the tab's menu asks first, and Escape keeps the terminal.
        choose_of_tab_menu(&window, &other, "End terminal…", cx);
        let Some(RexQuestion::End(asked)) = question(&window, cx) else {
            panic!("the question before a terminal ends");
        };
        assert_eq!(asked.title, "End terminal “Terminal”?");
        assert_eq!(
            asked.description,
            "This stops the program in this terminal of the tmux session “work” on this computer for everyone. Other terminals keep running."
        );
        assert_eq!(asked.confirm_label, "End terminal");
        assert_eq!(asked.checkbox, "Don’t ask again");
        assert!(asked.destructive && asked.compact);
        for control in ["rex-end-confirm", "rex-end-cancel", "rex-end-check"] {
            assert!(painted(&window, control, cx).is_some(), "{control}");
        }
        press(&window, "escape", cx);
        assert_eq!(question(&window, cx), None);
        assert_eq!(ids(&window, cx).len(), 2);
        assert!(requests().is_empty());

        // A shell that is no kept terminal keeps the window's own question.
        window
            .update(cx, |shell, _, cx| {
                shell.tabs.activate(&plain);
                shell.tabs_changed(cx);
            })
            .unwrap();
        drawn(&window, cx);
        press_strip_close(&window, &plain, cx);
        assert_eq!(question(&window, cx), None);
        let own = window
            .update(cx, |shell, _, cx| {
                let (dialog, _) = shell.confirm.as_ref().expect("the window's question");
                let title = dialog.read(cx).request.title.clone();
                dialog.clone().update(cx, |_, cx| {
                    cx.emit(crate::ui::confirm::ConfirmEvent::Cancelled)
                });
                title
            })
            .unwrap();
        assert_eq!(own, "Close this tab?");
        drawn(&window, cx);
        assert_eq!(ids(&window, cx).len(), 2);

        // Set to end, with the question: the × asks it, and Enter ends the terminal.
        set_close(&window, KeptTabCloseAction::End, true, cx);
        window
            .update(cx, |shell, _, cx| {
                shell.tabs.activate(&other);
                shell.tabs_changed(cx);
            })
            .unwrap();
        drawn(&window, cx);
        press_strip_close(&window, &other, cx);
        let Some(RexQuestion::End(asked)) = question(&window, cx) else {
            panic!("the question before a terminal ends");
        };
        assert_eq!(asked.confirm_label, "End terminal");
        press(&window, "escape", cx);
        assert_eq!(ids(&window, cx).len(), 2);
        // The terminal ended by itself while the question was open: the server is asked
        // nothing, and the window says that the tab changed.
        press_strip_close(&window, &other, cx);
        window
            .update(cx, |shell, _, _| {
                let closed = TabPatch {
                    status: Some(TabStatus::Closed),
                    ..TabPatch::default()
                };
                shell.tabs.update(&other, closed);
            })
            .unwrap();
        press(&window, "enter", cx);
        let (status, _) = said(&window, cx).expect("what happened is said");
        assert_eq!(status, Status::Warning);
        assert!(requests().is_empty());
        assert_eq!(ids(&window, cx), [plain.clone(), other.clone()]);

        // Without the question, and a server that refuses: the tab stays, and why is said.
        set_close(&window, KeptTabCloseAction::End, false, cx);
        let live = window
            .update(cx, |shell, _, cx| {
                shell.tabs.close(&other);
                let live = attach(shell, "1", None);
                shell.tabs_changed(cx);
                live
            })
            .unwrap();
        settle(&window, cx);
        answers([refused("session not found")]);
        press_strip_close(&window, &live, cx);
        assert_eq!(question(&window, cx), None);
        assert_eq!(
            said(&window, cx),
            Some((Status::Error, "session not found".to_owned()))
        );
        assert_eq!(
            requests(),
            [(EnvironmentSource::Local, close_terminal("1"))]
        );
        assert_eq!(ids(&window, cx), [plain.clone(), live.clone()]);
        // The server ends it: the tab goes.
        answers([KeptActionResponse::done(None)]);
        press_strip_close(&window, &live, cx);
        assert_eq!(ids(&window, cx), [plain]);
    }

    /// "ends a whole group over the selected login only" and "leaves the group open on
    /// cancel, changed login or server refusal": what "End session…" of a group's menu asks
    /// (`askEndGroupSession`), drawn and answered, with the box that stops the question;
    /// and "Detach all 2 tabs in this session" of a tab's menu, which the server never hears
    /// of.
    #[gpui::test]
    fn a_group_ends_its_session_for_one_login_or_only_detaches(cx: &mut TestAppContext) {
        use muxus_app::features::rex::RexPrefs;
        use muxus_app::features::rex::actions::ask_end_group_session;
        let fx = Fixture::start(|_| {});
        let (window, _stood_in) = kept_window(&fx, cx);
        cx.simulate_window_resize(window.into(), gpui::size(gpui::px(1200.), gpui::px(800.)));
        set_close(&window, KeptTabCloseAction::Ask, true, cx);
        let (other_login, other_session, selected, sibling) = window
            .update(cx, |shell, _, cx| {
                let other_login = attach(shell, "1", Some("bob"));
                let other_session = attach(shell, "3", Some("alice"));
                shell
                    .tabs
                    .set_rex_terminal(&other_session, "other", "3", None);
                let selected = attach(shell, "1", Some("alice"));
                let sibling = attach(shell, "2", Some("alice"));
                shell.tabs_changed(cx);
                (other_login, other_session, selected, sibling)
            })
            .unwrap();
        settle(&window, cx);
        requests();
        // The row of the group's menu: the hub is asked, which asks the person first.
        let end = |cx: &mut TestAppContext| {
            window
                .update(cx, |shell, _, cx| {
                    let tab = shell.tabs.tab(&selected).cloned().expect("the tab");
                    let prefs = RexPrefs::from(&shell.prefs);
                    shell.rex_asked(ask_end_group_session(&tab, &prefs), cx);
                })
                .unwrap();
            drawn(&window, cx);
        };
        end(cx);
        let Some(RexQuestion::End(asked)) = question(&window, cx) else {
            panic!("the question before a session ends");
        };
        assert_eq!(asked.title, "End tmux session “work”?");
        assert_eq!(
            asked.description,
            "All terminals in this session on alice@build-01 will stop for everyone."
        );
        assert_eq!(asked.confirm_label, "End session");
        assert!(requests().is_empty());
        // Escape: the group stays open.
        press(&window, "escape", cx);
        assert_eq!(ids(&window, cx).len(), 4);
        assert!(requests().is_empty());

        // A server that refuses: the group stays, and why is said.
        end(cx);
        answers([refused("session not found")]);
        press(&window, "enter", cx);
        assert_eq!(
            said(&window, cx),
            Some((Status::Error, "session not found".to_owned()))
        );
        let wire = json!({ "kind": "tmux", "action": "end-session", "session": "same-id" });
        assert_eq!(requests(), [(over("alice"), wire.clone())]);
        assert_eq!(ids(&window, cx).len(), 4);

        // Yes, with the box ticked: the session ends for the tabs of that login, and the
        // setting stops the question.
        end(cx);
        click(&window, "rex-end-check", cx);
        answers([KeptActionResponse::done(None)]);
        click(&window, "rex-end-confirm", cx);
        assert_eq!(requests(), [(over("alice"), wire)]);
        assert_eq!(
            ids(&window, cx),
            [other_login.clone(), other_session.clone()]
        );
        let confirm = window
            .update(cx, |shell, _, _| shell.prefs.confirm_rex_end)
            .unwrap();
        assert!(!confirm);
        let _ = sibling;

        // "Detach all tabs in this session": the tabs of the session close, in this window
        // only; nothing is asked of the server and nothing ends.
        let (first, second) = window
            .update(cx, |shell, _, cx| {
                let tabs = (
                    attach(shell, "1", Some("alice")),
                    attach(shell, "2", Some("alice")),
                );
                shell.tabs_changed(cx);
                tabs
            })
            .unwrap();
        settle(&window, cx);
        requests();
        choose_of_tab_menu(&window, &first, "Detach all 2 tabs in this session", cx);
        assert_eq!(question(&window, cx), None);
        assert_eq!(ids(&window, cx), [other_login, other_session]);
        assert!(requests().is_empty());
        let _ = second;
    }

    /// The menu of a row's + where new terminals are asked for (`NewOnHost.tsx`): its rows,
    /// the ordinary terminal its first row opens, and "New tmux session…", which asks for a
    /// name in the hub's dialog and has tmux start the session under it.
    #[gpui::test]
    fn the_menu_of_a_rows_plus_opens_a_terminal_or_asks_for_a_sessions_name(
        cx: &mut TestAppContext,
    ) {
        use muxus_app::features::environments::model::EnvironmentHost;
        use muxus_app::features::hosts_tab::model::NewOnHost;
        use muxus_app::features::rex::hosts::{Found, KeptFound};
        use muxus_core::rex::SessionServer;
        use muxus_core::tmux::TmuxEnvironment;
        use muxus_store::prefs::state::NewTerminalKind;

        use crate::ui::sidebar::{SidebarAction, SidebarEvent};
        use crate::ui::sidebar_menus::{
            KeptAsk, MenuCommand, MenuRow, NewOn, SidebarMenu, new_on_host_rows,
        };
        let fx = Fixture::start(|_| {});
        let (window, _stood_in) = kept_window(&fx, cx);
        cx.simulate_window_resize(window.into(), gpui::size(gpui::px(1200.), gpui::px(800.)));
        let tmux = TmuxEnvironment {
            version: None,
            sessions: Vec::new(),
            unsupported: None,
        };
        // Whenever this computer is read, its tmux is found again.
        stand_in::with(|servers| {
            servers.keeps = Some(KeptReading {
                tmux: muxus_core::tmux::TmuxReadingResponse {
                    environment: Some(tmux.clone()),
                    ..Default::default()
                },
                ..KeptReading::default()
            });
        });
        hub_holding(&window, cx, |hosts| {
            let found = KeptFound {
                tmux: Found::Read(tmux),
                ..KeptFound::default()
            };
            hosts.remember(&EnvironmentHost::local(), &found, 1_796_724_000_000);
        });
        window
            .update(cx, |shell, _, _| {
                shell.prefs.new_terminals = NewTerminalKind::Ask
            })
            .unwrap();
        let rows = new_on_host_rows(&NewOn::Local, &[SessionServer::Rex, SessionServer::Tmux]);
        let rows: Vec<(String, SidebarAction)> = rows
            .iter()
            .map(|row| {
                let MenuRow::Item(entry) = row else {
                    panic!("a row");
                };
                let MenuCommand::Emit(SidebarEvent::Action(action)) = &entry.command else {
                    panic!("a row that asks the window");
                };
                (entry.label.to_string(), action.clone())
            })
            .collect();
        let labels: Vec<&str> = rows.iter().map(|(label, _)| label.as_str()).collect();
        assert_eq!(
            labels,
            ["New terminal", "New Rex session…", "New tmux session…"]
        );
        let run = |action: &SidebarAction, cx: &mut TestAppContext| {
            window
                .update(cx, |shell, window, cx| {
                    shell.on_sidebar_action(action, window, cx)
                })
                .unwrap();
            drawn(&window, cx);
        };
        // The ordinary terminal: the shell of this computer.
        run(&rows[0].1, cx);
        let plain = window
            .update(cx, |shell, _, _| {
                let tab = shell.tabs.tabs.last().expect("a tab");
                kept_session(tab.profile.as_ref())
            })
            .unwrap();
        assert_eq!(plain, None);
        // This computer keeps nothing yet and is listed nowhere: the + of its row still
        // offers a first session of what was found on it.
        let plus = window
            .update(cx, |shell, _, cx| {
                let sidebar = shell.sidebar.read(cx);
                assert!(sidebar.feed.listings.is_empty());
                sidebar.new_on_host_of(&NewOn::Local, None, NewTerminalKind::Ask)
            })
            .unwrap();
        assert_eq!(
            plus,
            NewOnHost::Ask {
                label: "New terminal or tmux session".into(),
                servers: vec![SessionServer::Tmux],
            }
        );
        // The button takes no room until its row is hovered. Its menu opens under the button's
        // left corner, where the client puts it, and not where the pointer happened to be.
        let selector = "row-action-local-terminal-new";
        let folded = painted(&window, selector, cx).expect("the + of the row");
        let over = gpui::point(folded.origin.x - gpui::px(40.), folded.center().y);
        gpui::VisualTestContext::from_window(window.into(), cx).simulate_mouse_move(
            over,
            None,
            gpui::Modifiers::none(),
        );
        drawn(&window, cx);
        let button = painted(&window, selector, cx).expect("the + of the row");
        assert!(button.size.width > gpui::px(0.), "{button:?}");
        let pressed = gpui::point(button.right() - gpui::px(2.), button.top() + gpui::px(2.));
        click_at(&window, pressed, cx);
        let menu = window
            .update(cx, |shell, _, cx| shell.sidebar.read(cx).menu.clone())
            .unwrap();
        let Some(SidebarMenu::NewOnHost {
            position, servers, ..
        }) = menu
        else {
            panic!("the menu of the +");
        };
        assert_eq!(position, button.bottom_left());
        assert_eq!(servers, [SessionServer::Tmux]);
        window
            .update(cx, |shell, _, cx| {
                shell.sidebar.update(cx, |sidebar, cx| {
                    sidebar.menu = None;
                    cx.notify();
                })
            })
            .unwrap();
        drawn(&window, cx);
        assert!(matches!(
            &rows[2].1,
            SidebarAction::KeptSessions { key, ask: KeptAsk::NewSession(SessionServer::Tmux) }
                if key == "local"
        ));

        // "New tmux session…" asks for the name; Escape asks nothing of tmux.
        requests();
        run(&rows[2].1, cx);
        let Some(RexQuestion::Name(asked)) = question(&window, cx) else {
            panic!("the question for a name");
        };
        assert_eq!(asked.title, "New tmux session");
        assert_eq!(asked.server, SessionServer::Tmux);
        press(&window, "escape", cx);
        assert_eq!(question(&window, cx), None);
        assert!(requests().is_empty());
        // A name and Enter: tmux starts the session under it, and its terminal opens.
        run(&rows[2].1, cx);
        answers([made("9")]);
        cx.simulate_input(window.into(), "lab");
        press(&window, "enter", cx);
        assert_eq!(question(&window, cx), None);
        let wire = json!({ "kind": "tmux", "action": "new-session", "name": "lab" });
        assert_eq!(requests(), [(EnvironmentSource::Local, wire)]);
        let open = ids(&window, cx);
        let (session, block, _) = kept_of(&window, open.last().expect("a tab"), cx);
        assert_eq!((session.as_str(), block.as_str()), ("same-id", "9"));
    }

    /// "does not end or detach a replacement block while the dialog is open": the question
    /// was asked of one terminal, and the tab is attached to another by the time it is
    /// answered. Neither answer is carried out, and the window says why.
    #[gpui::test]
    fn a_terminal_replaced_while_its_question_was_open_is_left(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let (window, _stood_in) = kept_window(&fx, cx);
        cx.simulate_window_resize(window.into(), gpui::size(gpui::px(1200.), gpui::px(800.)));
        let tab = window
            .update(cx, |shell, _, cx| {
                let tab = attach(shell, "1", None);
                shell.tabs_changed(cx);
                tab
            })
            .unwrap();
        settle(&window, cx);
        for end in [true, false] {
            press_strip_close(&window, &tab, cx);
            assert!(matches!(question(&window, cx), Some(RexQuestion::Close(_))));
            window
                .update(cx, |shell, _, _| {
                    let block = if end { "2" } else { "3" };
                    shell.tabs.set_rex_terminal(&tab, "same-id", block, None)
                })
                .unwrap();
            if end {
                click(&window, "rex-close-end", cx);
            } else {
                press(&window, "enter", cx);
            }
            let told = said(&window, cx).expect("why nothing was done");
            assert_eq!(told.0, Status::Warning, "{told:?}");
            assert_eq!(question(&window, cx), None);
            assert_eq!(ids(&window, cx), std::slice::from_ref(&tab));
        }
        assert!(requests().is_empty());
    }

    /// What a host's menu asks of the hub through the window (`HostMenu.tsx`): "Look for Rex
    /// and tmux sessions" says what was found when there is nothing to list ("says that this
    /// computer has neither Rex nor tmux, and lists nothing") and lists the host when there
    /// is, taking it out of the sidebar and watching it are kept with the host, and "Connect
    /// in tmux session" opens a tab straight into the server's first session.
    #[gpui::test]
    fn a_hosts_menu_looks_for_sessions_hides_them_and_connects(cx: &mut TestAppContext) {
        use muxus_core::rex::SessionServer;
        use muxus_core::tmux::{TmuxEnvironment, TmuxReadingResponse, TmuxSession};

        use crate::ui::sidebar_menus::KeptAsk;
        let fx = Fixture::start(|_| {});
        let (window, _stood_in) = kept_window(&fx, cx);
        let hub = hub_holding(&window, cx, |_| {});
        let keeps = |sessions: Option<Vec<TmuxSession>>| {
            let environment = sessions.map(|sessions| TmuxEnvironment {
                version: None,
                sessions,
                unsupported: None,
            });
            stand_in::with(|servers| {
                servers.keeps = Some(KeptReading {
                    tmux: TmuxReadingResponse {
                        environment,
                        ..Default::default()
                    },
                    ..KeptReading::default()
                });
            });
        };
        let ask = |ask: KeptAsk, cx: &mut TestAppContext| {
            window
                .update(cx, |shell, _, cx| shell.on_kept_ask("local", ask, cx))
                .unwrap();
            said(&window, cx)
        };
        keeps(None);
        let neither = "Neither Rex nor tmux is installed on this computer.";
        assert_eq!(
            ask(KeptAsk::Look, cx),
            Some((Status::Info, neither.to_owned()))
        );
        keeps(Some(Vec::new()));
        let none = "tmux keeps no session on this computer, and Rex is not installed there.";
        assert_eq!(
            ask(KeptAsk::Look, cx),
            Some((Status::Info, none.to_owned()))
        );
        let deploy: TmuxSession = serde_json::from_value(json!({
            "id": "$0", "label": "deploy", "server": "tmux",
            "windows": [{
                "id": "@0", "label": "w",
                "terminals": [{ "id": "%0", "label": "shell" }],
                "layout": { "terminal": "%0" },
            }],
        }))
        .expect("a session");
        keeps(Some(vec![deploy]));
        assert_eq!(ask(KeptAsk::Look, cx), None);
        let flags = |cx: &mut TestAppContext| {
            hub.read_with(cx, |hub, _| {
                let record = hub.hosts().hosts.get("local").expect("a record");
                let labels = record.sessions.iter().map(|session| session.label.clone());
                (
                    labels.collect::<Vec<_>>(),
                    record.hidden == Some(true),
                    record.monitor_sessions == Some(true),
                )
            })
        };
        assert_eq!(flags(cx), (vec!["deploy".to_owned()], false, false));
        ask(KeptAsk::Hide(true), cx);
        ask(KeptAsk::Monitor(true), cx);
        let (_, hidden, watched) = flags(cx);
        assert!(hidden && watched);
        // Looking again brings the host back into the lists.
        assert_eq!(ask(KeptAsk::Look, cx), None);
        ask(KeptAsk::Monitor(false), cx);
        assert_eq!(flags(cx), (vec!["deploy".to_owned()], false, false));

        // "Connect in tmux session": a tab straight into the server's first session.
        requests();
        ask(KeptAsk::Connect(SessionServer::Tmux), cx);
        let straight = window
            .update(cx, |shell, _, _| {
                let tab = shell.tabs.tabs.last().expect("a tab");
                let kept = kept_session(tab.profile.as_ref()).expect("a kept terminal");
                (tab.title.clone(), kept.kind, kept.session, kept.block)
            })
            .unwrap();
        assert_eq!(
            straight,
            ("tmux".to_owned(), SessionServer::Tmux, None, None)
        );
        assert!(requests().is_empty());
    }

    /// tmux inside a WSL distribution (`environmentSource`, `refreshRex` and the WSL effect
    /// of `useEnvironmentDiscovery`): what it keeps is read through WSL once the window lists
    /// the distribution as running, a stopped one is not started to look into it, and what
    /// the row's menu asks goes to the tmux inside the distribution, whose terminal opens in
    /// the shell that enters it.
    #[gpui::test]
    fn tmux_in_a_distribution_is_read_while_it_runs_and_asked_through_wsl(cx: &mut TestAppContext) {
        use muxus_app::features::wsl::WslFeed;
        use muxus_app::model::SessionProfile;
        use muxus_core::api::WslDistribution;
        use muxus_core::rex::SessionServer;
        use muxus_core::tmux::{TmuxEnvironment, TmuxSession};

        use crate::ui::sidebar_menus::KeptAsk;
        let fx = Fixture::start(|_| {});
        let (window, _stood_in) = kept_window(&fx, cx);
        cx.simulate_window_resize(window.into(), gpui::size(gpui::px(1200.), gpui::px(800.)));
        let deploy: TmuxSession = serde_json::from_value(json!({
            "id": "$0", "label": "deploy", "server": "tmux",
            "windows": [{
                "id": "@0", "label": "w",
                "terminals": [{ "id": "%0", "label": "shell" }],
                "layout": { "terminal": "%0" },
            }],
        }))
        .expect("a session");
        stand_in::with(|servers| {
            servers.keeps = Some(KeptReading {
                tmux: muxus_core::tmux::TmuxReadingResponse {
                    environment: Some(TmuxEnvironment {
                        version: None,
                        sessions: vec![deploy],
                        unsupported: None,
                    }),
                    ..Default::default()
                },
                ..KeptReading::default()
            });
        });
        hub_holding(&window, cx, |_| {});
        let listed = [("Ubuntu", true), ("Debian", false)].map(|(name, running)| WslDistribution {
            name: name.to_owned(),
            is_default: false,
            running: Some(running),
            kept: None,
            sessions: None,
            icon: None,
        });
        window
            .update(cx, |shell, _, cx| {
                shell.prefs.discover_environments = false;
                let listed = listed.to_vec();
                match WslFeed::global(cx) {
                    Some(feed) => feed.update(cx, |feed, cx| feed.publish(listed, cx)),
                    None => {
                        shell
                            .sidebar
                            .update(cx, |sidebar, cx| sidebar.set_wsl_distributions(listed, cx));
                        shell.follow_wsl(cx);
                    }
                }
            })
            .unwrap();
        let ubuntu = EnvironmentSource::wsl("Ubuntu");
        wait_until(
            cx,
            Duration::from_secs(10),
            "the distribution is read",
            |cx| {
                drawn(&window, cx);
                stand_in::with(|servers| servers.read.contains(&ubuntu))
            },
        );
        let read = stand_in::with(|servers| servers.read.clone());
        assert!(
            read.iter()
                .all(|source| *source != EnvironmentSource::wsl("Debian")),
            "{read:?}"
        );
        // What was read is listed beneath the distribution's row.
        let beneath = |cx: &mut TestAppContext| {
            window
                .update(cx, |shell, _, cx| {
                    let (listings, _) = shell.kept_listings(cx);
                    listings
                        .iter()
                        .map(|listing| {
                            let sessions = listing.record.tmux_sessions();
                            let labels = sessions.iter().map(|session| session.label.clone());
                            (listing.host.key.clone(), labels.collect::<Vec<_>>())
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap()
        };
        let deploy = [("wsl:ubuntu".to_owned(), vec!["deploy".to_owned()])];
        wait_until(cx, Duration::from_secs(10), "its session is listed", |cx| {
            drawn(&window, cx);
            beneath(cx) == deploy
        });

        // "New tmux session…" of the distribution's row.
        requests();
        window
            .update(cx, |shell, _, cx| {
                shell.on_kept_ask("wsl:ubuntu", KeptAsk::NewSession(SessionServer::Tmux), cx)
            })
            .unwrap();
        drawn(&window, cx);
        let Some(RexQuestion::Name(asked)) = question(&window, cx) else {
            panic!("the question for a name");
        };
        assert_eq!(asked.title, "New tmux session");
        answers([made("%3")]);
        cx.simulate_input(window.into(), "lab");
        press(&window, "enter", cx);
        let wire = json!({ "kind": "tmux", "action": "new-session", "name": "lab" });
        assert_eq!(requests(), [(ubuntu, wire)]);
        let opened = window
            .update(cx, |shell, _, _| {
                let tab = shell.tabs.tabs.last().expect("a tab");
                let Some(SessionProfile::Local(local)) = &tab.profile else {
                    panic!("a shell of this computer: {:?}", tab.profile);
                };
                let kept = kept_session(tab.profile.as_ref()).expect("a kept terminal");
                (
                    local.shell.clone(),
                    local.args.clone(),
                    kept.kind,
                    kept.block,
                )
            })
            .unwrap();
        let entered = vec!["-d".to_owned(), "Ubuntu".to_owned()];
        assert_eq!(
            opened,
            (
                Some("wsl.exe".into()),
                Some(entered),
                SessionServer::Tmux,
                Some("%3".into())
            )
        );
    }

    /// A test of the window starts and asks no server of whoever sits at the machine.
    /// Programs called `tmux` and `rex` stand first on the PATH of this test's backend and
    /// write every call down. With nothing stood in for the servers, the window reads this
    /// computer and ends a terminal: tmux is asked on sockets under the sandbox's own home
    /// and nowhere else, no `rex` of the PATH is run, and no terminal is started.
    #[cfg(unix)]
    #[gpui::test]
    fn a_test_of_the_window_reaches_no_real_server(cx: &mut TestAppContext) {
        use std::os::unix::fs::PermissionsExt;

        use muxus_app::features::environments::model::EnvironmentHost;
        use muxus_core::rex::SessionServer;
        let fx = Fixture::start_adjusted(
            |_| {},
            |spec| spec,
            |options, scratch| {
                let guard = scratch.join("guard");
                std::fs::create_dir_all(&guard).unwrap();
                let log = guard.join("calls");
                for (program, exit) in [("tmux", 1), ("rex", 127)] {
                    let script = format!(
                        "#!/bin/sh\nprintf '%s\\t%s\\t%s\\n' {program} \"${{TMUX_TMPDIR:-}}\" \"$*\" >> '{}'\nexit {exit}\n",
                        log.display()
                    );
                    let path = guard.join(program);
                    std::fs::write(&path, script).unwrap();
                    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
                        .unwrap();
                }
                let environment = options.local_environment.as_mut();
                let vars = &mut environment.expect("a sandbox has its environment").vars;
                let path = vars.get("PATH").cloned().unwrap_or_default();
                vars.insert("PATH".into(), format!("{}:{path}", guard.display()));
            },
        );
        let calls = || {
            let written = std::fs::read_to_string(fx.scratch.path().join("guard/calls"));
            let written = written.unwrap_or_default();
            let lines = written.lines().map(|line| {
                let mut parts = line.splitn(3, '\t').map(str::to_owned);
                let mut next = || parts.next().unwrap_or_default();
                (next(), next(), next())
            });
            lines.collect::<Vec<(String, String, String)>>()
        };
        // The servers are the backend's own from here on: nothing answers in their place.
        let (window, stood_in) = kept_window(&fx, cx);
        drop(stood_in);
        let hub = hub_holding(&window, cx, |_| {});
        hub.update(cx, |hub, cx| {
            let _ = hub.refresh_rex(&EnvironmentHost::local(), true, cx);
        });
        wait_until(cx, Duration::from_secs(20), "this computer is read", |cx| {
            cx.run_until_parked();
            calls().iter().any(|(program, _, _)| program == "tmux")
        });
        // The × of a tab set to end its terminal: the backend asks tmux, which is the guard.
        let tab = window
            .update(cx, |shell, _, cx| {
                shell.prefs.kept_tab_close_action = KeptTabCloseAction::End;
                shell.prefs.confirm_rex_end = false;
                let tab = attach(shell, "1", None);
                shell.tabs_changed(cx);
                tab
            })
            .unwrap();
        settle(&window, cx);
        let before = calls().len();
        window
            .update(cx, |shell, window, cx| {
                shell.request_close_tab_terminal(&tab, window, cx)
            })
            .unwrap();
        // No such terminal is in what the guard listed: the window says so and keeps the tab.
        let mut told = Vec::new();
        wait_until(cx, Duration::from_secs(20), "what came of it", |cx| {
            told.extend(said(&window, cx));
            !told.is_empty()
        });
        assert_eq!(told[0].0, Status::Warning, "{told:?}");
        // A session asked for by name: tmux is asked to start it, which is the guard again.
        hub.update(cx, |hub, cx| {
            let local = EnvironmentHost::local();
            let _ = hub.new_rex_session(&local, Some("lab".into()), SessionServer::Tmux, cx);
        });
        wait_until(
            cx,
            Duration::from_secs(20),
            "a session is asked for",
            |cx| {
                cx.run_until_parked();
                let asked = calls();
                let mut since = asked[before..].iter().map(|(_, _, arguments)| arguments);
                since.any(|arguments| arguments.contains("new-session"))
            },
        );
        assert_eq!(ids(&window, cx), [tab]);

        let home = fx.home.to_string_lossy().into_owned();
        for (program, sockets, arguments) in calls() {
            assert_eq!(program, "tmux", "a rex of the PATH was run: {arguments}");
            assert_eq!(
                sockets, home,
                "tmux was asked outside the sandbox: {arguments}"
            );
        }
    }

    /// "is what duplicating a Rex tab opens" and "shows why there is none", from the tab's
    /// menu and from the keyboard.
    #[gpui::test]
    fn a_duplicate_is_a_new_terminal_of_the_session(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let (window, _stood_in) = kept_window(&fx, cx);
        let tab = window
            .update(cx, |shell, _, _| attach(shell, "1", Some("alice")))
            .unwrap();
        settle(&window, cx);
        requests();
        answers([made("7")]);
        window
            .update(cx, |shell, window, cx| {
                shell.run_tab_menu_action(&tab, TabMenuAction::Duplicate, window, cx)
            })
            .unwrap();
        let open = ids(&window, cx);
        assert_eq!(open.len(), 2);
        let wire = json!({ "kind": "tmux", "action": "new-window", "session": "same-id" });
        assert_eq!(requests(), [(over("alice"), wire.clone())]);
        let (session, block, _) = kept_of(&window, &open[1], cx);
        assert_eq!((session.as_str(), block.as_str()), ("same-id", "7"));

        // The shortcut asks the same of the server; a refusal is said and opens nothing.
        answers([refused("no space for new pane")]);
        let ran = window
            .update(cx, |shell, window, cx| {
                shell.tabs.activate(&tab);
                shell.run_command("tab.duplicate", window, cx)
            })
            .unwrap();
        assert!(ran);
        assert_eq!(
            said(&window, cx),
            Some((Status::Error, "no space for new pane".to_owned()))
        );
        assert_eq!(requests(), [(over("alice"), wire)]);
        assert_eq!(ids(&window, cx).len(), 2);

        // A tab without a connection says so.
        window
            .update(cx, |shell, _, cx| {
                let lost = TabPatch {
                    conn_id: Some(None),
                    ..TabPatch::default()
                };
                shell.tabs.update(&tab, lost);
                shell.duplicate_tab_here(&tab, cx);
            })
            .unwrap();
        assert_eq!(
            said(&window, cx),
            Some((Status::Error, "The session is not connected.".to_owned()))
        );
        assert!(requests().is_empty());
    }

    /// "splits the terminal on the server the way the pane is split", "is what splitting a
    /// Rex tab opens in the new pane" and "leaves the new pane empty when the server
    /// refuses, and when the pane is gone by then": a window whose panes each have a strip.
    #[gpui::test]
    fn a_split_opens_the_half_the_server_split_off(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let (window, _stood_in) = kept_window(&fx, cx);
        let tab = window
            .update(cx, |shell, _, _| {
                shell.tabs.set_grouped(false);
                shell.prefs.split_inherits_session = true;
                attach(shell, "1", None)
            })
            .unwrap();
        settle(&window, cx);
        requests();
        let split = |cx: &mut TestAppContext| {
            window
                .update(cx, |shell, window, cx| {
                    shell.tabs.activate(&tab);
                    assert!(shell.run_command("pane.split.down", window, cx));
                    // The pane is there at once, before the server has answered.
                    shell.tabs.active_pane_id.clone()
                })
                .unwrap()
        };
        answers([made("8")]);
        let (_, _, first_pane) = kept_of(&window, &tab, cx);
        let pane = split(cx);
        assert_ne!(pane, first_pane);
        let open = ids(&window, cx);
        assert_eq!(open.len(), 2);
        let wire = json!({
            "kind": "tmux", "action": "split", "session": "same-id", "block": "1",
            "direction": "down",
        });
        assert_eq!(requests(), [(EnvironmentSource::Local, wire)]);
        let (_, block, in_pane) = kept_of(&window, &open[1], cx);
        assert_eq!((block.as_str(), in_pane), ("8", pane));

        // A refusal leaves the new pane empty.
        answers([refused("no space for new pane")]);
        split(cx);
        assert_eq!(
            said(&window, cx),
            Some((Status::Error, "no space for new pane".to_owned()))
        );
        assert_eq!(ids(&window, cx).len(), 2);

        // A pane that is gone by the time the server answers gets nothing.
        answers([made("9")]);
        let gone = split(cx);
        window
            .update(cx, |shell, _, _| shell.tabs.close_pane(&gone))
            .unwrap();
        assert_eq!(ids(&window, cx).len(), 2);
        assert_eq!(requests().len(), 2);
    }

    /// The one shared strip: a split beside a tab, a new tab view, from the menu and from
    /// the keyboard, and the new tab page's "another terminal of this session" ask the
    /// server first, and what it made opens where each of them puts a copy of a session
    /// (`splitSession`, `splitSessionToTabView`).
    #[gpui::test]
    fn the_shared_strip_asks_the_server_for_every_copy_of_a_session(cx: &mut TestAppContext) {
        let fx = Fixture::start(|_| {});
        let (window, _stood_in) = kept_window(&fx, cx);
        let tab = window
            .update(cx, |shell, _, _| {
                shell.tabs.set_grouped(true);
                shell.prefs.split_inherits_session = true;
                attach(shell, "1", Some("alice"))
            })
            .unwrap();
        settle(&window, cx);
        requests();
        answers([made("4"), made("5"), made("6"), made("7"), made("8")]);
        window
            .update(cx, |shell, window, cx| {
                let split = TabMenuAction::Split(PaneDirection::Right);
                shell.run_tab_menu_action(&tab, split, window, cx)
            })
            .unwrap();
        assert_eq!(ids(&window, cx).len(), 2);
        window
            .update(cx, |shell, _, cx| shell.split_tab_view_here(Some(&tab), cx))
            .unwrap();
        assert_eq!(ids(&window, cx).len(), 3);
        let views = |cx: &mut TestAppContext| {
            window
                .update(cx, |shell, _, _| shell.tabs.tab_views.len())
                .unwrap()
        };
        assert_eq!(views(cx), 2);
        window
            .update(cx, |shell, _, cx| {
                shell.split_kept_session(tab.clone(), PaneDirection::Down, None, cx)
            })
            .unwrap();
        assert_eq!(ids(&window, cx).len(), 4);
        // The keyboard splits the pane, and the row of tabs, of the tab in front.
        for command in ["pane.split.left", "tab-view.split"] {
            let ran = window
                .update(cx, |shell, window, cx| {
                    shell.tabs.activate(&tab);
                    shell.run_command(command, window, cx)
                })
                .unwrap();
            assert!(ran, "{command}");
            cx.run_until_parked();
        }
        let open = ids(&window, cx);
        assert_eq!(open.len(), 6);
        let split = |direction: &str| {
            json!({
                "kind": "tmux", "action": "split", "session": "same-id", "block": "1",
                "direction": direction,
            })
        };
        let window_of_its_own =
            json!({ "kind": "tmux", "action": "new-window", "session": "same-id" });
        assert_eq!(
            requests(),
            [
                (over("alice"), split("right")),
                (over("alice"), window_of_its_own.clone()),
                (over("alice"), split("down")),
                (over("alice"), split("left")),
                (over("alice"), window_of_its_own),
            ]
        );
        let blocks: Vec<String> = open[1..]
            .iter()
            .map(|id| kept_of(&window, id, cx).1)
            .collect();
        assert_eq!(blocks, ["4", "5", "6", "7", "8"]);
        assert_eq!(views(cx), 3);
    }
}
