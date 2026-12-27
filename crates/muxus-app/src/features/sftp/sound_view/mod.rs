//! The player of a sound file: the controls Chromium gives `<audio controls>`, which is what
//! the client shows such a file with (`AudioViewer` in `components/FilePreview.tsx`).
//!
//! A panel with a button to play and pause, the time and the sound's length, a timeline, the
//! volume with a slider that opens beside its button, and three dots with a menu: "Download"
//! and "Playback speed", which opens the list of speeds. Where each part is and what a
//! pointer or a key on it does is in [`controls`](super::sound::controls), measured in the
//! engine of Electron 45.8.2; the sound itself is a [`SoundPlayer`]'s. The controls follow
//! the app's theme as they follow the page's `color-scheme` in the client.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use muxus_ui::color::{alpha, hex};
use muxus_ui::gpui_kit::prelude::FluentBuilder;
use muxus_ui::gpui_kit::{
    AnyElement, App, Bounds, BoxShadow, ClickEvent, Context, Div, EventEmitter, FocusHandle,
    Global, Hsla, InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Render, ScrollHandle, SharedString,
    Stateful, StatefulInteractiveElement, Styled, Task, Window, canvas, deferred, div,
    linear_color_stop, linear_gradient, point, px,
};
use muxus_ui::icon::icon;
use muxus_ui::label::{Label, label};
use muxus_ui::theme::{ActiveTheme, fonts};
use muxus_ui::widgets::focus::focus_visible;
use muxus_ui::zoom::unzoom;

use super::palette::media_controls as colors;
use super::pdf_view::scroll::ReaderScroll;
use super::sound::controls::{
    self, Act, BUTTON, BUTTON_FADE, EDGE, FilmSize, GLYPH, HEIGHT, MENU_BOTTOM, MENU_RIGHT,
    MENU_ROW, MENU_TEXT, MENU_WIDTH, Part, RATES, ROW_LINE, SLIDER_EDGE, SLIDER_FADE, SPEED_HEIGHT,
    SPEED_ROW, SPEED_SCROLLBAR, THUMB, TRACK, VOLUME_OPEN, VOLUME_TRACK, WIDTH,
};
use super::sound::decode::{Silence, Sound, SoundReader};
use super::sound::player::{PlayerState, SoundPlayer};
use super::sound::sink::{ClockSink, Sink, SoundFormat};

/// What the player asks of the page around it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SoundViewEvent {
    /// "Download" of the menu: the file is saved as the page saves it.
    Download,
    /// Nothing here decodes the file (the element's `error`).
    Failed,
    /// A film's button for the whole screen, a double click on its picture or the Esc key
    /// there: the film takes the screen, or gives it back.
    Fullscreen(bool),
    /// "Picture in picture" of a film's menu.
    PictureInPicture,
}

/// Makes the output a sound is played to, for the format wished for.
pub type SinkMaker = Arc<dyn Fn(SoundFormat) -> Box<dyn Sink> + Send + Sync>;

/// The output every player of this app plays to, where it is not this computer's own: tests
/// and scenes play against a clock.
pub struct SoundOutput(pub SinkMaker);

impl Global for SoundOutput {}

/// The font Chromium writes the controls in (`Roboto-Regular, Roboto, sans-serif`): Roboto
/// where the system has it, else what `sans-serif` is to the engine there. The system is
/// asked once, before the app adds fonts of its own.
pub fn system_sans(cx: &mut App) -> SharedString {
    struct Sans(SharedString);
    impl Global for Sans {}
    if let Some(sans) = cx.try_global::<Sans>() {
        return sans.0.clone();
    }
    const WISHED: &[&str] = if cfg!(target_os = "macos") {
        &["Roboto", "Helvetica", "Arial"]
    } else {
        // Arial, or what stands in for it with the same widths.
        &[
            "Roboto",
            "Arial",
            "Liberation Sans",
            "Arimo",
            "Albany AMT",
            "Helvetica",
            "DejaVu Sans",
            "Noto Sans",
        ]
    };
    let there = cx.text_system().all_font_names();
    let family = WISHED
        .iter()
        .find(|wished| there.iter().any(|name| name == *wished))
        .copied()
        .unwrap_or(fonts::UI);
    let family = SharedString::from(family);
    cx.set_global(Sans(family.clone()));
    family
}

/// The timing `ease` of a CSS transition: `cubic-bezier(0.25, 0.1, 0.25, 1)`.
fn ease(x: f32) -> f32 {
    let curve = |t: f32, a: f32, b: f32| {
        let u = 1. - t;
        3. * u * u * t * a + 3. * u * t * t * b + t * t * t
    };
    let (mut low, mut high) = (0., 1.);
    for _ in 0..24 {
        let middle = (low + high) / 2.;
        if curve(middle, 0.25, 0.25) < x {
            low = middle;
        } else {
            high = middle;
        }
    }
    curve((low + high) / 2., 0.1, 1.)
}

/// A number on its way to where it is wanted, as a CSS transition takes it there.
#[derive(Debug, Clone, Copy)]
struct Eased {
    from: f32,
    to: f32,
    since: Instant,
    takes: Duration,
}

impl Eased {
    fn at(value: f32, takes: u64) -> Self {
        Self {
            from: value,
            to: value,
            since: Instant::now(),
            takes: Duration::from_millis(takes),
        }
    }

    /// As [`Self::aim`], and the way there takes so long.
    fn aim_in(&mut self, to: f32, takes: u64) {
        if to != self.to {
            self.takes = Duration::from_millis(takes);
        }
        self.aim(to);
    }

    fn aim(&mut self, to: f32) {
        if to != self.to {
            self.from = self.now();
            self.to = to;
            self.since = Instant::now();
        }
    }

    fn moving(&self) -> bool {
        self.from != self.to && self.since.elapsed() < self.takes
    }

    fn now(&self) -> f32 {
        if !self.moving() {
            return self.to;
        }
        let passed = self.since.elapsed().as_secs_f32() / self.takes.as_secs_f32();
        self.from + (self.to - self.from) * ease(passed.clamp(0., 1.))
    }
}

enum Stage {
    /// The file is being read: the controls are there and do nothing yet.
    Opening,
    Ready(SoundPlayer),
    Failed,
}

/// What is open above the three dots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SoundMenu {
    /// The menu, the keyboard on its `row`: "Download", "Playback speed".
    Menu { row: usize, lined: bool },
    /// The list of speeds, the keyboard on its `row`: "Options", then the speeds.
    Speeds { row: usize, lined: bool },
}

/// What the pointer holds.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Held {
    /// The timeline's thumb; the sound was playing and goes on when it is let go.
    Time {
        resume: bool,
    },
    Volume,
}

/// Where a part was drawn: its left edge and its width, in CSS pixels of the window.
type Place = Rc<Cell<Option<(f32, f32)>>>;

/// How a slider is drawn: on a dark ground, and as a film's.
#[derive(Clone, Copy)]
struct Skin {
    dark: bool,
    film: bool,
}

