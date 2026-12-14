//! Opening the settings window from a click in another window, and closing it
//! with the keyboard.

use gpui::{TestAppContext, WindowOptions};
use muxus_session::{Backend, BackendOptions};
use muxus_ui::gpui_kit::{
    AppContext, Context, IntoElement, Render, Window, WindowBounds, div, point, px, size,
};

use super::*;

/// The window settings open from; it draws nothing itself.
struct Opener;

impl Render for Opener {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

fn settings_window(cx: &mut TestAppContext) -> Option<AnyWindowHandle> {
    cx.update(|cx| {
        cx.try_global::<OpenSettingsWindow>()
            .and_then(|open| open.0.clone())
            .filter(|(_, view)| view.upgrade().is_some())
            .map(|(handle, _)| handle)
    })
}

#[gpui::test]
fn opens_centered_over_its_opener_and_closes_on_the_close_chord(cx: &mut TestAppContext) {
    let data = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let backend =
        Backend::start_blocking(BackendOptions::sandbox(data.path(), home.path())).unwrap();
    cx.executor().allow_parking();
    cx.update(|cx| {
        muxus_ui::init(muxus_ui::theme::Mode::Light, cx);
        SettingsPrefs::init(backend.clone(), Default::default(), cx);
    });
    let owner = Bounds {
        origin: point(px(40.), px(30.)),
        size: size(px(1200.), px(800.)),
    };
    let opener = cx.update(|cx| {
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(owner)),
                ..Default::default()
            },
            |_, cx| cx.new(|_| Opener),
        )
        .unwrap()
    });
    opener
        .update(cx, |_, window, _| window.activate_window())
        .unwrap();
    cx.run_until_parked();
    // As a click does: from inside the opener, which its update holds.
    opener
        .update(cx, |_, _, cx| assert!(show_settings_window(None, cx)))
        .unwrap();
    cx.run_until_parked();

    let handle = settings_window(cx).expect("the settings window opened");
    let bounds = handle.update(cx, |_, window, _| window.bounds()).unwrap();
    assert_eq!(bounds.size, size(px(1000.), px(720.)));
    assert_eq!(bounds.origin, point(px(140.), px(70.)));

    cx.simulate_keystrokes(
        handle,
        if cfg!(target_os = "macos") {
            "cmd-w"
        } else {
            "ctrl-w"
        },
    );
    cx.run_until_parked();
    assert!(
        settings_window(cx).is_none(),
        "the close chord left it open"
    );
}
