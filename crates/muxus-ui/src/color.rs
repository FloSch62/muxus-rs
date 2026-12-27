//! Color helpers: CSS-style hex parsing and MUI's `colorManipulator`
//! (`alpha`, `lighten`, `darken`, `getContrastRatio`), so derived palette
//! entries come out exactly as MUI computes them.

use std::time::{Duration, Instant};

use gpui_kit::{Hsla, Rgba};

/// `#rgb`, `#rrggbb` or `#rrggbbaa`. Anything else is opaque magenta, loud on purpose.
pub fn hex(value: &str) -> Hsla {
    parse_hex(value)
        .unwrap_or(Rgba {
            r: 1.,
            g: 0.,
            b: 1.,
            a: 1.,
        })
        .into()
}

/// Like [`hex`], but `None` for anything that is not a hex color.
pub fn try_hex(value: &str) -> Option<Hsla> {
    parse_hex(value).map(Into::into)
}

fn parse_hex(value: &str) -> Option<Rgba> {
    let digits = value.trim().strip_prefix('#')?;
    let channel = |s: &str| u8::from_str_radix(s, 16).ok().map(|v| v as f32 / 255.);
    let expand = |c: char| {
        let s: String = [c, c].iter().collect();
        channel(&s)
    };
    let mut chars = digits.chars();
    match digits.len() {
        3 => Some(Rgba {
            r: expand(chars.next()?)?,
            g: expand(chars.next()?)?,
            b: expand(chars.next()?)?,
            a: 1.,
        }),
        6 | 8 => Some(Rgba {
            r: channel(&digits[0..2])?,
            g: channel(&digits[2..4])?,
            b: channel(&digits[4..6])?,
            a: if digits.len() == 8 {
                channel(&digits[6..8])?
            } else {
                1.
            },
        }),
        _ => None,
    }
}

/// `rgba(r, g, b, a)` with 0–255 channels, as CSS writes it.
pub fn rgba8(r: u8, g: u8, b: u8, a: f32) -> Hsla {
    Rgba {
        r: r as f32 / 255.,
        g: g as f32 / 255.,
        b: b as f32 / 255.,
        a,
    }
    .into()
}

/// The color as CSS writes it, for a web page drawn in the app's colors: `#rrggbb` when
/// opaque, `rgba(r, g, b, a)` otherwise.
pub fn css(color: Hsla) -> String {
    let rgb = color.to_rgb();
    let byte = |value: f32| (value.clamp(0., 1.) * 255.).round() as u8;
    let (r, g, b) = (byte(rgb.r), byte(rgb.g), byte(rgb.b));
    if rgb.a >= 1. {
        format!("#{r:02x}{g:02x}{b:02x}")
    } else {
        let a = (rgb.a.clamp(0., 1.) * 1000.).round() / 1000.;
        format!("rgba({r}, {g}, {b}, {a})")
    }
}

/// MUI `alpha(color, value)`: the same color at an absolute opacity.
pub fn alpha(color: Hsla, value: f32) -> Hsla {
    Hsla {
        a: value.clamp(0., 1.),
        ..color
    }
}

/// A channel as MUI's `decomposeColor` reads it from a hex color: a whole number, 0–255.
fn channel8(value: f32) -> f32 {
    (value.clamp(0., 1.) * 255.).round()
}

/// A channel as MUI's `recomposeColor` writes it into `rgb()`: `parseInt`, so the fraction
/// is cut off (`lighten('#3b66f5', 0.2)` is `rgb(98, 132, 247)`, not 133).
fn recompose(value: f32) -> f32 {
    // The sum is done in f32 on whole numbers; a hair under a whole number is that number.
    (value + 1e-3).floor().clamp(0., 255.) / 255.
}

/// MUI `lighten(color, coefficient)`: each channel moves toward white.
pub fn lighten(color: Hsla, coefficient: f32) -> Hsla {
    let c = color.to_rgb();
    let channel = |value: f32| {
        let value = channel8(value);
        recompose(value + (255. - value) * coefficient)
    };
    Rgba {
        r: channel(c.r),
        g: channel(c.g),
        b: channel(c.b),
        a: c.a,
    }
    .into()
}

/// MUI `darken(color, coefficient)`: each channel scales toward black.
pub fn darken(color: Hsla, coefficient: f32) -> Hsla {
    let c = color.to_rgb();
    let channel = |value: f32| recompose(channel8(value) * (1. - coefficient));
    Rgba {
        r: channel(c.r),
        g: channel(c.g),
        b: channel(c.b),
        a: c.a,
    }
    .into()
}

