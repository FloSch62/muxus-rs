//! The pictures of a video file, read and decoded here, where the client hands the file to
//! Chromium's `<video>` (`VideoViewer` of `FilePreview.tsx`). [`VideoReader`] opens an MP4
//! (MOV and M4V are the same container) or a WebM or Matroska file, says what is in it, and
//! gives its pictures in the order they are shown, from any time asked for. The codecs are
//! the ones the client's engine plays: H.264, VP8, VP9 and AV1. The sound of such a file is
//! the sound module's to read.

use std::collections::VecDeque;
use std::io::Cursor;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};

use matroska_demuxer::{Frame as MkvFrame, MatroskaFile, TrackType};
use yuv::{YuvPlanarImage, YuvRange, YuvStandardMatrix};

/// A codec whose pictures are decoded here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    H264,
    Vp8,
    Vp9,
    Av1,
}

/// What a video file says of its pictures.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VideoInfo {
    pub width: u32,
    pub height: u32,
    /// In seconds, where the file says it.
    pub duration: Option<f64>,
    pub codec: Codec,
}

/// One picture: the second it is shown at and its pixels, blue first as the renderer reads
/// them.
pub struct Picture {
    pub at: f64,
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// Why the pictures of a file cannot be shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unshown(pub String);

fn unshown(why: impl std::fmt::Display) -> Unshown {
    Unshown(why.to_string())
}

/// The bytes of the file, shared with whoever else reads them.
struct Bytes(Arc<Vec<u8>>);

impl AsRef<[u8]> for Bytes {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

/// How the samples of a picture are laid out beside its brightness.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Chroma {
    Quarter,
    Half,
    Full,
}

/// The planes of a decoded picture, eight bits a sample.
struct Planes<'a> {
    y: &'a [u8],
    u: &'a [u8],
    v: &'a [u8],
    y_stride: u32,
    c_stride: u32,
    width: u32,
    height: u32,
    chroma: Chroma,
    full_range: bool,
    /// What the stream says of its colors, where it says anything: those of high
    /// definition, or those of standard definition.
    high: Option<bool>,
}

/// Red, green and blue of standard definition (SMPTE 170M) as those of the screen (sRGB),
/// in linear light: the engine shows a picture of standard definition in its own colors,
/// which are a little apart from the screen's.
const STANDARD_TO_SCREEN: [[f32; 3]; 3] = [
    [0.939_554, 0.050_173, 0.010_273],
    [0.017_775, 0.965_793, 0.016_431],
    [-0.001_622, -0.004_370, 1.005_993],
];

/// The light of each of the 256 steps of a color, and the step of a light (in 4096ths).
fn curves() -> &'static ([f32; 256], Vec<u8>) {
    static CURVES: OnceLock<([f32; 256], Vec<u8>)> = OnceLock::new();
    CURVES.get_or_init(|| {
        let light = std::array::from_fn(|step| {
            let value = step as f32 / 255.;
            if value <= 0.040_45 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        });
        let step = (0..=4095)
            .map(|light| {
                let light = light as f32 / 4095.;
                let value = if light <= 0.003_130_8 {
                    light * 12.92
                } else {
                    1.055 * light.powf(1. / 2.4) - 0.055
                };
                (value * 255.).round() as u8
            })
            .collect();
        (light, step)
    })
}

/// Turn pixels in the colors of standard definition into the screen's.
fn standard_to_screen(bgra: &mut [u8]) {
    let (light, step) = curves();
    let [red, green, blue] = STANDARD_TO_SCREEN;
    for pixel in bgra.as_chunks_mut::<4>().0 {
        let (r, g, b) = (
            light[pixel[2] as usize],
            light[pixel[1] as usize],
            light[pixel[0] as usize],
        );
        let turned = |row: [f32; 3]| {
            let light = (row[0] * r + row[1] * g + row[2] * b).clamp(0., 1.);
            step[(light * 4095.).round() as usize]
        };
        (pixel[2], pixel[1], pixel[0]) = (turned(red), turned(green), turned(blue));
    }
}

