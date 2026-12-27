//! A video file as the client shows it (`VideoViewer` of `FilePreview.tsx`): its picture
//! in the middle of a black room, as large as it is or as the room lets it be, with the
//! engine's controls lying over it. The pictures come from [`Frames`] by the time the
//! film's sound has reached, which the controls play; a film without sound plays silence.
//!
//! A film whose pictures nothing here decodes and whose sound can be played is what the
//! engine makes of one whose pictures it cannot decode: a player of 300 by 150 with the
//! controls of a sound at its foot.
//!
//! "Picture in picture" of the menu moves the pictures into a small window of their own
//! ([`super::video_pip`]); where the film was it says so.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use muxus_ui::color::{alpha, hex};
use muxus_ui::gpui_kit::{
    AnyWindowHandle, AppContext, Bounds, Context, Entity, EventEmitter, ImageSource,
    InteractiveElement, IntoElement, ParentElement, Pixels, Render, RenderImage, Size, Styled,
    Subscription, Task, Window, anchored, canvas, deferred, div, img, point, px,
};
use muxus_ui::zoom::unzoom;

use super::palette::media_controls as colors;
use super::sound_view::{SoundView, SoundViewEvent, system_sans};
use super::video::{Frames, Picture, Told, VideoInfo};
use super::video_pip;

/// The size of a player that has no picture to take its size from.
const BARE: (f32, f32) = (300., 150.);
/// Where a film that plays in its small window says so, and how large.
const MESSAGE: (f32, f32) = (16., 8.);
const MESSAGE_TEXT: (f32, f32) = (14., 20.);

/// What the player asks of the page around it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoViewEvent {
    /// "Download" of the menu: the file is saved as the page saves it.
    Download,
    /// Nothing here decodes the file, neither its pictures nor its sound.
    Failed,
    /// The file is open: its size and its controls are known.
    Opened,
}

struct Film {
    info: VideoInfo,
    controls: Entity<SoundView>,
    picture: Option<Arc<RenderImage>>,
    /// The time of the picture on show.
    at: Option<f64>,
}

enum Stage {
    Opening,
    Film(Film),
    /// Only the sound of the file can be played.
    Sound(Entity<SoundView>),
    Failed,
}

pub struct VideoView {
    bytes: Arc<Vec<u8>>,
    name: String,
    stage: Stage,
    frames: Option<Frames>,
    /// The room the picture is fitted into, as it was last laid out.
    room: Rc<Cell<Option<Size<Pixels>>>>,
    /// The small window the film plays in, and that the menu asked for it or against it.
    small: Option<AnyWindowHandle>,
    small_asked: bool,
    _small: Option<Task<()>>,
    _told: Task<()>,
    _controls: Vec<Subscription>,
    _gone: Subscription,
}

impl EventEmitter<VideoViewEvent> for VideoView {}

/// The size a picture of `natural` size has in a room: its own, or the largest that fits
/// (`maxWidth: 100%`, `maxHeight: 100%`); the whole screen is filled as far as it goes.
pub fn fitted(natural: (f32, f32), room: (f32, f32), fill: bool) -> (f32, f32) {
    if natural.0 <= 0. || natural.1 <= 0. {
        return (0., 0.);
    }
    let mut scale = (room.0 / natural.0).min(room.1 / natural.1);
    if !fill {
        scale = scale.min(1.);
    }
    (natural.0 * scale, natural.1 * scale)
}

fn image_of(picture: Picture) -> Option<Arc<RenderImage>> {
    let pixels = image::RgbaImage::from_raw(picture.width, picture.height, picture.bgra)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(pixels)])))
}

impl VideoView {
    /// A player for the file's `bytes`, which it starts to read; `name` says by its ending
    /// what kind of sound to expect in it.
    pub fn new(bytes: Arc<Vec<u8>>, name: &str, cx: &mut Context<Self>) -> Self {
        let (tell, tellings) = async_channel::unbounded::<Told>();
        let frames = Frames::start(bytes.clone(), move |told| {
            let _ = tell.try_send(told);
        });
        let told = cx.spawn(async move |this, cx| {
            while let Ok(told) = tellings.recv().await {
                if this.update(cx, |this, cx| this.told(told, cx)).is_err() {
                    break;
                }
            }
        });
        // A film that is closed takes its small window with it.
        let gone = cx.on_release(|this, cx| {
            if let Some(small) = this.small.take() {
                let _ = small.update(cx, |_, window, _| window.remove_window());
            }
        });
        Self {
            bytes,
            name: name.to_string(),
            stage: Stage::Opening,
            frames: Some(frames),
            room: Rc::default(),
            small: None,
            small_asked: false,
            _small: None,
            _told: told,
            _controls: Vec::new(),
            _gone: gone,
        }
    }

