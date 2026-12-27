//! A single-line text element with CSS `letter-spacing` and
//! `text-overflow: ellipsis`.
//!
//! GPUI's text layout has no tracking, and the Muxus chrome sets most of its
//! labels with -0.1px (sidebar rows, tabs, status bar) or -0.2px (h5/h6). Over
//! a 20-character label that is 2–4px of width, enough to move every
//! ellipsis and count badge. This element shapes the line with GPUI's text
//! system and paints the glyphs itself, adding the tracking after every
//! character as Chrome does (the trailing one included), with optional
//! ligatures off while tracking is non-zero, as CSS requires.

use std::sync::Arc;

use crate::zoom::{css, layout_px, px};
use gpui_kit::{
    App, Bounds, Element, ElementId, Font, FontFeatures, FontStyle, FontWeight, GlobalElementId,
    Hsla, InspectorElementId, LayoutId, LineLayout, Pixels, SharedString, Size, Style, TextRun,
    Window, point, relative,
};

use crate::theme::fonts;

/// The height of measured lines on the device's grid, to the nearest pixel. GPUI rounds what
/// a leaf measures up to the next device pixel: left to that, every line of 18.59px is a part
/// of a pixel taller than Chromium's, which keeps the fraction, and a column of them (a
/// dialog's paper, a button in a row of a panel) half a pixel to two taller. The nearest
/// pixel is half of one off at most, and as often under as over.
fn line_box(height: f32, window: &Window) -> Pixels {
    let scale = window.scale_factor();
    // A hair under the pixel: the rounding up that follows lands on it at any scale.
    layout_px((((height * scale).round() - 0.01) / scale).max(0.))
}

/// `label(text)`: a one-line label in the UI font.
pub fn label(text: impl Into<SharedString>) -> Label {
    Label {
        text: text.into(),
        family: fonts::UI.into(),
        size: 13.,
        weight: 400.,
        line_height: None,
        tracking: 0.,
        color: Hsla::black(),
        truncate: true,
        grow: false,
        tabular: false,
        italic: false,
        nudge: 0.,
        strut: None,
        middle: None,
        narrow: crate::host_name::NARROW,
        truncation: None,
        hide_below: None,
    }
}

/// Whether a label was cut when it was last painted, for the tooltip that
/// then shows all of it ([`crate::widgets::tooltip::Tooltip::truncated`]).
pub type Truncation = std::rc::Rc<std::cell::Cell<bool>>;

pub struct Label {
    text: SharedString,
    family: SharedString,
    size: f32,
    weight: f32,
    line_height: Option<f32>,
    tracking: f32,
    color: Hsla,
    truncate: bool,
    grow: bool,
    tabular: bool,
    italic: bool,
    nudge: f32,
    strut: Option<f32>,
    /// The byte where the end of the name starts, kept when the line is cut.
    middle: Option<usize>,
    /// Up to this width only the start is kept.
    narrow: f32,
    truncation: Option<Truncation>,
    /// Up to this width nothing is drawn.
    hide_below: Option<f32>,
}

impl Label {
    /// Cut a line that does not fit in its middle instead of at its end: the
    /// letters that fit, the dots, and the text from byte `end_from` on
    /// (`HostName.tsx`). `None` cuts at the end as usual.
    pub fn elide_middle(mut self, end_from: Option<usize>) -> Self {
        self.middle = end_from.filter(|at| *at > 0 && self.text.is_char_boundary(*at));
        self
    }

    /// The width up to which a line cut in its middle keeps only its start
    /// (the `narrow` container query; 110px by default).
    pub fn narrow(mut self, width: f32) -> Self {
        self.narrow = width;
        self
    }

    /// Record in `flag` whether the line is cut, every time it is painted.
    pub fn truncation(mut self, flag: &Truncation) -> Self {
        self.truncation = Some(flag.clone());
        self
    }

