//! The player of a sound file as a window drives it: where Chromium's controls are, what a
//! press, a drag and a key on each does, the menu with its list of speeds, and what is left
//! of a player that is closed. The sound plays to nobody, against a clock the tests move.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext};
use muxus_app::features::sftp::sound::controls::{self, Part};
use muxus_app::features::sftp::sound::player::PlayerState;
use muxus_app::features::sftp::sound::sink::{ClockSink, Sink, SinkProbe, SoundFormat};
use muxus_app::features::sftp::sound_view::{
    SoundMenu, SoundOutput, SoundView, SoundViewEvent, system_sans,
};
use muxus_ui::gpui_kit::{
    AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, Window, div, point, px,
};

use crate::support::wait_until;

/// One second of a tone:
/// `ffmpeg -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=1" -ac 1 -ar 8000
/// -c:a pcm_s16le -fflags +bitexact -flags:a +bitexact -map_metadata -1 tone.wav`.
const TONE: &[u8] = include_bytes!("../fixtures/previews/tone.wav");

const WAIT: Duration = Duration::from_secs(20);
/// Where the holder puts the player.
const AT: (f32, f32) = (300., 300.);

/// Twelve seconds of silence, as long as the sound the client was measured with.
fn silence() -> Vec<u8> {
    let (rate, seconds) = (8000u32, 12u32);
    let data = rate * seconds * 2;
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&rate.to_le_bytes());
    wav.extend_from_slice(&(rate * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data.to_le_bytes());
    wav.resize(wav.len() + data as usize, 0);
    wav
}

struct Holder {
    player: Option<Entity<SoundView>>,
}

impl Render for Holder {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(px(1077.))
            .h(px(676.))
            .pl(px(AT.0))
            .pt(px(AT.1))
            .children(self.player.clone())
    }
}

/// The sink of a player, which says when it is gone.
struct Watched {
    sink: ClockSink,
    gone: Arc<AtomicBool>,
}

impl Sink for Watched {
    fn format(&self) -> SoundFormat {
        self.sink.format()
    }
    fn write(&mut self, samples: &[f32]) -> usize {
        self.sink.write(samples)
    }
    fn heard(&mut self) -> u64 {
        self.sink.heard()
    }
    fn run(&mut self, running: bool) {
        self.sink.run(running);
    }
    fn empty(&mut self) {
        self.sink.empty();
    }
    fn set_volume(&mut self, volume: f32) {
        self.sink.set_volume(volume);
    }
}

impl Drop for Watched {
    fn drop(&mut self) {
        self.gone.store(true, Ordering::SeqCst);
    }
}

/// What a test holds of the sound's output.
#[derive(Clone, Default)]
struct Output {
    probe: Arc<Mutex<Option<SinkProbe>>>,
    gone: Arc<AtomicBool>,
}

impl Output {
    fn install(&self, cx: &mut TestAppContext) {
        let output = self.clone();
        cx.update(|cx| {
            cx.set_global(SoundOutput(Arc::new(move |format| {
                let (sink, probe) = ClockSink::manual(format);
                *output.probe.lock().unwrap() = Some(probe);
                Box::new(Watched {
                    sink,
                    gone: output.gone.clone(),
                })
            })));
        });
    }

    /// The sink's probe, once the sound's thread has opened its sink.
    fn probe(&self) -> Option<SinkProbe> {
        self.probe.lock().unwrap().clone()
    }

    fn running(&self) -> Option<bool> {
        self.probe().map(|probe| probe.seen().running)
    }

    fn volume(&self) -> Option<f32> {
        self.probe().map(|probe| probe.seen().volume)
    }

