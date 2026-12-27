//! The sink of Linux: a playback stream of the sound server, spoken to in PulseAudio's own
//! protocol over its socket (PulseAudio itself, or PipeWire standing in for it), so nothing
//! of the system's sound libraries is needed to build or to run.
//!
//! The server fetches the sound through the client's thread, a little ahead of what is
//! heard, and is asked now and then how far it has read and how much its device still
//! holds: that is the clock. A stream lives from one seek to the next; dropping what was
//! queued is ending the stream and starting another.

use std::future::Future;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Duration, Instant};

use pulseaudio::{Client, PlaybackSource, PlaybackStream, protocol};

use super::sink::{Feed, Heard, Sink, SoundFormat};

/// How long the server is waited for, when it is asked something.
const ANSWER: Duration = Duration::from_millis(500);
/// How often the server is asked how far the sound is.
const ASKED_EVERY: Duration = Duration::from_millis(50);
/// How much sound the server is asked to hold, in seconds.
const HELD_SECONDS: f64 = 0.05;
/// So many questions in a row without an answer, and the server is taken to be gone.
const UNANSWERED: u32 = 4;

/// A playback stream of the sound server.
pub struct PulseSink {
    client: Client,
    feed: Arc<Feed>,
    /// Wakes the client's thread when there is sound again for a stream that ran dry.
    waker: Arc<Mutex<Option<Waker>>>,
    stream: Option<PlaybackStream>,
    running: bool,
    heard: Heard,
    asked: Instant,
    /// The server has read all there was: the clock runs out what its device still holds.
    read_all: bool,
    unanswered: u32,
}

impl PulseSink {
    /// Connects to the sound server and opens a stream for `wish`; `None` where there is no
    /// server, or it does not answer, or it refuses the stream.
    pub fn open(wish: SoundFormat) -> Option<Self> {
        let format = SoundFormat {
            rate: wish.rate,
            channels: wish.channels.clamp(1, 2),
        };
        let socket = server()?;
        // The handshake reads and writes the socket as it is: with a limit.
        socket.set_read_timeout(Some(ANSWER)).ok()?;
        socket.set_write_timeout(Some(ANSWER)).ok()?;
        let cookie = pulseaudio::cookie_path_from_env().and_then(|path| std::fs::read(path).ok());
        let client = Client::new_unix(c"Muxus", socket, cookie).ok()?;
        let mut sink = Self {
            client,
            feed: Feed::new(format),
            waker: Arc::default(),
            stream: None,
            running: false,
            heard: Heard::new(format.rate),
            asked: Instant::now(),
            read_all: false,
            unanswered: 0,
        };
        sink.start();
        sink.stream.is_some().then_some(sink)
    }