fn to_bgra(planes: &Planes<'_>, at: f64) -> Result<Picture, String> {
    let (width, height) = (planes.width, planes.height);
    let mut bgra = vec![0; width as usize * height as usize * 4];
    let image = YuvPlanarImage {
        y_plane: planes.y,
        y_stride: planes.y_stride,
        u_plane: planes.u,
        u_stride: planes.c_stride,
        v_plane: planes.v,
        v_stride: planes.c_stride,
        width,
        height,
    };
    let range = if planes.full_range {
        YuvRange::Full
    } else {
        YuvRange::Limited
    };
    // A picture without a word about its colors has those of standard definition below
    // 720 lines and those of high definition from there, which is the engine's rule.
    let high = planes.high.unwrap_or(height >= 720);
    let matrix = if high {
        YuvStandardMatrix::Bt709
    } else {
        YuvStandardMatrix::Bt601
    };
    let done = match planes.chroma {
        Chroma::Quarter => yuv::yuv420_to_bgra(&image, &mut bgra, width * 4, range, matrix),
        Chroma::Half => yuv::yuv422_to_bgra(&image, &mut bgra, width * 4, range, matrix),
        Chroma::Full => yuv::yuv444_to_bgra(&image, &mut bgra, width * 4, range, matrix),
    };
    done.map_err(|error| error.to_string())?;
    if !high {
        standard_to_screen(&mut bgra);
    }
    Ok(Picture {
        at,
        width,
        height,
        bgra,
    })
}

/// Samples of more than eight bits, two bytes each with the low one first, as eight.
pub(super) fn narrowed(plane: &[u8], depth: u32) -> Vec<u8> {
    let shift = depth.saturating_sub(8);
    plane
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| (u16::from_le_bytes(*pair) >> shift).min(255) as u8)
        .collect()
}

/// A decoder of one codec: samples in, pictures out in the order they are shown.
trait Decode {
    fn feed(&mut self, data: &[u8], at: f64, out: &mut VecDeque<Picture>) -> Result<(), String>;
    /// What the decoder still holds, at the end of the file.
    fn flush(&mut self, out: &mut VecDeque<Picture>);
    /// Forget everything: the next sample is a key frame from somewhere else.
    fn reset(&mut self) -> Result<(), String>;
}

fn micros(at: f64) -> i64 {
    (at * 1e6).round() as i64
}

fn seconds(micros: i64) -> f64 {
    micros as f64 / 1e6
}

struct H264 {
    /// The `avcC` box: the sets of parameters and how long a length is.
    config: Vec<u8>,
    length_size: usize,
    full_range: bool,
    high: Option<bool>,
    decoder: rust_h264::decoder::OrderedDecoder<i64>,
}

impl H264 {
    fn new(config: Vec<u8>) -> Result<Self, String> {
        let mut this = Self {
            config,
            length_size: 4,
            full_range: false,
            high: None,
            decoder: rust_h264::decoder::OrderedDecoder::new(),
        };
        this.reset()?;
        Ok(this)
    }

    fn picture(&self, frame: &rust_h264::decoder::Frame, at: i64) -> Result<Picture, String> {
        use rust_h264::decoder::ChromaFormat;
        let (chroma, chroma_width) = match frame.chroma_format {
            ChromaFormat::Yuv420 => (Chroma::Quarter, frame.width.div_ceil(2)),
            ChromaFormat::Yuv422 => (Chroma::Half, frame.width.div_ceil(2)),
        };
        if frame.bit_depth != 8 {
            let (y, u, v) = (
                narrowed(&frame.y, frame.bit_depth as u32),
                narrowed(&frame.u, frame.bit_depth as u32),
                narrowed(&frame.v, frame.bit_depth as u32),
            );
            return to_bgra(
                &Planes {
                    y: &y,
                    u: &u,
                    v: &v,
                    y_stride: frame.width,
                    c_stride: chroma_width,
                    width: frame.width,
                    height: frame.height,
                    chroma,
                    full_range: self.full_range,
                    high: self.high,
                },
                seconds(at),
            );
        }
        to_bgra(
            &Planes {
                y: &frame.y,
                u: &frame.u,
                v: &frame.v,
                y_stride: frame.width,
                c_stride: chroma_width,
                width: frame.width,
                height: frame.height,
                chroma,
                full_range: self.full_range,
                high: self.high,
            },
            seconds(at),
        )
    }
}

impl Decode for H264 {
    fn feed(&mut self, data: &[u8], at: f64, out: &mut VecDeque<Picture>) -> Result<(), String> {
        for nal in rust_h264::nal::parse_avcc(data, self.length_size) {
            let frames = self
                .decoder
                .decode_nal_with_meta(&nal, micros(at))
                .map_err(|error| error.to_string())?;
            for (frame, at) in frames {
                out.push_back(self.picture(&frame, at)?);
            }
        }
        Ok(())
    }

    fn flush(&mut self, out: &mut VecDeque<Picture>) {
        for (frame, at) in self.decoder.flush_with_meta() {
            if let Ok(picture) = self.picture(&frame, at) {
                out.push_back(picture);
            }
        }
    }