    fn told(&mut self, told: Told, cx: &mut Context<Self>) {
        match told {
            Told::Picture => {}
            Told::Opened(Ok(info)) => {
                let (bytes, name) = (self.bytes.clone(), self.name.clone());
                let seconds = info.duration.unwrap_or_default();
                let controls = cx.new(|cx| SoundView::film(bytes, &name, seconds, cx));
                self._controls = vec![
                    cx.subscribe(&controls, |this, _, event, cx| {
                        match event {
                            SoundViewEvent::Download => cx.emit(VideoViewEvent::Download),
                            // The window is closed here, and opened where the screen is
                            // known.
                            SoundViewEvent::PictureInPicture => match this.small {
                                Some(_) => this.leave_small(cx),
                                None => this.small_asked = true,
                            },
                            _ => {}
                        }
                        cx.notify();
                    }),
                    // The film plays, stops or jumps: the picture follows.
                    cx.observe(&controls, |_, _, cx| cx.notify()),
                ];
                self.stage = Stage::Film(Film {
                    info,
                    controls,
                    picture: None,
                    at: None,
                });
                cx.emit(VideoViewEvent::Opened);
            }
            Told::Opened(Err(_)) => {
                self.frames = None;
                let (bytes, name) = (self.bytes.clone(), self.name.clone());
                let controls = cx.new(|cx| {
                    let mut controls = SoundView::new(bytes, &name, cx);
                    controls.set_width(BARE.0);
                    controls
                });
                self._controls = vec![cx.subscribe(&controls, |this, _, event, cx| match event {
                    SoundViewEvent::Download => cx.emit(VideoViewEvent::Download),
                    SoundViewEvent::Failed => {
                        this.stage = Stage::Failed;
                        cx.emit(VideoViewEvent::Failed);
                        cx.notify();
                    }
                    _ => {}
                })];
                self.stage = Stage::Sound(controls);
                cx.emit(VideoViewEvent::Opened);
            }
        }
        cx.notify();
    }

    /// The size of the film's pictures, once the file is open and has any that are decoded.
    pub fn size(&self) -> Option<(u32, u32)> {
        match &self.stage {
            Stage::Film(film) => Some((film.info.width, film.info.height)),
            _ => None,
        }
    }

    /// The controls, once the file is open: a film's, or a sound's where only the sound of
    /// the file can be played.
    pub fn controls(&self) -> Option<Entity<SoundView>> {
        match &self.stage {
            Stage::Film(film) => Some(film.controls.clone()),
            Stage::Sound(controls) => Some(controls.clone()),
            _ => None,
        }
    }

    /// The time in the film of the picture on show, once there is one.
    pub fn picture_at(&self) -> Option<f64> {
        match &self.stage {
            Stage::Film(film) => film.at,
            _ => None,
        }
    }

    /// The picture on show.
    pub fn picture(&self) -> Option<Arc<RenderImage>> {
        match &self.stage {
            Stage::Film(film) => film.picture.clone(),
            _ => None,
        }
    }

    /// The small window the film plays in, while it does.
    pub fn small_window(&self) -> Option<AnyWindowHandle> {
        self.small
    }

    /// Takes the picture on show at the film's time, if that is another one than the last,
    /// and says whether the film plays. `window` is the one that is being drawn.
    pub fn step(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Stage::Film(film) = &mut self.stage else {
            return false;
        };
        let state = film.controls.read(cx).sound();
        if let Some(frames) = &self.frames
            && let Some(picture) = frames.take(state.position)
        {
            let at = picture.at;
            if let Some(picture) = image_of(picture) {
                film.at = Some(at);
                // The renderer keeps what it drew: a picture that is gone is given back.
                if let Some(old) = film.picture.replace(picture) {
                    cx.drop_image(old, Some(window));
                }
            }
        }
        !state.paused
    }

    /// The menu's "Picture in picture": the film moves into its small window on a screen
    /// with that room for windows.
    fn open_small(&mut self, screen: Option<Bounds<Pixels>>, cx: &mut Context<Self>) {
        let Stage::Film(film) = &self.stage else {
            return;
        };
        let natural = (film.info.width as f32, film.info.height as f32);
        let controls = film.controls.clone();
        let bounds = video_pip::place(natural, screen);
        let video = cx.weak_entity();
        // Not while this window is drawn.
        self._small = Some(cx.spawn(async move |this, cx| {
            let opened = cx
                .update(|cx| video_pip::open(video, controls.clone(), bounds, cx))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.small = opened;
                let on = this.small.is_some();
                controls.update(cx, |controls, cx| controls.set_picture_in_picture(on, cx));
                cx.notify();
            });
        }));
    }

    /// The film comes back from its small window, which closes.
    pub fn leave_small(&mut self, cx: &mut Context<Self>) {
        if let Some(small) = self.small.take() {
            let _ = small.update(cx, |_, window, _| window.remove_window());
        }
        self.left_window(cx);
    }

    /// The small window is gone, or going: the film is here again.
    pub fn left_window(&mut self, cx: &mut Context<Self>) {
        self.small = None;
        if let Stage::Film(film) = &self.stage {
            film.controls.update(cx, |controls, cx| {
                controls.set_picture_in_picture(false, cx)
            });
        }
        cx.notify();
    }
}

