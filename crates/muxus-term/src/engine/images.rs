//! Pictures in the terminal, kept the way the image addon of xterm.js keeps them
//! (`ImageStorage.ts` of `@xterm/addon-image`), so that a picture takes the cells, moves the cursor
//! and goes away as it does in the Electron app.
//!
//! A picture is cut into tiles, one for each cell it covers, and every such cell is told which
//! tile of which picture it shows. The cell keeps its character and its colours: text and a
//! picture share a cell, and what moves, copies or erases the cell does the same to its tile.
//! The engine has no place in a cell for that, so a tile is written as four characters from a
//! private plane among the cell's combining marks ([`tile_marks`]), which the engine moves
//! with the cell through every scroll, insert, delete and rewrap, and drops when the cell is
//! written anew. Whatever reads a cell's text leaves them out ([`text_marks`]).
//!
//! The pixels are kept apart from the cells ([`Pictures`]), each picture with the line
//! its last row was written on. When that line leaves the buffer, or is erased or deleted, the
//! picture is dropped and its cells show a placeholder; the oldest pictures are dropped when
//! the store is full. The three protocols (Sixel, iTerm2's OSC 1337, kitty's APC) are read here
//! as well ([`sixel`], [`iterm`], [`kitty`]): the engine's own handling of them goes by other
//! rules than the addon's.

mod base64;
mod iterm;
mod kitty;
mod sixel;

use std::collections::{BTreeMap, HashSet};
use std::io::Cursor;
use std::sync::Arc;

use rio_vt::ansi::ClearMode;
use rio_vt::ansi::mode::PrivateMode;
use rio_vt::config::colors::{AnsiColor, ColorRgb};
use rio_vt::crosswords::grid::marks::{MarkList, Marks as CellMarks};
use rio_vt::crosswords::pos::{Column, Line};
use rio_vt::crosswords::square::{CellFlags, ContentTag, Square, Wide};
use rio_vt::crosswords::style::Style;
use rio_vt::crosswords::{Crosswords, Mode as TermMode};
use rio_vt::performer::handler::Handler;

use super::hooks::Hooks;
use super::{Core, LineMap, Listener, has_content};

use iterm::Mime;

/// The first of the characters a tile is written in, and the last: 15 bits each.
const TILE_FIRST: u32 = 0xF0000;
const TILE_LAST: u32 = 0xF7FFF;
/// The bits of a tile's number; the picture's id is above them.
const TILE_BITS: u32 = 24;
/// The most ids of deleted pictures that are kept before those no cell names are forgotten.
const DELETED_MOST: usize = 4096;

fn is_tile(c: char) -> bool {
    (TILE_FIRST..=TILE_LAST).contains(&(c as u32))
}

/// The marks of a cell that are text: all but a tile.
pub(super) fn text_marks(marks: &[char]) -> impl Iterator<Item = char> + '_ {
    marks.iter().copied().filter(|c| !is_tile(*c))
}

/// A tile as the marks of a cell: the picture's id and the tile's number, 60 bits in four
/// characters.
fn tile_marks(id: u64, tile: u32) -> [char; 4] {
    let value = id << TILE_BITS | u64::from(tile);
    [3, 2, 1, 0].map(|digit| {
        let bits = (value >> (15 * digit) & 0x7FFF) as u32;
        char::from_u32(TILE_FIRST + bits).unwrap_or('\u{F0000}')
    })
}

fn tile_of(marks: &[char]) -> Option<(u64, u32)> {
    let mut value = 0u64;
    let mut digits = 0;
    for c in marks.iter().copied().filter(|c| is_tile(*c)) {
        value = value << 15 | u64::from(c as u32 - TILE_FIRST);
        digits += 1;
    }
    (digits == 4).then_some((value >> TILE_BITS, (value & 0xFF_FFFF) as u32))
}

/// The tile a cell of a row shows.
fn tile_at(cells: &[Square], marks: &CellMarks, col: usize) -> Option<(u64, u32)> {
    let square = cells.get(col)?;
    if !square.has_grapheme() {
        return None;
    }
    tile_of(marks.get(col))
}

/// Pixels, four bytes each: red, green, blue and how opaque.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Bitmap {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl Bitmap {
    fn clear(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            pixels: vec![0; width as usize * height as usize * 4],
        }
    }

    /// This, set down on a clear picture of a size at a place; what does not fit is cut off.
    fn onto(&self, mut canvas: Bitmap, x: u32, y: u32, from: (u32, u32)) -> Bitmap {
        let wide = self
            .width
            .saturating_sub(from.0)
            .min(canvas.width.saturating_sub(x)) as usize;
        let high = self
            .height
            .saturating_sub(from.1)
            .min(canvas.height.saturating_sub(y)) as usize;
        for row in 0..high {
            let source = ((from.1 as usize + row) * self.width as usize + from.0 as usize) * 4;
            let target = ((y as usize + row) * canvas.width as usize + x as usize) * 4;
            canvas.pixels[target..target + wide * 4]
                .copy_from_slice(&self.pixels[source..source + wide * 4]);
        }
        canvas
    }

    /// A part of it.
    pub(super) fn cropped(&self, x: u32, y: u32, width: u32, height: u32) -> Bitmap {
        self.onto(Bitmap::clear(width, height), 0, 0, (x, y))
    }

    /// It on a clear picture of a size, that far from the left and from the top.
    pub(super) fn padded(&self, x: u32, y: u32, width: u32, height: u32) -> Bitmap {
        self.onto(Bitmap::clear(width, height), x, y, (0, 0))
    }
}

/// A picture at another size, smoothed as a browser's canvas smooths one it draws.
pub(super) fn scaled(bitmap: &Bitmap, width: u32, height: u32) -> Bitmap {
    let Some(image) =
        image::RgbaImage::from_raw(bitmap.width, bitmap.height, bitmap.pixels.clone())
    else {
        return Bitmap::clear(width, height);
    };
    let resized =
        image::imageops::resize(&image, width, height, image::imageops::FilterType::Triangle);
    Bitmap {
        width,
        height,
        pixels: resized.into_raw(),
    }
}

/// The pixels of a picture file, turned as the file says: of the kinds every browser reads
/// that the addon is given. The first picture of a file that has several.
fn decode(data: &[u8], format: Option<image::ImageFormat>) -> Option<Bitmap> {
    use image::{ImageDecoder, ImageFormat};
    let format = match format {
        Some(format) => format,
        None => image::guess_format(data).ok()?,
    };
    let known = matches!(
        format,
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Gif | ImageFormat::WebP
    );
    if !known {
        return None;
    }
    let reader = image::ImageReader::with_format(Cursor::new(data), format);
    let mut decoder = reader.into_decoder().ok()?;
    let orientation = decoder.orientation().ok()?;
    let mut image = image::DynamicImage::from_decoder(decoder).ok()?;
    image.apply_orientation(orientation);
    let image = image.into_rgba8();
    Some(Bitmap {
        width: image.width(),
        height: image.height(),
        pixels: image.into_raw(),
    })
}

/// A picture file whose kind is to be found out.
pub(super) fn decode_image(data: &[u8]) -> Option<Bitmap> {
    decode(data, None)
}

/// A picture file of a known kind.
fn decode_as(data: &[u8], mime: Mime) -> Option<Bitmap> {
    let format = match mime {
        Mime::Png => image::ImageFormat::Png,
        Mime::Jpeg => image::ImageFormat::Jpeg,
        Mime::Gif => image::ImageFormat::Gif,
        Mime::Webp => image::ImageFormat::WebP,
        Mime::Qoi | Mime::Avif => return None,
    };
    decode(data, Some(format))
}

/// A number as JavaScript writes it in a string.
pub(super) fn js_number(number: f64) -> String {
    if number.is_nan() {
        "NaN".into()
    } else if number.fract() == 0.0 && number.abs() < 1e21 {
        format!("{number:.0}")
    } else {
        format!("{number}")
    }
}

