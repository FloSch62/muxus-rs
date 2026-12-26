//! `components/RexSection.tsx`: the page of Rex & tmux. Its settings come with the Rex
//! sessions themselves; until then the page holds the place they go to.

use muxus_ui::gpui_kit::{AnyElement, Context, IntoElement, Window};
use muxus_ui::theme::ActiveTheme;

use super::kit::{page, secondary_text};
use super::window::SettingsWindow;

impl SettingsWindow {
    pub fn rex(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = *cx.theme();
        page(
            &theme,
            "Rex & tmux",
            Some(secondary_text(
                &theme,
                "Detach from a terminal to keep it running on its host and reconnect from any client.",
            )),
            Vec::new(),
        )
        .into_any_element()
    }
}