    /// Lay the line out as inline text inside a block whose font is `size`
    /// px (same family): Chrome's line box then has that font's strut, so the
    /// baseline sits where the block's own text would put it (a caption
    /// `span` under an h6 `DialogTitle`). Set the line height to the block's.
    pub fn strut(mut self, size: f32) -> Self {
        self.strut = Some(size);
        self
    }

    /// Move the baseline by `dy` px, for places where Chrome's rasterization
    /// lands text off its layout position (see docs/parity/ui-shell.md).
    pub fn nudge(mut self, dy: f32) -> Self {
        self.nudge = dy;
        self
    }

    /// Size, weight, line height and tracking of a theme typography variant.
    pub fn variant(mut self, variant: crate::theme::TextVariant) -> Self {
        self.size = variant.size;
        self.weight = variant.weight;
        self.line_height = Some(variant.line_height);
        self.tracking = variant.letter_spacing;
        self
    }

    pub fn size(mut self, size: f32) -> Self {
        self.size = size;
        self
    }

    pub fn weight(mut self, weight: f32) -> Self {
        self.weight = weight;
        self
    }

    /// Line height in px; defaults to 1.5 × size (the body line height labels inherit).
    pub fn line_height(mut self, line_height: f32) -> Self {
        self.line_height = Some(line_height);
        self
    }

    /// CSS `letter-spacing` in px.
    pub fn tracking(mut self, tracking: f32) -> Self {
        self.tracking = tracking;
        self
    }

    pub fn color(mut self, color: Hsla) -> Self {
        self.color = color;
        self
    }

    pub fn family(mut self, family: impl Into<SharedString>) -> Self {
        self.family = family.into();
        self
    }

    /// Draw the whole line even when it overflows (no ellipsis).
    pub fn no_truncate(mut self) -> Self {
        self.truncate = false;
        self
    }

    /// Take the free space of a flex row (`flex: 1`).
    pub fn grow(mut self) -> Self {
        self.grow = true;
        self
    }

    /// `font-style: italic`. Inter is slanted as Chromium slants it (the client has no italic
    /// Inter either, see `crate::fonts`); JetBrains Mono has italic faces at 400 and 700.
    pub fn italic(mut self) -> Self {
        self.italic = true;
        self
    }

    /// `font-variant-numeric: tabular-nums`.
    pub fn tabular_nums(mut self) -> Self {
        self.tabular = true;
        self
    }

    /// Draw nothing while the line is given `width` px or less, rather than a
    /// lone letter and the dots (`max-width: calc((100% - width) * 999)` on
    /// the text of a box that shrinks to nothing).
    pub fn hide_below(mut self, width: f32) -> Self {
        self.hide_below = Some(width);
        self
    }

    /// The width of the whole line in CSS px (its `max-content`), for a
    /// layout that has to know it before the line is laid out: a flex item
    /// that grows up to its own text (`max-width: max-content`). It is the
    /// width the layout gives the line, which rounds a measured size up to
    /// whole device pixels: a box of exactly this width never cuts it.
    pub fn natural_width(&self, window: &Window) -> f32 {
        let scale = window.scale_factor();
        crate::zoom::unzoom(layout_px(
            (self.shaped_width(window) * scale).ceil() / scale,
        ))
    }

    /// The width of the whole line in CSS px as the font gives it, fractions
    /// of a pixel included. A browser adds the lines of a row up like this,
    /// where the layout here rounds each line up to whole device pixels: a
    /// row of boxes that are each given the sum of their lines keeps the
    /// browser's places instead of drifting by a pixel a box. A line in a box
    /// of this width has to be one that is never cut ([`Label::no_truncate`]).
    pub fn exact_width(&self, window: &Window) -> f32 {
        crate::zoom::unzoom(layout_px(self.shaped_width(window)))
    }

    /// The shaped line's width with its tracking, in layout space.
    fn shaped_width(&self, window: &Window) -> f32 {
        let layout = shape(&self.text, &self.font(), self.size, self.color, window);
        let chars = self.text.chars().count() as f32;
        f32::from(layout.width) + css(self.tracking) * chars
    }