/// JavaScript's `toFixed`: a half goes away from zero, where Rust's formatting rounds it to
/// the even digit.
pub(crate) fn js_fixed(number: f64, digits: usize) -> String {
    if !number.is_finite() {
        return js_number(number);
    }
    // Every digit the number has: one that is exactly a half ends well before the thirtieth.
    let exact = format!("{:.30}", number.abs());
    let point = exact.find('.').unwrap_or(exact.len());
    let mut kept: Vec<u8> = exact.as_bytes()[..point + 1 + digits].to_vec();
    let up = exact
        .as_bytes()
        .get(point + 1 + digits)
        .is_some_and(|d| *d >= b'5');
    if up {
        let mut at = kept.len();
        loop {
            if at == 0 {
                kept.insert(0, b'1');
                break;
            }
            at -= 1;
            match kept[at] {
                b'.' => {}
                b'9' => kept[at] = b'0',
                digit => {
                    kept[at] = digit + 1;
                    break;
                }
            }
        }
    }
    if digits == 0 {
        kept.pop();
    }
    let text = String::from_utf8(kept).unwrap_or_default();
    let zero = text.bytes().all(|b| matches!(b, b'0' | b'.'));
    if number < 0.0 && !zero {
        format!("-{text}")
    } else {
        text
    }
}

/// The protocol a picture came by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    Sixel,
    Iterm,
    Kitty,
}

/// How a picture is put on the screen (the addon's `IAddImageOpts`).
pub(super) struct Add {
    /// The screen scrolls for it, from the cursor on; else it starts in the first cell of
    /// the screen and ends with the screen, and the cursor stays.
    pub scrolling: bool,
    /// Under the text.
    pub bottom: bool,
    pub z: f64,
    /// The cells it takes, where the protocol says so and not the size of the picture.
    pub columns: Option<i64>,
    pub rows: Option<i64>,
    pub protocol: Protocol,
    /// The id kitty's protocol shows it under.
    pub kitty: Option<f64>,
}

/// The limits the Electron app runs the addon with.
pub(super) struct Options {
    /// The most pixels of one picture.
    pub pixel_limit: usize,
    /// The colours of a Sixel picture, which XTSMGRAPHICS can lower.
    pub sixel_palette_limit: u32,
    /// The most bytes of one Sixel string.
    pub sixel_size_limit: usize,
}

/// The size of the Sixel palette as it starts out, and the most it can be set to.
const SIXEL_PALETTE: u32 = 4096;

/// A picture that is shown (the addon's `IImageSpec`).
struct Spec {
    pixels: Arc<Vec<u8>>,
    width: u32,
    height: u32,
    /// Tiles in a row of it.
    columns: usize,
    /// Rows of tiles it was given.
    rows: usize,
    /// The size of a cell when it was put on the screen: its tiles are that size.
    cell: (f64, f64),
    /// Cells that show a tile of it, as the addon counts them.
    tiles: usize,
    /// The line its last row was written on, counted from the terminal's first line
    /// (`Hooks::top`), on its screen.
    marker: u64,
    alternate: bool,
    bottom: bool,
    z: f64,
    protocol: Protocol,
    /// The id kitty's protocol showed it under.
    kitty: Option<f64>,
}

impl Spec {
    fn stored(&self) -> usize {
        self.width as usize * self.height as usize
    }
}

/// A picture, for what draws it or writes it down.
#[derive(Debug, Clone)]
pub struct PictureData {
    pub id: u64,
    /// RGBA pixels.
    pub pixels: Arc<Vec<u8>>,
    pub width: u32,
    pub height: u32,
    pub columns: usize,
    pub rows: usize,
    pub cell: (f64, f64),
    pub tiles: usize,
    /// The line of its buffer its marker is on: where its last row was written, or for a
    /// Sixel picture that left the cursor where it was, that row. It can be past the last
    /// line, after the screen got shorter.
    pub line: i64,
    pub alternate: bool,
    pub bottom: bool,
    pub z: f64,
    pub protocol: Protocol,
    /// For a kitty picture the id it is shown under, and whether it is still the one shown
    /// under that id.
    pub kitty: Option<(f64, bool)>,
}

/// What a cell shows of a picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TileData {
    pub col: usize,
    /// The picture's id; `None` for one that kitty's protocol deleted, which shows nothing.
    /// An id no picture has any more is one that was dropped, and shows a placeholder.
    pub picture: Option<u64>,
    pub tile: u32,
}

/// A picture kitty's protocol was sent, for what writes it down.
#[derive(Debug, Clone, PartialEq)]
pub struct KittyData {
    pub id: f64,
    pub format: f64,
    pub width: f64,
    pub height: f64,
    pub bytes: usize,
    pub compression: String,
    /// The picture in the store it is shown as.
    pub shown: Option<u64>,
}

/// The colours a Sixel picture takes from the terminal for the pixels it leaves out.
pub(crate) struct Colors<'a> {
    pub foreground: [u8; 3],
    pub background: [u8; 3],
    pub palette: &'a dyn Fn(u8) -> [u8; 3],
}

/// The pictures of one terminal and what reads them from its stream.
pub(super) struct Pictures {
    specs: BTreeMap<u64, Spec>,
    /// The id given last, and the last one that was dropped to make room.
    last_id: u64,
    lowest_id: u64,
    /// The most pixels the pictures hold together (the addon's `storageLimit`).
    room: usize,
    /// Pictures kitty's protocol deleted: their tiles show nothing, not a placeholder.
    deleted: HashSet<u64>,
    /// The columns the screen had when pictures were last fitted to it.
    fitted_columns: usize,
    /// The size of a cell as it is drawn, and the pixels of the display for one of those.
    pub cell: (f64, f64),
    scale: f64,
    options: Options,
    kitty: kitty::Kitty,
    iterm: iterm::Iterm,
    sixel: sixel::Sixel,
    reader: Reader,
    /// For each screen, where its first row was when the pictures were last looked at
    /// (`Hooks::top`), and the last row of the scroll region where that started on the
    /// first row and ended above the last.
    seen: [(u64, Option<i32>); 2],
    /// The tiles of the primary screen's buffer while the alternate one shows, by line.
    hidden: Vec<(usize, Vec<TileData>)>,
    /// The first line of the primary screen's buffer while the alternate screen shows.
    hidden_first: u64,
    /// Something changed that shows.
    pub changed: bool,
}

impl Pictures {
    pub fn new(columns: usize, cell: (f64, f64)) -> Self {
        Self {
            specs: BTreeMap::new(),
            last_id: 0,
            lowest_id: 0,
            room: 16_000_000,
            deleted: HashSet::new(),
            fitted_columns: columns,
            cell,
            scale: 1.0,
            options: Options {
                pixel_limit: 16_777_216,
                sixel_palette_limit: SIXEL_PALETTE,
                sixel_size_limit: 33_554_432,
            },
            kitty: kitty::Kitty::new(64 * 1024 * 1024),
            iterm: iterm::Iterm::new(33_554_432),
            sixel: sixel::Sixel::new(),
            reader: Reader::default(),
            seen: [(0, None); 2],
            hidden: Vec::new(),
            hidden_first: 0,
            changed: false,
        }
    }

    /// Whether any picture was ever shown: until then no cell has a tile.
    fn any(&self) -> bool {
        self.last_id > 0
    }

    /// Whether there is a picture whose line is to be followed.
    pub(super) fn tracked(&self) -> bool {
        !self.specs.is_empty()
    }

    fn stored_pixels(&self) -> usize {
        self.specs.values().map(Spec::stored).sum()
    }

    /// The size of a screen in pixels as xterm.js's renderer has it (`css.canvas`): whole
    /// ones, counted from the cell in the pixels of the display, which is whole there.
    fn canvas(&self, columns: usize, rows: usize) -> (f64, f64) {
        let side = |cells: usize, cell: f64| {
            // The cell came as pixels of the display over the ratio, which need not give
            // them back to the last bit.
            let device = cell * self.scale;
            let whole = device.round();
            let device = if (device - whole).abs() < 1e-6 {
                whole
            } else {
                device
            };
            (cells as f64 * device / self.scale).round()
        };
        (side(columns, self.cell.0), side(rows, self.cell.1))
    }

    /// Drop a picture; its tiles stay in their cells (`_delImg`).
    fn delete(&mut self, id: u64) {
        if self.specs.remove(&id).is_some() {
            self.kitty.dropped(id);
            self.changed = true;
        }
    }

