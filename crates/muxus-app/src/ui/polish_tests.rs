//! Open ends of the window, closed one by one beside the client: what the wheel does over a
//! row of tabs, where the keyboard is in a tab that shows files, and what a workspace that
//! is opened over tabs of its own ids does to the connection of a tool pane and to the view
//! of a remote desktop.

// The fixture of the window's tests (`ui/arrangement_tests.rs` brings it in the same way): a
// second module of one file, which the tests of a file of their own cannot avoid.
#[allow(clippy::duplicate_mod)]
#[path = "../../tests/it/support/mod.rs"]
mod support;

use std::sync::Arc;
use std::time::Duration;

use gpui::{TestAppContext, WindowHandle};
use muxus_app::data_source::BackendSource;
use muxus_app::features::settings::SettingsPrefs;
use muxus_app::sidebar::folder_prefs::FolderPrefs;
use muxus_ui::gpui_kit::{
    Bounds, Modifiers, MouseButton, Pixels, Point, ScrollDelta, ScrollEvent, ScrollHandle,
    VisualTestContext, point, px, size,
};
use support::{Fixture, allow_backend_threads, wait_until};

use super::shell::AppShell;

type PxBounds = Bounds<Pixels>;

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

/// A few frames: what a frame draws is laid out by what the frame before it measured.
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

/// Where tab `id` is painted once every slide has arrived.
fn tab_bounds(window: &WindowHandle<AppShell>, id: &str, cx: &mut TestAppContext) -> PxBounds {
    // Where a tab ends up is asked here, not how it gets there: land the slides.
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

/// The room a row of tabs scrolls in, and the names of its groups where it has any.
fn row_scroll(
    window: &WindowHandle<AppShell>,
    cx: &mut TestAppContext,
) -> (ScrollHandle, Vec<(PxBounds, PxBounds)>) {
    window
        .update(cx, |shell, _, _| {
            let scroll = shell.tab_scroll.values().next().expect("a row").clone();
            let spots = shell
                .strip
                .spots
                .values()
                .next()
                .map(|spots| {
                    spots
                        .iter()
                        .filter_map(|spot| Some((spot.header.get()?, spot.field.get()?)))
                        .collect()
                })
                .unwrap_or_default();
            (scroll, spots)
        })
        .unwrap()
}

/// Turn the wheel down by 100 at a point of a row that stands at its start: how far the
/// row has scrolled then.
fn wheel_at(window: &WindowHandle<AppShell>, at: Point<Pixels>, cx: &mut TestAppContext) -> f32 {
    let (scroll, _) = row_scroll(window, cx);
    scroll.set_offset(point(px(0.), px(0.)));
    frames(window, cx);
    {
        let mut cx = VisualTestContext::from_window((*window).into(), cx);
        cx.simulate_mouse_move(at, None, Modifiers::default());
        cx.simulate_event(ScrollEvent {
            position: at,
            delta: ScrollDelta::Pixels(point(px(0.), px(-100.))),
            ..Default::default()
        });
    }
    frames(window, cx);
    -f32::from(scroll.offset().x)
}

/// `handleWheel` of `useTabViewport.ts` listens on the whole row, and the row's buttons
/// stand in it (`position: sticky`): in the client a wheel of 100 scrolls the row by 100
/// over a tab, over the name of a group, between two groups and over the buttons. Here the
/// name of a group and the buttons took the wheel and nothing scrolled, and over a tab the
/// row went twice as far as the wheel said: its own scrolling and the window's both moved it.
#[gpui::test]
fn the_wheel_scrolls_a_row_of_tabs_wherever_on_the_row_it_turns(cx: &mut TestAppContext) {
    let fx = Fixture::start(|_| {});
    let hosts: Vec<&str> = ["a", "b", "c"]
        .into_iter()
        .flat_map(|host| std::iter::repeat_n(host, 8))
        .collect();
    let (window, ids) = window_with(&fx, &hosts, cx);
    let (scroll, _) = row_scroll(&window, cx);
    let row = scroll.bounds();
    assert!(
        f32::from(scroll.max_offset().x) > 200.,
        "the tabs do not fit their row"
    );
    let middle = row.top() + row.size.height / 2.;
    // Every tab for itself: over a tab, and over the buttons at the row's end.
    scroll.set_offset(point(px(0.), px(0.)));
    frames(&window, cx);
    let first = tab_bounds(&window, &ids[0], cx);
    assert_eq!(wheel_at(&window, first.center(), cx), 100.);
    let buttons = point(row.right() + px(60.), middle);
    assert_eq!(wheel_at(&window, buttons, cx), 100.);

    // Under the names of their hosts.
    window
        .update(cx, |shell, _, cx| {
            if !shell.tabs.group_headers {
                shell.tabs.toggle_group_headers();
            }
            shell.tabs_changed(cx);
        })
        .unwrap();
    frames(&window, cx);
    let (scroll, _) = row_scroll(&window, cx);
    scroll.set_offset(point(px(0.), px(0.)));
    frames(&window, cx);
    let (scroll, groups) = row_scroll(&window, cx);
    assert_eq!(groups.len(), 3);
    assert!(
        f32::from(scroll.max_offset().x) > 200.,
        "the groups do not fit their row"
    );
    let (name, field) = groups[0];
    assert_eq!(wheel_at(&window, name.center(), cx), 100., "a name");
    let between = point(field.right() + px(3.), middle);
    assert_eq!(wheel_at(&window, between, cx), 100., "between groups");
    let row = scroll.bounds();
    let buttons = point(row.right() + px(60.), middle);
    assert_eq!(wheel_at(&window, buttons, cx), 100., "the buttons");
}

/// `focusTab` of `tab-focus.ts`: a tab that comes to the front has the keyboard in what it
/// shows. A terminal takes it; in a tab without one it goes to the list of files
/// (`[data-file-listing]`), unless something in the tab has it already. Here a files pane
/// that came to the front left the keyboard with the terminal of the tab before, and the
/// arrows went on typing there.
#[gpui::test]
fn a_tab_that_shows_files_has_the_keyboard_in_their_list(cx: &mut TestAppContext) {
    use muxus_app::state::pane_actions;
    use muxus_app::state::workspace_layout::PaneTool;
    use muxus_ui::gpui_kit::Focusable;

    let fx = Fixture::start(|_| {});
    let (window, ids) = window_with(&fx, &["box"], cx);
    let terminal = ids[0].clone();
    // The files of this computer in a tab of their own, in front.
    let files = window
        .update(cx, |shell, _, cx| {
            let files = pane_actions::open_tool(
                &mut shell.tabs,
                &muxus_app::model::local_profile(),
                PaneTool::Files,
                "This computer",
                None,
                None,
                None,
            )
            .expect("the files' tab");
            shell.tabs_changed(cx);
            files
        })
        .unwrap();
    frames(&window, cx);
    let panel = window
        .update(cx, |shell, _, _| shell.files_pane(&files))
        .unwrap()
        .expect("the file browser of the tab");
    let in_list = |cx: &mut TestAppContext| {
        window
            .update(cx, |_, window, cx| panel.read(cx).listing_focused(window))
            .unwrap()
    };
    let in_terminal = |cx: &mut TestAppContext| {
        window
            .update(cx, |shell, window, cx| {
                let view = shell.terminal_of(&terminal).expect("the terminal");
                view.read(cx).focus_handle().is_focused(window)
            })
            .unwrap()
    };
    assert!(in_list(cx), "the tab came to the front when it opened");

    // The terminal's tab comes to the front, and then the files' again: by a shortcut, which
    // changes the tab in front and nothing else.
    let go_to = |id: &str, cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, cx| {
                shell.tabs.activate(id);
                shell.tabs_changed(cx);
            })
            .unwrap();
        frames(&window, cx);
    };
    go_to(&terminal, cx);
    assert!(in_terminal(cx));
    go_to(&files, cx);
    assert!(in_list(cx), "the keyboard followed the tab to its files");
    assert!(!in_terminal(cx));

    // A press on the tab that is in front already gives the keyboard back to the list.
    window.update(cx, |_, window, cx| window.blur(cx)).unwrap();
    assert!(!in_list(cx));
    window
        .update(cx, |shell, window, cx| shell.show_tab(&files, window, cx))
        .unwrap();
    frames(&window, cx);
    assert!(in_list(cx));

    // What has the keyboard in the tab keeps it: a field that was pressed is not left for
    // the list.
    window
        .update(cx, |shell, window, cx| {
            let whole = panel.focus_handle(cx);
            window.focus(&whole, cx);
            shell.show_tab(&files, window, cx);
        })
        .unwrap();
    frames(&window, cx);
    assert!(!in_list(cx));
}

/// A window of 1200 by 800 whose workspace runtime has read what is stored: it saves what the
/// window shows from then on.
fn saving_window(fx: &Fixture, cx: &mut TestAppContext) -> WindowHandle<AppShell> {
    let window = main_window(fx, cx);
    cx.simulate_window_resize(window.into(), size(px(1200.), px(800.)));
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

/// The workspace the window saves by itself is copied, which leaves the copy open with the
/// same tabs, and then opened again: every tab it brings has the id of one that is open
/// (`key={`${restoreCount}:${tab.id}`}` of `PaneCanvas.tsx`).
fn open_the_workspace_over_its_copy(
    fx: &Fixture,
    window: &WindowHandle<AppShell>,
    cx: &mut TestAppContext,
) {
    use muxus_app::features::workspaces::model::SAVE_DELAY;

    let workspaces = window
        .update(cx, |shell, _, _| shell.workspaces.clone())
        .unwrap()
        .expect("a workspace runtime");
    frames(window, cx);
    wait_until(cx, Duration::from_secs(5), "the saved workspace", |cx| {
        cx.executor().advance_clock(SAVE_DELAY);
        cx.run_until_parked();
        fx.runtime
            .block_on(fx.backend.latest_workspace())
            .unwrap()
            .is_some()
    });
    workspaces.update(cx, |workspaces, cx| workspaces.save_as("Lab", cx).detach());
    let open = |cx: &mut TestAppContext| {
        workspaces.read_with(cx, |workspaces, _| workspaces.state().active_name.clone())
    };
    wait_until(cx, Duration::from_secs(20), "the copy", |cx| {
        open(cx) == "Lab"
    });
    let other = |cx: &mut TestAppContext| {
        workspaces.read_with(cx, |workspaces, _| {
            let mut saved = workspaces.state().workspaces.iter();
            saved.find(|workspace| workspace.name != "Lab").cloned()
        })
    };
    wait_until(cx, Duration::from_secs(20), "the saved workspaces", |cx| {
        other(cx).is_some()
    });
    let first = other(cx).expect("the first workspace");
    let restores = window
        .update(cx, |shell, _, _| shell.tabs.restore_count)
        .unwrap();
    workspaces.update(cx, |workspaces, cx| workspaces.open(&first.id, cx).detach());
    wait_until(cx, Duration::from_secs(20), "the workspace", |cx| {
        open(cx) == first.name
    });
    frames(window, cx);
    let restored = window
        .update(cx, |shell, _, _| shell.tabs.restore_count)
        .unwrap();
    assert_ne!(restored, restores, "the workspace took the tabs' place");
}

/// Let the window work, answering what a dial asks (the host's key, the password), until
/// `done` says so.
fn answer_until(
    window: &WindowHandle<AppShell>,
    what: &str,
    cx: &mut TestAppContext,
    mut done: impl FnMut(&AppShell) -> bool,
) {
    use muxus_core::protocol::AuthPromptResponse;

    use crate::ui::prompts::{PromptAnswer, SessionPrompt};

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

/// A tool pane of another computer holds a connection of its own. A workspace that is opened
/// takes the place of the window's tabs, and the pane of a tab it brings dials for itself,
/// whatever id the tab has: what the pane before held is let go with it, as the question
/// before the workspace opened said it would. The window had kept the connection of the tab
/// before under the id, and the restored pane waited for one nobody made.
#[gpui::test]
fn a_workspace_opened_over_a_tool_pane_of_its_ids_lets_its_connection_go_and_dials_anew(
    cx: &mut TestAppContext,
) {
    use muxus_app::state::pane_actions;
    use muxus_app::state::tabs::TabStatus;
    use muxus_app::state::workspace_layout::PaneTool;

    let fx = Fixture::start(|_| {});
    let window = saving_window(&fx, cx);
    let target = format!("tester@127.0.0.1:{}", fx.server.port());
    let tool = window
        .update(cx, |shell, _, cx| {
            let tool = pane_actions::open_tool(
                &mut shell.tabs,
                &muxus_app::model::ssh_profile(&target),
                PaneTool::Files,
                &target,
                None,
                None,
                None,
            )
            .expect("the tool's tab");
            shell.tabs_changed(cx);
            tool
        })
        .unwrap();
    let connection = |cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, _| {
                let tab = shell.tabs.tab(&tool).expect("the tool's tab");
                (tab.status == TabStatus::Connected)
                    .then(|| tab.conn_id.clone())
                    .flatten()
            })
            .unwrap()
    };
    answer_until(&window, "the pane's connection", cx, |shell| {
        shell.tabs.tab(&tool).unwrap().status == TabStatus::Connected
    });
    let before = connection(cx).expect("the pane's connection");
    let held = || -> Vec<String> {
        fx.runtime
            .block_on(fx.backend.connections_list())
            .unwrap()
            .connections
            .into_iter()
            .map(|connection| connection.id)
            .collect()
    };
    assert!(held().contains(&before));
    // What the pane holds was dialed under the layout the window started with.
    let dialed_under = |cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, _| {
                (shell.tool_lease_restore(&tool), shell.tabs.restore_count)
            })
            .unwrap()
    };
    let (first, started_with) = dialed_under(cx);
    assert_eq!(first, Some(started_with));

    open_the_workspace_over_its_copy(&fx, &window, cx);
    let (second, restored) = dialed_under(cx);
    assert_ne!(restored, started_with);
    assert_eq!(
        second,
        Some(restored),
        "the pane of the restored tab dialed for itself"
    );
    // And it is connected: the server may give it the connection of the pane before, which
    // was let go a moment ago, or a new one.
    answer_until(&window, "the restored pane's connection", cx, |shell| {
        let tab = shell
            .tabs
            .tab(&tool)
            .expect("the tab is the workspace's too");
        tab.status == TabStatus::Connected && tab.conn_id.is_some()
    });
    let after = connection(cx).expect("the restored pane's connection");
    assert!(held().contains(&after));
}