    fn reset(&mut self) -> Result<(), String> {
        let config = rust_h264::nal::parse_avcc_config(&self.config).map_err(str::to_owned)?;
        self.length_size = config.length_size;
        let mut depth = None;
        for nal in &config.sps_nals {
            if let Ok(info) = rust_h264::nal::parse_sps_info(nal) {
                self.full_range = info.full_range;
                // 1 is the matrix of high definition, 5 and 6 are those of standard.
                self.high = match info.matrix {
                    1 => Some(true),
                    5 | 6 => Some(false),
                    _ => None,
                };
                depth = info.max_reorder_frames;
            }
        }
        // A stream that does not say how far its pictures are out of order gets the
        // decoder's own caution.
        let mut decoder = match depth {
            Some(depth) => rust_h264::decoder::OrderedDecoder::with_max_depth(depth as usize),
            None => rust_h264::decoder::OrderedDecoder::new(),
        };
        for nal in config.sps_nals.iter().chain(&config.pps_nals) {
            decoder
                .decode_nal_with_meta(nal, 0)
                .map_err(|error| error.to_string())?;
        }
        self.decoder = decoder;
        Ok(())
    }
}

struct Vp8(vp8_decoder::Decoder);

impl Decode for Vp8 {
    fn feed(&mut self, data: &[u8], at: f64, out: &mut VecDeque<Picture>) -> Result<(), String> {
        let Some(picture) = self.0.decode(data).map_err(|error| error.to_string())? else {
            return Ok(());
        };
        out.push_back(to_bgra(
            &Planes {
                y: picture.y,
                u: picture.u,
                v: picture.v,
                y_stride: picture.y_stride as u32,
                c_stride: picture.uv_stride as u32,
                width: picture.width,
                height: picture.height,
                chroma: Chroma::Quarter,
                full_range: false,
                high: None,
            },
            at,
        )?);
        Ok(())
    }

    fn flush(&mut self, _: &mut VecDeque<Picture>) {}

    fn reset(&mut self) -> Result<(), String> {
        self.0 = vp8_decoder::Decoder::new();
        Ok(())
    }
}

struct Vp9(rusty_vp9::Vp9Decoder);

impl Vp9 {
    fn drain(&mut self, out: &mut VecDeque<Picture>) -> Result<(), String> {
        loop {
            let frame = match self.0.next_frame() {
                Ok(frame) => frame,
                Err(rusty_vp9::Error::Again | rusty_vp9::Error::Eof) => return Ok(()),
                Err(error) => return Err(error.to_string()),
            };
            let chroma = match (frame.subsampling_x, frame.subsampling_y) {
                (1, 1) => Chroma::Quarter,
                (1, 0) => Chroma::Half,
                (0, 0) => Chroma::Full,
                _ => return Err("a layout of colors that is not read here".into()),
            };
            let at = seconds(frame.pts.unwrap_or_default());
            let (width, height) = (frame.width, frame.height);
            let picture = if frame.bit_depth == 8 {
                to_bgra(
                    &Planes {
                        y: &frame.planes[0],
                        u: &frame.planes[1],
                        v: &frame.planes[2],
                        y_stride: frame.strides[0] as u32,
                        c_stride: frame.strides[1] as u32,
                        width,
                        height,
                        chroma,
                        full_range: false,
                        high: None,
                    },
                    at,
                )?
            } else {
                let planes: Vec<Vec<u8>> = frame
                    .planes
                    .iter()
                    .map(|plane| narrowed(plane, frame.bit_depth))
                    .collect();
                to_bgra(
                    &Planes {
                        y: &planes[0],
                        u: &planes[1],
                        v: &planes[2],
                        y_stride: frame.strides[0] as u32 / 2,
                        c_stride: frame.strides[1] as u32 / 2,
                        width,
                        height,
                        chroma,
                        full_range: false,
                        high: None,
                    },
                    at,
                )?
            };
            out.push_back(picture);
        }
    }
}

impl Decode for Vp9 {
    fn feed(&mut self, data: &[u8], at: f64, out: &mut VecDeque<Picture>) -> Result<(), String> {
        self.0
            .push(data, Some(micros(at)))
            .map_err(|error| error.to_string())?;
        self.drain(out)
    }

    fn flush(&mut self, out: &mut VecDeque<Picture>) {
        self.0.flush();
        let _ = self.drain(out);
    }

    fn reset(&mut self) -> Result<(), String> {
        self.0 = rusty_vp9::Vp9Decoder::new();
        Ok(())
    }
}

struct Av1(rusty_av1d::Decoder);

