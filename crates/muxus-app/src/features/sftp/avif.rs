//! AVIF pictures. The file is a box of items (ISO/IEC 23008-12): the picture, what lets it
//! through, the tiles of a picture laid as a grid, and what is done to it before it is
//! shown (cut, turned, mirrored). The items are read here, as the engine's reader takes
//! them; their AV1 pictures are decoded by the decoder of the video player.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::Duration;

use image::{RgbaImage, imageops};
use rusty_av1d::pixel::YUVRange;
use rusty_av1d::{Decoder, PixelLayout, PlanarImageComponent as Plane, Rav1dError, Settings};
use yuv::{YuvGrayImage, YuvPlanarImage, YuvRange, YuvStandardMatrix};

use super::video::narrowed;

/// What an item that lets another through says it is, now and in files of before.
const THROUGH: [&[u8]; 2] = [
    b"urn:mpeg:mpegB:cicp:systems:auxiliary:alpha",
    b"urn:mpeg:hevc:2015:auxid:1",
];
/// The engine's reader takes no side longer and no picture larger than this.
const LONGEST: u32 = 32768;
const LARGEST: u64 = 16384 * 16384;
/// The matrix of a picture whose colors are its samples, and of one that says none.
const SAMPLES: u8 = 0;
const UNSAID: u8 = 2;
/// The matrix of light, green and orange (YCgCo).
const GREEN_ORANGE: u8 = 8;
/// A decoder that neither gives a picture nor takes its bytes is asked this often.
const TURNS: usize = 64;

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(count)?;
        self.0 = rest;
        Some(taken)
    }

    /// A number of so many bytes, the high one first.
    fn number(&mut self, bytes: usize) -> Option<u64> {
        let taken = self.take(bytes)?;
        Some(
            taken
                .iter()
                .fold(0, |sum, byte| sum << 8 | u64::from(*byte)),
        )
    }

    /// The number of an item, of two bytes or of four.
    fn id(&mut self, wide: bool) -> Option<u32> {
        self.number(if wide { 4 } else { 2 }).map(|id| id as u32)
    }

    /// The version of a box that has one, past its flags.
    fn version(&mut self) -> Option<(u64, u64)> {
        Some((self.number(1)?, self.number(3)?))
    }
}

/// The boxes that follow one another in `bytes`: the kind of each and what it holds.
fn boxes(bytes: &[u8]) -> Vec<([u8; 4], &[u8])> {
    let mut found = Vec::new();
    let mut rest = bytes;
    while rest.len() >= 8 {
        let mut reader = Reader(rest);
        let (Some(size), Some(kind)) = (reader.number(4), reader.take(4)) else {
            break;
        };
        let (head, size) = match size {
            0 => (8, rest.len() as u64),
            1 => match reader.number(8) {
                Some(size) => (16, size),
                None => break,
            },
            size => (8, size),
        };
        let (Ok(size), Ok(kind)) = (usize::try_from(size), <[u8; 4]>::try_from(kind)) else {
            break;
        };
        if size < head || size > rest.len() {
            break;
        }
        found.push((kind, &rest[head..size]));
        rest = &rest[size..];
    }
    found
}

/// Says whether a file is an AVIF picture: its first box names what it is.
pub fn is_avif(bytes: &[u8]) -> bool {
    kinds(bytes).any(|kind| kind == b"avif" || kind == b"avis")
}

/// Says whether an AVIF file is, before all else, pictures that follow one another.
pub fn moves(bytes: &[u8]) -> bool {
    kinds(bytes).next().is_some_and(|kind| kind == b"avis")
        && boxes(bytes).iter().any(|(kind, _)| kind == b"moov")
}

/// What the first box says the file is: first of all, then also (the four bytes between
/// are a version).
fn kinds(bytes: &[u8]) -> impl Iterator<Item = &[u8; 4]> {
    let named = match boxes(bytes.get(..bytes.len().min(4096)).unwrap_or_default()).first() {
        Some(([b'f', b't', b'y', b'p'], named)) => *named,
        _ => &[],
    };
    let (kinds, _) = named.as_chunks::<4>();
    kinds
        .iter()
        .enumerate()
        .filter(|(at, _)| *at != 1)
        .map(|(_, kind)| kind)
}