/// The same for the view of a remote desktop: the tab a workspace brings gets a view of its
/// own, and the one of the tab before, which had the same id, is gone with its session.
#[gpui::test]
fn a_workspace_opened_over_a_remote_desktop_of_its_ids_starts_its_view_over(
    cx: &mut TestAppContext,
) {
    let fx = Fixture::start(|_| {});
    let window = saving_window(&fx, cx);
    // Nothing listens there: the view is all that is looked at.
    let free = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let desktop = window
        .update(cx, |shell, _, cx| {
            let profile = serde_json::from_value(serde_json::json!({
                "kind": "vnc",
                "host": "127.0.0.1",
                "port": free,
            }))
            .expect("a VNC profile");
            let desktop = shell.tabs.open(profile, "lab");
            shell.tabs_changed(cx);
            desktop
        })
        .unwrap();
    frames(&window, cx);
    let view = |cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, _| {
                let view = shell.session_views.get(&desktop)?;
                Some(view.any_view().entity_id())
            })
            .unwrap()
    };
    let before = view(cx).expect("the view of the tab");
    // Restored tabs of other computers wait for a key here, so that nothing is dialed again.
    window
        .update(cx, |shell, _, cx| {
            shell.prefs.auto_reconnect_remote = false;
            shell.tabs_changed(cx);
        })
        .unwrap();

    open_the_workspace_over_its_copy(&fx, &window, cx);
    let after = view(cx).expect("the view of the restored tab");
    assert_ne!(
        after, before,
        "the view of the tab before is not the restored tab's"
    );
}

/// `'& .MuiBadge-badge'` of `TopBar.tsx`: the count on the multi-execution button is smaller
/// on the low bar of focus mode, and as it was once the window is left.
#[gpui::test]
fn the_count_of_mirrored_terminals_is_smaller_on_the_bar_of_focus_mode(cx: &mut TestAppContext) {
    let fx = Fixture::start(|_| {});
    let (window, _) = window_with(&fx, &["box"], cx);
    let compact = |cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, cx| {
                let control = shell.features.multi_exec_control.as_ref();
                control.expect("the control").read(cx).is_compact()
            })
            .unwrap()
    };
    assert!(!compact(cx));
    let focus_mode = |on: bool, cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, cx| {
                shell.focus_mode = on;
                cx.notify();
            })
            .unwrap();
        frames(&window, cx);
    };
    focus_mode(true, cx);
    assert!(compact(cx));
    focus_mode(false, cx);
    assert!(!compact(cx));
}

/// `LayoutChoices`: the drawings of "Pane layout" are items of their menu. In the client
/// Down walks Separate tabs, Columns, Rows and then the rows under them, Left and Right do
/// nothing, and Enter and Space choose the drawing under the keyboard. Here the drawings
/// took the pointer alone: the arrows walked the rows under them and nothing else.
#[gpui::test]
fn the_drawings_of_the_layout_menu_are_walked_and_chosen_with_the_keyboard(
    cx: &mut TestAppContext,
) {
    use muxus_app::state::tab_menu::TabMenuAction;
    use muxus_app::state::workspace_layout::{PaneDirection, flatten_pane_layout};
    use muxus_ui::gpui_kit::{KeyUpEvent, Keystroke};

    use crate::ui::shell::ShellMenu;
    use crate::ui::strip::StripMenu;

    let fx = Fixture::start(|_| {});
    let (window, ids) = window_with(&fx, &["web-01"], cx);
    // Two panes on screen, side by side.
    window
        .update(cx, |shell, window, cx| {
            let split = TabMenuAction::Split(PaneDirection::Right);
            shell.run_tab_menu_action(&ids[0], split, window, cx);
            for tab in &mut shell.tabs.tabs {
                tab.connect_on_mount = false;
            }
        })
        .unwrap();
    frames(&window, cx);
    // How the panes on screen share it: how many stand side by side, and how many one
    // above the other.
    let on_screen = |cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, _| {
                let stage = shell.tabs.stage.as_ref().expect("panes on screen");
                let panes = flatten_pane_layout(stage).panes;
                let apart = |of: fn(&muxus_app::state::workspace_layout::LayoutRect) -> f64| {
                    let mut starts: Vec<i64> = panes
                        .iter()
                        .map(|pane| (of(&pane.rect) * 1000.) as i64)
                        .collect();
                    starts.sort_unstable();
                    starts.dedup();
                    starts.len()
                };
                (apart(|rect| rect.x), apart(|rect| rect.y))
            })
            .unwrap()
    };
    let (columns, rows, tabs) = ((2, 1), (1, 2), (1, 1));
    assert_eq!(on_screen(cx), columns);

    // The menu opened, the keyboard on its first item, then the keys of `walk`, then `press`
    // pressed and let go: a key presses an item when it is let go.
    let choose = |walk: &str, press: &'static str, cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, cx| {
                shell.menu = Some(ShellMenu::Strip(StripMenu::Layout {
                    view_id: None,
                    position: point(px(700.), px(80.)),
                }));
                cx.notify();
            })
            .unwrap();
        frames(&window, cx);
        // Tests have no frame loop: the frame after the one that drew the menu, in which
        // the menu takes the keyboard.
        window
            .update(cx, |_, window, cx| window.simulate_next_frame(cx))
            .unwrap();
        cx.run_until_parked();
        cx.simulate_keystrokes(window.into(), "home");
        cx.simulate_keystrokes(window.into(), walk);
        cx.simulate_keystrokes(window.into(), press);
        VisualTestContext::from_window(window.into(), cx).simulate_event(KeyUpEvent {
            keystroke: Keystroke::parse(press).unwrap(),
        });
        frames(&window, cx);
        let open = window
            .update(cx, |shell, _, _| shell.menu.take().is_some())
            .unwrap();
        (open, on_screen(cx))
    };
    // The first item is "Separate tabs", and Down from it "Columns", then "Rows".
    assert_eq!(choose("down down", "enter", cx), (false, rows));
    assert_eq!(choose("down", "space", cx), (false, columns));
    assert_eq!(choose("down down", "space", cx), (false, rows));
    // Under the drawings comes "Even out panes", which leaves the panes where they are, and
    // Up from it is the last drawing again.
    assert_eq!(choose("down down down", "enter", cx), (false, rows));
    assert_eq!(
        choose("down down down up up", "enter", cx),
        (false, columns)
    );
    // Left and Right are no keys of this menu: the drawings are no row to walk.
    assert_eq!(
        choose("down down right left left", "enter", cx),
        (false, rows)
    );
    // The first item itself: the tab in front has the window alone.
    assert_eq!(choose("right", "enter", cx), (false, tabs));
}

/// The copy a dragged tab leaves in its row is dimmed as one picture in the client
/// (`opacity: 0.4`). Nothing here is dimmed as one: with every piece dimmed by itself the
/// name on the surface came out darker than the client's (143, 149, 162 where the client
/// shows 155, 155, 159), and the shadow had to be left out. The copy is drawn outright now,
/// in the colors the dimmed tab ends up with over what is behind it: its name, its surface,
/// the outline of a tab on screen and the shadow of the tab in front.
#[gpui::test]
fn the_copy_of_a_dragged_tab_is_drawn_in_the_colors_the_dimmed_tab_ends_up_with(
    cx: &mut TestAppContext,
) {
    use crate::ui::strip::COPY_OPACITY;
    use muxus_app::state::tab_menu::TabMenuAction;
    use muxus_app::state::workspace_layout::PaneDirection;
    use muxus_ui::color::{over, seen_through, veil};
    use muxus_ui::gpui_kit::Hsla;
    use muxus_ui::theme::ActiveTheme;

    let fx = Fixture::start(|_| {});
    let (window, ids) = window_with(&fx, &["web-01", "db-01"], cx);
    // Two tabs of one split, both on screen, and a tab behind them.
    window
        .update(cx, |shell, window, cx| {
            let split = TabMenuAction::Split(PaneDirection::Right);
            shell.run_tab_menu_action(&ids[0], split, window, cx);
            for tab in &mut shell.tabs.tabs {
                tab.connect_on_mount = false;
            }
        })
        .unwrap();
    frames(&window, cx);
    let (tiled, behind): (Vec<String>, Vec<String>) = window
        .update(cx, |shell, _, _| {
            let tabs = shell.tabs.tabs.iter().map(|tab| tab.id.clone());
            tabs.partition(|id| *id != ids[1])
        })
        .unwrap();
    assert_eq!((tiled.len(), behind.len()), (2, 1));
    let drag = |id: Option<&str>, cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, cx| {
                shell.strip.copy_drawn.set(None);
                shell.tab_motion.dragging = id.map(str::to_owned);
                cx.notify();
            })
            .unwrap();
        frames(&window, cx);
        window
            .update(cx, |shell, _, _| shell.strip.copy_drawn.get())
            .unwrap()
    };
    let p = window.update(cx, |_, _, cx| cx.theme().palette).unwrap();
    let rgb = |color: Hsla| {
        let color = color.to_rgb();
        [color.r, color.g, color.b].map(|channel| (channel * 255.).round() as i32)
    };
    let near = |color: Hsla, client: [i32; 3]| {
        let drawn = rgb(color);
        let off = drawn.iter().zip(client).map(|(a, b)| (a - b).abs()).max();
        assert!(
            off <= Some(1),
            "{drawn:?} where the client shows {client:?}"
        );
    };
    // No tab in the air, no copy.
    assert_eq!(drag(None, cx), None);
    // The name of a tab is in one of three inks (in front, behind, ended), and the copy's
    // in what they come to: the one of a tab in front is the client's.
    let inks = [p.text.primary, p.text.secondary, p.text.disabled]
        .map(|ink| seen_through(ink, COPY_OPACITY, p.sidebar));
    let lit = seen_through(p.primary.main, COPY_OPACITY, p.sidebar);
    if !p.mode.is_dark() {
        near(inks[0], [155, 155, 159]);
        near(lit, [167, 185, 244]);
    }

    // A tab of the split in the air: its name and its outline are the dimmed tab's, and
    // nothing of the copy lets what is under it through.
    for id in &tiled {
        let copy = drag(Some(id), cx).expect("the copy of the tab");
        assert_eq!(copy.behind, p.sidebar);
        assert!(inks.contains(&copy.ink), "the name in {:?}", copy.ink);
        assert_eq!(copy.outline, Some(lit));
        assert_eq!(copy.surface.map(|surface| surface.a), Some(1.));
    }
    // The tab behind them wears no outline.
    let copy = drag(Some(&behind[0]), cx).expect("the copy of the tab behind");
    assert_eq!(copy.outline, None);
    assert!(inks.contains(&copy.ink), "the name in {:?}", copy.ink);
    assert_eq!(copy.veiled, 0);
    assert_eq!(drag(None, cx), None);

    // What keeps its own colors (a picture in place of the icon, the ring of a paste, a
    // program's badge) was dimmed by itself, over a surface dimmed already. It is drawn
    // outright on the tab's own color and veiled with what is behind the tab: the dimmed
    // picture again, and beside the piece the surface as the rest of the copy has it.
    window
        .update(cx, |shell, _, cx| {
            let working = muxus_term::program_status::parse_program_status("state=working")
                .expect("a report");
            shell.prefs.show_program_status = true;
            shell.program_status.apply(&behind[0], &working, false);
            cx.notify();
        })
        .unwrap();
    let copy = drag(Some(&behind[0]), cx).expect("the copy with a program's badge");
    assert_eq!(copy.veiled, 1);
    assert_eq!(copy.ground.a, 1.);
    let around = copy
        .surface
        .map_or(copy.behind, |surface| over(surface, copy.behind));
    near(
        over(veil(COPY_OPACITY, copy.behind), copy.ground),
        rgb(around),
    );
    assert_eq!(drag(None, cx), None);
}

