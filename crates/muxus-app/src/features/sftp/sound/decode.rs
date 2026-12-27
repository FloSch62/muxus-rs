//! A sound file read into interleaved samples, with what its header says of it and seeking.
//!
//! The containers and codecs are symphonia's, and Opus is a decoder registered with it.
//! What a player must not hear is cut here, since the decoders differ in what they cut
//! themselves: the frames an encoder puts before the sound (Opus' pre-skip, the priming of
//! AAC in an MP4 whose edit list skips it) and the padding after it. A packet that cannot be
//! decoded is left out and the sound goes on behind it, as Chromium's does.

use std::io::Cursor;
use std::sync::Arc;

use symphonia::core::codecs::audio::well_known::{CODEC_ID_AAC, CODEC_ID_OPUS};
use symphonia::core::codecs::audio::{AudioCodecParameters, AudioDecoder, AudioDecoderOptions};
use symphonia::core::codecs::registry::CodecRegistry;
use symphonia::core::errors::Error;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::packet::Packet;
use symphonia::core::units::{Duration, TimeBase, Timestamp};

/// Frames decoded before the place sought and thrown away, so the decoder has found its
/// footing where the sound is heard again (Opus asks for 80 ms).
const PREROLL_SECONDS: f64 = 0.1;
/// The longest priming an AAC encoder is taken to have put before the sound of an MP4.
const LONGEST_PRIMING: i64 = 8192;

/// What the file says of its sound.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SoundInfo {
    /// Frames per second.
    pub rate: u32,
    /// Samples per frame.
    pub channels: usize,
    /// How many frames the sound has, where the file says so.
    pub frames: Option<u64>,
}

impl SoundInfo {
    /// The sound's length in seconds.
    pub fn duration(&self) -> Option<f64> {
        self.frames
            .map(|frames| frames as f64 / f64::from(self.rate))
    }
}

/// Why a file is not a sound that can be played here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unplayable(pub String);

impl std::fmt::Display for Unplayable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<Error> for Unplayable {
    fn from(error: Error) -> Self {
        Self(error.to_string())
    }
}

/// The file's bytes as symphonia reads them.
struct Bytes(Arc<Vec<u8>>);

impl AsRef<[u8]> for Bytes {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

/// The silence of a film without sound. It is played like a sound, so that such a film has
/// the same clock, the same end and the same controls as one with sound.
pub struct Silence {
    info: SoundInfo,
    at: u64,
}

impl Silence {
    /// Frames a second: there is nothing to hear, so few will do.
    const RATE: u32 = 8000;

    /// Silence that lasts `seconds`.
    pub fn of(seconds: f64) -> Self {
        Self {
            info: SoundInfo {
                rate: Self::RATE,
                channels: 1,
                frames: Some((seconds.max(0.) * f64::from(Self::RATE)).round() as u64),
            },
            at: 0,
        }
    }
}

/// What a player plays: the sound of a file, silence, or the sound of a film whose pictures
/// go on after it, with silence to their end.
pub enum Sound {
    File(Box<SoundReader>),
    Silence(Silence),
    Padded {
        reader: Box<SoundReader>,
        /// How many frames the sound and the silence after it have together.
        frames: u64,
        /// The frame the next read starts at.
        at: u64,
        /// The file's sound is over: silence from here.
        over: bool,
    },
}

impl From<SoundReader> for Sound {
    fn from(reader: SoundReader) -> Self {
        Self::File(Box::new(reader))
    }
}

impl From<Silence> for Sound {
    fn from(silence: Silence) -> Self {
        Self::Silence(silence)
    }
}

impl Sound {
    /// The sound of a film that lasts `seconds`: silence follows a sound that ends before
    /// the pictures do, so that the film's clock and its end are the pictures' too.
    pub fn of_film(reader: SoundReader, seconds: f64) -> Self {
        let info = reader.info();
        let frames = (seconds.max(0.) * f64::from(info.rate)).round() as u64;
        match info.frames {
            // A hundredth of a second is no silence to add.
            Some(has) if frames > has + u64::from(info.rate / 100) => Self::Padded {
                reader: Box::new(reader),
                frames,
                at: 0,
                over: false,
            },
            _ => reader.into(),
        }
    }

    pub fn info(&self) -> SoundInfo {
        match self {
            Self::File(reader) => reader.info(),
            Self::Silence(silence) => silence.info,
            Self::Padded { reader, frames, .. } => SoundInfo {
                frames: Some(*frames),
                ..reader.info()
            },
        }
    }

