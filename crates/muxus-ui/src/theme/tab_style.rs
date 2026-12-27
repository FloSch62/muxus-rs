//! How tabs, groups and split layouts are colored: a port of the color rules in
//! `client/src/components/tab-style.ts`.
//!
//! A tab's color (a host's color or a flag) tints its surface; nothing is striped. The
//! client writes these as CSS `color-mix()` and relative `oklch()` expressions and lets the
//! browser resolve them; here they are resolved to the color Chromium paints.
//!
//! `theme.palette.sidebar` is "the strip": the canvas in the window's own strips, and the
//! sheet inside the sidebar's panel (see [`Theme::sheet`]).

use gpui_kit::Hsla;

use super::{Mode, Theme};
use crate::color::{Oklab, alpha, hex, mix_srgb};

/// Below this width the group header and its tabs scroll together so neither covers the other.
pub const STICKY_GROUP_WIDTH: f32 = 488.;

/// The layout color is separate from the user's tab flags and host colors. It draws a
/// split's outline, never a surface.
pub const LAYOUT_COLORS_LIGHT: [&str; 8] = [
    "#365cce", "#047d70", "#9c4ab6", "#a3540c", "#b24067", "#137591", "#67751a", "#7051cd",
];
pub const LAYOUT_COLORS_DARK: [&str; 8] = [
    "#9bb7ff", "#58d5be", "#dd98ef", "#f4ab60", "#ff96b6", "#72cce9", "#b9ce65", "#b5a0ff",
];

/// `layoutAccent`: the outline color of the split layout number `index`.
pub fn layout_accent(theme: &Theme, index: usize) -> Hsla {
    let colors = match theme.palette.mode {
        Mode::Light => &LAYOUT_COLORS_LIGHT,
        Mode::Dark => &LAYOUT_COLORS_DARK,
    };
    hex(colors[index % colors.len()])
}

/// How a color tints a tab, per mode (`TINT`). `ink` is the lightness band (OKLCH) a color
/// is moved into before it draws the icon and the active tab's line: left as stored, a
/// yellow vanishes on white and a deep purple on the dark canvas. The others are the color's
/// share of the tab's surface, in percent: at rest and hovered over the strip, and on the
/// active tab over the sheet.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tint {
    pub ink: (f32, f32),
    pub rest: f32,
    pub hover: f32,
    pub active: f32,
}

pub const TINT_DARK: Tint = Tint {
    ink: (0.72, 0.86),
    rest: 15.,
    hover: 22.,
    active: 30.,
};
pub const TINT_LIGHT: Tint = Tint {
    ink: (0.5, 0.64),
    rest: 17.,
    hover: 24.,
    active: 34.,
};

/// How much of its color a group lays under its label, in percent (`GROUP_TINT`): at rest,
/// and deeper for the group in front. The tabs beside the label stay clear of it, so a
/// host's color is said once however many panes the group has.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GroupTint {
    pub rest: f32,
    pub current: f32,
}

pub const GROUP_TINT_DARK: GroupTint = GroupTint {
    rest: 10.,
    current: 20.,
};
pub const GROUP_TINT_LIGHT: GroupTint = GroupTint {
    rest: 8.,
    current: 14.,
};

/// `TINT[theme.palette.mode]`.
pub fn tint(mode: Mode) -> Tint {
    match mode {
        Mode::Light => TINT_LIGHT,
        Mode::Dark => TINT_DARK,
    }
}

/// `GROUP_TINT[theme.palette.mode]`.
pub fn group_tint(mode: Mode) -> GroupTint {
    match mode {
        Mode::Light => GROUP_TINT_LIGHT,
        Mode::Dark => GROUP_TINT_DARK,
    }
}

/// `--tab-ink` before it is painted: the color with its lightness moved into the mode's
/// band (`oklch(from var(--tab-color) clamp(…) c h)`), not yet cut to the screen's gamut.
fn ink_lab(theme: &Theme, color: Hsla) -> Oklab {
    let (min, max) = tint(theme.palette.mode).ink;
    Oklab::from_color(color).clamp_lightness(min, max)
}