/// What the controls of a film have beyond those of a sound.
struct Film {
    size: FilmSize,
    /// When the pointer last moved over the film, or the film began to play; nothing once
    /// the pointer left.
    stirred: Option<Instant>,
    /// The pointer is on the row of buttons or the timeline.
    over_bar: bool,
    was_paused: bool,
    /// How much of the controls is to be seen.
    panel: Eased,
    over_full: bool,
    full_glow: Eased,
    full_focus: FocusHandle,
    fullscreen: bool,
    /// The window was not on the whole screen before the film took it.
    took_screen: bool,
    /// The film plays in its small window.
    small: bool,
    _hiding: Option<Task<()>>,
}

pub struct SoundView {
    stage: Stage,
    /// What the controls show. The time of a sound that plays is told every quarter of a
    /// second, as the engine tells it.
    shown: PlayerState,
    focus: [FocusHandle; 6],
    /// The parts the pointer is over; the volume's slider is one beside `Part::Volume`,
    /// which stands for the slider and its button together here.
    over: [bool; 6],
    over_slider: bool,
    /// The keyboard came back to the three dots from the menu without a ring.
    quiet: bool,
    play_glow: Eased,
    more_glow: Eased,
    time_thumb: Eased,
    volume_thumb: Eased,
    volume_open: Eased,
    volume_back: Eased,
    menu: Option<SoundMenu>,
    held: Option<Held>,
    track: Place,
    slider: Place,
    dots: Rc<Cell<Option<Bounds<Pixels>>>>,
    speeds: ScrollHandle,
    family: SharedString,
    film: Option<Film>,
    /// How wide the controls of a sound are.
    width: f32,
    _opening: Option<Task<()>>,
    telling: Option<Task<()>>,
    _ending: Option<Task<()>>,
}

impl EventEmitter<SoundViewEvent> for SoundView {}

/// The line a row's text stands in.
const MENU_LINE: f32 = 14.;

fn tint(color: (&str, f32)) -> Hsla {
    alpha(hex(color.0), color.1)
}

impl SoundView {
    /// A player for the file's `bytes`, which it starts to read; `name` says by its ending
    /// what kind of sound to expect.
    pub fn new(bytes: Arc<Vec<u8>>, name: &str, cx: &mut Context<Self>) -> Self {
        Self::open(bytes, name, None, cx)
    }

    /// The controls of a film whose pictures last `seconds`: they lie over the pictures and
    /// play the film's sound. A film without sound plays silence of that length, so that it
    /// has the same clock and the same end.
    pub fn film(bytes: Arc<Vec<u8>>, name: &str, seconds: f64, cx: &mut Context<Self>) -> Self {
        Self::open(bytes, name, Some(seconds), cx)
    }

    fn open(bytes: Arc<Vec<u8>>, name: &str, film: Option<f64>, cx: &mut Context<Self>) -> Self {
        let extension = name
            .rsplit_once('.')
            .map(|(_, extension)| extension.to_ascii_lowercase())
            .unwrap_or_default();
        let output = cx
            .try_global::<SoundOutput>()
            .map(|output| output.0.clone())
            .unwrap_or_else(|| Arc::new(super::sound::open_sink));
        // Silence needs no device: it runs against the clock (the one a test put in, if any).
        let clock: SinkMaker = cx
            .try_global::<SoundOutput>()
            .map(|output| output.0.clone())
            .unwrap_or_else(|| Arc::new(|wish| Box::new(ClockSink::system(wish)) as Box<dyn Sink>));
        let opening = cx.spawn(async move |this, cx| {
            let opened = cx
                .background_executor()
                .spawn(async move { SoundReader::open(bytes, &extension) })
                .await;
            let _ = this.update(cx, |this, cx| match opened {
                Ok(reader) => match film {
                    Some(seconds) => this.ready(Sound::of_film(reader, seconds), output, cx),
                    None => this.ready(reader, output, cx),
                },
                Err(_) => match film {
                    Some(seconds) => this.ready(Silence::of(seconds), clock, cx),
                    None => {
                        this.stage = Stage::Failed;
                        cx.emit(SoundViewEvent::Failed);
                        cx.notify();
                    }
                },
            });
        });
        Self {
            stage: Stage::Opening,
            shown: PlayerState {
                position: 0.,
                duration: 0.,
                paused: true,
                ended: false,
                volume: 1.,
                muted: false,
                rate: 1.,
            },
            focus: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
            over: [false; 6],
            over_slider: false,
            quiet: false,
            play_glow: Eased::at(0., BUTTON_FADE),
            more_glow: Eased::at(0., BUTTON_FADE),
            time_thumb: Eased::at(0., SLIDER_FADE),
            volume_thumb: Eased::at(0., SLIDER_FADE),
            volume_open: Eased::at(0., SLIDER_FADE),
            volume_back: Eased::at(0., BUTTON_FADE),
            menu: None,
            held: None,
            track: Place::default(),
            slider: Place::default(),
            dots: Rc::default(),
            speeds: ScrollHandle::new(),
            family: system_sans(cx),
            width: WIDTH,
            film: film.map(|_| Film {
                size: controls::FILM_SMALL,
                stirred: None,
                over_bar: false,
                was_paused: true,
                panel: Eased::at(1., controls::FILM_FADE),
                over_full: false,
                full_glow: Eased::at(0., BUTTON_FADE),
                full_focus: cx.focus_handle().tab_stop(true),
                fullscreen: false,
                took_screen: false,
                small: false,
                _hiding: None,
            }),
            _opening: Some(opening),
            telling: None,
            _ending: None,
        }
    }

    fn ready(&mut self, reader: impl Into<Sound>, output: SinkMaker, cx: &mut Context<Self>) {
        let (ended, ends) = async_channel::unbounded::<()>();
        let player = SoundPlayer::new(
            reader,
            move |wish| output(wish),
            move || {
                let _ = ended.try_send(());
            },
        );
        // What was set while the file was read.
        player.set_rate(self.shown.rate);
        self.stage = Stage::Ready(player);
        // The thread says when the sound has come to its end; it ends with the player.
        self._ending = Some(cx.spawn(async move |this, cx| {
            while ends.recv().await.is_ok() {
                if this.update(cx, |this, cx| this.tell(cx)).is_err() {
                    break;
                }
            }
        }));
        self.tell(cx);
        cx.notify();
    }

    fn player(&self) -> Option<&SoundPlayer> {
        match &self.stage {
            Stage::Ready(player) => Some(player),
            _ => None,
        }
    }

    /// The file is read and can be played.
    pub fn is_ready(&self) -> bool {
        self.player().is_some()
    }

    /// What the controls show of the sound.
    pub fn state(&self) -> PlayerState {
        self.shown
    }

    /// The sound as it is this moment, which the controls show a little later.
    pub fn sound(&self) -> PlayerState {
        self.player().map_or(self.shown, SoundPlayer::state)
    }

    pub fn menu(&self) -> Option<SoundMenu> {
        self.menu
    }