    /// As [`SoundReader::read`]; silence comes a tenth of a second at a time.
    pub fn read(&mut self, out: &mut Vec<f32>) -> Option<u64> {
        match self {
            Self::File(reader) => reader.read(out),
            Self::Silence(silence) => {
                let frames = silence.info.frames.unwrap_or_default();
                let start = silence.at.min(frames);
                let count = (frames - start).min(u64::from(Silence::RATE / 10));
                if count == 0 {
                    return None;
                }
                out.resize(out.len() + count as usize, 0.);
                silence.at = start + count;
                Some(start)
            }
            Self::Padded {
                reader,
                frames,
                at,
                over,
            } => {
                let info = reader.info();
                if !*over {
                    let had = out.len();
                    if let Some(start) = reader.read(out) {
                        *at = start + ((out.len() - had) / info.channels.max(1)) as u64;
                        return Some(start);
                    }
                    *over = true;
                    *at = (*at).max(info.frames.unwrap_or_default());
                }
                let start = (*at).min(*frames);
                let count = (*frames - start).min(u64::from(info.rate / 10));
                if count == 0 {
                    return None;
                }
                out.resize(out.len() + count as usize * info.channels, 0.);
                *at = start + count;
                Some(start)
            }
        }
    }

    /// As [`SoundReader::seek`].
    pub fn seek(&mut self, seconds: f64) {
        match self {
            Self::File(reader) => reader.seek(seconds),
            Self::Silence(silence) => {
                let frame = (seconds.max(0.) * f64::from(Silence::RATE)).round() as u64;
                silence.at = frame.min(silence.info.frames.unwrap_or_default());
            }
            Self::Padded {
                reader,
                frames,
                at,
                over,
            } => {
                let info = reader.info();
                let frame = (seconds.max(0.) * f64::from(info.rate)).round() as u64;
                *at = frame.min(*frames);
                // In the silence nothing of the file is read.
                *over = info.frames.is_some_and(|has| *at >= has);
                if !*over {
                    reader.seek(seconds);
                }
            }
        }
    }
}

/// An open sound file.
pub struct SoundReader {
    bytes: Arc<Vec<u8>>,
    extension: String,
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track: u32,
    time_base: TimeBase,
    /// Timestamps count frames (the time base is one frame), so they place a packet exactly.
    exact: bool,
    info: SoundInfo,
    /// The timestamp, in frames, of the sound's first frame.
    origin: i64,
    /// The frame the next packet starts at, where timestamps do not say it exactly.
    next: Option<i64>,
    /// The frame the file's first packet starts at, where its timestamp does not say it.
    first: Option<i64>,
    /// Frames before this one are not handed out: the start of the sound, or the place sought.
    from: u64,
    /// Packets starting before this frame are not even decoded (after a seek done by reading
    /// the file again from its start).
    skip_before: i64,
    /// The file has been read to its end, or to where reading it failed.
    ended: bool,
    /// The first frames of the sound, decoded when it was opened.
    opening: Option<(u64, Vec<f32>)>,
    samples: Vec<f32>,
}

impl SoundReader {
    /// Opens a sound file; `extension` is the file name's, a hint for telling the container.
    pub fn open(bytes: Arc<Vec<u8>>, extension: &str) -> Result<Self, Unplayable> {
        match Self::open_as_it_is(bytes.clone(), extension) {
            // The sound of a film is read whatever its pictures are.
            Err(why) => match without_picture_setup(&bytes) {
                Some(copy) => Self::open_as_it_is(Arc::new(copy), extension).map_err(|_| why),
                None => Err(why),
            },
            opened => opened,
        }
    }

