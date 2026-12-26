//! `components/PanelResizeHandle.tsx`: the grip on the edge of a side panel.
//!
//! An 8px strip over the panel's edge (inside the panel's gutter when it must
//! not take drops meant for what is beside it) with the column-resize
//! pointer and a 3px line in the primary color while the pointer is on it, it
//! is dragged or it has the keyboard. Dragging reports the width as it
//! changes and once more when the button is released; the arrow keys move
//! the edge by 20px, and Home or a double click go back to the default.

use std::rc::Rc;
use std::sync::Arc;

use crate::zoom::{px, unzoom};
use gpui_kit::{
    App, CursorStyle, DispatchPhase, ElementId, InteractiveElement, IntoElement, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, RenderOnce,
    SharedString, Styled, Window, canvas, div,
};

use crate::theme::ActiveTheme;
use crate::widgets::focus::{focus_visible, keyed_focus};

/// The strip that takes the pointer, and the line drawn in its middle.
pub const HANDLE_WIDTH: f32 = 8.;
pub const LINE_WIDTH: f32 = 3.;
/// How far an arrow key moves the edge.
pub const KEYBOARD_STEP: f32 = 20.;

/// The edge of the panel the grip is on: the one that faces the panes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelEdge {
    Left,
    Right,
}

impl PanelEdge {
    /// Which way the pointer widens the panel: to the right on its right edge.
    fn direction(self) -> f32 {
        match self {
            PanelEdge::Right => 1.,
            PanelEdge::Left => -1.,
        }
    }
}

/// The panel's width after the pointer moved `pointer_delta` px to the right
/// since the drag began at `start_width`.
pub fn dragged_width(start_width: f32, pointer_delta: f32, edge: PanelEdge) -> f32 {
    start_width + pointer_delta * edge.direction()
}

/// The width a key on the grip asks for: the arrows move the edge by 20px,
/// Home goes back to the default. `None` for any other key.
pub fn keyboard_width(key: &str, width: f32, default_width: f32, edge: PanelEdge) -> Option<f32> {
    match key {
        "left" => Some(width - KEYBOARD_STEP * edge.direction()),
        "right" => Some(width + KEYBOARD_STEP * edge.direction()),
        "home" => Some(default_width),
        _ => None,
    }
}

type WidthHandler = Rc<dyn Fn(f32, &mut Window, &mut App)>;

/// A drag of the grip: where the pointer and the panel's width started, and
/// the width the pointer asks for now.
struct Drag {
    start_x: f32,
    start_width: f32,
    pending: f32,
}

#[derive(Default)]
struct HandleState {
    drag: Option<Drag>,
}

/// The grip. Put it into the panel as an absolutely placed child (the panel
/// is its containing block). Widths are in CSS pixels.
#[derive(IntoElement)]
pub struct PanelResizeHandle {
    id: ElementId,
    edge: PanelEdge,
    inside: bool,
    width: f32,
    default_width: f32,
    clamp: Rc<dyn Fn(f32) -> f32>,
    on_drag: Option<WidthHandler>,
    on_change: Option<WidthHandler>,
}

impl PanelResizeHandle {
    /// The grip on `edge` of a panel that is `width` px wide now and
    /// `default_width` px by default.
    pub fn new(id: impl Into<ElementId>, edge: PanelEdge, width: f32, default_width: f32) -> Self {
        Self {
            id: id.into(),
            edge,
            inside: false,
            width,
            default_width,
            clamp: Rc::new(|width| width),
            on_drag: None,
            on_change: None,
        }
    }

    /// Keep the strip in the panel's gutter instead of across its edge, so
    /// that it cannot take what is dropped beside the panel.
    pub fn inside(mut self, inside: bool) -> Self {
        self.inside = inside;
        self
    }

    /// The limits of the width (`clampWidth` for the container the owner knows).
    pub fn clamp(mut self, clamp: impl Fn(f32) -> f32 + 'static) -> Self {
        self.clamp = Rc::new(clamp);
        self
    }

    /// The width while the grip is dragged, to draw the panel at; not to be saved.
    pub fn on_drag(mut self, handler: impl Fn(f32, &mut Window, &mut App) + 'static) -> Self {
        self.on_drag = Some(Rc::new(handler));
        self
    }

