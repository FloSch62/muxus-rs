//! Sixel pictures, read as the image addon of xterm.js reads them: by the decoder of the
//! `sixel` library (jerch/node-sixel, MIT), which the addon ships compiled to WebAssembly. What
//! the decoder does with every byte is followed here from that compiled code, its odd corners
//! with it, as a picture's size comes out of them: which bytes decide between a picture with
//! a size of its own and one as large as what is drawn, what a number in the wrong place
//! does, and that the palette and the numbers of a colour command stay from one picture to
//! the next. `hack/term-oracle-sixel.mjs` runs the compiled decoder itself, and the tests here
//! hold what it gives.

use rio_vt::crosswords::Mode as TermMode;
use rio_vt::crosswords::style::StyleFlags;

use super::{Add, Bitmap, Colors, Protocol};
use crate::engine::hooks::Hooks;
use crate::engine::plain_color;
use crate::style::CellColor;

/// The decoder's widest row, with the four pixels it keeps before the first.
const MAX_WIDTH: i32 = 16384;
const PAD: i32 = 4;
/// The pixels of a row of a band.
const ROW: usize = (MAX_WIDTH - PAD) as usize;
/// The decoder takes its input in pieces of this many bytes.
const CHUNK: usize = 16384;
const PALETTE: usize = 4096;
/// The colour a picture draws in before it chooses one.
const WHITE: u32 = 0xFFFF_FFFF;
/// A browser's canvas is no higher or wider than this; a larger one stays empty.
const CANVAS_SIDE: u32 = 32767;

/// A colour as the decoder keeps it: the bytes red, green, blue and how opaque, the first
/// lowest.
fn opaque([r, g, b]: [u8; 3]) -> u32 {
    u32::from_le_bytes([r, g, b, 0xff])
}

/// The palette a terminal starts with: the 256 colours of xterm, the first sixteen replaced
/// by those of a VT340.
fn default_palette() -> Vec<u32> {
    const VT340: [[u8; 3]; 16] = [
        [0, 0, 0],
        [20, 20, 80],
        [80, 13, 13],
        [20, 80, 20],
        [80, 20, 80],
        [20, 80, 80],
        [80, 80, 20],
        [53, 53, 53],
        [26, 26, 26],
        [33, 33, 60],
        [60, 26, 26],
        [33, 60, 33],
        [60, 33, 60],
        [33, 60, 60],
        [60, 60, 33],
        [80, 80, 80],
    ];
    let mut palette = vec![0; PALETTE];
    for (entry, percent) in palette.iter_mut().zip(VT340) {
        *entry = opaque(percent.map(|part| (f64::from(part) / 100.0 * 255.0).round() as u8));
    }
    const STEPS: [u8; 6] = [0, 95, 135, 175, 215, 255];
    for index in 0..216 {
        let rgb = [STEPS[index / 36], STEPS[index / 6 % 6], STEPS[index % 6]];
        palette[16 + index] = opaque(rgb);
    }
    for index in 0..24 {
        let grey = 8 + 10 * index as u8;
        palette[232 + index] = opaque([grey; 3]);
    }
    palette
}

/// A colour from red, green and blue in hundredths. Numbers out of range are not held back:
/// they come out as the decoder's arithmetic makes them.
fn rgb(r: i32, g: i32, b: i32) -> u32 {
    let part = |value: i32| value.wrapping_mul(255).wrapping_add(50) / 100;
    (part(r) | part(g).wrapping_shl(8) | part(b).wrapping_shl(16)) as u32 | 0xFF00_0000
}

