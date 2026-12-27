//! Where decoded sound goes, and the clock of what has been heard of it.
//!
//! A [`Sink`] takes interleaved samples, lets them be heard in order and counts the frames
//! that were: a player's time is that count. [`ClockSink`] is the one with no device behind
//! it, which "plays" against a clock: the system's where no sound device or server is there,
//! and one moved by hand in tests. The sinks with a device ([`Feed`] and [`Heard`] are their
//! common parts) are in the modules of their systems.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How much sound a sink keeps waiting, in seconds: enough to bridge the player's ticks, and
/// short, since a change of the speed is heard only behind it.
pub const QUEUED_SECONDS: f64 = 0.1;

/// The rate and channels of interleaved samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SoundFormat {
    /// Frames per second.
    pub rate: u32,
    /// Samples per frame.
    pub channels: usize,
}

impl SoundFormat {
    /// The frames of a stretch of time.
    pub fn frames(&self, seconds: f64) -> usize {
        (seconds * f64::from(self.rate)).round() as usize
    }
}

/// An output of sound.
pub trait Sink {
    /// The samples it takes.
    fn format(&self) -> SoundFormat;
    /// Queues frames behind the ones queued before and says how many of them it took: all,
    /// or as many as it has room for.
    fn write(&mut self, samples: &[f32]) -> usize;
    /// The frames heard since the sink was made or last emptied.
    fn heard(&mut self) -> u64;
    /// Lets the sound run or halts it; halted, what is queued stays queued and no time passes.
    fn run(&mut self, running: bool);
    /// Drops what is queued and not heard yet; frames are counted from zero again.
    fn empty(&mut self);
    /// How loud what is heard from now on is, from 0 to 1.
    fn set_volume(&mut self, volume: f32);
    /// The device or the server behind the sink is gone.
    fn lost(&self) -> bool {
        false
    }
}

/// The time a [`ClockSink`] plays against.
#[derive(Clone)]
enum Clock {
    System(Instant),
    Manual(Arc<AtomicU64>),
}

impl Clock {
    fn now(&self) -> Duration {
        match self {
            Self::System(start) => start.elapsed(),
            Self::Manual(nanos) => Duration::from_nanos(nanos.load(Ordering::SeqCst)),
        }
    }
}

/// A clock moved by hand, and what the sink it drives was given: for tests.
#[derive(Clone)]
pub struct SinkProbe {
    nanos: Arc<AtomicU64>,
    seen: Arc<Mutex<Seen>>,
}

/// What a [`ClockSink`] was given.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Seen {
    /// Every sample written, also the ones dropped unheard.
    pub samples: Vec<f32>,
    pub volume: f32,
    pub running: bool,
    /// How often it was emptied.
    pub emptied: usize,
}

impl SinkProbe {
    /// Lets time pass.
    pub fn advance(&self, by: Duration) {
        self.nanos.fetch_add(by.as_nanos() as u64, Ordering::SeqCst);
    }

    pub fn seen(&self) -> MutexGuard<'_, Seen> {
        self.seen
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// A sink with no device: the frames written to it are "heard" as a clock runs.
pub struct ClockSink {
    format: SoundFormat,
    clock: Clock,
    written: u64,
    /// The frames heard at `since`, or now where the sink is halted.
    heard: u64,
    /// When the sound was let run, or last caught up with all that was written.
    since: Option<Duration>,
    seen: Option<Arc<Mutex<Seen>>>,
}

/// The frames heard in a stretch of time.
fn frames_in(time: Duration, rate: u32) -> u64 {
    (time.as_nanos() * u128::from(rate) / 1_000_000_000) as u64
}

impl ClockSink {
    /// A sink that plays against the system's clock: sound with no device to hear it on.
    pub fn system(format: SoundFormat) -> Self {
        Self {
            format,
            clock: Clock::System(Instant::now()),
            written: 0,
            heard: 0,
            since: None,
            seen: None,
        }
    }

    /// A sink whose time passes only when its probe says so.
    pub fn manual(format: SoundFormat) -> (Self, SinkProbe) {
        let nanos = Arc::new(AtomicU64::new(0));
        let seen = Arc::new(Mutex::new(Seen {
            volume: 1.,
            ..Seen::default()
        }));
        let probe = SinkProbe {
            nanos: nanos.clone(),
            seen: seen.clone(),
        };
        let sink = Self {
            format,
            clock: Clock::Manual(nanos),
            written: 0,
            heard: 0,
            since: None,
            seen: Some(seen),
        };
        (sink, probe)
    }

    fn seen(&self, change: impl FnOnce(&mut Seen)) {
        if let Some(seen) = &self.seen {
            change(&mut seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner()));
        }
    }

