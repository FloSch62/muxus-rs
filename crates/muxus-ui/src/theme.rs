//! The Muxus theme: a port of `client/src/theme.ts` together with the MUI
//! defaults it builds on (palette augmentation, action colors, typography
//! scale, shape), resolved to concrete values.
//!
//! The window is a canvas with sheets on it. `palette.sidebar` is the canvas: the top bar,
//! the rail, the tab strips, the status bar and the gutters between the sheets all share
//! it, with no lines between them. `palette.sidebar_sheet` is what sits on it (the
//! sidebar's panel and every pane) and equals `background_default`, so a view never has to
//! know which of the two it is drawn on. `palette.sidebar_edge` is the hairline around a
//! sheet and around what grows out of one (a rail item, a tab): the divider as a solid
//! color, so outlines that meet or cross never double up.
//!
//! [`appearance`] holds the eight window themes (`client/src/appearance.ts`); a [`Theme`]
//! is built from one of them. [`tab_style`] holds how tabs take a color.
//!
//! MUI scales every rem-based size by `fontSize / 14` when the theme sets
//! `typography.fontSize` (13 here), so `pxToRem(20)` is 18.57px, not 20px.
//! [`Typography::px_to_rem`] reproduces that; the variant table below holds
//! the computed sizes, measured in the Electron app's DOM.

pub mod appearance;
pub mod sheet_scope;
pub mod tab_style;

pub use appearance::{
    ALL_APP_THEMES, AppTheme, DARK_APP_THEMES, LIGHT_APP_THEMES, Syntax, ThemeId, ThemePreferences,
    Tone, app_themes, saved_theme_id, theme_for_mode, theme_label, theme_preference,
};

use crate::zoom::px;
use gpui_kit::{App, Global, Hsla, Pixels};

use crate::color::{alpha, contrast_ratio, darken, hex, lighten, rgba8};

/// Light or dark, as `themeMode` resolves.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Mode {
    #[default]
    Light,
    Dark,
}

impl Mode {
    pub fn is_dark(self) -> bool {
        self == Mode::Dark
    }
}

/// Shared layout dimensions (`layout` in theme.ts). Several of these are
/// cross-file contracts, so both sides read the same constant.
pub mod layout {
    /// TopBar toolbar height; the window's title bar uses the same value.
    pub const TOP_BAR_HEIGHT: f32 = 52.;
    /// Minimal draggable title bar retained while focus mode hides application chrome.
    pub const FOCUS_TOP_BAR_HEIGHT: f32 = 32.;
    /// Session sidebar width (`DEFAULT_SIDEBAR_WIDTH`).
    pub const SIDEBAR_WIDTH: f32 = 288.;
    /// Tab strip height under the top bar; the sidebar's panel header and the host
    /// monitor's toolbar are as tall.
    pub const TAB_STRIP_HEIGHT: f32 = 38.;
    /// Themed scrollbar thickness.
    pub const SCROLLBAR_SIZE: f32 = 10.;
    /// Status bar height (`STATUS_BAR_HEIGHT` in StatusBar.tsx).
    pub const STATUS_BAR_HEIGHT: f32 = 26.;
    /// Default SFTP panel width. Deprecated: theme.ts no longer has it (0.18 keeps the
    /// file browser's width with the panel); kept for the code that still reads it here.
    pub const SFTP_PANEL_WIDTH: f32 = 380.;
}

/// A sheet's geometry (`sheet` in theme.ts), shared by the sidebar's panel and the panes:
/// the gap between a sheet and whatever is beside it, its corner radius, and the radius of
/// the concave corners where a rail item or a tab runs into its sheet.
pub mod sheet {
    pub const GAP: f32 = 6.;
    pub const RADIUS: f32 = 10.;
    pub const FILLET: f32 = 10.;
}

/// The rows of a menu (`menuText` in theme.ts), and the windows too low for a menu's full
/// height (`shortWindow`: `@media (max-height: 640px)`).
pub mod menu_text {
    pub const FONT_SIZE: f32 = 13.;
    pub const FONT_WEIGHT: f32 = 450.;
    pub const LETTER_SPACING: f32 = -0.1;
    /// A window at most this tall is a short one.
    pub const SHORT_WINDOW_HEIGHT: f32 = 640.;
}

/// One palette color with MUI's derived variants.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaletteColor {
    pub main: Hsla,
    pub light: Hsla,
    pub dark: Hsla,
    pub contrast_text: Hsla,
}

impl PaletteColor {
    /// MUI `augmentColor`: light = lighten(main, 0.2), dark = darken(main, 0.3),
    /// contrast text white when it reaches a 3:1 ratio, else near-black. A theme may give
    /// its own `dark` and `contrastText`.
    fn augment(main: Hsla, dark: Option<Hsla>, contrast_text: Option<Hsla>) -> Self {
        let white = hex("#fff");
        Self {
            main,
            light: lighten(main, 0.2),
            dark: dark.unwrap_or_else(|| darken(main, 0.3)),
            contrast_text: contrast_text.unwrap_or_else(|| {
                if contrast_ratio(main, white) >= 3. {
                    white
                } else {
                    rgba8(0, 0, 0, 0.87)
                }
            }),
        }
    }
}

