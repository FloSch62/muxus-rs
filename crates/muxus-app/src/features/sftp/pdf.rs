//! A PDF read and drawn here, where the client hands the file to Chromium's reader
//! (`PdfViewer` of `FilePreview.tsx`): the document is opened on a thread of its own, which
//! draws its pages as they are asked for, and the reader's arithmetic (how pages are laid
//! out, what "fit" means, the steps of the zoom) is Chromium's (`viewport.ts`,
//! `draw_utils`).

use std::sync::Arc;
use std::sync::mpsc;

use hayro::hayro_interpret::{InterpreterSettings, RenderContent, TransformExt};
use hayro::hayro_syntax::object::DateTime;
use hayro::hayro_syntax::page::Page;
use hayro::hayro_syntax::{LoadPdfError, Pdf, PdfVersion};
use hayro::kurbo::Affine;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::vello_cpu::{Pixmap, RasterizerSettings, RenderContext, Resources, TargetInit};
use hayro::{RenderCache, RenderSettings, render_into};
use muxus_ui::gpui_kit::RenderImage;

/// CSS pixels to a point at 100%.
pub const PX_PER_POINT: f32 = 96. / 72.;
/// The room kept around a page, where its shadow falls: left, top, right, bottom.
pub const PAGE_INSETS: [f32; 4] = [5., 3., 5., 7.];
/// Between the two pages of a row, on each side of the middle.
const TWO_UP_SEPARATOR: f32 = 1.;
/// Between a page and the one below it, where they are one below the other
/// (`kBottomSeparator`).
const BOTTOM_SEPARATOR: f32 = 4.;
/// The steps of zooming in and out (`ZOOM_FACTORS`).
pub const ZOOM_FACTORS: [f32; 17] = [
    0.25,
    1. / 3.,
    0.5,
    2. / 3.,
    0.75,
    0.8,
    0.9,
    1.,
    1.1,
    1.25,
    1.5,
    1.75,
    2.,
    2.5,
    3.,
    4.,
    5.,
];
/// How wide the reader's scrollbars are.
pub const SCROLLBAR: f32 = 15.;
/// A page's thumbnail: as wide as this, standing or lying (`PORTRAIT_WIDTH`,
/// `LANDSCAPE_WIDTH`), and never drawn with more pixels than these
/// (`kMaxThumbnailPixels`: what fits a message of 255 KiB).
const THUMBNAIL_PORTRAIT: f32 = 108.;
const THUMBNAIL_LANDSCAPE: f32 = 140.;
const THUMBNAIL_PIXELS: f32 = 255. * 1024. / 4.;
/// No more of a page is drawn at once than this many pixels: past it only the part in
/// view is.
pub const WHOLE_PAGE_PIXELS: f32 = 12_000_000.;

/// A rectangle of the laid-out document, in CSS pixels at 100%.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl PageRect {
    fn bottom(&self) -> f32 {
        self.y + self.height
    }

    /// The area this and `other` share (`getIntersectionArea`).
    fn shared(&self, other: &PageRect) -> f32 {
        let width = (self.x + self.width).min(other.x + other.width) - self.x.max(other.x);
        let height = self.bottom().min(other.bottom()) - self.y.max(other.y);
        if width <= 0. || height <= 0. {
            0.
        } else {
            width * height
        }
    }
}

/// The pages of a document at 100%, one below the other or two to a row, as Chromium
/// lays them out (`DocumentLayout`). `outer` is each page with the room kept around it,
/// which is what the reader counts with (`pageDimensions`); `pages` is the paper.
#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    pub width: f32,
    pub height: f32,
    pub outer: Vec<PageRect>,
    pub pages: Vec<PageRect>,
    two_up: bool,
}

/// A page's size in CSS pixels at 100%, turned by quarter turns.
fn page_px(size: (f32, f32), turns: u8) -> (f32, f32) {
    // Chromium counts a page in whole pixels and drops the rest (`GetPageSize`).
    let (width, height) = (
        (size.0 * PX_PER_POINT).trunc(),
        (size.1 * PX_PER_POINT).trunc(),
    );
    if turns % 2 == 1 {
        (height, width)
    } else {
        (width, height)
    }
}

impl Layout {
    /// `sizes` are the pages in points.
    pub fn new(sizes: &[(f32, f32)], turns: u8, two_up: bool) -> Self {
        let count = sizes.len();
        // Each page with the room around it (`EnlargePage`).
        let grown: Vec<_> = sizes
            .iter()
            .enumerate()
            .map(|(page, size)| {
                let (width, height) = page_px(*size, turns);
                let insets = page_insets(page, count, two_up);
                (
                    width + insets[0] + insets[2],
                    height + insets[1] + insets[3],
                    insets,
                )
            })
            .collect();
        let widest = grown.iter().map(|page| page.0).fold(0., f32::max);
        let mut outer = Vec::with_capacity(count);
        let mut below = 0.;
        for (page, (width, height, _)) in grown.iter().copied().enumerate() {
            if !two_up {
                // One below the other, a little apart, each in the middle on a whole
                // pixel (`CenterRectHorizontally`).
                if page != 0 {
                    below += BOTTOM_SEPARATOR;
                }
                outer.push(PageRect {
                    x: ((widest - width) / 2.).floor(),
                    y: below,
                    width,
                    height,
                });
                below += height;
            } else if page.is_multiple_of(2) {
                // Two to a row, on both sides of the middle; the row is as high as the
                // higher of the two.
                outer.push(PageRect {
                    x: widest - width,
                    y: below,
                    width,
                    height,
                });
                if page + 1 == count {
                    below += height;
                }
            } else {
                outer.push(PageRect {
                    x: widest,
                    y: below,
                    width,
                    height,
                });
                below += height.max(grown[page - 1].1);
            }
        }
        let pages = outer
            .iter()
            .zip(&grown)
            .map(|(rect, (_, _, [left, top, right, bottom]))| PageRect {
                x: rect.x + left,
                y: rect.y + top,
                width: rect.width - left - right,
                height: rect.height - top - bottom,
            })
            .collect();
        Self {
            width: if two_up { 2. * widest } else { widest },
            height: below,
            outer,
            pages,
            two_up,
        }
    }

    /// What the document takes at `zoom`, in whole pixels
    /// (`getZoomedDocumentDimensions_`).
    pub fn content(&self, zoom: f32) -> (f32, f32) {
        ((self.width * zoom).round(), (self.height * zoom).round())
    }

