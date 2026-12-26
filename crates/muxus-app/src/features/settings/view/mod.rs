//! The GPUI views of the settings: the window, its sections and the
//! keyboard shortcuts editor.
//!
//! Hook points for the rest of the app:
//! - [`SettingsPrefs::init`] once at startup with the backend and its prefs;
//!   subscribe to the entity for [`PrefsChanged`] to apply changes live.
//! - [`open_settings_window`] from the gear button, menus and deep links
//!   (`SettingsTarget` names a section and an entry in it).
//! - [`ShortcutsDialog`] for the top bar's keyboard button: any window can
//!   mount it (see [`open_shortcuts`] for the settings window's own).
//!
//! [`SettingsPrefs::init`]: super::prefs_model::SettingsPrefs::init
//! [`PrefsChanged`]: super::prefs_model::PrefsChanged

pub mod about;
pub mod appearance;
pub mod behavior;
pub mod color;
pub mod common;
pub mod custom_schemes;
pub mod data;
pub mod debug;
pub mod fields;
pub mod highlighting;
pub mod io;
pub mod keyboard;
pub mod kit;
pub mod layout_preview;
pub mod local_shells;
pub mod logging;
pub mod passwords;
pub mod scheme;
pub mod search;
pub mod shared_sessions;
pub mod shortcuts;
pub mod state;
pub mod terminal;
pub mod window;
pub mod x11;

use muxus_store::prefs::window_state::{
    Rectangle, SETTINGS_WINDOW_SIZE, WindowBounds as PlacedBounds, WindowPlacement,
    load_window_placement, save_window_placement, window_bounds,
};
use muxus_ui::gpui_kit::{
    AnyWindowHandle, App, AppContext, Bounds, Entity, Global, Task, WeakEntity, WindowBounds,
    point, size,
};

use super::prefs_model::SettingsPrefs;
use super::section::SettingsTarget;
pub use shortcuts::ShortcutsDialog;
pub use window::SettingsWindow;

/// The settings window and its view.
pub type SettingsWindowHandle = (AnyWindowHandle, Entity<SettingsWindow>);

/// The one settings window, while it is open or on its way.
#[derive(Default)]
struct OpenSettingsWindow {
    open: Option<(AnyWindowHandle, WeakEntity<SettingsWindow>)>,
    /// GPUI opens a window on a later turn of the event loop. Requests that arrive in
    /// between wait here for that window instead of opening a second one.
    opening: Option<Vec<async_channel::Sender<Option<SettingsWindowHandle>>>>,
}

impl Global for OpenSettingsWindow {}

fn rect(bounds: Bounds<muxus_ui::gpui_kit::Pixels>) -> Rectangle {
    Rectangle {
        x: f64::from(f32::from(bounds.origin.x)),
        y: f64::from(f32::from(bounds.origin.y)),
        width: f64::from(f32::from(bounds.size.width)),
        height: f64::from(f32::from(bounds.size.height)),
    }
}

fn gpui_bounds(rect: Rectangle) -> Bounds<muxus_ui::gpui_kit::Pixels> {
    Bounds {
        origin: point(
            muxus_ui::zoom::window_px(rect.x as f32),
            muxus_ui::zoom::window_px(rect.y as f32),
        ),
        size: size(
            muxus_ui::zoom::window_px(rect.width as f32),
            muxus_ui::zoom::window_px(rect.height as f32),
        ),
    }
}