impl Av1 {
    fn new() -> Result<Self, String> {
        let mut settings = rusty_av1d::Settings::new();
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(4));
        settings.set_n_threads(threads as u32);
        // One picture out for one sample in, so that a seek shows its picture at once.
        settings.set_max_frame_delay(1);
        rusty_av1d::Decoder::with_settings(&settings)
            .map(Self)
            .map_err(|error| error.to_string())
    }

    fn drain(&mut self, out: &mut VecDeque<Picture>) -> Result<(), String> {
        use rusty_av1d::PixelLayout;
        use rusty_av1d::PlanarImageComponent as Plane;
        loop {
            let picture = match self.0.get_picture() {
                Ok(picture) => picture,
                Err(rusty_av1d::Rav1dError::TryAgain) => return Ok(()),
                Err(error) => return Err(error.to_string()),
            };
            let chroma = match picture.pixel_layout() {
                PixelLayout::I420 => Chroma::Quarter,
                PixelLayout::I422 => Chroma::Half,
                PixelLayout::I444 => Chroma::Full,
                _ => return Err("a layout of colors that is not read here".into()),
            };
            let at = seconds(picture.timestamp().unwrap_or_default());
            let full_range = matches!(picture.color_range(), rusty_av1d::pixel::YUVRange::Full);
            let depth = picture.bit_depth() as u32;
            let (y, u, v) = (
                picture.plane(Plane::Y),
                picture.plane(Plane::U),
                picture.plane(Plane::V),
            );
            let (y_stride, c_stride) = (picture.stride(Plane::Y), picture.stride(Plane::U));
            let shown = if depth == 8 {
                to_bgra(
                    &Planes {
                        y,
                        u,
                        v,
                        y_stride,
                        c_stride,
                        width: picture.width(),
                        height: picture.height(),
                        chroma,
                        full_range,
                        high: None,
                    },
                    at,
                )?
            } else {
                let (y, u, v) = (narrowed(y, depth), narrowed(u, depth), narrowed(v, depth));
                to_bgra(
                    &Planes {
                        y: &y,
                        u: &u,
                        v: &v,
                        y_stride: y_stride / 2,
                        c_stride: c_stride / 2,
                        width: picture.width(),
                        height: picture.height(),
                        chroma,
                        full_range,
                        high: None,
                    },
                    at,
                )?
            };
            out.push_back(shown);
        }
    }
}

impl Decode for Av1 {
    fn feed(&mut self, data: &[u8], at: f64, out: &mut VecDeque<Picture>) -> Result<(), String> {
        let mut sent = self.0.send_data(
            data.to_vec().into_boxed_slice(),
            None,
            Some(micros(at)),
            None,
        );
        loop {
            match sent {
                Ok(()) => return self.drain(out),
                Err(rusty_av1d::Rav1dError::TryAgain) => {
                    self.drain(out)?;
                    sent = self.0.send_pending_data();
                }
                Err(error) => return Err(error.to_string()),
            }
        }
    }

    fn flush(&mut self, out: &mut VecDeque<Picture>) {
        let _ = self.drain(out);
    }

    fn reset(&mut self) -> Result<(), String> {
        self.0.flush();
        Ok(())
    }
}

fn decoder_of(codec: Codec, config: Option<Vec<u8>>) -> Result<Box<dyn Decode>, String> {
    Ok(match codec {
        Codec::H264 => Box::new(H264::new(config.ok_or("no parameters for the pictures")?)?),
        Codec::Vp8 => Box::new(Vp8(vp8_decoder::Decoder::new())),
        Codec::Vp9 => Box::new(Vp9(rusty_vp9::Vp9Decoder::new())),
        Codec::Av1 => Box::new(Av1::new()?),
    })
}

/// One sample of an MP4's picture track, in the order the decoder takes them.
struct Sample {
    at: f64,
    key: bool,
    start: usize,
    len: usize,
}

enum Source {
    Mp4 {
        samples: Vec<Sample>,
        next: usize,
    },
    Mkv {
        file: Box<MatroskaFile<Cursor<Bytes>>>,
        track: u64,
        /// Seconds a tick of the file's clock takes.
        tick: f64,
        /// The ticks its key frames are at.
        keys: Vec<u64>,
        frame: MkvFrame,
        /// After a jump: nothing is decoded before the next key frame.
        awaiting_key: bool,
    },
}

/// What opening a container gives: where its samples come from, their codec, the
/// parameters the decoder needs first, and how long the file says it is.
type Opened = (Source, Codec, Option<Vec<u8>>, Option<f64>);

/// A video file open for its pictures.
pub struct VideoReader {
    bytes: Arc<Vec<u8>>,
    info: VideoInfo,
    source: Source,
    decoder: Box<dyn Decode>,
    /// Decoded and not yet given out.
    ready: VecDeque<Picture>,
    /// The latest picture at or before the time jumped to, until a later one is known.
    held: Option<Picture>,
    /// The time jumped to: the picture on show then is the first one given out.
    from: f64,
    ended: bool,
}

