//! The sink of Windows and macOS: the system's default output device (WASAPI, Core Audio),
//! through cpal. The device plays at a rate and with channels of its own, which is what
//! the sink says it takes; the player brings the sound to them.
//!
//! The device fetches the sound on a thread of cpal's and says, each time, when what it
//! fetches will be heard: that is the clock.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use super::sink::{Feed, Heard, Sink, SoundFormat};

/// A stream to the default output device.
pub struct DeviceSink {
    feed: Arc<Feed>,
    heard: Arc<Mutex<Heard>>,
    lost: Arc<AtomicBool>,
    stream: cpal::Stream,
    running: bool,
}

impl DeviceSink {
    /// Opens the default output device as it is set up; `None` where there is none, or it
    /// cannot be opened.
    pub fn open() -> Option<Self> {
        let device = cpal::default_host().default_output_device()?;
        let supported = device.default_output_config().ok()?;
        let config = supported.config();
        let format = SoundFormat {
            rate: config.sample_rate,
            channels: usize::from(config.channels),
        };
        if format.rate == 0 || format.channels == 0 {
            return None;
        }
        let feed = Feed::new(format);
        let heard = Arc::new(Mutex::new(Heard::new(format.rate)));
        let lost = Arc::new(AtomicBool::new(false));
        let parts = (feed.clone(), heard.clone(), lost.clone());
        let stream = match supported.sample_format() {
            cpal::SampleFormat::F32 => stream::<f32>(&device, config, parts),
            cpal::SampleFormat::I16 => stream::<i16>(&device, config, parts),
            cpal::SampleFormat::U16 => stream::<u16>(&device, config, parts),
            cpal::SampleFormat::I32 => stream::<i32>(&device, config, parts),
            cpal::SampleFormat::U8 => stream::<u8>(&device, config, parts),
            cpal::SampleFormat::F64 => stream::<f64>(&device, config, parts),
            _ => None,
        }?;
        // Halted until the sound is let run (a stream may start running as it is made).
        stream.pause().ok()?;
        Some(Self {
            feed,
            heard,
            lost,
            stream,
            running: false,
        })
    }

    fn clock(&self) -> std::sync::MutexGuard<'_, Heard> {
        self.heard
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

type Parts = (Arc<Feed>, Arc<Mutex<Heard>>, Arc<AtomicBool>);

/// A stream of the device's kind of sample, fed from the feed.
fn stream<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    parts: Parts,
) -> Option<cpal::Stream>
where
    T: cpal::SizedSample + cpal::FromSample<f32>,
{
    let (feed, heard, lost) = parts;
    let channels = feed.format().channels;
    let mut samples = Vec::<f32>::new();
    let fetch = move |out: &mut [T], info: &cpal::OutputCallbackInfo| {
        // Silence where there is no sound: the device takes a full buffer every time.
        samples.clear();
        samples.resize(out.len(), 0.);
        let before = feed.fetched();
        let frames = feed.fetch(&mut samples[..out.len() / channels * channels]);
        for (out, sample) in out.iter_mut().zip(&samples) {
            *out = T::from_sample(*sample);
        }
        if frames > 0 {
            // The first of these frames is heard when the device says this buffer is.
            let stamp = info.timestamp();
            let ahead = stamp.playback.saturating_duration_since(stamp.callback);
            let mut heard = heard
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            heard.mark(before as f64, Instant::now() + ahead);
        }
    };
    let failed = move |error: cpal::Error| {
        // A device that was changed for another keeps the stream; anything else that is no
        // mere gap in the sound ends it.
        if !matches!(
            error.kind(),
            cpal::ErrorKind::DeviceChanged | cpal::ErrorKind::Xrun
        ) {
            lost.store(true, Ordering::SeqCst);
        }
    };
    device.build_output_stream(config, fetch, failed, None).ok()
}

impl Sink for DeviceSink {
    fn format(&self) -> SoundFormat {
        self.feed.format()
    }

    fn write(&mut self, samples: &[f32]) -> usize {
        self.feed.push(samples)
    }

    fn heard(&mut self) -> u64 {
        let fetched = self.feed.fetched();
        self.clock().at(Instant::now(), fetched)
    }

    fn run(&mut self, running: bool) {
        if running == self.running {
            return;
        }
        Sink::heard(self);
        self.running = running;
        self.feed.set_running(running);
        let done = if running {
            self.stream.play()
        } else {
            self.stream.pause()
        };
        if done.is_err() {
            self.lost.store(true, Ordering::SeqCst);
        }
        self.clock().run(running, Instant::now());
    }

    fn empty(&mut self) {
        // What the device has fetched already (some hundredths of a second) is still heard.
        self.feed.clear();
        self.clock().reset(Instant::now());
    }

    fn set_volume(&mut self, volume: f32) {
        self.feed.set_volume(volume);
    }

    fn lost(&self) -> bool {
        self.lost.load(Ordering::SeqCst)
    }
}
