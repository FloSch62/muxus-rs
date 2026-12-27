//! Painting a terminal frame: cell backgrounds, text on the cell grid, decorations, the cursor,
//! images, the scrollbar and the overview ruler. A [`Frame`] is a snapshot the view builds on each
//! render; painting only reads it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use gpui_kit::{
    App, BorderStyle, Bounds, ContentMask, FillOptions, FillRule, Font, FontFallbacks, FontStyle,
    FontWeight, Hsla, PathBuilder, PathStyle, Pixels, RenderImage, SharedString,
    StrikethroughStyle, TextAlign, TextRenderingMode, TextRun, UnderlineStyle as GpuiUnderline,
    Window, fill, outline, point, size,
};
use muxus_term::color::Rgba;
use muxus_term::font_catalog::{BUNDLED_TERMINAL_FONT_FAMILIES, TERMINAL_SYMBOL_FONT};
use muxus_term::palette::{COMPOSITION_VIEW_BACKGROUND, COMPOSITION_VIEW_FOREGROUND};
use muxus_term::style::UnderlineStyle;
use muxus_term::terminal::CursorShape;
// Painting works in layout space (scaled with the interface): `px` here takes laid-out
// lengths as they are; the CSS constants below are scaled once.
use muxus_ui::zoom::{css, layout_px as px};

use crate::box_drawing::{Segment, Shape, box_glyph_char, cached_glyph_shapes};

pub(crate) fn hsla(color: Rgba) -> Hsla {
    gpui_kit::Rgba {
        r: f32::from(color.r) / 255.0,
        g: f32::from(color.g) / 255.0,
        b: f32::from(color.b) / 255.0,
        a: f32::from(color.a) / 255.0,
    }
    .into()
}

/// The fonts a terminal draws with.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FontSet {
    pub family: SharedString,
    pub fallbacks: Vec<String>,
    pub size: Pixels,
}

/// The bundled families in [`terminal_font_stack`](muxus_term::font_catalog::terminal_font_stack),
/// in its order.
const BUNDLED_FALLBACKS: [&str; 2] = [BUNDLED_TERMINAL_FONT_FAMILIES[0], TERMINAL_SYMBOL_FONT];

thread_local! {
    static BUNDLED_FALLBACK: RefCell<HashMap<(SharedString, char), Option<&'static str>>> =
        RefCell::new(HashMap::new());
}

impl FontSet {
    pub fn font(&self, bold: bool, italic: bool) -> Font {
        self.font_with(None, bold, italic)
    }

    /// The font with `fallback` (from [`FontSet::bundled_fallback`]) in place of the family.
    pub fn font_with(&self, fallback: Option<&'static str>, bold: bool, italic: bool) -> Font {
        Font {
            family: fallback.map_or_else(|| self.family.clone(), SharedString::new_static),
            features: Default::default(),
            fallbacks: (!self.fallbacks.is_empty())
                .then(|| FontFallbacks::from_fonts(self.fallbacks.clone())),
            weight: if bold {
                FontWeight::BOLD
            } else {
                FontWeight::NORMAL
            },
            style: if italic {
                FontStyle::Italic
            } else {
                FontStyle::Normal
            },
        }
    }

