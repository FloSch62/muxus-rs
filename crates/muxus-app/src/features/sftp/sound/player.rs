//! The sound of a file as a media element plays it: playing or paused, its time, its end,
//! its volume and its playback rate.
//!
//! [`SoundPlayer`] is what a page holds. It says what is wanted (play, pause, a place, a
//! volume, a rate) and reads the state back; a thread of its own decodes, brings the sound
//! to what the sink takes, feeds the sink and reads the time off it. Dropping the player
//! ends the thread, and the sink with it. [`Core`] is that thread's work without the
//! thread, a tick at a time.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[cfg(test)]
use super::decode::SoundReader;
use super::decode::{Sound, SoundInfo};
use super::sink::{ClockSink, Sink, SoundFormat};
use super::stretch::{Resample, Stretch, remix};

/// The playback rates a media element takes (`HTMLMediaElement::kMinPlaybackRate`,
/// `kMaxPlaybackRate`).
pub const SLOWEST: f64 = 0.0625;
pub const FASTEST: f64 = 16.;
/// How long the player's thread sleeps between two looks at a sound that is playing.
const TICK: Duration = Duration::from_millis(10);
/// A sink that has let nothing be heard for this long, though it has sound, is given up for
/// one that plays against the clock.
const STALLED: Duration = Duration::from_secs(3);

/// What a media element says of itself.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayerState {
    /// `currentTime`, in seconds.
    pub position: f64,
    /// `duration`, in seconds; 0 where the file does not say it.
    pub duration: f64,
    pub paused: bool,
    pub ended: bool,
    /// From 0 to 1.
    pub volume: f32,
    pub muted: bool,
    /// `playbackRate`.
    pub rate: f64,
}

/// What is wanted of the sound, and where it is.
#[derive(Debug, Clone, Copy)]
pub struct Wanted {
    pub state: PlayerState,
    /// Counts the seeks asked for: a new count means `state.position` is a place to go to.
    pub seeks: u64,
}

impl Wanted {
    pub fn new(info: SoundInfo) -> Self {
        let state = PlayerState {
            position: 0.,
            duration: info.duration().unwrap_or(0.),
            paused: true,
            ended: false,
            volume: 1.,
            muted: false,
            rate: 1.,
        };
        Self { state, seeks: 0 }
    }

    /// `play()`: from the start where the sound has ended.
    pub fn play(&mut self) {
        if self.state.ended {
            self.seek(0.);
        }
        self.state.paused = false;
    }

    pub fn pause(&mut self) {
        self.state.paused = true;
    }

    /// Sets `currentTime`.
    pub fn seek(&mut self, seconds: f64) {
        let seconds = if seconds.is_finite() {
            seconds.max(0.)
        } else {
            0.
        };
        let duration = self.state.duration;
        self.state.position = if duration > 0. {
            seconds.min(duration)
        } else {
            seconds
        };
        self.state.ended = duration > 0. && self.state.position >= duration;
        self.seeks += 1;
    }

    pub fn set_volume(&mut self, volume: f32) {
        self.state.volume = if volume.is_finite() {
            volume.clamp(0., 1.)
        } else {
            1.
        };
    }

    pub fn set_muted(&mut self, muted: bool) {
        self.state.muted = muted;
    }

    pub fn set_rate(&mut self, rate: f64) {
        if rate.is_finite() {
            self.state.rate = rate.clamp(SLOWEST, FASTEST);
        }
    }

    /// Takes in what a tick found, unless something else has been asked for since the tick
    /// looked; says whether the state changed by more than its time.
    pub fn take(&mut self, asked: &Wanted, told: Told) -> bool {
        if self.seeks != asked.seeks || self.state.paused != asked.state.paused {
            return false;
        }
        self.state.position = told.position;
        if told.duration > self.state.duration {
            self.state.duration = told.duration;
        }
        if told.ended {
            self.state.ended = true;
            self.state.paused = true;
            return true;
        }
        false
    }
}

/// What a tick found.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Told {
    pub position: f64,
    /// The sound's length, where playing it to its end has shown it.
    pub duration: f64,
    /// The sound was playing and has come to its end.
    pub ended: bool,
}