    /// Lets so much of the sound be heard, a little at a time as the player's thread feeds
    /// its sink, and has the controls told of it.
    fn run(&self, milliseconds: u64, cx: &mut VisualTestContext) {
        let probe = self.probe().expect("the sink");
        for _ in 0..milliseconds / 25 {
            let written = probe.seen().samples.len();
            probe.advance(Duration::from_millis(25));
            // The thread writes what the sink has room for again; where it has no more to
            // write (paused, or at the end) there is nothing to wait for.
            let waited = Instant::now();
            while probe.seen().samples.len() == written
                && waited.elapsed() < Duration::from_millis(120)
            {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        std::thread::sleep(Duration::from_millis(40));
        told(cx);
    }
}

type Seen = Rc<RefCell<Vec<SoundViewEvent>>>;

fn open(
    bytes: &[u8],
    name: &'static str,
    cx: &mut TestAppContext,
) -> (Entity<SoundView>, VisualTestContext, Seen, Output) {
    cx.executor().allow_parking();
    cx.update(|cx| muxus_ui::init(muxus_ui::theme::Mode::Light, cx));
    let output = Output::default();
    output.install(cx);
    let seen = Seen::default();
    let bytes = Arc::new(bytes.to_vec());
    let window = cx.add_window({
        let seen = seen.clone();
        move |_, cx| {
            let player = cx.new(|cx| SoundView::new(bytes, name, cx));
            // Until the file is read the controls are there and do nothing.
            assert!(!player.read(cx).is_ready());
            player.update(cx, |player, cx| player.toggle_play(cx));
            assert!(player.read(cx).state().paused);
            cx.subscribe(&player, move |_, _, event: &SoundViewEvent, _| {
                seen.borrow_mut().push(*event);
            })
            .detach();
            Holder {
                player: Some(player),
            }
        }
    });
    let player = window
        .update(cx, |holder, _, _| holder.player.clone())
        .expect("the window")
        .expect("the player");
    let cx = VisualTestContext::from_window(window.into(), cx);
    (player, cx, seen, output)
}

fn ready(player: &Entity<SoundView>, cx: &mut VisualTestContext) {
    wait_until(cx, WAIT, "the sound", |cx| {
        player.read_with(cx, |player, _| player.is_ready())
    });
    // The timeline's track is as wide as it was first drawn.
    redraw(player, cx);
}

fn redraw(player: &Entity<SoundView>, cx: &mut VisualTestContext) {
    player.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
}

/// What comes and goes with the pointer (a button's background, a thumb, the volume) is
/// where it stays.
fn settled(player: &Entity<SoundView>, cx: &mut VisualTestContext) {
    std::thread::sleep(Duration::from_millis(controls::SLIDER_FADE + 40));
    redraw(player, cx);
    redraw(player, cx);
}

/// The quarter of a second after which a sound that plays tells its time.
fn told(cx: &mut VisualTestContext) {
    cx.executor()
        .advance_clock(Duration::from_millis(controls::TOLD_EVERY));
    cx.run_until_parked();
}

fn state(player: &Entity<SoundView>, cx: &mut VisualTestContext) -> PlayerState {
    player.read_with(cx, |player, _| player.state())
}

/// The sound as it is, once its thread has taken in what was asked of it.
fn sound(player: &Entity<SoundView>, cx: &mut VisualTestContext) -> PlayerState {
    std::thread::sleep(Duration::from_millis(40));
    cx.run_until_parked();
    player.read_with(cx, |player, _| player.sound())
}

fn rect(cx: &mut VisualTestContext, name: &'static str) -> (f32, f32, f32, f32) {
    let place = cx
        .debug_bounds(name)
        .unwrap_or_else(|| panic!("{name} is drawn"));
    (
        place.origin.x.into(),
        place.origin.y.into(),
        place.size.width.into(),
        place.size.height.into(),
    )
}

/// A place measured from the player's corner.
fn at(x: f32, y: f32, width: f32, height: f32) -> (f32, f32, f32, f32) {
    (AT.0 + x, AT.1 + y, width, height)
}

fn near(found: (f32, f32, f32, f32), wanted: (f32, f32, f32, f32)) {
    let all = [
        found.0 - wanted.0,
        found.1 - wanted.1,
        found.2 - wanted.2,
        found.3 - wanted.3,
    ];
    assert!(
        all.iter().all(|off| off.abs() < 0.02),
        "{found:?} is not {wanted:?}"
    );
}

fn press(cx: &mut VisualTestContext, name: &'static str) {
    let place = cx
        .debug_bounds(name)
        .unwrap_or_else(|| panic!("{name} is drawn"));
    cx.simulate_click(place.center(), Modifiers::none());
    cx.run_until_parked();
}

fn press_at(cx: &mut VisualTestContext, x: f32, y: f32) {
    cx.simulate_click(point(px(x), px(y)), Modifiers::none());
    cx.run_until_parked();
}

fn pointer(cx: &mut VisualTestContext, x: f32, y: f32) {
    cx.simulate_mouse_move(point(px(x), px(y)), None, Modifiers::none());
    cx.run_until_parked();
}

fn focus(player: &Entity<SoundView>, part: Part, cx: &mut VisualTestContext) {
    let handle = player.read_with(cx, |player, _| player.focus_of(part).clone());
    cx.update(|window, cx| window.focus(&handle, cx));
    cx.run_until_parked();
}

fn has_focus(player: &Entity<SoundView>, part: Part, cx: &mut VisualTestContext) -> bool {
    let handle = player.read_with(cx, |player, _| player.focus_of(part).clone());
    cx.update(|window, _| handle.is_focused(window))
}

#[gpui::test]
fn the_controls_are_where_the_engine_has_them(cx: &mut TestAppContext) {
    let (player, mut cx, _, _) = open(&silence(), "silence.wav", cx);
    let cx = &mut cx;
    ready(&player, cx);
    assert_eq!(state(&player, cx).duration, 12.);
    // The panel, and what has its place whatever the font: the button to play, the volume
    // (shut: its button only) and the three dots.
    near(rect(cx, "sound-player"), at(0., 0., 460., 54.));
    near(rect(cx, "sound-play"), at(10., 11., 32., 32.));
    near(rect(cx, "sound-volume"), at(386., 11., 32., 32.));
    near(rect(cx, "sound-mute"), at(386., 11., 32., 32.));
    near(rect(cx, "sound-more"), at(418., 11., 32., 32.));
    // The time starts 5 after the button in a line of 21, the length 4 after the time, and
    // the timeline takes what is left up to the volume, its track 16 inside it and 4 high.
    let time = rect(cx, "sound-time");
    let length = rect(cx, "sound-length");
    let timeline = rect(cx, "sound-timeline");
    let track = rect(cx, "sound-track");
    assert!((time.0 - (AT.0 + 47.)).abs() < 0.02 && (time.1 - (AT.1 + 16.5)).abs() < 0.02);
    assert_eq!((time.3, length.3), (21., 21.));
    assert!((length.0 - (time.0 + time.2 + 4.)).abs() < 0.02);
    assert!((timeline.0 - (length.0 + length.2)).abs() < 0.02);
    assert!((timeline.0 + timeline.2 - (AT.0 + 386.)).abs() < 0.02);
    assert_eq!((timeline.1, timeline.3), (AT.1 + 11., 32.));
    near(track, (timeline.0 + 16., AT.1 + 25., timeline.2 - 32., 4.));
    // In Arial, or what stands in for it with its widths, "0:00" and "/ 0:12" are as wide
    // as the engine has them there, and so is the timeline.
    let family = cx.update(|_, cx| system_sans(cx));
    if ["Arial", "Liberation Sans", "Arimo", "Albany AMT"].contains(&family.as_ref()) {
        assert!((time.2 - 27.25).abs() < 0.3, "the time is {} wide", time.2);
        assert!(
            (length.2 - 35.03).abs() < 0.3,
            "the length is {} wide",
            length.2
        );
        assert!((timeline.0 - (AT.0 + 113.28)).abs() < 0.5);
        assert!((track.2 - 240.72).abs() < 0.5);
    }
    // Nothing is played yet and no thumb shows.
    assert_eq!(rect(cx, "sound-played").2, 0.);
    assert_eq!(cx.debug_bounds("sound-thumb"), None);
    // A third of the way the played part ends under the middle of the thumb, on a whole
    // pixel; the thumb shows while the pointer is on the timeline.
    player.update(cx, |player, cx| player.seek(4., cx));
    cx.run_until_parked();
    let played = controls::played_width(1. / 3., track.2);
    near(rect(cx, "sound-played"), (track.0, track.1, played, 4.));
    assert_eq!(played, ((track.2.floor() - 12.) / 3. + 6.).floor());
    pointer(cx, timeline.0 + 40., timeline.1 + 16.);
    settled(&player, cx);
    // (Drawn on a whole pixel of the screen, which is half of one here.)
    let thumb = rect(cx, "sound-thumb");
    assert!((thumb.0 - (track.0 + (track.2 - 12.) / 3.)).abs() <= 0.25);
    assert_eq!((thumb.1, thumb.2, thumb.3), (track.1 - 4., 12., 12.));
    // At the end all of the track is played.
    player.update(cx, |player, cx| player.seek(12., cx));
    cx.run_until_parked();
    assert_eq!(rect(cx, "sound-played").2, track.2.floor());
    assert!(state(&player, cx).ended);
}

#[gpui::test]
fn a_press_plays_and_pauses_and_the_sound_ends_and_starts_over(cx: &mut TestAppContext) {
    let (player, mut cx, _, output) = open(TONE, "tone.wav", cx);
    let cx = &mut cx;
    ready(&player, cx);
    assert_eq!(state(&player, cx).duration, 1.);
    press(cx, "sound-play");
    assert!(!state(&player, cx).paused);
    wait_until(cx, WAIT, "the sink to run", |_| {
        output.running() == Some(true)
    });
    output.run(400, cx);
    let playing = state(&player, cx);
    assert!(
        (playing.position - 0.4).abs() < 0.08,
        "at {}",
        playing.position
    );
    // The press gave the button the keyboard: the space bar pauses, and plays again.
    assert!(has_focus(&player, Part::Play, cx));
    cx.simulate_keystrokes("space");
    cx.run_until_parked();
    let paused = state(&player, cx);
    assert!(paused.paused && !paused.ended);
    assert!((paused.position - playing.position).abs() < 0.08);
    wait_until(cx, WAIT, "the sink to halt", |_| {
        output.running() == Some(false)
    });
    // Paused, time stands still.
    output.run(200, cx);
    assert_eq!(state(&player, cx).position, paused.position);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(!state(&player, cx).paused);
    // To the end: paused there, at the sound's length.
    for _ in 0..40 {
        if state(&player, cx).ended {
            break;
        }
        output.run(100, cx);
    }
    let ended = state(&player, cx);
    assert!(ended.ended && ended.paused);
    assert_eq!(ended.position, 1.);
    // Playing again starts over.
    press(cx, "sound-play");
    let again = state(&player, cx);
    assert!(!again.paused && !again.ended);
    assert!(again.position < 0.1);
}

#[gpui::test]
fn the_timeline_takes_the_pointer_and_the_keys(cx: &mut TestAppContext) {
    let (player, mut cx, _, output) = open(&silence(), "silence.wav", cx);
    let cx = &mut cx;
    ready(&player, cx);
    let timeline = rect(cx, "sound-timeline");
    let track = rect(cx, "sound-track");
    let x = |share: f32| track.0 + 6. + (track.2 - 12.) * share;
    let middle = timeline.1 + 16.;
    // A press goes there at once: the thumb's middle comes under the pointer. All of the
    // timeline's 32 pixels take it, not the track alone.
    press_at(cx, x(0.5), timeline.1 + 2.);
    assert!((state(&player, cx).position - 6.).abs() < 1e-3);
    assert!(has_focus(&player, Part::Timeline, cx));
    // Held, the sound follows the pointer, also outside the timeline.
    cx.simulate_mouse_down(
        point(px(x(0.25)), px(middle)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.run_until_parked();
    assert!((state(&player, cx).position - 3.).abs() < 1e-3);
    pointer(cx, x(0.75), middle + 200.);
    assert!((state(&player, cx).position - 9.).abs() < 1e-3);
    pointer(cx, x(0.) - 80., middle);
    assert_eq!(state(&player, cx).position, 0.);
    cx.simulate_mouse_up(
        point(px(x(0.5)), px(middle)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.run_until_parked();
    pointer(cx, x(0.9), middle);
    assert_eq!(state(&player, cx).position, 0.);
    // A sound that plays is paused while it is held and goes on when it is let go.
    player.update(cx, |player, cx| player.toggle_play(cx));
    wait_until(cx, WAIT, "the sink to run", |_| {
        output.running() == Some(true)
    });
    cx.simulate_mouse_down(
        point(px(x(0.5)), px(middle)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.run_until_parked();
    let held = state(&player, cx);
    assert!(held.paused && (held.position - 6.).abs() < 1e-3);
    cx.simulate_mouse_up(
        point(px(x(0.5)), px(middle)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.run_until_parked();
    assert!(!state(&player, cx).paused);
    player.update(cx, |player, cx| player.toggle_play(cx));
    cx.run_until_parked();
    // The keys of the timeline: a hundredth of the sound, a tenth, its ends.
    player.update(cx, |player, cx| player.seek(4., cx));
    let key = |cx: &mut VisualTestContext, key: &str| {
        cx.simulate_keystrokes(key);
        cx.run_until_parked();
        player.read_with(cx, |player, _| player.state().position)
    };
    assert!((key(cx, "right") - 4.12).abs() < 1e-6);
    assert!((key(cx, "up") - 4.24).abs() < 1e-6);
    assert!((key(cx, "left") - 4.12).abs() < 1e-6);
    assert!((key(cx, "down") - 4.).abs() < 1e-6);
    assert!((key(cx, "pageup") - 5.2).abs() < 1e-6);
    assert!((key(cx, "pagedown") - 4.).abs() < 1e-6);
    // The space bar is no key of the timeline.
    assert!((key(cx, "space") - 4.).abs() < 1e-6);
    assert!(state(&player, cx).paused);
    assert_eq!(key(cx, "home"), 0.);
    assert_eq!(key(cx, "end"), 12.);
    assert!(state(&player, cx).ended);
    // A key shows the ring of what has the keyboard: two pixels, half of them outside.
    near(
        rect(cx, "sound-ring"),
        (
            timeline.0 - 1.,
            timeline.1 - 1.,
            timeline.2 + 2.,
            timeline.3 + 2.,
        ),
    );
    // A press of the pointer takes it away again.
    press(cx, "sound-play");
    assert_eq!(cx.debug_bounds("sound-ring"), None);
    // With the keyboard on the player as a whole the arrows go a hundredth of the sound and
    // change the volume by a twentieth, and the space bar plays.
    player.update(cx, |player, cx| {
        player.toggle_play(cx);
        player.seek(4., cx);
    });
    focus(&player, Part::Player, cx);
    assert!((key(cx, "right") - 4.12).abs() < 1e-6);
    assert!((key(cx, "left") - 4.).abs() < 1e-6);
    cx.simulate_keystrokes("down down");
    cx.run_until_parked();
    assert_eq!(state(&player, cx).volume, 0.9);
    cx.simulate_keystrokes("up");
    cx.run_until_parked();
    assert_eq!(state(&player, cx).volume, 0.95);
    near(rect(cx, "sound-ring"), at(-1., -1., 462., 56.));
    cx.simulate_keystrokes("space");
    cx.run_until_parked();
    assert!(!state(&player, cx).paused);
}

#[gpui::test]
fn the_volume_opens_beside_its_button_and_mutes(cx: &mut TestAppContext) {
    let (player, mut cx, _, output) = open(&silence(), "silence.wav", cx);
    let cx = &mut cx;
    ready(&player, cx);
    let wide = rect(cx, "sound-timeline");
    assert_eq!(cx.debug_bounds("sound-volume-slider"), None);
    // The pointer on the button opens the slider to its left; the timeline gives it room.
    pointer(cx, AT.0 + 402., AT.1 + 27.);
    settled(&player, cx);
    near(rect(cx, "sound-volume"), at(318., 11., 100., 32.));
    near(rect(cx, "sound-volume-slider"), at(334., 11., 52., 32.));
    near(rect(cx, "sound-volume-track"), at(334., 25., 52., 4.));
    near(rect(cx, "sound-mute"), at(386., 11., 32., 32.));
    assert!((rect(cx, "sound-timeline").2 - (wide.2 - 68.)).abs() < 0.02);
    assert_eq!(rect(cx, "sound-volume-filled").2, 52.);
    // Its thumb shows with the pointer on the slider itself.
    assert_eq!(cx.debug_bounds("sound-volume-thumb"), None);
    pointer(cx, AT.0 + 350., AT.1 + 27.);
    settled(&player, cx);
    near(rect(cx, "sound-volume-thumb"), at(374., 21., 12., 12.));
    // A press on the slider sets the volume: 40 pixels between the thumb's ends.
    press_at(cx, AT.0 + 334. + 6. + 20., AT.1 + 27.);
    assert_eq!(state(&player, cx).volume, 0.5);
    assert_eq!(rect(cx, "sound-volume-filled").2, 26.);
    wait_until(cx, WAIT, "the sink's volume", |_| {
        output.volume() == Some(0.5)
    });
    // The slider's keys: a hundredth, a tenth, nothing and all.
    assert!(has_focus(&player, Part::Volume, cx));
    let key = |cx: &mut VisualTestContext, key: &str| {
        cx.simulate_keystrokes(key);
        cx.run_until_parked();
        player.read_with(cx, |player, _| player.state().volume)
    };
    assert_eq!(key(cx, "left"), 0.49);
    assert_eq!(key(cx, "up"), 0.5);
    assert_eq!(key(cx, "pageup"), 0.6);
    assert_eq!(key(cx, "pagedown"), 0.5);
    assert_eq!(key(cx, "home"), 0.);
    assert_eq!(key(cx, "end"), 1.);
    near(rect(cx, "sound-ring"), at(333., 10., 54., 34.));
    assert_eq!(key(cx, "pagedown"), 0.9);
    // The button mutes: the slider shows no volume, the sink hears none, and the volume
    // set is kept for when the sound is heard again.
    press(cx, "sound-mute");
    let muted = state(&player, cx);
    assert!(muted.muted && muted.volume == 0.9);
    assert_eq!(rect(cx, "sound-volume-filled").2, 0.);
    wait_until(cx, WAIT, "the sink's silence", |_| {
        output.volume() == Some(0.)
    });
    assert!(has_focus(&player, Part::Mute, cx));
    cx.simulate_keystrokes("space");
    cx.run_until_parked();
    assert!(!state(&player, cx).muted);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(state(&player, cx).muted);
    // The slider gives a muted sound its voice back.
    press_at(cx, AT.0 + 334. + 6. + 10., AT.1 + 27.);
    let heard = sound(&player, cx);
    assert!(!heard.muted && heard.volume == 0.25);
    // Left alone, the volume shuts again.
    press(cx, "sound-play");
    pointer(cx, 20., 20.);
    settled(&player, cx);
    near(rect(cx, "sound-volume"), at(386., 11., 32., 32.));
    assert_eq!(cx.debug_bounds("sound-volume-slider"), None);
    assert!((rect(cx, "sound-timeline").2 - wide.2).abs() < 0.02);
}

#[gpui::test]
fn the_menu_downloads_and_sets_the_speed(cx: &mut TestAppContext) {
    let (player, mut cx, seen, _) = open(&silence(), "silence.wav", cx);
    let cx = &mut cx;
    ready(&player, cx);
    let menu = |cx: &mut VisualTestContext| player.read_with(cx, |player, _| player.menu());
    // The three dots open the menu above them, its corner 4 inside theirs.
    press(cx, "sound-more");
    assert_eq!(
        menu(cx),
        Some(SoundMenu::Menu {
            row: 0,
            lined: false
        })
    );
    near(rect(cx, "sound-menu"), at(246., -53., 200., 92.));
    near(rect(cx, "sound-download"), at(246., -53., 200., 46.));
    near(rect(cx, "sound-speed"), at(246., -7., 200., 46.));
    // A row the pointer moves on has the keyboard, but for its words, which pass no move
    // on (measured on "Playback speed": its words from 45 on, 14 high); a press on the
    // words gives it the keyboard too.
    let menu_row = |cx: &mut VisualTestContext| match menu(cx) {
        Some(SoundMenu::Menu { row, lined: false }) => row,
        other => panic!("the menu is {other:?}"),
    };
    pointer(cx, AT.0 + 246. + 60., AT.1 + 16.);
    assert_eq!(menu_row(cx), 0);
    pointer(cx, AT.0 + 246. + 60., AT.1 + 27.);
    assert_eq!(menu_row(cx), 1);
    pointer(cx, AT.0 + 246. + 150., AT.1 - 30.);
    assert_eq!(menu_row(cx), 0);
    pointer(cx, AT.0 + 246. + 60., AT.1 + 16.);
    assert_eq!(menu_row(cx), 0);
    cx.simulate_mouse_down(
        point(px(AT.0 + 246. + 60.), px(AT.1 + 16.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.run_until_parked();
    assert_eq!(menu_row(cx), 1);
    // Let go beside the menu, the press does nothing more and the menu stays.
    pointer(cx, AT.0 + 246. + 3., AT.1 - 30.);
    cx.simulate_mouse_up(
        point(px(AT.0 + 246. + 3.), px(AT.1 - 30.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.run_until_parked();
    assert_eq!(menu_row(cx), 0);
    // "Download" asks the page for it.
    press(cx, "sound-download");
    assert_eq!(*seen.borrow(), [SoundViewEvent::Download]);
    assert_eq!(menu(cx), None);
    // A press beside the menu shuts it. The menu lies over the three dots but for their
    // last 4 pixels, where a press shuts it too.
    press(cx, "sound-more");
    press_at(cx, 20., 20.);
    assert_eq!(menu(cx), None);
    press(cx, "sound-more");
    assert!(menu(cx).is_some());
    press_at(cx, AT.0 + 448., AT.1 + 41.);
    assert_eq!(menu(cx), None);
    // "Playback speed" opens the list in the same corner, around the speed set.
    press(cx, "sound-more");
    press(cx, "sound-speed");
    assert_eq!(
        menu(cx),
        Some(SoundMenu::Speeds {
            row: 4,
            lined: false
        })
    );
    redraw(&player, cx);
    near(rect(cx, "sound-speeds"), at(246., -211., 200., 250.));
    near(
        rect(cx, "sound-rate-4"),
        at(246., -211. + 192. - 91., 185., 48.),
    );
    near(
        rect(cx, "sound-rate-set"),
        at(246. + 136., -211. + 101. + 15., 18., 18.),
    );
    near(
        rect(cx, "sound-rate-6"),
        at(246., -211. + 288. - 91., 185., 48.),
    );
    // The pointer on a speed, its words too, gives it the keyboard.
    pointer(cx, AT.0 + 246. + 65., AT.1 - 38.);
    assert_eq!(
        menu(cx),
        Some(SoundMenu::Speeds {
            row: 5,
            lined: false
        })
    );
    press(cx, "sound-rate-6");
    assert_eq!(menu(cx), None);
    assert_eq!(sound(&player, cx).rate, 1.5);
    // "Options" leads back to the menu.
    press(cx, "sound-more");
    press(cx, "sound-speed");
    redraw(&player, cx);
    player.update(cx, |player, cx| player.show_speeds(false, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("up up up up up up up");
    cx.run_until_parked();
    assert_eq!(
        menu(cx),
        Some(SoundMenu::Speeds {
            row: 0,
            lined: true
        })
    );
    // The row the keyboard is on has a line around it and is larger by it.
    near(rect(cx, "sound-speeds-back"), at(246., -211., 185., 50.));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(
        menu(cx),
        Some(SoundMenu::Menu {
            row: 0,
            lined: true
        })
    );
    near(rect(cx, "sound-menu"), at(246., -55., 200., 94.));
    near(rect(cx, "sound-download"), at(246., -55., 200., 48.));
    // The arrows stop at the ends; the second row opens the list around the speed set,
    // and the keyboard picks from it.
    cx.simulate_keystrokes("up down down enter");
    cx.run_until_parked();
    assert_eq!(
        menu(cx),
        Some(SoundMenu::Speeds {
            row: 6,
            lined: true
        })
    );
    cx.simulate_keystrokes("down down down down");
    cx.run_until_parked();
    assert_eq!(
        menu(cx),
        Some(SoundMenu::Speeds {
            row: 8,
            lined: true
        })
    );
    // The last row was scrolled to: it ends where the list ends.
    let (_, top, _, high) = rect(cx, "sound-rate-8");
    assert!((top + high - (AT.1 + 39.)).abs() < 0.02);
    cx.simulate_keystrokes("up space");
    cx.run_until_parked();
    assert_eq!(menu(cx), None);
    assert_eq!(sound(&player, cx).rate, 1.75);
    // The keyboard is back on the three dots, without a ring; the space bar opens the
    // menu from there and Escape shuts it and shows the ring.
    assert!(has_focus(&player, Part::More, cx));
    assert_eq!(cx.debug_bounds("sound-ring"), None);
    cx.simulate_keystrokes("space");
    cx.run_until_parked();
    assert_eq!(
        menu(cx),
        Some(SoundMenu::Menu {
            row: 0,
            lined: true
        })
    );
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(menu(cx), None);
    assert!(has_focus(&player, Part::More, cx));
    near(rect(cx, "sound-ring"), at(417., 10., 34., 34.));
    assert_eq!(*seen.borrow(), [SoundViewEvent::Download]);
}

#[gpui::test]
fn a_file_nothing_decodes_says_so(cx: &mut TestAppContext) {
    // No sound at all under the name of one.
    let noise: Vec<u8> = (0..4096u32).map(|at| (at * 31 % 251) as u8).collect();
    let (player, mut cx, seen, _) = open(&noise, "noise.mp3", cx);
    let cx = &mut cx;
    wait_until(cx, WAIT, "the failure", |_| !seen.borrow().is_empty());
    assert_eq!(*seen.borrow(), [SoundViewEvent::Failed]);
    assert!(!player.read_with(cx, |player, _| player.is_ready()));
}

#[gpui::test]
fn a_player_that_is_closed_while_it_plays_leaves_nothing(cx: &mut TestAppContext) {
    let (player, mut cx, _, output) = open(TONE, "tone.wav", cx);
    let cx = &mut cx;
    ready(&player, cx);
    press(cx, "sound-play");
    wait_until(cx, WAIT, "the sink to run", |_| {
        output.running() == Some(true)
    });
    assert!(!output.gone.load(Ordering::SeqCst));
    // The tab is closed: the page lets go of the player.
    let window = cx.update(|window, _| window.window_handle());
    window
        .update(cx, |holder, _, cx| {
            let Ok(holder) = holder.downcast::<Holder>() else {
                panic!("the window holds the player");
            };
            holder.update(cx, |holder, cx| {
                holder.player = None;
                cx.notify();
            });
        })
        .ok();
    drop(player);
    cx.run_until_parked();
    // Its thread has ended and its sink with it.
    wait_until(cx, WAIT, "the sink to go", |_| {
        output.gone.load(Ordering::SeqCst)
    });
}
