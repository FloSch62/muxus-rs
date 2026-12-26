//! `components/ThemePicker.tsx`: a miniature of the window in each of its themes.
//! System remembers one choice in each mode; in a fixed mode, picking any preview
//! switches straight to that theme, across modes too.

use muxus_store::prefs::PrefsState;
use muxus_store::prefs::appearance::{DarkTheme, LightTheme};
use muxus_store::prefs::state::ThemeMode;
use muxus_term::palette::{TerminalTheme, terminal_scheme, theme_with_color_overrides};
use muxus_ui::color::{alpha, hex};
use muxus_ui::gpui_kit::{
    AnyElement, BorderStyle, Bounds, Context, Corners, Edges, Hsla, InteractiveElement,
    IntoElement, ParentElement, Pixels, SharedString, StatefulInteractiveElement, Styled, Window,
    canvas, div, point, quad, size, transparent_black,
};
use muxus_ui::icon::icon;
use muxus_ui::label::label;
use muxus_ui::theme::{ALL_APP_THEMES, AppTheme, Mode, Theme};
use muxus_ui::zoom::px;

use super::kit::snap;
use super::scheme::custom_terminal_schemes;
use super::window::SettingsWindow;

/// The preview's drawing, in the units of its `viewBox`.
const VIEW_WIDTH: f32 = 164.;
const VIEW_HEIGHT: f32 = 86.;

/// The corners of a preview's card.
const CARD_RADIUS: f32 = 10.;

/// How many previews go side by side in a picker this wide, and the gap between them
/// (the picker's container queries).
pub fn picker_grid(width: f32) -> (usize, f32) {
    let columns = if width <= 223. {
        1
    } else if width >= 464. {
        4
    } else {
        2
    };
    (columns, if width >= 548. { 12. } else { 8. })
}

/// Whether `theme` is the one in use, or the one its mode would use under System.
pub fn theme_checked(prefs: &PrefsState, theme: &AppTheme) -> bool {
    let (in_mode, chosen) = match theme.mode {
        Mode::Light => (prefs.theme_mode != ThemeMode::Dark, prefs.light_theme.id()),
        Mode::Dark => (prefs.theme_mode != ThemeMode::Light, prefs.dark_theme.id()),
    };
    in_mode && chosen == theme.id.as_str()
}

/// Picking a preview: System keeps following the device and remembers the theme for
/// its mode; a fixed mode switches to the theme's.
pub fn pick_theme(prefs: &mut PrefsState, theme: &AppTheme) {
    let system = prefs.theme_mode == ThemeMode::Os;
    match theme.mode {
        Mode::Light => {
            if !system {
                prefs.theme_mode = ThemeMode::Light;
            }
            if let Some(light) = LightTheme::parse(theme.id.as_str()) {
                prefs.light_theme = light;
            }
        }
        Mode::Dark => {
            if !system {
                prefs.theme_mode = ThemeMode::Dark;
            }
            if let Some(dark) = DarkTheme::parse(theme.id.as_str()) {
                prefs.dark_theme = dark;
            }
        }
    }
}

/// The colors of one preview.
#[derive(Clone, Copy)]
struct PreviewColors {
    sidebar: Hsla,
    sidebar_edge: Hsla,
    sheet: Hsla,
    primary: Hsla,
    muted: Hsla,
    background: Hsla,
    foreground: Hsla,
    cursor: Hsla,
    green: Hsla,
    yellow: Hsla,
    magenta: Hsla,
    bright_blue: Hsla,
}

impl PreviewColors {
    fn new(theme: &AppTheme, terminal: &TerminalTheme) -> Self {
        Self {
            sidebar: hex(theme.sidebar),
            sidebar_edge: hex(theme.sidebar_edge),
            sheet: hex(theme.sheet),
            primary: hex(theme.primary),
            muted: hex(theme.muted),
            background: hex(&terminal.background),
            foreground: hex(&terminal.foreground),
            cursor: hex(&terminal.cursor),
            green: hex(&terminal.ansi[2]),
            yellow: hex(&terminal.ansi[3]),
            magenta: hex(&terminal.ansi[5]),
            bright_blue: hex(&terminal.ansi[12]),
        }
    }
}

/// The drawing of one preview, placed and scaled into the card.
struct Preview<'a> {
    window: &'a mut Window,
    bounds: Bounds<Pixels>,
    scale: Pixels,
}

