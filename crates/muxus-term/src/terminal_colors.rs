//! The colors of a terminal as a host is told them (port of
//! `client/src/terminal/terminal-colors.ts`): the server that keeps a terminal answers the
//! programs that ask for its colors, and they are this window's.

use crate::palette::TerminalTheme;

/// One palette entry a theme sets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostPaletteColor {
    pub index: u8,
    pub color: String,
}

/// The default foreground, background and cursor, and the palette entries a theme sets, each as
/// `#rrggbb` (`TerminalColors` of the protocol). What is `None` or missing is left to the
/// terminal.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostColors {
    pub foreground: Option<String>,
    pub background: Option<String>,
    pub cursor: Option<String>,
    pub palette: Vec<HostPaletteColor>,
}

/// `#rgb`, `#rrggbb` or `#rrggbbaa` as `#rrggbb`; anything else is not a color a host can be
/// told.
pub fn hex_color(value: &str) -> Option<String> {
    let digits = value.trim().strip_prefix('#')?;
    if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let digits = digits.to_ascii_lowercase();
    match digits.len() {
        3 => Some(format!(
            "#{}",
            digits.chars().flat_map(|c| [c, c]).collect::<String>()
        )),
        6 | 8 => Some(format!("#{}", &digits[..6])),
        _ => None,
    }
}

/// A theme as the colors a host is told (`themeColors`). `extended_ansi` holds the palette
/// from entry 16 on, where a theme sets it; no theme of Muxus does.
pub fn theme_colors(theme: &TerminalTheme, extended_ansi: &[&str]) -> HostColors {
    let ansi = theme.ansi.iter().map(String::as_str);
    let palette = ansi
        .chain(extended_ansi.iter().copied().take(240))
        .enumerate()
        .filter_map(|(index, value)| {
            Some(HostPaletteColor {
                index: u8::try_from(index).ok()?,
                color: hex_color(value)?,
            })
        })
        .collect();
    HostColors {
        foreground: hex_color(&theme.foreground),
        background: hex_color(&theme.background),
        cursor: hex_color(&theme.cursor),
        palette,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Port of the `themeColors` tests of tests/unit/client/rex-replies.test.ts.

    #[test]
    fn writes_colors_the_way_a_host_is_told_them() {
        assert_eq!(hex_color("#FFF").as_deref(), Some("#ffffff"));
        assert_eq!(hex_color(" #1E2A3b ").as_deref(), Some("#1e2a3b"));
        assert_eq!(hex_color("#11223380").as_deref(), Some("#112233"));
        assert_eq!(hex_color("rgb(1, 2, 3)"), None);
        assert_eq!(hex_color("red"), None);
        assert_eq!(hex_color("#12345"), None);
        assert_eq!(hex_color(""), None);
    }

    #[test]
    fn keeps_what_a_theme_sets_and_leaves_the_rest_to_the_terminal() {
        let mut theme = TerminalTheme {
            foreground: "#D6DEEB".into(),
            background: "#011627".into(),
            cursor: "rgba(128, 164, 194, 0.5)".into(),
            cursor_accent: String::new(),
            selection_background: String::new(),
            ansi: Default::default(),
            overview_ruler_border: None,
        };
        theme.ansi[1] = "#ef5350".into();
        theme.ansi[12] = "#82aaff".into();
        let entry = |index, color: &str| HostPaletteColor {
            index,
            color: color.into(),
        };
        assert_eq!(
            theme_colors(&theme, &["#000000", "nope", "#00005f"]),
            HostColors {
                foreground: Some("#d6deeb".into()),
                background: Some("#011627".into()),
                cursor: None,
                palette: vec![
                    entry(1, "#ef5350"),
                    entry(12, "#82aaff"),
                    entry(16, "#000000"),
                    entry(18, "#00005f"),
                ],
            }
        );
        theme.foreground.clear();
        theme.background.clear();
        theme.ansi = Default::default();
        assert_eq!(theme_colors(&theme, &[]), HostColors::default());
    }

    #[test]
    fn tells_every_color_of_a_scheme_of_muxus() {
        let theme = &crate::palette::terminal_scheme(None, &[]).theme;
        let colors = theme_colors(theme, &[]);
        assert!(colors.foreground.is_some() && colors.background.is_some());
        assert_eq!(colors.palette.len(), 16);
    }
}