/// A colour from hue (in degrees, blue at 0), lightness and saturation, in the decoder's
/// single-precision arithmetic.
fn hls(h: i32, l: i32, s: i32) -> u32 {
    if s == 0 {
        let grey = l.wrapping_mul(255).wrapping_add(50) / 100;
        return (grey.wrapping_shl(8) | grey | grey.wrapping_shl(16)) as u32 | 0xFF00_0000;
    }
    let saturation = s as f32 / 100.0;
    let hue = h.wrapping_add(240) as f32 / 360.0;
    let lightness = l as f32 / 100.0;
    let upper = if lightness < 0.5 {
        lightness * (saturation + 1.0)
    } else {
        saturation + lightness * (1.0 - saturation)
    };
    let lower = (lightness + lightness) - upper;
    let part = |at: f32| -> u32 {
        let value = if at < 0.166_666_67 {
            lower + ((upper - lower) * 6.0) * at
        } else if at < 0.5 {
            upper
        } else if !(at < 0.666_666_7) {
            lower
        } else {
            lower + (upper - lower) * ((at * -6.0) + 4.0)
        };
        let scaled = value * 255.0 + 0.5;
        if scaled < 4_294_967_296.0 && scaled >= 0.0 {
            scaled as u32
        } else {
            0
        }
    };
    let turned = |at: f32| {
        if at < 0.0 {
            at + 1.0
        } else if at > 1.0 {
            at + -1.0
        } else {
            at
        }
    };
    let red = part(turned(hue + 0.333_333_34));
    let green = part(turned(hue));
    let blue = part(turned(hue + -0.333_333_34));
    green.wrapping_shl(8) | blue.wrapping_shl(16) | red | 0xFF00_0000
}

/// What the decoder found a picture to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Nothing yet: the bytes so far draw nothing.
    Undecided,
    /// As wide and as high as what is drawn.
    Grown,
    /// The size its raster attributes give, and what is drawn outside it left out.
    Sized,
}

/// Where the decoder is between two bytes of a picture's commands.
const PLAIN: u8 = 0;
const REPEAT: u8 = b'!';
const RASTER: u8 = b'"';
const COLOR: u8 = b'#';

/// The decoder. One serves a terminal for all its pictures.
struct Decoder {
    palette: Vec<u32>,
    /// The numbers of the command being read, which stay when a command gives fewer.
    params: [i32; 8],
    count: usize,
    /// The colours a picture can name; a number past them wraps around.
    limit: u32,
    fill: u32,
    color: u32,
    /// The pixel the next sixel goes to, counted from the padding on: 4 is the first.
    cursor: i32,
    /// The farthest the cursor was in this band.
    most: i32,
    /// The rows of the band that have a pixel set.
    bits: u32,
    state: u8,
    mode: Mode,
    /// The width of a sized picture with the padding, and its height.
    sized: (i32, i32),
    /// The band being drawn: six rows.
    band: Vec<u32>,
    /// The pixels of each row of the band that hold the fill colour or what was drawn.
    filled: usize,
    /// The rows of the finished bands: each band at its own width while the picture grows,
    /// the whole picture where it has a size.
    canvas: Vec<u32>,
    widths: Vec<usize>,
    /// The rows a sized picture has from its finished bands.
    rows: usize,
    /// The most pixels of a picture.
    pixel_limit: usize,
    /// The decoder gave up on the picture.
    failed: bool,
}

impl Decoder {
    fn new(pixel_limit: usize) -> Self {
        Self {
            palette: default_palette(),
            params: [0; 8],
            count: 1,
            limit: PALETTE as u32,
            fill: 0,
            color: WHITE,
            cursor: PAD,
            most: PAD,
            bits: 0,
            state: PLAIN,
            mode: Mode::Undecided,
            sized: (0, 0),
            band: Vec::new(),
            filled: 0,
            canvas: Vec::new(),
            widths: Vec::new(),
            rows: 0,
            pixel_limit,
            failed: false,
        }
    }

    /// Start a picture. The palette stays, and so do the numbers after the first.
    fn init(&mut self, fill: u32, limit: u32) {
        self.cursor = PAD;
        self.color = WHITE;
        self.count = 1;
        self.params[0] = 0;
        self.mode = Mode::Undecided;
        self.state = PLAIN;
        self.bits = 0;
        self.sized = (0, 0);
        self.limit = limit.min(PALETTE as u32);
        self.fill = fill;
        self.failed = false;
        self.canvas = Vec::new();
        self.widths.clear();
        self.rows = 0;
    }

