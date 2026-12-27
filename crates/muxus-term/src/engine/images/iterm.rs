//! iTerm2's inline images (OSC 1337) as the image addon reads them (`IIPHandler.ts`,
//! `IIPHeaderParser.ts`, `IIPMetrics.ts`): `File=` with its keys and the picture in base64,
//! the same in parts (`MultipartFile=`, `FilePart=`, `FileEnd`), and `ReportCellSize`. The
//! reader is strict the way the addon's is: a key it knows with a value it cannot read, a
//! picture that is not inline, or data that is no base64 or no picture, and nothing is shown.

use super::base64::Decoder;
use super::{Add, Bitmap, Protocol, decode_as, js_fixed, scaled};
use crate::engine::hooks::Hooks;

/// The most characters of a key or a value.
const FIELD_MOST: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    File,
    MultipartFile,
    FilePart,
    FileEnd,
    ReportCellSize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Start,
    Abort,
    Key,
    Value,
    End,
}

/// What the header of a sequence says. A key the header does not have keeps what the addon
/// starts from: any size, the proportions kept, not inline.
#[derive(Debug, Clone, PartialEq)]
struct Header {
    kind: Option<Kind>,
    width: String,
    height: String,
    preserve: f64,
    inline: f64,
}

impl Default for Header {
    fn default() -> Self {
        Self {
            kind: None,
            width: "auto".into(),
            height: "auto".into(),
            preserve: 1.0,
            inline: 0.0,
        }
    }
}

/// What a piece of the sequence was to the header.
#[derive(Debug, PartialEq, Eq)]
enum Parsed {
    Abort,
    /// The header goes on.
    More,
    /// The header ended, and the data starts at this byte of the piece.
    Data(usize),
}

struct HeaderParser {
    state: State,
    buffer: Vec<u8>,
    key: String,
    kind: Option<Kind>,
    width: Option<String>,
    height: Option<String>,
    preserve: Option<f64>,
    inline: Option<f64>,
}

/// Digits only.
fn to_int(text: &[u8]) -> Option<f64> {
    let mut value = 0.0;
    for &byte in text {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value * 10.0 + f64::from(byte - b'0');
    }
    Some(value)
}

/// `auto`, or digits with `px` or `%` or nothing after them.
fn to_size(text: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(text).ok()?;
    let digits = text
        .strip_suffix("px")
        .or_else(|| text.strip_suffix('%'))
        .unwrap_or(text);
    let sized = !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit());
    (text == "auto" || sized).then(|| text.to_owned())
}

/// Whether the browser's `atob` takes it: the name of a file, which is not used otherwise.
fn is_base64(text: &[u8]) -> bool {
    let mut text: Vec<u8> = text
        .iter()
        .copied()
        .filter(|byte| !matches!(byte, b' ' | b'\t' | b'\n' | 0x0c | b'\r'))
        .collect();
    if text.len().is_multiple_of(4) {
        for _ in 0..2 {
            if text.last() == Some(&b'=') {
                text.pop();
            }
        }
    }
    text.len() % 4 != 1
        && text
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/'))
}

impl HeaderParser {
    fn new() -> Self {
        Self {
            state: State::Start,
            buffer: Vec::new(),
            key: String::new(),
            kind: None,
            width: None,
            height: None,
            preserve: None,
            inline: None,
        }
    }

    fn abort(&mut self) -> Parsed {
        self.kind = None;
        self.state = State::Abort;
        Parsed::Abort
    }

    fn store_key(&mut self) -> bool {
        if self.buffer.is_empty() {
            return false;
        }
        self.key = String::from_utf8_lossy(&self.buffer).into_owned();
        true
    }

    /// The value of the key read last, which stays the key until another one is read.
    fn store_value(&mut self) -> bool {
        let value = self.buffer.as_slice();
        match self.key.as_str() {
            "" => return false,
            "inline" => match to_int(value) {
                Some(number) => self.inline = Some(number),
                None => return false,
            },
            "preserveAspectRatio" => match to_int(value) {
                Some(number) => self.preserve = Some(number),
                None => return false,
            },
            "size" => return to_int(value).is_some(),
            "name" => return is_base64(value),
            "width" => match to_size(value) {
                Some(size) => self.width = Some(size),
                None => return false,
            },
            "height" => match to_size(value) {
                Some(size) => self.height = Some(size),
                None => return false,
            },
            _ => {}
        }
        true
    }