    fn font(&self) -> Font {
        let mut features: Vec<(String, u32)> = Vec::new();
        if self.tracking != 0. {
            for tag in ["liga", "clig", "dlig", "hlig"] {
                features.push((tag.into(), 0));
            }
        }
        if self.tabular {
            features.push(("tnum".into(), 1));
        }
        Font {
            family: self.family.clone(),
            features: FontFeatures(Arc::new(features)),
            fallbacks: None,
            weight: FontWeight(self.weight),
            style: if self.italic {
                FontStyle::Italic
            } else {
                FontStyle::Normal
            },
        }
    }

    fn line_height_px(&self) -> f32 {
        self.line_height.unwrap_or(self.size * 1.5)
    }
}

/// The shaped line, with where each character starts (the label's paint state).
pub struct Shaped {
    layout: Arc<LineLayout>,
    /// Byte offset of every character boundary (including the end).
    boundaries: Vec<usize>,
    ellipsis: Arc<LineLayout>,
}

fn shape(text: &str, font: &Font, size: f32, color: Hsla, window: &Window) -> Arc<LineLayout> {
    let run = TextRun {
        len: text.len(),
        font: font.clone(),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window
        .text_system()
        .layout_line(text, px(size), &[run], None)
}

impl Shaped {
    /// The pen position where the character starting at `byte` begins.
    fn x_at(&self, byte: usize) -> f32 {
        if byte >= self.layout.len {
            return f32::from(self.layout.width);
        }
        self.layout
            .runs
            .iter()
            .flat_map(|run| run.glyphs.iter())
            .filter(|glyph| glyph.index >= byte)
            .map(|glyph| f32::from(glyph.position.x))
            .fold(f32::INFINITY, f32::min)
            .min(f32::from(self.layout.width))
    }

    /// How the line is cut to fit `available` px, with `tracking` after every
    /// character: at its end, or in its middle when `middle` names the byte
    /// where the end starts and there is room for more than the dots and
    /// that end.
    fn cut(
        &self,
        available: f32,
        tracking: f32,
        middle: Option<usize>,
        narrow: f32,
        justified_from: f32,
    ) -> Cut {
        let total = self.boundaries.len() - 1;
        let at = cut_at(
            total,
            |chars| self.tracked_width(chars, tracking),
            f32::from(self.ellipsis.width) + tracking,
            available,
            middle.map(|byte| self.char_count_before(byte)),
            narrow,
            justified_from,
        );
        match at {
            CutAt::None => Cut::None,
            CutAt::End(keep) => Cut::End(self.boundaries[keep]),
            CutAt::Middle {
                keep,
                spread,
                dots_x,
                end,
            } => Cut::Middle {
                start_end: self.boundaries[keep],
                spread,
                dots_x,
                end_from: self.boundaries[end],
            },
        }
    }

    fn char_count_before(&self, byte: usize) -> usize {
        self.boundaries.iter().take_while(|&&b| b < byte).count()
    }

    /// Width of the first `chars` characters with tracking after each one.
    fn tracked_width(&self, chars: usize, tracking: f32) -> f32 {
        let byte = self
            .boundaries
            .get(chars)
            .copied()
            .unwrap_or(self.layout.len);
        self.x_at(byte) + tracking * chars as f32
    }
}

/// [`Cut`] in characters instead of bytes.
#[derive(Clone, Copy, Debug, PartialEq)]
enum CutAt {
    None,
    End(usize),
    Middle {
        keep: usize,
        spread: f32,
        dots_x: f32,
        end: usize,
    },
}

/// Where a line of `total` characters is cut to fit `available` px.
/// `width_of(n)` is the width of its first `n` characters, `dots` that of the
/// dots, and `middle` the number of characters before its end part.
fn cut_at(
    total: usize,
    width_of: impl Fn(usize) -> f32,
    dots: f32,
    available: f32,
    middle: Option<usize>,
    narrow: f32,
    justified_from: f32,
) -> CutAt {
    if width_of(total) <= available + 0.01 {
        return CutAt::None;
    }
    if let Some(end) = middle.filter(|end| available > narrow && *end <= total) {
        let room = available - dots - (width_of(total) - width_of(end));
        if room > 0. {
            let keep = (0..=end)
                .rev()
                .find(|chars| width_of(*chars) <= room)
                .unwrap_or(0);
            // `text-justify: inter-character`: the letters fill their line,
            // so the dots follow them without a gap.
            let spread = if available >= justified_from && keep > 1 {
                (room - width_of(keep)) / (keep - 1) as f32
            } else {
                0.
            };
            return CutAt::Middle {
                keep,
                spread,
                dots_x: room,
                end,
            };
        }
    }
    // Keep as many characters as fit in front of the dots, and the first one whatever the
    // room: a browser never puts the dots in the place of the first character. Where the two
    // do not fit, they are cut at the end of the box.
    let keep = (1..total)
        .rev()
        .find(|chars| width_of(*chars) + dots <= available)
        .unwrap_or(1);
    CutAt::End(keep)
}

/// Where a line that does not fit is cut.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cut {
    /// It fits.
    None,
    /// The bytes before this one, then the dots.
    End(usize),
    /// The bytes before `start_end`, each letter `spread` px further apart,
    /// the dots at `dots_x` and the bytes from `end_from` on after them.
    Middle {
        start_end: usize,
        spread: f32,
        dots_x: f32,
        end_from: usize,
    },
}

