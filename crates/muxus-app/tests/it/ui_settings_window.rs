//! The settings window in a headless window system. GPUI opens a window on a later turn of
//! the event loop, so a request can arrive while the window is on its way: it gets that
//! window and its page shows, instead of a second window opening.

#![cfg(unix)]

use crate::support;

use std::cell::RefCell;
use std::rc::Rc;

use gpui::TestAppContext;
use muxus_app::features::settings::{
    SettingsPrefs, SettingsSection, SettingsTarget, open_settings_window,
};
use support::{Fixture, allow_backend_threads, init_ui};

#[gpui::test]
fn requests_made_while_the_settings_window_opens_share_it(cx: &mut TestAppContext) {
    let fx = Fixture::start(|_| {});
    allow_backend_threads(cx);
    let prefs = fx
        .runtime
        .block_on(fx.backend.prefs())
        .expect("the prefs read");
    let answers = Rc::new(RefCell::new(Vec::new()));
    let request = |target: Option<SettingsTarget>, cx: &mut gpui::App| {
        let opened = open_settings_window(target, cx).expect("the prefs are installed");
        let answers = answers.clone();
        cx.spawn(async move |_| {
            let opened = opened.await;
            answers.borrow_mut().push(opened);
        })
        .detach();
    };
    cx.update(|cx| {
        init_ui(&fx.backend, cx);
        SettingsPrefs::init(fx.backend.clone(), prefs, cx);
        request(None, cx);
        request(Some(SettingsTarget::section(SettingsSection::About)), cx);
        assert!(cx.windows().is_empty(), "the window opens on a later turn");
    });
    cx.run_until_parked();

    {
        let answers = answers.borrow();
        let [Some((first, first_view)), Some((second, second_view))] = answers.as_slice() else {
            panic!("both requests get the window; answered: {}", answers.len());
        };
        assert_eq!(first.window_id(), second.window_id());
        assert_eq!(first_view, second_view);
        // The page of the request that came second shows.
        let section = cx.read(|cx| first_view.read(cx).nav.section);
        assert_eq!(section, SettingsSection::About);
    }
    assert_eq!(cx.update(|cx| cx.windows().len()), 1);

    // Once it is open, a request is answered with it right away.
    answers.borrow_mut().clear();
    cx.update(|cx| request(Some(SettingsTarget::section(SettingsSection::Keyboard)), cx));
    cx.run_until_parked();
    let answers = answers.borrow();
    let [Some((_, view))] = answers.as_slice() else {
        panic!("the open window answers; answered: {}", answers.len());
    };
    assert_eq!(
        cx.read(|cx| view.read(cx).nav.section),
        SettingsSection::Keyboard
    );
    assert_eq!(cx.update(|cx| cx.windows().len()), 1);
}
