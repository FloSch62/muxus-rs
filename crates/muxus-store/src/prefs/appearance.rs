//! Which window theme each appearance uses (`ThemePreferences`, `savedThemeId` and
//! `themeForMode` of `client/src/appearance.ts`).
//!
//! The colours of a theme belong to the interface. The preferences only need to know
//! which themes there are in each mode and the terminal scheme that goes with each.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The themes of the light appearance (`APP_THEMES.light`); the first is the default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LightTheme {
    #[default]
    Light,
    Cloud,
    Linen,
    Latte,
}

/// The themes of the dark appearance (`APP_THEMES.dark`); the first is the default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DarkTheme {
    #[default]
    Dark,
    Fjord,
    Dracula,
    Nord,
}

impl LightTheme {
    pub const ALL: [Self; 4] = [Self::Light, Self::Cloud, Self::Linen, Self::Latte];

    pub fn id(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Cloud => "cloud",
            Self::Linen => "linen",
            Self::Latte => "latte",
        }
    }

    pub fn parse(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|theme| theme.id() == id)
    }

    /// The name the theme is offered under.
    pub fn name(self) -> &'static str {
        match self {
            Self::Light => "Light",
            Self::Cloud => "Cloud",
            Self::Linen => "Linen",
            Self::Latte => "Latte",
        }
    }

    /// The terminal scheme that goes with the theme (`terminalScheme`), used unless a
    /// scheme is pinned for the mode or the host.
    pub fn terminal_scheme(self) -> &'static str {
        match self {
            Self::Light | Self::Cloud => "vscode-light",
            Self::Linen => "paper",
            Self::Latte => "catppuccin-latte",
        }
    }
}

impl DarkTheme {
    pub const ALL: [Self; 4] = [Self::Dark, Self::Fjord, Self::Dracula, Self::Nord];

    pub fn id(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Fjord => "fjord",
            Self::Dracula => "dracula",
            Self::Nord => "nord",
        }
    }

    pub fn parse(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|theme| theme.id() == id)
    }

    /// The name the theme is offered under.
    pub fn name(self) -> &'static str {
        match self {
            Self::Dark => "Dark",
            Self::Fjord => "Fjord",
            Self::Dracula => "Dracula",
            Self::Nord => "Nord",
        }
    }

    /// The terminal scheme that goes with the theme (`terminalScheme`).
    pub fn terminal_scheme(self) -> &'static str {
        match self {
            Self::Dark => "vscode-dark",
            Self::Fjord | Self::Nord => "nord",
            Self::Dracula => "dracula",
        }
    }
}

/// Earlier names of the Dark theme, kept working in saved preferences and backups.
fn renamed(id: &str) -> &str {
    if id == "classic" || id == "graphite" {
        "dark"
    } else {
        id
    }
}

/// `savedThemeId('light', value)`: the light theme a stored value names, if any.
pub fn saved_light_theme(value: &Value) -> Option<LightTheme> {
    LightTheme::parse(renamed(value.as_str()?))
}

/// `savedThemeId('dark', value)`: the dark theme a stored value names, if any.
pub fn saved_dark_theme(value: &Value) -> Option<DarkTheme> {
    DarkTheme::parse(renamed(value.as_str()?))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn reads_the_themes_of_its_own_mode_only() {
        for theme in LightTheme::ALL {
            assert_eq!(saved_light_theme(&json!(theme.id())), Some(theme));
            assert_eq!(saved_dark_theme(&json!(theme.id())), None);
            assert_eq!(serde_json::to_value(theme).unwrap(), json!(theme.id()));
        }
        for theme in DarkTheme::ALL {
            assert_eq!(saved_dark_theme(&json!(theme.id())), Some(theme));
            assert_eq!(saved_light_theme(&json!(theme.id())), None);
            assert_eq!(serde_json::to_value(theme).unwrap(), json!(theme.id()));
        }
        assert_eq!(saved_dark_theme(&json!("missing")), None);
        assert_eq!(saved_dark_theme(&json!(7)), None);
    }

    #[test]
    fn keeps_the_earlier_names_of_the_dark_theme() {
        assert_eq!(saved_dark_theme(&json!("classic")), Some(DarkTheme::Dark));
        assert_eq!(saved_dark_theme(&json!("graphite")), Some(DarkTheme::Dark));
        assert_eq!(saved_light_theme(&json!("classic")), None);
    }
}
