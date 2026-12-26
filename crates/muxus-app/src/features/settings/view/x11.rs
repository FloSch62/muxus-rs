//! `components/X11Settings.tsx`: the X11 forwarding group of the SSH page. The master
//! switch (off by default on macOS, which needs XQuartz first), the default for hosts
//! without their own ForwardX11, and clipboard sharing for the X server built into Windows.

use muxus_core::api::X11Source;
use muxus_ui::gpui_kit::{AnyElement, Context, IntoElement, ParentElement, Styled, div, px};
use muxus_ui::theme::Theme;

use super::super::texts;
use super::kit::{alert_text, group, outlined_alert, row, secondary_text, skeleton};
use super::window::SettingsWindow;

const DESCRIPTION: &str =
    "Graphical programs started in SSH sessions open their windows on this computer.";

impl SettingsWindow {
    pub fn x11_group(&mut self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let prefs = self.prefs(cx).clone();
        let section = group("X11 forwarding").description(secondary_text(theme, DESCRIPTION));
        let Some(status) = self.data.x11.clone() else {
            return section
                .flush()
                .row(skeleton(theme, 120.).into_any_element())
                .render(theme);
        };
        let enabled = prefs.x11_enabled.unwrap_or(status.defaults.enabled);
        let forward_by_default = prefs
            .x11_forward_by_default
            .unwrap_or(status.defaults.forward_by_default);
        let platform = self
            .data
            .app_info
            .as_ref()
            .map(|info| info.platform.clone());

        let mut master = row(theme, "Enable X11 forwarding")
            .description_text(
                theme,
                "Off: Muxus never requests X11, whatever a host's ForwardX11 says, and shows no X11 hints.",
            )
            .control(self.pref_switch("settings-x11-enabled", enabled, false, |p, value| {
                p.x11_enabled = Some(value)
            }));
        if enabled {
            let (tone, text) = texts::x11_server_status(&status, platform.as_deref());
            master = master.child(div().mt(px(10.)).child(outlined_alert(
                theme,
                tone,
                alert_text(theme, tone, text),
            )));
        }
        let mut section = section.row(master.render()).row(
            row(theme, "Forward X11 by default")
                .disabled(theme, "Forward X11 by default", !enabled)
                .description_text(theme, texts::x11_default_description(status.source))
                .control(self.pref_switch(
                    "settings-x11-default",
                    forward_by_default,
                    !enabled,
                    |p, value| p.x11_forward_by_default = Some(value),
                ))
                .render(),
        );
        if status.source == X11Source::Bundled {
            section = section.row(
                row(theme, "Share the clipboard with X11 apps")
                    .disabled(theme, "Share the clipboard with X11 apps", !enabled)
                    .description_text(
                        theme,
                        "Copy and paste between forwarded windows and Windows. Every server you connect to with X11 forwarding can then read and replace your clipboard, so turn this on only if you trust all of them. Applies to a connection once it has no forwarded windows open.",
                    )
                    .control(self.pref_switch(
                        "settings-x11-clipboard",
                        prefs.x11_clipboard_sharing,
                        !enabled,
                        |p, value| p.x11_clipboard_sharing = value,
                    ))
                    .render(),
            );
        }
        section.render(theme)
    }
}