    /// The handle of a part's keyboard focus.
    pub fn focus_of(&self, part: Part) -> &FocusHandle {
        &self.focus[part as usize]
    }

    /// Takes what the sound says of itself into what the controls show, and goes on doing
    /// so while it plays.
    fn tell(&mut self, cx: &mut Context<Self>) {
        let Some(player) = self.player() else {
            return;
        };
        let state = player.state();
        if state != self.shown {
            self.shown = state;
            cx.notify();
        }
        if state.paused {
            self.telling = None;
        } else if self.telling.is_none() {
            self.telling = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(controls::TOLD_EVERY))
                        .await;
                    if this.update(cx, |this, cx| this.tell(cx)).is_err() {
                        break;
                    }
                }
            }));
        }
    }

    pub fn toggle_play(&mut self, cx: &mut Context<Self>) {
        if let Some(player) = self.player() {
            if player.state().paused {
                player.play();
            } else {
                player.pause();
            }
        }
        self.tell(cx);
    }

    /// Goes to a time of the sound, in seconds.
    pub fn seek(&mut self, seconds: f64, cx: &mut Context<Self>) {
        if let Some(player) = self.player() {
            player.seek(seconds);
        }
        self.tell(cx);
    }

    fn seek_to_share(&mut self, share: f64, cx: &mut Context<Self>) {
        let duration = self.sound().duration;
        self.seek(share.clamp(0., 1.) * duration, cx);
    }

    pub fn set_volume(&mut self, volume: f32, cx: &mut Context<Self>) {
        if let Some(player) = self.player() {
            player.set_volume(volume);
        }
        self.tell(cx);
    }

    /// The slider's way of setting the volume: the sound is heard again if it was muted.
    fn slide_volume(&mut self, volume: f32, cx: &mut Context<Self>) {
        if let Some(player) = self.player() {
            player.set_volume(volume);
            player.set_muted(false);
        }
        self.tell(cx);
    }

    pub fn toggle_mute(&mut self, cx: &mut Context<Self>) {
        if let Some(player) = self.player() {
            player.set_muted(!player.state().muted);
        }
        self.tell(cx);
    }

    pub fn set_rate(&mut self, rate: f64, cx: &mut Context<Self>) {
        match self.player() {
            Some(player) => player.set_rate(rate),
            None => self.shown.rate = rate,
        }
        self.tell(cx);
        cx.notify();
    }

    /// Opens the menu behind the three dots, or shuts what is open there.
    pub fn toggle_menu(&mut self, cx: &mut Context<Self>) {
        self.menu = match self.menu {
            None => Some(SoundMenu::Menu {
                row: 0,
                lined: false,
            }),
            Some(_) => None,
        };
        cx.notify();
    }

    /// Opens the list of speeds around the speed set, as "Playback speed" does.
    pub fn show_speeds(&mut self, lined: bool, cx: &mut Context<Self>) {
        let row = controls::rate_row(self.shown.rate).unwrap_or(0);
        self.menu = Some(SoundMenu::Speeds { row, lined });
        self.scroll_speeds(controls::speed_scroll_around(row));
        cx.notify();
    }

    /// The pointer on a row of the menu. The engine gives a row the pointer moves on the
    /// keyboard, with the line if the keyboard was last used, and a press takes the line
    /// away; the list of speeds brings a row that is partly outside into view, as for a key.
    fn point_row(&mut self, at: usize, pressed: bool, cx: &mut Context<Self>) {
        let next = match self.menu {
            Some(SoundMenu::Menu { lined, .. }) => SoundMenu::Menu {
                row: at,
                lined: lined && !pressed,
            },
            Some(SoundMenu::Speeds { lined, .. }) => SoundMenu::Speeds {
                row: at,
                lined: lined && !pressed,
            },
            None => return,
        };
        if self.menu == Some(next) {
            return;
        }
        self.menu = Some(next);
        if matches!(next, SoundMenu::Speeds { .. }) {
            self.scroll_speeds(controls::speed_scroll_showing(at, self.speeds_scrolled()));
        }
        cx.notify();
    }

    fn scroll_speeds(&self, to: f32) {
        self.speeds.set_offset(point(px(0.), -px(to)));
    }

    fn speeds_scrolled(&self) -> f32 {
        -unzoom(self.speeds.offset().y)
    }

    /// The pointer is over a part, or over none: for a scene, which has no pointer. Over the
    /// volume's button it is beside the slider, over `Part::Volume` on it.
    pub fn point_at(&mut self, part: Option<Part>, cx: &mut Context<Self>) {
        self.over = [false; 6];
        self.over_slider = part == Some(Part::Volume);
        match part {
            Some(Part::Volume | Part::Mute) => self.over[Part::Volume as usize] = true,
            Some(part) => self.over[part as usize] = true,
            None => {}
        }
        cx.notify();
    }

    /// Whether these are the controls of a film.
    pub fn is_film(&self) -> bool {
        self.film.is_some()
    }

    /// A film's controls are there while it does not play, while its menu is open, a
    /// slider is held or the pointer is on them, and for a while after the pointer moved
    /// over the film or the film began to play.
    pub fn film_shown(&self) -> bool {
        let Some(film) = &self.film else {
            return true;
        };
        self.shown.paused
            || self.menu.is_some()
            || self.held.is_some()
            || film.over_bar
            || film
                .stirred
                .is_some_and(|at| at.elapsed() < Duration::from_millis(controls::FILM_HIDE_AFTER))
    }

    /// The film is so wide: its controls have the size the engine gives them there.
    pub fn set_film_width(&mut self, width: f32, cx: &mut Context<Self>) {
        let size = controls::film_size(width);
        if let Some(film) = &mut self.film
            && film.size != size
        {
            film.size = size;
            cx.notify();
        }
    }

    /// The controls of a sound are so wide: the engine's are as wide as their player.
    pub fn set_width(&mut self, width: f32) {
        self.width = width;
    }

    /// As if so much time had passed for what comes and goes of a film's controls.
    pub fn rest(&mut self, by: Duration, cx: &mut Context<Self>) {
        if let Some(film) = &mut self.film {
            film.stirred = film.stirred.map(|at| at.checked_sub(by).unwrap_or(at));
            film.panel.since = film.panel.since.checked_sub(by).unwrap_or(film.panel.since);
        }
        cx.notify();
    }

    /// The film plays in its small window, or no longer: the menu says the other.
    pub fn set_picture_in_picture(&mut self, on: bool, cx: &mut Context<Self>) {
        if let Some(film) = &mut self.film
            && film.small != on
        {
            film.small = on;
            cx.notify();
        }
    }

    pub fn in_picture_in_picture(&self) -> bool {
        self.film.as_ref().is_some_and(|film| film.small)
    }

    /// The size of a film's controls.
    pub fn film_size(&self) -> Option<FilmSize> {
        self.film.as_ref().map(|film| film.size)
    }

    /// The film has the whole screen.
    pub fn fullscreen(&self) -> bool {
        self.film.as_ref().is_some_and(|film| film.fullscreen)
    }

    /// The film takes the whole screen, or gives it back.
    pub fn toggle_fullscreen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(film) = &mut self.film else {
            return;
        };
        film.fullscreen = !film.fullscreen;
        let on = film.fullscreen;
        // The window is given back as it was taken: one that had the screen keeps it.
        if on {
            film.took_screen = !window.is_fullscreen();
        }
        if film.took_screen && window.is_fullscreen() != on {
            window.toggle_fullscreen();
        }
        cx.emit(SoundViewEvent::Fullscreen(on));
        cx.notify();
    }

    /// The menu's "Picture in picture", or "Exit picture-in-picture".
    pub fn picture_in_picture(&mut self, cx: &mut Context<Self>) {
        self.menu = None;
        cx.emit(SoundViewEvent::PictureInPicture);
        cx.notify();
    }

    /// The pointer moved over the film: its controls come back and stay a while.
    fn stir(&mut self, _: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.linger(cx);
        cx.notify();
    }

    /// The controls of the film stay from now for as long as they do.
    fn linger(&mut self, cx: &mut Context<Self>) {
        let Some(film) = &mut self.film else {
            return;
        };
        film.stirred = Some(Instant::now());
        let wait = Duration::from_millis(controls::FILM_HIDE_AFTER + 20);
        film._hiding = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        }));
    }

    fn act(&mut self, act: Act, cx: &mut Context<Self>) {
        let now = self.sound();
        match act {
            Act::TogglePlay => self.toggle_play(cx),
            Act::SeekBy(by) => {
                let at = controls::share(now.position, now.duration);
                self.seek_to_share(at + by, cx);
            }
            Act::SeekTo(share) => self.seek_to_share(share, cx),
            Act::VolumeBy(by) => self.set_volume(controls::stepped_volume(now.volume, by), cx),
            Act::SlideBy(by) => {
                let shown = controls::shown_volume(now.volume, now.muted);
                self.slide_volume(controls::stepped_volume(shown, by), cx);
            }
            Act::SlideTo(volume) => self.slide_volume(volume, cx),
            Act::ToggleMute => self.toggle_mute(cx),
            Act::OpenMenu => {
                self.menu = Some(SoundMenu::Menu {
                    row: 0,
                    lined: true,
                });
                cx.notify();
            }
        }
    }

    /// "Download": the page saves the file.
    fn download(&mut self, cx: &mut Context<Self>) {
        self.menu = None;
        cx.emit(SoundViewEvent::Download);
        cx.notify();
    }

    fn pick_rate(&mut self, row: usize, cx: &mut Context<Self>) {
        self.menu = None;
        if let Some((rate, _)) = row.checked_sub(1).and_then(|at| RATES.get(at)) {
            self.set_rate(*rate, cx);
        }
        cx.notify();
    }

    /// A key while the menu or the list of speeds is open.
    fn menu_key(
        &mut self,
        open: SoundMenu,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let more = self.focus[Part::More as usize].clone();
        let press = matches!(key, "enter" | "space");
        match (open, key) {
            (_, "escape") => {
                // The ring is back on the three dots.
                self.menu = None;
                window.focus(&more, cx);
            }
            (SoundMenu::Menu { row, .. }, "up" | "down") => {
                let row = if key == "up" {
                    row.saturating_sub(1)
                } else {
                    (row + 1).min(usize::from(self.film.is_some()) + 1)
                };
                self.menu = Some(SoundMenu::Menu { row, lined: true });
            }
            (SoundMenu::Menu { row: 0, .. }, _) if press => {
                self.download(cx);
                self.quiet = true;
                window.focus(&more, cx);
            }
            (SoundMenu::Menu { row: 2, .. }, _) if press => {
                self.picture_in_picture(cx);
                self.quiet = true;
                window.focus(&more, cx);
            }
            (SoundMenu::Menu { .. }, _) if press => self.show_speeds(true, cx),
            (SoundMenu::Speeds { row, .. }, "up" | "down") => {
                let row = if key == "up" {
                    row.saturating_sub(1)
                } else {
                    (row + 1).min(RATES.len())
                };
                self.menu = Some(SoundMenu::Speeds { row, lined: true });
                self.scroll_speeds(controls::speed_scroll_showing(row, self.speeds_scrolled()));
            }
            (SoundMenu::Speeds { row: 0, .. }, _) if press => {
                self.menu = Some(SoundMenu::Menu {
                    row: 0,
                    lined: true,
                });
            }
            (SoundMenu::Speeds { row, .. }, _) if press => {
                self.pick_rate(row, cx);
                self.quiet = true;
                window.focus(&more, cx);
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let stroke = &event.keystroke;
        if stroke.modifiers.control || stroke.modifiers.alt || stroke.modifiers.platform {
            return;
        }
        let key = stroke.key.as_str();
        // A key shows the ring of what has the keyboard.
        cx.notify();
        if let Some(open) = self.menu {
            // The Tab key walks the rows as the arrows do.
            let key = match (key, stroke.modifiers.shift) {
                ("tab", true) => "up",
                ("tab", false) => "down",
                _ => key,
            };
            self.menu_key(open, key, window, cx);
            return;
        }
        if key == "escape" && self.fullscreen() {
            self.toggle_fullscreen(window, cx);
            cx.stop_propagation();
            return;
        }
        self.quiet = false;
        let Some(part) = Part::ALL
            .into_iter()
            .find(|part| self.focus[*part as usize].is_focused(window))
        else {
            return;
        };
        if !self.is_ready() && part != Part::More {
            return;
        }
        if let Some(act) = controls::key_act(part, key) {
            self.act(act, cx);
            cx.stop_propagation();
        }
    }

    /// The pointer on the timeline: the sound goes where it is, and follows it while the
    /// button is held, paused until it is let go.
    fn hold_time(&mut self, event: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(player) = self.player() else {
            return;
        };
        let resume = !player.state().paused;
        if resume {
            player.pause();
        }
        self.held = Some(Held::Time { resume });
        self.drag_to(unzoom(event.position.x), cx);
    }

    fn hold_volume(&mut self, event: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !self.is_ready() {
            return;
        }
        self.held = Some(Held::Volume);
        self.drag_to(unzoom(event.position.x), cx);
    }

    fn drag_to(&mut self, x: f32, cx: &mut Context<Self>) {
        match self.held {
            Some(Held::Time { .. }) => {
                if let Some((left, width)) = self.track.get() {
                    self.seek_to_share(controls::share_at(x - left, width), cx);
                }
            }
            Some(Held::Volume) => {
                if let Some((left, width)) = self.slider.get() {
                    self.slide_volume(controls::share_at(x - left, width) as f32, cx);
                }
            }
            None => {}
        }
    }

    fn let_go(&mut self, cx: &mut Context<Self>) {
        if let Some(Held::Time { resume: true }) = self.held.take()
            && let Some(player) = self.player()
        {
            player.play();
        }
        self.tell(cx);
        cx.notify();
    }

    /// While something is held, the pointer is followed anywhere in the window.
    fn holding(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.held?;
        let entity = cx.entity().downgrade();
        Some(
            canvas(
                |_, _, _| (),
                move |_, _, window, _| {
                    let moving = entity.clone();
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                        if phase.bubble() {
                            let x = unzoom(event.position.x);
                            let _ = moving.update(cx, |this, cx| this.drag_to(x, cx));
                        }
                    });
                    let ending = entity.clone();
                    window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                        if phase.bubble() {
                            let _ = ending.update(cx, |this, cx| this.let_go(cx));
                        }
                    });
                },
            )
            .absolute()
            .size_0()
            .into_any_element(),
        )
    }

    /// Notes where a part is drawn, for the pointer that is held on it.
    fn placed(place: &Place) -> impl IntoElement + use<> {
        let place = place.clone();
        canvas(
            move |bounds, _, _| {
                place.set(Some((unzoom(bounds.origin.x), unzoom(bounds.size.width))));
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full()
    }

    fn words(&self, text: impl Into<SharedString>, size: f32, line: f32, ink: Hsla) -> Label {
        label(text)
            .family(self.family.clone())
            .size(size)
            .line_height(line)
            .color(ink)
            .no_truncate()
    }

    /// The ring around the part that has the keyboard and got it from the keyboard.
    fn ring(&self, part: Part, dark: bool, window: &Window) -> Option<[Div; 2]> {
        let shown = self.menu.is_none()
            && !(self.quiet && part == Part::More)
            && focus_visible(&self.focus[part as usize], window);
        shown.then(|| {
            let around = |out: f32, line: f32, color: &str| {
                div()
                    .absolute()
                    .top(px(-out))
                    .left(px(-out))
                    .right(px(-out))
                    .bottom(px(-out))
                    .rounded(px(controls::RING_ROUND - controls::RING / 2. + out))
                    .border(px(line))
                    .border_color(hex(color))
            };
            let pick = usize::from(dark);
            [
                around(
                    controls::RING / 2. + controls::RING_EDGE,
                    controls::RING_EDGE,
                    colors::RING_EDGE[pick],
                ),
                around(controls::RING / 2., controls::RING, colors::RING[pick])
                    .debug_selector(|| "sound-ring".into()),
            ]
        })
    }

    /// A round button with an icon: the background comes while the pointer or the keyboard
    /// is on it.
    fn round(
        &self,
        part: Part,
        glyph: &'static str,
        glow: f32,
        dark: bool,
        window: &Window,
    ) -> Stateful<Div> {
        let id = match part {
            Part::Play => "sound-play",
            Part::Mute => "sound-mute",
            _ => "sound-more",
        };
        // The menu is there before the sound is.
        let enabled = part == Part::More || self.is_ready();
        let film = self.film.is_some();
        let ink = hex(colors::INK[usize::from(dark)]);
        let (shade, strength) = if film {
            colors::FILM_POINTED
        } else {
            colors::POINTED
        };
        let (boxed, inset, drawn) = match self.film_size() {
            Some(size) => (size.button, (size.button - size.circle) / 2., size.glyph),
            None => (BUTTON, 0., GLYPH),
        };
        div()
            .id(id)
            .debug_selector(move || id.into())
            .track_focus(&self.focus[part as usize])
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(boxed))
            .map(|button| match enabled {
                true => button.cursor_pointer(),
                false => button.opacity(colors::DISABLED),
            })
            .child(
                div()
                    .absolute()
                    .top(px(inset))
                    .left(px(inset))
                    .right(px(inset))
                    .bottom(px(inset))
                    .rounded_full()
                    .bg(alpha(hex(shade), strength * glow)),
            )
            .child(icon(glyph, drawn, ink))
            .children(self.ring(part, dark, window).into_iter().flatten())
    }

    /// A slider's track with what is loaded and what is filled of it (how wide, how strong)
    /// and its thumb (where, how much of it shows). The track is `width` wide, or takes the
    /// room there is where it `grows`: nothing is filled then until its width is known.
    fn slide(
        width: Option<f32>,
        grows: bool,
        loaded: Option<f32>,
        filled: (f32, f32),
        thumb: (f32, f32),
        names: [&'static str; 3],
        skin: Skin,
    ) -> Div {
        let Skin { dark, film } = skin;
        let pick = usize::from(dark);
        let ink = hex(colors::INK[pick]);
        let whole = width.map_or(0., f32::floor);
        let bar = |wide: f32, strength: f32| {
            let bar = div()
                .absolute()
                .left_0()
                .top_0()
                .h(px(TRACK))
                .w(px(wide))
                .bg(alpha(ink, strength))
                .rounded_l(px(TRACK / 2.));
            // What reaches the track's end is round there as the track is.
            if wide >= whole {
                bar.rounded_r(px(TRACK / 2.))
            } else {
                bar
            }
        };
        let [track_name, filled_name, thumb_name] = names;
        let mut track = div()
            .debug_selector(move || track_name.into())
            .relative()
            .h(px(TRACK))
            .rounded(px(TRACK / 2.))
            .bg(alpha(
                ink,
                if film {
                    colors::FILM_TRACK
                } else {
                    colors::TRACK
                },
            ));
        track = match (grows, width) {
            (true, _) => track.flex_1().min_w_0(),
            (false, width) => track.flex_none().w(px(width.unwrap_or_default())),
        };
        if width.is_none() {
            return track;
        }
        if let Some(wide) = loaded.filter(|wide| *wide > 0.) {
            track = track.child(bar(wide, colors::LOADED));
        }
        let (wide, strength) = filled;
        track = track.child(bar(wide, strength).debug_selector(move || filled_name.into()));
        let (left, shown) = thumb;
        if shown > 0. {
            track = track.child(
                div()
                    .debug_selector(move || thumb_name.into())
                    .absolute()
                    .left(px(left))
                    .top(px((TRACK - THUMB) / 2.))
                    .size(px(THUMB))
                    .rounded_full()
                    .opacity(shown)
                    .bg(alpha(ink, if film { 1. } else { colors::STRONG }))
                    .shadow(vec![BoxShadow {
                        color: hex(colors::THUMB_GLOW[pick]),
                        offset: point(px(0.), px(0.)),
                        blur_radius: px(controls::THUMB_GLOW),
                        spread_radius: px(0.),
                        inset: false,
                    }]),
            );
        }
        track
    }

    fn render_menu(&self, open: SoundMenu, dark: bool, cx: &mut Context<Self>) -> AnyElement {
        let pick = usize::from(dark);
        let ink = hex(colors::INK[pick]);
        let text = alpha(ink, colors::STRONG);
        let focused = hex(colors::MENU_FOCUSED[pick]);
        let dots = self.dots.clone();
        let (menu_right, menu_bottom) = match self.film_size() {
            Some(size) => (size.menu_right, controls::FILM_MENU_BOTTOM),
            None => (MENU_RIGHT, MENU_BOTTOM),
        };
        let sheet = |id: &'static str| {
            div()
                .id(id)
                .debug_selector(move || id.into())
                .occlude()
                .absolute()
                .right(px(menu_right))
                .bottom(px(menu_bottom))
                .w(px(MENU_WIDTH))
                .rounded(px(2.))
                .bg(hex(colors::MENU[pick]))
                .shadow(vec![BoxShadow {
                    color: tint(colors::MENU_SHADOW),
                    offset: point(px(0.), px(1.)),
                    blur_radius: px(9.),
                    spread_radius: px(0.),
                    inset: false,
                }])
                .on_mouse_down_out(cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    // A press on the three dots shuts the menu by itself.
                    if dots
                        .get()
                        .is_some_and(|dots| dots.contains(&event.position))
                    {
                        return;
                    }
                    this.menu = None;
                    cx.notify();
                }))
        };
        // The row the keyboard is on has a line around it, which makes it larger.
        let row = |id: &'static str, high: f32, wide: Option<f32>, on: bool, lined: bool| {
            let line = if on && lined { ROW_LINE } else { 0. };
            let mut row = div()
                .id(id)
                .debug_selector(move || id.into())
                .flex()
                .flex_none()
                .items_center()
                .h(px(high + 2. * line))
                .cursor_pointer()
                .when_some(wide, |row, wide| row.w(px(wide)));
            if on {
                row = row.bg(focused);
            }
            if line > 0. {
                row = row.border(px(line)).border_color(text);
            }
            row
        };
        // A row has the keyboard once the pointer moves on it or presses it. In the menu the
        // words of a row do not pass a move on (they are no part of the row that could
        // take the keyboard), in the list of speeds they do.
        let pointed = |row: Stateful<Div>, at: usize, words: Option<Rc<Cell<bool>>>| {
            row.on_mouse_move(cx.listener(move |this, _: &MouseMoveEvent, _, cx| {
                let on_words = words.as_ref().is_some_and(|words| words.replace(false));
                if !on_words {
                    this.point_row(at, false, cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| this.point_row(at, true, cx)),
            )
        };
        let menu = match open {
            SoundMenu::Menu { row: on, lined } => {
                let entry = |at: usize,
                             id: &'static str,
                             glyph: &'static str,
                             name: &'static str| {
                    let on_words = Rc::new(Cell::new(false));
                    let words = on_words.clone();
                    pointed(row(id, MENU_ROW, None, on == at, lined), at, Some(on_words))
                        .pl(px(controls::MENU_ICON_AT))
                        .child(
                            div()
                                .flex()
                                .flex_none()
                                .items_center()
                                .justify_center()
                                .size(px(BUTTON))
                                .child(icon(glyph, GLYPH, ink)),
                        )
                        .child(
                            div()
                                .pl(px(controls::MENU_TEXT_AT - controls::MENU_ICON_AT - BUTTON))
                                .child(
                                    div()
                                        .on_mouse_move(move |_, _, _| words.set(true))
                                        .child(self.words(name, MENU_TEXT, MENU_LINE, text)),
                                ),
                        )
                };
                let menu = sheet("sound-menu")
                    .child(
                        entry(0, "sound-download", "FileDownload", "Download").on_click(
                            cx.listener(|this, _, window, cx| {
                                this.download(cx);
                                window.blur(cx);
                            }),
                        ),
                    )
                    .child(
                        entry(1, "sound-speed", "SlowMotionVideo", "Playback speed")
                            .on_click(cx.listener(|this, _, _, cx| this.show_speeds(false, cx))),
                    );
                // The row that moves a film into its small window brings it back from there.
                let small = match self.in_picture_in_picture() {
                    true => ("PictureInPictureExit", "Exit picture-in-picture"),
                    false => ("PictureInPictureAlt", "Picture in picture"),
                };
                if self.film.is_some() {
                    menu.child(
                        entry(2, "sound-pip", small.0, small.1).on_click(cx.listener(
                            |this, _, window, cx| {
                                this.picture_in_picture(cx);
                                window.blur(cx);
                            },
                        )),
                    )
                } else {
                    menu
                }
            }
            SoundMenu::Speeds { row: on, lined } => {
                let wide = MENU_WIDTH - SPEED_SCROLLBAR;
                let mut rows = div()
                    .id("sound-speed-rows")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.speeds)
                    .child(
                        pointed(
                            row("sound-speeds-back", SPEED_ROW, Some(wide), on == 0, lined),
                            0,
                            None,
                        )
                        .pl(px(controls::SPEED_BACK_AT))
                        .child(icon("ArrowBack", controls::SPEED_MARK, ink))
                        .child(
                            div()
                                .pl(px(controls::SPEED_TEXT_AT
                                    - controls::SPEED_BACK_AT
                                    - controls::SPEED_MARK))
                                .child(self.words("Options", MENU_TEXT, MENU_LINE, text)),
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.menu = Some(SoundMenu::Menu {
                                row: 0,
                                lined: false,
                            });
                            cx.notify();
                        })),
                    );
                let set = controls::rate_row(self.shown.rate);
                for (at, (_, name)) in RATES.iter().enumerate() {
                    let at = at + 1;
                    let id: &'static str = [
                        "sound-rate-1",
                        "sound-rate-2",
                        "sound-rate-3",
                        "sound-rate-4",
                        "sound-rate-5",
                        "sound-rate-6",
                        "sound-rate-7",
                        "sound-rate-8",
                    ][at - 1];
                    rows = rows.child(
                        pointed(row(id, SPEED_ROW, Some(wide), on == at, lined), at, None)
                            .relative()
                            .pl(px(controls::SPEED_TEXT_AT))
                            .child(self.words(*name, MENU_TEXT, MENU_LINE, text))
                            .when(set == Some(at), |row| {
                                row.child(
                                    div()
                                        .absolute()
                                        .left(px(controls::SPEED_MARK_AT))
                                        .top(px((SPEED_ROW - controls::SPEED_MARK) / 2.))
                                        .debug_selector(|| "sound-rate-set".into())
                                        .child(icon(
                                            "Check",
                                            controls::SPEED_MARK,
                                            hex(colors::CHECK),
                                        )),
                                )
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.pick_rate(at, cx);
                                window.blur(cx);
                            })),
                    );
                }
                sheet("sound-speeds")
                    .flex()
                    .h(px(SPEED_HEIGHT))
                    .overflow_hidden()
                    .child(rows)
                    .child(
                        div().flex_none().w(px(SPEED_SCROLLBAR)).h_full().child(
                            ReaderScroll::new("sound-speeds-bar", &self.speeds, true)
                                .inked(hex(colors::SCROLL_THUMB[pick]), None),
                        ),
                    )
            }
        };
        deferred(menu).with_priority(1).into_any_element()
    }
}