    fn open_as_it_is(bytes: Arc<Vec<u8>>, extension: &str) -> Result<Self, Unplayable> {
        let (format, decoder, track, params) = open_stream(&bytes, extension)?;
        let rate = params.sample_rate.filter(|rate| *rate > 0);
        let channels = params
            .channels
            .as_ref()
            .map(|channels| channels.count())
            .filter(|n| *n > 0);
        let (format, decoder, rate, channels) = match (rate, channels) {
            (Some(rate), Some(channels)) => (format, decoder, rate, channels),
            // The header leaves it out: the first packet decoded says it.
            _ => {
                let (rate, channels) = first_spec(format, decoder, track)?;
                let (format, decoder, ..) = open_stream(&bytes, extension)?;
                (format, decoder, rate, channels)
            }
        };
        let found = format.tracks().iter().find(|t| t.id == track);
        let found = found.ok_or_else(|| Unplayable("the sound track is gone".into()))?;
        let one_frame =
            TimeBase::try_from_recip(rate).ok_or_else(|| Unplayable("no rate".into()))?;
        let time_base = found.time_base.unwrap_or(one_frame);
        let exact = time_base == one_frame;
        let to_frames = |ticks: u64| frames_of(time_base, rate, ticks as i64);
        let media = *format.media_info();
        let whole = media
            .duration
            .zip(media.time_base)
            .and_then(|(duration, base)| {
                let seconds = base.calc_duration(duration)?.as_secs_f64();
                Some((seconds * f64::from(rate)).round() as i64)
            });
        let in_track = found.duration.map(|duration| to_frames(duration.get()));
        let mut origin = 0;
        if params.codec == CODEC_ID_OPUS {
            // Ogg counts the pre-skip in its timestamps and names it the track's delay; WebM
            // has taken it off them already.
            origin = found.delay.map_or(0, i64::from);
        } else if params.codec == CODEC_ID_AAC
            && let (Some(track_frames), Some(whole)) = (in_track, whole)
            && (1..=LONGEST_PRIMING).contains(&(track_frames - whole))
            && format.format_info().short_name == "isomp4"
        {
            // The edit list of an MP4 starts the sound behind the encoder's priming, which
            // symphonia does not read: what the track is longer than the file says is it.
            origin = track_frames - whole;
        }
        let mut frames = match in_track.map(|frames| frames - origin).or(whole) {
            Some(frames) => Some(frames.max(0) as u64),
            None => measured(&bytes, extension, track, time_base, rate),
        };
        if format.format_info().short_name == "wave"
            && let Some(present) = wave_frames_present(&bytes)
        {
            frames = Some(frames.map_or(present, |frames| frames.min(present)));
        }
        // The first packet of an Opus stream in WebM starts its pre-skip before the sound,
        // which the timestamps, in milliseconds, say only roughly.
        let next = (params.codec == CODEC_ID_OPUS && !exact)
            .then(|| {
                params
                    .extra_data
                    .as_deref()
                    .and_then(pre_skip)
                    .map(|skip| -skip)
            })
            .flatten();
        let mut reader = Self {
            bytes,
            extension: extension.to_owned(),
            format,
            decoder,
            track,
            time_base,
            exact,
            info: SoundInfo {
                rate,
                channels,
                frames,
            },
            origin,
            next,
            first: next,
            from: 0,
            skip_before: i64::MIN,
            ended: false,
            opening: None,
            samples: Vec::new(),
        };
        // A file whose header reads well and whose sound does not (an MP4 cut off behind its
        // index) is no more playable than one without a header.
        let mut first = Vec::new();
        let start = reader
            .read(&mut first)
            .ok_or_else(|| Unplayable("nothing in the file decodes".into()))?;
        reader.opening = Some((start, first));
        Ok(reader)
    }

    pub fn info(&self) -> SoundInfo {
        self.info
    }

    /// Appends the frames of the next packet that has any to `out`, interleaved, and says
    /// which frame of the sound the first of them is; `None` at the end of the sound, which
    /// is also where a file stops that was cut off.
    pub fn read(&mut self, out: &mut Vec<f32>) -> Option<u64> {
        if let Some((start, samples)) = self.opening.take() {
            out.extend_from_slice(&samples);
            return Some(start);
        }
        if self.ended {
            return None;
        }
        loop {
            let packet = match self.format.next_packet() {
                Ok(Some(packet)) => packet,
                Ok(None) | Err(_) => {
                    self.ended = true;
                    return None;
                }
            };
            if packet.track_id != self.track {
                continue;
            }
            let stamp = frames_of(self.time_base, self.info.rate, packet.pts.get()) - self.origin;
            if stamp < self.skip_before {
                continue;
            }
            let decoded = match self.decoder.decode(&packet) {
                Ok(decoded) => decoded,
                Err(Error::DecodeError(_) | Error::IoError(_)) => {
                    self.next = None;
                    continue;
                }
                Err(_) => {
                    self.ended = true;
                    return None;
                }
            };
            let count = decoded.frames();
            if decoded.spec().channels().count() != self.info.channels {
                self.next = None;
                continue;
            }
            decoded.copy_to_vec_interleaved(&mut self.samples);
            let (start, mut first, mut end) = self.placed(&packet, stamp, count);
            self.next = Some(start + count as i64);
            // Not before the sound's start or the place sought, nor behind the sound's end.
            first = first.max(self.from as i64 - start);
            if let Some(frames) = self.info.frames {
                end = end.min(frames as i64 - start);
            }
            if first >= end {
                continue;
            }
            let channels = self.info.channels;
            out.extend_from_slice(
                &self.samples[first as usize * channels..end as usize * channels],
            );
            self.from = (start + end) as u64;
            return Some((start + first) as u64);
        }
    }

    /// Where the frames a packet was decoded into are in the sound, and which of them are its
    /// own: the frame of the first one decoded, and the range to keep among them.
    fn placed(&self, packet: &Packet, stamp: i64, count: usize) -> (i64, i64, i64) {
        let count = count as i64;
        if !self.exact {
            // Timestamps in milliseconds (WebM) place the first packet read after a seek to
            // a millisecond or two; the ones behind it follow it frame by frame.
            return (self.next.unwrap_or(stamp), 0, count);
        }
        let (own, before, after) = (
            packet.dur.get() as i64,
            packet.trim_start.get() as i64,
            packet.trim_end.get() as i64,
        );
        let whole = own + before + after;
        if whole > 0 && count >= whole {
            // The decoder left the trimming to its caller.
            (stamp, before, before + own)
        } else if count < whole {
            // It trimmed the packet itself: what is left starts behind the trimmed part.
            (stamp + before.min(whole - count), 0, count)
        } else {
            (stamp, 0, count)
        }
    }

