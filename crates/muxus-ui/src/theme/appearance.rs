//! The window themes: a port of `client/src/appearance.ts`.
//!
//! Eight themes, four light and four dark. The first of each mode is its default. A theme
//! is the handful of colors below; [`super::Theme::build`] derives everything else
//! from them, as `buildTheme` does in the client. Each theme has a companion terminal
//! scheme (`terminal_scheme`, an id of `muxus_term::palette`), used unless the user pinned a
//! scheme for that mode or host: this is how terminal colors follow the window.

use gpui_kit::Hsla;

use super::Mode;
use crate::color::hex;

/// A theme's id, as the preferences store it (`lightTheme`, `darkTheme`). An id never
/// changes once it has shipped.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum ThemeId {
    #[default]
    Light,
    Cloud,
    Linen,
    Latte,
    Dark,
    Fjord,
    Dracula,
    Nord,
}

impl ThemeId {
    /// The id as stored.
    pub fn as_str(self) -> &'static str {
        match self {
            ThemeId::Light => "light",
            ThemeId::Cloud => "cloud",
            ThemeId::Linen => "linen",
            ThemeId::Latte => "latte",
            ThemeId::Dark => "dark",
            ThemeId::Fjord => "fjord",
            ThemeId::Dracula => "dracula",
            ThemeId::Nord => "nord",
        }
    }

    /// The theme with this stored id, in either mode.
    pub fn parse(id: &str) -> Option<Self> {
        ALL_APP_THEMES
            .iter()
            .map(|theme| theme.id)
            .find(|theme| theme.as_str() == id)
    }

    /// The theme's colors.
    pub fn theme(self) -> &'static AppTheme {
        ALL_APP_THEMES
            .iter()
            .find(|theme| theme.id == self)
            .expect("every theme id has a theme")
    }
}

/// One of a theme's six accent colors, by name: what `syntax` and the status helpers pick.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tone {
    Primary,
    Secondary,
    Success,
    Warning,
    Error,
    Info,
}

/// Which accents a theme's code editors draw keywords, numbers and strings with
/// (`syntax` in appearance.ts; see `editor/monaco-setup.ts`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Syntax {
    pub keyword: Tone,
    pub number: Tone,
    pub string: Tone,
}

impl Syntax {
    /// What a theme without a `syntax` of its own uses.
    pub const DEFAULT: Syntax = Syntax {
        keyword: Tone::Primary,
        number: Tone::Warning,
        string: Tone::Secondary,
    };
}

/// One window theme (`AppTheme`). Colors are CSS hex strings, as the client writes them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AppTheme {
    pub id: ThemeId,
    pub name: &'static str,
    pub mode: Mode,
    /// The terminal scheme that goes with the theme (an id of `muxus_term::palette`).
    pub terminal_scheme: &'static str,
    /// The canvas: top bar, rail, tab strips, status bar and the gutters between sheets.
    pub sidebar: &'static str,
    /// The hairline around a sheet and around what grows out of one.
    pub sidebar_edge: &'static str,
    /// Label color of sidebar rows.
    pub sidebar_ink: &'static str,
    /// What sits on the canvas: the sidebar's panel and every pane.
    pub sheet: &'static str,
    /// Menus, dialogs, cards.
    pub paper: &'static str,
    pub text: &'static str,
    /// Secondary text.
    pub muted: &'static str,
    pub primary: &'static str,
    pub secondary: &'static str,
    pub success: &'static str,
    pub warning: &'static str,
    pub error: &'static str,
    pub info: &'static str,
    pub syntax: Option<Syntax>,
}

impl AppTheme {
    /// An accent of the theme as the client writes it.
    pub fn tone_hex(&self, tone: Tone) -> &'static str {
        match tone {
            Tone::Primary => self.primary,
            Tone::Secondary => self.secondary,
            Tone::Success => self.success,
            Tone::Warning => self.warning,
            Tone::Error => self.error,
            Tone::Info => self.info,
        }
    }

    /// An accent of the theme.
    pub fn tone(&self, tone: Tone) -> Hsla {
        hex(self.tone_hex(tone))
    }

    /// Whether this is one of the two original themes, Light and Dark: they keep neutral
    /// overlays and Monaco's own editor colors (`c.id === c.mode`).
    pub fn is_original(&self) -> bool {
        matches!(self.id, ThemeId::Light | ThemeId::Dark)
    }
}