/// A management workbench asks for no keyboard when its tab comes to the front: `active` of
/// `ManagementViewImpl.tsx` only says whose Ctrl+Enter sends the request. So it needs no
/// other way to come to the front when the tab before it closed by itself, as a remote
/// desktop has one (`leavesKeyboard` in `RemoteDesktopViewImpl.tsx`). The same here: the
/// keyboard stays where it is, whether the tab was chosen or came by itself.
#[gpui::test]
fn a_management_view_takes_no_keyboard_when_its_tab_comes_to_the_front(cx: &mut TestAppContext) {
    use muxus_ui::gpui_kit::Focusable;

    use crate::ui::session_views::SessionView;

    let fx = Fixture::start(|_| {});
    let (window, ids) = window_with(&fx, &["box"], cx);
    let terminal = ids[0].clone();
    // Nothing listens there: the view is all that is looked at.
    let free = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let managed = window
        .update(cx, |shell, _, cx| {
            shell.prefs.auto_reconnect_remote = false;
            let profile = serde_json::from_value(serde_json::json!({
                "kind": "netconf",
                "host": "127.0.0.1",
                "port": free,
            }))
            .expect("a NETCONF profile");
            let managed = shell.tabs.open(profile, "router");
            shell.tabs.activate(&terminal);
            shell.tabs_changed(cx);
            managed
        })
        .unwrap();
    frames(&window, cx);
    let in_view = |cx: &mut TestAppContext| {
        window
            .update(cx, |shell, window, cx| {
                let view = shell.session_views.get(&managed).expect("the view");
                let SessionView::Management(view) = &view.view else {
                    panic!("a management view");
                };
                view.focus_handle(cx).contains_focused(window, cx)
            })
            .unwrap()
    };
    let front = |cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, _| shell.tabs.active_id.clone())
            .unwrap()
    };
    // Chosen: by a shortcut, which changes the tab in front and nothing else.
    window
        .update(cx, |shell, _, cx| {
            shell.tabs.activate(&managed);
            shell.tabs_changed(cx);
        })
        .unwrap();
    frames(&window, cx);
    assert_eq!(front(cx).as_deref(), Some(managed.as_str()));
    assert!(!in_view(cx));

    // By itself: the terminal's tab is in front, someone types elsewhere in the window, and
    // the tab closes by itself.
    window
        .update(cx, |shell, _, cx| {
            shell.tabs.activate(&terminal);
            shell.tabs_changed(cx);
        })
        .unwrap();
    frames(&window, cx);
    // A place of the window: what is not in it cannot keep the keyboard.
    let elsewhere = window
        .update(cx, |shell, window, cx| {
            let settings = muxus_app::state::sidebar_rail::RailItemId::Button(
                muxus_app::state::sidebar_rail::RailAction::Settings,
            );
            let elsewhere = shell.rail_focus(settings, cx);
            window.focus(&elsewhere, cx);
            elsewhere
        })
        .unwrap();
    frames(&window, cx);
    window
        .update(cx, |shell, window, cx| {
            assert!(elsewhere.is_focused(window));
            shell.tab_closes_by_itself(&terminal, window, cx);
            shell.request_close_tabs(vec![terminal.clone()], window, cx);
        })
        .unwrap();
    frames(&window, cx);
    assert_eq!(front(cx).as_deref(), Some(managed.as_str()));
    assert!(!in_view(cx));
    let kept = window
        .update(cx, |_, window, _| elsewhere.is_focused(window))
        .unwrap();
    assert!(kept, "whoever types elsewhere goes on typing there");
}

/// One frame.
fn frame(window: &WindowHandle<AppShell>, cx: &mut TestAppContext) {
    window.update(cx, |_, window, _| window.refresh()).unwrap();
    cx.run_until_parked();
}

/// Whether two colors are the same but for what the arithmetic of a curve leaves over.
fn same_color(one: gpui::Hsla, other: gpui::Hsla) -> bool {
    let near = |a: f32, b: f32| (a - b).abs() < 1e-4;
    near(one.h, other.h) && near(one.s, other.s) && near(one.l, other.l) && near(one.a, other.a)
}

/// Let `ms` pass and draw the frame that follows. The time is the application's
/// (`muxus_ui::clock`), which every fade and motion of the window is measured against: in
/// a test it stands still until it is moved, however long the test takes over a frame.
fn pass(window: &WindowHandle<AppShell>, ms: u64, cx: &mut TestAppContext) {
    cx.executor().advance_clock(Duration::from_millis(ms));
    frame(window, cx);
}

/// Where something that names itself is painted.
fn painted(
    window: &WindowHandle<AppShell>,
    selector: &'static str,
    cx: &mut TestAppContext,
) -> Option<PxBounds> {
    VisualTestContext::from_window((*window).into(), cx).debug_bounds(selector)
}

/// `event.dataTransfer.dropEffect = found.aim.effect` and the aim's
/// `'@media (prefers-reduced-motion: reduce)': { transition: 'none' }` of `PaneCanvas.tsx`:
/// over an aim the pointer says what letting go does, away from one it is the drag's own
/// again; and the box of the aim travels to its next place unless less motion was asked for.
/// Here the pointer kept the shape the drag began with, and the box always travelled.
#[gpui::test]
fn the_pointer_says_what_an_aim_does_and_the_aim_stays_put_where_less_motion_is_asked(
    cx: &mut TestAppContext,
) {
    use muxus_app::state::canvas_drop::DropKind;
    use muxus_ui::gpui_kit::CursorStyle;

    use crate::ui::canvas_drop::aim_cursor;

    assert_eq!(aim_cursor(DropKind::Move), CursorStyle::ClosedHand);
    assert_eq!(aim_cursor(DropKind::Copy), CursorStyle::DragCopy);

    let fx = Fixture::start(|_| {});
    let (window, ids) = window_with(&fx, &["a", "b"], cx);
    let canvas_at = |x: f32, y: f32, cx: &mut TestAppContext| {
        let canvas = window
            .update(cx, |shell, _, _| shell.geometry.canvas.get())
            .unwrap();
        point(
            canvas.origin.x + canvas.size.width * x,
            canvas.origin.y + canvas.size.height * y,
        )
    };
    // A move of what is held, and what the window made of it before anything is drawn.
    let hold_over = |at: Point<Pixels>, cx: &mut TestAppContext| {
        VisualTestContext::from_window(window.into(), cx).simulate_mouse_move(
            at,
            MouseButton::Left,
            Modifiers::none(),
        );
        window
            .update(cx, |shell, _, _| {
                let canvas = &shell.tab_motion.canvas;
                (canvas.aim.is_some(), canvas.travels())
            })
            .unwrap()
    };
    let pointer = |cx: &mut TestAppContext| cx.update(|cx| cx.active_drag_cursor_style());

    // The tab behind is picked up: the pointer is the drag's own.
    let from = tab_bounds(&window, &ids[0], cx).center();
    VisualTestContext::from_window(window.into(), cx).simulate_mouse_down(
        from,
        MouseButton::Left,
        Modifiers::none(),
    );
    frames(&window, cx);
    hold_over(from + point(px(6.), px(0.)), cx);
    frames(&window, cx);
    let own = pointer(cx);
    assert_ne!(own, Some(CursorStyle::ClosedHand));

    // Over the right of the pane in view: letting go there moves the tab.
    let (right, left) = (canvas_at(0.9, 0.5, cx), canvas_at(0.1, 0.5, cx));
    assert_eq!(
        hold_over(right, cx),
        (true, false),
        "an aim that appears is there"
    );
    frames(&window, cx);
    assert_eq!(pointer(cx), Some(CursorStyle::ClosedHand));
    let at_the_right = painted(&window, "drop-aim", cx).expect("the box of the aim");
    // To the other side: the box travels there over its 90 ms (`transition: … 90ms` of
    // the aim), on the application's clock: it sets off from where it was, no time passes
    // by itself, half-way it is between the two places, and then it is there.
    assert_eq!(hold_over(left, cx), (true, true));
    frames(&window, cx);
    assert_eq!(pointer(cx), Some(CursorStyle::ClosedHand));
    let setting_off = painted(&window, "drop-aim", cx).expect("the box of the aim");
    assert_eq!(setting_off, at_the_right);
    pass(&window, 45, cx);
    let on_its_way = painted(&window, "drop-aim", cx).expect("the box of the aim");
    assert!(
        on_its_way.left() < at_the_right.left(),
        "{on_its_way:?} from {at_the_right:?}"
    );
    pass(&window, 45, cx);
    let at_the_left = painted(&window, "drop-aim", cx).expect("the box of the aim");
    assert!(at_the_left.left() < on_its_way.left());
    pass(&window, 500, cx);
    assert_eq!(painted(&window, "drop-aim", cx), Some(at_the_left));

    // Back over the tab's own place in the row: no aim, and the pointer the drag began with.
    assert!(!hold_over(from, cx).0);
    frames(&window, cx);
    assert_eq!(pointer(cx), own.or(Some(CursorStyle::Arrow)));

    // Less motion asked for: the box is at its next place at once.
    cx.update(|cx| cx.set_reduce_motion(true));
    assert_eq!(hold_over(right, cx), (true, false));
    frames(&window, cx);
    assert_eq!(hold_over(left, cx), (true, false));
    frames(&window, cx);
    assert_eq!(pointer(cx), Some(CursorStyle::ClosedHand));
    VisualTestContext::from_window(window.into(), cx).simulate_mouse_up(
        left,
        MouseButton::Left,
        Modifiers::none(),
    );
    frames(&window, cx);
}

/// `TabSlides` (the FLIP animation of `useTabReorder`): a tab that changes its place in its
/// row slides there over 160 ms, measured on the application's clock: it sets off from
/// where it was drawn, no time passes by itself, and when the time is up it stands in its
/// place. The slides read the machine's clock before, so a test could only clear them.
#[gpui::test]
fn a_tab_that_changes_its_place_slides_there_on_the_applications_clock(cx: &mut TestAppContext) {
    use muxus_app::features::notices::tab_strip::SLIDE_DURATION;
    use muxus_app::state::tab_state::Edge;

    let fx = Fixture::start(|_| {});
    let (window, ids) = window_with(&fx, &["a", "b", "c"], cx);
    let pane = window
        .update(cx, |shell, _, _| {
            shell.tabs.tab(&ids[0]).expect("the tab").pane_id.clone()
        })
        .unwrap();
    let offset = |cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, cx| {
                let row = shell.row_of_pane(&pane);
                shell.tab_slide_offset(&row, &ids[0], muxus_ui::clock::now(cx))
            })
            .unwrap()
    };
    let drawn_at = |cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, _| {
                shell.geometry.tabs.borrow()[&ids[0]].left()
            })
            .unwrap()
    };
    // At rest: whatever slid when the tabs opened has arrived.
    pass(&window, 500, cx);
    assert_eq!(offset(cx), 0.);
    let first_place = drawn_at(cx);

    // The first tab goes behind the last: it is drawn where it was, and slides from there.
    window
        .update(cx, |shell, _, cx| {
            assert!(shell.tabs.reorder_tab(&ids[0], &ids[2], Edge::After));
            shell.tabs_changed(cx);
        })
        .unwrap();
    frames(&window, cx);
    let setting_off = offset(cx);
    assert!(
        setting_off < -50.,
        "from its old place to the left: {setting_off}"
    );
    assert_eq!(drawn_at(cx), first_place);
    frames(&window, cx);
    assert_eq!(offset(cx), setting_off, "no time passes by itself");
    pass(&window, SLIDE_DURATION.as_millis() as u64 / 2, cx);
    let half_way = offset(cx);
    assert!(
        half_way > setting_off && half_way < 0.,
        "{setting_off} then {half_way}"
    );
    assert!(drawn_at(cx) > first_place);
    pass(&window, SLIDE_DURATION.as_millis() as u64 / 2, cx);
    assert_eq!(offset(cx), 0.);
    let last_place = drawn_at(cx);
    assert!(last_place > first_place + px(50.));
    pass(&window, 500, cx);
    assert_eq!(drawn_at(cx), last_place);
}