#[derive(Default)]
struct Item {
    kind: [u8; 4],
    /// Its bytes are in the box the items have for theirs, not anywhere in the file.
    inside: bool,
    /// Where its bytes are, and how many (none: all that follow).
    parts: Vec<(u64, u64)>,
    /// What is said of it, in the order it is said.
    said: Vec<usize>,
}

enum Property {
    Colors {
        matrix: u8,
        full: bool,
    },
    /// The size of the part that is shown and where its middle is from the picture's,
    /// each a fraction.
    Cut([u32; 8]),
    /// Quarter turns against the clock.
    Turn(u8),
    /// Top and bottom exchanged (0), or left and right.
    Mirror(u8),
    /// What an item is that belongs to another.
    Kind(Vec<u8>),
    Other,
}

fn property(kind: &[u8; 4], body: &[u8]) -> Property {
    let mut reader = Reader(body);
    let read = match kind {
        b"colr" => colors(&mut reader),
        b"clap" => cut(&mut reader),
        b"irot" => reader
            .number(1)
            .map(|turns| Property::Turn(turns as u8 & 3)),
        b"imir" => reader
            .number(1)
            .map(|axis| Property::Mirror(axis as u8 & 1)),
        b"auxC" => body.get(4..).map(|name| {
            Property::Kind(
                name.split(|byte| *byte == 0)
                    .next()
                    .unwrap_or_default()
                    .to_vec(),
            )
        }),
        _ => None,
    };
    read.unwrap_or(Property::Other)
}

fn colors(reader: &mut Reader<'_>) -> Option<Property> {
    if reader.take(4)? != b"nclx" {
        return None;
    }
    // The primaries and the curve: the picture is shown in the screen's.
    reader.number(4)?;
    Some(Property::Colors {
        matrix: reader.number(2)? as u8,
        full: reader.number(1)? & 0x80 != 0,
    })
}

fn cut(reader: &mut Reader<'_>) -> Option<Property> {
    let mut numbers = [0; 8];
    for number in &mut numbers {
        *number = reader.number(4)? as u32;
    }
    Some(Property::Cut(numbers))
}

/// What each item has said of it: the places of its properties in their list.
fn said(body: &[u8]) -> Option<Vec<(u32, Vec<usize>)>> {
    let mut reader = Reader(body);
    let (version, flags) = reader.version()?;
    let mut said = Vec::new();
    for _ in 0..reader.number(4)? {
        let id = reader.id(version >= 1)?;
        let mut places = Vec::new();
        for _ in 0..reader.number(1)? {
            // The high bit says that a reader must know the property.
            let place = if flags & 1 == 1 {
                reader.number(2)? & 0x7fff
            } else {
                reader.number(1)? & 0x7f
            };
            // Counted from one: none is nothing.
            if let Some(place) = (place as usize).checked_sub(1) {
                places.push(place);
            }
        }
        said.push((id, places));
    }
    Some(said)
}

/// A picture as it is put together: blue first, four bytes a pixel.
struct Layer {
    width: u32,
    height: u32,
    bgra: Vec<u8>,
}

impl Layer {
    /// Takes from `light`, a picture of the same size, how much of each pixel shows, and
    /// says whether any shows less than all. `darkened`: the colors are kept multiplied by
    /// it.
    fn let_through(&mut self, light: &Layer, darkened: bool) -> bool {
        if (light.width, light.height) != (self.width, self.height) {
            return false;
        }
        let mut transparent = false;
        let pixels = self.bgra.as_chunks_mut::<4>().0.iter_mut();
        for (pixel, light) in pixels.zip(light.bgra.as_chunks::<4>().0) {
            let light = light[0];
            if darkened && light > 0 {
                for color in &mut pixel[..3] {
                    let lit = (u32::from(*color) * 255 + u32::from(light) / 2) / u32::from(light);
                    *color = lit.min(255) as u8;
                }
            }
            pixel[3] = light;
            transparent |= light < u8::MAX;
        }
        transparent
    }