/// `APP_THEMES.light`: the first is the default light theme.
pub const LIGHT_APP_THEMES: [AppTheme; 4] = [
    AppTheme {
        id: ThemeId::Light,
        name: "Light",
        mode: Mode::Light,
        terminal_scheme: "vscode-light",
        sidebar: "#f1f1f3",
        sidebar_edge: "#dbdbe0",
        sidebar_ink: "#3f3f49",
        sheet: "#ffffff",
        paper: "#ffffff",
        text: "#1c1c21",
        muted: "#666670",
        primary: "#3b66f5",
        secondary: "#0d9488",
        success: "#16a34a",
        warning: "#b07a10",
        error: "#dc2626",
        info: "#2563eb",
        syntax: None,
    },
    AppTheme {
        id: ThemeId::Cloud,
        name: "Cloud",
        mode: Mode::Light,
        terminal_scheme: "vscode-light",
        sidebar: "#edf1f7",
        sidebar_edge: "#d3dae6",
        sidebar_ink: "#354258",
        sheet: "#ffffff",
        paper: "#ffffff",
        text: "#182337",
        muted: "#56657b",
        primary: "#2355c7",
        secondary: "#08756e",
        success: "#0d7649",
        warning: "#895808",
        error: "#c43345",
        info: "#2167b1",
        syntax: None,
    },
    AppTheme {
        id: ThemeId::Linen,
        name: "Linen",
        mode: Mode::Light,
        terminal_scheme: "paper",
        sidebar: "#eee8dd",
        sidebar_edge: "#d9cfbf",
        sidebar_ink: "#514638",
        sheet: "#fcf9f2",
        paper: "#fffcf6",
        text: "#332c26",
        muted: "#6c6053",
        primary: "#a34320",
        secondary: "#356d65",
        success: "#426c37",
        warning: "#855504",
        error: "#bb3444",
        info: "#356789",
        syntax: None,
    },
    AppTheme {
        id: ThemeId::Latte,
        name: "Latte",
        mode: Mode::Light,
        terminal_scheme: "catppuccin-latte",
        sidebar: "#e6e9ef",
        sidebar_edge: "#ccd0da",
        sidebar_ink: "#4c4f69",
        sheet: "#eff1f5",
        paper: "#fafbfe",
        text: "#373a54",
        muted: "#5c5f77",
        primary: "#762fd3",
        secondary: "#0b6b70",
        success: "#2b731e",
        warning: "#965800",
        error: "#b80b31",
        info: "#1856ce",
        syntax: Some(Syntax {
            keyword: Tone::Primary,
            number: Tone::Warning,
            string: Tone::Success,
        }),
    },
];

/// `APP_THEMES.dark`: the first is the default dark theme.
pub const DARK_APP_THEMES: [AppTheme; 4] = [
    AppTheme {
        id: ThemeId::Dark,
        name: "Dark",
        mode: Mode::Dark,
        terminal_scheme: "vscode-dark",
        sidebar: "#1d1d22",
        sidebar_edge: "#393941",
        sidebar_ink: "#ececf0",
        sheet: "#26262c",
        paper: "#2e2e35",
        text: "#ececf0",
        muted: "#b0b0bb",
        primary: "#7b95fc",
        secondary: "#2dd4bf",
        success: "#4ade80",
        warning: "#e7b341",
        error: "#f87171",
        info: "#60a5fa",
        syntax: None,
    },
    AppTheme {
        id: ThemeId::Fjord,
        name: "Fjord",
        mode: Mode::Dark,
        terminal_scheme: "nord",
        sidebar: "#192433",
        sidebar_edge: "#3d526a",
        sidebar_ink: "#d5e5ee",
        sheet: "#243245",
        paper: "#2c3d52",
        text: "#e5f1f8",
        muted: "#aec4d5",
        primary: "#66dfce",
        secondary: "#a3baff",
        success: "#93dba2",
        warning: "#f3c779",
        error: "#ff9391",
        info: "#86c9ff",
        syntax: None,
    },
    AppTheme {
        id: ThemeId::Dracula,
        name: "Dracula",
        mode: Mode::Dark,
        terminal_scheme: "dracula",
        sidebar: "#21222c",
        sidebar_edge: "#44475a",
        sidebar_ink: "#f8f8f2",
        sheet: "#282a36",
        paper: "#323443",
        text: "#f8f8f2",
        muted: "#a4aed5",
        primary: "#bd93f9",
        secondary: "#ff79c6",
        success: "#50fa7b",
        warning: "#f1fa8c",
        error: "#ff7474",
        info: "#8be9fd",
        syntax: Some(Syntax {
            keyword: Tone::Secondary,
            number: Tone::Primary,
            string: Tone::Warning,
        }),
    },
    AppTheme {
        id: ThemeId::Nord,
        name: "Nord",
        mode: Mode::Dark,
        terminal_scheme: "nord",
        sidebar: "#252a34",
        sidebar_edge: "#4c566a",
        sidebar_ink: "#d8dee9",
        sheet: "#2e3440",
        paper: "#3b4252",
        text: "#eceff4",
        muted: "#b7c3d6",
        primary: "#88c0d0",
        secondary: "#d2accc",
        success: "#a3be8c",
        warning: "#ebcb8b",
        error: "#f69aa1",
        info: "#9fbede",
        syntax: Some(Syntax {
            keyword: Tone::Info,
            number: Tone::Secondary,
            string: Tone::Success,
        }),
    },
];