    /// As the terminal starts out.
    fn reset(&mut self, limit: u32) {
        self.palette = default_palette();
        self.init(0, limit);
    }

    fn decode(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(CHUNK) {
            if self.failed {
                return;
            }
            if self.mode == Mode::Undecided {
                self.undecided(chunk);
            } else {
                self.run(chunk);
            }
        }
    }

    fn add_param(&mut self) {
        if self.count <= 7 {
            self.params[self.count] = 0;
            self.count += 1;
        }
    }

    fn digit(&mut self, code: u8) {
        let param = &mut self.params[self.count - 1];
        *param = param.wrapping_mul(10).wrapping_add(i32::from(code) - 48);
    }

    /// Before the first byte that draws or moves: only raster attributes are read, and what
    /// follows them decides what the picture is. The decoder then reads the piece it is in
    /// once more from its start, as commands.
    fn undecided(&mut self, chunk: &[u8]) {
        // The commands that draw nothing themselves, as they are or with the eighth bit.
        let moves =
            |byte: u8| matches!(byte, b'!' | b'#' | b'$' | b'-' | 0xa1 | 0xa3 | 0xa4 | 0xad);
        let draws = |code: u8| (63..=126).contains(&code);
        let mut decided = None;
        for &byte in chunk {
            let code = byte & 127;
            if self.state != RASTER {
                if code == RASTER {
                    self.count = 1;
                    self.params[0] = 0;
                    self.state = RASTER;
                } else if draws(code) || moves(byte) {
                    decided = Some(Mode::Grown);
                    break;
                }
            } else if code.is_ascii_digit() {
                self.digit(code);
            } else if code == b';' {
                self.add_param();
            } else if self.count == 4 {
                decided = Some(Mode::Sized);
                break;
            } else if draws(code) || moves(byte) {
                decided = Some(Mode::Grown);
                break;
            }
        }
        let Some(mode) = decided else {
            return;
        };
        self.mode = mode;
        self.state = PLAIN;
        if self.band.is_empty() {
            self.band = vec![0; ROW * 6];
        }
        self.filled = 0;
        if mode == Mode::Sized {
            self.sized = (
                self.params[2].min(MAX_WIDTH).wrapping_add(PAD),
                self.params[3],
            );
            let (width, height) = self.size();
            if width > 0 && width * height > self.pixel_limit as i64 {
                self.failed = true;
                return;
            }
            if width > 0 && height > 0 {
                self.canvas = vec![self.fill; (width * height) as usize];
            }
        } else {
            self.most = PAD;
            self.bits = 0;
        }
        self.run(chunk);
    }

    /// Fill the rows of the band up to a pixel, where they are not yet.
    fn fill_to(&mut self, end: usize) {
        let end = end.min(ROW);
        if end > self.filled {
            for row in 0..6 {
                self.band[row * ROW + self.filled..row * ROW + end].fill(self.fill);
            }
            self.filled = end;
        }
    }

    /// Draw a sixel a number of times from where the cursor is.
    fn draw(&mut self, cursor: i32, count: i32, sixel: u32) {
        // The pixels before the first are the decoder's own.
        let start = cursor.max(PAD);
        let end = cursor + count;
        if end <= start {
            return;
        }
        let (start, end) = ((start - PAD) as usize, (end - PAD) as usize);
        self.fill_to(end);
        for row in 0..6 {
            if sixel >> row & 1 == 1 {
                self.band[row * ROW + start..row * ROW + end].fill(self.color);
            }
        }
    }

    /// The palette entry a number names.
    fn entry(&self, number: i32) -> Option<usize> {
        let number = number as u32;
        if number < self.limit {
            Some(number as usize)
        } else {
            number.checked_rem(self.limit).map(|entry| entry as usize)
        }
    }