    /// Delete a picture so that its cells show nothing (`deleteImage`).
    pub(super) fn delete_image(&mut self, id: u64) {
        if self.specs.contains_key(&id) {
            self.deleted.insert(id);
            self.delete(id);
        }
    }

    /// Drop the oldest pictures until `room` more pixels fit (`_evictOldest`).
    fn evict_oldest(&mut self, room: usize) {
        let mut current = self.stored_pixels();
        while self.room < current + room && !self.specs.is_empty() {
            self.lowest_id += 1;
            if let Some(spec) = self.specs.get(&self.lowest_id) {
                current -= spec.stored();
                self.delete(self.lowest_id);
            }
        }
    }

    /// The most pixels the pictures may hold together.
    fn set_room(&mut self, room: usize) {
        if room != self.room {
            self.room = room;
            self.evict_oldest(0);
        }
    }

    /// `first`: the first line of the buffer the picture is in.
    fn data(&self, id: u64, spec: &Spec, first: u64) -> PictureData {
        PictureData {
            id,
            pixels: spec.pixels.clone(),
            width: spec.width,
            height: spec.height,
            columns: spec.columns,
            rows: spec.rows,
            cell: spec.cell,
            tiles: spec.tiles,
            line: spec.marker as i64 - first as i64,
            alternate: spec.alternate,
            bottom: spec.bottom,
            z: spec.z,
            protocol: spec.protocol,
            kitty: self.kitty.shown_as(id, spec.kitty),
        }
    }

    fn tile(&self, col: usize, (id, tile): (u64, u32)) -> TileData {
        TileData {
            col,
            picture: (!self.deleted.contains(&id)).then_some(id),
            tile,
        }
    }

    /// The tiles of a row.
    fn tiles_of(&self, cells: &[Square], marks: &CellMarks) -> Vec<TileData> {
        if marks.is_empty() {
            return Vec::new();
        }
        (0..cells.len())
            .filter_map(|col| Some(self.tile(col, tile_at(cells, marks, col)?)))
            .collect()
    }
}

/// Where the pictures' rows were before a resize.
pub(super) struct Resizing {
    /// Where the first row of the screen was (`Hooks::top`).
    top: u64,
    /// The rows that leave the top of the alternate screen.
    scrolled: i64,
}

/// The tiles in the cells after the text of a line's last row. xterm.js rewraps what a line
/// has of text and leaves those cells where they are, or drops them; the engine would take
/// them for text, so they are out of their cells while it rewraps.
pub(super) struct Tail {
    /// The line the first row of the logical line is on, counted from the terminal's first.
    first: u64,
    /// The rows of the logical line, and whether the cursor is on one of them.
    rows: usize,
    cursor: bool,
    /// The cells of the last row that hold text.
    written: usize,
    /// Column, picture and tile.
    tiles: Vec<(usize, u64, u32)>,
}

/// Whether a row ends in a soft wrap.
fn row_wraps(term: &Crosswords<Listener>, row: i32) -> bool {
    let line = term.grid.row(Line(row));
    line.cells().last().is_some_and(|square| square.wrapline())
}

/// The cells of a row xterm.js counts as written (`BufferLine.getTrimmedLength`).
fn row_written(term: &Crosswords<Listener>, row: i32) -> usize {
    let line = term.grid.row(Line(row));
    let cells = line.cells();
    let last = cells.iter().rposition(|square| has_content(*square));
    last.map_or(0, |col| {
        col + 1 + usize::from(cells[col].wide() == Wide::Wide)
    })
}

/// Rows of the screen that go, or blank ones that come, with the rows from there to the last
/// row of the scroll region moving up or down for it.
pub(super) enum Rows {
    Deleted { at: i32, count: usize, last: i32 },
    Inserted { at: i32, count: usize, last: i32 },
}

