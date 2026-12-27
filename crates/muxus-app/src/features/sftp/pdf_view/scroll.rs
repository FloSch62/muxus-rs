//! One of Chromium's own scrollbars, as the reader has them whatever the window's theme: a
//! light track with an arrow at each end and a round thumb. The list of speeds of a sound's
//! player has the same one in its own colors.

use muxus_ui::color::hex;
use muxus_ui::gpui_kit as gpui;
use muxus_ui::gpui_kit::{
    App, AppContext, ElementId, EmptyView, EntityId, Hsla, InteractiveElement, IntoElement,
    MouseButton, ParentElement, RenderOnce, ScrollHandle, StatefulInteractiveElement, Styled,
    Window, div, point, px,
};
use muxus_ui::icon::icon;
use muxus_ui::zoom::{layout_px, zoom as interface_zoom};

use super::super::palette::pdf_reader as colors;
use super::super::pdf::SCROLLBAR;
use super::LINE;

/// A scrollbar's arrows, its thumb, and the shortest the thumb gets.
const ARROW: f32 = 18.;
const THUMB: f32 = 9.;
const THUMB_SHORTEST: f32 = 17.;

/// What a thumb drag carries: which scrollbar it belongs to.
struct ThumbDrag {
    owner: EntityId,
}

/// Where a scrollbar's thumb was taken hold of.
struct Grab {
    at: f32,
}

/// The scrollbar of the scroll container whose `handle` it works, down or across. It
/// fills the element it is put in, beside the container.
#[derive(IntoElement)]
pub(in crate::features::sftp) struct ReaderScroll {
    id: ElementId,
    handle: ScrollHandle,
    down: bool,
    /// The thumb and the arrows, and the track; `None` for no track at all.
    ink: Hsla,
    track: Option<Hsla>,
}

impl ReaderScroll {
    pub fn new(id: &'static str, handle: &ScrollHandle, down: bool) -> Self {
        Self {
            id: id.into(),
            handle: handle.clone(),
            down,
            ink: hex(colors::SCROLL_THUMB),
            track: Some(hex(colors::SCROLL_TRACK)),
        }
    }

    /// The scrollbar in other colors than the reader's.
    pub fn inked(mut self, ink: Hsla, track: Option<Hsla>) -> Self {
        self.ink = ink;
        self.track = track;
        self
    }
}

/// A scroll container along one of its axes, in layout pixels: how long its room is, how
/// far it can scroll, how far it is scrolled, and where it starts in the window.
fn measured(handle: &ScrollHandle, down: bool) -> (f32, f32, f32, f32) {
    let (bounds, reach, offset) = (handle.bounds(), handle.max_offset(), handle.offset());
    if down {
        (
            f32::from(bounds.size.height),
            f32::from(reach.y),
            -f32::from(offset.y),
            f32::from(bounds.origin.y),
        )
    } else {
        (
            f32::from(bounds.size.width),
            f32::from(reach.x),
            -f32::from(offset.x),
            f32::from(bounds.origin.x),
        )
    }
}

fn scroll_along(handle: &ScrollHandle, down: bool, scrolled: f32) {
    let offset = handle.offset();
    let to = layout_px(-scrolled.max(0.));
    handle.set_offset(if down {
        point(offset.x, to)
    } else {
        point(to, offset.y)
    });
}

/// The thumb of a scrollbar `room` long whose content scrolls `reach` further and is
/// scrolled by `scrolled`: its length and where it starts between the arrows.
fn thumb(room: f32, reach: f32, scrolled: f32, scale: f32) -> Option<(f32, f32)> {
    let track = room - 2. * ARROW * scale;
    if reach <= 0.5 || track <= 0. {
        return None;
    }
    let length = (track * room / (room + reach))
        .max(THUMB_SHORTEST * scale)
        .min(track);
    Some((length, (track - length) * (scrolled / reach).clamp(0., 1.)))
}