    /// Starts a stream, halted or running as the sink is.
    fn start(&mut self) {
        let format = self.feed.format();
        let bytes = |seconds: f64| (format.frames(seconds) * format.channels * 4) as u32;
        let mut props = protocol::Props::new();
        props.set(protocol::Prop::MediaName, c"Playback");
        let params = protocol::PlaybackStreamParams {
            sample_spec: protocol::SampleSpec {
                format: protocol::SampleFormat::Float32Le,
                channels: format.channels as u8,
                sample_rate: format.rate,
            },
            channel_map: match format.channels {
                1 => protocol::ChannelMap::mono(),
                _ => protocol::ChannelMap::stereo(),
            },
            cvolume: Some(protocol::ChannelVolume::norm(format.channels as u8)),
            sink_name: Some(protocol::DEFAULT_SINK.to_owned()),
            buffer_attr: protocol::stream::BufferAttr {
                target_length: bytes(HELD_SECONDS),
                // No waiting for a filled buffer before the sound starts or goes on.
                pre_buffering: 0,
                minimum_request_length: bytes(HELD_SECONDS / 5.),
                ..Default::default()
            },
            props,
            flags: protocol::stream::StreamFlags {
                start_corked: !self.running,
                adjust_latency: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let source = Source {
            feed: self.feed.clone(),
            waker: self.waker.clone(),
            samples: Vec::new(),
        };
        self.stream =
            wait(self.client.create_playback_stream(params, source), ANSWER).and_then(Result::ok);
        self.asked = Instant::now();
        self.read_all = false;
        if self.stream.is_none() {
            self.unanswered = UNANSWERED;
        }
    }

    /// Asks the server how far it is, where it has not been asked for a while.
    fn ask(&mut self, now: Instant) {
        let Some(stream) = &self.stream else {
            return;
        };
        if !self.running || now.duration_since(self.asked) < ASKED_EVERY {
            return;
        }
        self.asked = now;
        let Some(Ok(timing)) = wait(stream.timing_info(), ANSWER) else {
            self.unanswered += 1;
            return;
        };
        self.unanswered = 0;
        let format = self.feed.format();
        let read = timing.read_offset.max(0) as u64 / (format.channels as u64 * 4);
        let all = self.feed.queued() == 0 && read >= self.feed.fetched();
        if all && self.read_all {
            // The device plays out what it holds; asking again would only say the same.
            return;
        }
        self.read_all = all;
        // Heard is what the server has read less what its device has not played yet.
        let held = timing.sink_usec as f64 * f64::from(format.rate) / 1e6;
        self.heard.mark(read as f64 - held, Instant::now());
    }
}

impl Sink for PulseSink {
    fn format(&self) -> SoundFormat {
        self.feed.format()
    }

    fn write(&mut self, samples: &[f32]) -> usize {
        let frames = self.feed.push(samples);
        if frames > 0 {
            self.read_all = false;
            let waker = self
                .waker
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .take();
            if let Some(waker) = waker {
                waker.wake();
            }
        }
        frames
    }

    fn heard(&mut self) -> u64 {
        let now = Instant::now();
        self.ask(now);
        self.heard.at(Instant::now(), self.feed.fetched())
    }

    fn run(&mut self, running: bool) {
        if running == self.running {
            return;
        }
        // Where the sound is now is where it halts.
        self.heard();
        self.running = running;
        self.feed.set_running(running);
        match &self.stream {
            None => self.start(),
            Some(stream) => {
                let done = if running {
                    wait(stream.uncork(), ANSWER)
                } else {
                    wait(stream.cork(), ANSWER)
                };
                if !matches!(done, Some(Ok(()))) {
                    self.unanswered += 1;
                }
            }
        }
        let now = Instant::now();
        self.heard.run(running, now);
        self.asked = now;
    }

    fn empty(&mut self) {
        // Dropping the stream ends it at the server, with what it holds.
        self.stream = None;
        self.feed.clear();
        self.heard.reset(Instant::now());
        if self.running {
            self.start();
        }
    }

    fn set_volume(&mut self, volume: f32) {
        self.feed.set_volume(volume);
    }

    fn lost(&self) -> bool {
        self.unanswered >= UNANSWERED
    }
}

/// What the server's requests for sound are answered from, on the client's thread.
struct Source {
    feed: Arc<Feed>,
    waker: Arc<Mutex<Option<Waker>>>,
    samples: Vec<f32>,
}

impl PlaybackSource for Source {
    fn poll_read(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &mut [u8],
    ) -> Poll<usize> {
        let source = self.get_mut();
        let channels = source.feed.format().channels;
        source.samples.clear();
        source
            .samples
            .resize(buffer.len() / 4 / channels * channels, 0.);
        let frames = source.feed.fetch(&mut source.samples);
        if frames == 0 {
            // Nothing to give (an answer of no bytes would end the stream): the request
            // waits until there is sound, and the server plays silence meanwhile.
            let mut waker = source
                .waker
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *waker = Some(context.waker().clone());
            return Poll::Pending;
        }
        let samples = &source.samples[..frames * channels];
        for (bytes, sample) in buffer.as_chunks_mut::<4>().0.iter_mut().zip(samples) {
            bytes.copy_from_slice(&sample.to_le_bytes());
        }
        Poll::Ready(samples.len() * 4)
    }
}

/// The server's socket: the local ones `PULSE_SERVER` names (a list; an address may have a
/// machine's id in braces before it), then the one in the runtime folder.
fn server() -> Option<UnixStream> {
    let mut paths = Vec::new();
    for address in std::env::var("PULSE_SERVER")
        .unwrap_or_default()
        .split_whitespace()
    {
        let address = address
            .rsplit_once('}')
            .map_or(address, |(_, address)| address);
        match address.strip_prefix("unix:") {
            Some(path) => paths.push(PathBuf::from(path)),
            None if address.starts_with('/') => paths.push(PathBuf::from(address)),
            None => {}
        }
    }
    if let Some(folder) = std::env::var_os("PULSE_RUNTIME_PATH") {
        paths.push(PathBuf::from(folder).join("native"));
    }
    if let Some(folder) = std::env::var_os("XDG_RUNTIME_DIR") {
        paths.push(PathBuf::from(folder).join("pulse/native"));
    }
    paths
        .into_iter()
        .find_map(|path| UnixStream::connect(path).ok())
}

/// Waits for what the client's thread brings, but not for longer than `limit`.
fn wait<T>(future: impl Future<Output = T>, limit: Duration) -> Option<T> {
    struct Unpark(std::thread::Thread);

    impl Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }

    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut context = Context::from_waker(&waker);
    let mut future = std::pin::pin!(future);
    let end = Instant::now() + limit;
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut context) {
            return Some(value);
        }
        std::thread::park_timeout(end.checked_duration_since(Instant::now())?);
    }
}