impl Hooks<'_> {
    fn alternate_screen(&self) -> bool {
        self.term.mode().contains(TermMode::ALT_SCREEN)
    }

    /// Where the first row of the screen is, counted in lines from the terminal's first: it
    /// grows by one with every line that goes into the scrollback or past it, and by nothing
    /// else. A line keeps its number while it is in the buffer.
    fn top(&self) -> u64 {
        self.term.history_size() as u64 + self.term.lines_evicted()
    }

    /// The lines of scrollback the screen that shows keeps.
    fn buffer_limit(&self) -> usize {
        if self.alternate_screen() {
            0
        } else {
            self.marks.scrollback
        }
    }

    /// The first line that is still in the buffer, counted likewise. The engine's extra line
    /// is none of the buffer's.
    fn first_line(&self) -> u64 {
        self.term.lines_evicted() + u64::from(self.term.history_size() > self.buffer_limit())
    }

    /// The column xterm.js has the cursor in, which is past the last one while it waits to
    /// wrap.
    fn cursor_x(&self) -> usize {
        let cursor = &self.term.grid.cursor;
        if cursor.should_wrap {
            cursor.pos.col.0 + 1 + usize::from(self.marks.beyond)
        } else {
            cursor.pos.col.0
        }
    }

    /// Put the cursor in a column as xterm.js counts them.
    pub(super) fn set_x(&mut self, x: usize) {
        let columns = self.term.columns();
        let cursor = &mut self.term.grid.cursor;
        cursor.pos.col = Column(x.min(columns - 1));
        cursor.should_wrap = x >= columns;
        self.marks.beyond = u16::from(x > columns);
        self.marks.careful = true;
    }

    /// The size of the screen in pixels as xterm.js's renderer has it.
    pub(super) fn canvas(&self) -> (f64, f64) {
        self.pictures
            .canvas(self.term.columns(), self.term.screen_lines())
    }

    /// Bring the markers of the pictures up to what happened to the lines since they were
    /// last looked at. Lines that scroll off the first row of the screen need nothing: they
    /// keep their numbers. Where the scroll region ends above the last row, the rows below it
    /// stay on the screen while the buffer grows above them, and what is marked there goes
    /// along; and a picture whose line left the buffer is dropped.
    pub(super) fn sync_pictures(&mut self) {
        let screen = usize::from(self.alternate_screen());
        let top = self.top();
        let (seen, bottom) = self.pictures.seen[screen];
        let rows = self.term.screen_lines() as i32;
        let (first, last) = self.marks.region;
        self.pictures.seen[screen] = (top, (first == 0 && last < rows - 1).then_some(last));
        if self.pictures.specs.is_empty() {
            return;
        }
        let alternate = screen == 1;
        if let Some(bottom) = bottom
            && top > seen
        {
            let below = seen + bottom as u64 + 1;
            for spec in self.pictures.specs.values_mut() {
                if spec.alternate == alternate && spec.marker >= below {
                    spec.marker += top - seen;
                }
            }
        }
        let first = self.first_line();
        let gone: Vec<u64> = self
            .pictures
            .specs
            .iter()
            .filter(|(_, spec)| spec.alternate == alternate && spec.marker < first)
            .map(|(id, _)| *id)
            .collect();
        for id in gone {
            self.pictures.delete(id);
        }
    }

    /// Before rows of the screen are deleted or inserted: where the screen is, for
    /// [`Hooks::rows_moved`]. `None` while there is no picture to look after.
    pub(super) fn rows_move(&mut self) -> Option<u64> {
        if self.pictures.specs.is_empty() {
            return None;
        }
        self.sync_pictures();
        Some(self.top())
    }

    /// After rows were deleted or inserted: the markers follow as xterm.js's do. One on a row
    /// that went is disposed, and its picture with it.
    pub(super) fn rows_moved(&mut self, before: Option<u64>, rows: Rows) {
        let Some(before) = before else {
            return;
        };
        let alternate = self.alternate_screen();
        let now = self.top();
        let mut gone = Vec::new();
        for (id, spec) in &mut self.pictures.specs {
            if spec.alternate != alternate || spec.marker < before {
                continue;
            }
            let row = (spec.marker - before) as i64;
            let moved = match rows {
                Rows::Deleted { at, count, last } => {
                    let (at, last, count) = (i64::from(at), i64::from(last), count as i64);
                    if row < at || row > last {
                        Some(row)
                    } else if row < at + count {
                        None
                    } else {
                        Some(row - count)
                    }
                }
                Rows::Inserted { at, count, last } => {
                    let (at, last, count) = (i64::from(at), i64::from(last), count as i64);
                    if row < at || row > last {
                        Some(row)
                    } else if row > last - count {
                        None
                    } else {
                        Some(row + count)
                    }
                }
            };
            match moved {
                Some(row) => spec.marker = now + row as u64,
                None => gone.push(*id),
            }
        }
        for id in gone {
            self.pictures.delete(id);
        }
        self.pictures.seen[usize::from(alternate)].0 = now;
    }

    /// Rows of the screen were erased whole: what was marked on them is not any more
    /// (`Buffer.clearMarkers`).
    pub(super) fn rows_erased(&mut self, rows: std::ops::Range<i32>) {
        if self.pictures.specs.is_empty() {
            return;
        }
        self.sync_pictures();
        let alternate = self.alternate_screen();
        let top = self.top();
        let gone: Vec<u64> = self
            .pictures
            .specs
            .iter()
            .filter(|(_, spec)| {
                spec.alternate == alternate
                    && spec.marker >= top
                    && rows.contains(&((spec.marker - top) as i32))
            })
            .map(|(id, _)| *id)
            .collect();
        for id in gone {
            self.pictures.delete(id);
        }
    }

    /// ED 0 and ED 1 erase the rows below the cursor's, or above it, as whole rows. Called
    /// before the erase, with the cursor where the program has it.
    pub(super) fn display_erased(&mut self, mode: &ClearMode) {
        if self.pictures.specs.is_empty() {
            return;
        }
        let row = self.term.grid.cursor.pos.row.0;
        match mode {
            ClearMode::Below => self.rows_erased(row + 1..self.term.screen_lines() as i32),
            ClearMode::Above => self.rows_erased(0..row),
            _ => {}
        }
    }

    /// The scroll region is about to change: what its rows did so far is taken in first.
    pub(super) fn region_changes(&mut self) {
        if !self.pictures.specs.is_empty() {
            self.sync_pictures();
        }
    }

    /// Every marker of the screen that shows is gone (`Buffer.clearAllMarkers`).
    pub(super) fn markers_cleared(&mut self) {
        let alternate = self.alternate_screen();
        let gone: Vec<u64> = self
            .pictures
            .specs
            .iter()
            .filter(|(_, spec)| spec.alternate == alternate)
            .map(|(id, _)| *id)
            .collect();
        for id in gone {
            self.pictures.delete(id);
        }
    }

    /// The primary screen is about to be hidden: its tiles are out of reach until it is back,
    /// and are noted here for what writes the pictures down.
    pub(super) fn pictures_hide(&mut self) {
        if !self.pictures.any() {
            return;
        }
        self.sync_pictures();
        self.pictures_noted();
    }

    /// Note the tiles of the primary screen's buffer, which is the one in reach.
    pub(super) fn pictures_noted(&mut self) {
        if self.pictures.any() {
            self.pictures.hidden = buffer_tiles(self.term, self.pictures, self.marks.scrollback);
            self.pictures.hidden_first = self.first_line();
        }
    }

    /// The other screen shows now (`wipeAlternate`): the pictures of the alternate screen
    /// are dropped, whichever way it went.
    pub(super) fn screens_changed(&mut self) {
        if !self.pictures.any() {
            return;
        }
        let gone: Vec<u64> = self
            .pictures
            .specs
            .iter()
            .filter(|(_, spec)| spec.alternate)
            .map(|(id, _)| *id)
            .collect();
        for id in gone {
            self.pictures.delete(id);
        }
        let alternate = self.alternate_screen();
        if !alternate {
            self.pictures.hidden.clear();
        }
        // Nothing scrolled on this screen while the other one showed.
        self.pictures.seen[usize::from(alternate)] = (self.top(), None);
        self.pictures.changed = true;
        self.sync_pictures();
    }

    /// RIS and DECSTR (the addon's `reset`): no picture is kept, and the protocols start
    /// over. The ids go on counting, and the tiles stay in the cells that are not cleared.
    pub(super) fn reset_pictures(&mut self) {
        let pictures = &mut *self.pictures;
        pictures.changed |= pictures.any();
        pictures.specs.clear();
        pictures.options.sixel_palette_limit = SIXEL_PALETTE;
        pictures.sixel.reset(SIXEL_PALETTE);
        pictures.iterm.reset();
        pictures.kitty.reset();
        if !self.alternate_screen() {
            self.pictures.hidden.clear();
        }
        // Sixel pictures scroll the screen again.
        self.term.unset_private_mode(PrivateMode::Unknown(80));
        self.sync_pictures();
    }

    /// Write a tile into a cell (`_writeToCell`). The cell keeps what it holds.
    fn write_tile(&mut self, line: Line, col: usize, id: u64, tile: u32) {
        let grid = &mut self.term.grid;
        let square = grid.row(line).cells()[col];
        if square.is_bg_only() {
            // A cell that is only a colour has no marks: it becomes an empty cell in a
            // style of that colour, which reads the same.
            let background = match square.content_tag() {
                ContentTag::BgPalette => AnsiColor::Indexed(square.bg_palette_index()),
                _ => {
                    let (r, g, b) = square.bg_rgb();
                    AnsiColor::Spec(ColorRgb { r, g, b })
                }
            };
            let cursor = &grid.cursor;
            let pen = (cursor.pending_style, cursor.style_dirty, cursor.template);
            grid.set_template_style(Style {
                bg: background,
                ..Style::default()
            });
            grid.sync_template_style();
            let style = grid.template_style_id();
            let cursor = &mut grid.cursor;
            (cursor.pending_style, cursor.style_dirty, cursor.template) = pen;
            let mut cell = Square::default();
            cell.set_cell_flags(square.cell_flags() - CellFlags::GRAPHEME);
            cell.set_style_id(style);
            let mut row = grid.row_mut(line);
            row[Column(col)] = cell;
            row.header().or_has_styles(true);
        }
        let mut row = grid.row_mut(line);
        let kept: MarkList = if row[Column(col)].has_grapheme() {
            row.marks().get(col).iter().copied().collect()
        } else {
            MarkList::new()
        };
        let mut marks: MarkList = text_marks(&kept).collect();
        marks.extend(tile_marks(id, tile));
        row.marks().set(col, marks);
        row[Column(col)].insert_cell_flag(CellFlags::GRAPHEME);
        if let Some((old, _)) = tile_of(&kept)
            && let Some(spec) = self.pictures.specs.get_mut(&old)
        {
            spec.tiles = spec.tiles.saturating_sub(1);
        }
    }

    /// Put a picture on the screen at the cursor (`ImageStorage.addImage`): a tile in every
    /// cell it covers as far as the row goes, the screen scrolling for its rows, and the
    /// cursor left on its last row. Returns its id in the store.
    pub(super) fn add_picture(&mut self, bitmap: Bitmap, add: Add) -> u64 {
        self.sync_pictures();
        let pixels = bitmap.width as usize * bitmap.height as usize;
        self.pictures.evict_oldest(pixels);
        let cell = self.pictures.cell;
        let columns = add
            .columns
            .unwrap_or_else(|| (f64::from(bitmap.width) / cell.0).ceil() as i64)
            .max(0) as usize;
        let rows = add
            .rows
            .unwrap_or_else(|| (f64::from(bitmap.height) / cell.1).ceil() as i64)
            .max(0) as usize;
        self.pictures.last_id += 1;
        let id = self.pictures.last_id;
        let (term_columns, term_rows) = (self.term.columns(), self.term.screen_lines());
        let origin = (self.cursor_x(), self.term.grid.cursor.pos.row);
        let mut offset = origin.0;
        let mut tiles = 0;
        if !add.scrolling {
            self.term.grid.cursor.pos.row = Line(0);
            self.set_x(0);
            offset = 0;
        }
        for row in 0..rows {
            let line = self.term.grid.cursor.pos.row;
            for col in 0..columns {
                if offset + col >= term_columns {
                    break;
                }
                self.write_tile(line, offset + col, id, (row * columns + col) as u32);
                tiles += 1;
            }
            if add.scrolling {
                if row + 1 < rows {
                    Handler::linefeed(self);
                }
            } else {
                if line.0 + 1 >= term_rows as i32 {
                    break;
                }
                self.term.grid.cursor.pos.row = Line(line.0 + 1);
            }
            self.set_x(offset);
        }
        if add.scrolling {
            // A Sixel picture leaves the cursor under its first column, the others after
            // their last.
            let x = match add.protocol {
                Protocol::Sixel => offset,
                Protocol::Iterm | Protocol::Kitty => (offset + columns).min(term_columns),
            };
            self.set_x(x);
        } else {
            self.term.grid.cursor.pos.row = origin.1;
            self.set_x(origin.0);
        }
        // Pictures none of whose tiles are left.
        let covered: Vec<u64> = self
            .pictures
            .specs
            .iter()
            .filter(|(_, spec)| spec.tiles < 1)
            .map(|(id, _)| *id)
            .collect();
        for id in covered {
            self.pictures.delete(id);
        }
        self.sync_pictures();
        let marker = self.top() + self.term.grid.cursor.pos.row.0.max(0) as u64;
        let alternate = self.alternate_screen();
        if alternate {
            self.evict_on_alternate();
        }
        self.pictures.specs.insert(
            id,
            Spec {
                pixels: Arc::new(bitmap.pixels),
                width: bitmap.width,
                height: bitmap.height,
                columns,
                rows,
                cell,
                tiles,
                marker,
                alternate,
                bottom: add.bottom,
                z: add.z,
                protocol: add.protocol,
                kitty: add.kitty,
            },
        );
        if self.pictures.deleted.len() > DELETED_MOST {
            self.forget_deleted();
        }
        self.pictures.changed = true;
        self.term.mark_fully_damaged();
        id
    }

    /// On the alternate screen, which has no scrollback, a picture is dropped as soon as none
    /// of its tiles is on the screen (`_evictOnAlternate`).
    fn evict_on_alternate(&mut self) {
        for spec in self.pictures.specs.values_mut() {
            if spec.alternate {
                spec.tiles = 0;
            }
        }
        for row in 0..self.term.screen_lines() as i32 {
            let line = self.term.grid.row(Line(row));
            let (cells, marks) = (line.cells(), line.marks());
            if marks.is_empty() {
                continue;
            }
            for col in 0..cells.len() {
                if let Some((id, _)) = tile_at(cells, marks, col)
                    && let Some(spec) = self.pictures.specs.get_mut(&id)
                {
                    spec.tiles += 1;
                }
            }
        }
        let gone: Vec<u64> = self
            .pictures
            .specs
            .iter()
            .filter(|(_, spec)| spec.alternate && spec.tiles == 0)
            .map(|(id, _)| *id)
            .collect();
        for id in gone {
            self.pictures.delete(id);
        }
    }

    /// Forget the deleted pictures no cell names any more.
    fn forget_deleted(&mut self) {
        let mut named = HashSet::new();
        let history = self.term.history_size() as i32;
        for row in -history..self.term.screen_lines() as i32 {
            let line = self.term.grid.row(Line(row));
            let (cells, marks) = (line.cells(), line.marks());
            if marks.is_empty() {
                continue;
            }
            named.extend((0..cells.len()).filter_map(|col| Some(tile_at(cells, marks, col)?.0)));
        }
        for (_, tiles) in &self.pictures.hidden {
            named.extend(tiles.iter().filter_map(|tile| tile.picture));
        }
        self.pictures.deleted.retain(|id| named.contains(id));
    }

    /// Move the cursor down as for a picture of this height that shows nothing
    /// (`advanceCursor`).
    pub(super) fn advance_cursor(&mut self, height: u32) {
        let rows = (f64::from(height) / self.pictures.cell.1).ceil() as u64;
        // Past the screen and the scrollback, more line feeds change nothing.
        let most = (self.term.screen_lines() + self.marks.scrollback + 1) as u64;
        for _ in 1..rows.min(most) {
            Handler::linefeed(self);
        }
    }

    /// Before the screen gets another size: where the pictures' rows are. `None` while
    /// there is no picture.
    pub(super) fn pictures_resize(&mut self, rows: usize) -> Option<Resizing> {
        // The cells of a picture that is gone still hold its tiles.
        if !self.pictures.any() {
            return None;
        }
        self.sync_pictures();
        // Rows leave the top of a shorter alternate screen while the cursor would be below
        // its last row.
        let scrolled = if self.alternate_screen() {
            (i64::from(self.term.grid.cursor.pos.row.0) + 1 - rows as i64).max(0)
        } else {
            0
        };
        Some(Resizing {
            top: self.top(),
            scrolled,
        })
    }

    /// Before the primary screen is rewrapped: take the tiles out of the cells after the
    /// text of each line, see [`Tail`].
    pub(super) fn tiles_detached(&mut self) -> Vec<Tail> {
        if !self.pictures.any() {
            return Vec::new();
        }
        let top = self.top() as i64;
        let history = self.term.history_size() as i32;
        let columns = self.term.columns();
        let cursor = self.term.grid.cursor.pos.row.0;
        let mut tails = Vec::new();
        for row in -history..self.term.screen_lines() as i32 {
            // The rows a line has before its last are full, and go into the rewrap whole.
            if self.term.grid.row(Line(row)).marks().is_empty() || row_wraps(self.term, row) {
                continue;
            }
            let written = row_written(self.term, row);
            let line = self.term.grid.row(Line(row));
            let tiles: Vec<(usize, u64, u32)> = (written..columns)
                .filter_map(|col| {
                    let (id, tile) = tile_at(line.cells(), line.marks(), col)?;
                    Some((col, id, tile))
                })
                .collect();
            if tiles.is_empty() {
                continue;
            }
            let mut first = row;
            while first > -history && row_wraps(self.term, first - 1) {
                first -= 1;
            }
            let mut line = self.term.grid.row_mut(Line(row));
            for (col, ..) in &tiles {
                let kept: MarkList = text_marks(line.marks().get(*col)).collect();
                if kept.is_empty() {
                    let mut flags = line[Column(*col)].cell_flags();
                    flags.remove(CellFlags::GRAPHEME);
                    line[Column(*col)].set_cell_flags(flags);
                }
                line.marks().set(*col, kept);
            }
            tails.push(Tail {
                first: (top + i64::from(first)) as u64,
                rows: (row - first + 1) as usize,
                cursor: (first..=row).contains(&cursor),
                written,
                tiles,
            });
        }
        tails
    }

    /// After the rewrap: the tiles are back in their cells where xterm.js has them still.
    /// A line it did not rewrap keeps them in their columns as far as the screen goes: one
    /// of a single row that fits, and the cursor's (`own`: it is left to the program). Of a
    /// line it rewrapped they are gone, but for those a narrower screen left past the text
    /// of the last row where the line takes no more rows than before.
    pub(super) fn tiles_attached(
        &mut self,
        tails: Vec<Tail>,
        old_columns: usize,
        own: bool,
        lines: Option<&LineMap>,
    ) {
        let Some(lines) = lines else {
            return;
        };
        let top = self.top() as i64;
        let history = self.term.history_size() as i32;
        let (columns, rows) = (self.term.columns(), self.term.screen_lines() as i32);
        for tail in tails {
            let Some(first) = lines.follow(tail.first) else {
                continue;
            };
            let first = first as i64 - top;
            let last = first + tail.rows as i64 - 1;
            if first < i64::from(-history) || last >= i64::from(rows) {
                continue;
            }
            let (first, last) = (first as i32, last as i32);
            let kept = (tail.rows == 1 && (columns > old_columns || tail.written <= columns))
                || (own && tail.cursor);
            let from = if kept {
                0
            } else if columns > old_columns {
                continue;
            } else {
                let mut end = first;
                while end < rows - 1 && row_wraps(self.term, end) {
                    end += 1;
                }
                if end != last {
                    continue;
                }
                // The cell after the text is cleared (`setCell` with the fill cell).
                row_written(self.term, last) + 1
            };
            for (col, id, tile) in tail.tiles {
                let free = (from..columns).contains(&col)
                    && !has_content(self.term.grid.row(Line(last)).cells()[col]);
                if free {
                    self.write_tile(Line(last), col, id, tile);
                }
            }
        }
    }

    /// The screen has another size. The markers follow their lines: on the primary screen
    /// through the rewrap (`lines`, where there was one), on the alternate one up with
    /// the rows that left its top. Then, as the addon's `viewportResize`: a picture that
    /// was cut off at the last column gets the tiles it had no room for, where a wider screen
    /// has room and nothing is written there.
    pub(super) fn pictures_resized(&mut self, before: Option<Resizing>, lines: Option<&LineMap>) {
        let columns = self.term.columns();
        let fitted = std::mem::replace(&mut self.pictures.fitted_columns, columns);
        let Some(before) = before else {
            return;
        };
        let alternate = self.alternate_screen();
        let top = self.top();
        let mut gone = Vec::new();
        for (id, spec) in &mut self.pictures.specs {
            if spec.alternate {
                let row = spec.marker as i64 - before.top as i64 - before.scrolled;
                if !alternate {
                    continue;
                } else if row < 0 {
                    gone.push(*id);
                } else {
                    spec.marker = top + row as u64;
                }
            } else if let Some(lines) = lines {
                // A marker stays on its row of its line: a narrower screen gives the lines
                // above it more rows, and a wider one takes rows away, with the marker
                // where it takes the row it is on (`reflowLargerCreateNewLayout`).
                match lines.follow(spec.marker) {
                    Some(line) => spec.marker = line,
                    None => gone.push(*id),
                }
            }
        }
        for id in gone {
            self.pictures.delete(id);
        }
        // Both screens scroll as a whole again.
        self.pictures.seen[usize::from(alternate)] = (top, None);
        self.pictures.changed = true;
        if self.pictures.specs.is_empty() || fitted >= columns || fitted == 0 {
            return;
        }
        let old = fitted - 1;
        let history = self.term.history_size().min(self.buffer_limit()) as i32;
        for row in -history..self.term.screen_lines() as i32 {
            let line = self.term.grid.row(Line(row));
            let (cells, marks) = (line.cells(), line.marks());
            if marks.is_empty() {
                continue;
            }
            let Some((id, tile)) = tile_at(cells, marks, old) else {
                continue;
            };
            let Some(spec) = self.pictures.specs.get(&id) else {
                continue;
            };
            let per_row = spec.columns.max(1);
            let in_row = tile as usize % per_row;
            if in_row + 1 >= per_row {
                continue;
            }
            let written = cells
                .get(old + 1..columns.min(cells.len()))
                .is_some_and(|right| right.iter().any(|square| has_content(*square)));
            if written {
                continue;
            }
            let end = columns.min(per_row - in_row + old);
            let mut next = tile;
            for col in old + 1..end {
                next += 1;
                self.write_tile(Line(row), col, id, next);
                if let Some(spec) = self.pictures.specs.get_mut(&id) {
                    spec.tiles += 1;
                }
            }
        }
    }

    /// XTSMGRAPHICS (`CSI ? Pi ; Pa ; Pv S`) as the addon answers it: the colours a Sixel
    /// picture can have, which can be set, and the size of the screen in pixels.
    pub(super) fn graphics_attributes(&mut self, params: &[u32]) {
        let &[item, action, ..] = params else {
            return;
        };
        let limit = &mut self.pictures.options.sixel_palette_limit;
        let most = (self.pictures.options.pixel_limit as f64).sqrt().floor();
        let reply = match (item, action) {
            (1, 1) => format!("\x1b[?1;0;{limit}S"),
            (1, 2) => {
                *limit = SIXEL_PALETTE;
                self.pictures.sixel.reset(SIXEL_PALETTE);
                self.pictures.iterm.reset();
                self.pictures.kitty.reset();
                format!("\x1b[?1;0;{SIXEL_PALETTE}S")
            }
            (1, 3) => match params.get(2) {
                Some(colors) if *colors <= SIXEL_PALETTE => {
                    *limit = *colors;
                    format!("\x1b[?1;0;{colors}S")
                }
                _ => "\x1b[?1;2S".into(),
            },
            (1, 4) => format!("\x1b[?1;0;{SIXEL_PALETTE}S"),
            (2, 1) => {
                let (width, height) = self.canvas();
                if width * height < self.pictures.options.pixel_limit as f64 {
                    format!("\x1b[?2;0;{};{}S", js_fixed(width, 0), js_fixed(height, 0))
                } else {
                    format!("\x1b[?2;0;{most};{most}S")
                }
            }
            (2, 4) => format!("\x1b[?2;0;{most};{most}S"),
            (1 | 2, _) => format!("\x1b[?{item};2S"),
            _ => format!("\x1b[?{item};1S"),
        };
        self.listener
            .outbox()
            .replies
            .extend_from_slice(reply.as_bytes());
    }
}