/// `palette.text`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextColors {
    pub primary: Hsla,
    pub secondary: Hsla,
    /// The dimmest text tier, keyed off the secondary hue (see theme.ts).
    pub disabled: Hsla,
}

/// `palette.action`: MUI's interaction overlays. The theme sets `active`, `hover` and
/// `selected`: one hover and one selection tint for rows, rail items, tabs and segmented
/// controls, whichever surface they sit on. The rest are MUI's defaults for the mode.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ActionColors {
    pub active: Hsla,
    pub hover: Hsla,
    pub selected: Hsla,
    pub disabled: Hsla,
    pub disabled_background: Hsla,
    pub focus: Hsla,
    pub hover_opacity: f32,
    pub selected_opacity: f32,
    pub disabled_opacity: f32,
    pub focus_opacity: f32,
    pub activated_opacity: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub mode: Mode,
    /// `appThemeId`: which of the window themes this is.
    pub app_theme_id: ThemeId,
    pub primary: PaletteColor,
    pub secondary: PaletteColor,
    pub success: PaletteColor,
    pub warning: PaletteColor,
    pub error: PaletteColor,
    pub info: PaletteColor,
    pub divider: Hsla,
    /// The canvas: the top bar, the rail, the tab strips, the status bar and the gutters
    /// between the sheets. Inside the sidebar's panel it is the sheet's own color (see
    /// [`Theme::sheet`]).
    pub sidebar: Hsla,
    /// Label color for sidebar rows: in light mode it sits below text.primary,
    /// because a panel of near-black rows reads as a slab of ink.
    pub sidebar_ink: Hsla,
    /// `sidebarSheet`: what sits on the canvas, the sidebar's panel and every pane.
    /// Equals `background_default`.
    pub sidebar_sheet: Hsla,
    /// `sidebarEdge`: the hairline around a sheet and around what grows out of one (a rail
    /// item, a tab). The divider as a solid color, so outlines that meet never double up.
    pub sidebar_edge: Hsla,
    /// `background.default`: the sheet.
    pub background_default: Hsla,
    /// `background.paper`: menus, dialogs, cards.
    pub background_paper: Hsla,
    pub text: TextColors,
    pub action: ActionColors,
    pub common_white: Hsla,
    pub common_black: Hsla,
    /// MUI's grey scale (`palette.grey`), the same in both modes.
    pub grey: Grey,
}

/// `palette.grey`: the MUI grey shades components use for neutral fills and outlines.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grey {
    pub g50: Hsla,
    pub g100: Hsla,
    pub g200: Hsla,
    pub g300: Hsla,
    pub g400: Hsla,
    pub g500: Hsla,
    pub g600: Hsla,
    pub g700: Hsla,
    pub g800: Hsla,
    pub g900: Hsla,
}

impl Grey {
    fn mui() -> Self {
        Self {
            g50: hex("#fafafa"),
            g100: hex("#f5f5f5"),
            g200: hex("#eeeeee"),
            g300: hex("#e0e0e0"),
            g400: hex("#bdbdbd"),
            g500: hex("#9e9e9e"),
            g600: hex("#757575"),
            g700: hex("#616161"),
            g800: hex("#424242"),
            g900: hex("#212121"),
        }
    }
}

/// Component-level tokens from theme.ts that are not palette entries.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Components {
    pub scroll_thumb: Hsla,
    pub scroll_thumb_hover: Hsla,
    pub tooltip_bg: Hsla,
    /// `selectedHover`: a selected row under the pointer (MuiListItemButton). The row at
    /// rest is `palette.action.selected`, a hovered row `palette.action.hover`.
    pub selected_hover: Hsla,
    /// Deprecated alias of `palette.action.selected` (theme.ts had `selectedPill`).
    pub selected_pill: Hsla,
    /// Deprecated alias of `selected_hover` (theme.ts had `selectedPillHover`).
    pub selected_pill_hover: Hsla,
    /// Deprecated alias of `palette.action.hover` (MuiListItemButton hover).
    pub list_hover: Hsla,
    /// MuiLinearProgress track: the secondary text color at 0.15.
    pub progress_track: Hsla,
    /// MuiMenu / MuiAutocomplete paper shadow color (0 8px 28px).
    pub menu_shadow: Hsla,
    /// `::selection` background.
    pub text_selection: Hsla,
    /// MuiOutlinedInput hover outline.
    pub input_hover_border: Hsla,
    /// Shadow of a floating client-decorated window (Chromium's frame).
    pub window_shadow: Hsla,
    /// The surface of a pane before its view paints its own (`--pane-surface` in
    /// PaneCanvas.tsx without a view's surface): the sheet.
    pub session_surface: Hsla,
    /// A faint tile on a primary-filled card (the empty pane's main card).
    pub on_primary_tile: Hsla,
    /// Secondary text on a primary-filled card.
    pub on_primary_secondary: Hsla,
    /// The check mark on a selected color swatch.
    pub swatch_check: Hsla,
    /// The pane behind a remote desktop picture and its connecting and ended screens
    /// (`bgcolor: '#101014'` in RemoteDesktopViewImpl.tsx), the same in both modes.
    pub remote_desktop_bg: Hsla,
    /// Text and icons on those screens (`color: 'grey.300'`, MUI grey 300).
    pub remote_desktop_ink: Hsla,
    /// The code editor's surface: Monaco's `vs` / `vs-dark` editor background in the
    /// Light and Dark themes, the sheet in the others (`editor/monaco-setup.ts`).
    pub code_surface: Hsla,
    /// A modal's backdrop (`MuiBackdrop`: 50% black).
    pub backdrop: Hsla,
    /// The scrim behind a drawer that floats over content (25% black).
    pub scrim: Hsla,
    /// The check mark on a selected host color swatch (`HostColorPicker`:
    /// 68% black, the same in both modes).
    pub host_swatch_check: Hsla,
    /// The 1px frame Chrome draws around an `<input type="color">` swatch.
    pub color_input_frame: Hsla,
    /// A hairline around a light preview tile (a light terminal scheme).
    pub outline_on_light: Hsla,
    /// A hairline around a dark preview tile (a dark terminal scheme).
    pub outline_on_dark: Hsla,
    /// The primary-tinted wash behind About's hero (`alpha(primary, …)` on paper).
    pub primary_wash: Hsla,
}