impl Preview<'_> {
    fn rect(&self, x: f32, y: f32, width: f32, height: f32) -> Bounds<Pixels> {
        Bounds {
            origin: point(
                self.bounds.origin.x + self.scale * x,
                self.bounds.origin.y + self.scale * y,
            ),
            size: size(self.scale * width, self.scale * height),
        }
    }

    fn fill(&mut self, x: f32, y: f32, width: f32, height: f32, radius: f32, color: Hsla) {
        self.window.paint_quad(quad(
            self.rect(x, y, width, height),
            Corners::all(self.scale * radius),
            color,
            Edges::all(Pixels::ZERO),
            transparent_black(),
            BorderStyle::default(),
        ));
    }

    /// A 3 wide stroke with round ends, from (x, y) `length` to the right.
    fn stroke(&mut self, x: f32, y: f32, length: f32, color: Hsla) {
        self.fill(x - 1.5, y - 1.5, length + 3., 3., 1.5, color);
    }

    /// A rounded rectangle under a 1 wide stroke that straddles its edge.
    #[allow(clippy::too_many_arguments)]
    fn outlined(
        &mut self,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        radius: f32,
        fill: Hsla,
        edge: Hsla,
    ) {
        self.window.paint_quad(quad(
            self.rect(x - 0.5, y - 0.5, width + 1., height + 1.),
            Corners::all(self.scale * (radius + 0.5)),
            fill,
            Edges::all(self.scale),
            edge,
            BorderStyle::default(),
        ));
    }
}

/// `ThemePreview`: the top bar, the rail, the hosts panel with one host picked, a tab,
/// and a terminal with a few colored words. The terminal includes the user's color
/// overrides, just like a new session.
fn paint_preview(bounds: Bounds<Pixels>, c: PreviewColors, window: &mut Window) {
    let mut preview = Preview {
        window,
        bounds,
        scale: bounds.size.width / VIEW_WIDTH,
    };
    // The card clips the drawing to its rounded top.
    preview.window.paint_quad(quad(
        bounds,
        Corners {
            top_left: px(CARD_RADIUS - 1.),
            top_right: px(CARD_RADIUS - 1.),
            bottom_right: Pixels::ZERO,
            bottom_left: Pixels::ZERO,
        },
        c.sidebar,
        Edges::all(Pixels::ZERO),
        transparent_black(),
        BorderStyle::default(),
    ));
    preview.fill(7., 6., 6., 6., 1.5, c.primary);
    for (x, length) in [(18., 19.), (142., 1.), (149., 1.), (156., 1.)] {
        preview.stroke(x, 9., length, c.muted);
    }
    preview.outlined(14., 18., 43., 62., 4., c.sheet, c.sidebar_edge);
    preview.outlined(19., 23., 33., 6., 2., transparent_black(), c.sidebar_edge);
    preview.fill(17., 41., 37., 10., 2., alpha(c.primary, 0.2));
    for (x, y, length) in [(7., 23., 1.), (22., 46., 1.), (28., 46., 18.)] {
        preview.stroke(x, y, length, c.primary);
    }
    let muted = alpha(c.muted, 0.55);
    for (x, y, length) in [
        (7., 33., 1.),
        (7., 43., 1.),
        (7., 74., 1.),
        (21., 36., 18.),
        (24., 56., 24.),
        (24., 65., 15.),
    ] {
        preview.stroke(x, y, length, muted);
    }
    preview.fill(62., 18., 40., 9., 3., c.primary);
    preview.outlined(62., 30., 96., 50., 4., c.background, c.sidebar_edge);
    let foreground = alpha(c.foreground, 0.8);
    for (x, y, length, color) in [
        (71., 40., 16., c.green),
        (71., 70., 16., c.green),
        (93., 40., 19., foreground),
        (71., 55., 21., foreground),
        (98., 55., 34., foreground),
        (71., 48., 33., c.bright_blue),
        (110., 48., 17., c.magenta),
        (133., 48., 11., c.yellow),
    ] {
        preview.stroke(x, y, length, color);
    }
    preview.fill(92., 67., 4., 6., 0., c.cursor);
}