/// `ALL_APP_THEMES`: the light themes, then the dark ones, in the order the pickers list them.
pub static ALL_APP_THEMES: [AppTheme; 8] = [
    LIGHT_APP_THEMES[0],
    LIGHT_APP_THEMES[1],
    LIGHT_APP_THEMES[2],
    LIGHT_APP_THEMES[3],
    DARK_APP_THEMES[0],
    DARK_APP_THEMES[1],
    DARK_APP_THEMES[2],
    DARK_APP_THEMES[3],
];

/// `APP_THEMES[mode]`.
pub fn app_themes(mode: Mode) -> &'static [AppTheme] {
    match mode {
        Mode::Light => &ALL_APP_THEMES[..4],
        Mode::Dark => &ALL_APP_THEMES[4..],
    }
}

/// The pair of themes the preferences remember: **System** follows the OS between them, and
/// choosing a theme of one mode leaves the other mode's choice alone. `None` is that mode's
/// default.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct ThemePreferences {
    /// `lightTheme`.
    pub light_theme: Option<ThemeId>,
    /// `darkTheme`.
    pub dark_theme: Option<ThemeId>,
}

impl ThemePreferences {
    /// The pair as the preferences file stores it (`lightTheme`, `darkTheme`), earlier ids
    /// and unknown ones included.
    pub fn from_saved(light_theme: Option<&str>, dark_theme: Option<&str>) -> Self {
        Self {
            light_theme: light_theme.and_then(|id| saved_theme_id(Mode::Light, id)),
            dark_theme: dark_theme.and_then(|id| saved_theme_id(Mode::Dark, id)),
        }
    }
}

/// `themePreference`: choosing a theme remembers it without changing the other mode's choice.
pub fn theme_preference(theme: &AppTheme) -> ThemePreferences {
    match theme.mode {
        Mode::Light => ThemePreferences {
            light_theme: Some(theme.id),
            dark_theme: None,
        },
        Mode::Dark => ThemePreferences {
            light_theme: None,
            dark_theme: Some(theme.id),
        },
    }
}

/// `themeLabel`: "Light theme", "Fjord dark theme".
pub fn theme_label(theme: &AppTheme) -> String {
    if theme.is_original() {
        format!("{} theme", theme.name)
    } else {
        let mode = match theme.mode {
            Mode::Light => "light",
            Mode::Dark => "dark",
        };
        format!("{} {mode} theme", theme.name)
    }
}

/// `savedThemeId`: a stored id as a theme of `mode`. Earlier dark selections ("classic",
/// "graphite") keep working in saved preferences and backups; an id of the other mode, or
/// one this build does not know, is none.
pub fn saved_theme_id(mode: Mode, value: &str) -> Option<ThemeId> {
    let id = if value == "classic" || value == "graphite" {
        "dark"
    } else {
        value
    };
    app_themes(mode)
        .iter()
        .find(|theme| theme.id.as_str() == id)
        .map(|theme| theme.id)
}