impl Render for SoundView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dark = cx.theme().mode.is_dark();
        let pick = usize::from(dark);
        // A film's controls are white whatever the theme; its menu follows the theme.
        let film = self.film.is_some();
        let lit = dark || film;
        let sized = self.film_size().unwrap_or(controls::FILM_SMALL);
        let boxed = if film { sized.button } else { BUTTON };
        let volume_open = if film { sized.volume_open } else { VOLUME_OPEN };
        let ink = hex(colors::INK[usize::from(lit)]);
        let ready = self.is_ready();
        let state = self.shown;
        let focused = |part: Part| self.focus[part as usize].is_focused(window);
        let over = |part: Part| self.over[part as usize];

        // What comes and goes with the pointer and the keyboard.
        let glow = |part: Part| f32::from(u8::from(ready && (over(part) || focused(part))));
        let play_glow = glow(Part::Play);
        let more_glow = f32::from(u8::from(
            over(Part::More) || (focused(Part::More) && self.menu.is_none()),
        ));
        let time_thumb = ready
            && (over(Part::Timeline)
                || focused(Part::Timeline)
                || matches!(self.held, Some(Held::Time { .. })));
        let open = ready
            && (over(Part::Volume)
                || focused(Part::Volume)
                || focused(Part::Mute)
                || self.held == Some(Held::Volume));
        let volume_thumb =
            open && (self.over_slider || focused(Part::Volume) || self.held == Some(Held::Volume));
        self.play_glow.aim(play_glow);
        self.more_glow.aim(more_glow);
        self.time_thumb.aim(f32::from(u8::from(time_thumb)));
        self.volume_open.aim(f32::from(u8::from(open)));
        self.volume_back.aim(f32::from(u8::from(open)));
        self.volume_thumb.aim(f32::from(u8::from(volume_thumb)));
        // A film that begins to play keeps its controls a while.
        if self
            .film
            .as_ref()
            .is_some_and(|film| film.was_paused && !self.shown.paused)
        {
            self.linger(cx);
        }
        let film_shown = self.film_shown();
        let paused = self.shown.paused;
        if let Some(film) = &mut self.film {
            film.was_paused = paused;
            match film_shown {
                // Back at once where they had gone, quickly where they were going.
                true if film.panel.now() <= 0. => {
                    film.panel = Eased::at(1., controls::FILM_FADE);
                }
                true => film.panel.aim_in(1., controls::FILM_FADE),
                false => film.panel.aim_in(0., controls::FILM_FADE_OUT),
            }
            let on = ready && (film.over_full || film.full_focus.is_focused(window));
            film.full_glow.aim(f32::from(u8::from(on)));
        }
        let moving = [
            self.play_glow,
            self.more_glow,
            self.time_thumb,
            self.volume_open,
            self.volume_back,
            self.volume_thumb,
        ]
        .iter()
        .any(Eased::moving)
            || self
                .film
                .as_ref()
                .is_some_and(|film| film.panel.moving() || film.full_glow.moving());
        // The list of speeds knows how far it scrolls once it was laid out: its scrollbar
        // is drawn then.
        let unmeasured = matches!(self.menu, Some(SoundMenu::Speeds { .. }))
            && f32::from(self.speeds.max_offset().y) <= 0.;
        if moving || unmeasured {
            window.request_animation_frame();
        }
        let open = self.volume_open.now();

        let play = self
            .round(
                Part::Play,
                if state.paused { "PlayArrow" } else { "Pause" },
                self.play_glow.now(),
                lit,
                window,
            )
            .on_hover(cx.listener(|this, over: &bool, _, cx| {
                this.over[Part::Play as usize] = *over;
                cx.notify();
            }))
            .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                if !event.is_keyboard() {
                    this.toggle_play(cx);
                }
            }));

        let (now, length) = controls::time_texts(state.position, state.duration);
        let strong = if film {
            ink
        } else {
            alpha(ink, colors::STRONG)
        };
        let times = div()
            .flex()
            .flex_none()
            .items_center()
            .ml(px(if film { 0. } else { controls::TIME_BEFORE }))
            .child(
                div()
                    .debug_selector(|| "sound-time".into())
                    .child(self.words(now, controls::TIME, controls::TIME_LINE, strong)),
            )
            .child(
                div()
                    .debug_selector(|| "sound-length".into())
                    .ml(px(controls::REMAINING_BEFORE))
                    .child(self.words(length, controls::TIME, controls::TIME_LINE, strong)),
            );

        // The timeline takes the room the rest leaves; its track is as wide as it was last
        // drawn, which is right from the second frame on.
        let wide = self.track.get().map(|(_, wide)| wide);
        let at = controls::share(state.position, state.duration);
        let timeline = div()
            .id("sound-timeline")
            .debug_selector(|| "sound-timeline".into())
            .track_focus(&self.focus[Part::Timeline as usize])
            .relative()
            .flex()
            .map(|timeline| match film {
                true => timeline
                    .flex_none()
                    .w_full()
                    .items_start()
                    .h(px(controls::FILM_TIMELINE))
                    .px(px(sized.edge)),
                false => timeline
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .h(px(BUTTON))
                    .px(px(SLIDER_EDGE)),
            })
            .when(ready, |timeline| timeline.cursor_pointer())
            .on_hover(cx.listener(|this, over: &bool, _, cx| {
                this.over[Part::Timeline as usize] = *over;
                cx.notify();
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::hold_time))
            .child(
                Self::slide(
                    wide.filter(|_| ready),
                    true,
                    wide.map(controls::loaded_width),
                    (
                        wide.map_or(0., |wide| controls::played_width(at, wide)),
                        if film { 1. } else { colors::STRONG },
                    ),
                    (
                        wide.map_or(0., |wide| controls::thumb_left(at, wide)),
                        self.time_thumb.now(),
                    ),
                    ["sound-track", "sound-played", "sound-thumb"],
                    Skin { dark: lit, film },
                )
                .child(Self::placed(&self.track)),
            )
            .children(self.ring(Part::Timeline, lit, window).into_iter().flatten());

        let shown = controls::shown_volume(state.volume, state.muted);
        let (shade, strength) = if film {
            colors::FILM_POINTED
        } else {
            colors::POINTED
        };
        let volume = div()
            .id("sound-volume")
            .debug_selector(|| "sound-volume".into())
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_end()
            .h(px(boxed))
            .w(px(boxed + (volume_open - boxed) * open))
            .on_hover(cx.listener(|this, over: &bool, _, cx| {
                this.over[Part::Volume as usize] = *over;
                cx.notify();
            }))
            .child(if film {
                let (circle, closed) = (sized.circle, sized.back_closed);
                let opened = sized.volume_open - sized.back_right;
                div()
                    .absolute()
                    .right(px(sized.back_right))
                    .top(px((boxed - circle) / 2.))
                    .h(px(circle))
                    .w(px(closed + (opened - closed) * open))
                    .rounded(px(circle / 2.))
                    .bg(alpha(hex(shade), strength * self.volume_back.now()))
            } else {
                div()
                    .absolute()
                    .right_0()
                    .top_0()
                    .h(px(BUTTON))
                    .w(px(BUTTON + (VOLUME_OPEN - BUTTON) * open))
                    .rounded(px(BUTTON / 2.))
                    .bg(alpha(hex(shade), strength * self.volume_back.now()))
            })
            .when(open > 0., |volume| {
                volume.child(
                    div()
                        .id("sound-volume-slider")
                        .debug_selector(|| "sound-volume-slider".into())
                        .track_focus(&self.focus[Part::Volume as usize])
                        .relative()
                        .flex()
                        .flex_none()
                        .items_center()
                        .h(px(boxed))
                        .w(px(VOLUME_TRACK * open))
                        .cursor_pointer()
                        .when(open < 1., |slider| slider.overflow_hidden())
                        .on_hover(cx.listener(|this, over: &bool, _, cx| {
                            this.over_slider = *over;
                            cx.notify();
                        }))
                        .on_mouse_down(MouseButton::Left, cx.listener(Self::hold_volume))
                        .child(
                            Self::slide(
                                Some(VOLUME_TRACK),
                                false,
                                None,
                                (
                                    controls::volume_width(shown),
                                    if film { 1. } else { colors::LOADED },
                                ),
                                (
                                    controls::thumb_left(f64::from(shown), VOLUME_TRACK),
                                    self.volume_thumb.now(),
                                ),
                                [
                                    "sound-volume-track",
                                    "sound-volume-filled",
                                    "sound-volume-thumb",
                                ],
                                Skin { dark: lit, film },
                            )
                            .child(Self::placed(&self.slider)),
                        )
                        .children(self.ring(Part::Volume, lit, window).into_iter().flatten()),
                )
            })
            .child(
                self.round(
                    Part::Mute,
                    if controls::silent(state.volume, state.muted) {
                        "VolumeOff"
                    } else {
                        "VolumeUp"
                    },
                    0.,
                    lit,
                    window,
                )
                .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                    if !event.is_keyboard() {
                        this.toggle_mute(cx);
                    }
                })),
            );

        let dots = self.dots.clone();
        let more = self
            .round(Part::More, "MoreVert", self.more_glow.now(), lit, window)
            .on_hover(cx.listener(|this, over: &bool, _, cx| {
                this.over[Part::More as usize] = *over;
                cx.notify();
            }))
            .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                if !event.is_keyboard() {
                    this.toggle_menu(cx);
                }
            }))
            .child(
                canvas(move |bounds, _, _| dots.set(Some(bounds)), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            );

        let root = div()
            .id("sound-player")
            .debug_selector(|| "sound-player".into())
            .track_focus(&self.focus[Part::Player as usize])
            .relative()
            .on_key_down(cx.listener(Self::on_key))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.quiet = false;
                    cx.notify();
                }),
            );
        let rings = self.ring(Part::Player, lit, window);
        let menu = self.menu.map(|open| self.render_menu(open, dark, cx));
        let holding = self.holding(cx);
        let Some(film) = &self.film else {
            return root
                .flex()
                .flex_none()
                .items_center()
                .w(px(self.width))
                .max_w_full()
                .h(px(HEIGHT))
                .px(px(EDGE))
                .rounded(px(HEIGHT / 2.))
                .bg(tint(colors::PANEL[pick]))
                .child(play)
                .child(times)
                .child(timeline)
                .child(volume)
                .child(more)
                .children(rings.into_iter().flatten())
                .children(holding)
                .children(menu)
                .into_any_element();
        };
        // A film: its picture takes a click, and over the picture's foot lie a shade, the
        // row of buttons and the timeline, which go while it plays and the pointer rests.
        let seen = film.panel.now();
        let fullscreen = film.fullscreen;
        let (shade, strength) = colors::FILM_POINTED;
        let inset = (sized.button - sized.circle) / 2.;
        let full = div()
            .id("sound-full")
            .debug_selector(|| "sound-full".into())
            .track_focus(&film.full_focus)
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(sized.button))
            .map(|button| match ready {
                true => button.cursor_pointer(),
                false => button.opacity(colors::DISABLED),
            })
            .child(
                div()
                    .absolute()
                    .top(px(inset))
                    .left(px(inset))
                    .right(px(inset))
                    .bottom(px(inset))
                    .rounded_full()
                    .bg(alpha(hex(shade), strength * film.full_glow.now())),
            )
            .child(icon(
                if fullscreen {
                    "FullscreenExit"
                } else {
                    "Fullscreen"
                },
                sized.glyph,
                ink,
            ))
            .on_hover(cx.listener(|this, over: &bool, _, cx| {
                if let Some(film) = &mut this.film {
                    film.over_full = *over;
                }
                cx.notify();
            }))
            .on_click(cx.listener(|this, _, window, cx| this.toggle_fullscreen(window, cx)));
        let grain = window.scale_factor() * muxus_ui::zoom::zoom();
        let shades = colors::FILM_SHADE.windows(2).map(|pair| {
            let ((from, light), (to, deep)) = (pair[0], pair[1]);
            // Each slice ends on a whole pixel, so that no seam shows between two.
            let (from, to) = (
                (from * sized.shade * grain).round() / grain,
                (to * sized.shade * grain).round() / grain,
            );
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(px(from))
                .h(px(to - from))
                .bg(linear_gradient(
                    180.,
                    linear_color_stop(alpha(hex(colors::FILM_ROOM), light), 0.),
                    linear_color_stop(alpha(hex(colors::FILM_ROOM), deep), 1.),
                ))
        });
        root.size_full()
            .on_mouse_move(cx.listener(Self::stir))
            .on_hover(cx.listener(|this, over: &bool, _, cx| {
                // The pointer left: the controls of a film that plays go at once.
                if let Some(film) = &mut this.film
                    && !*over
                {
                    film.stirred = None;
                }
                cx.notify();
            }))
            .child(
                div()
                    .id("sound-picture")
                    .debug_selector(|| "sound-picture".into())
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .bottom(px(sized.button + controls::FILM_TIMELINE))
                    .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                        // The second click of two undoes the first and takes the screen.
                        this.toggle_play(cx);
                        if event.click_count() == 2 {
                            this.toggle_fullscreen(window, cx);
                        }
                    })),
            )
            .when(seen > 0., |root| {
                root.child(
                    div()
                        .debug_selector(|| "sound-panel".into())
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .h(px(sized.shade))
                        .opacity(seen)
                        .children(shades)
                        .child(
                            div()
                                .id("sound-bar")
                                .debug_selector(|| "sound-bar".into())
                                .absolute()
                                .left_0()
                                .right_0()
                                .bottom_0()
                                .flex()
                                .flex_col()
                                .on_hover(cx.listener(|this, over: &bool, _, cx| {
                                    if let Some(film) = &mut this.film {
                                        film.over_bar = *over;
                                    }
                                    cx.notify();
                                }))
                                .child(
                                    div()
                                        .flex()
                                        .flex_none()
                                        .items_center()
                                        .h(px(sized.button))
                                        .pl(px(sized.before))
                                        .pr(px(sized.after))
                                        .child(play)
                                        .child(times)
                                        .child(div().flex_1())
                                        .child(volume)
                                        .child(full)
                                        .child(more),
                                )
                                .child(timeline),
                        ),
                )
            })
            .children(rings.into_iter().flatten())
            .children(holding)
            .children(menu)
            .into_any_element()
    }
}