    /// The page at the height `y` (`getPageAtY_`, with its way of searching: in a row
    /// of two it finds the left page).
    fn page_at(&self, y: f32) -> usize {
        let y = y.max(0.).floor();
        let last = self.outer.len().saturating_sub(1);
        if last == 0 {
            return 0;
        }
        let (mut min, mut max) = (0, last as isize);
        while max >= min {
            let page = (min + (max - min) / 2) as usize;
            let top = if page > 0 {
                self.outer[page - 1].bottom()
            } else {
                0.
            };
            if (top <= y && y <= self.outer[page].bottom()) || page == last {
                return page;
            }
            if top > y {
                max = page as isize - 1;
            } else {
                min = page as isize + 1;
            }
        }
        last
    }

    /// The last page any of which is within `view` (`getLastPageInViewport_`).
    fn last_in(&self, view: &PageRect) -> usize {
        let page = self.page_at(view.bottom());
        if !self.two_up || page % 2 == 1 || page + 1 >= self.outer.len() {
            return page;
        }
        if view.shared(&self.outer[page + 1]) > 0. {
            page + 1
        } else {
            page
        }
    }

    /// The page the largest share of which is within `view`, the first of them where
    /// several have as much (`getMostVisiblePage`).
    pub fn most_visible(&self, view: PageRect) -> usize {
        if self.outer.is_empty() {
            return 0;
        }
        let first = self.page_at(view.y);
        let last = self.last_in(&view);
        let (mut most, mut largest) = (first, 0.);
        let within = self.outer.iter().enumerate().take(last + 1).skip(first);
        for (page, rect) in within {
            let area = rect.width * rect.height;
            if area <= 0. {
                continue;
            }
            let share = rect.shared(&view) / area;
            if share > largest {
                most = page;
                largest = share;
            }
        }
        most
    }

    /// The pages any of which, with the room around it, is within `top..bottom`.
    pub fn in_view(&self, top: f32, bottom: f32) -> std::ops::Range<usize> {
        let first = self
            .outer
            .iter()
            .position(|page| page.bottom() > top)
            .unwrap_or(self.outer.len());
        let after = self.outer[first..]
            .iter()
            .position(|page| page.y >= bottom)
            .map_or(self.outer.len(), |past| first + past);
        first..after
    }

    /// Where the view scrolls to for a page at `zoom`: the corner of the room kept
    /// around it (`goToPage`).
    pub fn position_of(&self, page: usize, zoom: f32) -> (f32, f32) {
        self.outer
            .get(page)
            .map_or((0., 0.), |rect| (rect.x * zoom, rect.y * zoom))
    }

    /// The page after `page`, which in a row of two is the next row's first
    /// (`goToNextPage`).
    pub fn next_page(&self, page: usize) -> usize {
        let step = if self.two_up && page.is_multiple_of(2) {
            2
        } else {
            1
        };
        (page + step).min(self.outer.len().saturating_sub(1))
    }

    /// The page before `page`: in a row of two, the first of the row before
    /// (`goToPreviousPage`).
    pub fn previous_page(&self, page: usize) -> usize {
        let step = match (self.two_up, page % 2) {
            (false, _) => 1,
            (true, 0) => 2,
            (true, _) => 3,
        };
        page.saturating_sub(step)
    }
}

/// How the reader fits the document into its room.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fit {
    Width,
    Page,
}

/// The zoom at which the document fits a room of `room` CSS pixels: its width for
/// [`Fit::Width`], and for [`Fit::Page`] also the height of `page` with the room around it
/// (`computeFittingZoom_`). Scrollbars the fitted document needs take their width off the
/// room first.
pub fn fitting_zoom(layout: &Layout, fit: Fit, page: usize, room: (f32, f32)) -> f32 {
    if layout.width <= 0. || layout.height <= 0. || room.0 <= 0. || room.1 <= 0. {
        return 1.;
    }
    let high = layout
        .outer
        .get(page)
        .map_or(layout.height, |rect| rect.height);
    let fitted = |room: (f32, f32)| match fit {
        Fit::Width => room.0 / layout.width,
        Fit::Page => (room.0 / layout.width).min(room.1 / high),
    };
    let zoom = fitted(room).max(0.);
    let content = layout.content(zoom);
    let mut across = content.0 > room.0;
    let mut down = content.1 > room.1;
    if !across && !down {
        return zoom;
    }
    // One scrollbar may ask for the other.
    if across && content.1 > room.1 - SCROLLBAR {
        down = true;
    }
    if down && content.0 > room.0 - SCROLLBAR {
        across = true;
    }
    fitted((
        room.0 - if down { SCROLLBAR } else { 0. },
        room.1 - if across { SCROLLBAR } else { 0. },
    ))
    .max(0.)
}

/// The next step up from `zoom` (`zoomIn`).
pub fn zoom_in(zoom: f32) -> f32 {
    ZOOM_FACTORS
        .iter()
        .copied()
        .find(|factor| *factor > zoom + 1e-4)
        .unwrap_or(ZOOM_FACTORS[ZOOM_FACTORS.len() - 1])
}

/// The next step down from `zoom` (`zoomOut`).
pub fn zoom_out(zoom: f32) -> f32 {
    ZOOM_FACTORS
        .iter()
        .rev()
        .copied()
        .find(|factor| *factor < zoom - 1e-4)
        .unwrap_or(ZOOM_FACTORS[0])
}

/// A zoom as the toolbar writes it.
pub fn zoom_label(zoom: f32) -> String {
    format!("{}%", (zoom * 100.).round() as u32)
}

/// What was typed into the zoom field, as a zoom within the reader's steps: a number,
/// with or without its percent sign.
pub fn typed_zoom(text: &str) -> Option<f32> {
    let percent: f32 = text.trim().trim_end_matches('%').trim().parse().ok()?;
    if !percent.is_finite() || percent <= 0. {
        return None;
    }
    let lowest = ZOOM_FACTORS[0];
    let highest = ZOOM_FACTORS[ZOOM_FACTORS.len() - 1];
    Some((percent / 100.).clamp(lowest, highest))
}

/// A page's thumbnail as Chromium sizes it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Thumbnail {
    /// The picture its reader draws of the page as it lies in the file, in device pixels
    /// (`CalculateBestFitSize`).
    pub drawn: (u32, u32),
    /// The room the picture is shown in, in CSS pixels, turned with the pages
    /// (`getThumbnailCssSize_`).
    pub shown: (f32, f32),
}