/// A stretch of what was written to the sink, and the time of the sound it is.
struct Span {
    first: u64,
    frames: u64,
    /// The time of its first frame, and the time one frame of it is.
    starts: f64,
    each: f64,
}

/// The work of playing: what is wanted is brought about and the sink is fed, a tick at a time.
pub struct Core {
    reader: Sound,
    info: SoundInfo,
    sink: Box<dyn Sink>,
    format: SoundFormat,
    duration: f64,
    /// What has been brought about of what is wanted.
    seeks: u64,
    running: bool,
    loudness: f32,
    speed: f64,
    /// Decoded sound on its way to the sink: as decoded, then with the sink's channels,
    /// then at the sink's rate.
    decoded: Vec<f32>,
    mixed: Vec<f32>,
    paced: Vec<f32>,
    resample: Option<Resample>,
    stretch: Stretch,
    /// The stretcher is in the way of the sound (from the first speed other than 1 on, until
    /// the next seek: taking it out would drop what it holds).
    stretching: bool,
    /// What the sink has not taken yet, how much of it is gone, and the time one frame of it is.
    ready: Vec<f32>,
    gone: usize,
    each: f64,
    /// The frame the decoder is expected to go on with.
    expected: Option<u64>,
    /// The time of the next frame made ready.
    time: f64,
    spans: VecDeque<Span>,
    written: u64,
    /// The decoder is at the sound's end and all of it is made ready.
    drained: bool,
    position: f64,
    /// How many frames were heard when that last changed.
    moved: (u64, Instant),
    stalled: Duration,
}

impl Core {
    pub fn new(reader: impl Into<Sound>, sink: Box<dyn Sink>) -> Self {
        let reader = reader.into();
        let info = reader.info();
        let format = sink.format();
        Self {
            reader,
            info,
            format,
            duration: info.duration().unwrap_or(0.),
            seeks: 0,
            running: false,
            loudness: 1.,
            speed: 1.,
            decoded: Vec::new(),
            mixed: Vec::new(),
            paced: Vec::new(),
            resample: (format.rate != info.rate)
                .then(|| Resample::new(info.rate, format.rate, format.channels)),
            stretch: Stretch::new(format.rate, format.channels),
            stretching: false,
            ready: Vec::new(),
            gone: 0,
            each: 1. / f64::from(format.rate),
            expected: None,
            time: 0.,
            spans: VecDeque::new(),
            written: 0,
            drained: false,
            position: 0.,
            moved: (0, Instant::now()),
            stalled: STALLED,
            sink,
        }
    }

    /// The rate and channels a sink should have for this sound, where it can choose.
    pub fn wish(info: SoundInfo) -> SoundFormat {
        SoundFormat {
            rate: info.rate,
            channels: info.channels.min(2),
        }
    }

    /// Nothing is left to do until something else is wanted.
    pub fn idle(&self, wanted: &Wanted) -> bool {
        !self.running && wanted.state.paused && wanted.seeks == self.seeks
    }

    /// Brings about what is wanted, feeds the sink, and says where the sound is.
    pub fn tick(&mut self, wanted: &Wanted) -> Told {
        let state = &wanted.state;
        if wanted.seeks != self.seeks {
            self.seeks = wanted.seeks;
            self.go_to(state.position);
        }
        let loudness = if state.muted { 0. } else { state.volume };
        if loudness != self.loudness {
            self.loudness = loudness;
            self.sink.set_volume(loudness);
        }
        if state.rate != self.speed {
            self.speed = state.rate;
            self.stretching = true;
            self.stretch.set_speed(state.rate);
        }
        if state.paused == self.running {
            self.running = !state.paused;
            self.sink.run(self.running);
            self.moved.1 = Instant::now();
        }
        if !self.running {
            return Told {
                position: self.position,
                duration: self.duration,
                ended: false,
            };
        }
        self.feed();
        let heard = self.sink.heard();
        self.position = self.position.max(self.time_at(heard));
        if self.duration > 0. {
            self.position = self.position.min(self.duration);
        }
        if self.drained && self.gone >= self.ready.len() && heard >= self.written {
            // The end, also of a file that stops before the end it names: the time is the
            // sound's length then, as a media element has it.
            self.running = false;
            self.sink.run(false);
            self.duration = self.duration.max(self.position);
            self.position = self.duration;
            return Told {
                position: self.position,
                duration: self.duration,
                ended: true,
            };
        }
        self.watch(heard);
        Told {
            position: self.position,
            duration: self.duration,
            ended: false,
        }
    }