/// Color flags a tab can be marked with, by the name the tab menu says (`FLAGS` in
/// TabContextMenu.tsx). The value is also what a tab stores, so these stay CSS hex strings.
pub const TAB_FLAGS: [(&str, &str); 8] = [
    ("Red", "#ef5350"),
    ("Orange", "#ffa726"),
    ("Yellow", "#ffee58"),
    ("Green", "#66bb6a"),
    ("Cyan", "#26c6da"),
    ("Blue", "#42a5f5"),
    ("Purple", "#ab47bc"),
    ("Pink", "#ec407a"),
];

/// The values of [`TAB_FLAGS`].
pub const TAB_FLAG_COLORS: [&str; 8] = [
    "#ef5350", "#ffa726", "#ffee58", "#66bb6a", "#26c6da", "#42a5f5", "#ab47bc", "#ec407a",
];

/// One MUI typography variant, sizes already scaled by the theme's coefficient.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextVariant {
    pub size: f32,
    pub weight: f32,
    /// Line height in px.
    pub line_height: f32,
    /// Letter spacing in px (GPUI cannot apply it yet; kept for reference).
    pub letter_spacing: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Typography {
    /// `typography.fontSize`.
    pub font_size: f32,
    pub html_font_size: f32,
    pub h5: TextVariant,
    pub h6: TextVariant,
    pub subtitle1: TextVariant,
    pub subtitle2: TextVariant,
    pub body1: TextVariant,
    pub body2: TextVariant,
    pub caption: TextVariant,
    pub button: TextVariant,
    pub overline: TextVariant,
    /// `chordSx()`: shortcut hints in the mono tier (11px, not rem-scaled).
    pub chord: TextVariant,
    /// `chordSx(10)`: the smaller chord tier (key hints, the launcher's chip).
    pub chord_small: TextVariant,
    /// The quick launcher's search input (`fontSize: 17`, line 1.4375em).
    pub search_input: TextVariant,
    /// Small caps result tags (`fontSize: 9.5`, 0.5px tracking, caption line).
    pub tag: TextVariant,
    /// Preformatted output in the system monospace face (`fontSize: 12`,
    /// `lineHeight: 1.5`: the session history transcript).
    pub code: TextVariant,
}

impl Typography {
    /// MUI `pxToRem` resolved back to px: `size / 14 * fontSize`.
    pub fn px_to_rem(&self, size: f32) -> f32 {
        size * self.font_size / 14.
    }

    fn new() -> Self {
        let coef = 13. / 14.;
        let variant = |size: f32, weight: f32, line_height: f32, letter_spacing_em: f32| {
            let size = size * coef;
            TextVariant {
                size,
                weight,
                line_height: size * line_height,
                letter_spacing: size * letter_spacing_em,
            }
        };
        Self {
            font_size: 13.,
            html_font_size: 16.,
            // theme.ts: h5/h6 600 with -0.2 tracking; subtitles 600; button 550.
            h5: TextVariant {
                letter_spacing: -0.2,
                ..variant(24., 600., 1.334, 0.)
            },
            h6: TextVariant {
                letter_spacing: -0.2,
                ..variant(20., 600., 1.6, 0.)
            },
            subtitle1: variant(16., 600., 1.75, 0.),
            subtitle2: variant(14., 600., 1.57, 0.),
            body1: variant(16., 400., 1.5, 0.),
            body2: variant(14., 400., 1.43, 0.),
            caption: variant(12., 400., 1.66, 0.),
            button: variant(14., 550., 1.75, 0.),
            overline: variant(12., 400., 2.66, 0.),
            chord: TextVariant {
                size: 11.,
                weight: 400.,
                line_height: 11. * 1.5,
                letter_spacing: 0.,
            },
            chord_small: TextVariant {
                size: 10.,
                weight: 400.,
                line_height: 10. * 1.5,
                letter_spacing: 0.,
            },
            search_input: TextVariant {
                size: 17.,
                weight: 400.,
                line_height: 17. * 1.4375,
                letter_spacing: 0.,
            },
            tag: TextVariant {
                size: 9.5,
                weight: 400.,
                line_height: 9.5 * 1.66,
                letter_spacing: 0.5,
            },
            code: TextVariant {
                size: 12.,
                weight: 400.,
                line_height: 18.,
                letter_spacing: 0.,
            },
        }
    }
}

