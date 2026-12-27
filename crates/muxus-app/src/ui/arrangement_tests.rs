//! What the window's workspace saves of its arrangement, with the window on a backend: the
//! runtime hears of every change to the tabs, as upstream's does of every change to its store
//! (`useTabsStore.subscribe` in `workspace-persistence.ts`).

#[path = "../../tests/it/support/mod.rs"]
mod support;

use std::sync::Arc;
use std::time::Duration;

use gpui::{TestAppContext, WindowHandle};
use muxus_app::data_source::BackendSource;
use muxus_app::features::settings::SettingsPrefs;
use muxus_app::features::workspaces::model::SAVE_DELAY;
use muxus_app::sidebar::folder_prefs::FolderPrefs;
use muxus_app::state::tab_state::Edge;
use muxus_core::api::WorkspaceLayoutV1;
use support::{Fixture, allow_backend_threads, wait_until};

use super::shell::AppShell;

/// A main window on the fixture's backend whose workspace runtime has read what is stored.
fn window(fx: &Fixture, cx: &mut TestAppContext) -> WindowHandle<AppShell> {
    allow_backend_threads(cx);
    let backend = fx.backend.clone();
    cx.update(|cx| {
        muxus_ui::init(muxus_ui::theme::Mode::Light, cx);
        SettingsPrefs::init(backend.clone(), Default::default(), cx);
        super::features::install(&backend, cx);
    });
    let backend = fx.backend.clone();
    let window = cx.add_window(move |window, cx| {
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

/// Tabs "a", "b"... of the host "box" that do not connect, the last one in front.
fn idle_tabs<const N: usize>(
    window: &WindowHandle<AppShell>,
    cx: &mut TestAppContext,
) -> [String; N] {
    window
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
        .unwrap()
}

fn pane_of(window: &WindowHandle<AppShell>, tab: &str, cx: &mut TestAppContext) -> String {
    window
        .update(cx, |shell, _, _| {
            shell.tabs.tab(tab).unwrap().pane_id.clone()
        })
        .unwrap()
}

/// The layout of the workspace the backend stored last.
fn stored(fx: &Fixture) -> Option<WorkspaceLayoutV1> {
    fx.runtime
        .block_on(fx.backend.latest_workspace())
        .unwrap()
        .map(|workspace| workspace.layout)
}

/// Let the autosave's delay pass until the stored layout is as `wanted` says.
fn wait_stored(
    fx: &Fixture,
    what: &str,
    cx: &mut TestAppContext,
    wanted: impl Fn(&WorkspaceLayoutV1) -> bool,
) {
    wait_until(cx, Duration::from_secs(5), what, |cx| {
        cx.executor().advance_clock(SAVE_DELAY);
        cx.run_until_parked();
        stored(fx).is_some_and(|layout| wanted(&layout))
    });
}

/// A click on a tab brings it to the front and changes nothing else. The window drew it and
/// never told the workspace runtime: the stored layout kept the pane that had the focus
/// before, and the tab that was in front, until something else changed the tabs.
#[gpui::test]
fn the_tab_a_click_brought_to_the_front_is_saved(cx: &mut TestAppContext) {
    let fx = Fixture::start(|_| {});
    let window = window(&fx, cx);
    let [a, b] = idle_tabs(&window, cx);
    let (pane_a, pane_b) = (pane_of(&window, &a, cx), pane_of(&window, &b, cx));
    wait_stored(&fx, "the two tabs to be saved", cx, |layout| {
        layout.active_pane_id.as_deref() == Some(pane_b.as_str())
    });

    window
        .update(cx, |shell, window, cx| shell.show_tab(&a, window, cx))
        .unwrap();
    wait_stored(&fx, "the tab in front to be saved", cx, |layout| {
        layout.active_pane_id.as_deref() == Some(pane_a.as_str())
    });
}

/// A tab put elsewhere in its row changes the order of the row and nothing else: no pane on
/// screen, no focus. The runtime was told of changes to those only, so the stored layout
/// kept the old order until something else changed.
#[gpui::test]
fn the_place_of_a_tab_in_its_row_is_saved(cx: &mut TestAppContext) {
    let fx = Fixture::start(|_| {});
    let window = window(&fx, cx);
    let [a, b, c] = idle_tabs(&window, cx);
    let order = |layout: &WorkspaceLayoutV1| -> Vec<String> {
        let mut focus: Vec<_> = layout.group_focus.iter().flatten().collect();
        focus.sort_by_key(|focus| focus.order);
        focus.iter().map(|focus| focus.tab_id.clone()).collect()
    };
    wait_stored(&fx, "the three tabs to be saved", cx, |layout| {
        order(layout) == [a.clone(), b.clone(), c.clone()]
    });

    window
        .update(cx, |shell, _, cx| {
            // All the window had to say of its tabs is said: what follows is the order alone.
            shell.tabs_changed(cx);
            assert!(shell.tabs.reorder_tab(&a, &b, Edge::After));
            shell.tabs_changed(cx);
        })
        .unwrap();
    wait_stored(&fx, "the order of the row to be saved", cx, |layout| {
        order(layout) == [b.clone(), a.clone(), c.clone()]
    });
}