    /// Goes to a time of the sound: what is on its way to be heard is dropped.
    fn go_to(&mut self, seconds: f64) {
        self.reader.seek(seconds);
        self.sink.empty();
        if let Some(resample) = &mut self.resample {
            resample.reset();
        }
        self.stretch.reset();
        self.stretching = self.speed != 1.;
        self.ready.clear();
        self.gone = 0;
        self.expected = None;
        self.time = seconds;
        self.spans.clear();
        self.written = 0;
        self.drained = false;
        self.position = seconds;
        self.moved = (0, Instant::now());
    }

    /// Gives the sink what it has room for, decoding as far as that needs.
    fn feed(&mut self) {
        loop {
            if self.gone < self.ready.len() {
                let frames = self.sink.write(&self.ready[self.gone..]);
                if frames > 0 {
                    let (first, frames) = (self.written, frames as u64);
                    self.spans.push_back(Span {
                        first,
                        frames,
                        starts: self.time,
                        each: self.each,
                    });
                    self.written += frames;
                    self.time += frames as f64 * self.each;
                    self.gone += frames as usize * self.format.channels;
                }
                if self.gone < self.ready.len() {
                    return;
                }
            }
            if self.drained {
                return;
            }
            self.ready.clear();
            self.gone = 0;
            self.decoded.clear();
            match self.reader.read(&mut self.decoded) {
                Some(start) => {
                    if let Some(expected) = self.expected
                        && start > expected
                    {
                        // A stretch that did not decode was left out: the time is past it.
                        self.time += (start - expected) as f64 / f64::from(self.info.rate);
                    }
                    self.expected = Some(start + (self.decoded.len() / self.info.channels) as u64);
                    self.make_ready(false);
                }
                None => {
                    self.decoded.clear();
                    self.make_ready(true);
                    self.drained = true;
                }
            }
        }
    }

    /// What was decoded with the sink's channels, at its rate and at the speed wanted; at
    /// the sound's end, also what the steps on the way still hold.
    fn make_ready(&mut self, at_the_end: bool) {
        self.mixed.clear();
        remix(
            &self.decoded,
            self.info.channels,
            self.format.channels,
            &mut self.mixed,
        );
        let paced = match &mut self.resample {
            Some(resample) => {
                self.paced.clear();
                resample.process(&self.mixed, &mut self.paced);
                if at_the_end {
                    resample.finish(&mut self.paced);
                }
                &self.paced
            }
            None => &self.mixed,
        };
        if self.stretching {
            self.stretch.process(paced, &mut self.ready);
            if at_the_end {
                self.stretch.finish(&mut self.ready);
            }
            self.each = self.speed / f64::from(self.format.rate);
        } else {
            self.ready.extend_from_slice(paced);
            self.each = 1. / f64::from(self.format.rate);
        }
    }

    /// The time of the sound at a frame the sink has let hear.
    fn time_at(&mut self, heard: u64) -> f64 {
        while self.spans.len() > 1 && heard >= self.spans[0].first + self.spans[0].frames {
            self.spans.pop_front();
        }
        match self.spans.front() {
            Some(span) => {
                span.starts
                    + heard
                        .clamp(span.first, span.first + span.frames)
                        .saturating_sub(span.first) as f64
                        * span.each
            }
            None => self.position,
        }
    }

    /// A sink that lets nothing be heard of the sound it has, or says it is lost, is given
    /// up for one that plays against the clock: the sound goes on, unheard.
    fn watch(&mut self, heard: u64) {
        let now = Instant::now();
        if heard != self.moved.0 || heard >= self.written {
            self.moved = (heard, now);
        }
        if self.sink.lost() || now.duration_since(self.moved.1) >= self.stalled {
            let mut sink: Box<dyn Sink> = Box::new(ClockSink::system(self.format));
            sink.set_volume(self.loudness);
            self.sink = sink;
            self.go_to(self.position);
            self.sink.run(true);
        }
    }
}