/// `transition: box-shadow` of a row of tabs (150 ms): the accent's line under a row that
/// would open what is dragged over it grows in, and fades out once the row would not, while
/// the wash comes and goes at once. Here the line was there and gone from one frame to the
/// next.
#[gpui::test]
fn the_line_under_a_row_that_takes_a_drop_fades_in_and_out(cx: &mut TestAppContext) {
    let fx = Fixture::start(|_| {});
    let (window, ids) = window_with(&fx, &["a"], cx);
    let pane = window
        .update(cx, |shell, _, _| {
            shell.tabs.tab(&ids[0]).expect("the tab").pane_id.clone()
        })
        .unwrap();
    let open_in = |pane: Option<&str>, cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, cx| {
                shell.tab_motion.open_in = pane.map(str::to_owned);
                cx.notify();
            })
            .unwrap();
        frame(&window, cx);
    };
    let height = |selector: &'static str, cx: &mut TestAppContext| {
        painted(&window, selector, cx).map(|line| line.size.height)
    };
    let between = |height: Option<Pixels>| height.is_some_and(|h| h > px(0.) && h < px(2.));
    assert_eq!(height("strip-open-in", cx), None);

    // The row would open what is dragged: its line sets off from nothing (a row of the
    // canvas has no line of its own), is part of the way half-way through, and is the
    // accent's 2px once the 150 ms are through.
    open_in(Some(&pane), cx);
    assert_eq!(height("strip-open-in", cx), Some(px(0.)));
    // No time passes by itself: another frame shows the same.
    frame(&window, cx);
    assert_eq!(height("strip-open-in", cx), Some(px(0.)));
    pass(&window, 75, cx);
    let half_way = height("strip-open-in", cx);
    assert!(between(half_way), "{half_way:?}");
    pass(&window, 75, cx);
    assert_eq!(height("strip-open-in", cx), Some(px(2.)));

    // It would no longer: the line leaves from all it was, and is gone when the fade is
    // through.
    open_in(None, cx);
    assert_eq!(height("strip-open-in", cx), None);
    assert_eq!(height("strip-open-in-leaving", cx), Some(px(2.)));
    pass(&window, 75, cx);
    let half_way = height("strip-open-in-leaving", cx);
    assert!(between(half_way), "{half_way:?}");
    pass(&window, 75, cx);
    assert_eq!(height("strip-open-in-leaving", cx), None);
    assert_eq!(height("strip-open-in", cx), None);

    // A line that turns around on its way goes back from where it is, and has less way to
    // go: early on its way in it is gone again after the time that left half of a whole
    // line showing, above.
    open_in(Some(&pane), cx);
    pass(&window, 30, cx);
    let turned_at = height("strip-open-in", cx).expect("the line, early on its way in");
    assert!(turned_at < px(2.), "{turned_at:?}");
    open_in(None, cx);
    assert_eq!(height("strip-open-in-leaving", cx), Some(turned_at));
    pass(&window, 75, cx);
    assert_eq!(height("strip-open-in-leaving", cx), None);
}

/// `transition: border-color 120ms` of a sheet and `opacity 120ms, background-color 120ms`
/// of the line of a divider (`PaneCanvas.tsx`, `SplitDivider.tsx`): the outline of the pane
/// that takes the focus comes in 120 ms and the one of the pane that loses it goes in as
/// long, and so does the line of a divider that is reached for. Here they changed from one
/// frame to the next.
#[gpui::test]
fn the_edge_of_a_sheet_and_the_line_of_a_divider_take_120_ms_to_change(cx: &mut TestAppContext) {
    use muxus_app::state::tab_menu::TabMenuAction;
    use muxus_app::state::workspace_layout::PaneDirection;
    use muxus_ui::color::alpha;
    use muxus_ui::theme::ActiveTheme;

    let fx = Fixture::start(|_| {});
    let (window, ids) = window_with(&fx, &["web-01"], cx);
    // Two panes side by side: the one in focus wears the accent's outline.
    window
        .update(cx, |shell, window, cx| {
            shell.prefs.active_pane_border = true;
            let split = TabMenuAction::Split(PaneDirection::Right);
            shell.run_tab_menu_action(&ids[0], split, window, cx);
            for tab in &mut shell.tabs.tabs {
                tab.connect_on_mount = false;
            }
        })
        .unwrap();
    frames(&window, cx);
    pass(&window, 120, cx);
    let (focused, other, split) = window
        .update(cx, |shell, _, _| {
            let focused = shell.tabs.active_pane_id.clone();
            let mut panes = shell.tabs.tabs.iter().map(|tab| tab.pane_id.clone());
            let other = panes.find(|pane| *pane != focused).expect("a second pane");
            let plan = muxus_app::state::pane_canvas::plan_canvas(&shell.tabs, None, false);
            let split = plan.dividers.first().expect("a divider").split_id.clone();
            (focused, other, split)
        })
        .unwrap();
    let edge = |pane: &str, cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, cx| {
                shell.canvas.edge_of(pane, muxus_ui::clock::now(cx))
            })
            .unwrap()
            .expect("the sheet's edge")
    };
    let plain = window
        .update(cx, |_, _, cx| cx.theme().palette.sidebar_edge)
        .unwrap();
    // The accent over what the sheet shows.
    let accent = edge(&focused, cx).0;
    assert_ne!(accent, plain);
    assert_eq!(edge(&focused, cx), (accent, false));
    assert_eq!(edge(&other, cx), (plain, false));

    // The focus goes to the other pane: both edges set off from what they showed, are
    // between the two colors half-way through, still on their way a millisecond short of
    // the 120, and there with it.
    window
        .update(cx, |shell, _, cx| {
            shell.tabs.focus_pane(&other);
            shell.tabs_changed(cx);
        })
        .unwrap();
    frame(&window, cx);
    let (leaving, coming) = (edge(&focused, cx), edge(&other, cx));
    assert!(leaving.1 && same_color(leaving.0, accent));
    assert!(coming.1 && same_color(coming.0, plain));
    // No time passes by itself: more frames change nothing.
    frames(&window, cx);
    assert_eq!(edge(&focused, cx), leaving);
    pass(&window, 60, cx);
    let (leaving, coming) = (edge(&focused, cx), edge(&other, cx));
    assert!(leaving.1 && !same_color(leaving.0, accent) && !same_color(leaving.0, plain));
    assert!(coming.1 && !same_color(coming.0, accent) && !same_color(coming.0, plain));
    pass(&window, 59, cx);
    assert!(edge(&focused, cx).1 && edge(&other, cx).1);
    pass(&window, 1, cx);
    assert_eq!(edge(&focused, cx), (plain, false));
    assert_eq!(edge(&other, cx), (accent, false));

    // The pointer on the divider between them: its line shows in 120 ms, and goes in as
    // long once the pointer is off it.
    let line = |cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, cx| {
                shell.canvas.line_of(&split, muxus_ui::clock::now(cx))
            })
            .unwrap()
            .expect("the divider's line")
    };
    let primary = window
        .update(cx, |_, _, cx| cx.theme().palette.primary.main)
        .unwrap();
    assert_eq!(line(cx), (alpha(primary, 0.), false));
    let selector: &'static str = Box::leak(format!("split-divider-{split}").into_boxed_str());
    let handle = painted(&window, selector, cx).expect("the divider");
    let point_at = |at: Point<Pixels>, cx: &mut TestAppContext| {
        VisualTestContext::from_window(window.into(), cx).simulate_mouse_move(
            at,
            None,
            Modifiers::none(),
        );
        frame(&window, cx);
    };
    point_at(handle.center(), cx);
    frame(&window, cx);
    let setting_off = line(cx);
    assert!(setting_off.1 && same_color(setting_off.0, alpha(primary, 0.)));
    pass(&window, 60, cx);
    let on_its_way_in = line(cx);
    assert!(on_its_way_in.1 && on_its_way_in.0.a > 0.1 && on_its_way_in.0.a < 0.99);
    pass(&window, 60, cx);
    assert_eq!(line(cx), (primary, false));
    point_at(handle.center() + point(px(200.), px(0.)), cx);
    frame(&window, cx);
    let setting_off = line(cx);
    assert!(setting_off.1 && same_color(setting_off.0, primary));
    pass(&window, 60, cx);
    let on_its_way_out = line(cx);
    assert!(on_its_way_out.1 && on_its_way_out.0.a > 0.01 && on_its_way_out.0.a < 0.9);
    pass(&window, 60, cx);
    assert_eq!(line(cx), (alpha(primary, 0.), false));
}

/// `NestedMenu`: the menus with lists off their rows fade in over 120 ms; the window's other
/// menus are there at once.
#[test]
fn the_menus_with_lists_off_their_rows_fade_in() {
    use crate::ui::shell::ShellMenu;
    use crate::ui::strip::StripMenu;
    use crate::ui::top_bar::nested_menu_fade;

    let position = point(px(10.), px(10.));
    let tab = ShellMenu::Tab {
        tab_id: "a".into(),
        position,
    };
    assert_eq!(nested_menu_fade(&tab), Some(120));
    assert_eq!(
        nested_menu_fade(&ShellMenu::TerminalActions { position }),
        Some(120)
    );
    let layout = ShellMenu::Strip(StripMenu::Layout {
        view_id: None,
        position,
    });
    assert_eq!(nested_menu_fade(&layout), None);
    assert_eq!(nested_menu_fade(&ShellMenu::Workspaces { position }), None);
    assert_eq!(nested_menu_fade(&ShellMenu::StatusBar { position }), None);
}

/// Scene `grouped-panes`: the File browser beside web-01's terminal shows the host's home as
/// the reference picture does (`docs/assets/screenshots/grouped-panes.png`). A scene dials
/// nothing, and its pane said "Connecting…" for ever; now the scene brings the folder along,
/// and the browser shows it in its own order without asking a host for it.
#[gpui::test]
fn the_file_browser_of_the_scene_shows_the_folder_the_scene_brings(cx: &mut TestAppContext) {
    use muxus_app::state::pane_actions::{self, ToolSource};
    use muxus_app::state::tabs::TabStatus;
    use muxus_app::state::workspace_layout::{PaneDirection, PaneTool};

    let fx = Fixture::start(|_| {});
    let (window, ids) = window_with(&fx, &["web-01"], cx);
    let files = window
        .update(cx, |shell, _, cx| {
            let profile = shell.tabs.tabs[0]
                .profile
                .clone()
                .expect("the host's profile");
            let beside = ToolSource {
                source: ids[0].clone(),
                direction: Some(PaneDirection::Right),
            };
            let files = pane_actions::open_tool(
                &mut shell.tabs,
                &profile,
                PaneTool::Files,
                "web-01",
                None,
                Some(&beside),
                None,
            )
            .expect("the files' pane");
            crate::ui::panel_scenes::show_host_files(shell, cx);
            files
        })
        .unwrap();
    frames(&window, cx);
    let (panel, status) = window
        .update(cx, |shell, _, _| {
            let tab = shell.tabs.tabs.iter().find(|tab| tab.id == files);
            (shell.files_pane(&files), tab.map(|tab| tab.status))
        })
        .unwrap();
    assert_eq!(status, Some(TabStatus::Connected));
    let panel = panel.expect("the file browser of the pane");
    let (path, names, fetching) = window
        .update(cx, |_, _, cx| {
            let panel = panel.read(cx);
            (
                panel.current_path(),
                panel.entry_names(),
                panel.is_fetching(),
            )
        })
        .unwrap();
    assert_eq!(path, "/home/deploy");
    assert_eq!(
        names,
        [
            "backups",
            "bin",
            "conf",
            "logs",
            "deploy.sh",
            "docker-compose.yml",
            "README.md"
        ]
    );
    assert!(!fetching, "nothing is asked of a host that is not there");
}