    /// The bundled family that draws `text` when the chosen family has no glyph for it.
    ///
    /// DirectWrite looks the fallback families up among the installed fonts only, so on Windows
    /// the bundled faces in `fallbacks` never stand in for a missing glyph: Nerd Font and
    /// Powerline symbols drew as the chosen family's missing-glyph box. The cell takes the first
    /// bundled family in the stack that has the glyph instead, remembered per family and char.
    pub fn bundled_fallback(&self, text: &str, window: &Window) -> Option<&'static str> {
        let c = text.chars().next().filter(|c| !c.is_ascii())?;
        let key = (self.family.clone(), c);
        BUNDLED_FALLBACK.with(|cache| {
            if let Some(found) = cache.borrow().get(&key) {
                return *found;
            }
            // Shaped rather than looked up: DirectWrite answers a missing char with glyph 0
            // (`.notdef`), not with none. A glyph from another face is a system fallback's.
            let text_system = window.text_system();
            let has_glyph = |font: Font| {
                let font_id = text_system.resolve_font(&font);
                let run = TextRun {
                    len: c.len_utf8(),
                    font,
                    color: Hsla::default(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let layout =
                    text_system.layout_line(c.encode_utf8(&mut [0; 4]), self.size, &[run], None);
                !layout.runs.is_empty()
                    && layout.runs.iter().all(|run| {
                        run.font_id == font_id && run.glyphs.iter().all(|glyph| glyph.id.0 != 0)
                    })
            };
            let found = if has_glyph(self.font(false, false)) {
                None
            } else {
                BUNDLED_FALLBACKS.into_iter().find(|family| {
                    *family != self.family.as_ref()
                        && has_glyph(self.font_with(Some(*family), false, false))
                })
            };
            let mut cache = cache.borrow_mut();
            if cache.len() > 4096 {
                cache.clear();
            }
            cache.insert(key, found);
            found
        })
    }
}

/// The rows of a frame, each shared with the frame before it when it did not change.
pub(crate) type FrameRows = std::rc::Rc<Vec<std::rc::Rc<Vec<PaintCell>>>>;

/// One cell ready to paint.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PaintCell {
    /// What to draw; a space for blank and hidden cells.
    pub text: String,
    pub width: u8,
    pub fg: Hsla,
    pub bg: Option<Hsla>,
    pub underline: UnderlineStyle,
    pub underline_color: Hsla,
    pub bold: bool,
    pub italic: bool,
    pub strikethrough: bool,
    pub overline: bool,
    /// Under the pointer as part of a link: underlined.
    pub link: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct FrameCursor {
    pub row: usize,
    pub col: usize,
    pub width: u8,
    pub shape: CursorShape,
    pub focused: bool,
    /// The blink phase hides it.
    pub hidden: bool,
    pub color: Hsla,
    pub accent: Hsla,
    /// The character under a block cursor, repainted in the accent color.
    pub text: String,
    pub bold: bool,
    pub italic: bool,
}

/// A run of cells in one row that show a picture (see `pictures`). All in logical pixels, from
/// the corner of the viewport's first cell.
#[derive(Clone)]
pub(crate) struct FrameImage {
    /// Where the top left corner of the whole picture lies.
    pub origin: (f32, f32),
    /// The part the run shows of it: its corner and its size.
    pub corner: (f32, f32),
    pub shown: (f32, f32),
    pub image: Arc<RenderImage>,
    /// The size of the whole picture.
    pub width: f32,
    pub height: f32,
    /// The sprite's border outside that size on each side (x, y).
    pub border: (f32, f32),
    pub layer: ImageLayer,
}

/// Where an image goes among the cells, by its kitty z-index, as kitty draws it: under the
/// cells' backgrounds below `i32::MIN / 2`, over the backgrounds but under the text for the other
/// negative values, over the text from 0. (The image addon puts every negative z under the
/// backgrounds, where a program's colored cells hide it.)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ImageLayer {
    UnderBackgrounds,
    UnderText,
    OverText,
}