/// Bring up the settings window (`showSettingsWindow`): focus the open one
/// and show `target` in it, or open it centered over the active window, kept
/// on that window's display, at the size it was last left (and maximized if
/// it was).
///
/// Needs [`SettingsPrefs::init`] to have run; returns `None` otherwise. The window opens
/// whether or not the returned task is kept: the task only tells when the window is there
/// (`None` when it could not open).
pub fn open_settings_window(
    target: Option<SettingsTarget>,
    cx: &mut App,
) -> Option<Task<Option<SettingsWindowHandle>>> {
    let prefs = SettingsPrefs::global(cx)?;
    if let Some((handle, view)) = cx
        .try_global::<OpenSettingsWindow>()
        .and_then(|state| state.open.clone())
        && let Some(view) = view.upgrade()
        && show_in_open_window(handle, &view, target.clone(), cx)
    {
        return Some(Task::ready(Some((handle, view))));
    }
    let (opened_tx, opened_rx) = async_channel::bounded(1);
    if let Some(waiting) = cx.default_global::<OpenSettingsWindow>().opening.as_mut() {
        // The window is on its way for an earlier request: show this one's page in it.
        waiting.push(opened_tx);
        return Some(cx.spawn(async move |cx| {
            let (handle, view) = opened_rx.recv().await.ok()??;
            cx.update(|cx| show_in_open_window(handle, &view, target, cx))
                .then_some((handle, view))
        }));
    }
    let path = prefs
        .read(cx)
        .backend()
        .paths()
        .settings_window_state_file();
    let saved = load_window_placement(&path);
    let owner = cx
        .active_window()
        .and_then(|window| window.update(cx, |_, window, _| window.bounds()).ok())
        .map(rect);
    let areas: Vec<Rectangle> = cx
        .displays()
        .iter()
        .map(|display| rect(display.bounds()))
        .collect();
    let left_size = saved.map_or(SETTINGS_WINDOW_SIZE, |placement| placement.size());
    let placed = window_bounds(left_size, owner, &areas);
    let bounds = match placed {
        PlacedBounds::Placed(rect) => gpui_bounds(rect),
        PlacedBounds::SizeOnly(size_only) => Bounds::centered(
            None,
            size(
                muxus_ui::zoom::window_px(size_only.width as f32),
                muxus_ui::zoom::window_px(size_only.height as f32),
            ),
            cx,
        ),
    };
    let maximized = saved.is_some_and(|placement| placement.maximized);
    let options = muxus_ui::widgets::window_frame::app_window_options(
        "Settings \u{2014} Muxus",
        if maximized {
            WindowBounds::Maximized(bounds)
        } else {
            WindowBounds::Windowed(bounds)
        },
        size(
            muxus_ui::zoom::window_px(560.),
            muxus_ui::zoom::window_px(420.),
        ),
        crate::features::desktop::APP_ID,
    );
    cx.default_global::<OpenSettingsWindow>().opening = Some(vec![opened_tx]);
    let opening = muxus_ui::gpui_kit::open_window(options, cx, move |window, cx| {
        let view = cx.new(|cx| SettingsWindow::new(prefs, target, window, cx));
        let weak = view.downgrade();
        // Unsaved logging edits hold the window, whichever way it is closed.
        muxus_ui::widgets::window_frame::on_close_request(window, cx, move |window, cx| {
            let Some(view) = weak.upgrade() else {
                return true;
            };
            let holds = view.read(cx).nav.holds_unsaved_logging();
            if holds {
                let weak = view.downgrade();
                window.defer(cx, move |window, cx| {
                    if let Some(view) = weak.upgrade() {
                        view.update(cx, |view, cx| view.ask_discard_on_close(window, cx));
                    }
                });
                return false;
            }
            save_placement(window, cx);
            true
        });
        view
    });
    cx.spawn(async move |cx| {
        let opened = opening.await.ok();
        cx.update(|cx| {
            let state = cx.default_global::<OpenSettingsWindow>();
            state.open = opened
                .as_ref()
                .map(|(handle, view)| (*handle, view.downgrade()));
            for waiting in state.opening.take().unwrap_or_default() {
                // A request nobody waits for any more has dropped its receiver.
                let _ = waiting.try_send(opened.clone());
            }
        });
    })
    .detach();
    Some(cx.spawn(async move |_| opened_rx.recv().await.ok().flatten()))
}

/// Show `target` in the open settings window and bring the window to the front. `false`
/// when the window is gone.
fn show_in_open_window(
    handle: AnyWindowHandle,
    view: &Entity<SettingsWindow>,
    target: Option<SettingsTarget>,
    cx: &mut App,
) -> bool {
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |view, cx| {
                if let Some(target) = target {
                    view.show(target, window, cx);
                }
            });
            window.activate_window();
        })
        .is_ok()
}

/// Remember the settings window's size (`saveSettingsWindowPlacement`).
pub fn save_placement(window: &mut muxus_ui::gpui_kit::Window, cx: &mut App) {
    let Some(prefs) = SettingsPrefs::global(cx) else {
        return;
    };
    let path = prefs
        .read(cx)
        .backend()
        .paths()
        .settings_window_state_file();
    let (bounds, maximized) = match window.window_bounds() {
        WindowBounds::Windowed(bounds) => (bounds, false),
        WindowBounds::Maximized(bounds) | WindowBounds::Fullscreen(bounds) => (bounds, true),
    };
    // Placement is a nicety; never block closing on it.
    let _ = save_window_placement(
        &path,
        &WindowPlacement {
            width: f64::from(f32::from(bounds.size.width)),
            height: f64::from(f32::from(bounds.size.height)),
            maximized,
        },
    );
}

/// Open the keyboard shortcuts editor over the settings window (opening the
/// window at the Keyboard section first when needed).
pub fn open_shortcuts(cx: &mut App) {
    let target = SettingsTarget::section(super::section::SettingsSection::Keyboard);
    let Some(opened) = open_settings_window(Some(target), cx) else {
        return;
    };
    cx.spawn(async move |cx| {
        if let Some((handle, view)) = opened.await {
            let _ = handle.update(cx, |_, window, cx| {
                view.update(cx, |view, cx| view.open_shortcuts(window, cx));
            });
        }
    })
    .detach();
}