fn open_mkv(bytes: &Arc<Vec<u8>>) -> Result<MatroskaFile<Cursor<Bytes>>, Unshown> {
    MatroskaFile::open(Cursor::new(Bytes(bytes.clone()))).map_err(unshown)
}

impl VideoReader {
    /// Open the picture track of a file. A file without one, or with pictures of a codec
    /// that is not decoded here, is turned down.
    pub fn open(bytes: Arc<Vec<u8>>) -> Result<Self, Unshown> {
        let (source, codec, config, duration) = if bytes.get(4..8) == Some(b"ftyp".as_slice()) {
            Self::open_mp4(&bytes)?
        } else {
            Self::open_matroska(&bytes)?
        };
        let decoder = decoder_of(codec, config).map_err(unshown)?;
        let mut this = Self {
            bytes,
            info: VideoInfo {
                width: 0,
                height: 0,
                duration,
                codec,
            },
            source,
            decoder,
            ready: VecDeque::new(),
            held: None,
            from: f64::NEG_INFINITY,
            ended: false,
        };
        // The first picture says the size, and that the pictures can be decoded at all.
        let first = this
            .read()
            .ok_or_else(|| unshown("no picture could be decoded"))?;
        this.info.width = first.width;
        this.info.height = first.height;
        this.seek(0.);
        Ok(this)
    }

    fn open_mp4(bytes: &Arc<Vec<u8>>) -> Result<Opened, Unshown> {
        use re_mp4::StsdBoxContent as Entry;
        let mp4 = re_mp4::Mp4::read_bytes(bytes).map_err(unshown)?;
        let track = mp4
            .tracks()
            .values()
            .find(|track| track.kind == Some(re_mp4::TrackKind::Video))
            .ok_or_else(|| unshown("no pictures in the file"))?;
        let codec = match &track.trak(&mp4).mdia.minf.stbl.stsd.contents {
            Entry::Avc1(_) => Codec::H264,
            Entry::Vp08(_) => Codec::Vp8,
            Entry::Vp09(_) => Codec::Vp9,
            Entry::Av01(_) => Codec::Av1,
            _ => return Err(unshown("pictures of a codec that is not decoded here")),
        };
        let config = track.raw_codec_config(&mp4);
        let samples: Vec<Sample> = track
            .samples
            .iter()
            .filter(|sample| {
                (sample.offset as usize).saturating_add(sample.size as usize) <= bytes.len()
            })
            .map(|sample| Sample {
                at: sample.composition_timestamp as f64 / sample.timescale.max(1) as f64,
                key: sample.is_sync,
                start: sample.offset as usize,
                len: sample.size as usize,
            })
            .collect();
        let duration =
            (track.duration > 0).then(|| track.duration as f64 / track.timescale.max(1) as f64);
        Ok((Source::Mp4 { samples, next: 0 }, codec, config, duration))
    }

    fn open_matroska(bytes: &Arc<Vec<u8>>) -> Result<Opened, Unshown> {
        let mut file = open_mkv(bytes)?;
        let tick = file.info().timestamp_scale().get() as f64 / 1e9;
        let duration = file.info().duration().map(|ticks| ticks * tick);
        let entry = file
            .tracks()
            .iter()
            .find(|track| track.track_type() == TrackType::Video)
            .ok_or_else(|| unshown("no pictures in the file"))?;
        let codec = match entry.codec_id() {
            "V_VP8" => Codec::Vp8,
            "V_VP9" => Codec::Vp9,
            "V_AV1" => Codec::Av1,
            "V_MPEG4/ISO/AVC" => Codec::H264,
            _ => return Err(unshown("pictures of a codec that is not decoded here")),
        };
        let config = entry.codec_private().map(<[u8]>::to_vec);
        let track = entry.track_number().get();
        // Where the key frames are, so that a jump starts at the one before its time.
        let mut keys = Vec::new();
        let mut frame = MkvFrame::default();
        let mut first = true;
        while let Ok(true) = file.next_frame(&mut frame) {
            if frame.track != track {
                continue;
            }
            if frame.is_keyframe.unwrap_or(first) {
                keys.push(frame.timestamp);
            }
            first = false;
        }
        let source = Source::Mkv {
            file: Box::new(open_mkv(bytes)?),
            track,
            tick,
            keys,
            frame,
            awaiting_key: false,
        };
        Ok((source, codec, config, duration))
    }

    pub fn info(&self) -> VideoInfo {
        self.info
    }