    fn push(&mut self, byte: u8) -> bool {
        if self.buffer.len() >= FIELD_MOST {
            return false;
        }
        self.buffer.push(byte);
        true
    }

    fn parse(&mut self, data: &[u8]) -> Parsed {
        if matches!(self.state, State::Abort | State::End) {
            return Parsed::Abort;
        }
        if self.state == State::Start && self.buffer.len() > 14 {
            return Parsed::Abort;
        }
        for (index, &byte) in data.iter().enumerate() {
            match byte {
                b';' => {
                    if !self.store_value() {
                        return self.abort();
                    }
                    self.state = State::Key;
                    self.buffer.clear();
                }
                b'=' => match self.state {
                    State::Start => {
                        // What follows `File` in the name is not looked at, unless the name
                        // is as long as `FilePart`.
                        if self.buffer.first() == Some(&b'F') {
                            if !self.buffer.starts_with(b"File") {
                                return self.abort();
                            }
                            self.kind = Some(Kind::File);
                            if self.buffer.len() == b"FilePart".len() {
                                if self.buffer != b"FilePart" {
                                    return self.abort();
                                }
                                self.kind = Some(Kind::FilePart);
                                self.state = State::End;
                                return Parsed::Data(index + 1);
                            }
                        } else if self.buffer.first() == Some(&b'M') {
                            if !self.buffer.starts_with(b"MultipartFile") {
                                return self.abort();
                            }
                            self.kind = Some(Kind::MultipartFile);
                        } else {
                            return self.abort();
                        }
                        self.state = State::Key;
                        self.buffer.clear();
                    }
                    State::Key => {
                        if !self.store_key() {
                            return self.abort();
                        }
                        self.state = State::Value;
                        self.buffer.clear();
                    }
                    _ => {
                        if !self.push(byte) {
                            return self.abort();
                        }
                    }
                },
                b':' => {
                    if self.state == State::Value && !self.store_value() {
                        return self.abort();
                    }
                    self.state = State::End;
                    return Parsed::Data(index + 1);
                }
                _ => {
                    if !self.push(byte) {
                        return self.abort();
                    }
                }
            }
        }
        Parsed::More
    }

    /// The sequence ended inside its header. False when that is no sequence.
    fn end(&mut self) -> bool {
        match self.state {
            State::Start if self.buffer == b"FileEnd" => self.kind = Some(Kind::FileEnd),
            State::Start if self.buffer == b"ReportCellSize" => {
                self.kind = Some(Kind::ReportCellSize)
            }
            State::End => return true,
            State::Value if self.kind == Some(Kind::MultipartFile) => {
                if !self.store_value() {
                    self.abort();
                    return false;
                }
            }
            _ => {
                self.abort();
                return false;
            }
        }
        self.state = State::End;
        true
    }

    fn header(&self) -> Header {
        let default = Header::default();
        Header {
            kind: self.kind,
            width: self.width.clone().unwrap_or(default.width),
            height: self.height.clone().unwrap_or(default.height),
            preserve: self.preserve.unwrap_or(default.preserve),
            inline: self.inline.unwrap_or(default.inline),
        }
    }
}

pub(super) struct Iterm {
    aborted: bool,
    parser: HeaderParser,
    header: Header,
    /// The decoder while it takes data.
    decoder: Option<Decoder>,
    multipart: bool,
    abort_multipart: bool,
    /// The most encoded bytes of one picture.
    most: usize,
}

impl Iterm {
    /// `size_limit` is the addon's `iipSizeLimit`, in bytes of a picture.
    pub fn new(size_limit: usize) -> Self {
        Self {
            aborted: false,
            parser: HeaderParser::new(),
            header: Header::default(),
            decoder: None,
            multipart: false,
            abort_multipart: false,
            most: (size_limit * 4).div_ceil(3),
        }
    }

