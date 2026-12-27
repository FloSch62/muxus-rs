//! Open ends of the window, closed one by one beside the client: what the wheel does over a
//! row of tabs, and where the keyboard is in a tab that shows files.

// The fixture of the window's tests (`ui/arrangement_tests.rs` brings it in the same way): a
// second module of one file, which the tests of a file of their own cannot avoid.
#[allow(clippy::duplicate_mod)]
#[path = "../../tests/it/support/mod.rs"]
mod support;

use std::sync::Arc;

use gpui::{TestAppContext, WindowHandle};
use muxus_app::data_source::BackendSource;
use muxus_app::features::settings::SettingsPrefs;
use muxus_app::sidebar::folder_prefs::FolderPrefs;
use muxus_ui::gpui_kit::{
    Bounds, Modifiers, Pixels, Point, ScrollDelta, ScrollEvent, ScrollHandle, VisualTestContext,
    point, px, size,
};
use support::{Fixture, allow_backend_threads};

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