/// Scene `source-control`: the reference picture shows the change of docker-compose.yml
/// opened beside the session (`docs/assets/screenshots/source-control.png`), and the scene
/// showed the panel alone. It opens the change now, with the two versions of the capture
/// (`fakeSourceControl`): they differ by the lines the row of the change counts, and the
/// editor's strip names the comparison as the client's does.
#[test]
fn the_comparison_of_the_scene_is_the_one_its_row_counts() {
    use crate::ui::panel_scenes::{comparison_label, compose_versions, edge};
    use muxus_app::features::source_control::model::{DiffTab, diff_tab_path, working_diff};
    use muxus_core::source_control::SourceControlTarget;

    let (original, modified) = compose_versions();
    let (before, after): (Vec<&str>, Vec<&str>) =
        (original.lines().collect(), modified.lines().collect());
    let gone = before.iter().filter(|line| !after.contains(line)).count();
    let come = after.iter().filter(|line| !before.contains(line)).count();
    let repository = edge();
    let row = repository
        .changes
        .iter()
        .find(|change| change.path == "docker-compose.yml")
        .expect("the change of the scene");
    assert_eq!(
        (row.additions, row.deletions),
        (Some(come as u32), Some(gone as u32))
    );
    assert_eq!((come, gone), (3, 2));
    assert!(modified.contains("edge:2.14.1") && modified.contains("      retries: 3\n"));

    // The index against the working tree, under the name the strip and the heading show.
    let path = diff_tab_path(&DiffTab {
        target: SourceControlTarget::Local,
        root: repository.root.clone(),
        request: working_diff(row),
    });
    let label = comparison_label(&path).expect("a comparison");
    assert_eq!(label.name, "docker-compose.yml (working tree)");
    assert_eq!(
        label.tooltip.as_deref(),
        Some("docker-compose.yml · Index ↔ docker-compose.yml · Working tree")
    );
    assert_eq!(label.icon_name, "docker-compose.yml");
    assert_eq!(
        comparison_label("/home/deploy/edge/docker-compose.yml"),
        None
    );
}

/// `RailItem.tsx` and `Sidebar.tsx`: the ink of an item and the wash of its row change over
/// the rail's 160 ms, the connector fades with the panel over as long, and the corner of the
/// card beside the rail's first item turns over 200 ms. Here they changed from one frame to
/// the next. Where less motion is asked for, they still do.
#[gpui::test]
fn the_colors_of_the_rail_its_connector_and_the_corner_of_the_card_take_their_time(
    cx: &mut TestAppContext,
) {
    use muxus_app::state::sidebar_rail::RailItemId;
    use muxus_app::state::ui::SidebarView;
    use muxus_ui::theme::ActiveTheme;

    let fx = Fixture::start(|_| {});
    let window = main_window(&fx, cx);
    cx.simulate_window_resize(window.into(), size(px(1200.), px(800.)));
    frames(&window, cx);
    let files = RailItemId::View(SidebarView::Files);
    let motion = |reduce: bool, cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, cx| {
                shell
                    .rail
                    .in_motion(files, muxus_ui::clock::now(cx), reduce)
            })
            .unwrap()
    };
    // Longer than anything of the rail takes.
    let rest = |cx: &mut TestAppContext| pass(&window, 320, cx);
    let (plain, lit) = window
        .update(cx, |_, _, cx| {
            let p = cx.theme().palette;
            (p.text.secondary, p.primary.main)
        })
        .unwrap();

    // The hosts in front, beside the rail's first item: the connector is there, the card's
    // corner beside it straight, and the item of the files in the rail's plain ink.
    rest(cx);
    let before = motion(false, cx);
    assert_eq!(before.connector, Some((1., false)));
    assert_eq!(before.corner, Some((0., false)));
    assert_eq!(before.ink, Some((plain, false)));

    // The files come to the front: their item takes the accent and the corner rounds. Both
    // set off from what they showed, the ink is still on its way a millisecond short of the
    // rail's 160 and there with it, and the corner is there after its 200.
    window
        .update(cx, |shell, _, cx| {
            shell.set_sidebar_view(SidebarView::Files, cx)
        })
        .unwrap();
    frame(&window, cx);
    let setting_off = motion(false, cx);
    let (ink, inking) = setting_off.ink.expect("the item's ink");
    assert!(inking && same_color(ink, plain));
    let (radius, turning) = setting_off.corner.expect("the card's corner");
    assert!(turning && radius.abs() < 1e-3, "{radius}");
    // No time passes by itself: more frames change nothing.
    frames(&window, cx);
    assert_eq!(motion(false, cx).ink, setting_off.ink);
    pass(&window, 80, cx);
    let half_way = motion(false, cx);
    let (ink, inking) = half_way.ink.expect("the item's ink");
    assert!(inking && !same_color(ink, plain) && !same_color(ink, lit));
    let (radius, turning) = half_way.corner.expect("the card's corner");
    assert!(turning && radius > 0.5, "{radius}");
    pass(&window, 79, cx);
    assert!(motion(false, cx).ink.is_some_and(|(_, inking)| inking));
    pass(&window, 1, cx);
    let after = motion(false, cx);
    assert_eq!(after.ink, Some((lit, false)));
    assert!(after.corner.is_some_and(|(_, turning)| turning));
    pass(&window, 40, cx);
    let after = motion(false, cx);
    let (rounded, turning) = after.corner.expect("the card's corner");
    assert!(rounded > radius && !turning);

    // The panel closes: the connector fades out and is gone after its time.
    window
        .update(cx, |shell, _, cx| {
            shell.toggle_sidebar_view(SidebarView::Files, cx)
        })
        .unwrap();
    frame(&window, cx);
    let (left, fading) = motion(false, cx).connector.expect("the connector");
    assert!(fading && (left - 1.).abs() < 1e-3, "{left}");
    pass(&window, 80, cx);
    let (left, fading) = motion(false, cx).connector.expect("the connector");
    assert!(fading && left > 0.01 && left < 0.99, "{left}");
    pass(&window, 80, cx);
    assert_eq!(motion(false, cx).connector, Some((0., false)));

    // Where less motion is asked for, the panel opens with everything in its place.
    cx.update(|cx| cx.set_reduce_motion(true));
    window
        .update(cx, |shell, _, cx| {
            shell.toggle_sidebar_view(SidebarView::Hosts, cx)
        })
        .unwrap();
    frame(&window, cx);
    let still = motion(true, cx);
    assert_eq!(still.connector, Some((1., false)));
    assert_eq!(still.ink, Some((plain, false)));
    assert_eq!(still.corner, Some((0., false)));
}

/// `focusTab` of `tab-focus.ts` gives the keyboard back to what had it last in the tab
/// (`lastFocused`), and to the list of files only where nothing had it or where that was a
/// plain text field, in which no shortcut works. Here a files pane that came back to the
/// front always put the keyboard in its list: someone filtering the files had to press the
/// filter again. The filter gets the keyboard back now, and so does a button of the bars or
/// the heading of a column that had it (a page keeps its buttons while their tab is hidden;
/// here the browser keeps their places); the field of the path does not, and neither does
/// a button that cannot be pressed any more.
#[gpui::test]
fn a_files_pane_gives_the_keyboard_back_to_what_had_it_last(cx: &mut TestAppContext) {
    use muxus_app::features::sftp::panel::KeyboardStop;
    use muxus_app::state::pane_actions;
    use muxus_app::state::workspace_layout::PaneTool;

    let fx = Fixture::start(|_| {});
    let (window, ids) = window_with(&fx, &["box"], cx);
    // Where the keyboard is, is told of the window someone works in.
    window
        .update(cx, |_, window, _| window.activate_window())
        .unwrap();
    cx.run_until_parked();
    let terminal = ids[0].clone();
    let files = window
        .update(cx, |shell, _, cx| {
            let files = pane_actions::open_tool(
                &mut shell.tabs,
                &muxus_app::model::local_profile(),
                PaneTool::Files,
                "This computer",
                None,
                None,
                None,
            )
            .expect("the files' tab");
            shell.tabs_changed(cx);
            files
        })
        .unwrap();
    frames(&window, cx);
    let panel = window
        .update(cx, |shell, _, _| shell.files_pane(&files))
        .unwrap()
        .expect("the file browser of the tab");
    let at = |stop: KeyboardStop, cx: &mut TestAppContext| {
        window
            .update(cx, |_, window, cx| {
                panel.read(cx).keyboard_stop(stop, cx).is_focused(window)
            })
            .unwrap()
    };
    let press = |stop: KeyboardStop, cx: &mut TestAppContext| {
        window
            .update(cx, |_, window, cx| {
                let stop = panel.read(cx).keyboard_stop(stop, cx);
                window.focus(&stop, cx);
            })
            .unwrap();
        frames(&window, cx);
    };
    let go_to = |id: &str, cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, cx| {
                shell.tabs.activate(id);
                shell.tabs_changed(cx);
            })
            .unwrap();
        frames(&window, cx);
    };
    let in_terminal = |cx: &mut TestAppContext| {
        window
            .update(cx, |shell, window, cx| {
                let view = shell.terminal_of(&terminal).expect("the terminal");
                view.read(cx).focus_handle().is_focused(window)
            })
            .unwrap()
    };
    assert!(
        at(KeyboardStop::Listing, cx),
        "the tab came to the front when it opened"
    );

    // The filter is pressed, the terminal's tab comes to the front and the files' again:
    // the keyboard is in the filter, as it was.
    press(KeyboardStop::Filter, cx);
    assert!(at(KeyboardStop::Filter, cx));
    go_to(&terminal, cx);
    assert!(in_terminal(cx));
    go_to(&files, cx);
    assert!(
        at(KeyboardStop::Filter, cx),
        "the filter has the keyboard again"
    );
    assert!(!in_terminal(cx));

    // The field of the path is a plain text field: left there, the keyboard comes back to
    // the list, where the shortcuts work.
    press(KeyboardStop::Path, cx);
    assert!(at(KeyboardStop::Path, cx));
    go_to(&terminal, cx);
    go_to(&files, cx);
    assert!(at(KeyboardStop::Listing, cx), "not into a plain text field");

    // And from the list it comes back to the list.
    go_to(&terminal, cx);
    go_to(&files, cx);
    assert!(at(KeyboardStop::Listing, cx));

    // A button of the bars, the button of the views and the heading of a column are no
    // text fields: the one that had the keyboard has it again.
    let stop = |id: &'static str, cx: &mut TestAppContext| {
        window
            .update(cx, |_, _, cx| {
                panel.update(cx, |panel, cx| panel.control_stop(id, cx))
            })
            .unwrap()
    };
    let on = |id: &'static str, cx: &mut TestAppContext| {
        let stop = stop(id, cx);
        window
            .update(cx, |_, window, _| stop.is_focused(window))
            .unwrap()
    };
    let take = |id: &'static str, cx: &mut TestAppContext| {
        let stop = stop(id, cx);
        window
            .update(cx, |_, window, cx| window.focus(&stop, cx))
            .unwrap();
        frames(&window, cx);
    };
    for id in ["sftp-refresh", "sftp-view", "sftp-sort-size"] {
        take(id, cx);
        assert!(on(id, cx));
        go_to(&terminal, cx);
        assert!(in_terminal(cx) && !on(id, cx));
        go_to(&files, cx);
        assert!(on(id, cx), "{id} has the keyboard again");
        assert!(!at(KeyboardStop::Listing, cx) && !in_terminal(cx));
    }
    // And it is the heading on screen that has it: Enter sorts by its column.
    let sorted =
        |cx: &mut TestAppContext| window.update(cx, |_, _, cx| panel.read(cx).sort()).unwrap();
    let before = sorted(cx);
    let mut keys = VisualTestContext::from_window(window.into(), cx);
    keys.simulate_keystrokes("enter");
    // A key presses what has the keyboard when it is let go.
    keys.simulate_event(muxus_ui::gpui_kit::KeyUpEvent {
        keystroke: muxus_ui::gpui_kit::Keystroke::parse("enter").unwrap(),
    });
    frames(&window, cx);
    assert_ne!(sorted(cx), before, "the heading was pressed");

    // A button that cannot be pressed any more when its tab comes back (the folder on
    // screen has no parent) leaves the keyboard to the list.
    let folder = window
        .update(cx, |_, _, cx| panel.read(cx).current_path())
        .unwrap();
    assert_ne!(folder, "/");
    take("sftp-parent", cx);
    assert!(on("sftp-parent", cx));
    go_to(&terminal, cx);
    window
        .update(cx, |_, window, cx| {
            panel.update(cx, |panel, cx| panel.navigate_to("/".into(), window, cx))
        })
        .unwrap();
    go_to(&files, cx);
    assert!(
        at(KeyboardStop::Listing, cx),
        "not to a button that cannot be pressed"
    );
    assert!(!on("sftp-parent", cx));
}

