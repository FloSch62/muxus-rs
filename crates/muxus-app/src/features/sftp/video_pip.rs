//! The small window a film plays in beside everything else ("Picture in picture" of the
//! engine's menu): above the other windows, a fifth of the screen in its corner, with the
//! film's picture in it and, while the pointer is over it, what Chromium's window has: the
//! sound, the window's name, minimize, back to where the film was, close; ten seconds back,
//! play, ten seconds on; the timeline and the time. Measured from the client's window.

use std::time::{Duration, Instant};

use muxus_ui::color::{alpha, hex};
use muxus_ui::gpui_kit::prelude::FluentBuilder;
use muxus_ui::gpui_kit::{
    AnyWindowHandle, App, AppContext, Bounds, ClickEvent, Context, Div, Entity, ImageSource,
    InteractiveElement, IntoElement, MouseButton, MouseDownEvent, ParentElement, Pixels, Render,
    Stateful, StatefulInteractiveElement, Styled, Subscription, Task, WeakEntity, Window,
    WindowBounds, WindowKind, WindowOptions, div, img, linear_color_stop, linear_gradient, point,
    px, size,
};
use muxus_ui::icon::icon;

use super::palette::media_controls as colors;
use super::sound::controls;
use super::sound_view::{SoundView, system_sans};
use super::video_view::{VideoView, fitted};

/// The smallest the window gets.
const SMALLEST: (f32, f32) = (260., 146.);
/// What is drawn over the picture: the icons at the window's head in boxes of 24 from 4,
/// the disc of 48 between two signs 54 from its middle, the timeline 20 from either side
/// with a thumb of 4 by 16 and 4 of nothing on either side of it, the text.
const HEAD_ICON: f32 = 16.;
const HEAD_BOX: f32 = 24.;
const HEAD_TOP: f32 = 5.;
const HEAD_EDGE: f32 = 4.;
const NAME_LEFT: f32 = 37.5;
const TEXT: f32 = 13.;
const DISC: f32 = 48.;
const DISC_SIGN: f32 = 24.;
const SKIP: f32 = 20.;
const SKIP_OFF: f32 = 54.;
/// The controls are in the middle of what is above the last 30 of the window.
const FOOT: f32 = 30.;
const TRACK_EDGE: f32 = 20.;
const TRACK_UP: f32 = 46.5;
const TRACK: f32 = 2.;
const THUMB: (f32, f32) = (4., 16.);
const THUMB_ROOM: f32 = 6.;
const TIME_LEFT: f32 = 17.;
const TIME_UP: f32 = 19.;
const EDGE_SHADE: f32 = 60.;
/// A jump of the two signs beside the disc, in seconds.
const SKIPPED: f64 = 10.;
/// The window's name is to be read this long after it opened.
const NAMED_FOR: Duration = Duration::from_secs(3);

/// How large the engine makes the window on a screen: a fifth of it each way, then wider
/// or higher until it has the film's shape.
pub fn size_on(natural: (f32, f32), screen: (f32, f32)) -> (f32, f32) {
    let (mut wide, mut high) = (screen.0 / 5., screen.1 / 5.);
    if natural.0 > 0. && natural.1 > 0. {
        let shape = natural.0 / natural.1;
        if high * shape > wide {
            wide = high * shape;
        } else {
            high = wide / shape;
        }
    }
    (wide.round().max(SMALLEST.0), high.round().max(SMALLEST.1))
}

/// Where the engine puts a window of that size: from the right and the foot of the screen
/// 2% of what the screen has more than the window, the two ways taken together.
pub fn corner(window: (f32, f32), screen: (f32, f32)) -> (f32, f32) {
    let (wide, high) = (screen.0 - window.0, screen.1 - window.1);
    let off = ((wide + high) / 2. * 0.02).floor();
    (wide - off, high - off)
}

/// The window's place on a screen with that room for windows.
pub fn place(natural: (f32, f32), screen: Option<Bounds<Pixels>>) -> Bounds<Pixels> {
    let Some(screen) = screen else {
        let (wide, high) = size_on(natural, (SMALLEST.0 * 5., SMALLEST.1 * 5.));
        return Bounds::new(point(px(0.), px(0.)), size(px(wide), px(high)));
    };
    let room = (f32::from(screen.size.width), f32::from(screen.size.height));
    let (wide, high) = size_on(natural, room);
    let (left, top) = corner((wide, high), room);
    Bounds::new(
        point(screen.origin.x + px(left), screen.origin.y + px(top)),
        size(px(wide), px(high)),
    )
}

/// Opens the window for `video`, whose `controls` it works.
pub fn open(
    video: WeakEntity<VideoView>,
    controls: Entity<SoundView>,
    bounds: Bounds<Pixels>,
    cx: &mut App,
) -> impl Future<Output = Option<AnyWindowHandle>> + use<> {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: None,
        focus: false,
        show: true,
        kind: WindowKind::PopUp,
        is_movable: true,
        ..Default::default()
    };
    let opening = cx.open_window(options, |_, cx| {
        cx.new(|cx| PipView::new(video, controls, cx))
    });
    async move { opening.await.ok().map(Into::into) }
}