/// `themeForMode`: the theme the preferences choose for `mode`, its default when they
/// choose none (or one of the other mode).
pub fn theme_for_mode(prefs: &ThemePreferences, mode: Mode) -> &'static AppTheme {
    let themes = app_themes(mode);
    let id = match mode {
        Mode::Light => prefs.light_theme,
        Mode::Dark => prefs.dark_theme,
    };
    themes
        .iter()
        .find(|theme| Some(theme.id) == id)
        .unwrap_or(&themes[0])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_four_themes_per_mode_with_the_defaults_first() {
        let ids = |mode| -> Vec<&str> {
            app_themes(mode)
                .iter()
                .map(|theme| theme.id.as_str())
                .collect()
        };
        assert_eq!(ids(Mode::Light), ["light", "cloud", "linen", "latte"]);
        assert_eq!(ids(Mode::Dark), ["dark", "fjord", "dracula", "nord"]);
        assert!(
            app_themes(Mode::Light)
                .iter()
                .all(|t| t.mode == Mode::Light)
        );
        assert!(app_themes(Mode::Dark).iter().all(|t| t.mode == Mode::Dark));
        for theme in &ALL_APP_THEMES {
            assert_eq!(ThemeId::parse(theme.id.as_str()), Some(theme.id));
            assert_eq!(theme.id.theme(), theme);
        }
        assert_eq!(ThemeId::parse("classic"), None);
    }

    #[test]
    fn every_theme_names_its_terminal_scheme() {
        let schemes: Vec<(&str, &str)> = ALL_APP_THEMES
            .iter()
            .map(|theme| (theme.id.as_str(), theme.terminal_scheme))
            .collect();
        assert_eq!(
            schemes,
            [
                ("light", "vscode-light"),
                ("cloud", "vscode-light"),
                ("linen", "paper"),
                ("latte", "catppuccin-latte"),
                ("dark", "vscode-dark"),
                ("fjord", "nord"),
                ("dracula", "dracula"),
                ("nord", "nord"),
            ]
        );
    }

    #[test]
    fn labels_say_the_mode_of_a_theme_that_is_not_the_original() {
        let labels: Vec<String> = ALL_APP_THEMES.iter().map(theme_label).collect();
        assert_eq!(
            labels,
            [
                "Light theme",
                "Cloud light theme",
                "Linen light theme",
                "Latte light theme",
                "Dark theme",
                "Fjord dark theme",
                "Dracula dark theme",
                "Nord dark theme",
            ]
        );
    }

    #[test]
    fn saved_ids_keep_earlier_dark_selections_working() {
        assert_eq!(saved_theme_id(Mode::Dark, "classic"), Some(ThemeId::Dark));
        assert_eq!(saved_theme_id(Mode::Dark, "graphite"), Some(ThemeId::Dark));
        assert_eq!(saved_theme_id(Mode::Light, "cloud"), Some(ThemeId::Cloud));
        // A dark theme is no light theme, and the other way round.
        assert_eq!(saved_theme_id(Mode::Light, "nord"), None);
        assert_eq!(saved_theme_id(Mode::Light, "classic"), None);
        assert_eq!(saved_theme_id(Mode::Dark, "42"), None);
    }

    #[test]
    fn a_mode_without_a_choice_shows_its_default() {
        let none = ThemePreferences::default();
        assert_eq!(theme_for_mode(&none, Mode::Dark).id, ThemeId::Dark);
        assert_eq!(theme_for_mode(&none, Mode::Light).id, ThemeId::Light);
        let fjord = ThemePreferences {
            dark_theme: Some(ThemeId::Fjord),
            ..none
        };
        assert_eq!(theme_for_mode(&fjord, Mode::Dark).id, ThemeId::Fjord);
        assert_eq!(theme_for_mode(&fjord, Mode::Light).id, ThemeId::Light);
        // A choice of the other mode counts as none.
        let mixed = ThemePreferences {
            light_theme: Some(ThemeId::Nord),
            dark_theme: Some(ThemeId::Cloud),
        };
        assert_eq!(theme_for_mode(&mixed, Mode::Light).id, ThemeId::Light);
        assert_eq!(theme_for_mode(&mixed, Mode::Dark).id, ThemeId::Dark);
        let saved = ThemePreferences::from_saved(Some("latte"), Some("graphite"));
        assert_eq!(theme_for_mode(&saved, Mode::Light).id, ThemeId::Latte);
        assert_eq!(theme_for_mode(&saved, Mode::Dark).id, ThemeId::Dark);
    }

    #[test]
    fn choosing_a_theme_remembers_it_for_its_mode_only() {
        let cloud = theme_preference(ThemeId::Cloud.theme());
        assert_eq!(cloud.light_theme, Some(ThemeId::Cloud));
        assert_eq!(cloud.dark_theme, None);
        let nord = theme_preference(ThemeId::Nord.theme());
        assert_eq!(nord.light_theme, None);
        assert_eq!(nord.dark_theme, Some(ThemeId::Nord));
    }

    #[test]
    fn three_themes_pick_their_own_syntax_accents() {
        assert_eq!(ThemeId::Cloud.theme().syntax, None);
        let dracula = ThemeId::Dracula.theme();
        let syntax = dracula.syntax.expect("dracula has a syntax");
        assert_eq!(dracula.tone_hex(syntax.keyword), "#ff79c6");
        assert_eq!(dracula.tone_hex(syntax.number), "#bd93f9");
        assert_eq!(dracula.tone_hex(syntax.string), "#f1fa8c");
        let nord = ThemeId::Nord.theme();
        assert_eq!(nord.tone_hex(nord.syntax.unwrap().keyword), "#9fbede");
        let latte = ThemeId::Latte.theme();
        assert_eq!(latte.tone_hex(latte.syntax.unwrap().string), "#2b731e");
    }
}