/// The tiles of every line of the buffer that has any, the scrollback first.
fn buffer_tiles(
    term: &Crosswords<Listener>,
    pictures: &Pictures,
    scrollback: usize,
) -> Vec<(usize, Vec<TileData>)> {
    let limit = if term.mode().contains(TermMode::ALT_SCREEN) {
        0
    } else {
        scrollback
    };
    let history = term.history_size().min(limit) as i32;
    let mut lines = Vec::new();
    for row in -history..term.screen_lines() as i32 {
        let line = term.grid.row(Line(row));
        let tiles = pictures.tiles_of(line.cells(), line.marks());
        if !tiles.is_empty() {
            lines.push(((row + history) as usize, tiles));
        }
    }
    lines
}

/// The strings that can carry a picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Sixel,
    Iterm,
    Kitty,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum State {
    /// In no string.
    #[default]
    Closed,
    /// After an ESC. `ended`: it ended a string, whose terminator a `\` after it completes.
    Escape { ended: bool },
    /// After `ESC _`: what the string is for is its first character, after intermediates
    /// if it has any.
    ApcEntry { intermediates: bool },
    /// After `ESC ]`, in the digits of its number.
    OscNumber,
    /// After `ESC P`, in its parameters.
    DcsHeader,
    /// In a string: one of ours, or one that shows nothing and is passed over. An OSC also
    /// ends with BEL.
    Body { kind: Option<Kind>, osc: bool },
    /// After a character that is none a string can begin with, which ends the string where
    /// it stands: the rest of that character's bytes.
    Dropped,
}