impl Element for Label {
    type RequestLayoutState = ();
    type PrepaintState = Option<(Shaped, Cut)>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style {
            flex_shrink: 1.,
            ..Default::default()
        };
        style.min_size.width = px(0.).into();
        if self.grow {
            style.flex_grow = 1.;
            style.flex_basis = relative(0.).into();
        }
        let text = self.text.clone();
        let font = self.font();
        let size = self.size;
        // The shaped line is in layout space already; the CSS lengths join it scaled.
        let tracking = css(self.tracking);
        let height = css(self.line_height_px());
        let color = self.color;
        let layout_id = window.request_measured_layout(style, move |_, _, window, _| {
            let layout = shape(&text, &font, size, color, window);
            let chars = text.chars().count() as f32;
            Size {
                width: layout_px(f32::from(layout.width) + tracking * chars),
                height: line_box(height, window),
            }
        });
        let _ = cx;
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        _: &mut App,
    ) -> Self::PrepaintState {
        if self
            .hide_below
            .is_some_and(|width| f32::from(bounds.size.width) <= css(width))
        {
            if let Some(flag) = &self.truncation {
                flag.set(true);
            }
            return None;
        }
        let font = self.font();
        let layout = shape(&self.text, &font, self.size, self.color, window);
        let mut boundaries: Vec<usize> = self.text.char_indices().map(|(i, _)| i).collect();
        boundaries.push(self.text.len());
        let ellipsis = shape("…", &font, self.size, self.color, window);
        let shaped = Shaped {
            layout,
            boundaries,
            ellipsis,
        };
        let cut = if self.truncate {
            shaped.cut(
                f32::from(bounds.size.width),
                css(self.tracking),
                self.middle,
                css(self.narrow),
                css(crate::host_name::JUSTIFIED_FROM),
            )
        } else {
            Cut::None
        };
        if let Some(flag) = &self.truncation {
            flag.set(cut != Cut::None);
        }
        Some((shaped, cut))
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        _: &mut App,
    ) {
        let Some((shaped, cut)) = prepaint.take() else {
            return;
        };
        // Everything below is in layout space (scaled with the interface).
        let line_height = css(self.line_height_px());
        let tracking = css(self.tracking);
        let layout = &shaped.layout;
        // Chrome's line layout: ascent and descent rounded to whole CSS pixels,
        // the baseline a whole number of pixels below the line box top.
        let scale = self.strut.map_or(1., |strut| strut / self.size);
        let ascent = (f32::from(layout.ascent) * scale).round();
        let descent = (f32::from(layout.descent) * scale).round();
        let baseline = f32::from(bounds.origin.y)
            + (ascent + (line_height - ascent - descent) / 2.).floor()
            + css(self.nudge);
        let left = f32::from(bounds.origin.x);
        let font_size = px(self.size);
        // Clip horizontally only, as `overflow: hidden` on a line box would:
        // ascenders and descenders may reach past a tight line height.
        let mask = Bounds {
            origin: point(bounds.origin.x, bounds.origin.y - layout_px(line_height)),
            size: Size {
                width: bounds.size.width,
                height: layout_px(line_height * 3.),
            },
        };
        window.with_content_mask(Some(gpui_kit::ContentMask { bounds: mask }), |window| {
            let dots_width = f32::from(shaped.ellipsis.width) + tracking;
            for run in &layout.runs {
                for glyph in &run.glyphs {
                    let chars = shaped.char_count_before(glyph.index) as f32;
                    let at = f32::from(glyph.position.x);
                    let x = match cut {
                        Cut::None => at + tracking * chars,
                        Cut::End(end) if glyph.index < end => at + tracking * chars,
                        Cut::Middle {
                            start_end, spread, ..
                        } if glyph.index < start_end => at + (tracking + spread) * chars,
                        Cut::Middle {
                            dots_x, end_from, ..
                        } if glyph.index >= end_from => {
                            let skipped = shaped.char_count_before(end_from) as f32;
                            dots_x + dots_width + at - shaped.x_at(end_from)
                                + tracking * (chars - skipped)
                        }
                        _ => continue,
                    };
                    let origin = point(layout_px(left + x), layout_px(baseline));
                    let result = if glyph.is_emoji {
                        window.paint_emoji(origin, run.font_id, glyph.id, font_size)
                    } else {
                        window.paint_glyph(origin, run.font_id, glyph.id, font_size, self.color)
                    };
                    let _ = result;
                }
            }
            let dots = match cut {
                Cut::None => None,
                Cut::End(end) => {
                    Some(shaped.tracked_width(shaped.char_count_before(end), tracking))
                }
                Cut::Middle { dots_x, .. } => Some(dots_x),
            };
            if let Some(dots) = dots {
                let x = left + dots;
                for run in &shaped.ellipsis.runs {
                    for glyph in &run.glyphs {
                        let origin = point(
                            layout_px(x + f32::from(glyph.position.x)),
                            layout_px(baseline),
                        );
                        let _ = window.paint_glyph(
                            origin,
                            run.font_id,
                            glyph.id,
                            font_size,
                            self.color,
                        );
                    }
                }
            }
        });
    }
}

