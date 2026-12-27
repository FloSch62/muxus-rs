//! `Submenu` of `NestedMenu.tsx`: one level of commands off a row of a menu.
//!
//! The row opens its list beside it: 160 ms after the pointer came to rest on
//! it, or at once on a click, Enter or the Right arrow, which also move the
//! keyboard into the list (on hover the focus stays on the row). The list
//! closes 240 ms after the pointer left both the row and the list, which
//! gives it time to cross the gap between them, also on a diagonal; on Escape
//! or the Left arrow from the list or from the row; and as soon as the
//! keyboard moves to another row. Tab closes the whole menu.
//!
//! The list opens on the side of the row with more room, 8px from the row and
//! 6px above it, so that its first row is level with the row it came from, and
//! stays 8px inside the window.

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use crate::zoom::px;
use gpui_kit::{
    Anchor, AnyElement, App, Bounds, Context, Edges, ElementId, FocusHandle, InteractiveElement,
    IntoElement, MouseButton, ParentElement, Pixels, Point, RenderOnce, SharedString,
    StatefulInteractiveElement, Styled, Task, Window, anchored, deferred, div, point,
};

use crate::theme::ActiveTheme;
use crate::widgets::menu::{self, MENU_LAYER, MenuItem};
use crate::widgets::menu_keyboard::{MenuScope, Registry, TypeAhead, list_key_down};
use crate::widgets::tooltip::{AnchorBounds, bounds_probe};

/// How long the pointer rests on the row before its list opens.
pub const OPEN_DELAY: Duration = Duration::from_millis(160);
/// How long the list stays after the pointer left it and its row.
pub const CLOSE_DELAY: Duration = Duration::from_millis(240);
/// The least width of a submenu's list (`MenuPaper`).
pub const MIN_WIDTH: f32 = 216.;
/// Popper's `offset: [-6, 8]`: along the row's edge and away from it.
const SKID: f32 = -6.;
const DISTANCE: f32 = 8.;
/// How far the list stays from the window's edges.
const WINDOW_MARGIN: f32 = 8.;

/// What opened the list: the pointer leaves the focus on the row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OpenBy {
    Hover,
    Focus,
}

/// What a key pressed on the row does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowKey {
    /// Open the list and move into it; the menu does not see the key.
    Show,
    /// Close the list; `stop` keeps the key from the menu (Escape would close it).
    Dismiss { stop: bool },
    /// Not the row's key.
    Pass,
}

/// The row's keys: Right opens; with the list open, Escape and Left close it,
/// Enter and Space press the row, and any other key closes the list and goes
/// on to the menu (an arrow then moves to the next row).
pub fn row_key(key: &str, open: bool) -> RowKey {
    match key {
        "right" => RowKey::Show,
        "escape" | "left" if open => RowKey::Dismiss { stop: true },
        "enter" | "space" => RowKey::Pass,
        _ if open => RowKey::Dismiss { stop: false },
        _ => RowKey::Pass,
    }
}

/// Whether the list opens to the right of its row: on the side with more
/// room, which is the right one while the row's middle is in the left half of
/// the window (the list's own width weighs the same on both sides). With as
/// much room on either side it is the right one, the first of the two
/// placements the client allows (`auto-start` among `right-start` and
/// `left-start`).
pub fn opens_right(row: Bounds<Pixels>, window_width: Pixels) -> bool {
    row.left() + row.right() <= window_width
}

/// The corner of the list that is placed, and where: its top `lift` above
/// the row's (6px), its near edge `gap` from the row (8px).
pub fn flyout_position(
    row: Bounds<Pixels>,
    window_width: Pixels,
    gap: Pixels,
    lift: Pixels,
) -> (Anchor, Point<Pixels>) {
    let top = row.top() - lift;
    if opens_right(row, window_width) {
        (Anchor::TopLeft, point(row.right() + gap, top))
    } else {
        (Anchor::TopRight, point(row.left() - gap, top))
    }
}

/// One submenu between frames: whether it is open, the timer that opens or
/// closes it, and its list's items.
pub(crate) struct SubmenuState {
    open: Option<OpenBy>,
    timer: Option<Task<()>>,
    registry: Rc<Registry>,
    type_ahead: TypeAhead,
    row: AnchorBounds,
    /// The keyboard moves into the list once it is laid out.
    enter_list: bool,
    /// The pointer is on the list. One move can take it there from the row, and the row
    /// hears that it was left after the list heard that it was entered.
    over_list: bool,
}

impl SubmenuState {
    fn new() -> Self {
        Self {
            open: None,
            timer: None,
            registry: Rc::new(Registry::default()),
            type_ahead: TypeAhead::new(),
            row: AnchorBounds::default(),
            enter_list: false,
            over_list: false,
        }
    }

    fn show(&mut self, cx: &mut Context<Self>) {
        self.timer = None;
        self.open = Some(OpenBy::Focus);
        self.enter_list = true;
        cx.notify();
    }

    fn close(&mut self) {
        self.timer = None;
        self.open = None;
        self.enter_list = false;
        self.over_list = false;
    }