    /// The frames heard by now; where they are all that was written, time starts anew from
    /// here, so it does not run ahead of the sound.
    fn heard_now(&mut self) -> u64 {
        let Some(since) = self.since else {
            return self.heard;
        };
        let now = self.clock.now();
        let heard = self.heard + frames_in(now.saturating_sub(since), self.format.rate);
        if heard >= self.written {
            self.heard = self.written;
            self.since = Some(now);
            return self.written;
        }
        heard
    }
}

impl Sink for ClockSink {
    fn format(&self) -> SoundFormat {
        self.format
    }

    fn write(&mut self, samples: &[f32]) -> usize {
        let waiting = (self.written - self.heard_now()) as usize;
        let room = self.format.frames(QUEUED_SECONDS).saturating_sub(waiting);
        let frames = (samples.len() / self.format.channels).min(room);
        self.written += frames as u64;
        self.seen(|seen| {
            seen.samples
                .extend_from_slice(&samples[..frames * self.format.channels])
        });
        frames
    }

    fn heard(&mut self) -> u64 {
        self.heard_now()
    }

    fn run(&mut self, running: bool) {
        self.heard = self.heard_now();
        self.since = running.then(|| self.clock.now());
        self.seen(|seen| seen.running = running);
    }

    fn empty(&mut self) {
        self.written = 0;
        self.heard = 0;
        self.since = self.since.map(|_| self.clock.now());
        self.seen(|seen| seen.emptied += 1);
    }

    fn set_volume(&mut self, volume: f32) {
        self.seen(|seen| seen.volume = volume);
    }
}

/// The samples waiting for a sound device, which fetches them on a thread of its own.
pub struct Feed {
    format: SoundFormat,
    state: Mutex<FeedState>,
}

struct FeedState {
    queue: VecDeque<f32>,
    volume: f32,
    /// The volume the last sample fetched went out at: a change is faded to over the next
    /// fetch, not stepped to (a step is a click).
    gain: f32,
    /// Frames fetched since the feed was last cleared.
    fetched: u64,
    running: bool,
}

impl Feed {
    pub fn new(format: SoundFormat) -> Arc<Self> {
        let state = FeedState {
            queue: VecDeque::new(),
            volume: 1.,
            gain: 1.,
            fetched: 0,
            running: false,
        };
        Arc::new(Self {
            format,
            state: Mutex::new(state),
        })
    }

    fn state(&self) -> MutexGuard<'_, FeedState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn format(&self) -> SoundFormat {
        self.format
    }

    /// Queues the frames there is room for, and says how many.
    pub fn push(&self, samples: &[f32]) -> usize {
        let channels = self.format.channels;
        let mut state = self.state();
        let room = self
            .format
            .frames(QUEUED_SECONDS)
            .saturating_sub(state.queue.len() / channels);
        let frames = (samples.len() / channels).min(room);
        state.queue.extend(&samples[..frames * channels]);
        frames
    }

    /// Moves queued frames into `out`, at the volume set, and says how many: the start of
    /// `out` is sound, the rest is left as it was. Nothing is fetched while halted.
    pub fn fetch(&self, out: &mut [f32]) -> usize {
        let channels = self.format.channels;
        let mut state = self.state();
        if !state.running {
            return 0;
        }
        let frames = (out.len() / channels).min(state.queue.len() / channels);
        if frames == 0 {
            return 0;
        }
        let step = (state.volume - state.gain) / frames as f32;
        for frame in out[..frames * channels].chunks_exact_mut(channels) {
            state.gain += step;
            for sample in frame {
                *sample = state.queue.pop_front().unwrap_or(0.) * state.gain;
            }
        }
        state.gain = state.volume;
        state.fetched += frames as u64;
        frames
    }

    /// Frames fetched since the feed was last cleared.
    pub fn fetched(&self) -> u64 {
        self.state().fetched
    }

    /// Frames waiting.
    pub fn queued(&self) -> usize {
        self.state().queue.len() / self.format.channels
    }

    pub fn clear(&self) {
        let mut state = self.state();
        state.queue.clear();
        state.fetched = 0;
    }

    pub fn set_volume(&self, volume: f32) {
        self.state().volume = volume.clamp(0., 1.);
    }

    pub fn set_running(&self, running: bool) {
        self.state().running = running;
    }
}

/// What has been heard of the frames a device fetched. The device says now and then how far
/// it is (`mark`); in between, the time passed says it.
#[derive(Debug, Clone, Copy)]
pub struct Heard {
    rate: u32,
    /// Frames heard at a moment.
    mark: Option<(f64, Instant)>,
    running: bool,
    last: u64,
}

impl Heard {
    pub fn new(rate: u32) -> Self {
        Self {
            rate,
            mark: None,
            running: false,
            last: 0,
        }
    }

    /// At `at`, which may lie ahead, `frames` had been heard (less than none while the first
    /// ones are still on their way out).
    pub fn mark(&mut self, frames: f64, at: Instant) {
        self.mark = Some((frames, at));
    }

