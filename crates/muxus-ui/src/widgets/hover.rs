//! A layer that appears under a still pointer (a dialog opened from a button,
//! a menu) must take the hover from what it covers, as a browser re-checks
//! the hover after a layout change. GPUI decides that only on pointer motion,
//! and keeps a tooltip while the pointer stays inside its anchor's bounds:
//! the button's tooltip stayed on top of the dialog the button opened.
//! [`hover_refresh`] re-sends the pointer's position once, on the frame after
//! the layer first shows.

//!
//! [`DiscPointer`] is for a round control that lies over other controls: in a
//! browser an element with `border-radius: 50%` takes the pointer on its disc
//! only, and its corners belong to what lies beneath. GPUI's hit boxes are
//! rectangles.

use std::cell::Cell;

use gpui_kit::{
    App, Bounds, DispatchPhase, ElementId, Entity, IntoElement, MouseMoveEvent, Pixels,
    PlatformInput, Point, RenderOnce, Styled, Window, canvas, div,
};

/// Mount inside a layer (anywhere); `id` must be stable for the layer's life.
pub fn hover_refresh(id: impl Into<ElementId>) -> HoverRefresh {
    HoverRefresh { id: id.into() }
}

#[derive(IntoElement)]
pub struct HoverRefresh {
    id: ElementId,
}

impl RenderOnce for HoverRefresh {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let shown = window.use_keyed_state(self.id, cx, |_, _| Cell::new(false));
        if !shown.read(cx).replace(true) {
            window.on_next_frame(|window, cx| {
                let event = MouseMoveEvent {
                    position: window.mouse_position(),
                    pressed_button: None,
                    modifiers: window.modifiers(),
                };
                window.dispatch_event(PlatformInput::MouseMove(event), cx);
            });
        }
        div().absolute().size_0()
    }
}

/// Whether `point` is on the disc inscribed in `bounds`, its edge included.
pub fn on_disc(bounds: Bounds<Pixels>, point: Point<Pixels>) -> bool {
    let center = bounds.center();
    let radius = f32::from(bounds.size.width.min(bounds.size.height)) / 2.;
    let (dx, dy) = (f32::from(point.x - center.x), f32::from(point.y - center.y));
    dx * dx + dy * dy <= radius * radius
}

/// Whether the pointer is on the disc of a round control, kept from frame to frame: the
/// control is drawn again when the pointer crosses the disc's edge, so it can take the
/// pointer (`occlude`), show its hover and offer its tooltip on the disc alone.
#[derive(Clone)]
pub struct DiscPointer {
    on: Entity<Cell<bool>>,
}

impl DiscPointer {
    /// `id` must be stable for the control's life.
    pub fn new(id: impl Into<ElementId>, window: &mut Window, cx: &mut App) -> Self {
        Self {
            on: window.use_keyed_state(id, cx, |_, _| Cell::new(false)),
        }
    }

    /// As of the frame before this one.
    pub fn on_disc(&self, cx: &App) -> bool {
        self.on.read(cx).get()
    }

    /// Mount as the first child of the control: it fills it and watches the pointer.
    pub fn watch(&self) -> impl IntoElement + use<> {
        let (placed, moved) = (self.on.clone(), self.on.clone());
        let set = |on: &Entity<Cell<bool>>, now: bool, cx: &mut App| {
            if on.read(cx).get() != now {
                on.update(cx, |on, cx| {
                    on.set(now);
                    cx.notify();
                });
            }
        };
        canvas(
            // The control may have come to lie under a pointer that rests.
            move |bounds, window, cx| set(&placed, on_disc(bounds, window.mouse_position()), cx),
            move |bounds, _, window, cx| {
                let _ = cx;
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble {
                        set(&moved, on_disc(bounds, event.position), cx);
                    }
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{point, px, size};

    use super::*;

    #[test]
    fn a_disc_leaves_the_corners_of_its_square_to_what_lies_beneath() {
        let square = Bounds::new(point(px(10.), px(20.)), size(px(30.), px(30.)));
        assert!(on_disc(square, square.center()));
        // Where the disc touches its square.
        assert!(on_disc(square, point(px(10.), px(35.))));
        assert!(on_disc(square, point(px(25.), px(50.))));
        for corner in [
            point(px(11.), px(21.)),
            point(px(39.), px(21.)),
            point(px(11.), px(49.)),
            point(px(39.), px(49.)),
        ] {
            assert!(!on_disc(square, corner), "{corner:?}");
        }
        // 4.39px along the diagonal from a corner is where the disc begins.
        assert!(!on_disc(square, point(px(14.), px(24.))));
        assert!(on_disc(square, point(px(15.), px(25.))));
    }
}