/// WCAG relative luminance, as MUI's `getLuminance`.
pub fn luminance(color: Hsla) -> f32 {
    let c = color.to_rgb();
    let channel = |v: f32| {
        if v <= 0.03928 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(c.r) + 0.7152 * channel(c.g) + 0.0722 * channel(c.b)
}

/// MUI `getContrastRatio`.
pub fn contrast_ratio(a: Hsla, b: Hsla) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// Composite `top` over an opaque `bottom`, for places that need a solid color
/// equal to what a translucent layer looks like on a known background.
pub fn over(top: Hsla, bottom: Hsla) -> Hsla {
    let t = top.to_rgb();
    let b = bottom.to_rgb();
    let a = t.a;
    Rgba {
        r: t.r * a + b.r * (1. - a),
        g: t.g * a + b.g * (1. - a),
        b: t.b * a + b.b * (1. - a),
        a: 1.,
    }
    .into()
}

/// CSS `color-mix(in srgb, top share, bottom)` for opaque colors: `share` (0–1) of `top`
/// and the rest of `bottom`, channel by channel in sRGB.
pub fn mix_srgb(top: Hsla, share: f32, bottom: Hsla) -> Hsla {
    over(alpha(top, share), Hsla { a: 1., ..bottom })
}

/// What `color` comes to in a picture shown at `opacity` over `behind`, the opaque color
/// that lies behind all of the picture (CSS `opacity` on an element with children): the
/// color to draw outright where a group cannot be dimmed as one. Its own opacity stays, so
/// the layers of the picture are drawn one over another as they were, each in the color
/// this gives, and every point comes out as in the dimmed picture: the surface, what lies
/// on it, the soft edge of a letter and a shadow beside it alike.
pub fn seen_through(color: Hsla, opacity: f32, behind: Hsla) -> Hsla {
    let (color, behind) = (color.to_rgb(), behind.to_rgb());
    let share = opacity.clamp(0., 1.);
    let channel = |own: f32, under: f32| under + (own - under) * share;
    Rgba {
        r: channel(color.r, behind.r),
        g: channel(color.g, behind.g),
        b: channel(color.b, behind.b),
        a: color.a,
    }
    .into()
}

/// The veil over a piece of a dimmed picture that cannot be drawn in other colors (a
/// picture, a ring that turns, a badge that colors itself): `behind` at what the picture's
/// opacity leaves of it. The piece is drawn outright on its ground, the opaque color the
/// picture by itself has under it, and the veil over the box of both. Every point comes out
/// as in the dimmed picture: where the piece is opaque, where it lets its ground through,
/// and beside it, where the veiled ground is the color [`seen_through`] gives the ground.
pub fn veil(opacity: f32, behind: Hsla) -> Hsla {
    alpha(Hsla { a: 1., ..behind }, 1. - opacity.clamp(0., 1.))
}

/// The color `t` (0–1) of the way from one to another, as a page's transition moves a
/// color: channel by channel in sRGB, each weighted by its opacity.
pub fn lerp(from: Hsla, to: Hsla, t: f32) -> Hsla {
    let t = t.clamp(0., 1.);
    let (a, b) = (from.to_rgb(), to.to_rgb());
    let opacity = a.a + (b.a - a.a) * t;
    if opacity <= 0. {
        return Hsla { a: 0., ..to };
    }
    let channel = |x: f32, y: f32| (x * a.a + (y * b.a - x * a.a) * t) / opacity;
    Rgba {
        r: channel(a.r, b.r),
        g: channel(a.g, b.g),
        b: channel(a.b, b.b),
        a: opacity,
    }
    .into()
}

/// CSS `ease`, which a transition without a timing function runs on:
/// `cubic-bezier(0.25, 0.1, 0.25, 1)`.
pub fn ease(x: f32) -> f32 {
    crate::widgets::dialog::cubic_bezier(0.25, 0.1, 0.25, 1., x.clamp(0., 1.))
}

/// A color on its way to another (`transition: border-color 120ms`): it sets off from what
/// shows when another color is asked for, and arrives along CSS `ease`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorMove {
    from: Hsla,
    to: Hsla,
    started: Instant,
}

impl ColorMove {
    /// A color at rest.
    pub fn at(color: Hsla, now: Instant) -> Self {
        Self {
            from: color,
            to: color,
            started: now,
        }
    }

