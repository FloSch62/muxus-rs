//! What is drawn over the window's regular tree: menus, dialogs, tooltips and
//! notifications. GPUI draws all of them itself, so nothing needs to know where
//! they are, except a view that shows something the window does not draw: a
//! native child window (a web page in a tab) is above everything GPUI paints,
//! and has to be cut out wherever one of these is.
//!
//! Each overlay puts an [`occluder`] into what it draws. A view that needs the
//! answer calls [`watch_frame`] while a frame is rendered and [`finish_frame`]
//! once it has been painted; while nobody watches, nothing is recorded. A
//! press on what the view shows never reaches the window, so the view passes
//! it on with [`press_outside`], which the menus of the frame take as a press
//! beside them.

use std::cell::RefCell;
use std::collections::HashMap;

use gpui_kit::{App, Bounds, IntoElement, Pixels, Styled, Window, WindowId, canvas};

use crate::widgets::dialog::CloseHandler;

struct Layer {
    bounds: Bounds<Pixels>,
    /// What a press beside the layer does (a menu closes).
    dismiss: Option<CloseHandler>,
}

#[derive(Default)]
struct Frames {
    /// A child window of this one holds the keyboard.
    keyboard_held: bool,
    /// A frame is being rendered and someone asked what is drawn over it.
    watched: bool,
    painting: Vec<Layer>,
    /// The layers of the frame painted last.
    shown: Vec<Layer>,
}

thread_local! {
    static FRAMES: RefCell<HashMap<WindowId, Frames>> = RefCell::new(HashMap::new());
}

fn id(window: &Window) -> WindowId {
    window.window_handle().window_id()
}

/// Ask what is drawn over the window in the frame being rendered. Call it
/// while the frame is rendered, before anything of it is painted.
pub fn watch_frame(window: &Window) {
    FRAMES.with_borrow_mut(|frames| {
        let frames = frames.entry(id(window)).or_default();
        frames.watched = true;
        frames.painting.clear();
    });
}

/// The frame asked about with [`watch_frame`] has been painted: where it drew
/// over the window's regular tree.
pub fn finish_frame(window: &Window) -> Vec<Bounds<Pixels>> {
    FRAMES.with_borrow_mut(|frames| {
        let Some(frames) = frames.get_mut(&id(window)) else {
            return Vec::new();
        };
        if frames.watched {
            frames.watched = false;
            frames.shown = std::mem::take(&mut frames.painting);
        }
        frames.shown.iter().map(|layer| layer.bounds).collect()
    })
}

/// A native child window of this window took the keyboard, or gave it back. The display
/// server then says the window lost it, which GPUI reads as the window being inactive;
/// [`window_is_active`] says what the person sees.
pub fn hold_keyboard(window: &Window, held: bool) {
    FRAMES.with_borrow_mut(|frames| {
        frames.entry(id(window)).or_default().keyboard_held = held;
    });
}

/// Whether the window is the one in front, as the person sees it: it has the keyboard, or
/// something shown inside it has.
pub fn window_is_active(window: &Window) -> bool {
    window.is_window_active()
        || FRAMES.with_borrow(|frames| {
            frames
                .get(&id(window))
                .is_some_and(|frames| frames.keyboard_held)
        })
}

/// Nothing of this window is asked about any more (it closed, or the view
/// that asked is gone).
pub fn forget(window: &Window) {
    FRAMES.with_borrow_mut(|frames| {
        frames.remove(&id(window));
    });
}

/// A press landed on something of the window that GPUI does not see: the
/// menus drawn in the last frame take it as a press beside them. Whether one
/// did.
pub fn press_outside(window: &mut Window, cx: &mut App) -> bool {
    let dismiss: Vec<CloseHandler> = FRAMES.with_borrow(|frames| {
        frames
            .get(&id(window))
            .map(|frames| {
                frames
                    .shown
                    .iter()
                    .filter_map(|layer| layer.dismiss.clone())
                    .collect()
            })
            .unwrap_or_default()
    });
    for dismiss in &dismiss {
        dismiss(window, cx);
    }
    !dismiss.is_empty()
}

fn record(window: &Window, bounds: Bounds<Pixels>, dismiss: Option<CloseHandler>) {
    FRAMES.with_borrow_mut(|frames| {
        if let Some(frames) = frames.get_mut(&id(window))
            && frames.watched
        {
            frames.painting.push(Layer { bounds, dismiss });
        }
    });
}

fn layer(dismiss: Option<CloseHandler>) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| record(window, bounds, dismiss),
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// A child for an overlay's surface: it takes no room and tells that the
/// surface is drawn over the window.
pub fn occluder() -> impl IntoElement {
    layer(None)
}

/// The same for a surface that a press beside it closes.
pub fn dismissed_occluder(dismiss: CloseHandler) -> impl IntoElement {
    layer(Some(dismiss))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::prelude::FluentBuilder;
    use gpui_kit::{Context, ParentElement, Render};
    use gpui_kit::{TestAppContext, div, point, px, size};
    use std::cell::Cell;
    use std::rc::Rc;

    struct Probe {
        menu: bool,
        closed: Rc<Cell<u32>>,
    }

    impl Render for Probe {
        fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            watch_frame(window);
            let closed = self.closed.clone();
            let dismiss: CloseHandler = Rc::new(move |_, _| closed.set(closed.get() + 1));
            div()
                .size_full()
                .when_some(self.menu.then_some(dismiss), |root, dismiss| {
                    root.child(
                        div()
                            .absolute()
                            .left(px(40.))
                            .top(px(30.))
                            .w(px(120.))
                            .h(px(80.))
                            .child(dismissed_occluder(dismiss)),
                    )
                })
        }
    }

    #[gpui_kit::test]
    fn a_frame_tells_where_its_overlays_are_and_a_press_beside_closes_them(
        cx: &mut TestAppContext,
    ) {
        let closed = Rc::new(Cell::new(0));
        let probe = closed.clone();
        let (view, cx) = cx.add_window_view(|_, _| Probe {
            menu: true,
            closed: probe,
        });
        cx.run_until_parked();
        let shown = cx.update(|window, _| finish_frame(window));
        assert_eq!(
            shown,
            vec![Bounds::new(
                point(px(40.), px(30.)),
                size(px(120.), px(80.))
            )]
        );
        assert!(cx.update(press_outside));
        assert_eq!(closed.get(), 1);

        // The next frame has no menu: nothing is drawn over the window.
        view.update(cx, |view, cx| {
            view.menu = false;
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.update(|window, _| finish_frame(window)).is_empty());
        assert!(!cx.update(press_outside));
        cx.update(|window, _| forget(window));
    }

    #[gpui_kit::test]
    fn nothing_is_recorded_while_nobody_asks(cx: &mut TestAppContext) {
        struct Unwatched;
        impl Render for Unwatched {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().child(occluder())
            }
        }
        let (_, cx) = cx.add_window_view(|_, _| Unwatched);
        cx.run_until_parked();
        assert!(cx.update(|window, _| finish_frame(window)).is_empty());
    }
}