/// What the small window shows.
pub struct PipView {
    video: WeakEntity<VideoView>,
    controls: Entity<SoundView>,
    over: bool,
    opened: Instant,
    _named: Task<()>,
    _changes: Subscription,
}

impl PipView {
    fn new(
        video: WeakEntity<VideoView>,
        controls: Entity<SoundView>,
        cx: &mut Context<Self>,
    ) -> Self {
        // The film plays, stops or jumps: the window follows.
        let changes = cx.observe(&controls, |_, _, cx| cx.notify());
        let named = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(NAMED_FOR).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        });
        Self {
            video,
            controls,
            over: false,
            opened: Instant::now(),
            _named: named,
            _changes: changes,
        }
    }

    /// The pointer is over the window: its controls are there.
    pub fn is_over(&self) -> bool {
        self.over
    }

    /// The window goes; the film is where it was again, and waits if it is `stopped`.
    fn leave(&mut self, stopped: bool, window: &mut Window, cx: &mut Context<Self>) {
        if stopped && !self.controls.read(cx).sound().paused {
            self.controls
                .update(cx, |controls, cx| controls.toggle_play(cx));
        }
        let _ = self.video.update(cx, |video, cx| video.left_window(cx));
        window.remove_window();
    }

    fn skip(&mut self, by: f64, cx: &mut Context<Self>) {
        self.controls.update(cx, |controls, cx| {
            let now = controls.sound();
            controls.seek((now.position + by).clamp(0., now.duration.max(0.)), cx);
        });
    }

    /// A box at the window's head with an icon in it.
    fn head(name: &'static str, sign: &'static str, left: f32) -> Stateful<Div> {
        div()
            .id(name)
            .debug_selector(move || name.into())
            .absolute()
            .top(px(HEAD_TOP))
            .left(px(left))
            .flex()
            .items_center()
            .justify_center()
            .size(px(HEAD_BOX))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(icon(sign, HEAD_ICON, hex(colors::PIP_INK)))
    }
}