    /// A colour command is complete: define the colour where it says how, and draw in it.
    /// False where the decoder breaks down.
    fn choose(&mut self) -> bool {
        let Some(entry) = self.entry(self.params[0]) else {
            return false;
        };
        if self.count > 1 {
            let [_, system, a, b, c, ..] = self.params;
            if self.count == 5 && system == 1 {
                if a >= 361 {
                    return true;
                }
            } else if a > 100 || b > 100 || c > 100 {
                return true;
            }
            match system {
                1 => self.palette[entry] = hls(a, b, c),
                2 => self.palette[entry] = rgb(a, b, c),
                system if system < 0 => return false,
                _ => {}
            }
        }
        self.color = self.palette[entry];
        true
    }

    /// The commands of a picture.
    fn run(&mut self, chunk: &[u8]) {
        let sized = self.mode == Mode::Sized;
        // Past the end the decoder reads a byte that is no command.
        let code_at = |at: usize| chunk.get(at).map_or(127, |byte| byte & 127);
        let mut at = 0;
        let mut state = self.state;
        let mut cursor = self.cursor;
        while at < chunk.len() {
            let mut before = state;
            let mut code = code_at(at);
            at += 1;
            if code.is_ascii_digit() {
                loop {
                    self.digit(code);
                    code = code_at(at);
                    at += 1;
                    if !code.is_ascii_digit() {
                        break;
                    }
                }
            }
            let mut sixel = u32::from(code).wrapping_sub(63);
            if sixel <= 63 {
                let mut single = true;
                match before {
                    PLAIN => {}
                    REPEAT => {
                        let repeat = match self.params[0] {
                            0 => 1,
                            repeat => repeat,
                        };
                        let next = repeat.wrapping_add(cursor);
                        if sixel != 0 && cursor as u32 <= 16383 {
                            let count = if next as u32 > 16383 {
                                MAX_WIDTH - cursor
                            } else {
                                repeat
                            };
                            if count < 0 {
                                // The decoder writes past its memory here.
                                self.failed = true;
                                return;
                            }
                            self.draw(cursor, count, sixel);
                        }
                        self.bits |= sixel;
                        cursor = next;
                        code = code_at(at);
                        at += 1;
                        sixel = u32::from(code).wrapping_sub(63);
                        single = sixel <= 63;
                    }
                    _ => {
                        if !self.choose() {
                            self.failed = true;
                            return;
                        }
                    }
                }
                if single {
                    loop {
                        if cursor as u32 <= 16383 {
                            self.draw(cursor, 1, sixel);
                        }
                        cursor = cursor.wrapping_add(1);
                        self.bits |= sixel;
                        code = code_at(at);
                        at += 1;
                        sixel = u32::from(code).wrapping_sub(63);
                        if sixel > 63 {
                            break;
                        }
                    }
                }
                // What ends a run of sixels is read as a command only.
                before = PLAIN;
                if code & 125 == 33 {
                    self.count = 1;
                    self.params[0] = 0;
                    state = code;
                    continue;
                }
            } else if code & 125 == 33 {
                if before == COLOR && !self.choose() {
                    self.failed = true;
                    return;
                }
                self.count = 1;
                self.params[0] = 0;
                state = code;
                continue;
            }
            state = before;
            match code {
                b'$' => {
                    if !sized {
                        self.most = self.most.max(cursor).min(MAX_WIDTH);
                    }
                    cursor = PAD;
                }
                b'-' => {
                    let width = if sized {
                        self.sized.0 - PAD
                    } else {
                        self.most.max(cursor).min(MAX_WIDTH) - PAD
                    };
                    if !self.band_done(width) {
                        self.failed = true;
                        return;
                    }
                    cursor = PAD;
                }
                b';' => self.add_param(),
                _ => {}
            }
        }
        self.state = state;
        self.cursor = cursor;
    }

