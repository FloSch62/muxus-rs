//! `components/TerminalSection.tsx`, the Display page: terminal colors (with
//! `CustomTerminalSchemeSettings` from its own file), the font, the cursor and the
//! scrollback.

use std::rc::Rc;

use muxus_store::prefs::PrefsState;
use muxus_store::prefs::appearance::{DarkTheme, LightTheme};
use muxus_store::prefs::state::{CursorStyle, EffectiveThemeMode};
use muxus_term::palette::terminal_scheme;
use muxus_ui::color::{hex, try_hex};
use muxus_ui::gpui_kit::{
    AnyElement, Context, Focusable, IntoElement, ParentElement, SharedString, Styled, Window, div,
    px,
};
use muxus_ui::theme::{ActiveTheme, Theme};
use muxus_ui::widgets::form_field::FormField;
use muxus_ui::widgets::{Autocomplete, AutocompleteOption, Button, SliderRange};

use super::super::js::{number_to_string, to_fixed};
use super::super::texts;
use super::fields::field;
use super::kit::{
    ToggleItem, ToggleStyle, color_well, group, page, row, secondary_text, slider_value, snap,
    toggle_group,
};
use super::scheme::{
    SchemeMode, custom_terminal_schemes, scheme_label_named, scheme_menu_entries, scheme_value,
};
use super::window::{MenuEntry, SettingsWindow};
use crate::features::settings::palette::INVALID_COLOR_SWATCH;

/// The window theme whose terminal scheme a picker falls back to (`matchTheme`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MatchTheme {
    /// The theme's name.
    pub name: &'static str,
    /// The id of the terminal scheme that goes with the theme.
    pub scheme: &'static str,
    /// The first theme of its mode, Light or Dark (`theme.id === theme.mode`).
    pub original: bool,
}

impl MatchTheme {
    /// The choice that follows the theme: "Match Linen".
    pub fn label(&self) -> String {
        format!("Match {}", self.name)
    }

    /// `terminalThemeDescription`.
    pub fn description(&self) -> String {
        let scheme = terminal_scheme(Some(self.scheme), &[]);
        texts::terminal_theme_description(self.name, self.original, &scheme.name)
    }
}

impl SettingsWindow {
    pub fn terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = *cx.theme();
        let prefs = self.prefs(cx).clone();
        let colors = self.terminal_colors(&theme, &prefs, cx);
        let custom = self.custom_schemes_group(&theme, window, cx);
        let font = self.terminal_font(&theme, &prefs, window, cx);

        let cursor = toggle_group(
            "cursor-style",
            &theme,
            vec![
                ToggleItem::text("\u{2589} Block"),
                ToggleItem::text("\u{2581} Underline"),
                ToggleItem::text("\u{258f} Bar"),
            ],
            Some(match prefs.cursor_style {
                CursorStyle::Block => 0,
                CursorStyle::Underline => 1,
                CursorStyle::Bar => 2,
            }),
            ToggleStyle::MONO,
            self.pref_toggle(|p, index| {
                p.cursor_style =
                    [CursorStyle::Block, CursorStyle::Underline, CursorStyle::Bar][index];
            }),
        );
        let cursor_group = group("Cursor")
            .row(row(&theme, "Cursor style").control(cursor).render())
            .row(self.switch_row(
                &theme,
                "settings-cursor-blink",
                "Blinking cursor",
                None,
                prefs.cursor_blink,
                |p, value| p.cursor_blink = value,
            ))
            .render(&theme);

        let scrollback = number_to_string(prefs.scrollback);
        let scrollback_input = self.input(
            "scrollback",
            || scrollback.clone(),
            None,
            false,
            window,
            cx,
            |this, value, _, cx| {
                let lines = super::super::draft::js_number(&value);
                if lines.fract() == 0. && (0. ..=1_000_000.).contains(&lines) {
                    this.set_prefs(cx, |p| p.scrollback = lines);
                }
            },
        );
        self.sync_input("scrollback", &scrollback, window, cx);
        let buffer = group("Buffer")
            .row(
                row(&theme, "Scrollback lines")
                    .description_text(
                        &theme,
                        "How much output each terminal keeps above the screen.",
                    )
                    .control(
                        field("settings-scrollback", &scrollback_input)
                            .width(140.)
                            .render(&theme, window, cx),
                    )
                    .render(),
            )
            .render(&theme);