/// `tabInkSx`: the color as an icon shows it, for a tab and for the group it belongs to.
pub fn tab_ink(theme: &Theme, color: Hsla) -> Hsla {
    ink_lab(theme, color).to_color()
}

/// `tintOn`: a translucent tint laid over an opaque surface, as one opaque color.
pub fn tint_on(tint: Hsla, surface: Hsla) -> Hsla {
    // The client writes the share with one decimal of a percent.
    let share = (tint.a * 1000.).round() / 1000.;
    mix_srgb(alpha(tint, 1.), share, surface)
}

/// `washOn`: `share` percent of a tab's color mixed into a surface (in OKLab). A light
/// surface takes the color as stored: the darker ink would grey it.
pub fn wash_on(theme: &Theme, color: Hsla, share: f32, surface: Hsla) -> Hsla {
    let wash = match theme.palette.mode {
        Mode::Dark => ink_lab(theme, color),
        Mode::Light => Oklab::from_color(color),
    };
    wash.mix(share / 100., Oklab::from_color(surface))
        .to_color()
}

/// The surface of a group in the strip (`groupSurfaceSx`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GroupSurface {
    /// `--group-bg`: the group's surface, which the tabs inside it stand on. Opaque, because
    /// the group's label stays in place over the tabs that scroll beneath it.
    pub bg: Hsla,
    /// `--group-label-bg`: the wash under the label of a group with a color.
    pub label_bg: Option<Hsla>,
    /// `--tab-ink` of a group with a color.
    pub ink: Option<Hsla>,
}

/// `groupSurfaceSx`: a group takes the theme's hover and selection tints, so the accent
/// color never comes to mean "current". A group with a color wears it as a wash under its
/// label, deeper for the group in front. While the group's tabs are out (`expanded`), the
/// label is one cell beside them; folded away, it is all there is of the group and the wash
/// is the whole of it.
pub fn group_surface(
    theme: &Theme,
    current: bool,
    color: Option<Hsla>,
    expanded: bool,
) -> GroupSurface {
    let action = theme.palette.action;
    let surface = tint_on(
        if current {
            action.selected
        } else {
            action.hover
        },
        theme.palette.sidebar,
    );
    let Some(color) = color else {
        return GroupSurface {
            bg: surface,
            label_bg: None,
            ink: None,
        };
    };
    let tint = group_tint(theme.palette.mode);
    let wash = wash_on(
        theme,
        color,
        if current { tint.current } else { tint.rest },
        surface,
    );
    GroupSurface {
        bg: if expanded { surface } else { wash },
        label_bg: Some(wash),
        ink: Some(tab_ink(theme, color)),
    }
}

/// Which strip a tab is drawn in (`mode` of `tabSurfaceSx`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TabStripMode {
    /// The shared strip, under group headers.
    Grouped,
    /// The shared strip without group headers: each tab carries its own tint.
    Flat,
    /// A pane's own strip.
    Independent,
}

/// The surface of a tab (`tabSurfaceSx`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TabSurface {
    /// `--tab-bg`: the opaque color behind the tab, which the status dot's ring uses too.
    pub bg: Hsla,
    /// Whether the tab paints `bg` at rest. An inactive tab of a pane's own strip does not:
    /// the strip's highlight shows through while a host is dragged over it.
    pub paints_bg: bool,
    /// `--tab-bg` under the pointer, for a tab that is not the active one.
    pub hover_bg: Option<Hsla>,
    /// Corner radius of the compact, raised tabs of the shared strip.
    pub radius: Option<f32>,
    /// The shadow under an active tab of the shared strip (`0 1px 3px`).
    pub shadow: Option<Hsla>,
    /// `--tab-ink`: the tab's color as its icon and its active line show it.
    pub ink: Option<Hsla>,
}

/// Corner radius of a tab of the shared strip, and of a split's tray.
pub const COMPACT_TAB_RADIUS: f32 = 7.;