impl Render for PipView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = window.viewport_size();
        let (wide, high) = (f32::from(view.width), f32::from(view.height));
        let (picture, natural) = self
            .video
            .update(cx, |video, cx| {
                let plays = video.step(window, cx);
                if plays {
                    window.request_animation_frame();
                }
                (video.picture(), video.size())
            })
            .unwrap_or_default();
        let state = self.controls.read(cx).sound();
        let ink = hex(colors::PIP_INK);
        let room = hex(colors::FILM_ROOM);
        let family = system_sans(cx);
        let root = div()
            .id("pip-window")
            .debug_selector(|| "pip-window".into())
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .size_full()
            .overflow_hidden()
            .bg(room)
            .font_family(family)
            .text_size(px(TEXT))
            .on_hover(cx.listener(|this, over: &bool, _, cx| {
                this.over = *over;
                cx.notify();
            }))
            .children(picture.zip(natural).map(|(picture, natural)| {
                let (w, h) = fitted((natural.0 as f32, natural.1 as f32), (wide, high), true);
                img(ImageSource::Render(picture)).w(px(w)).h(px(h))
            }))
            // The window is taken along by its picture, where the system moves windows. A
            // press on one of the controls stops there and never comes this far.
            .child(
                div()
                    .id("pip-picture")
                    .absolute()
                    .size_full()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|_, _: &MouseDownEvent, window, _| window.start_window_move()),
                    ),
            );
        let name = |shown: bool| {
            div()
                .absolute()
                .left(px(NAME_LEFT))
                .top(px(HEAD_TOP))
                .h(px(HEAD_BOX))
                .flex()
                .items_center()
                .text_color(ink)
                .when(shown, |name| name.child("Muxus"))
        };
        let shade = |from: f32, to: f32| {
            linear_gradient(
                180.,
                linear_color_stop(alpha(room, from), 0.),
                linear_color_stop(alpha(room, to), 1.),
            )
        };
        let head_shade = div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .h(px(EDGE_SHADE))
            .bg(shade(colors::PIP_EDGE, 0.));
        if !self.over {
            // The window says whose it is for a while after it opened.
            let named = self.opened.elapsed() < NAMED_FOR;
            return root
                .when(named, |root| root.child(head_shade).child(name(true)))
                .into_any_element();
        }
        let middle = (high - FOOT) / 2.;
        let disc = div()
            .id("pip-play")
            .debug_selector(|| "pip-play".into())
            .absolute()
            .left(px((wide - DISC) / 2.))
            .top(px(middle - DISC / 2.))
            .flex()
            .items_center()
            .justify_center()
            .size(px(DISC))
            .rounded_full()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .map(|disc| match state.paused {
                true => disc.bg(hex(colors::PIP_DISC)).child(icon(
                    "PlayArrow",
                    DISC_SIGN,
                    hex(colors::PIP_DISC_SIGN),
                )),
                false => disc
                    .bg(alpha(ink, colors::PIP_DISC_PLAYING))
                    .child(icon("Pause", DISC_SIGN, ink)),
            })
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.controls
                    .update(cx, |controls, cx| controls.toggle_play(cx));
            }));
        let skip = |name: &'static str, sign: &'static str, off: f32| {
            div()
                .id(name)
                .debug_selector(move || name.into())
                .absolute()
                .left(px(wide / 2. + off - SKIP / 2.))
                .top(px(middle - SKIP / 2.))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(icon(sign, SKIP, ink))
        };
        // The timeline: what is played, its thumb with nothing on either side, the rest.
        let share = controls::share(state.position, state.duration) as f32;
        let thumb = TRACK_EDGE + share * (wide - 2. * TRACK_EDGE);
        let lit = if state.paused {
            alpha(ink, colors::PIP_TRACK)
        } else {
            hex(colors::PIP_PLAYED)
        };
        let line = high - TRACK_UP;
        let bar = |from: f32, to: f32| {
            div()
                .absolute()
                .left(px(from))
                .top(px(line - TRACK / 2.))
                .w(px((to - from).max(0.)))
                .h(px(TRACK))
                .rounded_full()
        };
        let (now, length) = controls::time_texts(state.position, state.duration);
        let timeline = div()
            .id("pip-timeline")
            .debug_selector(|| "pip-timeline".into())
            .absolute()
            .left(px(TRACK_EDGE))
            .right(px(TRACK_EDGE))
            .top(px(line - THUMB.1 / 2.))
            .h(px(THUMB.1))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    let at = (f32::from(event.position.x) - TRACK_EDGE) / (wide - 2. * TRACK_EDGE);
                    this.controls.update(cx, |controls, cx| {
                        let length = controls.sound().duration;
                        controls.seek(f64::from(at.clamp(0., 1.)) * length, cx);
                    });
                }),
            );
        root.child(
            div()
                .absolute()
                .size_full()
                .bg(alpha(room, colors::PIP_SCRIM)),
        )
        .child(head_shade)
        .child(
            div()
                .absolute()
                .bottom_0()
                .left_0()
                .right_0()
                .h(px(EDGE_SHADE))
                .bg(shade(0., colors::PIP_EDGE)),
        )
        .child(
            Self::head(
                "pip-mute",
                if state.muted { "VolumeOff" } else { "VolumeUp" },
                HEAD_EDGE - 2.,
            )
            .top(px(HEAD_TOP - 3.))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.controls
                    .update(cx, |controls, cx| controls.toggle_mute(cx));
            })),
        )
        .child(name(true))
        .child(
            Self::head("pip-minimize", "Minimize", wide - HEAD_EDGE - 3. * HEAD_BOX)
                .on_click(cx.listener(|_, _: &ClickEvent, window, _| window.minimize_window())),
        )
        .child(
            Self::head(
                "pip-back",
                "PictureInPictureAlt",
                wide - HEAD_EDGE - 2. * HEAD_BOX,
            )
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.leave(false, window, cx);
            })),
        )
        .child(
            Self::head("pip-close", "Close", wide - HEAD_EDGE - HEAD_BOX).on_click(
                cx.listener(|this, _: &ClickEvent, window, cx| this.leave(true, window, cx)),
            ),
        )
        .child(
            skip("pip-replay", "Replay10", -SKIP_OFF)
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.skip(-SKIPPED, cx))),
        )
        .child(disc)
        .child(
            skip("pip-forward", "Forward10", SKIP_OFF)
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.skip(SKIPPED, cx))),
        )
        .child(bar(TRACK_EDGE, thumb - THUMB_ROOM).bg(lit))
        .child(
            div()
                .absolute()
                .left(px(thumb - THUMB.0 / 2.))
                .top(px(line - THUMB.1 / 2.))
                .w(px(THUMB.0))
                .h(px(THUMB.1))
                .rounded_full()
                .bg(lit),
        )
        .child(bar(thumb + THUMB_ROOM, wide - TRACK_EDGE).bg(alpha(ink, colors::PIP_TRACK)))
        .child(timeline)
        .child(
            div()
                .absolute()
                .left(px(TIME_LEFT))
                .top(px(high - TIME_UP - HEAD_BOX / 2.))
                .h(px(HEAD_BOX))
                .flex()
                .items_center()
                .text_color(alpha(ink, colors::PIP_TIME))
                .child(format!("{now} {length}")),
        )
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{corner, size_on};

    /// As the client's window was on a screen of 1420 by 880 with a film of 640 by 360.
    #[test]
    fn the_window_is_a_fifth_of_the_screen_in_its_corner() {
        assert_eq!(size_on((640., 360.), (1420., 880.)), (313., 176.));
        assert_eq!(corner((313., 176.), (1420., 880.)), (1089., 686.));
        // A film higher than wide keeps the width of a fifth.
        assert_eq!(size_on((360., 640.), (1500., 1000.)), (300., 533.));
        // And none is smaller than the engine lets its window be.
        assert_eq!(size_on((640., 360.), (800., 600.)), (260., 146.));
    }
}