/// A `NestedMenu` that stays on the page when it closes fades out over the 120 ms it faded
/// in (`open={!!ctxMenu}` in `useTerminalClipboard.tsx`, `open={!!terminalMenu}` in
/// `TopBar.tsx`; MUI keeps the menu until its `Fade` is through). The menu of a tab is
/// taken off the page as it closes (`TabStrip.tsx`), so it is gone at once, like the
/// window's other menus. Here every menu was gone from one frame to the next.
#[gpui::test]
fn the_menus_of_a_terminal_fade_out_and_the_menu_of_a_tab_is_gone_at_once(cx: &mut TestAppContext) {
    use crate::ui::shell::ShellMenu;
    use crate::ui::top_bar::nested_menu_fade_out;

    let fx = Fixture::start(|_| {});
    let (window, ids) = window_with(&fx, &["a", "b"], cx);
    let position = point(px(300.), px(200.));
    let show = |menu: Option<ShellMenu>, cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, cx| {
                shell.menu = menu;
                cx.notify();
            })
            .unwrap();
        frame(&window, cx);
    };
    let leaving = |cx: &mut TestAppContext| {
        let kept = window
            .update(cx, |shell, _, _| shell.menu_leaving.is_some())
            .unwrap();
        (kept, painted(&window, "shell-menu-leaving", cx))
    };
    let of_the_selection = ShellMenu::Terminal {
        tab_id: ids[0].clone(),
        position,
        selection: String::new(),
    };
    let of_the_tab = ShellMenu::Tab {
        tab_id: ids[0].clone(),
        position,
    };
    assert_eq!(nested_menu_fade_out(&of_the_selection), Some(120));
    assert_eq!(
        nested_menu_fade_out(&ShellMenu::TerminalActions { position }),
        Some(120)
    );
    assert_eq!(nested_menu_fade_out(&of_the_tab), None);
    assert_eq!(
        nested_menu_fade_out(&ShellMenu::Workspaces { position }),
        None
    );

    // The menu of what a terminal has selected: open, nothing is on its way out.
    show(Some(of_the_selection.clone()), cx);
    assert_eq!(leaving(cx), (false, None));
    // It closes, as the row that was chosen closes it: its picture stays where the menu
    // was, is still there a millisecond short of the 120, and is gone with it.
    show(None, cx);
    let (kept, picture) = leaving(cx);
    assert!(kept);
    let picture = picture.expect("the picture of the menu");
    assert_eq!(picture.origin, position);
    // No time passes by itself: more frames show the same.
    frames(&window, cx);
    assert_eq!(leaving(cx), (true, Some(picture)));
    pass(&window, 60, cx);
    assert_eq!(leaving(cx), (true, Some(picture)));
    pass(&window, 59, cx);
    assert_eq!(leaving(cx), (true, Some(picture)));
    pass(&window, 1, cx);
    assert_eq!(leaving(cx), (false, None));

    // The top bar's menu of the terminal in front, closed by a press beside it.
    show(Some(ShellMenu::TerminalActions { position }), cx);
    window
        .update(cx, |shell, _, cx| shell.close_menu(cx))
        .unwrap();
    frame(&window, cx);
    assert!(leaving(cx).0 && leaving(cx).1.is_some());
    // Another menu opens while it fades: the two are there together for that long.
    pass(&window, 40, cx);
    show(Some(ShellMenu::Workspaces { position }), cx);
    assert!(leaving(cx).0);
    pass(&window, 79, cx);
    assert!(leaving(cx).0);
    pass(&window, 1, cx);
    assert_eq!(leaving(cx), (false, None));
    // And the menu that does not fade leaves nothing behind.
    show(None, cx);
    assert_eq!(leaving(cx), (false, None));

    // The menu of a tab is gone with the frame that closes it.
    show(Some(of_the_tab), cx);
    show(None, cx);
    assert_eq!(leaving(cx), (false, None));

    // The backdrop of a menu is there for as long as the menu fades (measured in the
    // client: every point of the window answers with it for those 120 ms, and a press on a
    // button under it does nothing). A press on the tab behind does not bring it to the
    // front while the terminal's menu is on its way out, and does once it is gone. Here
    // only the menu's own rectangle was covered.
    let in_front = |cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, _| shell.tabs.active_id.clone())
            .unwrap()
    };
    let behind = tab_bounds(&window, &ids[0], cx).center();
    let press_the_tab_behind = |cx: &mut TestAppContext| {
        VisualTestContext::from_window(window.into(), cx)
            .simulate_click(behind, Modifiers::default());
        frame(&window, cx);
    };
    assert_eq!(in_front(cx), Some(ids[1].clone()));
    show(Some(of_the_selection.clone()), cx);
    show(None, cx);
    pass(&window, 119, cx);
    assert!(leaving(cx).0);
    press_the_tab_behind(cx);
    assert_eq!(
        in_front(cx),
        Some(ids[1].clone()),
        "the press went no further"
    );
    pass(&window, 1, cx);
    assert_eq!(leaving(cx), (false, None));
    press_the_tab_behind(cx);
    assert_eq!(in_front(cx), Some(ids[0].clone()));
}

/// `muxus-panel-fill` of `Sidebar.tsx`: a panel that fills the window grows out of the
/// sidebar it was over 200 ms. It is laid out from the first frame where it ends up and as
/// wide as it ends up, and cut to the sidebar's width at first, so nothing in it is laid out
/// anew on the way. Where less motion is asked for it fills at once, and on the way back it
/// is the sidebar again at once: only the panel that fills has the animation. Here the
/// panel filled the window from one frame to the next.
#[gpui::test]
fn a_panel_that_fills_the_window_grows_out_of_the_sidebar_it_was(cx: &mut TestAppContext) {
    use muxus_app::state::flow_geometry::rail_width;
    use muxus_app::state::ui::SidebarView;

    let fx = Fixture::start(|_| {});
    let (window, _) = window_with(&fx, &["a"], cx);
    let fill = |full: bool, cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, cx| {
                if !shell.rail.sidebar.sidebar_panel_open {
                    shell.toggle_sidebar_view(SidebarView::Hosts, cx);
                }
                shell.set_sidebar_full(full, cx);
            })
            .unwrap();
        frame(&window, cx);
    };
    let growth = |cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, cx| {
                shell
                    .rail
                    .fill_share(muxus_ui::clock::now(cx), cx.reduce_motion())
            })
            .unwrap()
    };
    let over_the_panes = |cx: &mut TestAppContext| painted(&window, "sidebar-panel-full", cx);
    let (rail, beside) = window
        .update(cx, |shell, _, _| {
            let rail = rail_width(shell.rail_pinned());
            (rail, shell.prefs.sidebar_width as f32)
        })
        .unwrap();
    assert_eq!(over_the_panes(cx), None);
    assert_eq!(growth(cx), (1., false));

    // The view fills the window: it is on its way, and already lies where it ends up, from
    // a pixel into the rail to the window's far edge.
    fill(true, cx);
    let (share, growing) = growth(cx);
    assert!(growing && share < 1., "{share}");
    let whole = over_the_panes(cx).expect("the panel over the panes");
    assert_eq!((whole.left(), whole.right()), (px(rail - 1.), px(1200.)));
    assert!(
        whole.size.width > px(beside),
        "wider than the sidebar it was"
    );
    // No time passes by itself: more frames show the same.
    frames(&window, cx);
    assert_eq!(growth(cx), (share, true));
    // On its way it lies no differently, it still grows a millisecond short of the 200,
    // and with it it has grown.
    pass(&window, 40, cx);
    let (later, growing) = growth(cx);
    assert!(growing && later > share, "{share} then {later}");
    assert_eq!(over_the_panes(cx), Some(whole));
    pass(&window, 159, cx);
    let (latest, growing) = growth(cx);
    assert!(
        growing && latest > later && latest < 1.,
        "{later} then {latest}"
    );
    pass(&window, 1, cx);
    assert_eq!(growth(cx), (1., false));
    assert_eq!(over_the_panes(cx), Some(whole));

    // The room goes back to the panes from one frame to the next.
    fill(false, cx);
    assert_eq!(over_the_panes(cx), None);
    assert_eq!(growth(cx), (1., false));

    // Where less motion is asked for, the panel fills the window at once.
    cx.update(|cx| cx.set_reduce_motion(true));
    fill(true, cx);
    assert_eq!(growth(cx), (1., false));
    assert_eq!(over_the_panes(cx), Some(whole));
}

/// `prefers-reduced-motion` is live in a page: a change in the system's settings reaches
/// the client at once. Here the system is asked at start-up (the kit's component layers do
/// it), and the desktop portal of Linux tells of a change; macOS and Windows are only read
/// when asked. So the window asks again each time it comes to the front, which it does
/// after a visit to the system's settings, and not when it goes behind. What the system
/// answers cannot be had in a test, which is never told; what is checked is that it is
/// asked, and that asking leaves the flag alone where there is no answer.
#[gpui::test]
fn the_window_asks_again_for_less_motion_when_it_comes_to_the_front(cx: &mut TestAppContext) {
    let fx = Fixture::start(|_| {});
    let (window, _) = window_with(&fx, &["a"], cx);
    let asked =
        |cx: &mut TestAppContext| window.update(cx, |shell, _, _| shell.motion_asked).unwrap();
    let to_the_front = |cx: &mut TestAppContext| {
        window
            .update(cx, |_, window, _| window.activate_window())
            .unwrap();
        cx.run_until_parked();
    };
    let behind = |cx: &mut TestAppContext| {
        VisualTestContext::from_window(window.into(), cx).deactivate_window();
        cx.run_until_parked();
    };
    to_the_front(cx);
    let before = asked(cx);
    assert!(before >= 1, "asked when it came to the front");

    // Behind another window nothing is asked; in front again, once more.
    behind(cx);
    assert_eq!(asked(cx), before);
    to_the_front(cx);
    assert_eq!(asked(cx), before + 1);

    // A flag set by hand (a test's, here) is not undone by the asking.
    cx.update(|cx| cx.set_reduce_motion(true));
    behind(cx);
    to_the_front(cx);
    assert_eq!(asked(cx), before + 2);
    assert!(cx.update(|cx| cx.reduce_motion()));
}

/// `requestCloseTabs(…, { unattended: true })` gets to `comeToFront('unattended', …)` only
/// after its questions are answered with yes: a tab that would have closed by itself and
/// was kept at the question is, from then on, a tab like any other. Here the mark stayed,
/// and when that tab was closed by hand later, the tab that came to the front for it left
/// the keyboard where it was, as if nobody had asked for it.
#[gpui::test]
fn a_tab_kept_at_the_question_no_longer_closes_by_itself(cx: &mut TestAppContext) {
    use crate::ui::confirm::ConfirmEvent;
    use muxus_app::state::tabs::{TabPatch, TabStatus};

    let fx = Fixture::start(|_| {});
    let (window, ids) = window_with(&fx, &["a", "b"], cx);
    let live = ids[1].clone();
    let marked = |cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, _| shell.closes_by_itself(&live))
            .unwrap()
    };
    let closes_by_itself = |cx: &mut TestAppContext| {
        window
            .update(cx, |shell, window, cx| {
                // The model holds it as connected, so its close is asked about.
                let connected = TabPatch {
                    status: Some(TabStatus::Connected),
                    ..TabPatch::default()
                };
                shell.tabs.update(&live, connected);
                shell.prefs.confirm_close_connected = true;
                shell.tab_closes_by_itself(&live, window, cx);
                shell.request_close_tabs(vec![live.clone()], window, cx);
            })
            .unwrap();
        frames(&window, cx);
    };
    let answer = |event: ConfirmEvent, cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, cx| {
                let (dialog, _) = shell.confirm.as_ref().expect("a question on screen");
                dialog.clone().update(cx, |_, cx| cx.emit(event));
            })
            .unwrap();
        frames(&window, cx);
    };

    // Its session ended and it would close: the question is on screen, the tab still
    // marked. No keeps the tab and takes the mark off it.
    closes_by_itself(cx);
    assert!(marked(cx));
    answer(ConfirmEvent::Cancelled, cx);
    window
        .update(cx, |shell, _, _| {
            assert!(shell.tabs.tab(&live).is_some());
            assert!(shell.confirm.is_none());
        })
        .unwrap();
    assert!(
        !marked(cx),
        "kept at the question, it closes like any other tab"
    );

    // A question that another takes the place of was not answered with yes either.
    closes_by_itself(cx);
    assert!(marked(cx));
    window
        .update(cx, |shell, window, cx| {
            shell.request_force_reconnect(&live, window, cx)
        })
        .unwrap();
    frames(&window, cx);
    assert!(!marked(cx));
    answer(ConfirmEvent::Cancelled, cx);

    // Yes closes it, and that is the tab closing by itself.
    closes_by_itself(cx);
    answer(ConfirmEvent::Confirmed { checked: false }, cx);
    window
        .update(cx, |shell, _, _| assert!(shell.tabs.tab(&live).is_none()))
        .unwrap();
    assert!(!marked(cx));
}