    /// Goes to a time of the sound, in seconds: the next frame read is the one there.
    pub fn seek(&mut self, seconds: f64) {
        let rate = f64::from(self.info.rate);
        let mut frame = (seconds.max(0.) * rate).round() as u64;
        if let Some(frames) = self.info.frames {
            frame = frame.min(frames);
        }
        let start = frame as i64 + self.origin - (PREROLL_SECONDS * rate) as i64;
        let ticks = ticks_of(self.time_base, self.info.rate, start);
        let track_id = self.track;
        let to = || SeekTo::Timestamp {
            ts: Timestamp::new(ticks),
            track_id,
        };
        self.skip_before = i64::MIN;
        self.opening = None;
        self.next = None;
        if start <= 0 {
            // The start of the sound is the start of the file, read as when it was opened.
            if self.reopen() {
                self.next = self.first;
            }
        } else {
            // A reader that has been at the file's end does not always find back from there
            // (FLAC and MP4 do not): the file is opened anew.
            let mut there = !self.ended && self.format.seek(SeekMode::Accurate, to()).is_ok();
            if !there && self.reopen() {
                there = self.format.seek(SeekMode::Accurate, to()).is_ok();
                if !there && self.reopen() {
                    // The container cannot go there (WebM without an index it can use): the
                    // file is read from its start, and decoded from a second before the place.
                    self.skip_before = frame as i64 - i64::from(self.info.rate);
                }
            }
            self.decoder.reset();
        }
        self.ended = false;
        self.from = frame;
    }

    fn reopen(&mut self) -> bool {
        let Ok((format, decoder, ..)) = open_stream(&self.bytes, &self.extension) else {
            return false;
        };
        self.format = format;
        self.decoder = decoder;
        true
    }
}

type Stream = (
    Box<dyn FormatReader>,
    Box<dyn AudioDecoder>,
    u32,
    AudioCodecParameters,
);

/// The atoms of an MP4 file between `from` and `to`: the kind of each, where it starts,
/// where what it holds starts, and where it ends.
fn atoms(bytes: &[u8], mut from: usize, to: usize) -> Vec<([u8; 4], usize, usize, usize)> {
    let number = |at: usize, long: usize| -> Option<u64> {
        let digits = bytes.get(at..at + long)?;
        Some(
            digits
                .iter()
                .fold(0, |sum, digit| sum << 8 | u64::from(*digit)),
        )
    };
    let to = to.min(bytes.len());
    let mut found = Vec::new();
    while from + 8 <= to {
        let (Some(size), Some(kind)) = (number(from, 4), bytes.get(from + 4..from + 8)) else {
            break;
        };
        let (header, size) = match size {
            0 => (8, (to - from) as u64),
            1 => match number(from + 8, 8) {
                Some(size) => (16, size),
                None => break,
            },
            size => (8, size),
        };
        let end = from.saturating_add(usize::try_from(size).unwrap_or(usize::MAX));
        if size < header as u64 || end > to {
            break;
        }
        found.push((
            [kind[0], kind[1], kind[2], kind[3]],
            from,
            from + header,
            end,
        ));
        from = end;
    }
    found
}

/// A copy of an MP4 file in which the setup of its picture tracks is not to be found, where
/// the file has any. Symphonia reads that setup, which is of no use to the sound, and turns
/// the whole file down where it is longer than a kilobyte, as the one x265 writes is.
fn without_picture_setup(bytes: &[u8]) -> Option<Vec<u8>> {
    /// The entries of pictures whose setup symphonia reads, and what such an entry holds
    /// before its own atoms.
    const PICTURES: [&[u8; 4]; 8] = [
        b"avc1", b"avc3", b"hvc1", b"hev1", b"dvh1", b"dvhe", b"dvav", b"dva1",
    ];
    const ENTRY: usize = 78;
    if bytes.get(4..8) != Some(b"ftyp") {
        return None;
    }
    let inside = |kind: &[u8; 4], (from, to): (usize, usize)| -> Vec<(usize, usize)> {
        atoms(bytes, from, to)
            .into_iter()
            .filter(|atom| atom.0 == *kind)
            .map(|atom| (atom.2, atom.3))
            .collect()
    };
    let mut tables = inside(b"moov", (0, bytes.len()));
    for kind in [b"trak", b"mdia", b"minf", b"stbl", b"stsd"] {
        tables = tables
            .into_iter()
            .flat_map(|within| inside(kind, within))
            .collect();
    }
    let mut copy = None;
    for (from, to) in tables {
        // Behind the table's version, flags and count come its entries.
        for (kind, _, entry, end) in atoms(bytes, from + 8, to) {
            if !PICTURES.contains(&&kind) {
                continue;
            }
            for (kind, start, ..) in atoms(bytes, entry + ENTRY, end) {
                if kind == *b"avcC" || kind == *b"hvcC" {
                    copy.get_or_insert_with(|| bytes.to_vec())[start + 4..start + 8]
                        .copy_from_slice(b"free");
                }
            }
        }
    }
    copy
}

/// The container opened and a decoder made for its sound track.
fn open_stream(bytes: &Arc<Vec<u8>>, extension: &str) -> Result<Stream, Unplayable> {
    let source = MediaSourceStream::new(
        Box::new(Cursor::new(Bytes(bytes.clone()))),
        Default::default(),
    );
    let mut hint = Hint::new();
    if !extension.is_empty() {
        hint.with_extension(extension);
    }
    let format = symphonia::default::get_probe().probe(
        &hint,
        source,
        FormatOptions::default(),
        MetadataOptions::default(),
    )?;
    let track = format
        .default_track(TrackType::Audio)
        .ok_or_else(|| Unplayable("the file has no sound track".into()))?;
    let params = track
        .codec_params
        .as_ref()
        .and_then(|params| params.audio())
        .ok_or_else(|| Unplayable("the sound track does not say what it is".into()))?
        .clone();
    let id = track.id;
    let decoder = codecs().make_audio_decoder(&params, &AudioDecoderOptions::default())?;
    Ok((format, decoder, id, params))
}

/// symphonia's decoders and the one for Opus.
fn codecs() -> &'static CodecRegistry {
    static CODECS: std::sync::OnceLock<CodecRegistry> = std::sync::OnceLock::new();
    CODECS.get_or_init(|| {
        let mut codecs = CodecRegistry::new();
        symphonia::default::register_enabled_codecs(&mut codecs);
        codecs.register_audio_decoder::<symphonia_opus::OpusDecoder>();
        codecs
    })
}

