//! The command buttons dialog in a headless window: opened from a button of the bar, it
//! shows that saved command with its name ready to be typed over.

use crate::support;
use crate::workspace_persistence::sandbox;

use gpui::{AppContext, TestAppContext, VisualTestContext};
use muxus_app::features::command_buttons::{CommandButtons, CommandButtonsDialog};
use muxus_app::features::settings::SettingsPrefs;
use muxus_core::preferences::{CommandButton, CommandButtonGroup};
use muxus_store::prefs::PrefsState;
use support::allow_backend_threads;

fn button(id: &str, group: Option<&str>) -> CommandButton {
    CommandButton {
        id: id.into(),
        label: id.into(),
        command: format!("{id} --now"),
        send_enter: true,
        group_id: group.map(str::to_owned),
        color: None,
        secret_id: None,
        shortcut: None,
    }
}

/// Tests have no frame loop: deliver the frame after the one that drew.
fn frame(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();
}

#[gpui::test]
fn opens_at_the_saved_command_a_button_of_the_bar_asked_to_edit(cx: &mut TestAppContext) {
    let sandbox = sandbox();
    allow_backend_threads(cx);
    let backend = sandbox.backend.clone();
    cx.update(|cx| {
        muxus_ui::init(muxus_ui::theme::Mode::Light, cx);
        let mut prefs = PrefsState::default();
        prefs.command_button_groups.push(CommandButtonGroup {
            id: "ops".into(),
            name: "Ops".into(),
        });
        prefs.command_buttons = vec![button("uptime", None), button("restart", Some("ops"))];
        SettingsPrefs::init(backend.clone(), prefs, cx);
    });
    let model = cx.update(|cx| cx.new(|cx| CommandButtons::new(backend.clone(), cx)));
    model.update(cx, |model, _| model.edit_button("restart"));

    let dialog_model = model.clone();
    let (dialog, cx) =
        cx.add_window_view(move |window, cx| CommandButtonsDialog::new(dialog_model, window, cx));
    frame(cx);
    frame(cx);
    dialog.update_in(cx, |dialog, window, cx| {
        assert_eq!(dialog.selected_group(), "ops");
        assert_eq!(
            dialog.focused_field(window, cx).as_deref(),
            Some("label:restart")
        );
    });
    // The command is asked for once: the dialog opened next opens as a whole.
    assert_eq!(
        model.update(cx, |model, _| model.take_button_to_edit()),
        None
    );
    let dialog_model = model.clone();
    let (whole, cx) =
        cx.add_window_view(move |window, cx| CommandButtonsDialog::new(dialog_model, window, cx));
    frame(cx);
    frame(cx);
    whole.update_in(cx, |dialog, window, cx| {
        assert_eq!(dialog.focused_field(window, cx), None);
    });
}