    /// `target` is wanted from `now` on. One that is wanted already changes nothing.
    pub fn toward(&mut self, target: Hsla, now: Instant, lasts: Duration) {
        if target != self.to {
            *self = Self {
                from: self.shown(now, lasts),
                to: target,
                started: now,
            };
        }
    }

    /// Whether the color is still on its way at `now`.
    pub fn moving(&self, now: Instant, lasts: Duration) -> bool {
        self.from != self.to && now.duration_since(self.started) < lasts
    }

    /// What shows at `now`.
    pub fn shown(&self, now: Instant, lasts: Duration) -> Hsla {
        if !self.moving(now, lasts) {
            return self.to;
        }
        let along = now.duration_since(self.started).as_secs_f32() / lasts.as_secs_f32();
        lerp(self.from, self.to, ease(along))
    }
}

/// A color in OKLab (CSS Color 4): lightness 0–1 and the two opponent axes. Values outside
/// the sRGB gamut are kept as they are, as CSS keeps them between two color functions.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Oklab {
    pub l: f32,
    pub a: f32,
    pub b: f32,
}

impl Oklab {
    /// The opaque sRGB color as OKLab.
    pub fn from_color(color: Hsla) -> Self {
        let c = color.to_rgb();
        let linear = |v: f32| {
            let v = v as f64;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        let (r, g, b) = (linear(c.r), linear(c.g), linear(c.b));
        let l = (0.412_221_470_8 * r + 0.536_332_536_3 * g + 0.051_445_992_9 * b).cbrt();
        let m = (0.211_903_498_2 * r + 0.680_699_545_1 * g + 0.107_396_956_6 * b).cbrt();
        let s = (0.088_302_461_9 * r + 0.281_718_837_6 * g + 0.629_978_700_5 * b).cbrt();
        Self {
            l: (0.210_454_255_3 * l + 0.793_617_785_0 * m - 0.004_072_046_8 * s) as f32,
            a: (1.977_998_495_1 * l - 2.428_592_205_0 * m + 0.450_593_709_9 * s) as f32,
            b: (0.025_904_037_1 * l + 0.782_771_766_2 * m - 0.808_675_766_0 * s) as f32,
        }
    }

    /// The color a screen shows for it: sRGB, with channels outside the gamut cut off at its
    /// edge (what Chromium paints; it does not run the CSS gamut mapping).
    pub fn to_color(self) -> Hsla {
        let (l, a, b) = (self.l as f64, self.a as f64, self.b as f64);
        let l_ = (l + 0.396_337_777_4 * a + 0.215_803_757_3 * b).powi(3);
        let m_ = (l - 0.105_561_345_8 * a - 0.063_854_172_8 * b).powi(3);
        let s_ = (l - 0.089_484_177_5 * a - 1.291_485_548_0 * b).powi(3);
        let gamma = |v: f64| {
            let v = v.clamp(0., 1.);
            (if v <= 0.003_130_8 {
                12.92 * v
            } else {
                1.055 * v.powf(1. / 2.4) - 0.055
            }) as f32
        };
        Rgba {
            r: gamma(4.076_741_662_1 * l_ - 3.307_711_591_3 * m_ + 0.230_969_929_2 * s_),
            g: gamma(-1.268_438_004_6 * l_ + 2.609_757_401_1 * m_ - 0.341_319_396_5 * s_),
            b: gamma(-0.004_196_086_3 * l_ - 0.703_418_614_7 * m_ + 1.707_614_701_0 * s_),
            a: 1.,
        }
        .into()
    }

    /// CSS `oklch(from color clamp(min, l, max) c h)`: the same hue and chroma, with the
    /// lightness moved into a band.
    pub fn clamp_lightness(self, min: f32, max: f32) -> Self {
        Self {
            l: self.l.clamp(min, max),
            ..self
        }
    }

    /// CSS `color-mix(in oklab, self share, other)` for opaque colors.
    pub fn mix(self, share: f32, other: Oklab) -> Self {
        let rest = 1. - share;
        Self {
            l: self.l * share + other.l * rest,
            a: self.a * share + other.a * rest,
            b: self.b * share + other.b * rest,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgb8(color: Hsla) -> (u8, u8, u8) {
        let c = color.to_rgb();
        (
            (c.r * 255.).round() as u8,
            (c.g * 255.).round() as u8,
            (c.b * 255.).round() as u8,
        )
    }

    #[test]
    fn parses_hex_forms() {
        assert_eq!(rgb8(hex("#3b66f5")), (0x3b, 0x66, 0xf5));
        assert_eq!(rgb8(hex("#fff")), (255, 255, 255));
        assert!((hex("#00000080").a - 128. / 255.).abs() < 1e-6);
        assert!(try_hex("blue").is_none());
    }

    #[test]
    fn lighten_and_darken_match_mui() {
        // MUI writes the result with `parseInt`: lighten('#3b66f5', 0.2) is
        // rgb(98, 132, 247) and darken('#3b66f5', 0.3) is rgb(41, 71, 171).
        assert_eq!(rgb8(lighten(hex("#3b66f5"), 0.2)), (98, 132, 247));
        assert_eq!(rgb8(darken(hex("#3b66f5"), 0.3)), (41, 71, 171));
        // Channels that land on a whole number stay there.
        assert_eq!(rgb8(lighten(hex("#000000"), 0.2)), (51, 51, 51));
        assert_eq!(rgb8(darken(hex("#ffffff"), 0.6)), (102, 102, 102));
        assert_eq!(rgb8(lighten(hex("#7b95fc"), 0.2)), (149, 170, 252));
        assert_eq!(rgb8(darken(hex("#7b95fc"), 0.3)), (86, 104, 176));
    }

    #[test]
    fn oklab_round_trips_and_mixes() {
        for value in [
            "#000000", "#ffffff", "#ef5350", "#ffee58", "#ab47bc", "#1d1d22",
        ] {
            assert_eq!(
                rgb8(Oklab::from_color(hex(value)).to_color()),
                rgb8(hex(value))
            );
        }
        // CSS Color 4: white is oklab(1 0 0), sRGB red is oklab(0.628 0.225 0.126).
        let white = Oklab::from_color(hex("#fff"));
        assert!((white.l - 1.).abs() < 1e-4 && white.a.abs() < 1e-4 && white.b.abs() < 1e-4);
        let red = Oklab::from_color(hex("#f00"));
        assert!((red.l - 0.628).abs() < 1e-3 && (red.a - 0.225).abs() < 1e-3);
        assert!((red.b - 0.126).abs() < 1e-3);
        // Half of each in sRGB is the plain average.
        assert_eq!(
            rgb8(mix_srgb(hex("#ffffff"), 0.5, hex("#000000"))),
            (128, 128, 128)
        );
    }

    /// `transition: border-color 120ms`: half of the way from one opaque color to another is
    /// their mean, a color that fades in from nothing keeps its hue, and a color on its way
    /// that is sent elsewhere sets off from what shows.
    /// A surface, a wash on it and the soft edge of a letter, dimmed as one picture over
    /// what is behind them, and drawn one by one in the colors `seen_through` gives: the
    /// same at every point, also where the surface lets what is behind it through.
    #[test]
    fn the_layers_of_a_dimmed_picture_can_be_drawn_outright() {
        let behind = hex("#eff0f3");
        let letter = alpha(hex("#1a1b1f"), 0.5);
        let wash = alpha(hex("#3d63dd"), 0.3);
        let shadow = alpha(hex("#000000"), 0.1);
        for surface in [hex("#ffffff"), alpha(hex("#3d63dd"), 0.12), hex("#23252b")] {
            let layers = [shadow, surface, wash, letter];
            // The picture by itself over what is behind it, then shown at four tenths.
            let whole = layers
                .iter()
                .fold(behind, |under, layer| over(*layer, under));
            let dimmed = mix_srgb(whole, 0.4, behind);
            // Each layer in its own color, one over another.
            let outright = layers.iter().fold(behind, |under, layer| {
                over(seen_through(*layer, 0.4, behind), under)
            });
            let (a, b) = (dimmed.to_rgb(), outright.to_rgb());
            for (x, y) in [(a.r, b.r), (a.g, b.g), (a.b, b.b)] {
                assert!(
                    (x - y).abs() < 0.5 / 255.,
                    "{dimmed:?} against {outright:?}"
                );
            }
            assert_eq!(seen_through(surface, 0.4, behind).a, surface.a);
        }
        // Nothing of the picture shows at 0, all of it at 1.
        assert_eq!(rgb8(seen_through(hex("#1a1b1f"), 0., behind)), rgb8(behind));
        assert_eq!(rgb8(seen_through(hex("#1a1b1f"), 1., behind)), (26, 27, 31));
    }

    /// A piece that keeps its own colors, on the ground the picture has under it and under
    /// the veil: the dimmed picture at every point, whatever the piece lets through, and
    /// beside the piece the ground as `seen_through` draws it.
    #[test]
    fn a_piece_under_a_veil_comes_out_as_in_the_dimmed_picture() {
        let behind = hex("#eff0f3");
        let close = |a: Hsla, b: Hsla| {
            let (a, b) = (a.to_rgb(), b.to_rgb());
            [(a.r, b.r), (a.g, b.g), (a.b, b.b)]
                .iter()
                .all(|(x, y)| (x - y).abs() < 0.5 / 255.)
        };
        for surface in [hex("#ffffff"), alpha(hex("#3d63dd"), 0.12), hex("#23252b")] {
            // The ground: the surface as the picture by itself shows it.
            let ground = over(surface, behind);
            for piece in [
                hex("#e5484d"),
                alpha(hex("#30a46c"), 0.5),
                alpha(hex("#000000"), 0.),
            ] {
                let dimmed = mix_srgb(over(piece, ground), 0.4, behind);
                let veiled = over(veil(0.4, behind), over(piece, ground));
                assert!(close(dimmed, veiled), "{dimmed:?} against {veiled:?}");
            }
            // Beside the piece the box is the color of the surface around it.
            let around = over(seen_through(surface, 0.4, behind), behind);
            assert!(close(over(veil(0.4, behind), ground), around));
        }
        // No veil over a picture shown whole, nothing but the veil over one not shown.
        assert_eq!(veil(1., behind).a, 0.);
        assert_eq!(veil(0., behind).a, 1.);
    }

    #[test]
    fn a_color_moves_to_another_as_a_transition_moves_it() {
        let close = |a: Hsla, b: Hsla| {
            let (a, b) = (a.to_rgb(), b.to_rgb());
            [a.r - b.r, a.g - b.g, a.b - b.b, a.a - b.a]
                .iter()
                .all(|d| d.abs() < 0.004)
        };
        let (edge, accent) = (hex("#dbdbe0"), hex("#3d5afe"));
        assert!(close(lerp(edge, accent, 0.), edge));
        assert!(close(lerp(edge, accent, 1.), accent));
        assert!(close(lerp(edge, accent, 0.5), rgba8(140, 155, 239, 1.)));
        // Out of nothing: the accent at half its strength, not a grey on the way.
        assert!(close(
            lerp(alpha(accent, 0.), accent, 0.5),
            alpha(accent, 0.5)
        ));

        let lasts = Duration::from_millis(120);
        let start = Instant::now();
        let after = |ms: u64| start + Duration::from_millis(ms);
        let mut color = ColorMove::at(edge, start);
        assert!(!color.moving(start, lasts));
        assert_eq!(color.shown(after(500), lasts), edge);
        color.toward(accent, start, lasts);
        assert!(color.moving(after(60), lasts));
        assert!(close(color.shown(start, lasts), edge));
        // CSS `ease` is ahead of the clock: most of the way at half time.
        let half = color.shown(after(60), lasts);
        assert!(close(half, lerp(edge, accent, ease(0.5))));
        assert!(ease(0.5) > 0.75 && ease(0.5) < 0.85);
        assert_eq!(color.shown(after(120), lasts), accent);
        assert!(!color.moving(after(120), lasts));
        // Asked for again, nothing starts over; sent back, it leaves from where it is.
        color.toward(accent, after(60), lasts);
        assert!(close(color.shown(after(60), lasts), half));
        color.toward(edge, after(60), lasts);
        assert!(close(color.shown(after(60), lasts), half));
        assert_eq!(color.shown(after(180), lasts), edge);
    }

    #[test]
    fn writes_colors_as_css() {
        assert_eq!(css(hex("#3b66f5")), "#3b66f5");
        assert_eq!(css(hex("#fff")), "#ffffff");
        assert_eq!(css(rgba8(0, 0, 0, 0.12)), "rgba(0, 0, 0, 0.12)");
        assert_eq!(css(alpha(hex("#ffffff"), 0.5)), "rgba(255, 255, 255, 0.5)");
    }

    #[test]
    fn contrast_picks_white_on_primary() {
        assert!(contrast_ratio(hex("#3b66f5"), hex("#fff")) >= 3.);
        assert!(contrast_ratio(hex("#e7b341"), hex("#fff")) < 3.);
    }
}