    /// The addon's reset, on RIS and DECSTR: a picture in parts goes on after it.
    pub fn reset(&mut self) {
        self.parser = HeaderParser::new();
        self.release();
    }

    /// What the decoder holds is dropped; it still takes data if it did.
    fn release(&mut self) {
        if self.decoder.is_some() {
            self.decoder = Some(Decoder::new(self.most));
        }
    }

    fn feed(&mut self, data: &[u8]) -> bool {
        match &mut self.decoder {
            Some(decoder) => decoder.put(data).is_ok(),
            None => false,
        }
    }
}

/// The kind of picture a file is, by how it starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Mime {
    Png,
    Jpeg,
    Gif,
    Qoi,
    Webp,
    Avif,
}

/// The kind and the size a file says it has (`imageType`).
pub(super) fn image_type(d: &[u8]) -> Option<(Mime, u32, u32)> {
    if d.len() < 32 {
        return None;
    }
    let word =
        |index: usize| u32::from_le_bytes([d[index], d[index + 1], d[index + 2], d[index + 3]]);
    let big =
        |index: usize| u32::from_be_bytes([d[index], d[index + 1], d[index + 2], d[index + 3]]);
    let little16 = |index: usize| u32::from(d[index]) | u32::from(d[index + 1]) << 8;
    if word(0) == 0x474E_5089 && word(4) == 0x0A1A_0A0D && word(12) == 0x5244_4849 {
        return Some((Mime::Png, big(16), big(20)));
    }
    if d[..3] == [0xff, 0xd8, 0xff] {
        let (width, height) = jpeg_size(d);
        return Some((Mime::Jpeg, width, height));
    }
    if word(0) == 0x3846_4947 && matches!(d[4], 0x37 | 0x39) && d[5] == 0x61 {
        return Some((Mime::Gif, little16(6), little16(8)));
    }
    if word(0) == 0x6669_6F71 {
        return Some((Mime::Qoi, big(4), big(8)));
    }
    if word(0) == 0x4646_4952 && word(8) == 0x5042_4557 && word(12) & 0xFF_FFFF == 0x38_5056 {
        let little24 = |index: usize| little16(index) | u32::from(d[index + 2]) << 16;
        return match d[15] {
            b'X' => Some((Mime::Webp, little24(24) + 1, little24(27) + 1)),
            b'L' if d[20] == 0x2f => {
                let size = word(21);
                Some((Mime::Webp, (size & 0x3FFF) + 1, (size >> 14 & 0x3FFF) + 1))
            }
            b' ' if d[23..26] == [0x9d, 0x01, 0x2a] => {
                Some((Mime::Webp, little16(26) & 0x3FFF, little16(28) & 0x3FFF))
            }
            _ => None,
        };
    }
    if word(4) == 0x7079_7466 && matches!(word(8), 0x6669_7661 | 0x7369_7661) {
        let limit = (d.len() - 16).min(1024);
        let at = (8..limit).find(|&index| d[index..index + 4] == *b"ispe")?;
        let (width, height) = (big(at + 8), big(at + 12));
        return (width > 0 && height > 0).then_some((Mime::Avif, width, height));
    }
    None
}

fn jpeg_size(d: &[u8]) -> (u32, u32) {
    let at = |index: usize| u32::from(d.get(index).copied().unwrap_or(0));
    let mut index = 4;
    let mut length = at(index) << 8 | at(index + 1);
    loop {
        index += length as usize;
        if index >= d.len() || d[index] != 0xff {
            return (0, 0);
        }
        if matches!(at(index + 1), 0xC0 | 0xC2) {
            return if index + 8 < d.len() {
                (
                    at(index + 7) << 8 | at(index + 8),
                    at(index + 5) << 8 | at(index + 6),
                )
            } else {
                (0, 0)
            };
        }
        index += 2;
        length = at(index) << 8 | at(index + 1);
    }
}