    /// The width to keep: when the button is released, on an arrow key, Home
    /// or a double click.
    pub fn on_change(mut self, handler: impl Fn(f32, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for PanelResizeHandle {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state_id = ElementId::NamedChild(Arc::new(self.id.clone()), "resize".into());
        let state = window.use_keyed_state(state_id, cx, |_, _| HandleState::default());
        let dragging = state.read(cx).drag.is_some();
        // An `<hr tabIndex=0>`: with the keyboard on it, the arrows resize the panel.
        let focus = keyed_focus(&self.id, window, cx);
        let keyboard = focus_visible(&focus, window);
        let group: SharedString = format!("panel-resize-{:?}", self.id).into();
        let primary = cx.theme().palette.primary.main;
        let (edge, width, default_width) = (self.edge, self.width, self.default_width);

        let line = div()
            .absolute()
            .top_0()
            .bottom_0()
            .left(px((HANDLE_WIDTH - LINE_WIDTH) / 2.))
            .w(px(LINE_WIDTH))
            .bg(primary);
        // Shown under the pointer, while dragged and with the keyboard (`:focus-visible`).
        let line = if dragging || keyboard {
            line
        } else {
            line.invisible().group_hover(group.clone(), |s| s.visible())
        };

        let (key_clamp, key_change) = (self.clamp.clone(), self.on_change.clone());
        let (press_state, press_clamp, press_change, press_focus) = (
            state.clone(),
            self.clamp.clone(),
            self.on_change.clone(),
            focus.clone(),
        );
        let (move_state, move_clamp, move_drag) =
            (state.clone(), self.clamp.clone(), self.on_drag.clone());
        let (up_state, up_change) = (state.clone(), self.on_change.clone());

        let grip = div()
            .id(self.id)
            .track_focus(&focus)
            .group(group)
            .absolute()
            .top_0()
            .bottom_0()
            .w(px(HANDLE_WIDTH))
            .cursor(CursorStyle::ResizeLeftRight)
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                let modifiers = event.keystroke.modifiers;
                if modifiers.control || modifiers.alt || modifiers.platform {
                    return;
                }
                let Some(next) = keyboard_width(&event.keystroke.key, width, default_width, edge)
                else {
                    return;
                };
                cx.stop_propagation();
                if let Some(change) = &key_change {
                    change(key_clamp(next), window, cx);
                }
            })
            .on_mouse_down(
                MouseButton::Left,
                move |event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    window.focus(&press_focus, cx);
                    let reset = event.click_count == 2;
                    press_state.update(cx, |state, cx| {
                        state.drag = (!reset).then(|| Drag {
                            start_x: unzoom(event.position.x),
                            start_width: width,
                            pending: width,
                        });
                        cx.notify();
                    });
                    if reset && let Some(change) = &press_change {
                        change(press_clamp(default_width), window, cx);
                    }
                },
            )
            .child(line)
            .child(
                // The pointer leaves the strip as it drags: the window's own
                // moves and release finish what a press here began.
                canvas(
                    |_, _, _| (),
                    move |_, _, window, _| {
                        if !dragging {
                            return;
                        }
                        window.set_window_cursor_style(CursorStyle::ResizeLeftRight);
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                            if phase != DispatchPhase::Capture {
                                return;
                            }
                            let held = event.pressed_button == Some(MouseButton::Left);
                            let next = move_state.update(cx, |state, cx| {
                                let drag = state.drag.as_mut()?;
                                if !held {
                                    // Released where the window did not see it: as it was.
                                    let back = drag.start_width;
                                    state.drag = None;
                                    cx.notify();
                                    return Some(back);
                                }
                                let delta = unzoom(event.position.x) - drag.start_x;
                                drag.pending =
                                    move_clamp(dragged_width(drag.start_width, delta, edge));
                                Some(drag.pending)
                            });
                            if let (Some(next), Some(drag)) = (next, &move_drag) {
                                drag(next, window, cx);
                            }
                        });
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                            if phase != DispatchPhase::Capture || event.button != MouseButton::Left
                            {
                                return;
                            }
                            let kept = up_state.update(cx, |state, cx| {
                                cx.notify();
                                state.drag.take().map(|drag| drag.pending)
                            });
                            if let (Some(width), Some(change)) = (kept, &up_change) {
                                change(width, window, cx);
                            }
                        });
                    },
                )
                .absolute()
                .size_0(),
            );
        match (self.edge, self.inside) {
            (PanelEdge::Left, false) => grip.left(px(-HANDLE_WIDTH / 2.)),
            (PanelEdge::Left, true) => grip.left_0(),
            (PanelEdge::Right, false) => grip.right(px(-HANDLE_WIDTH / 2.)),
            (PanelEdge::Right, true) => grip.right_0(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pointer_widens_a_panel_toward_the_panes() {
        // A panel on the left has its grip on its right edge.
        assert_eq!(dragged_width(300., 40., PanelEdge::Right), 340.);
        assert_eq!(dragged_width(300., -40., PanelEdge::Right), 260.);
        // A panel on the right has it on its left edge.
        assert_eq!(dragged_width(300., 40., PanelEdge::Left), 260.);
        assert_eq!(dragged_width(300., -40., PanelEdge::Left), 340.);
    }

    #[test]
    fn arrows_move_the_edge_by_20px_and_home_goes_back_to_the_default() {
        assert_eq!(
            keyboard_width("right", 300., 288., PanelEdge::Right),
            Some(320.)
        );
        assert_eq!(
            keyboard_width("left", 300., 288., PanelEdge::Right),
            Some(280.)
        );
        assert_eq!(
            keyboard_width("right", 300., 288., PanelEdge::Left),
            Some(280.)
        );
        assert_eq!(
            keyboard_width("left", 300., 288., PanelEdge::Left),
            Some(320.)
        );
        assert_eq!(
            keyboard_width("home", 412., 288., PanelEdge::Left),
            Some(288.)
        );
        assert_eq!(keyboard_width("up", 300., 288., PanelEdge::Right), None);
    }
}