/// What a piece of the stream is.
#[derive(Debug, PartialEq, Eq)]
enum Step {
    /// Nothing to do with it.
    Skip,
    /// The engine's.
    Engine,
    /// An ESC the engine is still to get, before what follows.
    Escape,
    /// What was held back while it could have begun a string of ours is the engine's.
    Held,
    Start(Kind),
    Put(Kind),
    End(Kind, bool),
}

/// Tells the strings that carry pictures from the rest of what the stream filter passes on as
/// such, by the rules of xterm.js's parser: a string ends with ST, with BEL where it is an
/// OSC, or with an ESC that begins something else, and CAN or SUB end it with nothing done.
#[derive(Default)]
struct Reader {
    state: State,
    /// The start of a string that may be the engine's after all.
    held: Vec<u8>,
    /// The number of the OSC being read.
    number: u32,
}

/// The most bytes of the start of a string that are held back.
const HELD_MOST: usize = 64;

impl Reader {
    /// How many bytes of `input` the next piece is, and what it is.
    fn next(&mut self, input: &[u8]) -> (usize, Step) {
        let byte = input[0];
        match self.state {
            State::Closed => match memchr::memchr(0x1b, input) {
                Some(0) => {
                    self.state = State::Escape { ended: false };
                    (1, Step::Skip)
                }
                Some(escape) => (escape, Step::Engine),
                None => (input.len(), Step::Engine),
            },
            State::Escape { ended } => {
                self.held.clear();
                self.held.extend_from_slice(&[0x1b, byte]);
                self.number = 0;
                self.state = match byte {
                    b'_' => State::ApcEntry {
                        intermediates: false,
                    },
                    b']' => State::OscNumber,
                    b'P' => State::DcsHeader,
                    b'\\' if ended => State::Closed,
                    0x1b => State::Escape { ended },
                    _ => {
                        self.state = State::Closed;
                        return (0, Step::Escape);
                    }
                };
                (1, Step::Skip)
            }
            State::ApcEntry { intermediates } => {
                let (state, step) = match byte {
                    0x1b => (State::Escape { ended: true }, Step::Skip),
                    0x18 | 0x1a => (State::Closed, Step::Skip),
                    0x00..=0x1f | 0x7f => (self.state, Step::Skip),
                    0x20..=0x2f => (
                        State::ApcEntry {
                            intermediates: true,
                        },
                        Step::Skip,
                    ),
                    b'G' if !intermediates => (
                        State::Body {
                            kind: Some(Kind::Kitty),
                            osc: false,
                        },
                        Step::Start(Kind::Kitty),
                    ),
                    // Another program's string: xterm.js has nothing that reads it.
                    0x30..=0x7e => (
                        State::Body {
                            kind: None,
                            osc: false,
                        },
                        Step::Skip,
                    ),
                    0x80.. => (State::Dropped, Step::Skip),
                };
                self.state = state;
                (1, step)
            }
            State::OscNumber => {
                let ours = self.number == 1337;
                let body = |kind| State::Body { kind, osc: true };
                match byte {
                    b'0'..=b'9' => {
                        let digit = u32::from(byte - b'0');
                        self.number = self.number.saturating_mul(10).saturating_add(digit);
                        if self.held.len() < HELD_MOST {
                            self.held.push(byte);
                        }
                        (1, Step::Skip)
                    }
                    b';' if ours => {
                        self.state = body(Some(Kind::Iterm));
                        (1, Step::Start(Kind::Iterm))
                    }
                    // A string that ends with its number has nothing in it, and ends as one
                    // that has.
                    0x07 | 0x18 | 0x1a | 0x1b if ours => {
                        self.state = body(Some(Kind::Iterm));
                        (0, Step::Start(Kind::Iterm))
                    }
                    0x00..=0x1f if ours => (1, Step::Skip),
                    // A number with something else after it is no sequence at all.
                    _ if ours => {
                        self.state = body(None);
                        (1, Step::Skip)
                    }
                    _ => {
                        self.state = State::Closed;
                        (0, Step::Held)
                    }
                }
            }
            State::DcsHeader => match byte {
                b'0'..=b'9' | b';' | b':' => {
                    // What is past all sense is not kept, and the string is read on.
                    if self.held.len() < HELD_MOST {
                        self.held.push(byte);
                    }
                    (1, Step::Skip)
                }
                b'q' => {
                    self.state = State::Body {
                        kind: Some(Kind::Sixel),
                        osc: false,
                    };
                    (1, Step::Start(Kind::Sixel))
                }
                0x00..=0x17 | 0x19 | 0x1c..=0x1f | 0x7f => (1, Step::Skip),
                // Not Sixel: the engine's, from its introducer on.
                _ => {
                    self.state = State::Closed;
                    (0, Step::Held)
                }
            },
            State::Body { kind, osc } => {
                let end = input
                    .iter()
                    .position(|byte| matches!(byte, 0x1b | 0x18 | 0x1a) || (osc && *byte == 0x07));
                match end {
                    Some(0) => {
                        self.state = match byte {
                            0x1b => State::Escape { ended: true },
                            _ => State::Closed,
                        };
                        let step = match kind {
                            Some(kind) => Step::End(kind, !matches!(byte, 0x18 | 0x1a)),
                            None => Step::Skip,
                        };
                        (1, step)
                    }
                    end => (
                        end.unwrap_or(input.len()),
                        kind.map_or(Step::Skip, Step::Put),
                    ),
                }
            }
            State::Dropped => {
                if byte & 0xc0 == 0x80 {
                    (1, Step::Skip)
                } else {
                    self.state = State::Closed;
                    (0, Step::Skip)
                }
            }
        }
    }