    /// The frames heard at `now`: never more than were `fetched`, and never fewer than said
    /// before.
    pub fn at(&mut self, now: Instant, fetched: u64) -> u64 {
        if let Some((frames, at)) = self.mark {
            let passed = if !self.running {
                0.
            } else if now >= at {
                (now - at).as_secs_f64()
            } else {
                -(at - now).as_secs_f64()
            };
            let heard = (frames + passed * f64::from(self.rate)).max(0.) as u64;
            self.last = self.last.max(heard.min(fetched));
        }
        self.last
    }

    /// The sound runs or is halted from `now` on.
    pub fn run(&mut self, running: bool, now: Instant) {
        if running != self.running {
            // Halted, time stands where it is; let run, it goes on from there until the
            // device says where it is.
            self.mark = Some((self.last as f64, now));
            self.running = running;
        }
    }

    /// Nothing has been heard: the frames are counted anew.
    pub fn reset(&mut self, now: Instant) {
        self.last = 0;
        self.mark = Some((0., now));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STEREO: SoundFormat = SoundFormat {
        rate: 1000,
        channels: 2,
    };

    #[test]
    fn a_clock_sink_hears_what_it_was_given_as_its_clock_runs_and_no_more() {
        let (mut sink, probe) = ClockSink::manual(STEREO);
        // Room for a tenth of a second.
        assert_eq!(sink.write(&[0.5; 300]), 100);
        assert_eq!(sink.write(&[0.5; 20]), 0);
        // Halted, no time passes.
        probe.advance(Duration::from_millis(50));
        assert_eq!(sink.heard(), 0);
        sink.run(true);
        probe.advance(Duration::from_millis(30));
        assert_eq!(sink.heard(), 30);
        assert_eq!(sink.write(&[0.5; 100]), 30);
        // It does not run ahead of the sound, nor make up for a gap in it.
        probe.advance(Duration::from_millis(500));
        assert_eq!(sink.heard(), 130);
        assert_eq!(sink.write(&[0.5; 20]), 10);
        probe.advance(Duration::from_millis(4));
        assert_eq!(sink.heard(), 134);
        sink.run(false);
        probe.advance(Duration::from_millis(50));
        assert_eq!(sink.heard(), 134);
        sink.empty();
        let seen = probe.seen().clone();
        assert_eq!(
            (sink.heard(), seen.emptied, seen.samples.len()),
            (0, 1, 280)
        );
    }

    #[test]
    fn a_clock_sink_loses_no_time_between_two_looks() {
        let (mut sink, probe) = ClockSink::manual(SoundFormat {
            rate: 44_100,
            channels: 1,
        });
        sink.run(true);
        for _ in 0..1000 {
            sink.write(&[0.; 4410]);
            probe.advance(Duration::from_micros(700));
            sink.heard();
        }
        assert_eq!(sink.heard(), 30_870);
    }

    #[test]
    fn a_feed_hands_out_what_was_pushed_at_the_volume_set() {
        let feed = Feed::new(STEREO);
        assert_eq!(feed.push(&[1.; 400]), 100);
        let mut out = [9f32; 8];
        // Halted, nothing goes out.
        assert_eq!(feed.fetch(&mut out), 0);
        feed.set_running(true);
        assert_eq!(feed.fetch(&mut out), 4);
        assert_eq!(out, [1.; 8]);
        // A new volume is faded to over one fetch.
        feed.set_volume(0.5);
        assert_eq!(feed.fetch(&mut out), 4);
        assert_eq!(out, [0.875, 0.875, 0.75, 0.75, 0.625, 0.625, 0.5, 0.5]);
        assert_eq!((feed.fetched(), feed.queued()), (8, 92));
        // What is not there is not made up: the rest of the buffer stays.
        let mut long = [9f32; 400];
        assert_eq!(feed.fetch(&mut long), 92);
        assert_eq!((long[183], long[184]), (0.5, 9.));
        feed.clear();
        assert_eq!((feed.fetched(), feed.queued()), (0, 0));
    }

    #[test]
    fn what_was_heard_runs_on_between_two_marks_of_the_device() {
        let start = Instant::now();
        let ms = Duration::from_millis;
        let mut heard = Heard::new(1000);
        heard.run(true, start);
        // The first frames fetched are heard 20 ms later.
        heard.mark(0., start + ms(20));
        assert_eq!(heard.at(start + ms(10), 100), 0);
        assert_eq!(heard.at(start + ms(50), 100), 30);
        // Never more than were fetched, and never back.
        assert_eq!(heard.at(start + ms(500), 100), 100);
        heard.mark(60., start + ms(500));
        assert_eq!(heard.at(start + ms(501), 200), 100);
        // Halted, it stands.
        heard.run(false, start + ms(501));
        assert_eq!(heard.at(start + ms(900), 200), 100);
        heard.run(true, start + ms(900));
        assert_eq!(heard.at(start + ms(950), 200), 150);
        heard.reset(start + ms(950));
        assert_eq!(heard.at(start + ms(960), 200), 10);
    }
}