/// The resolved theme, installed as a GPUI global by [`Theme::install_theme`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theme {
    pub mode: Mode,
    /// The window theme this was built from (`c` in `buildTheme`).
    pub app: &'static AppTheme,
    pub palette: Palette,
    pub components: Components,
    pub typography: Typography,
    /// `shape.borderRadius`.
    pub radius: f32,
}

impl Global for Theme {}

/// The installed theme as a sheet of the sidebar reads it ([`Theme::sheet`]), kept beside it
/// so [`Theme::global`] can hand it out inside a [`sheet_scope::sheet_scope`].
struct SheetTheme(Theme);

impl Global for SheetTheme {}

/// Font families. Chrome text uses the bundled Inter (static faces per
/// weight, see assets/fonts); terminals use JetBrains Mono.
pub mod fonts {
    pub const UI: &str = "Inter";
    pub const MONO: &str = "JetBrains Mono";
    pub const SYMBOLS: &str = "Pure Nerd Font";
    /// CSS `monospace` (the session history transcript): the family Chromium draws it in on
    /// this machine, or the bundled monospace face where the machine has none of them.
    pub fn system_mono() -> gpui_kit::SharedString {
        crate::fonts::system_mono()
    }

    /// The desktop's own font, which Monaco writes its widgets in: the family this
    /// machine has for it, or the bundled interface face.
    pub fn system_ui() -> gpui_kit::SharedString {
        crate::fonts::system_ui()
    }
}

/// Font weights the client sets with `fontWeight` (Inter ships a static
/// face for each).
pub mod weight {
    pub const REGULAR: f32 = 400.;
    pub const MEDIUM: f32 = 500.;
    /// The theme's emphasis tier (buttons, folder rows).
    pub const EMPHASIS: f32 = 550.;
    pub const SEMIBOLD: f32 = 600.;
    /// Names in import and history lists.
    pub const STRONG: f32 = 650.;
    pub const BOLD: f32 = 700.;
}

/// Sizes the client sets in plain px (`sx={{ fontSize: 11 }}`), which MUI
/// does not scale with the theme's font size.
pub mod sizes {
    /// Chip labels in dense rows ("config").
    pub const TEXT_MICRO: f32 = 10.;
    /// Dense captions and monospace rule lines (forwarding panel, section labels).
    pub const TEXT_DENSE: f32 = 11.;
    /// Small monospace text (log lines, secondary values in menus).
    pub const TEXT_SMALL: f32 = 12.;
    /// Letter spacing of upper-case section labels.
    pub const OVERLINE_TRACKING: f32 = 0.6;
    /// Inline marker icons beside a name.
    pub const ICON_TINY: f32 = 13.;
    pub const ICON_COMPACT: f32 = 14.;
    /// Icons of compact icon buttons in dense rows.
    pub const ICON_DENSE: f32 = 16.;
    /// Chip start icons and search adornments.
    pub const ICON_CHIP: f32 = 18.;
}

/// Light uses brighter accents on controls and darker shades for small text
/// (`lightTextColors`): the `dark` variants of the Light theme's accents.
fn light_text_color(tone: Tone) -> &'static str {
    match tone {
        Tone::Primary => "#315be4",
        Tone::Secondary => "#0b736b",
        Tone::Success => "#157f3d",
        Tone::Warning => "#8f6209",
        Tone::Error => "#b91c1c",
        Tone::Info => "#1d4ed8",
    }
}

/// What `surfaceColors` derives from a theme.
struct SurfaceColors {
    active: Hsla,
    disabled: Hsla,
    divider: Hsla,
    hover: Hsla,
    selected: Hsla,
    selected_hover: Hsla,
    scroll_thumb: Hsla,
    scroll_thumb_hover: Hsla,
    tooltip_bg: Hsla,
}

fn surface_colors(c: &AppTheme) -> SurfaceColors {
    let dark = c.mode.is_dark();
    let pick = |in_dark: f32, in_light: f32| if dark { in_dark } else { in_light };
    let (text, muted, primary) = (hex(c.text), hex(c.muted), hex(c.primary));
    // The original Light and Dark themes use neutral overlays for selected rows.
    if c.is_original() {
        let ink = if dark { hex("#fff") } else { hex("#000") };
        return SurfaceColors {
            active: if dark { hex("#fff") } else { alpha(ink, 0.54) },
            disabled: alpha(muted, pick(0.62, 0.68)),
            divider: alpha(ink, pick(0.1, 0.09)),
            hover: alpha(ink, pick(0.06, 0.045)),
            selected: alpha(ink, pick(0.1, 0.07)),
            selected_hover: alpha(ink, pick(0.14, 0.1)),
            scroll_thumb: alpha(ink, 0.18),
            scroll_thumb_hover: alpha(ink, pick(0.32, 0.34)),
            tooltip_bg: if dark { hex("#3d3d46") } else { hex("#2e2e34") },
        };
    }
    SurfaceColors {
        active: muted,
        disabled: alpha(muted, pick(0.72, 0.75)),
        divider: alpha(text, pick(0.12, 0.13)),
        hover: alpha(text, pick(0.065, 0.05)),
        selected: alpha(primary, pick(0.15, 0.1)),
        selected_hover: alpha(primary, pick(0.21, 0.15)),
        scroll_thumb: alpha(muted, 0.36),
        scroll_thumb_hover: alpha(muted, 0.56),
        tooltip_bg: if dark { hex(c.sidebar_edge) } else { text },
    }
}