struct Shared {
    wanted: Mutex<(Wanted, Change)>,
    wake: Condvar,
}

/// What the thread is told besides what is wanted.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Change {
    /// Counts what was asked for, so the thread sees that something was.
    asked: u64,
    closed: bool,
}

impl Shared {
    fn wanted(&self) -> MutexGuard<'_, (Wanted, Change)> {
        self.wanted
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// A sound file being played.
pub struct SoundPlayer {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl SoundPlayer {
    /// Starts the thread that plays `reader`'s sound, paused at its start. `sink` makes the
    /// output on that thread, for the format wished for; `changed` is called there when the
    /// sound has come to its end.
    pub fn new(
        reader: impl Into<Sound>,
        sink: impl FnOnce(SoundFormat) -> Box<dyn Sink> + Send + 'static,
        changed: impl Fn() + Send + 'static,
    ) -> Self {
        let reader: Sound = reader.into();
        let info = reader.info();
        let start = (
            Wanted::new(info),
            Change {
                asked: 0,
                closed: false,
            },
        );
        let shared = Arc::new(Shared {
            wanted: Mutex::new(start),
            wake: Condvar::new(),
        });
        let theirs = shared.clone();
        let thread = std::thread::Builder::new()
            .name("sound".into())
            .spawn(move || play(&theirs, reader, sink(Core::wish(info)), &changed))
            .ok();
        Self { shared, thread }
    }

    pub fn state(&self) -> PlayerState {
        self.shared.wanted().0.state
    }

    fn ask(&self, change: impl FnOnce(&mut Wanted)) {
        let mut wanted = self.shared.wanted();
        change(&mut wanted.0);
        wanted.1.asked += 1;
        drop(wanted);
        self.shared.wake.notify_all();
    }

    pub fn play(&self) {
        self.ask(Wanted::play);
    }

    pub fn pause(&self) {
        self.ask(Wanted::pause);
    }

    pub fn seek(&self, seconds: f64) {
        self.ask(|wanted| wanted.seek(seconds));
    }

    pub fn set_volume(&self, volume: f32) {
        self.ask(|wanted| wanted.set_volume(volume));
    }

    pub fn set_muted(&self, muted: bool) {
        self.ask(|wanted| wanted.set_muted(muted));
    }