    /// Close the list and put the keyboard back on its row.
    fn dismiss(&mut self, row: Option<&FocusHandle>, window: &mut Window, cx: &mut Context<Self>) {
        self.close();
        if let Some(row) = row {
            window.focus(row, cx);
        }
        cx.notify();
    }

    fn pointer_on_row(
        &mut self,
        row: Option<FocusHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.timer = None;
        if self.open.is_some() {
            return;
        }
        self.timer = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(OPEN_DELAY).await;
            let _ = this.update_in(cx, |state, window, cx| {
                if let Some(row) = &row {
                    window.focus(row, cx);
                }
                state.open = Some(OpenBy::Hover);
                cx.notify();
            });
        }));
    }

    /// The pointer left the row: for the list, unless that is where it went.
    fn pointer_left_row(
        &mut self,
        row: Option<FocusHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.over_list {
            return;
        }
        self.pointer_left(row, window, cx);
    }

    fn pointer_left(
        &mut self,
        row: Option<FocusHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.timer = None;
        if self.open.is_none() {
            return;
        }
        self.timer = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(CLOSE_DELAY).await;
            let _ = this.update_in(cx, |state, window, cx| {
                state.dismiss(row.as_ref(), window, cx);
            });
        }));
    }
}

/// A row of a menu that opens a list of further rows beside it. Its children
/// are the rows of that list: [`MenuItem`]s, dividers, further submenus.
#[derive(IntoElement)]
pub struct Submenu {
    id: ElementId,
    label: SharedString,
    icon: Option<SharedString>,
    leading: Option<AnyElement>,
    disabled: bool,
    children: Vec<AnyElement>,
}