        page(
            &theme,
            "Display",
            Some(secondary_text(
                &theme,
                "How terminals look. Changes apply to open terminals right away.",
            )),
            vec![colors, custom, font, cursor_group, buffer],
        )
        .into_any_element()
    }

    fn terminal_colors(
        &mut self,
        theme: &Theme,
        prefs: &PrefsState,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let custom = custom_terminal_schemes(prefs);
        let effective = if theme.mode.is_dark() {
            EffectiveThemeMode::Dark
        } else {
            EffectiveThemeMode::Light
        };
        let scheme = terminal_scheme(Some(prefs.terminal_scheme_id_for_mode(effective)), &custom);
        let scheme_foreground = scheme.theme.foreground.clone();
        let scheme_background = scheme.theme.background.clone();
        // Each mode's picker offers the scheme its window theme brings, as "Match <theme>".
        let light_match = MatchTheme {
            name: prefs.light_theme.name(),
            scheme: prefs.light_theme.terminal_scheme(),
            original: prefs.light_theme == LightTheme::default(),
        };
        let dark_match = MatchTheme {
            name: prefs.dark_theme.name(),
            scheme: prefs.dark_theme.terminal_scheme(),
            original: prefs.dark_theme == DarkTheme::default(),
        };
        let light = self.scheme_select(
            theme,
            "light-terminal-theme",
            &prefs.light_terminal_scheme,
            SchemeMode::Light,
            Some(light_match),
            cx,
            |p, id| {
                p.light_terminal_scheme = id;
            },
        );
        let dark = self.scheme_select(
            theme,
            "dark-terminal-theme",
            &prefs.dark_terminal_scheme,
            SchemeMode::Dark,
            Some(dark_match),
            cx,
            |p, id| {
                p.dark_terminal_scheme = id;
            },
        );
        let text_color = self.color_override_row(
            theme,
            "Text color",
            texts::text_color_description(!prefs.font_color.is_empty()),
            &prefs.font_color,
            &scheme_foreground,
            "font-color",
            cx,
            |p, value| p.font_color = value,
        );
        let background = self.color_override_row(
            theme,
            "Background color",
            texts::background_color_description(!prefs.background_color.is_empty()),
            &prefs.background_color,
            &scheme_background,
            "background-color",
            cx,
            |p, value| p.background_color = value,
        );
        group("Terminal colors")
            .row(
                row(theme, "Light terminal theme")
                    .description_text(theme, light_match.description())
                    .control(div().w(px(280.)).child(light))
                    .render(),
            )
            .row(
                row(theme, "Dark terminal theme")
                    .description_text(theme, dark_match.description())
                    .control(div().w(px(280.)).child(dark))
                    .render(),
            )
            .row(text_color)
            .row(background)
            .render(theme)
    }

    /// `TerminalSchemeSelect` (medium outlined select, no floating label). With
    /// `match_theme`, an empty value is the scheme of that window theme.
    #[allow(clippy::too_many_arguments)]
    pub fn scheme_select(
        &mut self,
        theme: &Theme,
        key: &'static str,
        value: &str,
        first: SchemeMode,
        match_theme: Option<MatchTheme>,
        cx: &mut Context<Self>,
        set: fn(&mut PrefsState, String),
    ) -> AnyElement {
        let prefs = self.prefs(cx).clone();
        let custom = custom_terminal_schemes(&prefs);
        let anchor = self.anchor(key);
        let open = self.menu_open(key);
        let mut entries = Vec::new();
        let mut shown = None;
        if let Some(matched) = match_theme {
            let scheme = terminal_scheme(Some(matched.scheme), &[]).clone();
            let label = matched.label();
            if value.is_empty() {
                shown = Some(
                    scheme_label_named(theme, &scheme, label.clone(), false).into_any_element(),
                );
            }
            entries.push(MenuEntry::Item {
                value: String::new(),
                label: label.clone().into(),
                secondary: None,
                rich: Some(Rc::new(move |theme: &Theme| {
                    scheme_label_named(theme, &scheme, label.clone(), false).into_any_element()
                })),
            });
        }
        entries.extend(scheme_menu_entries(&custom, "", first));
        let shown = shown
            .unwrap_or_else(|| scheme_value(theme, &terminal_scheme(Some(value), &custom).clone()));
        let selected = value.to_string();
        let this = cx.entity().downgrade();
        super::kit::row_select(
            SharedString::from(format!("select-{key}")),
            280.,
            shown,
            open,
            false,
            &anchor,
            theme,
            Rc::new(move |_, cx| {
                let entries = entries.clone();
                let selected = selected.clone();
                let _ = this.update(cx, |this, cx| {
                    this.open_menu(
                        key,
                        280.,
                        Some(390.),
                        entries,
                        Some(selected),
                        Rc::new(move |this, id, _, cx| this.set_prefs(cx, |p| set(p, id))),
                        cx,
                    );
                });
            }),
        )
        .h(px(30. + 33.))
        .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn color_override_row(
        &mut self,
        theme: &Theme,
        title: &str,
        description: &str,
        value: &str,
        scheme_color: &str,
        key: &'static str,
        cx: &mut Context<Self>,
        set: fn(&mut PrefsState, String),
    ) -> AnyElement {
        let shown = if value.is_empty() {
            scheme_color
        } else {
            value
        };
        let color = try_hex(shown).unwrap_or_else(|| hex(INVALID_COLOR_SWATCH));
        let mut setting =
            row(theme, title.to_string()).description_text(theme, description.to_string());
        if !value.is_empty() {
            let prefs = self.prefs.clone();
            setting = setting.control(
                Button::new(
                    SharedString::from(format!("{key}-reset")),
                    "Use scheme color",
                )
                .on_click(move |_, _, cx| {
                    prefs.update(cx, |model, cx| model.update(cx, |p| set(p, String::new())));
                }),
            );
        }
        let initial = shown.to_string();
        let this = cx.entity().downgrade();
        let anchor = self.anchor(key);
        setting
            .control(
                color_well(
                    SharedString::from(format!("{key}-well")),
                    theme,
                    color,
                    34.,
                    28.,
                    Rc::new(move |_, cx| {
                        let initial = initial.clone();
                        let _ = this.update(cx, |this, cx| {
                            this.open_color_picker(
                                key,
                                &initial,
                                Rc::new(move |this, value, cx| {
                                    this.set_prefs(cx, |p| set(p, value));
                                }),
                                cx,
                            );
                        });
                    }),
                )
                .child(muxus_ui::widgets::bounds_probe(&anchor)),
            )
            .render()
    }

    fn terminal_font(
        &mut self,
        theme: &Theme,
        prefs: &PrefsState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let installed = self.state.installed_fonts(cx);
        let installed_refs: Option<Vec<&str>> = installed
            .as_ref()
            .map(|fonts| fonts.iter().map(String::as_str).collect());
        let available = muxus_term::font_catalog::terminal_font_is_available(
            &prefs.font_family,
            installed_refs.as_deref(),
        );
        let (description, error) = texts::font_family_description(
            false,
            available,
            &prefs.font_family,
            installed.is_some(),
        );
        let family = prefs.font_family.clone();
        let input = self.input(
            "font-family",
            || family.clone(),
            None,
            false,
            window,
            cx,
            |this, value, _, cx| this.set_prefs(cx, |p| p.font_family = value),
        );
        self.sync_input("font-family", &prefs.font_family, window, cx);
        self.state.font_input_focused = input.read(cx).focus_handle(cx).is_focused(window);
        // `<Autocomplete freeSolo options={terminalFontFamilies(installed)}>`: any name
        // can be typed; the list offers the bundled, installed and generic families.
        let options: Vec<AutocompleteOption> = muxus_term::font_catalog::terminal_font_families(
            installed_refs.as_deref().unwrap_or(&[]),
        )
        .into_iter()
        .map(AutocompleteOption::new)
        .collect();
        let (picked, cleared) = (self.prefs.clone(), self.prefs.clone());
        let font_field = div().w(px(280.)).child(
            Autocomplete::new(
                "settings-font-family-autocomplete",
                &input,
                FormField::input("settings-font-family", &input)
                    .keep_placeholder()
                    .error(error)
                    .width(280.),
                options,
            )
            .free_solo()
            .loading(installed.is_none())
            .on_pick(move |option, _, cx| {
                let family = option.label.to_string();
                picked.update(cx, |model, cx| model.update(cx, |p| p.font_family = family));
            })
            .on_clear(move |_, cx| {
                cleared.update(cx, |model, cx| model.update(cx, |p| p.font_family.clear()));
            }),
        );
        let description = if error {
            muxus_ui::label::paragraph(description)
                .size(super::kit::CAPTION)
                .line_height(snap(super::kit::CAPTION * 1.5))
                .color(theme.palette.error.main)
                .into_any_element()
        } else {
            muxus_ui::label::paragraph(description)
                .size(super::kit::CAPTION)
                .line_height(snap(super::kit::CAPTION * 1.5))
                .color(theme.palette.text.secondary)
                .into_any_element()
        };
        let font_size = prefs.mono_font_size;
        let line_height = prefs.line_height;
        let size_slider = self.pref_slider(
            "font-size",
            font_size,
            SliderRange::new(8., 24.),
            false,
            |p, value| p.mono_font_size = value,
        );
        let height_slider = self.pref_slider(
            "line-height",
            line_height,
            SliderRange::new(1., 1.6).step(0.05),
            false,
            |p, value| p.line_height = value,
        );
        group("Terminal font")
            .row(
                row(theme, "Font family")
                    .description(description)
                    .control(font_field)
                    .render(),
            )
            .row(
                row(theme, "Font size")
                    .control(size_slider)
                    .control(slider_value(
                        theme,
                        format!("{}px", number_to_string(font_size)),
                        false,
                    ))
                    .render(),
            )
            .row(
                row(theme, "Line height")
                    .control(height_slider)
                    .control(slider_value(theme, to_fixed(line_height, 2), false))
                    .render(),
            )
            .render(theme)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `terminalThemeDescription` for every window theme.
    #[test]
    fn says_which_scheme_a_window_theme_brings() {
        let describe = |name, scheme, original| {
            MatchTheme {
                name,
                scheme,
                original,
            }
            .description()
        };
        let light: Vec<String> = LightTheme::ALL
            .iter()
            .map(|theme| {
                describe(
                    theme.name(),
                    theme.terminal_scheme(),
                    *theme == LightTheme::default(),
                )
            })
            .collect();
        assert_eq!(
            light,
            [
                "Uses Light (VS Code) by default.",
                "Cloud uses Light (VS Code) by default.",
                "Linen uses Paper by default.",
                "Latte uses Catppuccin Latte by default.",
            ]
        );
        let dark: Vec<String> = DarkTheme::ALL
            .iter()
            .map(|theme| {
                describe(
                    theme.name(),
                    theme.terminal_scheme(),
                    *theme == DarkTheme::default(),
                )
            })
            .collect();
        assert_eq!(
            dark,
            [
                "Uses Dark (VS Code) by default.",
                "Fjord uses Nord by default.",
                "Follows the Dracula window theme by default.",
                "Follows the Nord window theme by default.",
            ]
        );
        assert_eq!(
            MatchTheme {
                name: "Linen",
                scheme: "paper",
                original: false
            }
            .label(),
            "Match Linen"
        );
    }
}