/// `paragraph(text)`: wrapping text set on Chrome's line model, for body
/// copy (the empty pane's description, card captions, empty states). Lines
/// break where GPUI's wrapper breaks them; each line's baseline is placed the
/// way Chrome places it, so wrapped text lines up with [`Label`]s beside it.
pub fn paragraph(text: impl Into<SharedString>) -> Paragraph {
    Paragraph {
        text: text.into(),
        family: fonts::UI.into(),
        size: 13.,
        weight: 400.,
        line_height: None,
        color: Hsla::black(),
        center: false,
    }
}

pub struct Paragraph {
    text: SharedString,
    family: SharedString,
    size: f32,
    weight: f32,
    line_height: Option<f32>,
    color: Hsla,
    center: bool,
}

impl Paragraph {
    /// Size, weight and line height of a theme typography variant.
    pub fn variant(mut self, variant: crate::theme::TextVariant) -> Self {
        self.size = variant.size;
        self.weight = variant.weight;
        self.line_height = Some(variant.line_height);
        self
    }

    pub fn size(mut self, size: f32) -> Self {
        self.size = size;
        self
    }

    pub fn weight(mut self, weight: f32) -> Self {
        self.weight = weight;
        self
    }

    pub fn line_height(mut self, line_height: f32) -> Self {
        self.line_height = Some(line_height);
        self
    }

    pub fn color(mut self, color: Hsla) -> Self {
        self.color = color;
        self
    }

    /// Another face than the UI's: the mono one, for text that is read letter by letter.
    pub fn family(mut self, family: impl Into<SharedString>) -> Self {
        self.family = family.into();
        self
    }