    /// A band is complete: its rows go to the picture. False where the picture has more
    /// pixels than a picture may.
    fn band_done(&mut self, width: i32) -> bool {
        if self.mode == Mode::Sized {
            let (wide, high) = self.size();
            if wide > 0 && high > 0 {
                self.copy_band(wide as usize, high as usize);
            }
        } else {
            let width = width.max(0) as usize;
            if self.canvas.len() + width * 6 > self.pixel_limit {
                return false;
            }
            self.fill_to(width);
            for row in 0..6 {
                self.canvas
                    .extend_from_slice(&self.band[row * ROW..row * ROW + width]);
            }
            self.widths.push(width);
            self.most = PAD;
            self.bits = 0;
        }
        self.filled = 0;
        true
    }

    /// The rows of the band a sized picture still has room for.
    fn copy_band(&mut self, wide: usize, high: usize) {
        let shown = wide.min(ROW);
        self.fill_to(shown);
        for row in 0..6 {
            if self.rows >= high {
                break;
            }
            let target = self.rows * wide;
            self.canvas[target..target + shown]
                .copy_from_slice(&self.band[row * ROW..row * ROW + shown]);
            self.rows += 1;
        }
    }

    /// The width and height of a sized picture as they were given. A width below nothing is
    /// one the decoder cannot make a picture of.
    fn size(&self) -> (i64, i64) {
        let width = match self.sized.0 as u32 {
            0 => 0,
            padded => i64::from(padded) - i64::from(PAD),
        };
        (width, i64::from(self.sized.1 as u32))
    }

    /// The width the band being drawn has so far.
    fn band_width(&self) -> usize {
        (self.most.max(self.cursor).min(MAX_WIDTH) - PAD) as usize
    }

    /// The rows of the band being drawn down to the last that has a pixel set.
    fn band_height(&self) -> usize {
        (32 - (self.bits & 63).leading_zeros()) as usize
    }

    /// The width and the height of the picture so far.
    fn dimensions(&self) -> (i64, i64) {
        match self.mode {
            Mode::Undecided => (0, 0),
            Mode::Sized => self.size(),
            Mode::Grown => {
                let band = self.band_width();
                let width = self.widths.iter().copied().max().unwrap_or(0).max(band);
                let mut height = self.widths.len() * 6;
                if band > 0 {
                    height += self.band_height();
                }
                (width as i64, height as i64)
            }
        }
    }

    /// The picture, where there is one; and its height where there is none.
    fn finish(&mut self) -> Result<Bitmap, u32> {
        let (width, height) = self.dimensions();
        if width == 0 || height == 0 {
            return Err(height.min(i64::from(u32::MAX)) as u32);
        }
        if width < 0 || self.failed {
            return Err(0);
        }
        let (width, height) = (width as usize, height as usize);
        let canvas = match self.mode {
            Mode::Sized => {
                self.copy_band(width, height);
                std::mem::take(&mut self.canvas)
            }
            _ => {
                let band = self.band_width();
                // Where every band is as wide as the last, the decoder puts that one with
                // the others, and gives up where it has no room for it.
                let even = band > 0
                    && !self.widths.is_empty()
                    && self.widths.iter().all(|wide| *wide == band);
                if even && self.canvas.len() + band * 6 > self.pixel_limit {
                    return Err(0);
                }
                self.fill_to(band);
                let mut canvas = vec![self.fill; width * height];
                let mut source = 0;
                let mut row = 0;
                for wide in &self.widths {
                    for _ in 0..6 {
                        canvas[row * width..row * width + wide]
                            .copy_from_slice(&self.canvas[source..source + wide]);
                        source += wide;
                        row += 1;
                    }
                }
                for line in 0..height - row {
                    let target = (row + line) * width;
                    canvas[target..target + band]
                        .copy_from_slice(&self.band[line * ROW..line * ROW + band]);
                }
                self.canvas = Vec::new();
                canvas
            }
        };
        let mut pixels = Vec::with_capacity(canvas.len() * 4);
        for pixel in canvas {
            pixels.extend_from_slice(&pixel.to_le_bytes());
        }
        Ok(Bitmap {
            width: width as u32,
            height: height as u32,
            pixels,
        })
    }
}