/// `tabSurfaceSx`. `group_bg` is the surface of the group the tab stands in
/// ([`GroupSurface::bg`]), where there is one.
pub fn tab_surface(
    theme: &Theme,
    active: bool,
    color: Option<Hsla>,
    mode: TabStripMode,
    group_bg: Option<Hsla>,
) -> TabSurface {
    let p = theme.palette;
    let dark = p.mode.is_dark();
    let strip = p.sidebar;
    let sheet = p.background_default;
    let compact = mode != TabStripMode::Independent;
    let radius = compact.then_some(COMPACT_TAB_RADIUS);
    let shadow = (compact && active).then(|| alpha(p.common_black, if dark { 0.28 } else { 0.1 }));
    let ink = color.map(|color| tab_ink(theme, color));
    if let Some(color) = color
        && mode != TabStripMode::Grouped
    {
        let tint = tint(p.mode);
        return TabSurface {
            bg: if active {
                wash_on(theme, color, tint.active, sheet)
            } else {
                wash_on(theme, color, tint.rest, strip)
            },
            paints_bg: true,
            hover_bg: (!active).then(|| wash_on(theme, color, tint.hover, strip)),
            radius,
            shadow,
            ink,
        };
    }
    if compact {
        let surface = group_bg.unwrap_or(strip);
        // Paper alone is too close to a dark group's surface to read as raised.
        let raised = if dark {
            mix_srgb(p.text.primary, 0.13, p.background_paper)
        } else {
            p.background_paper
        };
        return TabSurface {
            bg: if active { raised } else { surface },
            paints_bg: true,
            hover_bg: (!active).then(|| tint_on(p.action.hover, surface)),
            radius,
            shadow,
            ink,
        };
    }
    if active {
        return TabSurface {
            bg: sheet,
            paints_bg: true,
            hover_bg: None,
            radius,
            shadow,
            ink,
        };
    }
    // Let the strip's highlight show through when dragging a host over it.
    TabSurface {
        bg: strip,
        paints_bg: false,
        hover_bg: Some(tint_on(p.action.hover, strip)),
        radius,
        shadow,
        ink,
    }
}

/// A tab at rest in the flat strip stays distinct from the strip, in a tray or on its own:
/// 5% of the text color over its `--tab-bg` (`tileSurfaceSx`).
pub fn flat_rest_surface(theme: &Theme, tab_bg: Hsla) -> Hsla {
    mix_srgb(theme.palette.text.primary, 0.05, tab_bg)
}

/// The outline a split layout draws around its member tabs (`tileSurfaceSx`): a continuous,
/// rounded tray joins adjacent members, and a member apart from the others keeps the tray's
/// outline. The outline is all a split adds: the surface inside stays the tab's own, so a
/// host's color reads the same in a split as out of one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TileOutline {
    /// `--layout-accent`: what the outline turns to while a member is hovered.
    pub accent: Hsla,
    /// The 1px outline: the accent at 0.42 for a layout on screen, 0.25 for one that is not.
    pub edge: Hsla,
    /// Whether the left and right edges are drawn (not where a neighbour joins).
    pub left_edge: bool,
    pub right_edge: bool,
    /// Corner radii: top left, top right, bottom right, bottom left.
    pub radii: [f32; 4],
    /// The hairline between two joined members (`inset -1px 0`, the accent at 0.2).
    pub seam: Option<Hsla>,
    /// Space after the tile in the flat strip (`mr`), none where the next member joins.
    pub margin_right: f32,
}

/// `tileSurfaceSx` for a member of the layout number `index`. `visible` says the layout is
/// on screen; `joined_left` / `joined_right` that the neighbour on that side belongs to the
/// same layout; `flat` that the strip has no group headers (only there do members join).
pub fn tile_outline(
    theme: &Theme,
    index: usize,
    visible: bool,
    joined_left: bool,
    joined_right: bool,
    flat: bool,
) -> TileOutline {
    let accent = layout_accent(theme, index);
    let left = flat && joined_left;
    let right = flat && joined_right;
    let corner = |joined: bool| if joined { 0. } else { COMPACT_TAB_RADIUS };
    TileOutline {
        accent,
        edge: alpha(accent, if visible { 0.42 } else { 0.25 }),
        left_edge: !left,
        right_edge: !right,
        radii: [corner(left), corner(right), corner(right), corner(left)],
        seam: right.then(|| alpha(accent, 0.2)),
        margin_right: if flat && !right { 6. } else { 0. },
    }
}