/// The thumbnail of a page of `size` points where a CSS pixel is `density` device pixels.
pub fn thumbnail(size: (f32, f32), turns: u8, density: f32) -> Thumbnail {
    // Chromium counts the page in whole points here, and knows densities from a quarter
    // to two.
    let (width, height) = (size.0.trunc().max(1.), size.1.trunc().max(1.));
    let scale = (THUMBNAIL_PORTRAIT / width.min(height))
        .max(THUMBNAIL_LANDSCAPE / width.max(height))
        * density.clamp(0.25, 2.);
    let mut drawn = ((width * scale).floor(), (height * scale).floor());
    if drawn.0 * drawn.1 > THUMBNAIL_PIXELS {
        let scale = (THUMBNAIL_PIXELS / (width * height)).sqrt();
        drawn = ((width * scale).floor(), (height * scale).floor());
    }
    let drawn = (drawn.0.max(1.), drawn.1.max(1.));
    let lying = turns % 2 == 1;
    let (wide, high) = if lying { (drawn.1, drawn.0) } else { drawn };
    let standing = drawn.0 != drawn.1 && (drawn.0 < drawn.1) != lying;
    let most = if standing {
        THUMBNAIL_PORTRAIT
    } else {
        THUMBNAIL_LANDSCAPE
    };
    let shown = most.min((wide / density.max(0.01)).trunc()).max(1.);
    Thumbnail {
        drawn: (drawn.0 as u32, drawn.1 as u32),
        shown: (shown, (high * (shown / wide)).trunc().max(1.)),
    }
}

/// The room kept around a page: in a row of two, a page keeps only the separator toward
/// its neighbor (`GetPageInsetsForTwoUpView`).
pub fn page_insets(page: usize, count: usize, two_up: bool) -> [f32; 4] {
    let [mut left, top, mut right, bottom] = PAGE_INSETS;
    if two_up {
        if page % 2 == 1 {
            left = TWO_UP_SEPARATOR;
        } else if page + 1 != count {
            right = TWO_UP_SEPARATOR;
        }
    }
    [left, top, right, bottom]
}

/// How many steps the shadow of a page falls over, where the room around the page is
/// `insets` device pixels (`DrawPageShadow`).
pub fn shadow_depth(insets: [u32; 4]) -> u32 {
    let most = insets.into_iter().max().unwrap_or(0);
    (f64::from(most) * 1.5) as u32 + 1
}

/// Where a page is on the screen, in whole device pixels from the document's corner, each
/// as left, top, right and bottom: the shadow around it, the paper that shows, and the
/// drawing of the page, of which the paper may cut a pixel off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OnScreen {
    pub shadow: [i32; 4],
    pub paper: [i32; 4],
    pub drawing: [i32; 4],
}

/// Puts a page of the layout at 100% on the screen at `scale` device pixels to one of
/// its own, as Chromium does: a rectangle starts on the pixel its near edges fall into and
/// ends past the one its far edges reach (`GetScreenRect`), and the paper is what the
/// shadow, which takes whole pixels on every side, leaves of its rectangle
/// (`DrawPageShadow`).
pub fn on_screen(page: PageRect, insets: [f32; 4], scale: f32) -> OnScreen {
    let scale = f64::from(scale);
    // A product that should be whole is, whatever the last bit of the zoom says.
    const SLACK: f64 = 1e-3;
    let near = |at: f32| (f64::from(at) * scale + SLACK).floor() as i32;
    let far = |at: f32| (f64::from(at) * scale - SLACK).ceil() as i32;
    let [left, top, right, bottom] = insets;
    let shadow = [
        near(page.x - left),
        near(page.y - top),
        far(page.x + page.width + right),
        far(page.y + page.height + bottom),
    ];
    OnScreen {
        shadow,
        paper: [
            shadow[0] + far(left),
            shadow[1] + far(top),
            shadow[2] - far(right),
            shadow[3] - far(bottom),
        ],
        drawing: [
            near(page.x),
            near(page.y),
            far(page.x + page.width),
            far(page.y + page.height),
        ],
    }
}

/// How dark the shadow is `x` and `y` steps in from where it ends, of 255
/// (`ShadowMatrix`: it falls off by the square root, and its corners are rounded by the
/// fourth power).
pub fn shadow_alpha(depth: u32, x: u32, y: u32) -> u8 {
    let (near, far) = (f64::from(x.min(y)), f64::from(x.max(y)));
    let step = if near == 0. {
        far
    } else {
        (near.powi(4) + far.powi(4)).powf(0.25)
    };
    let dark = 256. - 256. / f64::from(depth.max(1)).sqrt() * step.sqrt();
    dark.clamp(0., 255.) as u8
}

/// The pieces of a page's shadow, each black and as see-through as the shadow is light:
/// the four corners (`depth` pixels each way: top left, top right, bottom left, bottom
/// right) and a strip of each side one pixel long (left, top, right, bottom), which is
/// stretched between the corners. All of them reach under the page.
pub fn shadow_pieces(depth: u32) -> [Arc<RenderImage>; 8] {
    let depth = depth.clamp(1, 512);
    let piece = |width: u32, height: u32, dark: &dyn Fn(u32, u32) -> u8| {
        let pixels =
            image::RgbaImage::from_fn(width, height, |x, y| image::Rgba([0, 0, 0, dark(x, y)]));
        Arc::new(RenderImage::new(vec![image::Frame::new(pixels)]))
    };
    // A step counts from the shadow's outer edge inward.
    let near = |at: u32| depth - 1 - at;
    [
        piece(depth, depth, &|x, y| shadow_alpha(depth, near(x), near(y))),
        piece(depth, depth, &|x, y| shadow_alpha(depth, x, near(y))),
        piece(depth, depth, &|x, y| shadow_alpha(depth, near(x), y)),
        piece(depth, depth, &|x, y| shadow_alpha(depth, x, y)),
        piece(depth, 1, &|x, _| shadow_alpha(depth, near(x), 0)),
        piece(1, depth, &|_, y| shadow_alpha(depth, 0, near(y))),
        piece(depth, 1, &|x, _| shadow_alpha(depth, x, 0)),
        piece(1, depth, &|_, y| shadow_alpha(depth, 0, y)),
    ]
}