/// The bytes of a stream as the characters xterm.js reads from them, each cut to its low
/// eight bits as the decoder gets it. What is no UTF-8 is left out.
#[derive(Default)]
struct Characters {
    /// The start of a character the last piece ended in.
    partial: Vec<u8>,
}

impl Characters {
    fn read(&mut self, input: &[u8], out: &mut Vec<u8>) {
        let joined;
        let mut bytes = input;
        if !self.partial.is_empty() {
            let mut all = std::mem::take(&mut self.partial);
            all.extend_from_slice(input);
            joined = all;
            bytes = &joined;
        }
        let mut at = 0;
        while at < bytes.len() {
            let first = bytes[at];
            if first < 0x80 {
                let run = bytes[at..]
                    .iter()
                    .position(|byte| *byte >= 0x80)
                    .unwrap_or(bytes.len() - at);
                out.extend_from_slice(&bytes[at..at + run]);
                at += run;
                continue;
            }
            let (length, mut code) = match first {
                0xc0..=0xdf => (2, u32::from(first & 0x1f)),
                0xe0..=0xef => (3, u32::from(first & 0x0f)),
                0xf0..=0xf7 => (4, u32::from(first & 0x07)),
                _ => {
                    at += 1;
                    continue;
                }
            };
            let mut next = at + 1;
            let mut whole = true;
            while next < at + length {
                let Some(&byte) = bytes.get(next) else {
                    self.partial = bytes[at..].to_vec();
                    return;
                };
                if byte & 0xc0 != 0x80 {
                    whole = false;
                    break;
                }
                code = code << 6 | u32::from(byte & 0x3f);
                next += 1;
            }
            at = next;
            let valid = match length {
                2 => code >= 0x80,
                3 => code >= 0x800 && !(0xd800..=0xdfff).contains(&code) && code != 0xfeff,
                _ => (0x1_0000..=0x10_ffff).contains(&code),
            };
            if whole && valid {
                out.push(code as u8);
            }
        }
    }
}

/// What reads the Sixel strings of a terminal (the addon's `SixelHandler`).
#[derive(Default)]
pub(super) struct Sixel {
    decoder: Option<Box<Decoder>>,
    characters: Characters,
    /// The characters of the string so far.
    size: usize,
    aborted: bool,
}

impl Sixel {
    pub fn new() -> Self {
        Self::default()
    }

    /// The palette as it starts out, with a number of colours.
    pub fn reset(&mut self, limit: u32) {
        if let Some(decoder) = &mut self.decoder {
            decoder.reset(limit);
        }
    }
}