/// The rate and channels of the first packet that decodes.
fn first_spec(
    mut format: Box<dyn FormatReader>,
    mut decoder: Box<dyn AudioDecoder>,
    track: u32,
) -> Result<(u32, usize), Unplayable> {
    while let Some(packet) = format.next_packet()? {
        if packet.track_id != track {
            continue;
        }
        if let Ok(decoded) = decoder.decode(&packet)
            && decoded.frames() > 0
        {
            return Ok((decoded.spec().rate(), decoded.spec().channels().count()));
        }
    }
    Err(Unplayable("nothing in the file decodes".into()))
}

/// The length of a sound whose file does not say it: where its last packet ends.
fn measured(
    bytes: &Arc<Vec<u8>>,
    extension: &str,
    track: u32,
    base: TimeBase,
    rate: u32,
) -> Option<u64> {
    let (mut format, ..) = open_stream(bytes, extension).ok()?;
    let mut end = None;
    while let Ok(Some(packet)) = format.next_packet() {
        if packet.track_id == track {
            let after = packet
                .pts
                .saturating_add(packet.dur)
                .saturating_add(Duration::ZERO);
            end = Some(end.map_or(after, |end: Timestamp| end.max(after)));
        }
    }
    end.map(|end| frames_of(base, rate, end.get()).max(0) as u64)
}

/// How many frames of a WAV file's samples are in the file, where it was cut off before the
/// end its header names.
fn wave_frames_present(bytes: &[u8]) -> Option<u64> {
    if bytes.get(..4)? != b"RIFF" || bytes.get(8..12)? != b"WAVE" {
        return None;
    }
    let (mut at, mut frame_bytes) = (12usize, None);
    loop {
        let id = bytes.get(at..at + 4)?;
        let length = u32::from_le_bytes(bytes.get(at + 4..at + 8)?.try_into().ok()?) as usize;
        let body = at + 8;
        if id == b"fmt " {
            let align = u16::from_le_bytes(bytes.get(body + 12..body + 14)?.try_into().ok()?);
            frame_bytes = Some(usize::from(align)).filter(|bytes| *bytes > 0);
        } else if id == b"data" {
            let present = bytes.len() - body;
            return (length > present).then_some((present / frame_bytes?) as u64);
        }
        at = body.checked_add(length)?.checked_add(length & 1)?;
    }
}

/// The pre-skip an Opus header (`OpusHead`) asks for, in frames at 48 kHz.
fn pre_skip(head: &[u8]) -> Option<i64> {
    let bytes = head.get(10..12)?;
    head.starts_with(b"OpusHead")
        .then(|| i64::from(u16::from_le_bytes([bytes[0], bytes[1]])))
}