impl ImageLayer {
    pub(crate) fn of(z_index: i32) -> Self {
        if z_index >= 0 {
            Self::OverText
        } else if z_index < i32::MIN / 2 {
            Self::UnderBackgrounds
        } else {
            Self::UnderText
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct RulerMark {
    /// Fraction of the buffer where the mark starts and ends.
    pub start: f32,
    pub end: f32,
    pub lane: RulerLane,
    pub color: Hsla,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RulerLane {
    Left,
    Center,
}

#[derive(Clone, Debug)]
pub(crate) struct Scrollbar {
    /// Slider top (from the track's top) and height, in px. The track is as tall as the rows.
    pub top: f32,
    pub height: f32,
    pub color: Hsla,
}

/// Cell geometry in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CellSize {
    pub width: f32,
    pub height: f32,
    /// Moves glyphs onto the baseline Chromium uses (it centres the rounded font height), which
    /// sits a fraction of a pixel above GPUI's.
    pub baseline_shift: f32,
}

/// The IME's composition, drawn over the cursor's cell as xterm's composition view.
#[derive(Clone, Debug)]
pub(crate) struct FramePreedit {
    pub text: String,
    pub row: usize,
    pub col: usize,
    /// Columns from the cursor to the right edge: longer text shows its end.
    pub cols_left: usize,
}

#[derive(Clone)]
pub(crate) struct Frame {
    /// Shared with the view's cache: unchanged rows are not rebuilt.
    pub rows: FrameRows,
    pub cell: CellSize,
    pub fonts: FontSet,
    pub cursor: Option<FrameCursor>,
    pub images: Vec<FrameImage>,
    pub scrollbar: Option<Scrollbar>,
    pub ruler: Vec<RulerMark>,
    pub buffer_lines: usize,
    /// IME composition shown at the cursor.
    pub preedit: Option<FramePreedit>,
}

/// Width reserved at the right for the scrollbar and the overview ruler (`scrollbar.width`).
pub(crate) const SCROLLBAR_WIDTH_CSS: f32 = 14.0;
/// Padding of the `.xterm` element (`p: '8px 6px 6px 10px'`): the pane's sheet is the terminal's
/// edge, so the text keeps its distance from it by itself.
pub(crate) const PADDING_CSS: Padding = Padding {
    top: 8.0,
    right: 6.0,
    bottom: 6.0,
    left: 10.0,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Padding {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

/// The transparent border around the slider, and the radius of its border box.
const SLIDER_INSET_CSS: f32 = 4.0;
const SLIDER_RADIUS_CSS: f32 = 7.0;

/// The scrollbar's width in layout space.
pub(crate) fn scrollbar_width() -> f32 {
    css(SCROLLBAR_WIDTH_CSS)
}

/// The padding inside the terminal's box, in layout space.
pub(crate) fn padding() -> Padding {
    Padding {
        top: css(PADDING_CSS.top),
        right: css(PADDING_CSS.right),
        bottom: css(PADDING_CSS.bottom),
        left: css(PADDING_CSS.left),
    }
}

fn cell_x(origin: f32, col: usize, cell: CellSize) -> f32 {
    origin + col as f32 * cell.width
}

/// Paint the frame into `bounds` (the `.xterm` padding box). `whole` is everything the grid
/// may cover: the same box, or more where the grid is larger than its pane and the pane
/// scrolls.
pub(crate) fn paint_frame(
    frame: &Frame,
    bounds: Bounds<Pixels>,
    whole: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let origin_x = f32::from(bounds.origin.x) + padding().left;
    let origin_y = f32::from(bounds.origin.y) + padding().top;
    let cell = frame.cell;
    let line_height = px(cell.height);
    // xterm's WebGL renderer rasterizes glyphs with grayscale antialiasing. ClearType's colored
    // fringes darkened and tinted text on colored backgrounds (a prompt's segments). Each glyph
    // reads the mode as it is painted, so the rest of the window keeps the platform's.
    let rendering_mode = cx.text_rendering_mode();
    cx.set_text_rendering_mode(TextRenderingMode::Grayscale);

    let paint_images = |layer: ImageLayer, window: &mut Window| {
        for image in frame.images.iter().filter(|image| image.layer == layer) {
            paint_image(image, origin_x, origin_y, whole, window);
        }
    };
    let row_y = |row_index: usize| origin_y + row_index as f32 * cell.height;

    // The grid is two layers, as xterm's WebGL renderer draws it: the backgrounds, then the
    // text and the drawn glyphs, with the images that go under the text between them. Each
    // primitive outside a layer finds its place among everything it overlaps; a screen of
    // colored cells has thousands.
    paint_images(ImageLayer::UnderBackgrounds, window);
    window.paint_layer(|window| {
        for (row_index, row) in frame.rows.iter().enumerate() {
            paint_backgrounds(row, origin_x, row_y(row_index), cell, window);
        }
    });
    paint_images(ImageLayer::UnderText, window);
    window.paint_layer(|window| {
        for (row_index, row) in frame.rows.iter().enumerate() {
            let y = row_y(row_index);
            paint_text(
                row,
                origin_x,
                y,
                cell,
                &frame.fonts,
                line_height,
                window,
                cx,
            );
            paint_box_glyphs(row, origin_x, y, cell, frame.fonts.size, window);
            paint_decorations(row, origin_x, y, cell, window);
        }
    });
    paint_images(ImageLayer::OverText, window);

    if let Some(cursor) = &frame.cursor {
        paint_cursor(
            cursor,
            origin_x,
            origin_y,
            cell,
            &frame.fonts,
            line_height,
            window,
            cx,
        );
    }
    if let Some(preedit) = &frame.preedit {
        paint_preedit(preedit, frame, origin_x, origin_y, window, cx);
    }
    cx.set_text_rendering_mode(rendering_mode);

    let grid_height = frame.rows.len() as f32 * cell.height;
    paint_ruler(frame, bounds, grid_height, window);
    if let Some(scrollbar) = &frame.scrollbar {
        let track_x =
            f32::from(bounds.origin.x + bounds.size.width) - padding().right - scrollbar_width();
        // The slider fills the 14px the marks beside it need; it is drawn as the slim rounded
        // thumb every other list of the app scrolls with (`border: 4px solid transparent`,
        // `border-radius: 7px`, `background-clip: padding-box`).
        let inset = css(SLIDER_INSET_CSS);
        let thumb = Bounds::new(
            point(px(track_x + inset), px(origin_y + scrollbar.top + inset)),
            size(
                px(scrollbar_width() - 2.0 * inset),
                px((scrollbar.height - 2.0 * inset).max(0.0)),
            ),
        );
        window.paint_quad(
            fill(thumb, scrollbar.color).corner_radii(px(css(SLIDER_RADIUS_CSS) - inset)),
        );
    }
}

fn paint_backgrounds(
    row: &[PaintCell],
    origin_x: f32,
    y: f32,
    cell: CellSize,
    window: &mut Window,
) {
    let mut col = 0;
    while col < row.len() {
        let Some(bg) = row[col].bg else {
            col += 1;
            continue;
        };
        let start = col;
        while col < row.len() && row[col].bg == Some(bg) {
            col += 1;
        }
        // Snap the edges to whole pixels so neighbouring runs leave no seam.
        let x0 = cell_x(origin_x, start, cell).round();
        let x1 = cell_x(origin_x, col, cell).round();
        let y0 = y.round();
        let y1 = (y + cell.height).round();
        window.paint_quad(fill(
            Bounds::new(point(px(x0), px(y0)), size(px(x1 - x0), px(y1 - y0))),
            bg,
        ));
    }
}

fn text_run(
    cell: &PaintCell,
    fonts: &FontSet,
    fallback: Option<&'static str>,
    len: usize,
) -> TextRun {
    let underline = match cell.underline {
        _ if cell.link => Some(GpuiUnderline {
            thickness: px(1.0),
            color: Some(cell.fg),
            wavy: false,
        }),
        UnderlineStyle::Single => Some(GpuiUnderline {
            thickness: px(1.0),
            color: Some(cell.underline_color),
            wavy: false,
        }),
        UnderlineStyle::Curly => Some(GpuiUnderline {
            thickness: px(1.0),
            color: Some(cell.underline_color),
            wavy: true,
        }),
        _ => None,
    };
    TextRun {
        len,
        font: fonts.font_with(fallback, cell.bold, cell.italic),
        color: cell.fg,
        background_color: None,
        underline,
        strikethrough: cell.strikethrough.then(|| StrikethroughStyle {
            thickness: px(1.0),
            color: Some(cell.fg),
        }),
    }
}

/// Everything [`text_run`] reads from a cell: two cells with equal keys make equal runs.
#[derive(Clone, Copy, PartialEq)]
struct RunKey {
    fallback: Option<&'static str>,
    bold: bool,
    italic: bool,
    color: Hsla,
    /// The underline's color and whether it is wavy.
    underline: Option<(Hsla, bool)>,
    strikethrough: bool,
}

impl RunKey {
    fn of(cell: &PaintCell, fallback: Option<&'static str>) -> Self {
        let underline = match cell.underline {
            _ if cell.link => Some((cell.fg, false)),
            UnderlineStyle::Single => Some((cell.underline_color, false)),
            UnderlineStyle::Curly => Some((cell.underline_color, true)),
            _ => None,
        };
        Self {
            fallback,
            bold: cell.bold,
            italic: cell.italic,
            color: cell.fg,
            underline,
            strikethrough: cell.strikethrough,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_text(
    row: &[PaintCell],
    origin_x: f32,
    y: f32,
    cell: CellSize,
    fonts: &FontSet,
    line_height: Pixels,
    window: &mut Window,
    cx: &mut App,
) {
    let trimmed = row
        .iter()
        .rposition(|c| {
            c.text != " " || c.underline != UnderlineStyle::None || c.link || c.strikethrough
        })
        .map_or(0, |i| i + 1);
    let mut col = 0;
    while col < trimmed {
        let current = &row[col];
        if current.width == 0 {
            col += 1;
            continue;
        }
        if current.width == 2 {
            // Wide characters are shaped on their own and centred on their two cells.
            let text: SharedString = current.text.clone().into();
            let fallback = fonts.bundled_fallback(&text, window);
            let run = text_run(current, fonts, fallback, text.len());
            let shaped = window
                .text_system()
                .shape_line(text, fonts.size, &[run], None);
            let x = cell_x(origin_x, col, cell);
            let offset = ((2.0 * cell.width) - f32::from(shaped.width)).max(0.0) / 2.0;
            let _ = shaped.paint(
                point(px(x + offset), px(y + cell.baseline_shift)),
                line_height,
                TextAlign::Left,
                None,
                window,
                cx,
            );
            col += 1;
            continue;
        }
        // A run of single-width cells, glyphs snapped to the cell grid.
        let start = col;
        let mut text = String::new();
        let mut runs: Vec<TextRun> = Vec::new();
        let mut last_key = None;
        while col < trimmed && row[col].width == 1 {
            let piece = &row[col];
            let before = text.len();
            // Box drawing and blocks are drawn on the grid (`paint_box_glyphs`); the run keeps
            // a space in their place, with its underline or strikethrough.
            let drawn = box_glyph_char(&piece.text).is_some();
            let fallback = if drawn {
                text.push(' ');
                None
            } else {
                text.push_str(&piece.text);
                fonts.bundled_fallback(&piece.text, window)
            };
            let len = text.len() - before;
            // Cells that would make equal runs extend the last one; the run (and its font) is
            // only built when the style changes. A drawn glyph's space shows none of its style
            // unless it is underlined or struck through, so it extends any run.
            let key = RunKey::of(piece, fallback);
            let plain_space = drawn && key.underline.is_none() && !key.strikethrough;
            match runs.last_mut() {
                Some(last) if last_key == Some(key) || plain_space => last.len += len,
                _ => {
                    runs.push(text_run(piece, fonts, fallback, len));
                    last_key = Some(key);
                }
            }
            col += 1;
        }
        if text.trim().is_empty()
            && runs
                .iter()
                .all(|r| r.underline.is_none() && r.strikethrough.is_none())
        {
            continue;
        }
        let shaped =
            window
                .text_system()
                .shape_line(text.into(), fonts.size, &runs, Some(px(cell.width)));
        let _ = shaped.paint(
            point(
                px(cell_x(origin_x, start, cell)),
                px(y + cell.baseline_shift),
            ),
            line_height,
            TextAlign::Left,
            None,
            window,
            cx,
        );
    }
}

/// Box Drawing, Block Elements and Powerline symbols, drawn on the cell grid in the cell's color.
fn paint_box_glyphs(
    row: &[PaintCell],
    origin_x: f32,
    y: f32,
    cell: CellSize,
    font_size: Pixels,
    window: &mut Window,
) {
    for (col, current) in row.iter().enumerate() {
        if current.width != 1 {
            continue;
        }
        let Some(c) = box_glyph_char(&current.text) else {
            continue;
        };
        let x = cell_x(origin_x, col, cell);
        paint_box_glyph(
            c,
            Bounds::new(point(px(x), px(y)), size(px(cell.width), px(cell.height))),
            current.fg,
            font_size,
            window,
        );
    }
}

/// One box-drawing, block or Powerline glyph in `cell`. The cell is taken to whole device pixels,
/// edges rounded the same way for every cell, so neighbours tile without gaps or overlap.
fn paint_box_glyph(
    c: char,
    cell: Bounds<Pixels>,
    color: Hsla,
    font_size: Pixels,
    window: &mut Window,
) {
    let scale = window.scale_factor();
    let device = |value: Pixels| (f32::from(value) * scale).round();
    let (left, top) = (device(cell.left()), device(cell.top()));
    let (width, height) = (device(cell.right()) - left, device(cell.bottom()) - top);
    let css_pixel = scale * muxus_ui::zoom::zoom();
    let font_size = f32::from(font_size) * scale;
    let Some(shapes) = cached_glyph_shapes(c, width, height, css_pixel, font_size) else {
        return;
    };
    let at = |x: f32, y: f32| point(px((left + x) / scale), px((top + y) / scale));
    let whole = Bounds::from_corners(at(0., 0.), at(width, height));
    let trace = |builder: &mut PathBuilder, segments: &[Segment]| {
        for segment in segments {
            match *segment {
                Segment::Move(x, y) => builder.move_to(at(x, y)),
                Segment::Line(x, y) => builder.line_to(at(x, y)),
                Segment::Cubic { c1, c2, to } => {
                    builder.cubic_bezier_to(at(to.0, to.1), at(c1.0, c1.1), at(c2.0, c2.1))
                }
                Segment::Quad { c, to } => builder.curve_to(at(to.0, to.1), at(c.0, c.1)),
                Segment::Close => builder.close(),
            }
        }
    };
    for shape in shapes.iter() {
        let builder = match shape {
            Shape::Rect { x0, y0, x1, y1 } => {
                window.paint_quad(fill(
                    Bounds::from_corners(at(*x0, *y0), at(*x1, *y1)),
                    color,
                ));
                continue;
            }
            Shape::Shade(share) => {
                window.paint_quad(fill(whole, color.opacity(*share)));
                continue;
            }
            Shape::Stroke { segments, width } => {
                let mut builder = PathBuilder::stroke(px(width / scale));
                trace(&mut builder, segments);
                builder
            }
            Shape::Fill { subpaths } => {
                let mut builder = PathBuilder::fill().with_style(PathStyle::Fill(FillOptions {
                    fill_rule: FillRule::NonZero,
                }));
                for segments in subpaths {
                    trace(&mut builder, segments);
                }
                builder
            }
        };
        if let Ok(path) = builder.build() {
            window.with_content_mask(Some(ContentMask { bounds: whole }), |window| {
                window.paint_path(path, color)
            });
        }
    }
}

fn paint_decorations(
    row: &[PaintCell],
    origin_x: f32,
    y: f32,
    cell: CellSize,
    window: &mut Window,
) {
    for (col, current) in row.iter().enumerate() {
        if current.width == 0 || current.link {
            continue;
        }
        let x = cell_x(origin_x, col, cell);
        let width = cell.width * f32::from(current.width.max(1));
        let baseline = (y + cell.height - 2.0).round();
        let line = |window: &mut Window, x: f32, y: f32, w: f32| {
            window.paint_quad(fill(
                Bounds::new(point(px(x), px(y)), size(px(w), px(1.0))),
                current.underline_color,
            ));
        };
        match current.underline {
            UnderlineStyle::Double => {
                line(window, x, baseline - 2.0, width);
                line(window, x, baseline, width);
            }
            UnderlineStyle::Dotted => {
                let mut dot = x;
                while dot < x + width {
                    line(window, dot, baseline, 1.0);
                    dot += 2.0;
                }
            }
            UnderlineStyle::Dashed => {
                let mut dash = x;
                while dash < x + width {
                    line(window, dash, baseline, 3.0f32.min(x + width - dash));
                    dash += 5.0;
                }
            }
            _ => {}
        }
        if current.overline {
            window.paint_quad(fill(
                Bounds::new(point(px(x), px(y)), size(px(width), px(1.0))),
                current.fg,
            ));
        }
    }
}

fn paint_image(
    image: &FrameImage,
    origin_x: f32,
    origin_y: f32,
    bounds: Bounds<Pixels>,
    window: &mut Window,
) {
    let (x, y) = (origin_x + image.origin.0, origin_y + image.origin.1);
    let image_bounds = Bounds::new(point(px(x), px(y)), size(px(image.width), px(image.height)));
    let shown = Bounds::new(
        point(px(origin_x + image.corner.0), px(origin_y + image.corner.1)),
        size(px(image.shown.0), px(image.shown.1)),
    );
    let (border_x, border_y) = image.border;
    let sprite_bounds = Bounds::new(
        point(px(x - border_x), px(y - border_y)),
        size(
            px(image.width + 2.0 * border_x),
            px(image.height + 2.0 * border_y),
        ),
    );
    let _ = window.paint_image(
        bounds.intersect(&image_bounds).intersect(&shown),
        sprite_bounds,
        Default::default(),
        image.image.clone(),
        0,
        false,
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_cursor(
    cursor: &FrameCursor,
    origin_x: f32,
    origin_y: f32,
    cell: CellSize,
    fonts: &FontSet,
    line_height: Pixels,
    window: &mut Window,
    cx: &mut App,
) {
    let x = cell_x(origin_x, cursor.col, cell);
    let y = origin_y + cursor.row as f32 * cell.height;
    let width = cell.width * f32::from(cursor.width.max(1));
    let cell_bounds = Bounds::new(point(px(x), px(y)), size(px(width), px(cell.height)));
    if !cursor.focused {
        // xterm's inactive cursor: a one-pixel outline.
        window.paint_quad(outline(cell_bounds, cursor.color, BorderStyle::Solid));
        return;
    }
    if cursor.hidden {
        return;
    }
    match cursor.shape {
        CursorShape::Block => {
            window.paint_quad(fill(cell_bounds, cursor.color));
            if let Some(c) = box_glyph_char(&cursor.text) {
                paint_box_glyph(
                    c,
                    Bounds::new(point(px(x), px(y)), size(px(cell.width), px(cell.height))),
                    cursor.accent,
                    fonts.size,
                    window,
                );
            } else if !cursor.text.trim().is_empty() {
                let text: SharedString = cursor.text.clone().into();
                let fallback = fonts.bundled_fallback(&text, window);
                let run = TextRun {
                    len: text.len(),
                    font: fonts.font_with(fallback, cursor.bold, cursor.italic),
                    color: cursor.accent,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let force = (cursor.width == 1).then(|| px(cell.width));
                let shaped = window
                    .text_system()
                    .shape_line(text, fonts.size, &[run], force);
                let _ = shaped.paint(
                    point(px(x), px(y + cell.baseline_shift)),
                    line_height,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            }
        }
        CursorShape::Bar => {
            window.paint_quad(fill(
                Bounds::new(point(px(x), px(y)), size(px(1.0), px(cell.height))),
                cursor.color,
            ));
        }
        CursorShape::Underline => {
            window.paint_quad(fill(
                Bounds::new(
                    point(px(x), px(y + cell.height - 1.0)),
                    size(px(width), px(1.0)),
                ),
                cursor.color,
            ));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_preedit(
    preedit: &FramePreedit,
    frame: &Frame,
    origin_x: f32,
    origin_y: f32,
    window: &mut Window,
    cx: &mut App,
) {
    if preedit.text.is_empty() {
        return;
    }
    let x = cell_x(origin_x, preedit.col, frame.cell);
    let y = origin_y + preedit.row as f32 * frame.cell.height;
    let text: SharedString = preedit.text.clone().into();
    let run = TextRun {
        len: text.len(),
        font: frame.fonts.font(false, false),
        color: hsla(COMPOSITION_VIEW_FOREGROUND),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let shaped = window
        .text_system()
        .shape_line(text, frame.fonts.size, &[run], None);
    // At most as wide as the room to the right edge; longer text shows its end
    // (`direction: rtl` with the overflow hidden).
    let max_width = preedit.cols_left as f32 * frame.cell.width;
    let width = f32::from(shaped.width).min(max_width);
    let shift = (f32::from(shaped.width) - width).max(0.0);
    let bounds = Bounds::new(point(px(x), px(y)), size(px(width), px(frame.cell.height)));
    window.paint_quad(fill(bounds, hsla(COMPOSITION_VIEW_BACKGROUND)));
    window.with_content_mask(Some(ContentMask { bounds }), |window| {
        let _ = shaped.paint(
            point(px(x - shift), px(y)),
            px(frame.cell.height),
            TextAlign::Left,
            None,
            window,
            cx,
        );
    });
}

/// xterm's overview ruler: three lanes in the scrollbar's width at the right edge of the padding
/// box, marks at least six pixels high.
fn paint_ruler(frame: &Frame, bounds: Bounds<Pixels>, grid_height: f32, window: &mut Window) {
    if frame.ruler.is_empty() || frame.buffer_lines == 0 {
        return;
    }
    let right = f32::from(bounds.origin.x + bounds.size.width);
    let left = right - scrollbar_width();
    let top = f32::from(bounds.origin.y);
    let border = 1.0;
    let outer = ((scrollbar_width() - border) / 3.0).floor();
    let inner = ((scrollbar_width() - border) / 3.0).ceil();
    let pixels_per_line = grid_height / frame.buffer_lines as f32;
    let mark_height = pixels_per_line.clamp(6.0, 12.0).round();
    for mark in &frame.ruler {
        let (x, width) = match mark.lane {
            RulerLane::Left => (left + border, outer),
            RulerLane::Center => (left + border + outer, inner),
        };
        let y = ((grid_height - 1.0) * mark.start - mark_height / 2.0).round();
        let height = ((grid_height - 1.0) * (mark.end - mark.start) + mark_height).round();
        window.paint_quad(fill(
            Bounds::new(point(px(x), px(top + y)), size(px(width), px(height))),
            mark.color,
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kitty_z_index_picks_the_layer_kitty_draws_the_image_in() {
        assert_eq!(ImageLayer::of(0), ImageLayer::OverText);
        assert_eq!(ImageLayer::of(5), ImageLayer::OverText);
        // presenterm places its images at z=-2: over the slide's colored cells.
        assert_eq!(ImageLayer::of(-2), ImageLayer::UnderText);
        assert_eq!(ImageLayer::of(i32::MIN / 2), ImageLayer::UnderText);
        assert_eq!(
            ImageLayer::of(i32::MIN / 2 - 1),
            ImageLayer::UnderBackgrounds
        );
    }

    fn cell(edit: impl FnOnce(&mut PaintCell)) -> PaintCell {
        let mut cell = PaintCell {
            text: "a".into(),
            width: 1,
            fg: hsla(Rgba {
                r: 200,
                g: 200,
                b: 200,
                a: 255,
            }),
            bg: None,
            underline: UnderlineStyle::None,
            underline_color: hsla(Rgba {
                r: 200,
                g: 200,
                b: 200,
                a: 255,
            }),
            bold: false,
            italic: false,
            strikethrough: false,
            overline: false,
            link: false,
        };
        edit(&mut cell);
        cell
    }

    #[test]
    fn equal_run_keys_mean_equal_text_runs() {
        let red = hsla(Rgba {
            r: 255,
            g: 0,
            b: 0,
            a: 255,
        });
        let fonts = FontSet {
            family: "JetBrains Mono".into(),
            fallbacks: vec!["Symbols Nerd Font Mono".into()],
            size: muxus_ui::zoom::px(13.0),
        };
        let cells = [
            cell(|_| {}),
            cell(|c| c.text = "b".into()),
            cell(|c| c.bg = Some(red)),
            cell(|c| c.overline = true),
            cell(|c| c.fg = red),
            cell(|c| c.bold = true),
            cell(|c| c.italic = true),
            cell(|c| c.strikethrough = true),
            cell(|c| c.link = true),
            cell(|c| c.underline = UnderlineStyle::Single),
            cell(|c| c.underline = UnderlineStyle::Curly),
            cell(|c| c.underline = UnderlineStyle::Double),
            cell(|c| c.underline = UnderlineStyle::Dotted),
            cell(|c| c.underline_color = red),
            cell(|c| {
                c.underline = UnderlineStyle::Single;
                c.underline_color = red;
            }),
            cell(|c| {
                c.link = true;
                c.underline = UnderlineStyle::Curly;
            }),
        ];
        let fallbacks = [None, Some(TERMINAL_SYMBOL_FONT)];
        for a in &cells {
            for b in &cells {
                for fa in fallbacks {
                    for fb in fallbacks {
                        assert_eq!(
                            RunKey::of(a, fa) == RunKey::of(b, fb),
                            text_run(a, &fonts, fa, 1) == text_run(b, &fonts, fb, 1),
                            "{a:?} {fa:?} / {b:?} {fb:?}"
                        );
                    }
                }
            }
        }
    }
}