/// The line that shows where a dragged tab lands (`insertionLineSx`): 2px of the primary
/// color, 3px short of the strip at both ends, with a glow.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InsertionLine {
    pub color: Hsla,
    /// `0 0 8px` around the line.
    pub glow: Hsla,
    pub width: f32,
    pub inset: f32,
    pub radius: f32,
}

/// `insertionLineSx`.
pub fn insertion_line(theme: &Theme) -> InsertionLine {
    let primary = theme.palette.primary.main;
    InsertionLine {
        color: primary,
        glow: alpha(primary, 0.4),
        width: 2.,
        inset: 3.,
        radius: 1.,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemeId;

    fn rgb(color: Hsla) -> String {
        let c = color.to_rgb();
        let byte = |value: f32| (value * 255.).round() as u8;
        format!("#{:02x}{:02x}{:02x}", byte(c.r), byte(c.g), byte(c.b))
    }

    /// One color of the reference: what `key` names, in this theme.
    fn resolve(theme: &Theme, key: &str) -> Option<Hsla> {
        let words: Vec<&str> = key.split(' ').collect();
        let color = |word: &str| (word != "-").then(|| hex(word));
        Some(match words.as_slice() {
            ["ink", value] => tab_ink(theme, hex(value)),
            ["accent", index] => layout_accent(theme, index.parse().ok()?),
            ["flat-rest", "-"] => {
                let tab = tab_surface(theme, false, None, TabStripMode::Flat, None);
                flat_rest_surface(theme, tab.bg)
            }
            ["group", state, fold, part, value] => {
                let surface =
                    group_surface(theme, *state == "current", color(value), *fold == "open");
                match *part {
                    "bg" => surface.bg,
                    "label" => surface.label_bg?,
                    _ => return None,
                }
            }
            [kind @ ("tab" | "sheet-tab"), mode, state, value] => {
                let inner = theme.sheet();
                let theme = if *kind == "sheet-tab" { &inner } else { theme };
                let (mode, group_bg) = match *mode {
                    "flat" => (TabStripMode::Flat, None),
                    "independent" => (TabStripMode::Independent, None),
                    "grouped-current" => (
                        TabStripMode::Grouped,
                        Some(group_surface(theme, true, None, true).bg),
                    ),
                    "grouped-rest" => (
                        TabStripMode::Grouped,
                        Some(group_surface(theme, false, None, true).bg),
                    ),
                    _ => return None,
                };
                let surface = tab_surface(theme, *state == "active", color(value), mode, group_bg);
                match *state {
                    "hover" => surface.hover_bg?,
                    _ => surface.bg,
                }
            }
            _ => return None,
        })
    }

    /// Every tab, group and layout color, in every window theme, against the color Chromium
    /// paints for the client's CSS (theme/reference/tab_style.tsv, written by
    /// hack/theme-reference.mts).
    #[test]
    fn tab_colors_match_what_chromium_paints() {
        let reference = include_str!("reference/tab_style.tsv");
        let mut checked = 0;
        let mut wrong = Vec::new();
        for line in reference.lines() {
            let mut fields = line.split('\t');
            let (Some(id), Some(key), Some(value)) = (fields.next(), fields.next(), fields.next())
            else {
                panic!("malformed reference line: {line}");
            };
            let theme = Theme::build(ThemeId::parse(id).expect("a theme id").theme());
            let Some(color) = resolve(&theme, key) else {
                panic!("the reference has a color the test does not know: {key}");
            };
            if rgb(color) != value {
                wrong.push(format!("{line}\tgot {}", rgb(color)));
            }
            checked += 1;
        }
        assert_eq!(checked, 8 * 186, "colors per theme");
        assert!(
            wrong.is_empty(),
            "{} colors differ from Chromium:\n{}",
            wrong.len(),
            wrong.join("\n")
        );
    }

    #[test]
    fn a_tab_color_is_moved_into_the_modes_lightness_band() {
        let dark = Theme::build(ThemeId::Dark.theme());
        let light = Theme::build(ThemeId::Light.theme());
        // A deep green is lifted on the dark canvas, a yellow darkened on white.
        assert_eq!(rgb(tab_ink(&dark, hex("#1b5e20"))), "#75b876");
        let yellow = Oklab::from_color(tab_ink(&light, hex("#ffee58")));
        assert!(yellow.l < 0.66, "lightness {}", yellow.l);
        // A color already inside the band is left as stored.
        assert_eq!(rgb(tab_ink(&dark, hex("#26c6da"))), "#26c6da");
    }

    #[test]
    fn an_inactive_tab_of_a_panes_own_strip_paints_nothing_at_rest() {
        let theme = Theme::build(ThemeId::Dark.theme());
        let rest = tab_surface(&theme, false, None, TabStripMode::Independent, None);
        assert!(!rest.paints_bg);
        assert_eq!(rest.bg, theme.palette.sidebar);
        assert!(rest.hover_bg.is_some() && rest.radius.is_none() && rest.shadow.is_none());
        let active = tab_surface(&theme, true, None, TabStripMode::Independent, None);
        assert!(active.paints_bg && active.hover_bg.is_none());
        assert_eq!(active.bg, theme.palette.background_default);
        // The shared strip's tabs are compact and raised, and only the active one is lifted.
        let flat = tab_surface(&theme, true, None, TabStripMode::Flat, None);
        assert_eq!(flat.radius, Some(COMPACT_TAB_RADIUS));
        assert_eq!(flat.shadow, Some(alpha(theme.palette.common_black, 0.28)));
        let flat_rest = tab_surface(&theme, false, None, TabStripMode::Flat, None);
        assert_eq!(flat_rest.shadow, None);
        // Under a group header the group says the color; the tab keeps its ink only.
        let grouped = tab_surface(
            &theme,
            false,
            Some(hex("#ef5350")),
            TabStripMode::Grouped,
            None,
        );
        assert_eq!(grouped.bg, theme.palette.sidebar);
        assert!(grouped.ink.is_some());
    }

    #[test]
    fn a_splits_tray_joins_its_members_in_the_flat_strip_only() {
        let theme = Theme::build(ThemeId::Light.theme());
        let alone = tile_outline(&theme, 0, true, false, false, true);
        assert_eq!(alone.radii, [7.; 4]);
        assert!(alone.left_edge && alone.right_edge && alone.seam.is_none());
        assert_eq!(alone.margin_right, 6.);
        assert_eq!(alone.edge, alpha(hex("#365cce"), 0.42));
        let first = tile_outline(&theme, 0, false, false, true, true);
        assert_eq!(first.radii, [7., 0., 0., 7.]);
        assert!(first.left_edge && !first.right_edge);
        assert_eq!(first.seam, Some(alpha(hex("#365cce"), 0.2)));
        assert_eq!(first.margin_right, 0.);
        assert_eq!(first.edge, alpha(hex("#365cce"), 0.25));
        // Under group headers members never join.
        let grouped = tile_outline(&theme, 8, true, true, true, false);
        assert_eq!(grouped.radii, [7.; 4]);
        assert_eq!(grouped.margin_right, 0.);
        assert_eq!(grouped.accent, hex("#365cce"));
    }

    // Port of tests/unit/client/tab-style.test.ts.
    #[test]
    fn uses_the_tab_tint_when_the_shared_strip_hides_group_headers() {
        for app in &crate::theme::appearance::ALL_APP_THEMES {
            let theme = Theme::build(app);
            let color = Some(hex("#ef5350"));
            for active in [false, true] {
                let of = |color, mode| tab_surface(&theme, active, color, mode, None).bg;
                let flat = of(color, TabStripMode::Flat);
                let neutral = of(None, TabStripMode::Flat);
                assert_eq!(flat, of(color, TabStripMode::Independent), "{}", app.name);
                assert_ne!(flat, neutral, "{}", app.name);
                assert_eq!(of(color, TabStripMode::Grouped), neutral, "{}", app.name);
            }
        }
    }
}
