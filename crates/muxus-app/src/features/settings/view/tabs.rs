//! `components/TabsSection.tsx`: when tabs close, what they show, and how split panes
//! start and look.

use muxus_store::prefs::layout::{
    MAX_INACTIVE_PANE_DIM_STRENGTH, MIN_INACTIVE_PANE_DIM_STRENGTH,
    clamp_inactive_pane_dim_strength, js_round,
};
use muxus_store::prefs::state::TabNumberVisibility;
use muxus_ui::gpui_kit::{AnyElement, Context, IntoElement, Window};
use muxus_ui::theme::ActiveTheme;
use muxus_ui::widgets::SliderRange;

use super::super::texts;
use super::kit::{group, page, row, secondary_text, slider_value};
use super::window::SettingsWindow;
use crate::keymap::chords::IS_MAC;

impl SettingsWindow {
    pub fn tabs(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = *cx.theme();
        let prefs = self.prefs(cx).clone();
        let numbers = self.select_row(
            &theme,
            "Show tab numbers",
            Some("Tab numbers follow the order of the tabs across the window."),
            "tab-numbers",
            200.,
            texts::tab_number_options(IS_MAC)
                .into_iter()
                .map(|(value, text)| (value.to_string(), text.to_string()))
                .collect(),
            match prefs.tab_number_visibility {
                TabNumberVisibility::Shortcut => "shortcut",
                TabNumberVisibility::Always => "always",
            },
            cx,
            |this, value, _, cx| {
                let visibility = if value == "always" {
                    TabNumberVisibility::Always
                } else {
                    TabNumberVisibility::Shortcut
                };
                this.set_prefs(cx, |p| p.tab_number_visibility = visibility);
            },
        );
        let tabs = group("Tabs")
            .row(self.switch_row(
                &theme,
                "settings-confirm-close",
                "Confirm before closing a live terminal",
                Some("Closing a local or SSH terminal ends its shell. For persistent terminals, see Rex & tmux."),
                prefs.confirm_close_connected,
                |p, value| p.confirm_close_connected = value,
            ))
            .row(self.switch_row(
                &theme,
                "settings-confirm-disconnect",
                "Confirm before closing a desktop or device connection",
                Some("Ask before closing an RDP or VNC desktop, a gNMI or NETCONF workbench, or a Telnet or serial console."),
                prefs.confirm_disconnect_on_close,
                |p, value| p.confirm_disconnect_on_close = value,
            ))
            .row(self.switch_row(
                &theme,
                "settings-close-tab-on-exit",
                "Close the tab when its shell exits",
                Some("After exit, logout or Ctrl+D, the tab closes instead of offering to reconnect. A shell that exits with an error, a lost connection, a serial console and a pinned tab stay open."),
                prefs.close_tab_on_clean_exit,
                |p, value| p.close_tab_on_clean_exit = value,
            ))
            .row(self.switch_row(
                &theme,
                "settings-program-status",
                "Show program status on tabs",
                Some("Programs that report their state with OSC 7501, such as coding agents and long builds, mark their tab while they work, when they wait for you, and when they finish or fail."),
                prefs.show_program_status,
                |p, value| p.show_program_status = value,
            ))
            .row(self.switch_row(
                &theme,
                "settings-group-tabs",
                "Use one tab strip for all panes",
                Some("Tabs start ungrouped. \u{201c}Show tab groups\u{201d} at the right end of the tab strip groups them by target or session. Turn this setting off for a separate strip in each pane."),
                prefs.group_tabs,
                |p, value| p.group_tabs = value,
            ))
            .row(numbers)
            .render(&theme);

        let dim = prefs.dim_inactive_panes;
        let strength = clamp_inactive_pane_dim_strength(prefs.inactive_pane_dim_strength);
        // Percent in steps of 5 between the bounds.
        let strength_slider = self.pref_slider(
            "dim-strength",
            strength * 100.,
            SliderRange::new(
                MIN_INACTIVE_PANE_DIM_STRENGTH * 100.,
                MAX_INACTIVE_PANE_DIM_STRENGTH * 100.,
            )
            .step(5.),
            !dim,
            |p, value| p.inactive_pane_dim_strength = value / 100.,
        );
        let panes = group("Split panes")
            .row(self.switch_row(
                &theme,
                "settings-split-inherits",
                "New splits continue the current session",
                Some("Splitting opens a second session on the same host (SSH reuses the live connection). Off: the new pane asks what to start. Serial consoles always ask."),
                prefs.split_inherits_session,
                |p, value| p.split_inherits_session = value,
            ))
            .row(self.switch_row(
                &theme,
                "settings-dim-inactive",
                "Dim inactive panes",
                Some("Fades every pane except the focused one. Multi-exec panes stay emphasized."),
                dim,
                |p, value| p.dim_inactive_panes = value,
            ))
            .row(
                row(&theme, "Dimming strength")
                    .disabled(&theme, "Dimming strength", !dim)
                    .control(strength_slider)
                    .control(slider_value(
                        &theme,
                        format!("{}%", js_round(strength * 100.)),
                        !dim,
                    ))
                    .render(),
            )
            .row(self.switch_row(
                &theme,
                "settings-active-pane-border",
                "Outline the focused pane",
                Some("A thin accent outline around the pane that has focus."),
                prefs.active_pane_border,
                |p, value| p.active_pane_border = value,
            ))
            .render(&theme);

        page(
            &theme,
            "Tabs & panes",
            Some(secondary_text(
                &theme,
                "When tabs close, what they show, and how split panes start and look.",
            )),
            vec![tabs, panes],
        )
        .into_any_element()
    }
}