/// A file's size as Chromium says it (`FormatBytes`): bytes up to three kibibytes, then
/// the unit it fills, with a decimal below a hundred.
pub fn file_size_label(bytes: u64) -> String {
    const UNITS: [(u64, &str); 6] = [
        (0, "B"),
        (3 << 10, "KB"),
        (2 << 20, "MB"),
        (1 << 30, "GB"),
        (1 << 40, "TB"),
        (1 << 50, "PB"),
    ];
    let unit = UNITS
        .iter()
        .rposition(|(least, _)| bytes >= *least)
        .unwrap_or(0);
    let amount = bytes as f64 / 1024f64.powi(unit as i32);
    let digits = usize::from(bytes != 0 && unit != 0 && amount < 100.);
    let written = format!("{amount:.digits$}");
    let (whole, rest) = written
        .split_once('.')
        .map_or((written.as_str(), ""), |(whole, rest)| (whole, rest));
    // Thousands are set apart, as the reader's language does.
    let mut grouped = String::new();
    for (index, digit) in whole.chars().enumerate() {
        if index > 0 && (whole.len() - index) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    if !rest.is_empty() {
        grouped.push('.');
        grouped.push_str(rest);
    }
    format!("{grouped} {}", UNITS[unit].1)
}

/// What a document says of itself (the reader's "Document properties").
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Properties {
    pub title: String,
    pub author: String,
    pub subject: String,
    pub keywords: String,
    pub created: String,
    pub modified: String,
    pub application: String,
    pub producer: String,
    pub version: String,
    pub page_size: String,
    pub fast_web_view: bool,
}

/// A text string of a PDF: UTF-16 or UTF-8 behind its byte order mark, else PDFDocEncoding.
fn text_string(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xfe, 0xff]) {
        let units: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_be_bytes(*pair))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]) {
        return String::from_utf8_lossy(rest).into_owned();
    }
    // Latin-1 but for the row PDFDocEncoding fills with typographic signs.
    const HIGH: [char; 32] = [
        '•', '†', '‡', '…', '—', '–', 'ƒ', '⁄', '‹', '›', '−', '‰', '„', '“', '”', '‘', '’', '‚',
        '™', 'ﬁ', 'ﬂ', 'Ł', 'Œ', 'Š', 'Ÿ', 'Ž', 'ı', 'ł', 'œ', 'š', 'ž', '\u{fffd}',
    ];
    bytes
        .iter()
        .map(|byte| match byte {
            0x80..=0x9f => HIGH[usize::from(byte - 0x80)],
            0xa0 => '€',
            _ => char::from(*byte),
        })
        .collect()
}

/// A date as the reader's properties write it: `12/27/26, 11:02:13 AM`.
fn date_label(date: &DateTime) -> String {
    date_label_in(date, &chrono::Local)
}

/// A date of the document on the clock of `zone`, as the reader's language writes a
/// short date and a time with its seconds: `7/25/26, 8:17:00 PM`.
fn date_label_in<Zone: chrono::TimeZone>(date: &DateTime, zone: &Zone) -> String
where
    Zone::Offset: std::fmt::Display,
{
    let written = chrono::NaiveDate::from_ymd_opt(
        i32::from(date.year),
        u32::from(date.month),
        u32::from(date.day),
    )
    .and_then(|day| {
        day.and_hms_opt(
            u32::from(date.hour),
            u32::from(date.minute),
            u32::from(date.second),
        )
    });
    let Some(written) = written else {
        return String::new();
    };
    // The file says how far its clock is from the world's.
    let ahead = i64::from(date.utc_offset_hour) * 3600
        + i64::from(date.utc_offset_hour.signum()) * i64::from(date.utc_offset_minute) * 60;
    let world = written - chrono::Duration::seconds(ahead);
    zone.from_utc_datetime(&world)
        .format("%-m/%-d/%y, %-I:%M:%S\u{202f}%p")
        .to_string()
}

/// The size all pages share, in inches and with how it lies, or that they differ
/// (`$1 × $2 in ($3)`). Chromium compares the pages in whole pixels and counts the
/// points back from those.
fn page_size_label(sizes: &[(f32, f32)]) -> String {
    let Some(first) = sizes.first().map(|size| page_px(*size, 0)) else {
        return String::new();
    };
    if sizes.iter().any(|size| page_px(*size, 0) != first) {
        return "Varies".into();
    }
    let (width, height) = ((first.0 * 0.75).ceil(), (first.1 * 0.75).ceil());
    let lies = if width < height {
        "portrait"
    } else if width > height {
        "landscape"
    } else {
        "square"
    };
    format!("{:.2} × {:.2} in ({lies})", width / 72., height / 72.)
}

fn version_label(version: PdfVersion) -> &'static str {
    match version {
        PdfVersion::Pdf10 => "1.0",
        PdfVersion::Pdf11 => "1.1",
        PdfVersion::Pdf12 => "1.2",
        PdfVersion::Pdf13 => "1.3",
        PdfVersion::Pdf14 => "1.4",
        PdfVersion::Pdf15 => "1.5",
        PdfVersion::Pdf16 => "1.6",
        PdfVersion::Pdf17 => "1.7",
        PdfVersion::Pdf20 => "2.0",
    }
}

/// Why a document did not open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenError {
    /// It asks for a password, or for another one than it was given.
    Password,
    /// It is no PDF that can be read.
    Invalid,
}

/// One drawing of a page, or of a part of it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Draw {
    pub page: usize,
    /// The whole page in device pixels once it is turned: its drawing fills them.
    pub size: (u32, u32),
    /// Quarter turns against the clock.
    pub turns: u8,
    /// Whether what was added to the page (its annotations) is drawn too.
    pub annotations: bool,
    /// The part to draw, in device pixels of the turned page: left, top, width, height.
    /// All of it without.
    pub clip: Option<[u32; 4]>,
}

struct Request {
    draw: Draw,
    reply: async_channel::Sender<Option<Arc<RenderImage>>>,
}

/// An open document: its pages' sizes, what it says of itself, and the thread that draws.
pub struct Document {
    /// Each page in points, as it is shown (its own rotation applied).
    pub sizes: Arc<[(f32, f32)]>,
    pub properties: Properties,
    requests: mpsc::Sender<Request>,
}

type Opened = Result<(Arc<[(f32, f32)]>, Properties), OpenError>;