impl RenderOnce for ReaderScroll {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            id,
            handle,
            down,
            ink,
            track,
        } = self;
        let scale = interface_zoom();
        let grab = window.use_keyed_state(id.clone(), cx, |_, _| Grab { at: 0. });
        let owner = grab.entity_id();
        let (room, reach, scrolled, _) = measured(&handle, down);
        let arrow = |end: bool| {
            let glyph = match (down, end) {
                (true, false) => "ArrowDropUp",
                (true, true) => "ArrowDropDown",
                (false, false) => "ArrowLeft",
                (false, true) => "ArrowRight",
            };
            let handle = handle.clone();
            let arrow = div()
                .id(if end { "end" } else { "start" })
                .absolute()
                .flex()
                .items_center()
                .justify_center()
                .overflow_hidden()
                .child(icon(glyph, 21.6, ink))
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    cx.stop_propagation();
                    let (_, reach, scrolled, _) = measured(&handle, down);
                    let by = LINE * interface_zoom() * if end { 1. } else { -1. };
                    scroll_along(&handle, down, (scrolled + by).min(reach));
                    window.refresh();
                });
            let arrow = if down {
                arrow.left(px(0.)).w_full().h(px(ARROW))
            } else {
                arrow.top(px(0.)).h_full().w(px(ARROW))
            };
            match (down, end) {
                (true, false) => arrow.top(px(0.)),
                (true, true) => arrow.bottom(px(0.)),
                (false, false) => arrow.left(px(0.)),
                (false, true) => arrow.right(px(0.)),
            }
        };
        let mut bar = div()
            .id(id)
            .relative()
            .size_full()
            .block_mouse_except_scroll();
        if let Some(track) = track {
            bar = bar.bg(track);
        }
        if let Some((length, start)) = thumb(room, reach, scrolled, scale) {
            let inset = (SCROLLBAR - THUMB) / 2.;
            let from = layout_px(ARROW * scale + start);
            let piece = div()
                .id("thumb")
                .absolute()
                .rounded(px(THUMB / 2.))
                .bg(ink)
                .on_mouse_down(MouseButton::Left, {
                    let handle = handle.clone();
                    let grab = grab.clone();
                    move |event, _, cx| {
                        cx.stop_propagation();
                        let (room, reach, scrolled, origin) = measured(&handle, down);
                        let Some((_, start)) = thumb(room, reach, scrolled, interface_zoom())
                        else {
                            return;
                        };
                        let pointer = f32::from(if down {
                            event.position.y
                        } else {
                            event.position.x
                        });
                        let at = pointer - origin - ARROW * interface_zoom() - start;
                        grab.update(cx, |grab, _| grab.at = at);
                    }
                })
                .on_drag(ThumbDrag { owner }, |_, _, _, cx| cx.new(|_| EmptyView))
                .on_drag_move::<ThumbDrag>({
                    let handle = handle.clone();
                    let grab = grab.clone();
                    move |event, window, cx| {
                        if event.drag(cx).owner != owner {
                            return;
                        }
                        let scale = interface_zoom();
                        let (room, reach, scrolled, origin) = measured(&handle, down);
                        let Some((length, _)) = thumb(room, reach, scrolled, scale) else {
                            return;
                        };
                        let travel = room - 2. * ARROW * scale - length;
                        if travel <= 0. {
                            return;
                        }
                        let pointer = f32::from(if down {
                            event.event.position.y
                        } else {
                            event.event.position.x
                        });
                        let start = pointer - origin - ARROW * scale - grab.read(cx).at;
                        scroll_along(&handle, down, (start / travel).clamp(0., 1.) * reach);
                        window.refresh();
                    }
                });
            let piece = if down {
                piece
                    .left(px(inset))
                    .w(px(THUMB))
                    .top(from)
                    .h(layout_px(length))
            } else {
                piece
                    .top(px(inset))
                    .h(px(THUMB))
                    .left(from)
                    .w(layout_px(length))
            };
            // A press beside the thumb goes a room's length toward it.
            let paging = handle.clone();
            bar = bar
                .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                    cx.stop_propagation();
                    let scale = interface_zoom();
                    let (room, reach, scrolled, origin) = measured(&paging, down);
                    let Some((length, start)) = thumb(room, reach, scrolled, scale) else {
                        return;
                    };
                    let pointer = f32::from(if down {
                        event.position.y
                    } else {
                        event.position.x
                    }) - origin
                        - ARROW * scale;
                    let to = if pointer < start {
                        scrolled - room
                    } else if pointer > start + length {
                        scrolled + room
                    } else {
                        return;
                    };
                    scroll_along(&paging, down, to.min(reach));
                    window.refresh();
                })
                .child(piece);
        }
        bar.child(arrow(false)).child(arrow(true))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scrollbars_thumb_is_the_rooms_share_of_the_pages_between_the_arrows() {
        // The reference picture: a room 620 high showing three pages 3221 high in all.
        let (length, start) = thumb(620., 3221. - 620., 0., 1.).unwrap();
        assert!((length - 584. * 620. / 3221.).abs() < 0.01);
        assert_eq!(start, 0.);
        // Scrolled to the end, the thumb is at the far arrow.
        let (length, start) = thumb(620., 2601., 2601., 1.).unwrap();
        assert!((start + length - 584.).abs() < 0.01);
        // What fits has no thumb; a very long document keeps the shortest one.
        assert_eq!(thumb(620., 0., 0., 1.), None);
        assert_eq!(thumb(620., 1e7, 0., 1.).unwrap().0, THUMB_SHORTEST);
        // With the interface scaled, the arrows and the shortest thumb scale too.
        assert_eq!(thumb(620., 1e7, 0., 2.).unwrap().0, 2. * THUMB_SHORTEST);
    }
}