impl Render for VideoView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.small_asked) {
            let screen = window.display(cx).map(|display| display.visible_bounds());
            self.open_small(screen, cx);
        }
        let probe = self.room.clone();
        let was = probe.get();
        let entity = cx.entity().downgrade();
        let room = div()
            .debug_selector(|| "video-room".into())
            .relative()
            .flex()
            .size_full()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .bg(hex(colors::FILM_ROOM))
            .child(
                canvas(
                    move |bounds, window, _| {
                        // The first measure, or another room: the picture is fitted anew
                        // once this frame is drawn.
                        if was != Some(bounds.size) {
                            probe.set(Some(bounds.size));
                            window.on_next_frame(move |_, cx| {
                                let _ = entity.update(cx, |_, cx| cx.notify());
                            });
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            );
        // In its small window the film is drawn there, by that window's clock.
        let away = self.small.is_some();
        if !away && self.step(window, cx) {
            window.request_animation_frame();
        }
        let film = match &self.stage {
            Stage::Opening | Stage::Failed => return room.into_any_element(),
            Stage::Sound(controls) => {
                return room
                    .child(
                        div()
                            .debug_selector(|| "video-player".into())
                            .flex()
                            .flex_none()
                            .items_end()
                            .w(px(BARE.0))
                            .h(px(BARE.1))
                            .child(controls.clone()),
                    )
                    .into_any_element();
            }
            Stage::Film(film) => film,
        };
        let fullscreen = film.controls.read(cx).fullscreen();
        let natural = (film.info.width as f32, film.info.height as f32);
        let view = window.viewport_size();
        let size = if fullscreen {
            fitted(natural, (unzoom(view.width), unzoom(view.height)), true)
        } else {
            let space = self
                .room
                .get()
                .map_or(natural, |room| (unzoom(room.width), unzoom(room.height)));
            fitted(natural, space, false)
        };
        // The controls are as large as the engine has them on a film so wide.
        film.controls
            .update(cx, |controls, cx| controls.set_film_width(size.0, cx));
        let (ink, strength) = colors::PIP_MESSAGE;
        let family = system_sans(cx);
        let player = div()
            .debug_selector(|| "video-player".into())
            .relative()
            .flex_none()
            .w(px(size.0))
            .h(px(size.1))
            .children(film.picture.clone().filter(|_| !away).map(|picture| {
                img(ImageSource::Render(picture))
                    .w(px(size.0))
                    .h(px(size.1))
            }))
            .children(away.then(|| {
                div()
                    .debug_selector(|| "video-away".into())
                    .absolute()
                    .left(px(MESSAGE.0))
                    .top(px(MESSAGE.1))
                    .font_family(family)
                    .text_size(px(MESSAGE_TEXT.0))
                    .line_height(px(MESSAGE_TEXT.1))
                    .text_color(alpha(hex(ink), strength))
                    .child("Playing in picture-in-picture")
            }))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .child(film.controls.clone()),
            );
        if fullscreen {
            // The film alone, over everything the window shows.
            return room
                .child(
                    div().absolute().top_0().left_0().child(
                        deferred(
                            anchored().position(point(px(0.), px(0.))).child(
                                div()
                                    .occlude()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .w(view.width)
                                    .h(view.height)
                                    .bg(hex(colors::FILM_ROOM))
                                    .child(player),
                            ),
                        )
                        .with_priority(2),
                    ),
                )
                .into_any_element();
        }
        room.child(player).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::fitted;

    #[test]
    fn a_picture_keeps_its_size_or_is_made_to_fit() {
        // Its own size where the room is larger, the largest that fits where it is not.
        assert_eq!(fitted((640., 360.), (1077., 620.), false), (640., 360.));
        assert_eq!(fitted((1280., 720.), (640., 620.), false), (640., 360.));
        assert_eq!(fitted((640., 360.), (1077., 180.), false), (320., 180.));
        // The whole screen is filled as far as the picture's shape lets it.
        assert_eq!(fitted((640., 360.), (1920., 1200.), true), (1920., 1080.));
        assert_eq!(fitted((0., 0.), (100., 100.), false), (0., 0.));
    }
}
