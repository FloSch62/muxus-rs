//! `components/AppearanceSection.tsx`: the window's themes (with `ThemePicker` from
//! its own file), the interface scale, where the sidebar and the command bar dock,
//! and the status bar.

use muxus_store::prefs::PrefsState;
use muxus_store::prefs::layout::{STATUS_BAR_ITEMS, clamp_interface_zoom, with_status_bar_item};
use muxus_store::prefs::state::{CommandBarPosition, SidebarPosition, ThemeMode};
use muxus_ui::gpui_kit::{
    AnyElement, Context, IntoElement, ParentElement, SharedString, Styled, Window, div, px,
};
use muxus_ui::label::label;
use muxus_ui::theme::{ActiveTheme, Theme};
use muxus_ui::widgets::Checkbox;

use super::super::js::number_to_string;
use super::super::texts;
use super::kit::{
    BODY2, BODY2_LINE, ToggleItem, ToggleStyle, caption, group, page, row, secondary_text, snap,
    toggle_group,
};
use super::layout_preview::layout_preview;
use super::window::SettingsWindow;

impl SettingsWindow {
    pub fn appearance(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = *cx.theme();
        let prefs = self.prefs(cx).clone();
        let zoom_in = self.chord("terminal.zoom-in", cx);
        let zoom_out = self.chord("terminal.zoom-out", cx);

        let theme_mode = toggle_group(
            "theme-mode",
            &theme,
            vec![
                ToggleItem::text("Light"),
                ToggleItem::text("System"),
                ToggleItem::text("Dark"),
            ],
            Some(match prefs.theme_mode {
                ThemeMode::Light => 0,
                ThemeMode::Os => 1,
                ThemeMode::Dark => 2,
            }),
            ToggleStyle::TEXT,
            self.pref_toggle(|p, index| {
                p.theme_mode = [ThemeMode::Light, ThemeMode::Os, ThemeMode::Dark][index];
            }),
        );
        let zoom = self.row_select(
            &theme,
            "interface-zoom",
            150.,
            texts::interface_zoom_options(),
            &number_to_string(clamp_interface_zoom(prefs.interface_zoom)),
            false,
            cx,
            |this, value, _, cx| {
                if let Ok(zoom) = value.parse::<f64>() {
                    this.set_prefs(cx, |p| p.interface_zoom = zoom);
                }
            },
        );
        // The picker spans the row: the page's column less the card's edge and padding.
        let picker = self.theme_picker(&theme, &prefs, self.content_width(window) - 34., cx);
        let window_group = group("Window")
            .row(
                row(&theme, "Theme")
                    .description_text(
                        &theme,
                        texts::theme_description(prefs.theme_mode == ThemeMode::Os),
                    )
                    .control(theme_mode)
                    .child(picker)
                    .render(),
            )
            .row(
                row(&theme, "Interface scale")
                    .description_text(
                        &theme,
                        texts::interface_scale_description(zoom_in.as_deref(), zoom_out.as_deref()),
                    )
                    .control(zoom)
                    .render(),
            )
            .render(&theme);

        let layout = self.layout_settings(&theme, &prefs);
        let status_bar = self.status_bar_group(&theme, &prefs);

        page(
            &theme,
            "Appearance",
            Some(secondary_text(
                &theme,
                "Choose your themes, interface scale and window layout.",
            )),
            vec![window_group, layout, status_bar],
        )
        .into_any_element()
    }

