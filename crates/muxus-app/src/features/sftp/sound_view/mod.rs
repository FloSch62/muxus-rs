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
    Stateful, StatefulInteractiveElement, Styled, Task, Window, canvas, deferred, div, point, px,
};
use muxus_ui::icon::icon;
use muxus_ui::label::{Label, label};
use muxus_ui::theme::{ActiveTheme, fonts};
use muxus_ui::widgets::focus::focus_visible;
use muxus_ui::zoom::unzoom;

use super::palette::media_controls as colors;
use super::pdf_view::scroll::ReaderScroll;
use super::sound::controls::{
    self, Act, BUTTON, BUTTON_FADE, EDGE, GLYPH, HEIGHT, MENU_BOTTOM, MENU_RIGHT, MENU_ROW,
    MENU_TEXT, MENU_WIDTH, Part, RATES, ROW_LINE, SLIDER_EDGE, SLIDER_FADE, SPEED_HEIGHT,
    SPEED_ROW, SPEED_SCROLLBAR, THUMB, TRACK, VOLUME_OPEN, VOLUME_TRACK, WIDTH,
};
use super::sound::decode::SoundReader;
use super::sound::player::{PlayerState, SoundPlayer};
use super::sound::sink::{Sink, SoundFormat};

/// What the player asks of the page around it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SoundViewEvent {
    /// "Download" of the menu: the file is saved as the page saves it.
    Download,
    /// Nothing here decodes the file (the element's `error`).
    Failed,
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
        let extension = name
            .rsplit_once('.')
            .map(|(_, extension)| extension.to_ascii_lowercase())
            .unwrap_or_default();
        let output = cx
            .try_global::<SoundOutput>()
            .map(|output| output.0.clone())
            .unwrap_or_else(|| Arc::new(super::sound::open_sink));
        let opening = cx.spawn(async move |this, cx| {
            let opened = cx
                .background_executor()
                .spawn(async move { SoundReader::open(bytes, &extension) })
                .await;
            let _ = this.update(cx, |this, cx| match opened {
                Ok(reader) => this.ready(reader, output, cx),
                Err(_) => {
                    this.stage = Stage::Failed;
                    cx.emit(SoundViewEvent::Failed);
                    cx.notify();
                }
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
            _opening: Some(opening),
            telling: None,
            _ending: None,
        }
    }

    fn ready(&mut self, reader: SoundReader, output: SinkMaker, cx: &mut Context<Self>) {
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
                    (row + 1).min(1)
                };
                self.menu = Some(SoundMenu::Menu { row, lined: true });
            }
            (SoundMenu::Menu { row: 0, .. }, _) if press => {
                self.download(cx);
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
        let ink = hex(colors::INK[usize::from(dark)]);
        let (shade, strength) = colors::POINTED;
        div()
            .id(id)
            .debug_selector(move || id.into())
            .track_focus(&self.focus[part as usize])
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(BUTTON))
            .map(|button| match enabled {
                true => button.cursor_pointer(),
                false => button.opacity(colors::DISABLED),
            })
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded_full()
                    .bg(alpha(hex(shade), strength * glow)),
            )
            .child(icon(glyph, GLYPH, ink))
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
        dark: bool,
    ) -> Div {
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
            .bg(alpha(ink, colors::TRACK));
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
                    .bg(alpha(ink, colors::STRONG))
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
        let sheet = |id: &'static str| {
            div()
                .id(id)
                .debug_selector(move || id.into())
                .occlude()
                .absolute()
                .right(px(MENU_RIGHT))
                .bottom(px(MENU_BOTTOM))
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
                sheet("sound-menu")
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
                    )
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
        let ink = hex(colors::INK[pick]);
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
        let moving = [
            self.play_glow,
            self.more_glow,
            self.time_thumb,
            self.volume_open,
            self.volume_back,
            self.volume_thumb,
        ]
        .iter()
        .any(Eased::moving);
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
                dark,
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
        let strong = alpha(ink, colors::STRONG);
        let times = div()
            .flex()
            .flex_none()
            .items_center()
            .ml(px(controls::TIME_BEFORE))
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
            .flex_1()
            .min_w_0()
            .items_center()
            .h(px(BUTTON))
            .px(px(SLIDER_EDGE))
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
                        colors::STRONG,
                    ),
                    (
                        wide.map_or(0., |wide| controls::thumb_left(at, wide)),
                        self.time_thumb.now(),
                    ),
                    ["sound-track", "sound-played", "sound-thumb"],
                    dark,
                )
                .child(Self::placed(&self.track)),
            )
            .children(
                self.ring(Part::Timeline, dark, window)
                    .into_iter()
                    .flatten(),
            );

        let shown = controls::shown_volume(state.volume, state.muted);
        let (shade, strength) = colors::POINTED;
        let volume = div()
            .id("sound-volume")
            .debug_selector(|| "sound-volume".into())
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_end()
            .h(px(BUTTON))
            .w(px(BUTTON + (VOLUME_OPEN - BUTTON) * open))
            .on_hover(cx.listener(|this, over: &bool, _, cx| {
                this.over[Part::Volume as usize] = *over;
                cx.notify();
            }))
            .child(
                div()
                    .absolute()
                    .right_0()
                    .top_0()
                    .h(px(BUTTON))
                    .w(px(BUTTON + (VOLUME_OPEN - BUTTON) * open))
                    .rounded(px(BUTTON / 2.))
                    .bg(alpha(hex(shade), strength * self.volume_back.now())),
            )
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
                        .h(px(BUTTON))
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
                                (controls::volume_width(shown), colors::LOADED),
                                (
                                    controls::thumb_left(f64::from(shown), VOLUME_TRACK),
                                    self.volume_thumb.now(),
                                ),
                                [
                                    "sound-volume-track",
                                    "sound-volume-filled",
                                    "sound-volume-thumb",
                                ],
                                dark,
                            )
                            .child(Self::placed(&self.slider)),
                        )
                        .children(self.ring(Part::Volume, dark, window).into_iter().flatten()),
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
                    dark,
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
            .round(Part::More, "MoreVert", self.more_glow.now(), dark, window)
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

        div()
            .id("sound-player")
            .debug_selector(|| "sound-player".into())
            .track_focus(&self.focus[Part::Player as usize])
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .w(px(WIDTH))
            .max_w_full()
            .h(px(HEIGHT))
            .px(px(EDGE))
            .rounded(px(HEIGHT / 2.))
            .bg(tint(colors::PANEL[pick]))
            .on_key_down(cx.listener(Self::on_key))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.quiet = false;
                    cx.notify();
                }),
            )
            .child(play)
            .child(times)
            .child(timeline)
            .child(volume)
            .child(more)
            .children(self.ring(Part::Player, dark, window).into_iter().flatten())
            .children(self.holding(cx))
            .children(self.menu.map(|open| self.render_menu(open, dark, cx)))
    }
}