impl Submenu {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            icon: None,
            leading: None,
            disabled: false,
            children: Vec::new(),
        }
    }

    pub fn icon(mut self, icon: impl Into<SharedString>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    /// Custom content in the row's icon column.
    pub fn leading(mut self, element: impl IntoElement) -> Self {
        self.leading = Some(element.into_any_element());
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn child(mut self, child: impl IntoElement) -> Self {
        self.children.push(child.into_any_element());
        self
    }

    pub fn children(mut self, children: impl IntoIterator<Item = impl IntoElement>) -> Self {
        self.children
            .extend(children.into_iter().map(IntoElement::into_any_element));
        self
    }
}

impl RenderOnce for Submenu {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let child_id =
            |name: &'static str| ElementId::NamedChild(Arc::new(self.id.clone()), name.into());
        let state = window.use_keyed_state(child_id("submenu"), cx, |_, _| SubmenuState::new());
        let (mut open, enter_list, registry, row_bounds) = {
            let state = state.read(cx);
            (
                state.open.filter(|_| !self.disabled),
                state.enter_list,
                state.registry.clone(),
                state.row.clone(),
            )
        };

        let show = state.clone();
        // A press leaves the keyboard where it was, as on every row of a menu, and a list
        // whose row has not got the keyboard closes at once: the click gives it to the row,
        // as the pointer resting there would have.
        let show_focus = (!self.disabled)
            .then(|| crate::widgets::menu_keyboard::item_focus(&self.id, cx))
            .flatten();
        let mut row = MenuItem::new(self.id.clone(), self.label.clone())
            .disabled(self.disabled)
            .submenu()
            .on_click(move |_, window, cx| {
                if let Some(row) = &show_focus {
                    window.focus(row, cx);
                }
                show.update(cx, |state, cx| state.show(cx))
            });
        if let Some(icon) = self.icon {
            row = row.icon(icon);
        }
        if let Some(leading) = self.leading {
            row = row.leading(leading);
        }
        let focused = window.focused(cx);
        // The keyboard on another row closes the list at once: no timer is
        // left to take the focus back later.
        let row_focus = row.keyboard_focus(cx);
        if open.is_some()
            && let (Some(row_focus), Some(focused)) = (&row_focus, &focused)
            && focused != row_focus
            && !registry.holds(focused)
        {
            state.update(cx, |state, _| state.close());
            open = None;
        }
        let built = row.expanded(open.is_some()).build(window, cx);
        let row_focus = built.focus;
        let mut row = built.item.child(bounds_probe(&row_bounds));
        if !self.disabled {
            let (hover, hover_focus) = (state.clone(), row_focus.clone());
            let (keys, keys_focus) = (state.clone(), row_focus.clone());
            row = row
                .on_hover(move |hovered, window, cx| {
                    hover.update(cx, |state, cx| {
                        if *hovered {
                            state.pointer_on_row(hover_focus.clone(), window, cx);
                        } else {
                            state.pointer_left_row(hover_focus.clone(), window, cx);
                        }
                    });
                })
                .on_key_down(move |event, window, cx| {
                    let stop = keys.update(cx, |state, cx| {
                        state.timer = None;
                        match row_key(event.keystroke.key.as_str(), state.open.is_some()) {
                            RowKey::Show => {
                                state.show(cx);
                                true
                            }
                            RowKey::Dismiss { stop } => {
                                state.dismiss(keys_focus.as_ref(), window, cx);
                                stop
                            }
                            RowKey::Pass => false,
                        }
                    });
                    if stop {
                        cx.stop_propagation();
                    }
                });
        }

        // `autoFocusItem`: the first row of a list opened from the keyboard or
        // by a click, once the list is laid out and its rows are known.
        if open == Some(OpenBy::Focus) && enter_list {
            let (state, registry) = (state.clone(), registry.clone());
            window.on_next_frame(move |window, cx| {
                if let Some(first) = registry.initial() {
                    window.focus(&first, cx);
                    state.update(cx, |state, _| state.enter_list = false);
                }
            });
        }

        let flyout = open.and(row_bounds.get()).map(|bounds| {
            let viewport = window.viewport_size();
            let (corner, position) =
                flyout_position(bounds, viewport.width, px(DISTANCE), px(-SKID));
            let margin = px(WINDOW_MARGIN) - menu::unused_frame_inset(window);
            let (hover, hover_focus) = (state.clone(), row_focus.clone());
            let (keys, keys_focus) = (state.clone(), row_focus.clone());
            let theme = cx.theme();
            let list = menu::paper(theme)
                .id(child_id("submenu-list"))
                .min_w(px(MIN_WIDTH))
                .max_h(viewport.height - px(16.))
                .overflow_y_scroll()
                .children(self.children);
            deferred(
                anchored()
                    .anchor(corner)
                    .position(position)
                    .snap_to_window_with_margin(Edges::all(margin))
                    .child(
                        div()
                            .id(child_id("submenu-flyout"))
                            .occlude()
                            .child(crate::widgets::occlusion::occluder())
                            .on_hover(move |hovered, window, cx| {
                                hover.update(cx, |state, cx| {
                                    state.over_list = *hovered;
                                    if *hovered {
                                        state.timer = None;
                                    } else {
                                        state.pointer_left(hover_focus.clone(), window, cx);
                                    }
                                });
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                            .on_key_down(move |event, window, cx| {
                                let key = event.keystroke.key.as_str();
                                // Tab closes the whole menu: the menu's own key.
                                if key == "tab" {
                                    return;
                                }
                                // Only this list moves on the arrows and on typing.
                                cx.stop_propagation();
                                keys.update(cx, |state, cx| {
                                    state.timer = None;
                                    if matches!(key, "left" | "escape") {
                                        state.dismiss(keys_focus.as_ref(), window, cx);
                                        return;
                                    }
                                    let registry = state.registry.clone();
                                    list_key_down(
                                        &registry,
                                        &mut state.type_ahead,
                                        event,
                                        window,
                                        cx,
                                    );
                                });
                            })
                            .child(MenuScope::new(registry.clone(), list)),
                    ),
            )
            .with_priority(MENU_LAYER)
        });

        div()
            .flex()
            .flex_col()
            .flex_none()
            .child(row)
            .children(flyout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // Lengths as they are, whatever interface scale another test has set.
    use gpui_kit::{px, size};

    fn row(left: f32, top: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(left), px(top)), size(px(206.), px(32.)))
    }

    #[test]
    fn the_right_arrow_opens_and_escape_or_left_close_the_list() {
        assert_eq!(row_key("right", false), RowKey::Show);
        assert_eq!(row_key("right", true), RowKey::Show);
        assert_eq!(row_key("escape", true), RowKey::Dismiss { stop: true });
        assert_eq!(row_key("left", true), RowKey::Dismiss { stop: true });
        // Closed: Escape is the menu's (it closes it), Left is nobody's.
        assert_eq!(row_key("escape", false), RowKey::Pass);
        assert_eq!(row_key("left", false), RowKey::Pass);
    }

    #[test]
    fn another_key_closes_the_list_and_goes_on_to_the_menu() {
        assert_eq!(row_key("down", true), RowKey::Dismiss { stop: false });
        assert_eq!(row_key("a", true), RowKey::Dismiss { stop: false });
        assert_eq!(row_key("down", false), RowKey::Pass);
        // Enter and Space press the row, which shows the list.
        assert_eq!(row_key("enter", true), RowKey::Pass);
        assert_eq!(row_key("space", true), RowKey::Pass);
    }

    #[test]
    fn the_list_opens_on_the_side_with_more_room() {
        let window = px(1000.);
        assert!(opens_right(row(21., 100.), window));
        assert!(!opens_right(row(700., 100.), window));
        // In the very middle (397 + 603) it is the right, the first placement allowed.
        assert!(opens_right(row(397., 100.), window));
        assert!(!opens_right(row(398., 100.), window));
        // 8px from the row, 6px above it, on either side.
        let (gap, lift) = (px(DISTANCE), px(-SKID));
        assert_eq!(
            flyout_position(row(21., 100.), window, gap, lift),
            (Anchor::TopLeft, point(px(235.), px(94.)))
        );
        assert_eq!(
            flyout_position(row(700., 100.), window, gap, lift),
            (Anchor::TopRight, point(px(692.), px(94.)))
        );
    }

    #[test]
    fn the_delays_are_the_clients() {
        assert_eq!(OPEN_DELAY.as_millis(), 160);
        assert_eq!(CLOSE_DELAY.as_millis(), 240);
        assert_eq!(MIN_WIDTH, 216.);
    }
}