impl Theme {
    /// The default theme of a mode: Light or Dark.
    pub fn new(mode: Mode) -> Self {
        Self::build(&app_themes(mode)[0])
    }

    /// `buildTheme(c)`.
    pub fn build(c: &'static AppTheme) -> Self {
        let mode = c.mode;
        let dark = mode.is_dark();
        let surface = surface_colors(c);
        // The Light theme pins the `dark` variants to hues that pass WCAG AA as small text
        // on its near-white backgrounds (see status_text_color).
        let tone = |tone: Tone, contrast_text: Option<Hsla>| {
            let pinned = (c.id == ThemeId::Light).then(|| hex(light_text_color(tone)));
            PaletteColor::augment(c.tone(tone), pinned, contrast_text)
        };
        let text_secondary = hex(c.muted);
        // MUI's defaults for the mode, with the theme's active, hover and selected.
        let action = if dark {
            ActionColors {
                active: surface.active,
                hover: surface.hover,
                selected: surface.selected,
                disabled: rgba8(255, 255, 255, 0.3),
                disabled_background: rgba8(255, 255, 255, 0.12),
                focus: rgba8(255, 255, 255, 0.12),
                hover_opacity: 0.08,
                selected_opacity: 0.16,
                disabled_opacity: 0.38,
                focus_opacity: 0.12,
                activated_opacity: 0.24,
            }
        } else {
            ActionColors {
                active: surface.active,
                hover: surface.hover,
                selected: surface.selected,
                disabled: rgba8(0, 0, 0, 0.26),
                disabled_background: rgba8(0, 0, 0, 0.12),
                focus: rgba8(0, 0, 0, 0.12),
                hover_opacity: 0.04,
                selected_opacity: 0.08,
                disabled_opacity: 0.38,
                focus_opacity: 0.12,
                activated_opacity: 0.12,
            }
        };
        let primary = hex(c.primary);
        let sheet = hex(c.sheet);
        let palette = Palette {
            mode,
            app_theme_id: c.id,
            primary: tone(
                Tone::Primary,
                Some(hex(if dark { c.sidebar } else { c.paper })),
            ),
            secondary: tone(Tone::Secondary, None),
            success: tone(Tone::Success, None),
            warning: tone(Tone::Warning, None),
            error: tone(Tone::Error, None),
            info: tone(Tone::Info, None),
            divider: surface.divider,
            sidebar: hex(c.sidebar),
            sidebar_ink: hex(c.sidebar_ink),
            sidebar_sheet: sheet,
            sidebar_edge: hex(c.sidebar_edge),
            background_default: sheet,
            background_paper: hex(c.paper),
            // `disabled` is used as the dimmest text tier; keying it off the secondary hue
            // keeps the two muted greys in the same family instead of MUI's unrelated default.
            text: TextColors {
                primary: hex(c.text),
                secondary: text_secondary,
                disabled: surface.disabled,
            },
            action,
            common_white: hex("#fff"),
            common_black: hex("#000"),
            grey: Grey::mui(),
        };
        let components = Components {
            scroll_thumb: surface.scroll_thumb,
            scroll_thumb_hover: surface.scroll_thumb_hover,
            tooltip_bg: surface.tooltip_bg,
            selected_hover: surface.selected_hover,
            selected_pill: surface.selected,
            selected_pill_hover: surface.selected_hover,
            list_hover: surface.hover,
            progress_track: alpha(text_secondary, 0.15),
            menu_shadow: if dark {
                rgba8(0, 0, 0, 0.5)
            } else {
                rgba8(0, 0, 0, 0.12)
            },
            text_selection: alpha(primary, 0.3),
            input_hover_border: alpha(primary, 0.5),
            window_shadow: rgba8(0, 0, 0, 0.18),
            session_surface: sheet,
            on_primary_tile: rgba8(255, 255, 255, 0.16),
            on_primary_secondary: rgba8(255, 255, 255, 0.78),
            swatch_check: rgba8(0, 0, 0, 0.7),
            remote_desktop_bg: hex("#101014"),
            remote_desktop_ink: hex("#e0e0e0"),
            code_surface: match c.id {
                ThemeId::Light => hex("#ffffff"),
                ThemeId::Dark => hex("#1e1e1e"),
                _ => sheet,
            },
            backdrop: rgba8(0, 0, 0, 0.5),
            scrim: rgba8(0, 0, 0, 0.25),
            host_swatch_check: rgba8(0, 0, 0, 0.68),
            color_input_frame: hex("#777777"),
            outline_on_light: rgba8(0, 0, 0, 0.14),
            outline_on_dark: rgba8(255, 255, 255, 0.14),
            primary_wash: if dark { hex("#2a2d45") } else { hex("#eef2ff") },
        };
        Self {
            mode,
            app: c,
            palette,
            components,
            typography: Typography::new(),
            radius: 8.,
        }
    }