/// QOI, "the quite OK image format", which the addon decodes itself.
fn decode_qoi(d: &[u8]) -> Option<Bitmap> {
    if d.len() < 14 || &d[..4] != b"qoif" {
        return None;
    }
    let width = u32::from_be_bytes([d[4], d[5], d[6], d[7]]);
    let height = u32::from_be_bytes([d[8], d[9], d[10], d[11]]);
    let total = (width as usize).checked_mul(height as usize)?;
    let mut pixels = Vec::with_capacity(total.checked_mul(4)?);
    let mut seen = [[0u8; 4]; 64];
    let mut pixel = [0u8, 0, 0, 255];
    let mut run = 0;
    let mut at = 14;
    for _ in 0..total {
        if run > 0 {
            run -= 1;
        } else if let Some(&byte) = d.get(at) {
            at += 1;
            let next = |offset: usize| d.get(at + offset).copied().unwrap_or(0);
            match byte {
                0xfe => {
                    pixel = [next(0), next(1), next(2), pixel[3]];
                    at += 3;
                }
                0xff => {
                    pixel = [next(0), next(1), next(2), next(3)];
                    at += 4;
                }
                _ => match byte >> 6 {
                    0 => pixel = seen[usize::from(byte)],
                    1 => {
                        for (channel, shift) in [(0, 4), (1, 2), (2, 0)] {
                            pixel[channel] = pixel[channel]
                                .wrapping_add(byte >> shift & 3)
                                .wrapping_sub(2);
                        }
                    }
                    2 => {
                        let second = next(0);
                        at += 1;
                        let green = (byte & 0x3f).wrapping_sub(32);
                        pixel[0] = pixel[0]
                            .wrapping_add(green)
                            .wrapping_add(second >> 4)
                            .wrapping_sub(8);
                        pixel[1] = pixel[1].wrapping_add(green);
                        pixel[2] = pixel[2]
                            .wrapping_add(green)
                            .wrapping_add(second & 0xf)
                            .wrapping_sub(8);
                    }
                    _ => run = byte & 0x3f,
                },
            }
            let hash = usize::from(pixel[0]) * 3
                + usize::from(pixel[1]) * 5
                + usize::from(pixel[2]) * 7
                + usize::from(pixel[3]) * 11;
            seen[hash % 64] = pixel;
        }
        pixels.extend_from_slice(&pixel);
    }
    Some(Bitmap {
        width,
        height,
        pixels,
    })
}

/// A size of the header in pixels: `auto` is none, and a bare number counts cells.
fn dimension(size: &str, total: f64, cell: f64) -> f64 {
    let number = |digits: &str| digits.parse::<f64>().unwrap_or(0.0);
    if size == "auto" {
        0.0
    } else if let Some(percent) = size.strip_suffix('%') {
        number(percent) * total / 100.0
    } else if let Some(pixels) = size.strip_suffix("px") {
        number(pixels)
    } else {
        number(size) * cell
    }
}