    fn put(&mut self, tile: &Layer, left: u32, top: u32) {
        let wide = tile.width.min(self.width.saturating_sub(left)) as usize * 4;
        for row in 0..tile.height.min(self.height.saturating_sub(top)) as usize {
            let from = row * tile.width as usize * 4;
            let to = ((top as usize + row) * self.width as usize + left as usize) * 4;
            self.bgra[to..to + wide].copy_from_slice(&tile.bgra[from..from + wide]);
        }
    }
}

/// A size the engine's reader takes.
fn within(width: u32, height: u32) -> Option<()> {
    let fits = (1..=LONGEST).contains(&width)
        && (1..=LONGEST).contains(&height)
        && u64::from(width) * u64::from(height) <= LARGEST;
    fits.then_some(())
}

struct Items<'a> {
    file: &'a [u8],
    inside: &'a [u8],
    first: u32,
    items: BTreeMap<u32, Item>,
    properties: Vec<Property>,
    /// What points from one item at others: of what kind, from which, at which.
    points: Vec<([u8; 4], u32, Vec<u32>)>,
}

impl<'a> Items<'a> {
    fn read(file: &'a [u8]) -> Option<Self> {
        let meta = boxes(file).into_iter().find(|(kind, _)| kind == b"meta")?.1;
        let mut items = Self {
            file,
            inside: &[],
            first: 0,
            items: BTreeMap::new(),
            properties: Vec::new(),
            points: Vec::new(),
        };
        let mut all_said = Vec::new();
        for (kind, body) in boxes(meta.get(4..)?) {
            let mut reader = Reader(body);
            match &kind {
                b"pitm" => {
                    let (version, _) = reader.version()?;
                    items.first = reader.id(version > 0)?;
                }
                b"idat" => items.inside = body,
                b"iinf" => {
                    let (version, _) = reader.version()?;
                    reader.number(if version == 0 { 2 } else { 4 })?;
                    for (kind, entry) in boxes(reader.0) {
                        let mut reader = Reader(entry);
                        let (version, _) = reader.version()?;
                        if &kind != b"infe" || version < 2 {
                            continue;
                        }
                        let id = reader.id(version > 2)?;
                        reader.number(2)?;
                        items.items.entry(id).or_default().kind =
                            reader.take(4)?.try_into().ok()?;
                    }
                }
                b"iloc" => items.places(reader)?,
                b"iref" => {
                    let (version, _) = reader.version()?;
                    for (kind, body) in boxes(reader.0) {
                        let mut reader = Reader(body);
                        let from = reader.id(version > 0)?;
                        let at = (0..reader.number(2)?)
                            .map(|_| reader.id(version > 0))
                            .collect::<Option<Vec<_>>>()?;
                        items.points.push((kind, from, at));
                    }
                }
                b"iprp" => {
                    for (kind, body) in boxes(body) {
                        match &kind {
                            b"ipco" => items.properties.extend(
                                boxes(body).iter().map(|(kind, body)| property(kind, body)),
                            ),
                            b"ipma" => all_said.extend(said(body)?),
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        for (id, places) in all_said {
            items.items.entry(id).or_default().said.extend(places);
        }
        Some(items)
    }

    /// Where the bytes of each item are.
    fn places(&mut self, mut reader: Reader<'_>) -> Option<()> {
        let (version, _) = reader.version()?;
        let sizes = reader.number(2)? as usize;
        let (offset, length, base, index) = (
            sizes >> 12 & 15,
            sizes >> 8 & 15,
            sizes >> 4 & 15,
            sizes & 15,
        );
        for _ in 0..reader.number(if version < 2 { 2 } else { 4 })? {
            let id = reader.id(version >= 2)?;
            let how = if version >= 1 {
                reader.number(2)? & 15
            } else {
                0
            };
            reader.number(2)?;
            let from = reader.number(base)?;
            let item = self.items.entry(id).or_default();
            item.inside = how == 1;
            for _ in 0..reader.number(2)? {
                if version >= 1 {
                    reader.number(index)?;
                }
                let (at, long) = (reader.number(offset)?, reader.number(length)?);
                // Bytes that are in another item or in another file are not read.
                if how <= 1 {
                    item.parts.push((from.checked_add(at)?, long));
                }
            }
        }
        Some(())
    }

    fn bytes(&self, id: u32) -> Option<Vec<u8>> {
        let item = self.items.get(&id)?;
        let from = if item.inside { self.inside } else { self.file };
        let mut bytes = Vec::new();
        for (at, long) in &item.parts {
            let at = usize::try_from(*at).ok()?;
            let part = match usize::try_from(*long).ok()? {
                0 => from.get(at..)?,
                long => from.get(at..at.checked_add(long)?)?,
            };
            bytes.extend_from_slice(part);
        }
        (!bytes.is_empty()).then_some(bytes)
    }

    fn said(&self, id: u32) -> impl Iterator<Item = &Property> {
        self.items
            .get(&id)
            .into_iter()
            .flat_map(|item| &item.said)
            .filter_map(|place| self.properties.get(*place))
    }

    fn colors(&self, id: u32) -> Option<(u8, bool)> {
        self.said(id).find_map(|property| match property {
            Property::Colors { matrix, full } => Some((*matrix, *full)),
            _ => None,
        })
    }

    /// The picture of an item: its own, or the tiles of a grid side by side. `gray` for one
    /// that says how much of another shows, of which only the light counts.
    fn layer(&self, id: u32, gray: bool, colors: Option<(u8, bool)>) -> Option<Layer> {
        let colors = self.colors(id).or(colors);
        match &self.items.get(&id)?.kind {
            b"av01" => shown(&decoded(self.bytes(id)?)?, colors, gray),
            b"grid" => {
                let bytes = self.bytes(id)?;
                let mut reader = Reader(&bytes);
                reader.number(1)?;
                let size = if reader.number(1)? & 1 == 1 { 4 } else { 2 };
                let (rows, columns) = (reader.number(1)? as u32 + 1, reader.number(1)? as u32 + 1);
                let (width, height) = (reader.number(size)? as u32, reader.number(size)? as u32);
                within(width, height)?;
                let tiles: Vec<u32> = self
                    .points
                    .iter()
                    .filter(|(kind, from, _)| kind == b"dimg" && *from == id)
                    .flat_map(|(_, _, at)| at.iter().copied())
                    .collect();
                if tiles.len() as u32 != rows * columns {
                    return None;
                }
                let mut whole = Layer {
                    width,
                    height,
                    bgra: vec![0; width as usize * height as usize * 4],
                };
                let mut one = None;
                for (at, tile) in tiles.into_iter().enumerate() {
                    // A grid of grids is none.
                    if &self.items.get(&tile)?.kind != b"av01" {
                        return None;
                    }
                    let tile = self.layer(tile, gray, colors)?;
                    // All of one size, and together as large as the whole at least.
                    let size = *one.get_or_insert((tile.width, tile.height));
                    if size != (tile.width, tile.height)
                        || u64::from(size.0) * u64::from(columns) < u64::from(width)
                        || u64::from(size.1) * u64::from(rows) < u64::from(height)
                    {
                        return None;
                    }
                    let at = at as u32;
                    whole.put(&tile, at % columns * size.0, at / columns * size.1);
                }
                Some(whole)
            }
            _ => None,
        }
    }
}

fn decoder() -> Option<Decoder> {
    let mut settings = Settings::new();
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(4));
    settings.set_n_threads(threads as u32);
    settings.set_max_frame_delay(1);
    settings.set_all_layers(false);
    Decoder::with_settings(&settings).ok()
}

/// The picture in the AV1 bytes of an item: the last, where it is kept in several sizes.
fn decoded(bytes: Vec<u8>) -> Option<rusty_av1d::Picture> {
    fed(&mut decoder()?, bytes)
}

/// The picture a decoder makes of the next bytes of its stream.
fn fed(decoder: &mut Decoder, bytes: Vec<u8>) -> Option<rusty_av1d::Picture> {
    let mut sent = decoder.send_data(bytes.into_boxed_slice(), None, None, None);
    let mut last = None;
    for _ in 0..TURNS {
        while let Ok(picture) = decoder.get_picture() {
            last = Some(picture);
        }
        match sent {
            Err(Rav1dError::TryAgain) => sent = decoder.send_pending_data(),
            _ => break,
        }
    }
    last
}

/// A decoded picture in the colors of the screen. `colors` is what the file says of them
/// (the matrix and whether the samples use their full range), which counts before what the
/// picture says itself.
fn shown(picture: &rusty_av1d::Picture, colors: Option<(u8, bool)>, gray: bool) -> Option<Layer> {
    let (width, height) = (picture.width(), picture.height());
    within(width, height)?;
    let depth = picture.bit_depth() as u32;
    let read = |which: Plane| -> (Cow<'_, [u8]>, u32) {
        let (plane, stride) = (picture.plane(which), picture.stride(which));
        if depth > 8 {
            (Cow::Owned(narrowed(plane, depth)), stride / 2)
        } else {
            (Cow::Borrowed(plane), stride)
        }
    };
    let (matrix, full) = colors.unwrap_or_else(|| {
        // Of a matrix it does not know the decoder panics instead of saying so.
        let matrix = catch_unwind(AssertUnwindSafe(|| picture.matrix_coefficients() as u8));
        (
            matrix.unwrap_or(UNSAID),
            matches!(picture.color_range(), YUVRange::Full),
        )
    });
    let range = if full {
        YuvRange::Full
    } else {
        YuvRange::Limited
    };
    let layout = picture.pixel_layout();
    let mut bgra = vec![0; width as usize * height as usize * 4];
    let (y, y_stride) = read(Plane::Y);
    let done = if gray || matches!(layout, PixelLayout::I400) {
        let image = YuvGrayImage {
            y_plane: &y,
            y_stride,
            width,
            height,
        };
        yuv::yuv400_to_bgra(
            &image,
            &mut bgra,
            width * 4,
            range,
            YuvStandardMatrix::Bt601,
        )
    } else {
        let ((u, c_stride), (v, _)) = (read(Plane::U), read(Plane::V));
        let image = YuvPlanarImage {
            y_plane: &y,
            y_stride,
            u_plane: &u,
            u_stride: c_stride,
            v_plane: &v,
            v_stride: c_stride,
            width,
            height,
        };
        let standard = match matrix {
            1 => Some(YuvStandardMatrix::Bt709),
            4 => Some(YuvStandardMatrix::Fcc),
            7 => Some(YuvStandardMatrix::Smpte240),
            9 | 10 => Some(YuvStandardMatrix::Bt2020),
            // One that says none has that of standard definition, as in the engine.
            UNSAID | 5 | 6 => Some(YuvStandardMatrix::Bt601),
            _ => None,
        };
        let stride = width * 4;
        match (matrix, standard, layout) {
            (SAMPLES, _, PixelLayout::I444) => yuv::gbr_to_bgra(&image, &mut bgra, stride, range),
            (GREEN_ORANGE, _, PixelLayout::I420) => {
                yuv::ycgco420_to_bgra(&image, &mut bgra, stride, range)
            }
            (GREEN_ORANGE, _, PixelLayout::I422) => {
                yuv::ycgco422_to_bgra(&image, &mut bgra, stride, range)
            }
            (GREEN_ORANGE, _, PixelLayout::I444) => {
                yuv::ycgco444_to_bgra(&image, &mut bgra, stride, range)
            }
            (_, Some(matrix), PixelLayout::I420) => {
                yuv::yuv420_to_bgra(&image, &mut bgra, stride, range, matrix)
            }
            (_, Some(matrix), PixelLayout::I422) => {
                yuv::yuv422_to_bgra(&image, &mut bgra, stride, range, matrix)
            }
            (_, Some(matrix), PixelLayout::I444) => {
                yuv::yuv444_to_bgra(&image, &mut bgra, stride, range, matrix)
            }
            _ => return None,
        }
    };
    done.ok()?;
    Some(Layer {
        width,
        height,
        bgra,
    })
}

/// The part of a picture a file cuts out of it. The engine shows that part only where it
/// begins at the picture's corner, and the whole picture otherwise.
fn cut_out(image: &RgbaImage, cut: &[u32; 8]) -> Option<RgbaImage> {
    let whole = |above: u32, below: u32| {
        let (above, below) = (i64::from(above as i32), i64::from(below as i32));
        (below > 0 && above > 0 && above % below == 0).then(|| above / below)
    };
    let (width, height) = (whole(cut[0], cut[1])?, whole(cut[2], cut[3])?);
    // Where the part begins: half of what is left over, and what its middle is off by.
    let begins = |full: u32, part: i64, above: u32, below: u32| {
        let (above, below) = (i64::from(above as i32), i64::from(below as i32));
        (below > 0).then(|| (i64::from(full) - part) * below + 2 * above)
    };
    let at_corner = begins(image.width(), width, cut[4], cut[5])? == 0
        && begins(image.height(), height, cut[6], cut[7])? == 0;
    let (width, height) = (u32::try_from(width).ok()?, u32::try_from(height).ok()?);
    (at_corner && width <= image.width() && height <= image.height())
        .then(|| imageops::crop_imm(image, 0, 0, width, height).to_image())
}

/// The picture of an AVIF file, blue first, and whether some of it lets through what is
/// behind it.
pub fn picture(bytes: &[u8]) -> Option<(RgbaImage, bool)> {
    let items = Items::read(bytes)?;
    let id = items.first;
    let mut whole = items.layer(id, false, None)?;
    let mut transparent = false;
    // What lets it through is an item of its own, that says so and points at the picture.
    let through = items.points.iter().find(|(kind, from, at)| {
        kind == b"auxl"
            && at.contains(&id)
            && items.said(*from).any(
                |property| matches!(property, Property::Kind(name) if THROUGH.contains(&&name[..])),
            )
    });
    if let Some((_, through, _)) = through
        && let Some(light) = items.layer(*through, true, None)
    {
        // The colors may be kept darkened by what lets them through.
        let darkened = items
            .points
            .iter()
            .any(|(kind, from, at)| kind == b"prem" && *from == id && at.contains(through));
        transparent = whole.let_through(&light, darkened);
    }
    let mut image = RgbaImage::from_raw(whole.width, whole.height, whole.bgra)?;
    // Cut, then turned, then mirrored, whatever the order they are said in: the engine's.
    let said = |wanted: fn(&Property) -> bool| items.said(id).find(|property| wanted(property));
    if let Some(Property::Cut(cut)) = said(|property| matches!(property, Property::Cut(_)))
        && let Some(part) = cut_out(&image, cut)
    {
        image = part;
    }
    image = match said(|property| matches!(property, Property::Turn(_))) {
        Some(Property::Turn(1)) => imageops::rotate270(&image),
        Some(Property::Turn(2)) => imageops::rotate180(&image),
        Some(Property::Turn(3)) => imageops::rotate90(&image),
        _ => image,
    };
    image = match said(|property| matches!(property, Property::Mirror(_))) {
        Some(Property::Mirror(0)) => imageops::flip_vertical(&image),
        Some(Property::Mirror(_)) => imageops::flip_horizontal(&image),
        _ => image,
    };
    Some((image, transparent))
}

/// The pictures of an AVIF file that follow one another, blue first, with the time each
/// stays, and whether some of them let through what is behind them. As many as `kept`
/// bytes hold.
pub fn pictures(bytes: &[u8], kept: usize) -> Option<(Vec<(RgbaImage, Duration)>, bool)> {
    use re_mp4::StsdBoxContent as Entry;
    let mp4 = re_mp4::Mp4::read_bytes(bytes).ok()?;
    let tracks: Vec<&re_mp4::Track> = mp4
        .tracks()
        .values()
        .filter(|track| {
            let said = &track.trak(&mp4).mdia.minf.stbl.stsd.contents;
            matches!(said, Entry::Av01(_))
        })
        .collect();
    // A track that says how much of the pictures of another shows calls itself so.
    let is_light =
        |track: &&&re_mp4::Track| track.trak(&mp4).mdia.hdlr.handler_type.value == *b"auxv";
    let colors = tracks.iter().find(|track| !is_light(track))?;
    let light = tracks.iter().find(is_light);
    let part = |sample: &re_mp4::Sample| {
        let at = usize::try_from(sample.offset).ok()?;
        let part = bytes.get(at..at.checked_add(usize::try_from(sample.size).ok()?)?)?;
        Some(part.to_vec())
    };
    let (mut of_colors, mut of_light) = (decoder()?, decoder()?);
    let (mut frames, mut held, mut transparent) = (Vec::new(), 0, false);
    for (at, sample) in colors.samples.iter().enumerate() {
        let picture = part(sample).and_then(|bytes| fed(&mut of_colors, bytes));
        // One that is damaged ends the film where it is.
        let Some(mut layer) = picture.and_then(|picture| shown(&picture, None, false)) else {
            break;
        };
        let through = light
            .and_then(|light| part(light.samples.get(at)?))
            .and_then(|bytes| fed(&mut of_light, bytes))
            .and_then(|picture| shown(&picture, None, true));
        if let Some(through) = through {
            transparent |= layer.let_through(&through, false);
        }
        held += layer.bgra.len();
        if held > kept && !frames.is_empty() {
            break;
        }
        let stays = sample.duration as f64 / sample.timescale.max(1) as f64;
        let stays = Duration::try_from_secs_f64(stays).unwrap_or_default();
        frames.push((
            RgbaImage::from_raw(layer.width, layer.height, layer.bgra)?,
            stays,
        ));
    }
    (!frames.is_empty()).then_some((frames, transparent))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Vec<u8> {
        let path = format!(
            "{}/tests/fixtures/previews/{name}",
            env!("CARGO_MANIFEST_DIR")
        );
        std::fs::read(path).unwrap()
    }

    /// Blue first: which of the three is the strong one, or none.
    fn color(image: &RgbaImage, x: u32, y: u32) -> &'static str {
        let [blue, green, red, _] = image.get_pixel(x, y).0;
        match (red > 150, green > 150, blue > 150) {
            (true, false, false) => "red",
            (false, true, false) => "green",
            (false, false, true) => "blue",
            (true, true, false) => "yellow",
            _ => "other",
        }
    }

    // No test of the client's: the engine reads these files itself. The pictures were
    // compared with what the client shows of the same files.
    #[test]
    fn a_picture_and_what_lets_it_through() {
        let bytes = fixture("still.avif");
        assert!(is_avif(&bytes));
        assert!(!moves(&bytes));
        let (image, transparent) = picture(&bytes).expect("the picture");
        assert_eq!(image.dimensions(), (12, 9));
        assert!(transparent);
        assert_eq!(color(&image, 2, 1), "red");
        assert_eq!(image.get_pixel(2, 1).0[3], 255);
        assert_eq!(image.get_pixel(5, 4).0[3], 0);
        assert_eq!(image.get_pixel(11, 8).0[3], 128);
    }

    #[test]
    fn a_picture_is_turned_and_mirrored_as_its_file_says() {
        // Sixteen by eight with blue top left and green bottom right, held on its side: a
        // quarter turn with the clock puts blue top right.
        let (image, transparent) = picture(&fixture("turned.avif")).expect("the picture");
        assert_eq!(image.dimensions(), (8, 16));
        assert!(!transparent);
        assert_eq!(color(&image, 7, 0), "blue");
        assert_eq!(color(&image, 0, 15), "green");
        assert_eq!(color(&image, 0, 0), "red");
        // Turned and mirrored (transverse): blue bottom right, green top left.
        let (image, _) = picture(&fixture("mirrored.avif")).expect("the picture");
        assert_eq!(image.dimensions(), (8, 16));
        assert_eq!(color(&image, 7, 15), "blue");
        assert_eq!(color(&image, 0, 0), "green");
    }

    #[test]
    fn the_tiles_of_a_grid_lie_side_by_side_and_are_cut_to_its_size() {
        let (image, _) = picture(&fixture("grid.avif")).expect("the picture");
        assert_eq!(image.dimensions(), (120, 64));
        assert_eq!(color(&image, 32, 32), "red");
        assert_eq!(color(&image, 96, 32), "yellow");
        assert_eq!(color(&image, 2, 2), "blue");
        assert_eq!(color(&image, 66, 2), "blue");
        // Of the right tile's green corner, sixteen wide, the whole keeps eight.
        assert_eq!(color(&image, 62, 62), "green");
        assert_eq!(color(&image, 118, 62), "green");
        assert_eq!(color(&image, 110, 62), "yellow");
    }

    #[test]
    fn a_part_cut_from_the_corner_is_shown_and_one_from_the_middle_is_not() {
        let (image, _) = picture(&fixture("cut.avif")).expect("the picture");
        assert_eq!(image.dimensions(), (32, 32));
        assert_eq!(color(&image, 2, 2), "blue");
        assert_eq!(color(&image, 30, 30), "red");
        let (image, _) = picture(&fixture("cut-middle.avif")).expect("the picture");
        assert_eq!(image.dimensions(), (64, 64));
    }

    #[test]
    fn pictures_that_follow_one_another_come_with_their_times() {
        let bytes = fixture("moving.avif");
        assert!(moves(&bytes));
        let (frames, transparent) = pictures(&bytes, usize::MAX).expect("the pictures");
        assert!(!transparent);
        let seen: Vec<_> = frames
            .iter()
            .map(|(image, stays)| (image.dimensions(), color(image, 8, 6), stays.as_millis()))
            .collect();
        assert_eq!(
            seen,
            [
                ((16, 12), "red", 200),
                ((16, 12), "green", 200),
                ((16, 12), "blue", 200)
            ]
        );
        // No more of them than is kept, and one at least.
        assert_eq!(
            pictures(&bytes, 16 * 12 * 4 * 2).map(|(frames, _)| frames.len()),
            Some(2)
        );
        assert_eq!(pictures(&bytes, 1).map(|(frames, _)| frames.len()), Some(1));
        // With a track that says how much of each shows: the hole in their middle.
        let (frames, transparent) =
            pictures(&fixture("moving-through.avif"), usize::MAX).expect("the pictures");
        assert!(transparent);
        let seen: Vec<_> = frames
            .iter()
            .map(|(image, stays)| {
                let (hole, edge) = (image.get_pixel(8, 6).0[3], image.get_pixel(1, 1).0[3]);
                (color(image, 1, 1), hole, edge, stays.as_millis())
            })
            .collect();
        assert_eq!(seen, [("red", 0, 255, 300), ("green", 0, 255, 300)]);
        // The file has a picture that stands still as well.
        assert_eq!(
            picture(&bytes).map(|(image, _)| image.dimensions()),
            Some((16, 12))
        );
    }

    #[test]
    fn a_file_that_is_cut_short_or_is_no_avif_is_no_picture() {
        let bytes = fixture("still.avif");
        for long in [0, 7, 31, 40, 200, 421, 440, bytes.len() - 1] {
            // Whatever is missing, nothing panics; with its pictures cut there is none.
            let read = picture(&bytes[..long]);
            assert!(long > 421 || read.is_none(), "{long}");
        }
        assert!(!is_avif(b"\x89PNG\r\n\x1a\n"));
        assert!(picture(&fixture("film.mp4")).is_none());
    }
}