/// A host key nobody has seen, as a dial asks about it.
fn host_key_question(host: &str) -> muxus_app::features::forwarding::start::DialPrompt {
    let key = serde_json::json!({
        "host": host,
        "port": 22,
        "fingerprint": "SHA256:test",
        "keyType": "ed25519",
        "state": "new",
    });
    muxus_app::features::forwarding::start::DialPrompt::HostKey(
        serde_json::from_value(key).unwrap(),
    )
}

/// The keys the window's sign-in questions wait under.
fn questions(window: &WindowHandle<AppShell>, cx: &mut TestAppContext) -> Vec<String> {
    window
        .update(cx, |shell, _, _| {
            shell.prompts.iter().map(|(key, _)| key.clone()).collect()
        })
        .unwrap()
}

/// `toggleTunnel` of `QuickLauncherDialog` awaits `startTunnel` before it closes, with the
/// questions of `useDialPrompts`: the launcher stays, the tunnel's row at work, behind the
/// sign-in; a sign-in given up leaves it open, a tunnel that started closes it, and a
/// launcher that goes takes the question still waiting with it. Here the launcher closed
/// before the tunnel was dialed and its question stayed whatever happened.
#[gpui::test]
fn the_launcher_waits_for_its_tunnel_and_takes_its_question_with_it(cx: &mut TestAppContext) {
    use crate::ui::prompts::{PromptAnswer, SessionPrompt};
    use muxus_core::api::{ForwardType, TunnelInput, TunnelSshOptions};

    let fx = Fixture::start(|_| {});
    let (window, _) = window_with(&fx, &["a"], cx);
    let free = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let tunnel = fx
        .runtime
        .block_on(fx.backend.save_tunnel(TunnelInput {
            id: None,
            name: Some("qzx tunnel".into()),
            target: "127.0.0.1".into(),
            ssh_options: Some(TunnelSshOptions {
                // Not the fixture's own user, whose connection a tunnel would share.
                user: Some("someone".into()),
                port: Some(fx.server.port()),
                password_only: Some(true),
                ..Default::default()
            }),
            kind: ForwardType::Dynamic,
            bind_port: free,
            target_host: None,
            target_port: None,
            auto_start: None,
            auto_reconnect: None,
        }))
        .unwrap();
    let open = |cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, _| shell.launcher().is_some())
            .unwrap()
    };
    let busy = |cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, cx| {
                shell
                    .launcher()
                    .is_some_and(|launcher| launcher.read(cx).busy())
            })
            .unwrap()
    };
    let toast = |cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, _| {
                shell.toast.as_ref().map(|toast| toast.status)
            })
            .unwrap()
    };
    // The launcher, the tunnel found by its name, Enter: until its sign-in asks for the
    // password (a host key before it is accepted).
    let start = |cx: &mut TestAppContext| {
        window
            .update(cx, |shell, window, cx| {
                shell.open_launcher(window, cx);
                let launcher = shell.launcher().expect("the launcher");
                launcher.update(cx, |launcher, cx| {
                    launcher.set_query("qzx tunnel", window, cx)
                });
            })
            .unwrap();
        wait_until(
            cx,
            Duration::from_secs(30),
            "the tunnel's row at work",
            |cx| {
                cx.executor().advance_clock(Duration::from_millis(10));
                frames(&window, cx);
                if !busy(cx) {
                    cx.simulate_keystrokes(window.into(), "enter");
                }
                busy(cx)
            },
        );
        wait_until(
            cx,
            Duration::from_secs(30),
            "the password's question",
            |cx| {
                cx.executor().advance_clock(Duration::from_millis(10));
                cx.run_until_parked();
                window
                    .update(cx, |shell, window, cx| {
                        window.refresh();
                        match shell.prompts.first().map(|(_, prompt)| prompt) {
                            Some(SessionPrompt::HostKey(_)) => {
                                shell.sync_prompt_dialog(window, cx);
                                if let Some((dialog, _)) = shell.prompt_dialog.as_ref() {
                                    dialog
                                        .clone()
                                        .update(cx, |_, cx| cx.emit(PromptAnswer::HostKey(true)));
                                }
                                false
                            }
                            Some(SessionPrompt::Auth(_)) => true,
                            _ => false,
                        }
                    })
                    .unwrap()
            },
        );
        frames(&window, cx);
    };

    // The question is on screen and the launcher behind it, its row at work.
    start(cx);
    assert!(open(cx) && busy(cx));
    assert_eq!(questions(&window, cx).len(), 1);
    // The sign-in given up: nothing is said, and the launcher is there to try again.
    window
        .update(cx, |shell, window, cx| {
            shell.sync_prompt_dialog(window, cx);
            let (dialog, _) = shell.prompt_dialog.as_ref().expect("the question");
            dialog
                .clone()
                .update(cx, |_, cx| cx.emit(PromptAnswer::Auth(None)));
        })
        .unwrap();
    wait_until(cx, Duration::from_secs(30), "the start to give up", |cx| {
        cx.executor().advance_clock(Duration::from_millis(10));
        frames(&window, cx);
        !busy(cx)
    });
    assert!(open(cx), "a tunnel that did not start leaves the launcher");
    assert_eq!(toast(cx), None);

    // The launcher goes while the question waits: the question goes with it, answered as
    // given up.
    start(cx);
    window
        .update(cx, |shell, window, cx| {
            shell.close_overlay("launcher", window, cx)
        })
        .unwrap();
    frames(&window, cx);
    assert!(!open(cx));
    assert!(questions(&window, cx).is_empty());
    window
        .update(cx, |shell, _, _| assert!(shell.prompt_dialog.is_none()))
        .unwrap();
    let starts = |cx: &mut TestAppContext| window.update(cx, |shell, _, _| shell.tunnel_starts);
    wait_until(cx, Duration::from_secs(30), "the start to end", |cx| {
        cx.executor().advance_clock(Duration::from_millis(10));
        frames(&window, cx);
        starts(cx).unwrap() == 0
    });
    assert_eq!(toast(cx), None);

    // A launcher opened while a start it did not ask for is still on its way hears nothing
    // of that one's outcome: the question of the first start goes with its launcher, the
    // next launcher is at work on the same tunnel at once, and still is when the first
    // start has ended.
    start(cx);
    window
        .update(cx, |shell, window, cx| {
            shell.close_overlay("launcher", window, cx)
        })
        .unwrap();
    start(cx);
    wait_until(
        cx,
        Duration::from_secs(30),
        "the first start to end",
        |cx| {
            cx.executor().advance_clock(Duration::from_millis(10));
            frames(&window, cx);
            starts(cx).unwrap() == 1
        },
    );
    assert!(open(cx) && busy(cx), "the launcher waits for its own start");
    assert_eq!(toast(cx), None);

    // A tunnel that started takes the launcher with it.
    window
        .update(cx, |shell, _, cx| {
            shell.launcher_tunnel_settled(&tunnel.id, true, cx)
        })
        .unwrap();
    frames(&window, cx);
    assert!(!open(cx));
    assert!(questions(&window, cx).is_empty());
}

/// `useDialPrompts` of `HostMonitorViewImpl`: a host monitor that closes takes the sign-in
/// questions of the connections it started with it, and no others.
#[gpui::test]
fn a_host_monitor_that_closes_takes_its_questions_and_no_others(cx: &mut TestAppContext) {
    use crate::ui::prompts::{PromptReply, SessionPrompt};
    use async_channel::TryRecvError;
    use muxus_app::features::forwarding::start::{DialAnswer, DialPrompt};
    use muxus_app::features::host_monitor::view::HostMonitorEvent;

    let fx = Fixture::start(|_| {});
    let (window, _) = window_with(&fx, &["a"], cx);
    let monitor = |cx: &mut TestAppContext| {
        let id = window
            .update(cx, |shell, _, cx| {
                shell.tabs.open_monitor();
                shell.tabs_changed(cx);
                shell.tabs.active_id.clone().expect("the monitor's tab")
            })
            .unwrap();
        frames(&window, cx);
        id
    };
    let ask = |tab: &str, host: &str, cx: &mut TestAppContext| {
        let view = window
            .update(cx, |shell, _, _| shell.monitor_of(tab))
            .unwrap()
            .expect("the monitor");
        let (reply, answer) = async_channel::bounded::<DialAnswer>(1);
        let prompt = host_key_question(host);
        view.update(cx, |_, cx| {
            cx.emit(HostMonitorEvent::Prompt { prompt, reply })
        });
        cx.run_until_parked();
        answer
    };
    let tab = monitor(cx);
    let asked = ask(&tab, "b", cx);
    let waiting = ask(&tab, "c", cx);
    // A question from elsewhere in the window waits between them.
    let (reply, other) = async_channel::bounded::<DialAnswer>(1);
    window
        .update(cx, |shell, _, cx| {
            let prompt = match host_key_question("d") {
                DialPrompt::HostKey(challenge) => SessionPrompt::HostKey(challenge),
                DialPrompt::Auth(info) => SessionPrompt::Auth(info),
            };
            let reply = Some(PromptReply::Tunnel(reply));
            shell.queue_prompt("tunnel-prompt:9".into(), prompt, reply, cx);
        })
        .unwrap();
    frames(&window, cx);
    assert_eq!(questions(&window, cx).len(), 3);
    window
        .update(cx, |shell, _, _| assert!(shell.prompt_dialog.is_some()))
        .unwrap();

    window
        .update(cx, |shell, _, cx| {
            shell.close_tabs_now(std::slice::from_ref(&tab), cx)
        })
        .unwrap();
    frames(&window, cx);
    assert_eq!(asked.try_recv(), Err(TryRecvError::Closed));
    assert_eq!(waiting.try_recv(), Err(TryRecvError::Closed));
    assert_eq!(other.try_recv(), Err(TryRecvError::Empty));
    assert_eq!(questions(&window, cx), ["tunnel-prompt:9"]);
}

