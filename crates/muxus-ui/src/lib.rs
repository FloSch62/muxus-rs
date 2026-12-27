//! Theme tokens and shared widgets that reproduce the Muxus look in GPUI.
//!
//! The look is MUI as `client/src/theme.ts` configures it. [`theme::Theme`]
//! holds the resolved tokens; the widgets in [`widgets`] draw the MUI
//! components Muxus uses with the same geometry, so a screen built from them
//! lines up with the Electron app at the pixel level.

pub mod assets;
pub mod clock;
pub mod color;
pub mod composition;
pub mod fonts;
pub mod host_icon;
pub mod host_name;
pub mod icon;
pub mod label;
pub mod lasting_animation;
pub mod syntax;
pub mod text;
pub mod theme;
pub mod widgets;
pub mod zoom;

/// The UI toolkit as every Muxus crate builds with it: `gpui-kit`, with [`zoom::px`] in
/// place of its `px` so every CSS length follows the interface scale.
pub mod gpui_kit {
    pub use crate::zoom::px;
    pub use ::gpui_kit::*;
}

use ::gpui_kit::{App, KeyBinding, NoAction};

/// Key context the terminal view (`muxus-term-view`) puts on its element.
pub const TERMINAL_KEY_CONTEXT: &str = "Terminal";

/// gpui-component binds Ctrl+Shift+I (Cmd+Alt+I on macOS) to its element
/// inspector in debug builds, window-wide. Inside a terminal that chord
/// belongs to the program running there, so it is unbound in the terminal's
/// key context; elsewhere it still opens the inspector, as Ctrl+Shift+I opens
/// the developer tools in the Electron build.
pub fn keep_terminal_chords(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-shift-i", NoAction, Some(TERMINAL_KEY_CONTEXT)),
        KeyBinding::new("cmd-alt-i", NoAction, Some(TERMINAL_KEY_CONTEXT)),
    ]);
}

/// Initialize everything the widgets need: the component layers, the bundled
/// fonts and the default theme of `mode` (Light or Dark). Call once at startup,
/// before opening windows, and register [`assets::Assets`] with the application.
pub fn init(mode: theme::Mode, cx: &mut App) {
    init_with_theme(&theme::app_themes(mode)[0], cx);
}

/// [`init`] with one of the window themes (`theme::theme_for_mode` picks the one the
/// preferences ask for).
pub fn init_with_theme(theme: &'static theme::AppTheme, cx: &mut App) {
    ::gpui_kit::init(cx);
    keep_terminal_chords(cx);
    fonts::register(cx);
    theme::Theme::install_theme(theme, cx);
    widgets::init(cx);
}

/// Ask the system again whether it wants less motion (`prefers-reduced-motion` of a page;
/// here `cx.reduce_motion()` answers it). [`init`] asks once, through the component layers:
/// `NSWorkspace.accessibilityDisplayShouldReduceMotion` on macOS,
/// `SPI_GETCLIENTAREAANIMATION` on Windows, and on Linux the `reduced-motion` setting of the
/// desktop portal, which is followed from then on. The first two are read only when asked,
/// so they stay what they were at start-up unless someone asks again: a window does when it
/// comes to the front. A choice the application made itself is left alone, where the
/// system cannot say the flag stays as it is, and a test is never answered by the system.
pub fn follow_system_motion(cx: &mut App) {
    ::gpui_kit::base::apply_system_reduce_motion(cx);
}

/// The window theme a development run asks for with `MUXUS_THEME`: a theme's id
/// (`fjord`, `linen`…), or `light` / `dark` for the two original themes. Light when the
/// variable is unset or names no theme. The examples and scenes read it.
pub fn theme_from_env() -> &'static theme::AppTheme {
    std::env::var("MUXUS_THEME")
        .ok()
        .and_then(|name| theme::ThemeId::parse(&name))
        .unwrap_or_default()
        .theme()
}