impl Document {
    /// Reads `bytes` on a thread that then waits for pages to draw, until the document is
    /// dropped.
    pub async fn open(bytes: Arc<Vec<u8>>, password: Option<String>) -> Result<Self, OpenError> {
        let (opened, opening) = async_channel::bounded::<Opened>(1);
        let (requests, asked) = mpsc::channel::<Request>();
        std::thread::Builder::new()
            .name("pdf".into())
            .spawn(move || serve(bytes, password, opened, asked))
            .map_err(|_| OpenError::Invalid)?;
        let (sizes, properties) = opening.recv().await.map_err(|_| OpenError::Invalid)??;
        Ok(Self {
            sizes,
            properties,
            requests,
        })
    }

    /// Asks for a drawing. `None` comes back for a page that is not there or has no
    /// size; nothing comes back once the receiver is dropped.
    pub fn draw(&self, draw: Draw) -> async_channel::Receiver<Option<Arc<RenderImage>>> {
        let (reply, drawn) = async_channel::bounded(1);
        let _ = self.requests.send(Request { draw, reply });
        drawn
    }
}

fn serve(
    bytes: Arc<Vec<u8>>,
    password: Option<String>,
    opened: async_channel::Sender<Opened>,
    asked: mpsc::Receiver<Request>,
) {
    let linearized = bytes[..bytes.len().min(1024)]
        .windows(11)
        .any(|window| window == b"/Linearized");
    let pdf = match Pdf::new_with_password(bytes, password.as_deref().unwrap_or_default()) {
        Ok(pdf) => pdf,
        Err(error) => {
            // The reason's type is not one the crate lets out: only its name tells.
            let locked = matches!(error, LoadPdfError::Decryption(reason)
                if format!("{reason:?}") == "PasswordProtected");
            let _ = opened.send_blocking(Err(if locked {
                OpenError::Password
            } else {
                OpenError::Invalid
            }));
            return;
        }
    };
    let pages = pdf.pages();
    let sizes: Arc<[(f32, f32)]> = pages.iter().map(Page::render_dimensions).collect();
    if sizes.is_empty() {
        let _ = opened.send_blocking(Err(OpenError::Invalid));
        return;
    }
    let metadata = pdf.metadata();
    let text = |field: &Option<Box<[u8]>>| field.as_deref().map(text_string).unwrap_or_default();
    let date = |field: &Option<DateTime>| field.as_ref().map(date_label).unwrap_or_default();
    let properties = Properties {
        title: text(&metadata.title),
        author: text(&metadata.author),
        subject: text(&metadata.subject),
        keywords: text(&metadata.keywords),
        created: date(&metadata.creation_date),
        modified: date(&metadata.modification_date),
        application: text(&metadata.creator),
        producer: text(&metadata.producer),
        version: version_label(pdf.version()).into(),
        page_size: page_size_label(&sizes),
        fast_web_view: linearized,
    };
    if opened.send_blocking(Ok((sizes, properties))).is_err() {
        return;
    }
    let cache = RenderCache::new();
    while let Ok(Request { draw, reply }) = asked.recv() {
        // Nobody waits for it any more: the view moved on.
        if reply.is_closed() {
            continue;
        }
        let drawn = pages
            .get(draw.page)
            .and_then(|page| drawn(page, &cache, &draw));
        let _ = reply.send_blocking(drawn);
    }
}

/// The turn of a drawing `width` by `height` device pixels by quarter turns against the
/// clock, and its size once turned.
fn turned(turns: u8, width: f64, height: f64) -> (Affine, (f64, f64)) {
    match turns % 4 {
        0 => (Affine::IDENTITY, (width, height)),
        1 => (Affine::new([0., -1., 1., 0., 0., width]), (height, width)),
        2 => (
            Affine::new([-1., 0., 0., -1., width, height]),
            (width, height),
        ),
        _ => (Affine::new([0., 1., -1., 0., height, 0.]), (height, width)),
    }
}