    /// Jump: the next picture read is the one on show at `seconds`.
    pub fn seek(&mut self, seconds: f64) {
        let seconds = seconds.max(0.);
        match &mut self.source {
            Source::Mp4 { samples, next } => {
                *next = samples
                    .iter()
                    .rposition(|sample| sample.key && sample.at <= seconds)
                    .unwrap_or(0);
            }
            Source::Mkv {
                file,
                tick,
                keys,
                awaiting_key,
                ..
            } => {
                let wanted = (seconds / *tick).floor() as u64;
                let key = keys
                    .iter()
                    .rev()
                    .find(|key| **key <= wanted)
                    .or(keys.first())
                    .copied()
                    .unwrap_or(0);
                if file.seek(key).is_err()
                    && let Ok(again) = open_mkv(&self.bytes)
                {
                    **file = again;
                }
                *awaiting_key = true;
            }
        }
        let _ = self.decoder.reset();
        self.ready.clear();
        self.held = None;
        self.from = seconds;
        self.ended = false;
    }

    /// The next picture, or none at the end of the file.
    pub fn read(&mut self) -> Option<Picture> {
        loop {
            while let Some(picture) = self.ready.pop_front() {
                if picture.at <= self.from {
                    // A later one may still be the one on show at the time jumped to.
                    self.held = Some(picture);
                    continue;
                }
                self.from = f64::NEG_INFINITY;
                if let Some(held) = self.held.take() {
                    self.ready.push_front(picture);
                    return Some(held);
                }
                return Some(picture);
            }
            if self.ended {
                self.from = f64::NEG_INFINITY;
                return self.held.take();
            }
            self.decode_more();
        }
    }

    /// Hand the decoder the next sample of the file, or tell it the file is over.
    fn decode_more(&mut self) {
        match &mut self.source {
            Source::Mp4 { samples, next } => {
                let Some(sample) = samples.get(*next) else {
                    self.decoder.flush(&mut self.ready);
                    self.ended = true;
                    return;
                };
                *next += 1;
                let data = &self.bytes[sample.start..sample.start + sample.len];
                // A sample that does not decode is passed over, as a player does.
                let _ = self.decoder.feed(data, sample.at, &mut self.ready);
            }
            Source::Mkv {
                file,
                track,
                tick,
                frame,
                awaiting_key,
                ..
            } => loop {
                if !matches!(file.next_frame(frame), Ok(true)) {
                    self.decoder.flush(&mut self.ready);
                    self.ended = true;
                    return;
                }
                if frame.track != *track {
                    continue;
                }
                if *awaiting_key && frame.is_keyframe == Some(false) {
                    continue;
                }
                *awaiting_key = false;
                let at = frame.timestamp as f64 * *tick;
                let _ = self.decoder.feed(&frame.data, at, &mut self.ready);
                return;
            },
        }
    }
}

/// What the thread that decodes tells whoever shows the pictures.
pub enum Told {
    /// The file is open, or its pictures cannot be shown.
    Opened(Result<VideoInfo, Unshown>),
    /// A picture is there where none was: at the start, or after a jump.
    Picture,
}

/// How many decoded pictures wait to be shown.
const AHEAD: usize = 4;
/// A time asked for this far ahead of the last one is a jump, not the film going on.
const JUMP: f64 = 1.5;

struct Queue {
    pictures: VecDeque<Picture>,
    jump: Option<f64>,
    /// The time last asked for.
    asked: f64,
    /// Nothing was taken yet: the first picture is on show before its own time.
    fresh: bool,
    ended: bool,
    closed: bool,
}

type Shared = (Mutex<Queue>, Condvar);

fn locked(queue: &Mutex<Queue>) -> MutexGuard<'_, Queue> {
    queue.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The pictures of a film, decoded on a thread of their own a little ahead of the time they
/// are shown at. The thread ends when this is dropped.
pub struct Frames {
    shared: Arc<Shared>,
}

impl Frames {
    /// Open `bytes` and start decoding. `told` is called on the thread that does it.
    pub fn start(bytes: Arc<Vec<u8>>, told: impl Fn(Told) + Send + 'static) -> Self {
        let shared = Arc::new((
            Mutex::new(Queue {
                pictures: VecDeque::new(),
                jump: None,
                asked: 0.,
                fresh: true,
                ended: false,
                closed: false,
            }),
            Condvar::new(),
        ));
        let theirs = shared.clone();
        let spawned = std::thread::Builder::new()
            .name("film".into())
            .spawn(move || decode(&theirs, bytes, &told));
        if spawned.is_err() {
            locked(&shared.0).closed = true;
        }
        Self { shared }
    }