    /// `sheetTheme`: the theme for what is drawn in the sidebar's panel. There "the canvas
    /// color" is the sheet's own: everything a view paints in it (a sticky header, the
    /// ring around a status dot) then matches the sheet it sits on. A pane keeps the canvas
    /// color for its strips: the tab strip, and the toolbars under it.
    pub fn sheet(&self) -> Theme {
        let mut theme = *self;
        theme.palette.sidebar = theme.palette.sidebar_sheet;
        theme
    }

    /// MUI `theme.spacing(n)`: 8px steps.
    pub fn spacing(n: f32) -> Pixels {
        px(8. * n)
    }

    /// `theme.spacing(n)` as a CSS number, for APIs that take CSS lengths as `f32`.
    pub fn spacing_css(n: f32) -> f32 {
        8. * n
    }

    /// `statusTextColor`: an accent as small colored text. The Light theme's bright mains
    /// fail WCAG AA as 12–13px text on its near-white backgrounds, so it drops to the pinned
    /// `dark` variant; every other theme's mains are chosen to be read as text.
    pub fn tone_text_color(&self, tone: Tone) -> Hsla {
        let color = self.tone(tone);
        if self.palette.app_theme_id == ThemeId::Light {
            color.dark
        } else {
            color.main
        }
    }

    /// [`Theme::tone_text_color`] for a status.
    pub fn status_text_color(&self, status: Status) -> Hsla {
        self.tone_text_color(status.into())
    }

    /// `theme.palette[tone]`.
    pub fn tone(&self, tone: Tone) -> PaletteColor {
        match tone {
            Tone::Primary => self.palette.primary,
            Tone::Secondary => self.palette.secondary,
            Tone::Success => self.palette.success,
            Tone::Warning => self.palette.warning,
            Tone::Error => self.palette.error,
            Tone::Info => self.palette.info,
        }
    }

    /// `titleBarColors`: the window controls share the top bar's background and ink, under
    /// the same modal backdrops: one opacity (0..1) for each backdrop that is showing.
    /// Stacked backdrops darken together, as on the page.
    pub fn title_bar_colors_under(
        &self,
        backdrop_opacities: impl IntoIterator<Item = f32>,
    ) -> (Hsla, Hsla) {
        let mut light = 1.;
        for opacity in backdrop_opacities {
            light *= 1. - MODAL_BACKDROP_ALPHA * opacity;
        }
        (
            dimmed(hex(self.app.sidebar), light),
            dimmed(hex(self.app.text), light),
        )
    }

    /// [`Theme::title_bar_colors_under`] one backdrop at opacity `dim`.
    pub fn title_bar_colors(&self, dim: f32) -> (Hsla, Hsla) {
        if dim <= 0. {
            self.title_bar_colors_under([])
        } else {
            self.title_bar_colors_under([dim.min(1.)])
        }
    }

    /// Install (or replace) the global theme with a mode's default theme, Light or Dark.
    /// A window that follows the preferences calls [`Theme::install_theme`] with
    /// [`theme_for_mode`] instead.
    pub fn install(mode: Mode, cx: &mut App) {
        Self::install_theme(&app_themes(mode)[0], cx);
    }

    /// Install (or replace) the global theme and refresh every window.
    pub fn install_theme(app: &'static AppTheme, cx: &mut App) {
        let mode = app.mode;
        let theme = Theme::build(app);
        cx.set_global(SheetTheme(theme.sheet()));
        cx.set_global(theme);
        // The component layer's own widgets (the code editor's gutter and
        // current-line band, scrollbars) follow the same mode.
        gpui_kit::component::Theme::change(
            if mode.is_dark() {
                gpui_kit::component::ThemeMode::Dark
            } else {
                gpui_kit::component::ThemeMode::Light
            },
            None,
            cx,
        );
        cx.refresh_windows();
    }

    /// The installed theme; inside a sheet of the sidebar, the sheet's.
    pub fn global(cx: &App) -> &Theme {
        if sheet_scope::inside()
            && let Some(sheet) = cx.try_global::<SheetTheme>()
        {
            return &sheet.0;
        }
        cx.global::<Theme>()
    }
}

/// A modal's backdrop is black at this opacity (`modalBackdropAlpha`).
const MODAL_BACKDROP_ALPHA: f32 = 0.5;

/// An opaque color under black backdrops that let this share of light through (`dimmed`):
/// each channel scaled and rounded to a whole level, as the client writes it back to hex.
fn dimmed(color: Hsla, light: f32) -> Hsla {
    if light >= 1. {
        return color;
    }
    let c = color.to_rgb();
    let channel = |value: f32| ((value * 255.).round() * light).round() / 255.;
    gpui_kit::Rgba {
        r: channel(c.r),
        g: channel(c.g),
        b: channel(c.b),
        a: 1.,
    }
    .into()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Success,
    Error,
    Warning,
    Info,
}

impl From<Status> for Tone {
    fn from(status: Status) -> Self {
        match status {
            Status::Success => Tone::Success,
            Status::Error => Tone::Error,
            Status::Warning => Tone::Warning,
            Status::Info => Tone::Info,
        }
    }
}

/// Shorthand for reading the installed theme.
pub trait ActiveTheme {
    fn theme(&self) -> &Theme;
}