/// Ticks of a time base as frames.
fn frames_of(base: TimeBase, rate: u32, ticks: i64) -> i64 {
    let (numer, denom) = (i128::from(base.numer.get()), i128::from(base.denom.get()));
    let scaled = i128::from(ticks) * numer * i128::from(rate);
    (scaled + denom / 2).div_euclid(denom) as i64
}

/// Frames as ticks of a time base, rounded down.
fn ticks_of(base: TimeBase, rate: u32, frames: i64) -> i64 {
    let (numer, denom) = (i128::from(base.numer.get()), i128::from(base.denom.get()));
    (i128::from(frames) * denom).div_euclid(numer * i128::from(rate)) as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn fixture(name: &str) -> Arc<Vec<u8>> {
        let path = format!(
            "{}/tests/fixtures/previews/{name}",
            env!("CARGO_MANIFEST_DIR")
        );
        Arc::new(std::fs::read(path).expect("the fixture"))
    }

    fn extension(name: &str) -> &str {
        name.rsplit('.').next().unwrap_or_default()
    }

    /// Everything from where the reader is: the frame of the first chunk, and the samples.
    fn rest(reader: &mut SoundReader) -> (Option<u64>, Vec<f32>) {
        let (mut first, mut samples) = (None, Vec::new());
        let mut expected = None;
        while let Some(start) = reader.read(&mut samples) {
            first.get_or_insert(start);
            if let Some(expected) = expected {
                assert_eq!(start, expected, "the chunks follow one another");
            }
            expected =
                Some(samples.len() as u64 / reader.info().channels as u64 + first.unwrap_or(0));
        }
        (first, samples)
    }

    /// The first channel's tone, as crossings of zero upwards per second.
    fn pitch(samples: &[f32], channels: usize, rate: u32) -> f64 {
        let mono: Vec<f32> = samples
            .chunks_exact(channels)
            .map(|frame| frame[0])
            .collect();
        let rising = mono
            .windows(2)
            .filter(|pair| pair[0] < 0. && pair[1] >= 0.)
            .count();
        rising as f64 * f64::from(rate) / mono.len() as f64
    }

    // The fixtures are a second of a 440 Hz tone, made with ffmpeg 6.1 from
    //   -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=1"
    // and, each with `-fflags +bitexact -flags:a +bitexact -map_metadata -1`:
    //   tone.wav   -ac 1 -ar 8000 -c:a pcm_s16le
    //   tone.mp3   -ac 1 -ar 22050 -c:a libmp3lame -b:a 32k -id3v2_version 0 -write_xing 1
    //   tone.flac  -ac 1 -ar 8000 -sample_fmt s16 -c:a flac -compression_level 12
    //   tone.ogg   -ac 2 -ar 44100 -c:a libvorbis -q:a 0
    //   tone.oga   -ac 1 -ar 22050 -c:a libvorbis -q:a 0 -f ogg
    //   tone.opus  -ac 2 -c:a libopus -b:a 24k
    //   tone.m4a   -ac 2 -ar 44100 -c:a aac -b:a 32k -movflags +faststart
    //   tone.aac   -ac 2 -ar 44100 -c:a aac -b:a 32k -f adts
    //   tone.weba  -ac 1 -c:a libopus -b:a 24k -f webm
    const TONES: [(&str, u32, usize, u64); 9] = [
        ("tone.wav", 8000, 1, 8000),
        ("tone.mp3", 22050, 1, 22050),
        ("tone.flac", 8000, 1, 8000),
        ("tone.ogg", 44100, 2, 44100),
        ("tone.oga", 22050, 1, 22050),
        ("tone.opus", 48000, 2, 48000),
        ("tone.m4a", 44100, 2, 44100),
        // Raw AAC has no header for its length: it is its 45 packets of 1024 frames.
        ("tone.aac", 44100, 2, 46080),
        // WebM says a length (1.008 s) that holds the padding of the last packet.
        ("tone.weba", 48000, 1, 48384),
    ];

    #[test]
    fn every_kind_of_sound_says_its_rate_channels_and_length_and_decodes_to_its_end() {
        for (name, rate, channels, frames) in TONES {
            let mut reader = SoundReader::open(fixture(name), extension(name)).expect(name);
            let info = reader.info();
            assert_eq!(
                (info.rate, info.channels, info.frames),
                (rate, channels, Some(frames)),
                "{name}"
            );
            let (first, samples) = rest(&mut reader);
            assert_eq!(first, Some(0), "{name}");
            assert_eq!(samples.len(), frames as usize * channels, "{name}");
            let heard = pitch(&samples, channels, rate);
            assert!((heard - 440.).abs() < 6., "{name}: {heard} Hz");
            let loudest = samples
                .iter()
                .fold(0f32, |max, sample| max.max(sample.abs()));
            assert!((0.08..0.2).contains(&loudest), "{name}: {loudest}");
        }
    }

    #[test]
    fn a_seek_lands_on_the_frame_asked_for_in_every_kind_of_sound() {
        for (name, rate, channels, frames) in TONES {
            let mut reader = SoundReader::open(fixture(name), extension(name)).expect(name);
            let (_, whole) = rest(&mut reader);
            for seconds in [0.5, 0.25, 0.9, 0.] {
                reader.seek(seconds);
                let at = (seconds * f64::from(rate)).round() as u64;
                let (first, samples) = rest(&mut reader);
                assert_eq!(first, Some(at), "{name} at {seconds}");
                assert_eq!(
                    samples.len(),
                    (frames - at) as usize * channels,
                    "{name} at {seconds}"
                );
                // The same sound as when it is decoded from its start, where the container
                // counts in frames (WebM counts in milliseconds).
                if name == "tone.weba" && seconds > 0. {
                    assert!(
                        (pitch(&samples, channels, rate) - 440.).abs() < 6.,
                        "{name}"
                    );
                    continue;
                }
                let from = at as usize * channels;
                let far = samples
                    .iter()
                    .zip(&whole[from..])
                    .take(2000)
                    .fold(0f32, |max, (a, b)| max.max((a - b).abs()));
                assert!(far < 0.02, "{name} at {seconds}: off by {far}");
            }
            // Behind the end there is nothing.
            reader.seek(7.);
            assert_eq!(rest(&mut reader), (None, Vec::new()), "{name}");
        }
    }

    #[test]
    fn a_file_that_is_no_sound_is_unplayable() {
        let noise: Vec<u8> = (0..20_000u32)
            .map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8)
            .collect();
        assert!(SoundReader::open(Arc::new(noise), "mp3").is_err());
        assert!(SoundReader::open(Arc::new(Vec::new()), "wav").is_err());
        assert!(SoundReader::open(fixture("titled.pdf"), "ogg").is_err());
    }

    #[test]
    fn a_seek_in_the_middle_of_reading_lands_as_one_from_the_end_does() {
        for (name, rate, channels, frames) in TONES {
            let mut reader = SoundReader::open(fixture(name), extension(name)).expect(name);
            let mut samples = Vec::new();
            assert_eq!(reader.read(&mut samples), Some(0), "{name}");
            for seconds in [0.75, 0., 0.5] {
                reader.seek(seconds);
                let at = (seconds * f64::from(rate)).round() as u64;
                samples.clear();
                assert_eq!(reader.read(&mut samples), Some(at), "{name} at {seconds}");
                assert!(
                    !samples.is_empty() && samples.len() % channels == 0,
                    "{name}"
                );
            }
            let (_, rest) = rest(&mut reader);
            let half = (0.5 * f64::from(rate)).round() as u64;
            assert_eq!(
                (samples.len() + rest.len()) / channels,
                (frames - half) as usize,
                "{name}"
            );
        }
    }

    // tone-main.m4a is tone.m4a's command with `-profile:a aac_main`. Chromium plays the
    // Main profile, as it does HE-AAC and AAC of more than two channels; symphonia's decoder
    // is for the Low Complexity profile in mono and stereo only (`aac: aac too complex`).
    #[test]
    fn aac_of_a_kind_the_decoder_does_not_know_is_unplayable() {
        let error = SoundReader::open(fixture("tone-main.m4a"), "m4a")
            .err()
            .expect("no decoder");
        assert_eq!(error.0, "unsupported feature: aac: aac too complex");
        // HE-AAC as an MP4 names it: an AudioSpecificConfig of object type 5 (SBR) over a
        // Low Complexity core, 22.05 kHz doubled to 44.1 kHz, two channels.
        let mut params = AudioCodecParameters::new();
        params
            .for_codec(CODEC_ID_AAC)
            .with_extra_data(Box::new([0x2b, 0x92, 0x08, 0x00]));
        let made = codecs().make_audio_decoder(&params, &AudioDecoderOptions::default());
        assert_eq!(
            made.err().map(|error| error.to_string()),
            Some("unsupported feature: aac: aac too complex".into())
        );
    }

    #[test]
    fn a_file_cut_off_plays_up_to_where_it_stops() {
        for (name, rate, channels, frames) in TONES {
            let bytes = fixture(name);
            let half = Arc::new(bytes[..bytes.len() / 2].to_vec());
            let opened = SoundReader::open(half, extension(name));
            match name {
                // A file that says its length in its header keeps saying it (MP3), one whose
                // length is what there is of it gets shorter (WAV, raw AAC).
                "tone.wav" | "tone.mp3" | "tone.aac" => {
                    let mut reader = opened.expect(name);
                    let says = reader.info().frames.expect("a length");
                    let (first, samples) = rest(&mut reader);
                    let got = samples.len() / channels;
                    assert_eq!(first, Some(0), "{name}");
                    assert!(
                        got > frames as usize * 2 / 5 && got <= frames as usize / 2,
                        "{name}: {got}"
                    );
                    match name {
                        "tone.mp3" => assert_eq!(says, frames),
                        "tone.wav" => assert_eq!(says, got as u64),
                        // The packet the cut went through is counted and does not decode.
                        _ => assert!(
                            says >= got as u64 && says - got as u64 <= 1024,
                            "{name}: {says}"
                        ),
                    }
                    assert!(
                        (pitch(&samples, channels, rate) - 440.).abs() < 12.,
                        "{name}"
                    );
                }
                // symphonia's readers of these do not open a file this short that was cut
                // off (Ogg and FLAC do from some 64 KB on; MP4 needs all of its samples, WebM
                // all of its segment).
                _ => assert!(opened.is_err(), "{name}"),
            }
        }
    }

    #[test]
    fn a_damaged_stretch_is_left_out_and_the_sound_goes_on_behind_it() {
        // (An Ogg file this short does not open with a damaged page: its reader looks for the
        // sound's end through all of it. One of 50 KB does, and plays on behind the damage.)
        for name in ["tone.mp3", "tone.flac"] {
            let mut bytes = fixture(name).to_vec();
            let (from, to) = (bytes.len() * 70 / 100, bytes.len() * 80 / 100);
            for (i, byte) in bytes[from..to].iter_mut().enumerate() {
                *byte = (i as u32).wrapping_mul(2_654_435_761).to_be_bytes()[0];
            }
            let mut reader = SoundReader::open(Arc::new(bytes), extension(name)).expect(name);
            let info = reader.info();
            let (mut samples, mut chunks) = (Vec::new(), Vec::new());
            while let Some(start) = reader.read(&mut samples) {
                chunks.push((start, samples.len() / info.channels));
                samples.clear();
            }
            let frames = info.frames.expect("a length") as usize;
            let got: usize = chunks.iter().map(|(_, frames)| frames).sum();
            assert!(
                got < frames && got > frames / 2,
                "{name}: {got} of {frames}"
            );
            let (last, count) = chunks[chunks.len() - 1];
            assert!(
                last as usize + count > frames * 85 / 100,
                "{name}: ends at {}",
                last as usize + count
            );
        }
    }

    /// No test of the client's: a film's sound that ends before its pictures is followed by
    /// silence to their end, so that the film is as long as the engine says it is.
    #[test]
    fn the_sound_of_a_longer_film_goes_on_as_silence() {
        let reader = SoundReader::open(fixture("tone.wav"), "wav").expect("the tone");
        let rate = reader.info().rate;
        let has = reader.info().frames.expect("its length");
        let mut sound = Sound::of_film(reader, 2.5);
        let frames = (2.5 * f64::from(rate)) as u64;
        assert_eq!(sound.info().frames, Some(frames));
        let mut all = Vec::new();
        let mut next = 0;
        while let Some(start) = sound.read(&mut all) {
            assert_eq!(start, next, "each chunk starts where the last one ended");
            next = all.len() as u64;
        }
        assert_eq!(all.len() as u64, frames);
        assert!(all[..has as usize].iter().any(|sample| *sample != 0.));
        assert!(all[has as usize..].iter().all(|sample| *sample == 0.));
        // A jump into the silence, and one back into the sound.
        sound.seek(2.);
        let mut tail = Vec::new();
        assert_eq!(sound.read(&mut tail), Some(2 * u64::from(rate)));
        assert!(tail.iter().all(|sample| *sample == 0.));
        sound.seek(0.5);
        let mut middle = Vec::new();
        let start = sound.read(&mut middle).expect("the sound again");
        assert!(start <= u64::from(rate) / 2 && middle.iter().any(|sample| *sample != 0.));
        // A film no longer than its sound has the sound alone.
        let reader = SoundReader::open(fixture("tone.wav"), "wav").expect("the tone");
        assert!(matches!(Sound::of_film(reader, 1.), Sound::File(_)));
    }

    /// The sound of a film is read whatever its pictures are: the engine plays the sound of
    /// a film in HEVC, whose pictures it does not show.
    #[test]
    fn the_sound_of_a_film_is_read_whatever_its_pictures_are() {
        for name in ["bars-hevc.mp4", "bars.mp4", "bars-vp9.webm"] {
            let reader = SoundReader::open(fixture(name), extension(name));
            let reader = reader.unwrap_or_else(|why| panic!("{name}: {why:?}"));
            let seconds = reader.info().duration().expect("its length");
            assert!((seconds - 1.).abs() < 0.2, "{name} lasts {seconds}");
        }
    }
}