    /// The second parameter of the Sixel string whose start is held, which says what the
    /// pixels a picture leaves out are.
    fn sixel_background(&self) -> u32 {
        self.held[2..]
            .split(|byte| *byte == b';')
            .nth(1)
            .map(|param| {
                param
                    .iter()
                    .take_while(|byte| byte.is_ascii_digit())
                    .fold(0u32, |value, digit| {
                        value
                            .saturating_mul(10)
                            .saturating_add(u32::from(digit - b'0'))
                    })
            })
            .unwrap_or(0)
    }
}

impl Core {
    /// What the stream filter passed on as a string that can carry a picture, in the pieces it
    /// came in. What is no such string after all goes to the engine as any output does.
    pub fn picture_bytes(&mut self, bytes: &[u8], colors: &Colors<'_>) {
        let mut rest = bytes;
        while !rest.is_empty() {
            let (taken, step) = self.pictures.reader.next(rest);
            let (piece, after) = rest.split_at(taken);
            rest = after;
            match step {
                Step::Skip => {}
                Step::Engine => self.process(piece),
                Step::Escape => self.process(b"\x1b"),
                Step::Held => {
                    let held = std::mem::take(&mut self.pictures.reader.held);
                    self.process(&held);
                }
                Step::Start(Kind::Kitty) => self.hooks().kitty_start(),
                Step::Start(Kind::Iterm) => self.hooks().iterm_start(),
                Step::Start(Kind::Sixel) => {
                    let background = self.pictures.reader.sixel_background();
                    self.hooks().sixel_start(background, colors);
                }
                // What xterm.js's parser hands a string of each kind: all of a DCS, of an
                // APC what prints and the controls from BS to CR, of an OSC what is no
                // control.
                Step::Put(Kind::Sixel) => {
                    let from = piece.iter().position(|byte| *byte != 0x7f);
                    if let Some(from) = from {
                        self.hooks().sixel_put(&piece[from..]);
                    }
                }
                Step::Put(Kind::Kitty) => {
                    let dropped = |byte: &u8| matches!(byte, 0x00..=0x07 | 0x0e..=0x1f | 0x7f);
                    for run in piece.split(dropped).filter(|run| !run.is_empty()) {
                        self.hooks().kitty_put(run);
                    }
                }
                Step::Put(Kind::Iterm) => {
                    for run in piece
                        .split(|byte| *byte < 0x20)
                        .filter(|run| !run.is_empty())
                    {
                        self.hooks().iterm_put(run);
                    }
                }
                Step::End(Kind::Kitty, success) => self.hooks().kitty_end(success),
                Step::End(Kind::Iterm, success) => self.hooks().iterm_end(success),
                Step::End(Kind::Sixel, success) => self.hooks().sixel_end(success),
            }
        }
    }

    /// XTSMGRAPHICS, with the parameters as they came.
    pub fn graphics_attributes(&mut self, params: &[u32]) {
        self.hooks().graphics_attributes(params);
    }

    /// The first line of the buffer a picture is in, counted from the terminal's first.
    fn first_line_of(&self, spec: &Spec) -> u64 {
        if spec.alternate == self.is_alt_screen() {
            self.lines_trimmed()
        } else {
            self.pictures.hidden_first
        }
    }

    /// The pictures that are shown, the oldest first.
    pub fn pictures(&self) -> Vec<PictureData> {
        let pictures = &self.pictures;
        pictures
            .specs
            .iter()
            .map(|(id, spec)| pictures.data(*id, spec, self.first_line_of(spec)))
            .collect()
    }

    pub fn picture(&self, id: u64) -> Option<PictureData> {
        let spec = self.pictures.specs.get(&id)?;
        Some(self.pictures.data(id, spec, self.first_line_of(spec)))
    }

    /// Whether any cell can show a picture: none does before the first picture came.
    pub fn has_pictures(&self) -> bool {
        self.pictures.any()
    }

    /// The tiles in the cells of a buffer line.
    pub fn picture_tiles(&self, line: usize) -> Vec<TileData> {
        if !self.pictures.any() {
            return Vec::new();
        }
        let Some(line) = self.line(line) else {
            return Vec::new();
        };
        let row = self.term.grid.row(line);
        self.pictures.tiles_of(row.cells(), row.marks())
    }

    /// The buffer lines that have tiles, with them.
    pub fn picture_lines(&self) -> Vec<(usize, Vec<TileData>)> {
        if !self.pictures.any() {
            return Vec::new();
        }
        buffer_tiles(&self.term, &self.pictures, self.scrollback_limit)
    }

    /// The same for the primary screen's buffer while the alternate screen shows.
    pub fn hidden_picture_lines(&self) -> &[(usize, Vec<TileData>)] {
        &self.pictures.hidden
    }