/// `EnvironmentsPanel` shows the sign-in questions of the hosts it dials in dialogs of its
/// own and lets go of those hosts when it is unmounted: Workloads that closes takes the
/// questions still waiting with it. Shown for another host, it is the same panel.
#[gpui::test]
fn workloads_that_closes_takes_its_questions_with_it(cx: &mut TestAppContext) {
    use async_channel::TryRecvError;
    use muxus_app::features::environments::hub::{EnvironmentsHubEvent, PanelScope};
    use muxus_app::features::forwarding::start::DialAnswer;
    use muxus_app::state::ui::SidebarView;

    let fx = Fixture::start(|_| {});
    let (window, _) = window_with(&fx, &["a"], cx);
    let show = |view: SidebarView, cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, cx| shell.set_sidebar_view(view, cx))
            .unwrap();
        frames(&window, cx);
    };
    let hub = window
        .update(cx, |shell, _, cx| shell.environments_hub(cx))
        .unwrap()
        .expect("the hub");
    let ask = |host: &str, cx: &mut TestAppContext| {
        let (reply, answer) = async_channel::bounded::<DialAnswer>(1);
        let prompt = host_key_question(host);
        hub.update(cx, |_, cx| {
            cx.emit(EnvironmentsHubEvent::Prompt { prompt, reply })
        });
        frames(&window, cx);
        answer
    };
    show(SidebarView::Environments, cx);
    assert!(hub.read_with(cx, |hub, _| hub.panel().is_open()));
    let asked = ask("b", cx);
    let waiting = ask("c", cx);
    assert_eq!(questions(&window, cx).len(), 2);

    // The same panel on one host: nothing is withdrawn.
    hub.update(cx, |hub, cx| {
        hub.set_panel(PanelScope::Host("ssh:a".into()), cx)
    });
    frames(&window, cx);
    assert_eq!(questions(&window, cx).len(), 2);
    assert_eq!(asked.try_recv(), Err(TryRecvError::Empty));

    // Another view takes its place: the panel is gone, and its questions with it.
    show(SidebarView::Hosts, cx);
    assert!(!hub.read_with(cx, |hub, _| hub.panel().is_open()));
    assert!(questions(&window, cx).is_empty());
    assert_eq!(asked.try_recv(), Err(TryRecvError::Closed));
    assert_eq!(waiting.try_recv(), Err(TryRecvError::Closed));
    window
        .update(cx, |shell, _, _| assert!(shell.prompt_dialog.is_none()))
        .unwrap();
}

/// The part of the window that has the keyboard, as far as a test can tell them apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    /// The top bar, the row of tabs or the status bar: no test can ask which.
    Bar,
    Rail,
    Panel,
    Terminal,
}

/// Press `key` from where nothing has the keyboard until the walk is in the terminal, which
/// keeps Tab to itself, and name the part of each stop; the same part again is left out.
fn walk_parts(
    window: &WindowHandle<AppShell>,
    key: &str,
    tab: &str,
    cx: &mut TestAppContext,
) -> Vec<Part> {
    window
        .update(cx, |shell, window, cx| {
            let body = shell.body_focus.clone();
            window.focus(&body, cx);
        })
        .unwrap();
    frames(window, cx);
    let mut parts: Vec<Part> = Vec::new();
    for _ in 0..80 {
        cx.simulate_keystrokes((*window).into(), key);
        frames(window, cx);
        let part = window
            .update(cx, |shell, window, cx| {
                let terminal = shell.terminal_of(tab).expect("the terminal");
                if terminal.read(cx).focus_handle().is_focused(window) {
                    Part::Terminal
                } else if shell.rail.rail_scope(cx).contains_focused(window, cx) {
                    Part::Rail
                } else if shell.rail.panel_scope(cx).contains_focused(window, cx) {
                    Part::Panel
                } else {
                    Part::Bar
                }
            })
            .unwrap();
        if parts.last() != Some(&part) {
            parts.push(part);
        }
        if part == Part::Terminal {
            break;
        }
    }
    parts
}

/// Tab walks the client's window in the order of its document, measured there with Tab and
/// with Shift+Tab: the top bar, the rail, the panel and its grip, the row of tabs, the
/// terminal (which keeps Tab), the status bar; with the sidebar on the right the panes come
/// before the panel and the rail is last of the three (`Sidebar.tsx`: "the rail keeps the
/// window edge on either side"). Here the rail is painted over the row, after the panes,
/// and Tab reached it after them.
#[gpui::test]
fn tab_walks_the_window_in_the_order_of_the_clients_document(cx: &mut TestAppContext) {
    use crate::ui::prefs::Side;

    let fx = Fixture::start(|_| {});
    let (window, ids) = window_with(&fx, &["a"], cx);
    let tab = ids[0].clone();
    assert_eq!(
        walk_parts(&window, "tab", &tab, cx),
        [
            Part::Bar,
            Part::Rail,
            Part::Panel,
            Part::Bar,
            Part::Terminal
        ]
    );
    // Backwards from the end of the window: the status bar, and the terminal before it.
    assert_eq!(
        walk_parts(&window, "shift-tab", &tab, cx),
        [Part::Bar, Part::Terminal]
    );

    window
        .update(cx, |shell, _, cx| {
            shell.prefs.sidebar_position = Side::Right;
            cx.notify();
        })
        .unwrap();
    frames(&window, cx);
    assert_eq!(
        walk_parts(&window, "tab", &tab, cx),
        [Part::Bar, Part::Terminal]
    );
    assert_eq!(
        walk_parts(&window, "shift-tab", &tab, cx),
        [Part::Bar, Part::Rail, Part::Panel, Part::Terminal]
    );
}

/// MUI's `Menu` gives the focus back to what had it when it closes. The window has a body
/// that takes the keyboard when what had it is no longer drawn, and the frame that no longer
/// draws a menu is such a frame: the body took the keys, and the menu, whose turn comes
/// after that frame, found them taken and left them there. After Escape in a menu no key
/// reached what had the keyboard before (the arrows of the hosts' cards did nothing). A menu
/// that is gone at once and one that fades out both give the keyboard back now, closed with
/// Escape or by a press beside them.
#[gpui::test]
fn a_menu_that_closes_gives_the_keyboard_back_to_what_had_it(cx: &mut TestAppContext) {
    use crate::ui::shell::ShellMenu;

    let fx = Fixture::start(|_| {});
    let (window, ids) = window_with(&fx, &["a"], cx);
    window
        .update(cx, |_, window, _| window.activate_window())
        .unwrap();
    cx.run_until_parked();
    // A few frames, with the turn after each that a window's frame loop gives.
    let settle = |cx: &mut TestAppContext| {
        for _ in 0..4 {
            window
                .update(cx, |_, window, cx| {
                    window.refresh();
                    window.simulate_next_frame(cx);
                })
                .unwrap();
            cx.run_until_parked();
        }
    };
    let focused = |cx: &mut TestAppContext| {
        window
            .update(cx, |_, window, cx| window.focused(cx))
            .unwrap()
    };
    let key = |key: &'static str, cx: &mut TestAppContext| {
        let mut keys = VisualTestContext::from_window(window.into(), cx);
        keys.simulate_keystrokes(key);
        keys.simulate_event(muxus_ui::gpui_kit::KeyUpEvent {
            keystroke: muxus_ui::gpui_kit::Keystroke::parse(key).unwrap(),
        });
    };

    // The keyboard is on a control of the window: the first one Tab reaches from the body.
    let body = window
        .update(cx, |shell, window, cx| {
            window.focus(&shell.body_focus, cx);
            shell.body_focus.clone()
        })
        .unwrap();
    settle(cx);
    key("tab", cx);
    settle(cx);
    let thing = focused(cx).expect("a control has the keyboard");
    assert_ne!(thing, body);

    let position = point(px(300.), px(200.));
    let menus = [
        // Gone with the frame that closes it.
        ShellMenu::Tab {
            tab_id: ids[0].clone(),
            position,
        },
        // Fades out over 120 ms.
        ShellMenu::Terminal {
            tab_id: ids[0].clone(),
            position,
            selection: String::new(),
        },
    ];
    for menu in menus {
        let open = |cx: &mut TestAppContext| {
            window
                .update(cx, |shell, _, cx| {
                    shell.menu = Some(menu.clone());
                    cx.notify();
                })
                .unwrap();
            settle(cx);
            let inside = focused(cx).expect("the menu has the keyboard");
            assert!(inside != thing && inside != body);
        };
        let closed = |cx: &mut TestAppContext| {
            window
                .update(cx, |shell, _, _| shell.menu.is_none())
                .unwrap()
        };
        open(cx);
        key("escape", cx);
        settle(cx);
        assert!(closed(cx));
        assert_eq!(focused(cx), Some(thing.clone()), "after Escape");
        pass(&window, 200, cx);
        settle(cx);
        assert_eq!(focused(cx), Some(thing.clone()), "and once it has faded");

        open(cx);
        VisualTestContext::from_window(window.into(), cx)
            .simulate_click(point(px(900.), px(600.)), Modifiers::default());
        settle(cx);
        assert!(closed(cx));
        pass(&window, 200, cx);
        settle(cx);
        assert_eq!(focused(cx), Some(thing.clone()), "after a press beside it");
    }
}

/// The page of a new tab counts its choice through what it lists (`cursor`), and what it
/// lists changes under the hands: the reading of what keeps sessions on this computer puts
/// a card above the tools when it arrives, a host is saved or taken away. The count then
/// stood on another entry, and Enter opened that one (under load the arrows of the page's
/// own test ended one entry short of "Stats" for that reason). The choice the arrows made
/// stays on its entry now; typing still starts over at the first entry.
#[gpui::test]
fn the_choice_of_a_new_tabs_page_stays_on_its_entry_when_the_list_changes(cx: &mut TestAppContext) {
    use muxus_app::model::demo::demo_catalog;
    use muxus_app::state::new_pane::ADD_HOST_KEY;
    use muxus_app::state::pane_actions;
    use muxus_app::state::workspace_layout::PaneDirection;

    let fx = Fixture::start(|_| {});
    let window = main_window(&fx, cx);
    cx.simulate_window_resize(window.into(), size(px(1200.), px(800.)));
    wait_until(cx, Duration::from_secs(20), "the hosts", |cx| {
        window
            .update(cx, |shell, _, _| !shell.catalog.ssh.path.is_empty())
            .unwrap()
    });
    window
        .update(cx, |shell, _, cx| shell.set_catalog(demo_catalog(), cx))
        .unwrap();
    frames(&window, cx);
    let tab = window
        .update(cx, |shell, _, cx| {
            pane_actions::choose_pane(&mut shell.tabs, None, PaneDirection::Right);
            shell.tabs_changed(cx);
            shell.tabs.active_id.clone().expect("the tab that asks")
        })
        .unwrap();
    frames(&window, cx);
    let shown = |cx: &mut TestAppContext| {
        window
            .update(cx, |shell, window, cx| {
                shell.new_pane_shown(&tab, window, cx)
            })
            .unwrap()
            .expect("the page")
    };
    let press = |keys: &str, cx: &mut TestAppContext| {
        cx.simulate_keystrokes(window.into(), keys);
        frames(&window, cx);
    };
    let hosts = |cx: &mut TestAppContext| {
        let page = shown(cx).page;
        let rows = page.hosts.iter();
        rows.map(|row| row.key.clone()).collect::<Vec<_>>()
    };

    // The arrows choose the last host of the list: up from the first entry is "Add host…",
    // and up again the host above it.
    press("up up", cx);
    let listed = hosts(cx);
    assert!(listed.len() > 2, "{listed:?}");
    let last = listed.last().expect("a host").clone();
    assert_eq!(shown(cx).chosen, last);

    // A host above it is taken away: the count through the list would stand on
    // "Add host…" now. The choice is the host it was.
    let gone = listed[0]
        .strip_prefix("ssh:")
        .expect("a saved host")
        .to_owned();
    window
        .update(cx, |shell, _, cx| {
            let mut catalog = demo_catalog();
            catalog.ssh.hosts.retain(|host| host.alias != gone);
            shell.set_catalog(catalog, cx);
        })
        .unwrap();
    frames(&window, cx);
    assert_eq!(hosts(cx).len(), listed.len() - 1);
    assert_eq!(shown(cx).chosen, last, "the choice stays on its entry");
    // And the arrows go on from there.
    press("down", cx);
    assert_eq!(shown(cx).chosen, ADD_HOST_KEY);
    press("up", cx);
    assert_eq!(shown(cx).chosen, last);

    // It comes back: the choice is still that host, one further down.
    window
        .update(cx, |shell, _, cx| shell.set_catalog(demo_catalog(), cx))
        .unwrap();
    frames(&window, cx);
    assert_eq!(shown(cx).chosen, last);

    // The entry that is chosen is taken away itself: the choice is what stands in its
    // place, as the count has it.
    let chosen_host = last.strip_prefix("ssh:").expect("a saved host").to_owned();
    window
        .update(cx, |shell, _, cx| {
            let mut catalog = demo_catalog();
            catalog.ssh.hosts.retain(|host| host.alias != chosen_host);
            shell.set_catalog(catalog, cx);
        })
        .unwrap();
    frames(&window, cx);
    assert_eq!(shown(cx).chosen, ADD_HOST_KEY);

    // Nothing chosen with the arrows: the first entry is the choice, whatever comes to
    // stand there, and typing starts over at it.
    press("down down", cx);
    cx.simulate_input(window.into(), "o");
    frames(&window, cx);
    let typed = shown(cx);
    assert_eq!(typed.chosen, typed.page.key_at(0));
}