fn drawn<'a>(page: &'a Page<'a>, cache: &RenderCache<'a>, draw: &Draw) -> Option<Arc<RenderImage>> {
    let points = page.render_dimensions();
    let whole = draw.size;
    if whole.0 == 0 || whole.1 == 0 || points.0 <= 0. || points.1 <= 0. {
        return None;
    }
    // The page as it stands, before it is turned.
    let (wide, high) = if draw.turns % 2 == 1 {
        (whole.1, whole.0)
    } else {
        whole
    };
    let (turn, _) = turned(draw.turns, f64::from(wide), f64::from(high));
    let most = u32::from(u16::MAX);
    let [left, top, width, height] = draw.clip.unwrap_or([0, 0, whole.0, whole.1]);
    let width = width.min(whole.0.saturating_sub(left)).min(most);
    let height = height.min(whole.1.saturating_sub(top)).min(most);
    if width == 0 || height == 0 {
        return None;
    }
    let transform = Affine::translate((-f64::from(left), -f64::from(top)))
        * turn
        * Affine::scale_non_uniform(
            f64::from(wide) / f64::from(points.0),
            f64::from(high) / f64::from(points.1),
        )
        * page.initial_transform(true).to_kurbo();
    let mut content = RenderContent::PAGE;
    if draw.annotations {
        content |= RenderContent::ANNOTATIONS;
    }
    let settings = InterpreterSettings {
        render_content: content,
        ..Default::default()
    };
    let mut context = RenderContext::new(width as u16, height as u16);
    render_into(
        page,
        cache,
        &settings,
        &RenderSettings::default(),
        &mut context,
        transform,
    );
    context.flush();
    let mut pixmap = Pixmap::new(width as u16, height as u16);
    context.render_with(
        &mut pixmap,
        &mut Resources::default(),
        RasterizerSettings {
            target_init: TargetInit::Clear(WHITE),
            ..Default::default()
        },
    );
    // On white nothing is see-through, so the colors are as they are; the renderer reads
    // blue first.
    let mut pixels = pixmap.data_as_u8_slice().to_vec();
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let pixels = image::RgbaImage::from_raw(width, height, pixels)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(pixels)])))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A PDF written out by hand: a page for each of `pages` (its size in points, its own
    /// rotation in degrees), each with a red quarter in its top left corner, and what the
    /// document says of itself.
    pub(crate) fn document(pages: &[((u32, u32), u32)], info: &str) -> Vec<u8> {
        let mut objects: Vec<String> = Vec::new();
        let kids: Vec<String> = (0..pages.len())
            .map(|page| format!("{} 0 R", 4 + 2 * page))
            .collect();
        objects.push("<< /Type /Catalog /Pages 2 0 R >>".into());
        objects.push(format!(
            "<< /Type /Pages /Kids [{}] /Count {} >>",
            kids.join(" "),
            pages.len()
        ));
        objects.push(format!("<< {info} >>"));
        for (page, ((width, height), rotation)) in pages.iter().enumerate() {
            // PDF space has its origin at the bottom left.
            let content = format!(
                "1 0 0 rg 0 {} {} {} re f",
                height / 2,
                width / 2,
                height - height / 2
            );
            objects.push(format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {width} {height}] /Rotate {rotation} /Contents {} 0 R >>",
                5 + 2 * page
            ));
            objects.push(format!(
                "<< /Length {} >>\nstream\n{content}\nendstream",
                content.len()
            ));
        }
        let mut file = String::from("%PDF-1.4\n");
        let mut offsets = Vec::new();
        for (index, object) in objects.iter().enumerate() {
            offsets.push(file.len());
            file.push_str(&format!("{} 0 obj\n{object}\nendobj\n", index + 1));
        }
        let xref = file.len();
        file.push_str(&format!(
            "xref\n0 {}\n0000000000 65535 f \n",
            objects.len() + 1
        ));
        for offset in offsets {
            file.push_str(&format!("{offset:010} 00000 n \n"));
        }
        file.push_str(&format!(
            "trailer\n<< /Size {} /Root 1 0 R /Info 3 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        ));
        file.into_bytes()
    }

    fn open(bytes: Vec<u8>) -> Result<Document, OpenError> {
        futures_lite::future::block_on(Document::open(Arc::new(bytes), None))
    }

    fn pixel(image: &RenderImage, x: u32, y: u32) -> [u8; 4] {
        let width = image.size(0).width.0 as u32;
        let at = ((y * width + x) * 4) as usize;
        image.as_bytes(0).unwrap()[at..at + 4].try_into().unwrap()
    }

    const RED: [u8; 4] = [0, 0, 255, 255];
    const WHITE: [u8; 4] = [255; 4];

    #[test]
    fn opens_a_document_with_its_pages_and_what_it_says_of_itself() {
        let bytes = document(
            &[((200, 100), 0), ((200, 100), 90)],
            "/Title (Operations manual) /Author <FEFF00C500730061> /Producer (hand \\215made\\216) \
             /CreationDate (D:20261227110213+01'00')",
        );
        let document = open(bytes).unwrap();
        // The second page lies on its side, by its own rotation.
        assert_eq!(&*document.sizes, &[(200., 100.), (100., 200.)]);
        let says = &document.properties;
        assert_eq!(says.title, "Operations manual");
        assert_eq!(says.author, "Åsa");
        assert_eq!(says.producer, "hand “made”");
        // The moment the file names, on this computer's clock.
        let moment = chrono::NaiveDate::from_ymd_opt(2026, 12, 27)
            .and_then(|day| day.and_hms_opt(10, 2, 13))
            .unwrap();
        let here = chrono::TimeZone::from_utc_datetime(&chrono::Local, &moment);
        assert_eq!(
            says.created,
            here.format("%-m/%-d/%y, %-I:%M:%S\u{202f}%p").to_string()
        );
        assert_eq!(says.modified, "");
        assert_eq!(says.version, "1.4");
        assert_eq!(says.page_size, "Varies");
        assert!(!says.fast_web_view);
        // What is no PDF does not open, and says so.
        assert_eq!(
            open(b"not a document".to_vec()).err(),
            Some(OpenError::Invalid)
        );
        assert_eq!(open(Vec::new()).err(), Some(OpenError::Invalid));
    }

    #[test]
    fn draws_a_page_whole_turned_and_in_part() {
        let document = open(document(&[((200, 100), 0)], "")).unwrap();
        let draw = |draw: Draw| futures_lite::future::block_on(document.draw(draw).recv()).unwrap();
        let whole = Draw {
            page: 0,
            size: (200, 100),
            turns: 0,
            annotations: true,
            clip: None,
        };
        let image = draw(whole).unwrap();
        assert_eq!((image.size(0).width.0, image.size(0).height.0), (200, 100));
        // The red quarter is at the top left, the rest is paper.
        assert_eq!(pixel(&image, 10, 10), RED);
        assert_eq!(pixel(&image, 90, 40), RED);
        assert_eq!(pixel(&image, 110, 10), WHITE);
        assert_eq!(pixel(&image, 10, 60), WHITE);
        // Twice as large.
        let image = draw(Draw {
            size: (400, 200),
            ..whole
        })
        .unwrap();
        assert_eq!((image.size(0).width.0, image.size(0).height.0), (400, 200));
        assert_eq!(pixel(&image, 190, 90), RED);
        assert_eq!(pixel(&image, 210, 90), WHITE);
        // A quarter turn against the clock: the top goes to the left, so the red quarter
        // is at the bottom left.
        let image = draw(Draw {
            size: (100, 200),
            turns: 1,
            ..whole
        })
        .unwrap();
        assert_eq!((image.size(0).width.0, image.size(0).height.0), (100, 200));
        assert_eq!(pixel(&image, 10, 190), RED);
        assert_eq!(pixel(&image, 40, 110), RED);
        assert_eq!(pixel(&image, 10, 90), WHITE);
        assert_eq!(pixel(&image, 60, 190), WHITE);
        // Half a turn: at the bottom right. Three quarters: at the top right.
        let image = draw(Draw { turns: 2, ..whole }).unwrap();
        assert_eq!(pixel(&image, 190, 90), RED);
        assert_eq!(pixel(&image, 10, 10), WHITE);
        let image = draw(Draw {
            size: (100, 200),
            turns: 3,
            ..whole
        })
        .unwrap();
        assert_eq!(pixel(&image, 90, 10), RED);
        assert_eq!(pixel(&image, 10, 190), WHITE);
        // A part of it: 40 by 20 pixels from where the red ends.
        let image = draw(Draw {
            size: (400, 200),
            clip: Some([180, 80, 40, 40]),
            ..whole
        })
        .unwrap();
        assert_eq!((image.size(0).width.0, image.size(0).height.0), (40, 40));
        assert_eq!(pixel(&image, 10, 10), RED);
        assert_eq!(pixel(&image, 30, 10), WHITE);
        assert_eq!(pixel(&image, 10, 30), WHITE);
        // A part past the page's edge is cut to the page; a page that is not there is none.
        let image = draw(Draw {
            clip: Some([190, 90, 50, 50]),
            ..whole
        })
        .unwrap();
        assert_eq!((image.size(0).width.0, image.size(0).height.0), (10, 10));
        assert!(draw(Draw { page: 3, ..whole }).is_none());
        // A page is drawn into the pixels it is given, whatever its own shape.
        let image = draw(Draw {
            size: (300, 100),
            ..whole
        })
        .unwrap();
        assert_eq!((image.size(0).width.0, image.size(0).height.0), (300, 100));
        assert_eq!(pixel(&image, 140, 40), RED);
        assert_eq!(pixel(&image, 160, 40), WHITE);
    }

    #[test]
    fn lays_the_pages_out_as_chromium_does() {
        // A4: 595 by 842 points are 793 by 1122 whole pixels at 100%. Chromium's reader
        // says of three of them: a document of 803 by 3404, each page with its room 803
        // by 1132, 4 apart.
        let a4 = [(595., 842.); 3];
        let rect = |x, y, width, height| PageRect {
            x,
            y,
            width,
            height,
        };
        let layout = Layout::new(&a4, 0, false);
        assert_eq!((layout.width, layout.height), (803., 3404.));
        assert_eq!(layout.outer[1], rect(0., 1136., 803., 1132.));
        assert_eq!(layout.pages[0], rect(5., 3., 793., 1122.));
        assert_eq!(layout.pages[2].y, 2275.);
        assert_eq!(layout.content(761. / 803.), (761., 3226.));
        // A narrower page is in the middle, on a whole pixel.
        let mixed = [(595., 842.), (297.5, 421.)];
        assert_eq!(Layout::new(&mixed, 0, false).pages[1].x, 203.);
        // Turned, the pages lie.
        let layout = Layout::new(&a4, 1, false);
        assert_eq!((layout.width, layout.height), (1132., 3. * 803. + 8.));
        // Two to a row, as the reader says: the last page, alone in its row, keeps the
        // room of a page that stands alone, and the rows are as wide as that asks.
        let layout = Layout::new(&a4, 0, true);
        assert_eq!((layout.width, layout.height), (1606., 2264.));
        assert_eq!(
            layout.outer,
            [
                rect(4., 0., 799., 1132.),
                rect(803., 0., 799., 1132.),
                rect(0., 1132., 803., 1132.)
            ]
        );
        assert_eq!(
            (layout.pages[0].x, layout.pages[1].x, layout.pages[2].x),
            (9., 804., 5.)
        );
        // Full rows are as wide as their two pages.
        let layout = Layout::new(&a4[..2], 0, true);
        assert_eq!(
            (layout.width, layout.pages[0].x, layout.pages[1].x),
            (1598., 5., 800.)
        );
    }

    #[test]
    fn fits_the_document_as_chromium_does() {
        let a4 = [(595., 842.); 3];
        let layout = Layout::new(&a4, 0, false);
        // The room of the reference picture: 776 by 620, with the scrollbar the three pages
        // need. 95% and 55% are what Chromium's toolbar shows there.
        let room = (776., 620.);
        let width = fitting_zoom(&layout, Fit::Width, 0, room);
        assert!((width - 761. / 803.).abs() < 1e-5);
        assert_eq!(zoom_label(width), "95%");
        let page = fitting_zoom(&layout, Fit::Page, 0, room);
        assert!((page - 620. / 1132.).abs() < 1e-5);
        assert_eq!(zoom_label(page), "55%");
        // One small page fits without a scrollbar, and takes all the width.
        let one = Layout::new(&[(200., 100.)], 0, false);
        assert!((fitting_zoom(&one, Fit::Width, 0, (552., 600.)) - 2.).abs() < 1e-5);
        // Nothing to fit into yet.
        assert_eq!(fitting_zoom(&layout, Fit::Width, 0, (0., 0.)), 1.);
    }

    #[test]
    fn steps_the_zoom_and_reads_a_typed_one() {
        assert!((zoom_in(620. / 1133.) - 2. / 3.).abs() < 1e-6);
        assert_eq!(zoom_label(zoom_in(620. / 1133.)), "67%");
        assert_eq!(zoom_in(1.), 1.1);
        assert_eq!(zoom_in(5.), 5.);
        assert_eq!(zoom_out(1.), 0.9);
        assert_eq!(zoom_out(0.95), 0.9);
        assert_eq!(zoom_out(0.25), 0.25);
        assert_eq!(typed_zoom("150"), Some(1.5));
        assert_eq!(typed_zoom(" 80 % "), Some(0.8));
        assert_eq!(typed_zoom("5"), Some(0.25));
        assert_eq!(typed_zoom("9000%"), Some(5.));
        assert_eq!(typed_zoom("wide"), None);
        assert_eq!(typed_zoom("-3"), None);
    }

    #[test]
    fn says_dates_and_sizes_as_chromium_does() {
        let date = DateTime {
            year: 2026,
            month: 7,
            day: 25,
            hour: 20,
            minute: 17,
            second: 0,
            utc_offset_hour: 2,
            utc_offset_minute: 0,
        };
        let east = chrono::FixedOffset::east_opt(2 * 3600).unwrap();
        assert_eq!(date_label_in(&date, &east), "7/25/26, 8:17:00\u{202f}PM");
        assert_eq!(
            date_label_in(&date, &chrono::Utc),
            "7/25/26, 6:17:00\u{202f}PM"
        );
        // A clock behind the world's by hours and minutes, past midnight there.
        let behind = DateTime {
            hour: 23,
            utc_offset_hour: -3,
            utc_offset_minute: 30,
            ..date
        };
        assert_eq!(
            date_label_in(&behind, &chrono::Utc),
            "7/26/26, 2:47:00\u{202f}AM"
        );
        // No such day: nothing is said.
        assert_eq!(date_label_in(&DateTime { month: 13, ..date }, &east), "");

        assert_eq!(file_size_label(0), "0 B");
        assert_eq!(file_size_label(1804), "1,804 B");
        assert_eq!(file_size_label(3071), "3,071 B");
        assert_eq!(file_size_label(3072), "3.0 KB");
        assert_eq!(file_size_label(150_000), "146 KB");
        assert_eq!(file_size_label(2_000_000), "1,953 KB");
        assert_eq!(file_size_label(2 << 20), "2.0 MB");
        assert_eq!(file_size_label(5_000_000_000), "4.7 GB");
    }

    #[test]
    fn puts_a_page_on_the_pixels_chromium_does() {
        // Measured in Chromium at twice the size: three A4 pages in a room of 761, where
        // the paper is 5 to 756 and starts 3 down; the drawing is a pixel larger.
        let a4 = [(595., 842.); 3];
        let layout = Layout::new(&a4, 0, false);
        let scale = 2. * 761. / 803.;
        let first = on_screen(layout.pages[0], page_insets(0, 3, false), scale);
        assert_eq!(first.shadow, [0, 0, 1522, 2146]);
        assert_eq!(first.paper, [10, 6, 1512, 2132]);
        assert_eq!(first.drawing, [9, 5, 1513, 2133]);
        // And a page of 595 points beside one of 842 in a room of 761: 113.5 to 647.
        let mixed = [(595., 842.), (842., 595.)];
        let layout = Layout::new(&mixed, 0, false);
        let scale = 2. * 761. / 1132.;
        let narrow = on_screen(layout.pages[0], page_insets(0, 2, false), scale);
        assert_eq!((narrow.paper[0], narrow.paper[2]), (227, 1294));
    }

    #[test]
    fn a_pages_shadow_falls_off_as_chromiums_does() {
        // The reference picture: 95% on a screen of two pixels to one.
        let depth = shadow_depth([10, 6, 10, 14]);
        assert_eq!(depth, 22);
        // Right at the page on its left and right, above it, and below it.
        assert_eq!(shadow_alpha(depth, depth - 10, 0), 66);
        assert_eq!(shadow_alpha(depth, 0, depth - 6), 37);
        assert_eq!(shadow_alpha(depth, depth - 14, 0), 101);
        // Where it ends there is next to none of it, and a corner is lighter than a side.
        assert_eq!(shadow_alpha(depth, depth - 1, 0), 5);
        assert!(shadow_alpha(depth, 12, 12) < shadow_alpha(depth, 12, 0));
        assert_eq!(shadow_alpha(depth, 3, 12), shadow_alpha(depth, 12, 3));
        let pieces = shadow_pieces(depth);
        assert_eq!(pieces[0].size(0).width.0, 22);
        assert_eq!(pieces[4].size(0).height.0, 1);
        // The left strip grows darker toward the page, the right one lighter away from it.
        assert_eq!(pixel(&pieces[4], 0, 0)[3], 5);
        assert_eq!(pixel(&pieces[4], 9, 0)[3], 66);
        assert_eq!(pixel(&pieces[6], 21, 0)[3], 5);
        // The corners end light on their outer sides.
        assert_eq!(pixel(&pieces[0], 0, 21)[3], 5);
        assert_eq!(pixel(&pieces[3], 21, 0)[3], 5);

        assert_eq!(page_insets(0, 3, false), [5., 3., 5., 7.]);
        // Two to a row: a page keeps a pixel toward its neighbor, the last one alone all.
        assert_eq!(page_insets(0, 3, true), [5., 3., 1., 7.]);
        assert_eq!(page_insets(1, 3, true), [1., 3., 5., 7.]);
        assert_eq!(page_insets(2, 3, true), [5., 3., 5., 7.]);
    }

    #[test]
    fn names_the_page_in_view_and_sizes_the_thumbnails() {
        let a4 = [(595., 842.); 3];
        let layout = Layout::new(&a4, 0, false);
        let room = |y: f32| PageRect {
            x: 0.,
            y,
            width: 803.,
            height: 620.,
        };
        assert_eq!(layout.most_visible(room(0.)), 0);
        // The larger share of a page is the second one's.
        assert_eq!(layout.most_visible(room(900.)), 1);
        assert_eq!(layout.most_visible(room(700.)), 0);
        assert_eq!(layout.most_visible(room(3000.)), 2);
        assert_eq!(layout.in_view(0., 620.), 0..1);
        assert_eq!(layout.in_view(900., 1520.), 0..2);
        assert_eq!(layout.in_view(5000., 5600.), 3..3);
        assert_eq!(layout.position_of(1, 0.5), (0., 568.));
        assert_eq!((layout.next_page(0), layout.next_page(2)), (1, 2));
        assert_eq!((layout.previous_page(0), layout.previous_page(2)), (0, 1));
        // Two to a row: both of a row are in view, and the left one is the one named.
        let layout = Layout::new(&a4, 0, true);
        assert_eq!(layout.in_view(0., 620.), 0..2);
        let wide = PageRect {
            x: 0.,
            y: 0.,
            width: 1606.,
            height: 620.,
        };
        assert_eq!(layout.most_visible(wide), 0);
        // Going to a page there is going to the edge of its room: 4 from the left, as
        // Chromium's reader scrolls when it is told to lay two side by side.
        assert_eq!(layout.position_of(0, 1.), (4., 0.));
        // The keys step by rows.
        assert_eq!((layout.next_page(0), layout.next_page(1)), (2, 2));
        assert_eq!((layout.previous_page(2), layout.previous_page(1)), (0, 0));
        // The sizes measured in Chromium's reader on a screen of two pixels to one.
        let a4 = thumbnail((595., 842.), 0, 2.);
        assert_eq!((a4.drawn, a4.shown), ((214, 303), (107., 151.)));
        assert_eq!(thumbnail((842., 595.), 0, 2.).shown, (140., 98.));
        assert_eq!(thumbnail((500., 500.), 0, 2.).shown, (127., 127.));
        assert_eq!(thumbnail((300., 400.), 0, 2.).shown, (108., 144.));
        // Turned, the same picture lies in a room that lies.
        let turned = thumbnail((595., 842.), 1, 2.);
        assert_eq!((turned.drawn, turned.shown), ((214, 303), (140., 98.)));
        assert_eq!(
            page_size_label(&[(595.28, 841.89)]),
            "8.26 × 11.69 in (portrait)"
        );
        assert_eq!(page_size_label(&[(500., 500.)]), "6.94 × 6.94 in (square)");
        assert_eq!(
            page_size_label(&[(792., 612.)]),
            "11.00 × 8.50 in (landscape)"
        );
    }
}