    /// The pictures kitty's protocol was sent and keeps.
    pub fn kitty_pictures(&self) -> Vec<KittyData> {
        let stored = self.pictures.kitty.stored();
        stored
            .into_iter()
            .map(|(id, image, shown)| KittyData {
                id,
                format: image.format,
                width: image.width,
                height: image.height,
                bytes: image.data.len(),
                compression: image.compression.clone(),
                shown,
            })
            .collect()
    }

    /// Pixels the stored pictures hold.
    pub fn stored_image_pixels(&self) -> usize {
        self.pictures.stored_pixels()
    }

    /// The most pixels the pictures hold together: the oldest are dropped until the rest fit.
    pub fn enforce_image_limit(&mut self, limit: usize) {
        if limit != self.pictures.room {
            self.pictures.set_room(limit);
            self.changed_all = true;
            self.generation += 1;
        }
    }

    /// The pixels of the display for one of the pixels the cell size is counted in.
    pub fn set_pixel_ratio(&mut self, ratio: f64) {
        if ratio.is_finite() && ratio > 0.0 {
            self.pictures.scale = ratio;
        }
    }

    /// The size of the screen in pixels as xterm.js's renderer has it, whole ones.
    pub fn canvas_size(&self) -> (f64, f64) {
        self.pictures
            .canvas(self.term.columns(), self.term.screen_lines())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// xterm.js cuts no line of its alternate screen: what is right of a narrower screen is
    /// still in its cells when the screen gets wider again, a picture's tiles too, and the
    /// addon's `viewportResize` writes over them. `_writeToCell` takes a tile off the picture
    /// it writes over, so the picture counts as many tiles as before. Into cells that hold
    /// none, as on the primary screen, whose lines are cut, the tiles are counted anew.
    #[test]
    fn tiles_a_wider_screen_finds_in_their_cells_are_not_counted_again() {
        let mut core = Core::new(12, 3, 10, (8.0, 18.0));
        let palette = |_: u8| [0; 3];
        let colors = Colors {
            foreground: [255; 3],
            background: [0; 3],
            palette: &palette,
        };
        core.process(b"\x1b[?1049h");
        // 48 by 12 pixels: six cells of one row.
        core.picture_bytes(b"\x1bPq#0;2;100;0;0#0!48~-#0!48~\x1b\\", &colors);
        let counted = |core: &Core| core.picture(1).map(|picture| picture.tiles);
        assert_eq!(counted(&core), Some(6));
        let mut wider = |core: &mut Core| {
            // The screen was four columns wide, as the pictures knew it.
            core.pictures.fitted_columns = 4;
            let before = core.hooks().pictures_resize(3);
            core.hooks().pictures_resized(before, None);
            core.picture_tiles(0).len()
        };
        assert_eq!(wider(&mut core), 6);
        assert_eq!(counted(&core), Some(6));
        // The cells right of the fourth column are erased: nothing takes the tiles off the
        // picture, and the two that are written again count.
        core.process(b"\x1b[1;5H\x1b[K");
        assert_eq!(core.picture_tiles(0).len(), 4);
        assert_eq!(wider(&mut core), 6);
        assert_eq!(counted(&core), Some(8));
    }

    #[test]
    fn a_tile_is_four_marks_and_reads_back() {
        for (id, tile) in [
            (1, 0),
            (7, 12),
            (1 << 35, (1 << 24) - 1),
            (123_456_789, 4095),
        ] {
            let marks = tile_marks(id, tile);
            assert!(marks.iter().all(|c| is_tile(*c)));
            assert_eq!(tile_of(&marks), Some((id, tile)));
        }
        // Marks that are text stay text beside a tile, on either side of it.
        let mut marks = vec!['\u{301}'];
        marks.extend(tile_marks(3, 5));
        marks.push('\u{308}');
        assert_eq!(tile_of(&marks), Some((3, 5)));
        assert_eq!(text_marks(&marks).collect::<String>(), "\u{301}\u{308}");
        assert_eq!(tile_of(&['\u{301}']), None);
    }

    #[test]
    fn fixed_digits_round_a_half_up_as_javascript_does() {
        assert_eq!(js_fixed(2.5, 0), "3");
        assert_eq!(js_fixed(0.5, 0), "1");
        assert_eq!(js_fixed(1.25, 3), "1.250");
        assert_eq!(js_fixed(0.0625, 3), "0.063");
        assert_eq!(js_fixed(18.4, 3), "18.400");
        assert_eq!(js_fixed(9.9996, 3), "10.000");
        assert_eq!(js_fixed(160.0, 0), "160");
        assert_eq!(js_fixed(-0.0001, 3), "0.000");
        assert_eq!(js_number(7.0), "7");
        assert_eq!(js_number(f64::NAN), "NaN");
    }

    #[test]
    fn a_picture_is_cut_and_set_down_inside_its_bounds() {
        let bitmap = Bitmap {
            width: 2,
            height: 2,
            pixels: (0..16).collect(),
        };
        assert_eq!(
            bitmap.cropped(1, 0, 1, 2).pixels,
            [4, 5, 6, 7, 12, 13, 14, 15]
        );
        let padded = bitmap.padded(1, 1, 2, 2);
        assert_eq!(&padded.pixels[..12], [0; 12]);
        assert_eq!(&padded.pixels[12..], [0, 1, 2, 3]);
    }

    fn steps(reader: &mut Reader, input: &[u8]) -> Vec<(Vec<u8>, Step)> {
        let mut rest = input;
        let mut out = Vec::new();
        while !rest.is_empty() {
            let (taken, step) = reader.next(rest);
            let (piece, after) = rest.split_at(taken);
            rest = after;
            match step {
                Step::Skip => {}
                // What was held back is the piece.
                Step::Held => out.push((std::mem::take(&mut reader.held), step)),
                step => out.push((piece.to_vec(), step)),
            }
        }
        out
    }

    #[test]
    fn the_reader_tells_the_strings_apart() {
        let mut reader = Reader::default();
        assert_eq!(
            steps(&mut reader, b"\x1b_Ga=q;AAAA\x1b\\"),
            [
                (b"G".to_vec(), Step::Start(Kind::Kitty)),
                (b"a=q;AAAA".to_vec(), Step::Put(Kind::Kitty)),
                (b"\x1b".to_vec(), Step::End(Kind::Kitty, true)),
            ]
        );
        assert_eq!(reader.state, State::Closed);
        // In pieces, ended by BEL, and cancelled.
        assert_eq!(steps(&mut reader, b"\x1b]13"), []);
        assert_eq!(
            steps(&mut reader, b"37;File=:\x07"),
            [
                (b";".to_vec(), Step::Start(Kind::Iterm)),
                (b"File=:".to_vec(), Step::Put(Kind::Iterm)),
                (b"\x07".to_vec(), Step::End(Kind::Iterm, true)),
            ]
        );
        assert_eq!(
            steps(&mut reader, b"\x1bP0;1q~~\x18"),
            [
                (b"q".to_vec(), Step::Start(Kind::Sixel)),
                (b"~~".to_vec(), Step::Put(Kind::Sixel)),
                (b"\x18".to_vec(), Step::End(Kind::Sixel, false)),
            ]
        );
        assert_eq!(reader.sixel_background(), 1);
    }

    #[test]
    fn what_is_no_picture_goes_to_the_engine() {
        let mut reader = Reader::default();
        // A DCS that is not Sixel, with its introducer.
        assert_eq!(
            steps(&mut reader, b"\x1bP=1s\x1b\\"),
            [
                (b"\x1bP".to_vec(), Step::Held),
                (b"=1s".to_vec(), Step::Engine),
                (b"".to_vec(), Step::Escape),
                (b"\\".to_vec(), Step::Engine),
            ]
        );
        // An ESC that ends a string begins what follows it.
        assert_eq!(
            steps(&mut reader, b"\x1b_Gi=1\x1b[mx"),
            [
                (b"G".to_vec(), Step::Start(Kind::Kitty)),
                (b"i=1".to_vec(), Step::Put(Kind::Kitty)),
                (b"\x1b".to_vec(), Step::End(Kind::Kitty, true)),
                (b"".to_vec(), Step::Escape),
                (b"[mx".to_vec(), Step::Engine),
            ]
        );
        // Another program's APC is passed over to its end.
        assert_eq!(
            steps(&mut reader, b"\x1b_25a1;x\x1b\\y"),
            [(b"y".to_vec(), Step::Engine)]
        );
    }
}