    /// Where the sidebar and the command bar dock, beside a live miniature.
    fn layout_settings(&mut self, theme: &Theme, prefs: &PrefsState) -> AnyElement {
        let has_command_buttons =
            !prefs.command_buttons.is_empty() || prefs.command_button_groups.len() > 1;
        let note = texts::command_bar_note(prefs.show_command_bar, has_command_buttons);
        let sidebar_left = prefs.sidebar_position == SidebarPosition::Left;
        let sidebar = toggle_group(
            "layout-sidebar",
            theme,
            vec![
                // The glyph draws its panel on the right; mirrored, it shows the left.
                ToggleItem::icon("Left", "ViewSidebarOutlined", true),
                ToggleItem::icon("Right", "ViewSidebarOutlined", false),
            ],
            Some(if sidebar_left { 0 } else { 1 }),
            ToggleStyle::LAYOUT,
            self.pref_toggle(|p, index| {
                p.sidebar_position = [SidebarPosition::Left, SidebarPosition::Right][index];
            }),
        );
        let bar = toggle_group(
            "layout-command-bar",
            theme,
            vec![
                ToggleItem::icon("Top", "VerticalAlignTop", false),
                ToggleItem::icon("Bottom", "VerticalAlignBottom", false),
            ],
            Some(match prefs.command_bar_position {
                CommandBarPosition::Top => 0,
                CommandBarPosition::Bottom => 1,
            }),
            ToggleStyle::LAYOUT,
            self.pref_toggle(|p, index| {
                p.command_bar_position =
                    [CommandBarPosition::Top, CommandBarPosition::Bottom][index];
            }),
        );
        let rows = div()
            .flex()
            .flex_col()
            .flex_grow(1.)
            .flex_shrink(1.)
            .flex_basis(px(300.))
            .min_w_0()
            .child(
                row(theme, "Sidebar")
                    .description_text(
                        theme,
                        "The rail and its panels: hosts, files, containers and tunnels.",
                    )
                    .control(sidebar)
                    .render(),
            )
            .child(
                row(theme, "Command bar")
                    .description_text(theme, note)
                    .control(bar)
                    .render(),
            );
        let body = div()
            .flex()
            .flex_wrap()
            .items_center()
            .child(div().p(px(16.)).pr(px(4.)).child(layout_preview(
                theme,
                prefs.sidebar_position,
                prefs.command_bar_position,
            )))
            .child(rows);
        div()
            .flex()
            .flex_col()
            .child(group("Layout").flush().row(body).render(theme))
            .child(div().mt(px(8.)).child(caption(
                theme,
                "Right-click empty space in the sidebar, or the command bar itself, to move either one without opening Settings.",
                1.66,
            )))
            .into_any_element()
    }

    fn status_bar_group(&mut self, theme: &Theme, prefs: &PrefsState) -> AnyElement {
        let shown = prefs.show_status_bar;
        let mut items = div().flex().flex_wrap().gap_x(px(16.)).mt(px(8.));
        for item in STATUS_BAR_ITEMS {
            let checked = prefs.status_bar_items.contains(&item);
            let prefs_entity = self.prefs.clone();
            items = items.child(
                div()
                    .flex()
                    .items_center()
                    .flex_grow(1.)
                    .flex_basis(px(160.))
                    .min_w(px(160.))
                    .child(
                        Checkbox::new(
                            SharedString::from(format!("status-item-{}", item.id())),
                            checked,
                        )
                        .small()
                        .disabled(!shown)
                        .on_click(move |_, _, cx| {
                            prefs_entity.update(cx, |model, cx| {
                                model.update(cx, |p| {
                                    p.status_bar_items =
                                        with_status_bar_item(&p.status_bar_items, item, !checked);
                                })
                            });
                        }),
                    )
                    .child(
                        label(item.label())
                            .size(BODY2)
                            .line_height(snap(BODY2_LINE))
                            .color(if shown {
                                theme.palette.text.primary
                            } else {
                                theme.palette.text.disabled
                            }),
                    ),
            );
        }
        group("Status bar")
            .row(self.switch_row(
                theme,
                "settings-status-bar",
                "Show status bar",
                Some("The active session's host along the bottom of the window. SSH hosts are read every few seconds with a short command over the open connection; nothing is installed on them."),
                shown,
                |p, value| p.show_status_bar = value,
            ))
            .row(
                row(theme, "Items")
                    .disabled(theme, "Items", !shown)
                    .description_text(
                        theme,
                        "Right-click the bar to change these without opening Settings.",
                    )
                    .child(items)
                    .render(),
            )
            .render(theme)
    }
}

/// The keybinding overrides in the keymap's shape.
pub fn keybinding_overrides(prefs: &PrefsState) -> crate::keymap::bindings::KeybindingOverrides {
    prefs
        .keybindings
        .iter()
        .map(|(id, chords)| (id.clone(), chords.clone()))
        .collect()
}
