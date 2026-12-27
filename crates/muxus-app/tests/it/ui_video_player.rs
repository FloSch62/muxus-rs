//! The player of a video file as a window drives it: where the picture and the engine's
//! controls over it are, that the pictures follow the film's time, when the controls go and
//! come back, the whole screen, and what is shown of a film whose pictures nothing decodes.
//! The sound plays to nobody, against a clock the tests move.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::{
    Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, TestAppContext, VisualTestContext,
};
use muxus_app::features::sftp::sound::controls::{self, FILM_LARGE, FILM_SMALL};
use muxus_app::features::sftp::sound::sink::{ClockSink, SinkProbe};
use muxus_app::features::sftp::sound_view::{SoundMenu, SoundOutput, SoundView};
use muxus_app::features::sftp::video_view::{VideoView, VideoViewEvent, fitted};
use muxus_ui::gpui_kit::{
    AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, Window, div, point, px,
};

/// Two seconds of color bars, 640 by 360, five pictures a second, with a tone:
/// `ffmpeg -f lavfi -i smptebars=size=640x360:rate=5 -f lavfi -i
/// sine=frequency=440:sample_rate=8000 -t 2 -c:v libx264 -preset veryslow -crf 35 -pix_fmt
/// yuv420p -g 5 -bf 0 -c:a aac -b:a 16k -ac 1 -fflags +bitexact -flags:v +bitexact -flags:a
/// +bitexact -map_metadata -1 film.mp4`.
const FILM: &[u8] = include_bytes!("../fixtures/previews/film.mp4");
/// A second of pictures in HEVC, which nothing here decodes as the engine does not, with a
/// tone.
const HEVC: &[u8] = include_bytes!("../fixtures/previews/bars-hevc.mp4");

const WAIT: Duration = Duration::from_secs(20);
/// The room the holder gives the player.
const ROOM: (f32, f32) = (1077., 676.);

struct Holder {
    video: Entity<VideoView>,
}

impl Render for Holder {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w(px(ROOM.0)).h(px(ROOM.1)).child(self.video.clone())
    }
}

type Clock = Arc<Mutex<Option<SinkProbe>>>;
type Seen = Arc<Mutex<Vec<VideoViewEvent>>>;

fn open(
    bytes: &[u8],
    name: &'static str,
    cx: &mut TestAppContext,
) -> (Entity<VideoView>, VisualTestContext, Clock, Seen) {
    cx.executor().allow_parking();
    cx.update(|cx| muxus_ui::init(muxus_ui::theme::Mode::Light, cx));
    let clock = Clock::default();
    cx.update(|cx| {
        let clock = clock.clone();
        cx.set_global(SoundOutput(Arc::new(move |format| {
            let (sink, probe) = ClockSink::manual(format);
            *clock.lock().unwrap() = Some(probe);
            Box::new(sink)
        })));
    });
    let seen = Seen::default();
    let bytes = Arc::new(bytes.to_vec());
    let window = cx.add_window({
        let seen = seen.clone();
        move |_, cx| {
            let video = cx.new(|cx| VideoView::new(bytes, name, cx));
            cx.subscribe(&video, move |_, _, event: &VideoViewEvent, _| {
                seen.lock().unwrap().push(*event);
            })
            .detach();
            Holder { video }
        }
    });
    let video = window
        .update(cx, |holder, _, _| holder.video.clone())
        .expect("the window");
    let cx = VisualTestContext::from_window(window.into(), cx);
    (video, cx, clock, seen)
}

