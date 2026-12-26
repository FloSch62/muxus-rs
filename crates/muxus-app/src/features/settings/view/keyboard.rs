//! `components/KeyboardSection.tsx`: every shortcut, editable in place (the editor is
//! `shortcuts.rs`), and on a Mac what the Option key sends.

use muxus_store::prefs::state::MacOptionAsMeta;
use muxus_ui::gpui_kit::{AnyElement, AppContext, Context, Entity, IntoElement, Window};
use muxus_ui::theme::ActiveTheme;

use super::super::texts;
use super::kit::{group, page, secondary_text};
use super::shortcuts::{SHORTCUTS_DESCRIPTION, ShortcutsDialog, ShortcutsEvent};
use super::window::SettingsWindow;
use crate::keymap::chords::IS_MAC;

impl SettingsWindow {
    pub fn keyboard(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = *cx.theme();
        let prefs = self.prefs(cx).clone();
        let mut parts = Vec::new();
        if IS_MAC {
            let option_key = self.select_row(
                &theme,
                "Option key",
                Some("Meta is the shell's Alt key: Meta+B and Meta+F move by word, Meta+. inserts the last argument. An Option key that sends Meta no longer types the characters your keyboard layout puts on it, such as # or {."),
                "settings-option-key",
                220.,
                texts::MAC_OPTION_OPTIONS
                    .into_iter()
                    .map(|(value, text)| (value.to_string(), text.to_string()))
                    .collect(),
                match prefs.mac_option_as_meta {
                    MacOptionAsMeta::Off => "off",
                    MacOptionAsMeta::Left => "left",
                    MacOptionAsMeta::Right => "right",
                    MacOptionAsMeta::Both => "both",
                },
                cx,
                |this, value, _, cx| {
                    let option = match value.as_str() {
                        "left" => MacOptionAsMeta::Left,
                        "right" => MacOptionAsMeta::Right,
                        "both" => MacOptionAsMeta::Both,
                        _ => MacOptionAsMeta::Off,
                    };
                    this.set_prefs(cx, |p| p.mac_option_as_meta = option);
                },
            );
            parts.push(group("Terminal input").row(option_key).render(&theme));
        }
        // The editor draws into this page, so that a setting found by the search is
        // outlined here like any other.
        let editor = self.shortcut_editor(window, cx);
        parts.extend(editor.update(cx, |editor, cx| editor.settings_parts(&theme, window, cx)));
        page(
            &theme,
            "Keyboard",
            Some(secondary_text(&theme, SHORTCUTS_DESCRIPTION)),
            parts,
        )
        .into_any_element()
    }

    /// The shortcut editor of the Keyboard page, made when the page first shows.
    fn shortcut_editor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ShortcutsDialog> {
        if let Some(editor) = &self.shortcut_editor {
            return editor.clone();
        }
        let prefs = self.prefs.clone();
        let editor = cx.new(|cx| ShortcutsDialog::inline(prefs, window, cx));
        // The editor has no view of its own here: this window draws it.
        let subscription = cx.observe(&editor, |_, _, cx| cx.notify());
        self.keep_subscription(subscription);
        self.shortcut_editor = Some(editor.clone());
        editor
    }

    /// Show the shortcut sheet over this window.
    pub fn open_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.shortcuts.is_some() {
            return;
        }
        let prefs = self.prefs.clone();
        let dialog = cx.new(|cx| ShortcutsDialog::new(prefs, window, cx));
        let subscription =
            cx.subscribe_in(&dialog, window, |this, _, event, window, cx| match event {
                ShortcutsEvent::Close => {
                    this.shortcuts = None;
                    window.focus(&this.focus_handle_ref().clone(), cx);
                    cx.notify();
                }
            });
        self.keep_subscription(subscription);
        self.shortcuts = Some(dialog);
        cx.notify();
    }
}