impl Hooks<'_> {
    /// A Sixel string begins. `background` is its second parameter: with 1 the pixels a
    /// picture leaves out stay clear, else they take the pen's background.
    pub(super) fn sixel_start(&mut self, background: u32, colors: &Colors<'_>) {
        let fill = if background == 1 {
            0
        } else {
            // The colour under the text as it is drawn: the foreground where the pen is
            // inverse.
            let pen = self.term.grid.template_style();
            let (color, default) = if pen.flags.contains(StyleFlags::INVERSE) {
                (pen.fg, colors.foreground)
            } else {
                (pen.bg, colors.background)
            };
            opaque(match plain_color(color) {
                CellColor::Default => default,
                CellColor::Palette(index) => (colors.palette)(index),
                CellColor::Rgb(r, g, b) => [r, g, b],
            })
        };
        let limit = self.pictures.options.sixel_palette_limit;
        let pixel_limit = self.pictures.options.pixel_limit;
        let sixel = &mut self.pictures.sixel;
        sixel.size = 0;
        sixel.aborted = false;
        sixel.characters = Characters::default();
        sixel
            .decoder
            .get_or_insert_with(|| Box::new(Decoder::new(pixel_limit)))
            .init(fill, limit);
    }

    pub(super) fn sixel_put(&mut self, bytes: &[u8]) {
        let most = self.pictures.options.sixel_size_limit;
        let sixel = &mut self.pictures.sixel;
        let Some(decoder) = &mut sixel.decoder else {
            return;
        };
        if sixel.aborted {
            return;
        }
        let mut characters = Vec::with_capacity(bytes.len());
        sixel.characters.read(bytes, &mut characters);
        sixel.size += characters.len();
        if sixel.size > most {
            sixel.aborted = true;
            return;
        }
        decoder.decode(&characters);
        sixel.aborted = decoder.failed;
    }

    /// The string ended: its picture goes on the screen at the cursor, which is left under
    /// the picture's first column. One that was cut off shows nothing.
    pub(super) fn sixel_end(&mut self, success: bool) {
        let sixel = &mut self.pictures.sixel;
        let Some(decoder) = &mut sixel.decoder else {
            return;
        };
        if sixel.aborted || !success {
            return;
        }
        // Mode 80 has a picture start in the first cell of the screen and scroll nothing.
        let scrolling = !self.term.mode().contains(TermMode::SIXEL_DISPLAY);
        match decoder.finish() {
            Ok(mut bitmap) => {
                if bitmap.width > CANVAS_SIDE || bitmap.height > CANVAS_SIDE {
                    bitmap.pixels.fill(0);
                }
                self.add_picture(
                    bitmap,
                    Add {
                        scrolling,
                        bottom: false,
                        z: 0.0,
                        columns: None,
                        rows: None,
                        protocol: Protocol::Sixel,
                        kitty: None,
                    },
                );
            }
            // A picture with a height and no width takes its rows all the same.
            Err(height) => {
                if height > 0 && scrolling {
                    self.advance_cursor(height);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One decoder for a row of pictures, as a terminal has: each as its size and its pixels
    /// in hexadecimal, as `hack/term-oracle-sixel.mjs` prints them.
    fn pictures(fill: u32, limit: u32, payloads: &[&[u8]]) -> Vec<String> {
        let mut decoder = Decoder::new(16_777_216);
        payloads
            .iter()
            .map(|payload| {
                decoder.init(fill, limit);
                decoder.decode(payload);
                if decoder.failed {
                    return "failed".to_owned();
                }
                let (width, height) = decoder.dimensions();
                match decoder.finish() {
                    Ok(bitmap) => {
                        let hex: String = bitmap
                            .pixels
                            .iter()
                            .map(|byte| format!("{byte:02x}"))
                            .collect();
                        format!("{width}x{height} {hex}")
                    }
                    Err(_) => format!("{width}x{height} "),
                }
            })
            .collect()
    }

    fn sizes(payloads: &[&[u8]]) -> Vec<String> {
        pictures(0, 4096, payloads)
            .into_iter()
            .map(|picture| picture.split(' ').next().unwrap_or_default().to_owned())
            .collect()
    }

    #[test]
    fn a_picture_is_as_large_as_what_is_drawn() {
        assert_eq!(
            sizes(&[
                b"~~~~-~~~~",
                b"!4~-!4@",
                b"",
                b"--",
                b"!3?",
                b"@",
                b"!100000~",
                b"!2$~",
                b"!3#1~",
            ]),
            [
                "4x12", "4x7", "0x0", "0x12", "3x0", "1x1", "16380x6", "2x6", "1x6"
            ]
        );
    }

    #[test]
    fn raster_attributes_give_the_size_when_they_are_four_numbers_before_anything_else() {
        assert_eq!(
            sizes(&[
                b"\"1;1;10;10!4~",
                b"\"1;1;3;3!10~-!10~",
                b"\"1;1;20000;2~",
                b"\"1;1;0;5~",
                b"\"1;1;5;5;9~",
                b"!2\"1;1;5;5~",
                b"#1\"1;1;5;5~",
            ]),
            ["10x10", "3x3", "16384x2", "0x5", "1x6", "21x6", "1x6"]
        );
    }

    #[test]
    fn pixels_left_out_take_the_fill_colour() {
        let fill = u32::from_le_bytes([0xaa, 0, 0, 0xff]);
        assert_eq!(
            pictures(fill, 4096, &[b"@-@", b"\"1;1;2;2@"]),
            [
                format!("1x7 ffffffff{}ffffffff", "aa0000ff".repeat(5)),
                format!("2x2 ffffffff{}", "aa0000ff".repeat(3)),
            ]
        );
    }

    #[test]
    fn colours_are_defined_selected_and_kept() {
        assert_eq!(
            pictures(
                0,
                4096,
                &[
                    b"#1;2;100;0;0@",
                    // The palette stays from one picture to the next.
                    b"#1@",
                    // Out of range: neither defined nor selected.
                    b"#2;2;200;0;0@",
                    // A system that is none selects only.
                    b"#1;3;10;20;30@",
                    // The numbers a command leaves out are those of the one before.
                    b"#3;2;10@",
                    b"#3@",
                    b"#1;1;120;50;100@",
                    b"#1;1;0;50;100@",
                    b"#1;1;240;50;100@",
                    b"#1;1;90;30;60@",
                    b"#1;1;360;50;50@",
                    b"#1;1;0;101;0@",
                    b"#0@#4097@",
                ]
            ),
            [
                "1x1 ff0000ff",
                "1x1 ff0000ff",
                "1x1 ffffffff",
                "1x1 ff0000ff",
                "1x1 1a334dff",
                "1x1 1a334dff",
                "1x1 ff0000ff",
                "1x1 0000ffff",
                "1x1 00ff00ff",
                "1x1 7a1f4cff",
                "1x1 4040bfff",
                "1x1 020303ff",
                "2x1 000000ff020303ff",
            ]
        );
    }

    #[test]
    fn a_colour_past_the_limit_wraps_around() {
        assert_eq!(
            pictures(0, 256, &[b"#1;2;0;100;0@", b"#257@"]),
            ["1x1 00ff00ff", "1x1 00ff00ff"]
        );
    }

    #[test]
    fn the_palette_starts_as_a_vt340_and_xterm() {
        let palette = default_palette();
        assert_eq!(palette[1], opaque([51, 51, 204]));
        assert_eq!(palette[7], opaque([135, 135, 135]));
        assert_eq!(palette[16], opaque([0, 0, 0]));
        assert_eq!(palette[196], opaque([255, 0, 0]));
        assert_eq!(palette[255], opaque([238, 238, 238]));
        assert_eq!(palette[256], 0);
    }

    #[test]
    fn a_picture_past_the_pixel_limit_fails() {
        let mut decoder = Decoder::new(1000);
        decoder.init(0, 4096);
        decoder.decode(b"\"1;1;100;11~");
        assert!(decoder.failed);
        decoder.init(0, 4096);
        decoder.decode(b"!100~-!100~-");
        assert!(decoder.failed);
        decoder.init(0, 4096);
        decoder.decode(b"!100~-!60~-");
        assert!(!decoder.failed);
    }

    #[test]
    fn bytes_are_read_as_characters_cut_to_eight_bits() {
        let mut characters = Characters::default();
        let mut out = Vec::new();
        // U+00E9, U+017E, a lone continuation byte, a lead byte with nothing after it.
        characters.read(b"a\xc3\xa9\xc5\xbe\x80\xc3b", &mut out);
        assert_eq!(out, b"a\xe9\x7eb");
        // A character in two pieces.
        out.clear();
        characters.read(b"\xe2\x82", &mut out);
        assert_eq!(out, b"");
        characters.read(b"\xacz", &mut out);
        assert_eq!(out, b"\xacz");
    }
}