impl Hooks<'_> {
    /// A sequence starts: what follows `OSC 1337 ;`.
    pub(super) fn iterm_start(&mut self) {
        let iterm = &mut self.pictures.iterm;
        iterm.aborted = false;
        iterm.parser = HeaderParser::new();
    }

    pub(super) fn iterm_put(&mut self, data: &[u8]) {
        let iterm = &mut self.pictures.iterm;
        if iterm.aborted {
            return;
        }
        if iterm.parser.state == State::End {
            if !iterm.feed(data) {
                iterm.release();
                iterm.aborted = true;
            }
            return;
        }
        let start = match iterm.parser.parse(data) {
            Parsed::Abort => {
                iterm.aborted = true;
                return;
            }
            Parsed::More => return,
            Parsed::Data(start) => start,
        };
        if iterm.parser.kind == Some(Kind::File) {
            if iterm.multipart {
                iterm.multipart = false;
                iterm.abort_multipart = false;
            }
            iterm.header = iterm.parser.header();
            if iterm.header.inline == 0.0 {
                iterm.aborted = true;
                return;
            }
            iterm.decoder = Some(Decoder::new(iterm.most));
        } else if iterm.abort_multipart {
            iterm.aborted = true;
            return;
        }
        if !iterm.feed(&data[start..]) {
            iterm.release();
            iterm.aborted = true;
            if iterm.multipart {
                iterm.abort_multipart = true;
            }
        }
    }

    pub(super) fn iterm_end(&mut self, success: bool) {
        let iterm = &mut self.pictures.iterm;
        if iterm.aborted {
            return;
        }
        if iterm.parser.state != State::End && !iterm.parser.end() {
            return;
        }
        match iterm.parser.kind {
            Some(Kind::FilePart) => return,
            Some(Kind::ReportCellSize) => return self.report_cell_size(),
            Some(Kind::MultipartFile) => {
                iterm.header = iterm.parser.header();
                iterm.multipart = true;
                iterm.abort_multipart = false;
                iterm.decoder = Some(Decoder::new(iterm.most));
                return;
            }
            Some(Kind::FileEnd) => {
                if !iterm.multipart {
                    return;
                }
                iterm.multipart = false;
                if iterm.abort_multipart || iterm.header.kind != Some(Kind::MultipartFile) {
                    return;
                }
            }
            Some(Kind::File) | None => {}
        }
        if !success {
            return iterm.release();
        }
        let Some(Ok(data)) = iterm.decoder.take().map(Decoder::end) else {
            return;
        };
        let header = iterm.header.clone();
        let limit = self.pictures.options.pixel_limit as f64;
        let fits =
            |width: f64, height: f64| width != 0.0 && height != 0.0 && width * height < limit;
        let Some((mime, width, height)) = image_type(&data) else {
            return;
        };
        if !fits(f64::from(width), f64::from(height)) {
            return;
        }
        let (wide, high) = self.iterm_size(&header, f64::from(width), f64::from(height));
        let (wide, high) = (wide.floor(), high.floor());
        if !fits(wide, high) {
            return;
        }
        let decoded = match mime {
            Mime::Qoi => decode_qoi(&data),
            // No decoder for it is at hand: the browser has one.
            Mime::Avif => None,
            Mime::Png | Mime::Jpeg | Mime::Gif | Mime::Webp => decode_as(&data, mime),
        };
        let Some(mut bitmap) = decoded else {
            return;
        };
        let (wide, high) = (wide as u32, high as u32);
        if (bitmap.width, bitmap.height) != (wide, high) {
            bitmap = scaled(&bitmap, wide, high);
        }
        self.add_picture(
            bitmap,
            Add {
                scrolling: true,
                bottom: false,
                z: 0.0,
                columns: None,
                rows: None,
                protocol: Protocol::Iterm,
                kitty: None,
            },
        );
    }

    /// The size a picture is shown at (`IIPHandler._resize`).
    fn iterm_size(&self, header: &Header, width: f64, height: f64) -> (f64, f64) {
        let (cell_width, cell_height) = self.pictures.cell;
        let (canvas_width, canvas_height) = self.canvas();
        let wide = dimension(&header.width, canvas_width, cell_width);
        let high = dimension(&header.height, canvas_height, cell_height);
        if wide == 0.0 && high == 0.0 {
            // As it is, or as much smaller as it takes to fit the width of the screen and
            // its height less a row.
            let factor = (canvas_width / width).min((canvas_height - cell_height) / height);
            return if factor < 1.0 {
                (width * factor, height * factor)
            } else {
                (width, height)
            };
        }
        if wide == 0.0 {
            (width * high / height, high)
        } else if header.preserve != 0.0 || high == 0.0 {
            (wide, height * wide / width)
        } else {
            (wide, high)
        }
    }

    fn report_cell_size(&mut self) {
        let (canvas_width, canvas_height) = self.canvas();
        let width = canvas_width / self.term.columns() as f64;
        let height = canvas_height / self.term.screen_lines() as f64;
        let report = format!(
            "\x1b]1337;ReportCellSize={};{};{}\x1b\\",
            js_fixed(height, 3),
            js_fixed(width, 3),
            js_fixed(self.pictures.scale, 3)
        );
        self.listener
            .outbox()
            .replies
            .extend_from_slice(report.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(text: &str) -> (Parsed, HeaderParser) {
        let mut parser = HeaderParser::new();
        let result = parser.parse(text.as_bytes());
        (result, parser)
    }

    #[test]
    fn a_header_is_keys_and_values_up_to_the_colon() {
        let (result, parser) =
            parsed("File=inline=1;width=3;height=50%;preserveAspectRatio=0:AAAA");
        assert_eq!(result, Parsed::Data(55));
        let header = parser.header();
        assert_eq!(header.kind, Some(Kind::File));
        assert_eq!(
            (header.width.as_str(), header.height.as_str()),
            ("3", "50%")
        );
        assert_eq!((header.preserve, header.inline), (0.0, 1.0));
    }

    #[test]
    fn a_header_in_pieces_is_the_same_header() {
        let mut parser = HeaderParser::new();
        assert_eq!(parser.parse(b"File=inl"), Parsed::More);
        assert_eq!(parser.parse(b"ine=1;wid"), Parsed::More);
        assert_eq!(parser.parse(b"th=7px:"), Parsed::Data(7));
        assert_eq!(parser.header().width, "7px");
        assert_eq!(parser.header().inline, 1.0);
    }

    #[test]
    fn a_value_the_addon_cannot_read_ends_the_sequence() {
        for header in [
            "File=inline=yes:",
            "File=width=3em:",
            "File=width=:",
            "File=name=***:",
            "File=inline=1;=3:",
            "Fill=inline=1:",
            "Other=1:",
            ";",
        ] {
            assert_eq!(parsed(header).0, Parsed::Abort, "{header}");
        }
        // A key it does not know is passed over, and so is a value without a key name it has.
        assert_eq!(parsed("File=inline=1;foo=bar:").0, Parsed::Data(22));
        assert_eq!(parsed("File=name=YQ==;inline=1:").0, Parsed::Data(24));
    }

    #[test]
    fn the_other_sequences_are_told_by_their_names() {
        assert_eq!(parsed("FilePart=AAAA").0, Parsed::Data(9));
        let (_, mut parser) = parsed("FileEnd");
        assert!(parser.end());
        assert_eq!(parser.kind, Some(Kind::FileEnd));
        let (_, mut parser) = parsed("ReportCellSize");
        assert!(parser.end());
        assert_eq!(parser.kind, Some(Kind::ReportCellSize));
        let (_, mut parser) = parsed("MultipartFile=inline=1;size=4");
        assert!(parser.end());
        assert_eq!(parser.kind, Some(Kind::MultipartFile));
        // A file needs its colon.
        let (_, mut parser) = parsed("File=inline=1");
        assert!(!parser.end());
    }

    #[test]
    fn sizes_count_cells_pixels_or_parts_of_the_screen() {
        assert_eq!(dimension("auto", 160.0, 8.0), 0.0);
        assert_eq!(dimension("3", 160.0, 8.0), 24.0);
        assert_eq!(dimension("30px", 160.0, 8.0), 30.0);
        assert_eq!(dimension("50%", 160.0, 8.0), 80.0);
    }

    #[test]
    fn a_file_is_known_by_how_it_starts() {
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13];
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&[0, 0, 0, 16, 0, 0, 0, 9]);
        png.resize(40, 0);
        assert_eq!(image_type(&png), Some((Mime::Png, 16, 9)));
        let mut gif = b"GIF89a".to_vec();
        gif.extend_from_slice(&[5, 0, 7, 0]);
        gif.resize(40, 0);
        assert_eq!(image_type(&gif), Some((Mime::Gif, 5, 7)));
        let mut qoi = b"qoif".to_vec();
        qoi.extend_from_slice(&[0, 0, 0, 2, 0, 0, 0, 3]);
        qoi.resize(40, 0);
        assert_eq!(image_type(&qoi), Some((Mime::Qoi, 2, 3)));
        assert_eq!(image_type(&[0; 40]), None);
        assert_eq!(image_type(&png[..31]), None);
    }

    #[test]
    fn qoi_runs_and_whole_pixels_decode() {
        let mut file = b"qoif".to_vec();
        file.extend_from_slice(&[0, 0, 0, 3, 0, 0, 0, 1, 4, 0]);
        // One pixel in full, then a run of two more of it.
        file.extend_from_slice(&[0xff, 10, 20, 30, 40, 0xc1]);
        file.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 1]);
        let bitmap = decode_qoi(&file).unwrap();
        assert_eq!((bitmap.width, bitmap.height), (3, 1));
        assert_eq!(bitmap.pixels, [10, 20, 30, 40].repeat(3));
    }
}