    /// The picture on show at `position`, if it is another one than the last taken: the
    /// newest decoded picture at or before that time. A time before the last one asked
    /// for, or far after it, starts the decoding again from there.
    pub fn take(&self, position: f64) -> Option<Picture> {
        let (queue, wake) = &*self.shared;
        let mut queue = locked(queue);
        let jumped = position < queue.asked - 0.05 || position > queue.asked + JUMP;
        queue.asked = position;
        if jumped {
            queue.pictures.clear();
            queue.jump = Some(position);
            queue.fresh = true;
            wake.notify_all();
            return None;
        }
        let mut latest = None;
        while queue
            .pictures
            .front()
            .is_some_and(|picture| picture.at <= position + 0.001)
        {
            latest = queue.pictures.pop_front();
        }
        if latest.is_none() && queue.fresh {
            latest = queue.pictures.pop_front();
        }
        if latest.is_some() {
            queue.fresh = false;
            wake.notify_all();
        }
        latest
    }
}

impl Drop for Frames {
    fn drop(&mut self) {
        locked(&self.shared.0).closed = true;
        self.shared.1.notify_all();
    }
}

/// The decoding thread: keeps a few pictures ready and sleeps while they are.
fn decode(shared: &Shared, bytes: Arc<Vec<u8>>, told: &dyn Fn(Told)) {
    let mut reader = match VideoReader::open(bytes) {
        Ok(reader) => reader,
        Err(why) => {
            told(Told::Opened(Err(why)));
            return;
        }
    };
    told(Told::Opened(Ok(reader.info())));
    let (queue, wake) = shared;
    loop {
        let jump = {
            let mut queue = locked(queue);
            loop {
                if queue.closed {
                    return;
                }
                if let Some(to) = queue.jump.take() {
                    queue.ended = false;
                    break Some(to);
                }
                if !queue.ended && queue.pictures.len() < AHEAD {
                    break None;
                }
                queue = wake.wait(queue).unwrap_or_else(PoisonError::into_inner);
            }
        };
        if let Some(to) = jump {
            reader.seek(to);
        }
        let picture = reader.read();
        let mut queue = locked(queue);
        // Asked for another time meanwhile: this picture is of the old one.
        if queue.jump.is_some() {
            continue;
        }
        match picture {
            Some(picture) => {
                let first = queue.pictures.is_empty();
                queue.pictures.push_back(picture);
                drop(queue);
                if first {
                    told(Told::Picture);
                }
            }
            None => queue.ended = true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Arc<Vec<u8>> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/previews")
            .join(name);
        Arc::new(std::fs::read(path).expect("the fixture"))
    }

    /// (red, green, blue) in the middle of a picture.
    fn middle(picture: &Picture) -> (u8, u8, u8) {
        let at = ((picture.height / 2 * picture.width + picture.width / 2) * 4) as usize;
        (picture.bgra[at + 2], picture.bgra[at + 1], picture.bgra[at])
    }

    fn is_red((red, green, blue): (u8, u8, u8)) -> bool {
        red > 200 && green < 60 && blue < 60
    }

    fn is_blue((red, green, blue): (u8, u8, u8)) -> bool {
        blue > 200 && red < 60 && green < 60
    }

    // The fixtures are a second of ten pictures of 64 by 48, five red and five blue, a key
    // frame every five:
    //   ffmpeg -f lavfi -i color=c=red:s=64x48:r=10:d=0.5 -f lavfi -i color=c=blue:s=64x48:r=10:d=0.5
    //     [-f lavfi -i sine=f=440:d=1] -filter_complex "[0][1]concat=n=2:v=1:a=0,format=yuv420p[v]" -map "[v]"
    //     bars.mp4:      -map 2:a -c:v libx264 -bf 2 -g 5 -c:a aac -b:a 32k -movflags +faststart
    //     bars-vp8.webm: -c:v libvpx -g 5 -b:v 50k
    //     bars-vp9.webm: -map 2:a -c:v libvpx-vp9 -g 5 -b:v 50k -c:a libopus -b:a 24k
    //     bars-av1.webm, bars-av1.mp4: -c:v libaom-av1 -cpu-used 8 -g 5 -b:v 50k
    const FILES: [(&str, Codec); 5] = [
        ("bars.mp4", Codec::H264),
        ("bars-vp8.webm", Codec::Vp8),
        ("bars-vp9.webm", Codec::Vp9),
        ("bars-av1.webm", Codec::Av1),
        ("bars-av1.mp4", Codec::Av1),
    ];

    #[test]
    fn reads_the_pictures_of_each_codec_in_the_order_they_are_shown() {
        for (name, codec) in FILES {
            let mut reader =
                VideoReader::open(fixture(name)).unwrap_or_else(|e| panic!("{name}: {e:?}"));
            let info = reader.info();
            assert_eq!(
                (info.width, info.height, info.codec),
                (64, 48, codec),
                "{name}"
            );
            let duration = info
                .duration
                .unwrap_or_else(|| panic!("{name}: a duration"));
            assert!((duration - 1.).abs() < 0.11, "{name}: {duration}");
            let mut pictures = Vec::new();
            while let Some(picture) = reader.read() {
                pictures.push(picture);
            }
            assert_eq!(pictures.len(), 10, "{name}");
            for (index, picture) in pictures.iter().enumerate() {
                assert!(
                    (picture.at - index as f64 / 10.).abs() < 0.011,
                    "{name}: {index} at {}",
                    picture.at
                );
                assert_eq!((picture.width, picture.height), (64, 48), "{name}");
                let color = middle(picture);
                if index < 5 {
                    assert!(is_red(color), "{name}: {index} is {color:?}");
                } else {
                    assert!(is_blue(color), "{name}: {index} is {color:?}");
                }
            }
        }
    }

    #[test]
    fn a_jump_gives_the_picture_on_show_at_its_time() {
        for (name, _) in FILES {
            let mut reader = VideoReader::open(fixture(name)).unwrap();
            // Past a key frame, before one, just after one, and back to the start; each time
            // is between two pictures (those of the file with sound start 7 ms late).
            for (seconds, at, red) in [
                (0.76, 0.7, false),
                (0.25, 0.2, true),
                (0.49, 0.4, true),
                (0.55, 0.5, false),
                (0.05, 0., true),
            ] {
                reader.seek(seconds);
                let picture = reader
                    .read()
                    .unwrap_or_else(|| panic!("{name}: a picture at {seconds}"));
                assert!(
                    (picture.at - at).abs() < 0.011,
                    "{name}: {seconds} gave {}",
                    picture.at
                );
                assert_eq!(is_red(middle(&picture)), red, "{name}: {seconds}");
                let next = reader
                    .read()
                    .unwrap_or_else(|| panic!("{name}: one after {seconds}"));
                assert!(
                    (next.at - at - 0.1).abs() < 0.011,
                    "{name}: after {seconds} came {}",
                    next.at
                );
            }
            // Past the end: the last picture, and then nothing.
            reader.seek(5.);
            assert!((reader.read().unwrap().at - 0.9).abs() < 0.011, "{name}");
            assert!(reader.read().is_none(), "{name}");
        }
    }

    #[test]
    fn a_file_without_pictures_it_can_decode_is_turned_down() {
        assert!(VideoReader::open(Arc::new(b"not a film at all".to_vec())).is_err());
        assert!(VideoReader::open(fixture("tone.m4a")).is_err());
        assert!(VideoReader::open(fixture("tone.weba")).is_err());
    }

    #[test]
    fn pictures_are_decoded_ahead_and_taken_by_their_time() {
        let (tell, told) = std::sync::mpsc::channel();
        let frames = Frames::start(fixture("bars.mp4"), move |told| {
            let _ = tell.send(matches!(told, Told::Opened(Ok(_)) | Told::Picture));
        });
        let wait = || {
            told.recv_timeout(std::time::Duration::from_secs(20))
                .expect("word of it")
        };
        // Opened, then the first picture, which is on show from the start.
        assert!(wait());
        assert!(wait());
        let first = frames.take(0.).expect("the first picture");
        assert!(first.at.abs() < 0.011 && is_red(middle(&first)));
        assert!(
            frames.take(0.).is_none(),
            "the same picture is not given twice"
        );
        // The film goes on: later pictures come as their time does, older ones are passed over.
        let later = loop {
            match frames.take(0.35) {
                Some(picture) if picture.at > 0.25 => break picture,
                _ => std::thread::sleep(std::time::Duration::from_millis(5)),
            }
        };
        assert!((later.at - 0.3).abs() < 0.011);
        // A jump back and one far ahead start again from the picture on show there.
        for (to, at, red) in [(0.1, 0.1, true), (5., 0.9, false)] {
            assert!(frames.take(to).is_none());
            let picture = loop {
                match frames.take(to) {
                    Some(picture) => break picture,
                    None => std::thread::sleep(std::time::Duration::from_millis(5)),
                }
            };
            assert!((picture.at - at).abs() < 0.011, "{to} gave {}", picture.at);
            assert_eq!(is_red(middle(&picture)), red);
        }
    }

    #[test]
    fn a_file_without_pictures_is_said_to_have_none() {
        let (tell, told) = std::sync::mpsc::channel();
        let _frames = Frames::start(fixture("tone.m4a"), move |told| {
            let _ = tell.send(matches!(told, Told::Opened(Err(_))));
        });
        assert!(
            told.recv_timeout(std::time::Duration::from_secs(20))
                .expect("word of it")
        );
    }
}