#[cfg(test)]
mod tests {
    use super::super::stretch::tests::tone;
    use super::*;

    fn threads() -> usize {
        std::fs::read_dir("/proc/self/task").map_or(0, |tasks| tasks.count())
    }

    /// Runs against the sound server of the machine, where there is one (silently: the
    /// volume is 0), and says so where there is none.
    #[test]
    fn the_sound_server_takes_a_tone_says_how_far_it_is_and_is_left_without_a_trace() {
        let format = SoundFormat {
            rate: 44_100,
            channels: 2,
        };
        let Some(mut sink) = PulseSink::open(format) else {
            println!("no sound server here: not run");
            return;
        };
        assert_eq!(sink.format(), format);
        sink.set_volume(0.);
        let sound = tone(440., 44_100, 2, 0.6);
        let (mut given, mut frames) = (0, 0u64);
        // Halted, nothing is heard.
        given += sink.write(&sound) * 2;
        std::thread::sleep(Duration::from_millis(80));
        assert_eq!(sink.heard(), 0);
        sink.run(true);
        let start = Instant::now();
        let mut halted = None;
        while (given < sound.len() || frames < 26_460) && start.elapsed() < Duration::from_secs(5) {
            given += sink.write(&sound[given..]) * 2;
            let heard = sink.heard();
            assert!(heard >= frames, "time went back from {frames} to {heard}");
            frames = heard;
            // Halted in the middle, it stands; let run, it goes on.
            if halted.is_none() && frames > 8000 {
                sink.run(false);
                let at = sink.heard();
                std::thread::sleep(Duration::from_millis(150));
                assert_eq!(sink.heard(), at);
                sink.run(true);
                halted = Some(at);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        // All of it was heard, in about the time it lasts.
        assert_eq!((given, frames), (sound.len(), 26_460));
        let took = start.elapsed().as_secs_f64();
        assert!(
            (0.7..1.4).contains(&took),
            "{took} s for 0.6 s of sound and a halt of 0.15 s"
        );
        assert!(!sink.lost());
        // Emptied, it counts anew and plays on in a stream of its own.
        sink.empty();
        assert_eq!(sink.heard(), 0);
        sink.write(&sound[..8820]);
        let start = Instant::now();
        while sink.heard() < 4410 && start.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(sink.heard(), 4410);
        // Dropped, its thread ends: the client's, which speaks to the server.
        let with = threads();
        drop(sink);
        let start = Instant::now();
        while threads() >= with && start.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            threads() < with,
            "{} threads with the sink, {} without",
            with,
            threads()
        );
    }

    #[test]
    fn waiting_has_a_limit() {
        let start = Instant::now();
        assert_eq!(
            wait(std::future::pending::<()>(), Duration::from_millis(30)),
            None
        );
        assert!(start.elapsed() >= Duration::from_millis(30));
        assert_eq!(wait(std::future::ready(7), Duration::ZERO), Some(7));
    }
}