    /// `text-align: center`.
    pub fn center(mut self) -> Self {
        self.center = true;
        self
    }

    fn font(&self) -> Font {
        Font {
            family: self.family.clone(),
            features: FontFeatures::default(),
            fallbacks: None,
            weight: FontWeight(self.weight),
            style: FontStyle::Normal,
        }
    }

    fn line_height_px(&self) -> f32 {
        self.line_height.unwrap_or(self.size * 1.5)
    }
}

fn wrap_text(
    text: &SharedString,
    font: &Font,
    size: f32,
    color: Hsla,
    width: Option<Pixels>,
    window: &Window,
) -> Option<gpui_kit::WrappedLine> {
    let shape = |text: &SharedString, width: Option<Pixels>| {
        let run = TextRun {
            len: text.len(),
            font: font.clone(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        window
            .text_system()
            .shape_text(text.clone(), px(size), &[run], width, None)
            .ok()
            .and_then(|mut lines| (!lines.is_empty()).then(|| lines.remove(0)))
    };
    let Some(room) = width else {
        return shape(text, None);
    };
    // CSS lets the space a line ends with hang over the edge. GPUI's wrapper counts it, and
    // sends a word that just fits to the next line with the space after it. With the room of
    // one more space it breaks where Chromium does, as long as nothing else reaches into
    // that room: a word broken in its middle would, and so could the text's last word.
    let space = shape(&SharedString::new_static(" "), None)
        .map_or(0., |line| f32::from(line.unwrapped_layout.width));
    if space > 0.
        && let Some(line) = shape(text, Some(room + layout_px(space)))
    {
        let layout = &line.unwrapped_layout;
        let starts: Option<Vec<(f32, usize)>> = line
            .wrap_boundaries
            .iter()
            .map(|boundary| {
                let glyph = layout
                    .runs
                    .get(boundary.run_ix)?
                    .glyphs
                    .get(boundary.glyph_ix)?;
                let before = &text.as_bytes()[..glyph.index.min(text.len())];
                let hanging = before.iter().rev().take_while(|b| **b == b' ').count();
                Some((f32::from(glyph.position.x), hanging))
            })
            .collect();
        if starts.is_some_and(|starts| {
            lines_fit(&starts, f32::from(layout.width), f32::from(room), space)
        }) {
            return Some(line);
        }
    }
    shape(text, Some(room))
}

/// Whether every line stays within `room`, the spaces it ends with aside. `starts`: where
/// each line after the first starts in the unwrapped text, and how many spaces stand before
/// it; `total`: where the text ends.
fn lines_fit(starts: &[(f32, usize)], total: f32, room: f32, space: f32) -> bool {
    let mut from = 0.;
    for &(start, hanging) in starts {
        if start - hanging as f32 * space - from > room + 0.01 {
            return false;
        }
        from = start;
    }
    total - from <= room + 0.01
}

impl Element for Paragraph {
    type RequestLayoutState = ();
    type PrepaintState = Option<gpui_kit::WrappedLine>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        _: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style {
            flex_shrink: 1.,
            ..Default::default()
        };
        style.min_size.width = px(0.).into();
        let (text, font, size, color, line_height) = (
            self.text.clone(),
            self.font(),
            self.size,
            self.color,
            css(self.line_height_px()),
        );
        let layout_id =
            window.request_measured_layout(style, move |known, available, window, _| {
                let width = known.width.or(match available.width {
                    gpui_kit::AvailableSpace::Definite(width) => Some(width),
                    _ => None,
                });
                let Some(wrapped) = wrap_text(&text, &font, size, color, width, window) else {
                    return Size {
                        width: px(0.),
                        height: line_box(line_height, window),
                    };
                };
                let lines = wrapped.wrap_boundaries.len() + 1;
                let natural = wrapped.unwrapped_layout.width;
                Size {
                    width: if lines > 1 {
                        width.unwrap_or(natural)
                    } else {
                        natural
                    },
                    height: line_box(line_height * lines as f32, window),
                }
            });
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        _: &mut App,
    ) -> Self::PrepaintState {
        // A hair of slack, so a width taffy rounded down does not re-wrap the
        // line it was measured from.
        wrap_text(
            &self.text,
            &self.font(),
            self.size,
            self.color,
            Some(bounds.size.width + layout_px(0.5)),
            window,
        )
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        _: &mut App,
    ) {
        let Some(wrapped) = prepaint.take() else {
            return;
        };
        let layout = &wrapped.unwrapped_layout;
        let line_height = css(self.line_height_px());
        let ascent = f32::from(layout.ascent).round();
        let descent = f32::from(layout.descent).round();
        let baseline_offset = (ascent + (line_height - ascent - descent) / 2.).floor();
        let font_size = px(self.size);
        // Where each line starts and ends, in the unwrapped layout's x.
        let glyphs: Vec<(usize, usize, f32)> = layout
            .runs
            .iter()
            .enumerate()
            .flat_map(|(run_ix, run)| {
                run.glyphs
                    .iter()
                    .enumerate()
                    .map(move |(glyph_ix, glyph)| (run_ix, glyph_ix, f32::from(glyph.position.x)))
            })
            .collect();
        let mut starts: Vec<f32> = vec![0.];
        for boundary in &wrapped.wrap_boundaries {
            if let Some(&(_, _, x)) = glyphs
                .iter()
                .find(|(r, g, _)| *r == boundary.run_ix && *g == boundary.glyph_ix)
            {
                starts.push(x);
            }
        }
        let total = f32::from(layout.width);
        let line_width = |line: usize| {
            let end = starts.get(line + 1).copied().unwrap_or(total);
            end - starts[line]
        };
        let mut line = 0;
        let mut boundaries = wrapped.wrap_boundaries.iter().peekable();
        for (run_ix, run) in layout.runs.iter().enumerate() {
            for (glyph_ix, glyph) in run.glyphs.iter().enumerate() {
                if boundaries
                    .peek()
                    .is_some_and(|b| b.run_ix == run_ix && b.glyph_ix == glyph_ix)
                {
                    boundaries.next();
                    line += 1;
                }
                let indent = if self.center {
                    ((f32::from(bounds.size.width) - line_width(line)) / 2.).max(0.)
                } else {
                    0.
                };
                let x = f32::from(bounds.origin.x) + indent + f32::from(glyph.position.x)
                    - starts[line.min(starts.len() - 1)];
                let y = f32::from(bounds.origin.y) + line as f32 * line_height + baseline_offset;
                let origin = point(layout_px(x), layout_px(y));
                let _ = if glyph.is_emoji {
                    window.paint_emoji(origin, run.font_id, glyph.id, font_size)
                } else {
                    window.paint_glyph(origin, run.font_id, glyph.id, font_size, self.color)
                };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A line of 394px ends with the word that ends at 393.3, though the space after it
    /// does not fit ("…when the tab closes" in the question for a new session's name); a
    /// word that reaches past the edge by itself does not stay.
    #[test]
    fn a_line_keeps_the_word_that_fits_without_the_space_after_it() {
        let space = 3.64;
        // "… closes " then "or the connection drops."
        assert!(lines_fit(&[(396.95, 1)], 547.6, 394., space));
        // The last word of the text has no space to hang.
        assert!(!lines_fit(&[(396.95, 1)], 396.95 + 395., 394., space));
        // A word broken in its middle has none either.
        assert!(!lines_fit(&[(396., 0)], 500., 394., space));
        assert!(lines_fit(&[], 394., 394., space));
        assert!(!lines_fit(&[], 395., 394., space));
    }

    /// In a window: "aaa bbb ccc ddd" in the room of "aaa bbb" is two lines of two words.
    /// GPUI's wrapper alone made it four lines of one, each for the space after its word.
    #[gpui::test]
    fn wrapped_text_breaks_where_the_words_stop_fitting(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| crate::init(crate::theme::Mode::Light, cx));
        let cx = cx.add_empty_window();
        cx.update(|window, _| {
            let font = paragraph("").font();
            let shaped = |text: &'static str, width: Option<Pixels>| {
                wrap_text(&text.into(), &font, 13., Hsla::black(), width, window)
                    .expect("shaped text")
            };
            let room = shaped("aaa bbb", None).unwrapped_layout.width + layout_px(0.5);
            let wrapped = shaped("aaa bbb ccc ddd", Some(room));
            let starts: Vec<usize> = wrapped
                .wrap_boundaries
                .iter()
                .map(|b| wrapped.unwrapped_layout.runs[b.run_ix].glyphs[b.glyph_ix].index)
                .collect();
            assert_eq!(starts, [8]);
            // Text of one line is left alone.
            assert!(shaped("aaa bbb", Some(room)).wrap_boundaries.is_empty());
        });
    }

    /// "customer-east-prod-web-01" in a font whose every character is 7px
    /// wide: 25 characters, the end "-web-01" from the 18th on.
    fn cut(available: f32, middle: Option<usize>) -> CutAt {
        cut_at(
            25,
            |chars| chars as f32 * 7.,
            7.,
            available,
            middle,
            110.,
            120.,
        )
    }

    #[test]
    fn a_line_that_fits_is_left_whole() {
        assert_eq!(cut(175., Some(18)), CutAt::None);
        assert_eq!(cut(300., None), CutAt::None);
    }

    #[test]
    fn a_line_is_cut_at_its_end_unless_it_names_the_end_to_keep() {
        // 19 characters and the dots are 140px.
        assert_eq!(cut(140., None), CutAt::End(19));
        assert_eq!(cut(139., None), CutAt::End(18));
    }

    #[test]
    fn a_name_is_cut_in_its_middle_and_its_letters_fill_the_line() {
        // 140px less the dots (7) and "-web-01" (49) leaves 84px: 12 letters.
        assert_eq!(
            cut(140., Some(18)),
            CutAt::Middle {
                keep: 12,
                spread: 0.,
                dots_x: 84.,
                end: 18
            }
        );
        // Three more pixels are shared out between the 12 letters.
        let CutAt::Middle {
            keep,
            spread,
            dots_x,
            ..
        } = cut(143., Some(18))
        else {
            panic!("cut in the middle");
        };
        assert_eq!((keep, dots_x), (12, 87.));
        assert!((spread - 3. / 11.).abs() < 1e-6);
    }

    #[test]
    fn under_120px_the_letters_are_not_torn_apart_and_at_110px_only_the_start_is_kept() {
        assert_eq!(
            cut(115., Some(18)),
            CutAt::Middle {
                keep: 8,
                spread: 0.,
                dots_x: 59.,
                end: 18
            }
        );
        assert_eq!(cut(110., Some(18)), CutAt::End(14));
        assert_eq!(cut(100., Some(18)), CutAt::End(13));
    }

    #[test]
    fn a_line_with_no_room_for_its_end_is_cut_at_its_end() {
        // The dots and an end of 20 characters are wider than the line.
        assert_eq!(cut(140., Some(5)), CutAt::End(19));
    }

    /// `text-overflow: ellipsis` in Chromium, measured on the heading of a pane that gets
    /// narrower: "Terminal web-01" ends as "w…", then as that cut at the end of its box, and
    /// never as the dots alone. Here the dots took the place of the first character.
    #[test]
    fn the_first_character_stays_in_front_of_the_dots_whatever_the_room() {
        // Two characters and the dots fit in 21px, one and the dots in 14px.
        assert_eq!(cut(21., None), CutAt::End(2));
        assert_eq!(cut(20., None), CutAt::End(1));
        assert_eq!(cut(14., None), CutAt::End(1));
        // Narrower than that the two are still there, and the box cuts them.
        assert_eq!(cut(13., None), CutAt::End(1));
        assert_eq!(cut(3., None), CutAt::End(1));
        assert_eq!(cut(0., None), CutAt::End(1));
        // An end to keep changes nothing of it.
        assert_eq!(cut(10., Some(18)), CutAt::End(1));
    }
}