impl ActiveTheme for App {
    fn theme(&self) -> &Theme {
        Theme::global(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A color as (red, green, blue, opacity in thousandths).
    type Rgba = (u8, u8, u8, u16);

    fn rgba(color: Hsla) -> Rgba {
        let c = color.to_rgb();
        let byte = |value: f32| (value * 255.).round() as u8;
        (
            byte(c.r),
            byte(c.g),
            byte(c.b),
            (c.a * 1000.).round() as u16,
        )
    }

    /// A color as the client writes it: `#rgb`, `#rrggbb`, `rgb(r, g, b)`, `rgba(r, g, b, a)`.
    fn parse(value: &str) -> Option<Rgba> {
        if value.starts_with('#') {
            return Some(rgba(crate::color::try_hex(value)?));
        }
        let inner = value
            .strip_prefix("rgba(")
            .or_else(|| value.strip_prefix("rgb("))?
            .strip_suffix(')')?;
        let parts: Vec<f32> = inner
            .split(',')
            .map(|part| part.trim().parse().ok())
            .collect::<Option<_>>()?;
        let opacity = parts.get(3).copied().unwrap_or(1.);
        Some((
            parts[0] as u8,
            parts[1] as u8,
            parts[2] as u8,
            (opacity * 1000.).round() as u16,
        ))
    }

    enum Token {
        Color(Hsla),
        Number(f32),
    }

    /// The token of this theme that the client calls `name` (see hack/theme-reference.mts).
    fn token(theme: &Theme, name: &str) -> Option<Token> {
        use Token::{Color, Number};
        let p = theme.palette;
        let c = theme.components;
        if let Some((tone, shade)) = name.split_once('.') {
            let tone = match tone {
                "primary" => Some(Tone::Primary),
                "secondary" => Some(Tone::Secondary),
                "success" => Some(Tone::Success),
                "warning" => Some(Tone::Warning),
                "error" => Some(Tone::Error),
                "info" => Some(Tone::Info),
                _ => None,
            };
            if let Some(tone) = tone {
                let color = theme.tone(tone);
                return Some(Color(match shade {
                    "main" => color.main,
                    "light" => color.light,
                    "dark" => color.dark,
                    "contrastText" => color.contrast_text,
                    _ => return None,
                }));
            }
        }
        if let Some(tone) = name.strip_prefix("statusText.") {
            let tone = match tone {
                "primary" => Tone::Primary,
                "secondary" => Tone::Secondary,
                "success" => Tone::Success,
                "warning" => Tone::Warning,
                "error" => Tone::Error,
                "info" => Tone::Info,
                _ => return None,
            };
            return Some(Color(theme.tone_text_color(tone)));
        }
        if let Some(rest) = name.strip_prefix("titleBar") {
            let (backdrops, part) = rest.rsplit_once('.')?;
            let opacities: &[f32] = match backdrops {
                "" => &[],
                "[1]" => &[1.],
                "[1,0.5]" => &[1., 0.5],
                _ => return None,
            };
            let (color, symbol) = theme.title_bar_colors_under(opacities.iter().copied());
            return Some(Color(match part {
                "color" => color,
                "symbolColor" => symbol,
                _ => return None,
            }));
        }
        Some(match name {
            "divider" => Color(p.divider),
            "sidebar" => Color(p.sidebar),
            "sidebarInk" => Color(p.sidebar_ink),
            "sidebarSheet" => Color(p.sidebar_sheet),
            "sidebarEdge" => Color(p.sidebar_edge),
            "background.default" => Color(p.background_default),
            "background.paper" => Color(p.background_paper),
            "text.primary" => Color(p.text.primary),
            "text.secondary" => Color(p.text.secondary),
            "text.disabled" => Color(p.text.disabled),
            "action.active" => Color(p.action.active),
            "action.hover" => Color(p.action.hover),
            "action.selected" => Color(p.action.selected),
            "action.disabled" => Color(p.action.disabled),
            "action.disabledBackground" => Color(p.action.disabled_background),
            "action.focus" => Color(p.action.focus),
            "action.hoverOpacity" => Number(p.action.hover_opacity),
            "action.selectedOpacity" => Number(p.action.selected_opacity),
            "action.disabledOpacity" => Number(p.action.disabled_opacity),
            "action.focusOpacity" => Number(p.action.focus_opacity),
            "action.activatedOpacity" => Number(p.action.activated_opacity),
            "sheetTheme.sidebar" => Color(theme.sheet().palette.sidebar),
            "scrollThumb" => Color(c.scroll_thumb),
            "scrollThumbHover" => Color(c.scroll_thumb_hover),
            "selection" => Color(c.text_selection),
            "tooltipBg" => Color(c.tooltip_bg),
            "inputHoverBorder" => Color(c.input_hover_border),
            "listItem.hover" => Color(p.action.hover),
            "listItem.selected" => Color(p.action.selected),
            "listItem.selectedHover" => Color(c.selected_hover),
            "progressTrack" => Color(c.progress_track),
            "menuShadow" => Color(c.menu_shadow),
            _ => return None,
        })
    }

    /// Every token of every window theme, against what the client's `buildTheme` resolves
    /// it to (theme/reference/theme.tsv, written by hack/theme-reference.mts).
    #[test]
    fn every_theme_matches_the_client() {
        let reference = include_str!("theme/reference/theme.tsv");
        let mut checked = 0;
        let mut wrong = Vec::new();
        for line in reference.lines() {
            let mut fields = line.split('\t');
            let (Some(id), Some(name), Some(value)) = (fields.next(), fields.next(), fields.next())
            else {
                panic!("malformed reference line: {line}");
            };
            let theme = Theme::build(ThemeId::parse(id).expect("a theme id").theme());
            let matches = match token(&theme, name) {
                Some(Token::Color(color)) => Some(rgba(color)) == parse(value),
                Some(Token::Number(number)) => value
                    .parse::<f32>()
                    .is_ok_and(|v| (v - number).abs() < 1e-6),
                None => panic!("the reference has a token the test does not know: {name}"),
            };
            if !matches {
                wrong.push(line.to_string());
            }
            checked += 1;
        }
        assert_eq!(checked, 8 * 68, "tokens per theme");
        assert!(
            wrong.is_empty(),
            "tokens that differ from the client:\n{}",
            wrong.join("\n")
        );
    }

    #[test]
    fn the_aliases_follow_the_tokens_they_stand_for() {
        for app in &ALL_APP_THEMES {
            let theme = Theme::build(app);
            assert_eq!(theme.mode, app.mode);
            assert_eq!(theme.palette.mode, app.mode);
            assert_eq!(theme.palette.app_theme_id, app.id);
            assert_eq!(
                theme.palette.background_default,
                theme.palette.sidebar_sheet
            );
            assert_eq!(
                theme.components.session_surface,
                theme.palette.sidebar_sheet
            );
            assert_eq!(
                theme.components.selected_pill,
                theme.palette.action.selected
            );
            assert_eq!(
                theme.components.selected_pill_hover,
                theme.components.selected_hover
            );
            assert_eq!(theme.components.list_hover, theme.palette.action.hover);
        }
        assert_eq!(
            Theme::new(Mode::Light),
            Theme::build(ThemeId::Light.theme())
        );
        assert_eq!(Theme::new(Mode::Dark), Theme::build(ThemeId::Dark.theme()));
    }

    #[test]
    fn only_the_light_theme_darkens_its_status_text() {
        let light = Theme::new(Mode::Light);
        assert_eq!(
            rgba(light.status_text_color(Status::Success)),
            (21, 127, 61, 1000)
        );
        assert_eq!(
            rgba(light.tone_text_color(Tone::Primary)),
            (49, 91, 228, 1000)
        );
        // Cloud is a light theme too, and its mains are already text colors.
        let cloud = Theme::build(ThemeId::Cloud.theme());
        assert_eq!(
            cloud.status_text_color(Status::Success),
            cloud.palette.success.main
        );
        let dark = Theme::new(Mode::Dark);
        assert_eq!(
            rgba(dark.status_text_color(Status::Warning)),
            (231, 179, 65, 1000)
        );
    }

    #[test]
    fn the_code_surface_is_monacos_in_the_original_themes_only() {
        let surface = |id: ThemeId| rgba(Theme::build(id.theme()).components.code_surface);
        assert_eq!(surface(ThemeId::Light), (255, 255, 255, 1000));
        assert_eq!(surface(ThemeId::Dark), (30, 30, 30, 1000));
        assert_eq!(surface(ThemeId::Nord), (46, 52, 64, 1000));
        assert_eq!(surface(ThemeId::Linen), (252, 249, 242, 1000));
    }

    #[test]
    fn layout_and_sheet_match_theme_ts() {
        assert_eq!(layout::TOP_BAR_HEIGHT, 52.);
        assert_eq!(layout::FOCUS_TOP_BAR_HEIGHT, 32.);
        assert_eq!(layout::SIDEBAR_WIDTH, 288.);
        assert_eq!(layout::TAB_STRIP_HEIGHT, 38.);
        assert_eq!(layout::SCROLLBAR_SIZE, 10.);
        assert_eq!((sheet::GAP, sheet::RADIUS, sheet::FILLET), (6., 10., 10.));
        assert_eq!(TAB_FLAGS.map(|(_, value)| value), TAB_FLAG_COLORS);
    }

    #[test]
    fn typography_scales_by_font_size() {
        let theme = Theme::new(Mode::Light);
        assert!((theme.typography.body2.size - 13.).abs() < 1e-4);
        assert!((theme.typography.h6.size - 18.5714).abs() < 1e-3);
        assert!((theme.typography.px_to_rem(20.) - 18.5714).abs() < 1e-3);
    }

    #[test]
    fn title_bar_dims_with_the_backdrop() {
        let theme = Theme::new(Mode::Light);
        let (bar, symbol) = theme.title_bar_colors(1.);
        assert_eq!(rgba(bar), (121, 121, 122, 1000));
        assert_eq!(rgba(symbol), (14, 14, 17, 1000));
        assert_eq!(theme.title_bar_colors(0.).0, theme.palette.sidebar);
        // Half way through a backdrop's fade.
        let (bar, _) = theme.title_bar_colors(0.5);
        assert_eq!(rgba(bar), (181, 181, 182, 1000));
    }
}