impl SettingsWindow {
    /// The previews of the eight window themes, in a picker `width` wide.
    pub fn theme_picker(
        &mut self,
        theme: &Theme,
        prefs: &PrefsState,
        width: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = &theme.palette;
        let custom = custom_terminal_schemes(prefs);
        let (columns, gap) = picker_grid(width);
        let compact = width < 548.;
        let card_width = (width - gap * (columns as f32 - 1.)) / columns as f32;
        let preview_height = (card_width - 2.) * VIEW_HEIGHT / VIEW_WIDTH;
        let mut grid = div().mt(px(14.)).flex().flex_col().gap(px(gap));
        for themes in ALL_APP_THEMES.chunks(columns) {
            let mut line = div().flex().gap(px(gap));
            for app_theme in themes {
                let light = app_theme.mode == Mode::Light;
                let checked = theme_checked(prefs, app_theme);
                let pinned = if light {
                    &prefs.light_terminal_scheme
                } else {
                    &prefs.dark_terminal_scheme
                };
                let scheme = terminal_scheme(
                    Some(if pinned.is_empty() {
                        app_theme.terminal_scheme
                    } else {
                        pinned.as_str()
                    }),
                    &custom,
                );
                let terminal = theme_with_color_overrides(
                    &scheme.theme,
                    &prefs.font_color,
                    &prefs.background_color,
                );
                let colors = PreviewColors::new(app_theme, &terminal);
                let primary = p.primary.main;
                let mut footer = div()
                    .flex()
                    .items_center()
                    .gap(px(if compact { 4. } else { 6. }))
                    .px(px(if compact { 6. } else { 10. }))
                    .h(px(34.))
                    .border_t_1()
                    .border_color(p.divider)
                    .child(icon(
                        if light {
                            "LightModeOutlined"
                        } else {
                            "DarkModeOutlined"
                        },
                        16.,
                        if checked { primary } else { p.text.secondary },
                    ))
                    .child(
                        label(app_theme.name)
                            .size(13.)
                            .weight(if checked { 650. } else { 550. })
                            .line_height(snap(13. * 1.5))
                            .color(p.text.primary),
                    );
                if checked {
                    footer = footer.child(div().ml_auto().child(icon("CheckCircle", 16., primary)));
                }
                let card = div()
                    .id(SharedString::from(format!(
                        "theme-{}",
                        app_theme.id.as_str()
                    )))
                    .w_full()
                    .rounded(px(CARD_RADIUS))
                    .border_1()
                    .border_color(if checked { primary } else { p.divider })
                    .overflow_hidden()
                    .bg(if checked {
                        p.action.selected
                    } else {
                        p.background_paper
                    })
                    .cursor_pointer()
                    .hover(move |style| style.border_color(primary))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_prefs(cx, |prefs| pick_theme(prefs, app_theme));
                    }))
                    .child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, _, window, _| paint_preview(bounds, colors, window),
                        )
                        .w_full()
                        .h(px(preview_height)),
                    )
                    .child(footer);
                let mut slot = div().relative().flex_1().min_w_0().child(card);
                if checked {
                    // The second line of the checked card's edge (`outline: 1px solid`),
                    // around the card and not in it.
                    slot = slot.child(
                        div()
                            .absolute()
                            .top(px(-1.))
                            .left(px(-1.))
                            .right(px(-1.))
                            .bottom(px(-1.))
                            .rounded(px(CARD_RADIUS + 1.))
                            .border_1()
                            .border_color(primary),
                    );
                }
                line = line.child(slot);
            }
            // A last line with fewer previews keeps the width of the others.
            for _ in themes.len()..columns {
                line = line.child(div().flex_1().min_w_0());
            }
            grid = grid.child(line);
        }
        grid.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn theme(id: &str) -> &'static AppTheme {
        ALL_APP_THEMES
            .iter()
            .find(|theme| theme.id.as_str() == id)
            .unwrap()
    }

    #[test]
    fn lays_the_previews_out_by_the_width_of_the_picker() {
        assert_eq!(picker_grid(200.), (1, 8.));
        assert_eq!(picker_grid(223.), (1, 8.));
        assert_eq!(picker_grid(224.), (2, 8.));
        assert_eq!(picker_grid(463.), (2, 8.));
        assert_eq!(picker_grid(464.), (4, 8.));
        assert_eq!(picker_grid(548.), (4, 12.));
    }

    #[test]
    fn system_checks_one_theme_in_each_mode() {
        let mut prefs = PrefsState {
            theme_mode: ThemeMode::Os,
            light_theme: LightTheme::Linen,
            dark_theme: DarkTheme::Nord,
            ..PrefsState::default()
        };
        let checked = |prefs: &PrefsState| -> Vec<&str> {
            ALL_APP_THEMES
                .iter()
                .filter(|theme| theme_checked(prefs, theme))
                .map(|theme| theme.id.as_str())
                .collect()
        };
        assert_eq!(checked(&prefs), ["linen", "nord"]);
        prefs.theme_mode = ThemeMode::Dark;
        assert_eq!(checked(&prefs), ["nord"]);
        prefs.theme_mode = ThemeMode::Light;
        assert_eq!(checked(&prefs), ["linen"]);
    }

    #[test]
    fn picking_a_preview_remembers_it_for_its_mode() {
        let mut prefs = PrefsState {
            theme_mode: ThemeMode::Os,
            ..PrefsState::default()
        };
        // System keeps following the device.
        pick_theme(&mut prefs, theme("dracula"));
        assert_eq!(prefs.theme_mode, ThemeMode::Os);
        assert_eq!(prefs.dark_theme, DarkTheme::Dracula);
        assert_eq!(prefs.light_theme, LightTheme::Light);
        // A fixed mode switches to the theme's mode and leaves the other choice alone.
        prefs.theme_mode = ThemeMode::Dark;
        pick_theme(&mut prefs, theme("cloud"));
        assert_eq!(prefs.theme_mode, ThemeMode::Light);
        assert_eq!(prefs.light_theme, LightTheme::Cloud);
        assert_eq!(prefs.dark_theme, DarkTheme::Dracula);
    }
}