    pub fn set_rate(&self, rate: f64) {
        self.ask(|wanted| wanted.set_rate(rate));
    }
}

impl Drop for SoundPlayer {
    fn drop(&mut self) {
        self.shared.wanted().1.closed = true;
        self.shared.wake.notify_all();
        if let Some(thread) = self.thread.take() {
            // The thread drops the sink, and with it the stream to the device, before it ends.
            let _ = thread.join();
        }
    }
}

/// The player's thread: ticks while the sound plays, sleeps while it does not.
fn play(shared: &Shared, reader: Sound, sink: Box<dyn Sink>, changed: &dyn Fn()) {
    let mut core = Core::new(reader, sink);
    loop {
        let (asked, seen) = *shared.wanted();
        if seen.closed {
            return;
        }
        // Not under the lock: decoding takes its time, and the page reads the state.
        let told = core.tick(&asked);
        let mut wanted = shared.wanted();
        let ended = wanted.0.take(&asked, told);
        if ended {
            drop(wanted);
            changed();
            wanted = shared.wanted();
        }
        if wanted.1 != seen {
            continue;
        }
        if core.idle(&wanted.0) {
            drop(shared.wake.wait(wanted));
        } else {
            drop(shared.wake.wait_timeout(wanted, TICK));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use super::super::sink::SinkProbe;
    use super::super::stretch::tests::{loudness, pitch};
    use super::*;

    fn reader(name: &str) -> SoundReader {
        let path = format!(
            "{}/tests/fixtures/previews/{name}",
            env!("CARGO_MANIFEST_DIR")
        );
        let bytes = Arc::new(std::fs::read(path).expect("the fixture"));
        SoundReader::open(bytes, name.rsplit('.').next().unwrap_or_default()).expect("a sound")
    }

    /// A player without its thread, on a sink whose clock the test moves.
    struct Bench {
        core: Core,
        wanted: Wanted,
        probe: SinkProbe,
    }

    impl Bench {
        fn new(name: &str) -> Self {
            let reader = reader(name);
            Self::on(name, Core::wish(reader.info()))
        }

        fn on(name: &str, format: SoundFormat) -> Self {
            let reader = reader(name);
            let wanted = Wanted::new(reader.info());
            let (sink, probe) = ClockSink::manual(format);
            Self {
                core: Core::new(reader, Box::new(sink)),
                wanted,
                probe,
            }
        }

        fn tick(&mut self) -> bool {
            let asked = self.wanted;
            let told = self.core.tick(&asked);
            self.wanted.take(&asked, told)
        }

        /// Lets time pass, a tick every 10 ms as the thread has them.
        fn pass(&mut self, milliseconds: u64) {
            self.tick();
            for _ in 0..milliseconds / 10 {
                self.probe.advance(Duration::from_millis(10));
                self.tick();
            }
        }

        fn state(&self) -> PlayerState {
            self.wanted.state
        }
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 0.0101
    }

    #[test]
    fn a_sound_starts_paused_at_its_start_and_plays_when_told_to() {
        let mut bench = Bench::new("tone.mp3");
        let start = bench.state();
        assert_eq!(
            (start.position, start.duration, start.paused, start.ended),
            (0., 1., true, false)
        );
        assert_eq!((start.volume, start.muted, start.rate), (1., false, 1.));
        // Paused, no time passes.
        bench.pass(200);
        assert_eq!(bench.state().position, 0.);
        assert!(bench.core.idle(&bench.wanted));
        bench.wanted.play();
        bench.pass(300);
        assert!(
            close(bench.state().position, 0.3),
            "{}",
            bench.state().position
        );
        assert!(!bench.state().paused && bench.probe.seen().running);
        bench.wanted.pause();
        bench.pass(200);
        assert!(
            close(bench.state().position, 0.3),
            "{}",
            bench.state().position
        );
        assert!(bench.state().paused && !bench.probe.seen().running);
        bench.wanted.play();
        bench.pass(100);
        assert!(
            close(bench.state().position, 0.4),
            "{}",
            bench.state().position
        );
    }

    #[test]
    fn a_sound_ends_paused_at_its_length_and_plays_from_its_start_again() {
        let mut bench = Bench::new("tone.ogg");
        bench.wanted.play();
        bench.pass(900);
        assert!(!bench.state().ended && close(bench.state().position, 0.9));
        // The tick that finds the end says that the state changed.
        let mut told = 0;
        for _ in 0..20 {
            bench.probe.advance(Duration::from_millis(10));
            told += usize::from(bench.tick());
        }
        let end = bench.state();
        assert_eq!(
            (told, end.position, end.paused, end.ended),
            (1, 1., true, true)
        );
        assert!(bench.core.idle(&bench.wanted) && !bench.probe.seen().running);
        // All of the sound went to the sink: a second of both channels.
        assert_eq!(bench.probe.seen().samples.len(), 2 * 44_100);
        bench.wanted.play();
        assert_eq!(
            (
                bench.state().position,
                bench.state().ended,
                bench.state().paused
            ),
            (0., false, false)
        );
        bench.pass(250);
        assert!(
            close(bench.state().position, 0.25),
            "{}",
            bench.state().position
        );
    }

    #[test]
    fn a_seek_goes_to_a_place_playing_or_paused_and_to_the_end() {
        let mut bench = Bench::new("tone.flac");
        // Paused: the time is the place at once, and stays.
        bench.wanted.seek(0.6);
        assert_eq!(bench.state().position, 0.6);
        bench.pass(100);
        assert_eq!((bench.state().position, bench.state().paused), (0.6, true));
        bench.wanted.play();
        bench.pass(200);
        assert!(
            close(bench.state().position, 0.8),
            "{}",
            bench.state().position
        );
        // Playing: it goes on from the new place, and what was on its way out is dropped.
        let emptied = bench.probe.seen().emptied;
        bench.wanted.seek(0.1);
        bench.pass(200);
        assert!(
            close(bench.state().position, 0.3),
            "{}",
            bench.state().position
        );
        assert_eq!(bench.probe.seen().emptied, emptied + 1);
        // Places outside the sound are its start and its end.
        bench.wanted.seek(-3.);
        assert_eq!(bench.state().position, 0.);
        bench.wanted.pause();
        bench.wanted.seek(40.);
        assert_eq!((bench.state().position, bench.state().ended), (1., true));
        bench.pass(50);
        assert_eq!(
            (
                bench.state().position,
                bench.state().ended,
                bench.state().paused
            ),
            (1., true, true)
        );
        // From the end, playing starts over; a seek back from it does not start playing.
        bench.wanted.seek(0.5);
        bench.pass(50);
        assert_eq!(
            (
                bench.state().position,
                bench.state().ended,
                bench.state().paused
            ),
            (0.5, false, true)
        );
        bench.wanted.seek(1.);
        bench.wanted.play();
        bench.pass(100);
        assert!(
            close(bench.state().position, 0.1),
            "{}",
            bench.state().position
        );
    }

    #[test]
    fn a_seek_to_the_end_while_playing_ends_the_sound() {
        let mut bench = Bench::new("tone.wav");
        bench.wanted.play();
        bench.pass(100);
        bench.wanted.seek(1.);
        bench.pass(30);
        assert_eq!(
            (
                bench.state().position,
                bench.state().ended,
                bench.state().paused
            ),
            (1., true, true)
        );
    }

    #[test]
    fn the_rate_changes_the_speed_and_not_the_pitch() {
        for (rate, name) in [
            (2., "tone.opus"),
            (0.5, "tone.m4a"),
            (1.5, "tone.mp3"),
            (0.25, "tone.wav"),
        ] {
            let mut bench = Bench::new(name);
            let format = bench.core.format;
            bench.wanted.set_rate(rate);
            bench.wanted.play();
            bench.pass(200);
            assert!(
                close(bench.state().position, 0.2 * rate),
                "{name} x{rate}: {}",
                bench.state().position
            );
            assert_eq!(bench.state().rate, rate);
            // To the end: the sound takes its length over the rate.
            let mut milliseconds = 200;
            while !bench.state().ended && milliseconds < 10_000 {
                bench.pass(10);
                milliseconds += 10;
            }
            let expected = 1000. / rate;
            assert!(
                (milliseconds as f64 - expected).abs() <= 40.,
                "{name} x{rate}: {milliseconds} ms"
            );
            assert_eq!(bench.state().position, 1.);
            let seen = bench.probe.seen();
            let frames = seen.samples.len() / format.channels;
            assert!(
                (frames as f64 / f64::from(format.rate) - 1. / rate).abs() < 0.04,
                "{name} x{rate}: {frames}"
            );
            let body = &seen.samples[..seen.samples.len() - format.frames(0.06) * format.channels];
            let heard = pitch(body, format.rate, format.channels);
            assert!((heard - 440.).abs() < 5., "{name} x{rate}: {heard} Hz");
        }
    }

    #[test]
    fn a_rate_set_while_playing_takes_hold_and_the_time_stays_true() {
        let mut bench = Bench::new("tone.ogg");
        bench.wanted.play();
        bench.pass(300);
        bench.wanted.set_rate(2.);
        // What the sink still held plays at the old speed: a tenth of a second.
        bench.pass(100);
        let at = bench.state().position;
        assert!((0.39..0.52).contains(&at), "{at}");
        bench.pass(100);
        assert!(
            close(bench.state().position - at, 0.2),
            "{}",
            bench.state().position - at
        );
        bench.wanted.set_rate(1.);
        bench.pass(200);
        let at = bench.state().position;
        bench.pass(100);
        assert!(
            close(bench.state().position - at, 0.1),
            "{}",
            bench.state().position - at
        );
        // Rates outside what an element takes are the nearest it takes.
        bench.wanted.set_rate(64.);
        assert_eq!(bench.state().rate, 16.);
        bench.wanted.set_rate(0.);
        assert_eq!(bench.state().rate, 0.0625);
        bench.wanted.set_rate(f64::NAN);
        assert_eq!(bench.state().rate, 0.0625);
    }

    #[test]
    fn volume_and_mute_reach_the_sink_and_muting_keeps_the_volume() {
        let mut bench = Bench::new("tone.wav");
        bench.wanted.play();
        bench.pass(20);
        assert_eq!(bench.probe.seen().volume, 1.);
        bench.wanted.set_volume(0.4);
        bench.pass(10);
        assert_eq!(bench.probe.seen().volume, 0.4);
        bench.wanted.set_muted(true);
        bench.pass(10);
        assert_eq!(
            (
                bench.probe.seen().volume,
                bench.state().volume,
                bench.state().muted
            ),
            (0., 0.4, true)
        );
        bench.wanted.set_volume(0.7);
        bench.pass(10);
        assert_eq!(bench.probe.seen().volume, 0.);
        bench.wanted.set_muted(false);
        bench.pass(10);
        assert_eq!(bench.probe.seen().volume, 0.7);
        bench.wanted.set_volume(3.);
        assert_eq!(bench.state().volume, 1.);
        bench.wanted.set_volume(-1.);
        assert_eq!(bench.state().volume, 0.);
        // A muted sound plays on.
        let at = bench.state().position;
        bench.pass(100);
        assert!(close(bench.state().position - at, 0.1));
    }

    #[test]
    fn a_sound_is_brought_to_the_rate_and_channels_of_its_sink() {
        // A mono file at 8 kHz on a device that plays stereo at 48 kHz, and a stereo file at
        // 44.1 kHz on a mono one at 16 kHz.
        for (name, format) in [
            (
                "tone.wav",
                SoundFormat {
                    rate: 48_000,
                    channels: 2,
                },
            ),
            (
                "tone.ogg",
                SoundFormat {
                    rate: 16_000,
                    channels: 1,
                },
            ),
        ] {
            let mut bench = Bench::on(name, format);
            bench.wanted.play();
            bench.pass(500);
            assert!(
                close(bench.state().position, 0.5),
                "{name}: {}",
                bench.state().position
            );
            bench.pass(600);
            assert_eq!(
                (bench.state().position, bench.state().ended),
                (1., true),
                "{name}"
            );
            let seen = bench.probe.seen();
            let frames = seen.samples.len() / format.channels;
            assert!(
                (frames as i64 - i64::from(format.rate)).abs() < 40,
                "{name}: {frames}"
            );
            assert!(
                (pitch(&seen.samples, format.rate, format.channels) - 440.).abs() < 4.,
                "{name}"
            );
            assert!(loudness(&seen.samples) > 0.05, "{name}");
        }
    }

    #[test]
    fn a_file_that_stops_before_its_end_ends_there_at_its_full_length() {
        let path = format!(
            "{}/tests/fixtures/previews/tone.mp3",
            env!("CARGO_MANIFEST_DIR")
        );
        let bytes = std::fs::read(path).expect("the fixture");
        let half = Arc::new(bytes[..bytes.len() / 2].to_vec());
        let reader = SoundReader::open(half, "mp3").expect("a sound");
        let wanted = Wanted::new(reader.info());
        let (sink, probe) = ClockSink::manual(Core::wish(reader.info()));
        let mut bench = Bench {
            core: Core::new(reader, Box::new(sink)),
            wanted,
            probe,
        };
        assert_eq!(bench.state().duration, 1.);
        bench.wanted.play();
        bench.pass(300);
        assert!(close(bench.state().position, 0.3) && !bench.state().ended);
        bench.pass(300);
        // Chromium's element does the same with such a file: ended, at the length it named.
        assert_eq!(
            (
                bench.state().position,
                bench.state().ended,
                bench.state().paused
            ),
            (1., true, true)
        );
        assert!(bench.probe.seen().samples.len() < 22_050 / 2);
    }

    /// A sink that takes sound and never lets any be heard.
    struct Deaf(SoundFormat, Arc<AtomicBool>);

    impl Sink for Deaf {
        fn format(&self) -> SoundFormat {
            self.0
        }
        fn write(&mut self, samples: &[f32]) -> usize {
            (samples.len() / self.0.channels).min(64)
        }
        fn heard(&mut self) -> u64 {
            0
        }
        fn run(&mut self, _: bool) {}
        fn empty(&mut self) {}
        fn set_volume(&mut self, _: f32) {}
    }

    impl Drop for Deaf {
        fn drop(&mut self) {
            self.1.store(true, Ordering::SeqCst);
        }
    }

    #[test]
    fn a_sink_that_lets_nothing_be_heard_is_given_up_for_the_clock() {
        let reader = reader("tone.wav");
        let dropped = Arc::new(AtomicBool::new(false));
        let mut wanted = Wanted::new(reader.info());
        let mut core = Core::new(
            reader,
            Box::new(Deaf(
                SoundFormat {
                    rate: 8000,
                    channels: 1,
                },
                dropped.clone(),
            )),
        );
        core.stalled = Duration::from_millis(40);
        wanted.set_volume(0.5);
        wanted.play();
        let start = Instant::now();
        let mut told = core.tick(&wanted);
        while !told.ended && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(5));
            told = core.tick(&wanted);
        }
        // The sound played to its end against the clock, with nothing to hear it on.
        assert!(told.ended && dropped.load(Ordering::SeqCst));
        assert_eq!(told.position, 1.);
        assert!(start.elapsed() >= Duration::from_millis(1000));
    }

    #[test]
    fn the_thread_plays_to_the_end_says_so_once_and_ends_with_the_player() {
        let dropped = Arc::new(AtomicBool::new(false));
        let ends = Arc::new(AtomicUsize::new(0));
        let (theirs, counted) = (dropped.clone(), ends.clone());
        /// A clock sink that says when it is dropped.
        struct Watched(ClockSink, Arc<AtomicBool>);
        impl Sink for Watched {
            fn format(&self) -> SoundFormat {
                self.0.format()
            }
            fn write(&mut self, samples: &[f32]) -> usize {
                self.0.write(samples)
            }
            fn heard(&mut self) -> u64 {
                self.0.heard()
            }
            fn run(&mut self, running: bool) {
                self.0.run(running);
            }
            fn empty(&mut self) {
                self.0.empty();
            }
            fn set_volume(&mut self, volume: f32) {
                self.0.set_volume(volume);
            }
        }
        impl Drop for Watched {
            fn drop(&mut self) {
                self.1.store(true, Ordering::SeqCst);
            }
        }
        let player = SoundPlayer::new(
            reader("tone.opus"),
            move |format| Box::new(Watched(ClockSink::system(format), theirs)),
            move || {
                counted.fetch_add(1, Ordering::SeqCst);
            },
        );
        assert!(player.state().paused);
        player.set_rate(4.);
        player.seek(0.2);
        player.play();
        assert!(!player.state().paused);
        let start = Instant::now();
        while !player.state().ended && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(5));
        }
        let end = player.state();
        assert_eq!(
            (end.position, end.ended, end.paused, end.rate),
            (1., true, true, 4.)
        );
        // 0.8 s of sound at four times its speed.
        let took = start.elapsed();
        assert!(
            took >= Duration::from_millis(190) && took < Duration::from_millis(1500),
            "{took:?}"
        );
        assert_eq!(ends.load(Ordering::SeqCst), 1);
        // Playing again from the end, and closing in the middle of it.
        player.set_rate(1.);
        player.play();
        std::thread::sleep(Duration::from_millis(60));
        let playing = player.state();
        assert!(
            !playing.paused && playing.position > 0. && playing.position < 0.5,
            "{playing:?}"
        );
        assert!(!dropped.load(Ordering::SeqCst));
        drop(player);
        assert!(
            dropped.load(Ordering::SeqCst),
            "the thread and its sink end with the player"
        );
    }
}