/// Draws the player anew until `done` says so.
fn until(
    video: &Entity<VideoView>,
    cx: &mut VisualTestContext,
    what: &str,
    mut done: impl FnMut(&mut VisualTestContext) -> bool,
) {
    let began = Instant::now();
    loop {
        video.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        assert!(began.elapsed() < WAIT, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The controls of the film, once it is open, its sound is read and a picture is on show.
fn opened(video: &Entity<VideoView>, cx: &mut VisualTestContext) -> Entity<SoundView> {
    until(video, cx, "the film", |cx| {
        video.read_with(cx, |video, cx| {
            video.picture_at().is_some()
                && video
                    .controls()
                    .is_some_and(|controls| controls.read(cx).is_ready())
        })
    });
    let controls = video
        .read_with(cx, |video, _| video.controls())
        .expect("the controls");
    // The timeline's track is as wide as it was first drawn.
    redraw(video, &controls, cx);
    controls
}

fn redraw(video: &Entity<VideoView>, controls: &Entity<SoundView>, cx: &mut VisualTestContext) {
    controls.update(cx, |_, cx| cx.notify());
    video.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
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

fn pointer(cx: &mut VisualTestContext, x: f32, y: f32) {
    cx.simulate_mouse_move(point(px(x), px(y)), None, Modifiers::none());
    cx.run_until_parked();
}

/// Lets so much of the sound be heard, a little at a time as the player's thread feeds its
/// sink.
fn run(clock: &Clock, milliseconds: u64) {
    let probe = clock.lock().unwrap().clone().expect("the sink");
    for _ in 0..milliseconds / 25 {
        let written = probe.seen().samples.len();
        probe.advance(Duration::from_millis(25));
        let waited = Instant::now();
        while probe.seen().samples.len() == written && waited.elapsed() < Duration::from_millis(120)
        {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    std::thread::sleep(Duration::from_millis(40));
}

#[gpui::test]
fn the_picture_is_in_the_middle_with_the_engines_controls_over_it(cx: &mut TestAppContext) {
    let (video, mut cx, _clock, seen) = open(FILM, "film.mp4", cx);
    let cx = &mut cx;
    let controls = opened(&video, cx);
    assert_eq!(*seen.lock().unwrap(), [VideoViewEvent::Opened]);
    assert_eq!(
        video.read_with(cx, |video, _| video.size()),
        Some((640, 360))
    );
    let state = controls.read_with(cx, |controls, _| controls.state());
    assert!(state.paused);
    assert_eq!(state.duration, 2.);

    // The picture at its own size, in the middle of the room.
    let (x, y) = ((ROOM.0 - 640.) / 2., (ROOM.1 - 360.) / 2.);
    near(rect(cx, "video-room"), (0., 0., ROOM.0, ROOM.1));
    near(rect(cx, "video-player"), (x, y, 640., 360.));
    near(rect(cx, "sound-player"), (x, y, 640., 360.));
    // The row of buttons 48 high over the timeline of 24, at the picture's foot.
    near(rect(cx, "sound-bar"), (x, y + 288., 640., 72.));
    near(rect(cx, "sound-play"), (x, y + 288., 48., 48.));
    let time = rect(cx, "sound-time");
    assert!((time.0 - (x + 48.)).abs() < 0.02, "{time:?}");
    near(rect(cx, "sound-volume"), (x + 496., y + 288., 48., 48.));
    near(rect(cx, "sound-full"), (x + 544., y + 288., 48., 48.));
    near(rect(cx, "sound-more"), (x + 592., y + 288., 48., 48.));
    near(rect(cx, "sound-timeline"), (x, y + 336., 640., 24.));
    // The picture takes a press everywhere above them.
    near(rect(cx, "sound-picture"), (x, y, 640., 288.));

    // The volume opens to the left of its button, 116 wide.
    pointer(cx, x + 520., y + 312.);
    std::thread::sleep(Duration::from_millis(controls::SLIDER_FADE + 40));
    redraw(&video, &controls, cx);
    redraw(&video, &controls, cx);
    near(rect(cx, "sound-volume"), (x + 428., y + 288., 116., 48.));

    // The menu ends 4 from the picture's right and 28 over its foot, with a third row.
    controls.update(cx, |controls, cx| controls.toggle_menu(cx));
    cx.run_until_parked();
    near(rect(cx, "sound-menu"), (x + 436., y + 194., 200., 138.));
    assert!(cx.debug_bounds("sound-pip").is_some());
}

#[gpui::test]
fn the_pictures_follow_the_films_time(cx: &mut TestAppContext) {
    let (video, mut cx, clock, _seen) = open(FILM, "film.mp4", cx);
    let cx = &mut cx;
    let controls = opened(&video, cx);
    let at = |cx: &mut VisualTestContext| video.read_with(cx, |video, _| video.picture_at());
    assert_eq!(at(cx), Some(0.));

    // A press on the picture plays the film.
    let picture = cx.debug_bounds("sound-picture").expect("the picture");
    cx.simulate_click(picture.center(), Modifiers::none());
    cx.run_until_parked();
    until(&video, cx, "the film to play", |cx| {
        !controls.read_with(cx, |controls, _| controls.sound().paused)
    });
    run(&clock, 700);
    until(&video, cx, "the picture at 0.6", |cx| {
        at(cx).is_some_and(|at| (at - 0.6).abs() < 0.011)
    });

    // A jump, forth and back: the picture on show at that time.
    for (to, shown) in [(1.5, 1.4), (0.3, 0.2)] {
        controls.update(cx, |controls, cx| controls.seek(to, cx));
        until(&video, cx, "the picture after a jump", |cx| {
            at(cx).is_some_and(|at| (at - shown).abs() < 0.011)
        });
    }
}

#[gpui::test]
fn the_controls_go_while_a_film_plays_and_come_back(cx: &mut TestAppContext) {
    let (video, mut cx, _clock, _seen) = open(FILM, "film.mp4", cx);
    let cx = &mut cx;
    let controls = opened(&video, cx);
    let shown =
        |cx: &mut VisualTestContext| controls.read_with(cx, |controls, _| controls.film_shown());
    let rest = |cx: &mut VisualTestContext, milliseconds: u64| {
        controls.update(cx, |controls, cx| {
            controls.rest(Duration::from_millis(milliseconds), cx);
        });
        redraw(&video, &controls, cx);
        redraw(&video, &controls, cx);
    };
    let picture = cx.debug_bounds("sound-picture").expect("the picture");
    let bar = cx.debug_bounds("sound-bar").expect("the controls");

    // A film that does not play keeps its controls however long the pointer rests.
    pointer(cx, picture.center().x.into(), picture.center().y.into());
    rest(cx, 5000);
    assert!(shown(cx));

    // One that plays loses them two and a half seconds after the pointer last moved, in a
    // second.
    controls.update(cx, |controls, cx| controls.toggle_play(cx));
    until(&video, cx, "the film to play", |cx| {
        !controls.read_with(cx, |controls, _| controls.state().paused)
    });
    redraw(&video, &controls, cx);
    assert!(shown(cx));
    rest(cx, controls::FILM_HIDE_AFTER - 200);
    assert!(shown(cx));
    rest(cx, 250);
    assert!(!shown(cx));
    assert!(
        cx.debug_bounds("sound-bar").is_some(),
        "they are on their way out"
    );
    rest(cx, controls::FILM_FADE_OUT + 50);
    assert!(cx.debug_bounds("sound-bar").is_none());

    // The pointer moves over the picture: they are back at once, and stay while it is on
    // them.
    pointer(
        cx,
        f32::from(picture.center().x) + 3.,
        picture.center().y.into(),
    );
    redraw(&video, &controls, cx);
    assert!(shown(cx));
    assert!(cx.debug_bounds("sound-bar").is_some());
    pointer(
        cx,
        f32::from(bar.origin.x) + 200.,
        f32::from(bar.origin.y) + 24.,
    );
    redraw(&video, &controls, cx);
    rest(cx, 5000);
    assert!(shown(cx));

    // The pointer leaves the film: they go at once.
    pointer(cx, 20., 20.);
    redraw(&video, &controls, cx);
    assert!(!shown(cx));

    // An open menu keeps them.
    controls.update(cx, |controls, cx| controls.toggle_menu(cx));
    redraw(&video, &controls, cx);
    assert!(matches!(
        controls.read_with(cx, |controls, _| controls.menu()),
        Some(SoundMenu::Menu { .. })
    ));
    rest(cx, 5000);
    assert!(shown(cx));
}

#[gpui::test]
fn a_double_click_takes_the_whole_screen_and_esc_gives_it_back(cx: &mut TestAppContext) {
    let (video, mut cx, _clock, _seen) = open(FILM, "film.mp4", cx);
    let cx = &mut cx;
    let controls = opened(&video, cx);
    let picture = cx.debug_bounds("sound-picture").expect("the picture");
    let twice = |cx: &mut VisualTestContext| {
        cx.simulate_click(picture.center(), Modifiers::none());
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: picture.center(),
            modifiers: Modifiers::none(),
            click_count: 2,
            first_mouse: false,
        });
        cx.simulate_event(MouseUpEvent {
            button: MouseButton::Left,
            position: picture.center(),
            modifiers: Modifiers::none(),
            click_count: 2,
        });
        cx.run_until_parked();
    };
    twice(cx);
    redraw(&video, &controls, cx);
    assert!(controls.read_with(cx, |controls, _| controls.fullscreen()));
    assert!(cx.update(|window, _| window.is_fullscreen()));
    // The two clicks of it leave the film as it was: not playing.
    assert!(controls.read_with(cx, |controls, _| controls.sound().paused));

    // The film alone fills the window as far as its shape lets it, under controls of the
    // size the engine has for a film so wide.
    let view = cx.update(|window, _| window.viewport_size());
    let (wide, high) = (f32::from(view.width), f32::from(view.height));
    let (w, h) = fitted((640., 360.), (wide, high), true);
    let (x, y) = ((wide - w) / 2., (high - h) / 2.);
    near(rect(cx, "video-player"), (x, y, w, h));
    let size = controls::film_size(w);
    assert_eq!(size, if w >= 1441. { FILM_LARGE } else { FILM_SMALL });
    let row = y + h - 24. - size.button;
    near(
        rect(cx, "sound-play"),
        (x + size.before, row, size.button, size.button),
    );
    near(
        rect(cx, "sound-more"),
        (
            x + w - size.after - size.button,
            row,
            size.button,
            size.button,
        ),
    );
    near(rect(cx, "sound-timeline"), (x, y + h - 24., w, 24.));

    // Esc gives the screen back; so does the button that took it.
    cx.simulate_keystrokes("escape");
    redraw(&video, &controls, cx);
    assert!(!controls.read_with(cx, |controls, _| controls.fullscreen()));
    assert!(!cx.update(|window, _| window.is_fullscreen()));
    near(
        rect(cx, "video-player"),
        ((ROOM.0 - 640.) / 2., (ROOM.1 - 360.) / 2., 640., 360.),
    );
    for on in [true, false] {
        let full = cx.debug_bounds("sound-full").expect("the button");
        cx.simulate_click(full.center(), Modifiers::none());
        cx.run_until_parked();
        redraw(&video, &controls, cx);
        assert_eq!(
            controls.read_with(cx, |controls, _| controls.fullscreen()),
            on
        );
    }
}

#[gpui::test]
fn the_large_controls_are_where_the_engine_has_them(cx: &mut TestAppContext) {
    // Measured on a film of 1920: boxes of 64 from 16, the track 32 from either edge.
    assert_eq!(controls::film_size(1440.), FILM_SMALL);
    assert_eq!(controls::film_size(1441.), FILM_LARGE);
    let (video, mut cx, _clock, _seen) = open(FILM, "film.mp4", cx);
    let cx = &mut cx;
    let controls = opened(&video, cx);
    // The film takes a window of 1920 by 1080.
    cx.simulate_resize(gpui::size(px(1920.), px(1080.)));
    controls.update_in(cx, |controls, window, cx| {
        controls.toggle_fullscreen(window, cx)
    });
    redraw(&video, &controls, cx);
    redraw(&video, &controls, cx);
    near(rect(cx, "video-player"), (0., 0., 1920., 1080.));
    near(rect(cx, "sound-bar"), (0., 992., 1920., 88.));
    near(rect(cx, "sound-play"), (16., 992., 64., 64.));
    let time = rect(cx, "sound-time");
    assert!((time.0 - 80.).abs() < 0.02, "{time:?}");
    near(rect(cx, "sound-volume"), (1712., 992., 64., 64.));
    near(rect(cx, "sound-full"), (1776., 992., 64., 64.));
    near(rect(cx, "sound-more"), (1840., 992., 64., 64.));
    near(rect(cx, "sound-timeline"), (0., 1056., 1920., 24.));
    controls.update(cx, |controls, cx| controls.toggle_menu(cx));
    cx.run_until_parked();
    near(rect(cx, "sound-menu"), (1700., 914., 200., 138.));
}

#[gpui::test]
fn picture_in_picture_is_a_small_window_of_the_films_own(cx: &mut TestAppContext) {
    let (video, mut cx, _clock, _seen) = open(FILM, "film.mp4", cx);
    let cx = &mut cx;
    let controls = opened(&video, cx);
    let small = |cx: &mut VisualTestContext| video.read_with(cx, |video, _| video.small_window());

    // The menu's third row opens it; where the film was it says so, and the row is the
    // way back.
    controls.update(cx, |controls, cx| controls.toggle_menu(cx));
    cx.run_until_parked();
    let row = cx.debug_bounds("sound-pip").expect("the row");
    cx.simulate_click(row.center(), Modifiers::none());
    until(&video, cx, "the small window", |cx| small(cx).is_some());
    redraw(&video, &controls, cx);
    assert_eq!(cx.windows().len(), 2);
    assert!(controls.read_with(cx, |controls, _| controls.in_picture_in_picture()));
    assert!(
        controls
            .read_with(cx, |controls, _| controls.menu())
            .is_none()
    );
    let (x, y) = ((ROOM.0 - 640.) / 2., (ROOM.1 - 360.) / 2.);
    let away = rect(cx, "video-away");
    assert!(
        (away.0 - (x + 16.)).abs() < 0.02 && (away.1 - (y + 8.)).abs() < 0.02,
        "{away:?}"
    );
    assert!((away.3 - 20.).abs() < 0.02, "{away:?}");

    // The window: the film's picture, and under the pointer its controls.
    let window = small(cx).expect("the small window");
    let mut there = VisualTestContext::from_window(window, cx);
    there.run_until_parked();
    let whole = there
        .debug_bounds("pip-window")
        .expect("the window's picture");
    // The pointer is somewhere else: the picture alone.
    there.simulate_mouse_move(
        point(whole.size.width + px(40.), whole.size.height + px(40.)),
        None,
        Modifiers::none(),
    );
    there.run_until_parked();
    assert!(there.debug_bounds("pip-play").is_none());
    there.simulate_mouse_move(whole.center(), None, Modifiers::none());
    there.run_until_parked();
    let (wide, high) = (f32::from(whole.size.width), f32::from(whole.size.height));
    // The disc of 48 in the middle of what is above the last 30, the icons at the head.
    near(
        rect(&mut there, "pip-play"),
        ((wide - 48.) / 2., (high - 30.) / 2. - 24., 48., 48.),
    );
    near(rect(&mut there, "pip-close"), (wide - 28., 5., 24., 24.));
    near(rect(&mut there, "pip-back"), (wide - 52., 5., 24., 24.));
    near(
        rect(&mut there, "pip-timeline"),
        (20., high - 54.5, wide - 40., 16.),
    );

    // Its disc plays the film, ten seconds on is the film's end, the sound's sign mutes.
    let press = |there: &mut VisualTestContext, name: &'static str| {
        let place = there
            .debug_bounds(name)
            .unwrap_or_else(|| panic!("{name} is drawn"));
        there.simulate_click(place.center(), Modifiers::none());
        there.run_until_parked();
    };
    press(&mut there, "pip-play");
    until(&video, cx, "the film to play", |cx| {
        !controls.read_with(cx, |controls, _| controls.sound().paused)
    });
    press(&mut there, "pip-mute");
    assert!(controls.read_with(cx, |controls, _| controls.sound().muted));

    // Its cross closes it and stops the film, which is where it was again.
    press(&mut there, "pip-close");
    until(&video, cx, "the film to stop", |cx| {
        controls.read_with(cx, |controls, _| controls.sound().paused)
    });
    assert!(small(cx).is_none());
    assert_eq!(cx.windows().len(), 1);
    assert!(!controls.read_with(cx, |controls, _| controls.in_picture_in_picture()));
    redraw(&video, &controls, cx);
    assert!(cx.debug_bounds("video-away").is_none());

    // The row again, and then the row's other word: the film comes back and plays on.
    for on in [true, false] {
        controls.update(cx, |controls, cx| controls.picture_in_picture(cx));
        until(&video, cx, "the small window to follow", |cx| {
            small(cx).is_some() == on
        });
        assert_eq!(cx.windows().len(), 1 + usize::from(on));
    }
}

#[gpui::test]
fn a_film_whose_pictures_nothing_decodes_plays_its_sound(cx: &mut TestAppContext) {
    let (video, mut cx, _clock, seen) = open(HEVC, "clip.mp4", cx);
    let cx = &mut cx;
    until(&video, cx, "the sound", |cx| {
        video.read_with(cx, |video, cx| {
            video
                .controls()
                .is_some_and(|controls| controls.read(cx).is_ready())
        })
    });
    let controls = video
        .read_with(cx, |video, _| video.controls())
        .expect("the controls");
    redraw(&video, &controls, cx);
    assert_eq!(*seen.lock().unwrap(), [VideoViewEvent::Opened]);
    assert_eq!(video.read_with(cx, |video, _| video.size()), None);
    assert!(!controls.read_with(cx, |controls, _| controls.is_film()));
    // The engine's player without a picture, 300 by 150, the controls of a sound at its foot.
    let (x, y) = ((ROOM.0 - 300.) / 2., (ROOM.1 - 150.) / 2.);
    near(rect(cx, "video-player"), (x, y, 300., 150.));
    near(rect(cx, "sound-player"), (x, y + 96., 300., 54.));
}

#[gpui::test]
fn a_file_with_neither_pictures_nor_sound_says_so(cx: &mut TestAppContext) {
    let noise: Vec<u8> = (0..4096u32).map(|at| (at * 31 % 251) as u8).collect();
    let (video, mut cx, _clock, seen) = open(&noise, "clip.webm", cx);
    let cx = &mut cx;
    until(&video, cx, "the refusal", |_| {
        seen.lock().unwrap().contains(&VideoViewEvent::Failed)
    });
    assert!(video.read_with(cx, |video, _| video.controls()).is_none());
}
