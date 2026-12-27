//! Keyboard focus for the kit's controls.
//!
//! Every control (buttons, icon buttons, checkboxes, radios, switches,
//! sliders, tabs, toggle buttons, select fields, sort labels) is a tab
//! stop, so Tab and Shift+Tab walk them in paint order: in a window with the
//! component library's root (settings, SFTP) or with [`tab_order`] on its
//! root (the main window), and inside any dialog, whose
//! [`super::dialog::modal`] keeps the walk within it (MUI's `FocusTrap`).
//! Enter and Space press the focused control (GPUI turns them into a click).
//!
//! MUI marks keyboard focus with the focus ripple (`TouchRipple`
//! `pulsate`): the control's ink at 0.3 over its shape, shown only for
//! keyboard focus (`:focus-visible`). It is drawn here without the slow
//! 0.92 ↔ 1 pulse. Buttons keep the focus where it was when pressed with the
//! pointer (they did before keyboard focus existed); form controls take it,
//! as Chrome gives a clicked checkbox the focus.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use gpui_kit::{
    AnyElement, AnyWindowHandle, App, Bounds, Context, Div, Element, ElementId, FocusHandle,
    Global, GlobalElementId, Hsla, InspectorElementId, InteractiveElement, IntoElement, KeyBinding,
    LayoutId, MouseButton, NoAction, Pixels, RenderOnce, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Subscription, WeakFocusHandle, Window,
};

use crate::color::{alpha, over};

/// The focus ripple's opacity (`.MuiTouchRipple-ripplePulsate`).
pub const RIPPLE_OPACITY: f32 = 0.3;

/// The focus ripple of a control inked `ink`, over its resting `background`
/// (a contained button's fill), as one color.
pub fn ripple(ink: Hsla, background: Option<Hsla>) -> Hsla {
    let ripple = alpha(ink, RIPPLE_OPACITY);
    match background {
        Some(background) => over(ripple, background),
        None => ripple,
    }
}

/// The tab stop a control keeps between frames, keyed by its id (for controls
/// that style a part of themselves by focus, which `focus_visible` cannot).
pub fn keyed_focus(id: &ElementId, window: &mut Window, cx: &mut App) -> FocusHandle {
    window
        .use_keyed_state(
            ElementId::NamedChild(std::sync::Arc::new(id.clone()), "focus".into()),
            cx,
            |_, cx| cx.focus_handle().tab_stop(true),
        )
        .read(cx)
        .clone()
}

/// The bodies of the windows ([`keys_fall_back_to`]).
#[derive(Default)]
struct Bodies(HashMap<AnyWindowHandle, WeakFocusHandle>);

impl Global for Bodies {}

/// `body` is the body of the window: it takes the keys when what had them is no longer
/// drawn (its tab went behind another, its panel was put away), as the body of a page does,
/// so that the window goes on hearing its shortcuts. Keep the subscription for as long as
/// the window is there.
///
/// A menu or a dialog of the kit that closes still gives the keys back to what had them
/// before it opened: the frame that no longer draws it is the one in which the body takes
/// them, and the layer has its turn after that frame. Keys the body has are with nobody
/// for it ([`return_keys`]).
pub fn keys_fall_back_to<V: 'static>(
    body: &FocusHandle,
    window: &mut Window,
    cx: &mut Context<V>,
) -> Subscription {
    let bodies = cx.default_global::<Bodies>();
    bodies.0.retain(|_, body| body.upgrade().is_some());
    bodies.0.insert(window.window_handle(), body.downgrade());
    let body = body.clone();
    cx.on_focus_lost(window, move |_, window, cx| window.focus(&body, cx))
}

/// The body of `window`, where it has one.
fn body_of(window: &Window, cx: &App) -> Option<FocusHandle> {
    cx.try_global::<Bodies>()?
        .0
        .get(&window.window_handle())?
        .upgrade()
}

/// A layer that took the keys when it opened (a menu, a dialog) is gone: give them back to
/// `previous`, which had them before, unless something else took them meanwhile or
/// `previous` is no longer drawn either. They are with nobody while nothing has them, while
/// a place of the layer itself still has them (`own`), and while the body of the window
/// has them, which took them because the layer is no longer drawn.
pub(crate) fn return_keys(
    previous: &FocusHandle,
    own: impl Fn(&FocusHandle) -> bool,
    window: &mut Window,
    cx: &mut App,
) {
    let stranded = match window.focused(cx) {
        None => true,
        Some(focused) => own(&focused) || body_of(window, cx).as_ref() == Some(&focused),
    };
    // What had the keys may be gone as well: they stay with the body then.
    if stranded && is_drawn(previous, window, cx) {
        window.focus(previous, cx);
    }
}

/// The places of the keyboard on controls that are not drawn all the time, kept by whoever
/// draws them.
///
/// A control keeps where the keyboard is on it only from one frame to the next: once it is
/// not drawn for a frame (its tab went behind another) it comes back as a new place, and
/// what had the keyboard on it cannot be given it back. A page keeps its elements while they
/// are hidden (`lastFocused` of the client's `tab-focus.ts` gives the keyboard back to
/// a button). With a place from here, handed to the control (`focus_handle` of an icon
/// button, a checkbox, a sort label), the control is the same place whenever it is drawn.
///
/// The owner says when it starts a frame ([`KeptStops::start_frame`]) and asks for the
/// place of each control it draws ([`KeptStops::stop`]); [`KeptStops::drawn`] then tells
/// whether a place was drawn in the owner's last frame, as something that can be pressed.
#[derive(Default)]
pub struct KeptStops {
    stops: RefCell<HashMap<SharedString, FocusHandle>>,
    drawn: RefCell<HashSet<SharedString>>,
}

impl KeptStops {
    /// The owner draws anew: nothing is drawn yet.
    pub fn start_frame(&self) {
        self.drawn.borrow_mut().clear();
    }

    /// The place of the control `id`, which is drawn in this frame; `enabled` says whether
    /// it can be pressed (a disabled control is no place for the keyboard).
    pub fn stop(&self, id: impl Into<SharedString>, enabled: bool, cx: &mut App) -> FocusHandle {
        let id = id.into();
        if enabled {
            self.drawn.borrow_mut().insert(id.clone());
        }
        self.stops
            .borrow_mut()
            .entry(id)
            .or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone()
    }

    /// The control whose place has the keyboard.
    pub fn focused(&self, window: &Window) -> Option<SharedString> {
        self.stops
            .borrow()
            .iter()
            .find(|(_, stop)| stop.is_focused(window))
            .map(|(id, _)| id.clone())
    }

    /// Whether `focus` is the place of a control the owner's last frame drew and that can
    /// be pressed.
    pub fn drawn(&self, focus: &FocusHandle) -> bool {
        let drawn = self.drawn.borrow();
        self.stops
            .borrow()
            .iter()
            .any(|(id, stop)| stop == focus && drawn.contains(id))
    }
}

/// The control has the keyboard focus and got it from the keyboard (`:focus-visible`).
pub fn focus_visible(focus: &FocusHandle, window: &Window) -> bool {
    focus.is_focused(window) && window.last_input_was_keyboard()
}

/// Controls as tab stops.
pub trait TabStop: StatefulInteractiveElement + Sized {
    /// A tab stop whose keyboard focus shows `ripple` as its background. With
    /// `keep_focus` a press with the pointer leaves the focus where it was.
    fn tab_stop_with_ripple(self, ripple: Hsla, keep_focus: bool) -> Self {
        let this = self
            .tab_stop(true)
            .focusable()
            .focus_visible(move |s| s.bg(ripple));
        if keep_focus {
            this.on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
        } else {
            this
        }
    }
}

impl<T: StatefulInteractiveElement> TabStop for T {}

/// Whether a press of `button` on a button of a bar leaves the keyboard
/// where it is (`keepFocusOnPress` of `components/keep-focus.ts`). What is
/// typed next still goes to the terminal, and a menu or dialog the press
/// opens gives the focus back to it. A button that can be dragged needs the
/// press of the main button. The middle one is never held back: on Linux a
/// middle click pastes the selected text into whatever has the keyboard,
/// wherever the click is.
pub fn keeps_focus_on_press(button: gpui_kit::MouseButton, draggable: bool) -> bool {
    match button {
        gpui_kit::MouseButton::Middle => false,
        gpui_kit::MouseButton::Right => true,
        _ => !draggable,
    }
}

/// Focus keeping for a bar of buttons and for single controls.
///
/// GPUI gives a pressed element that can have the focus the keyboard, and
/// failing that the nearest such element around it; these hold that back. On
/// a bar they cover everything in it that takes no focus by itself (the
/// kit's buttons already leave the focus where it is when pressed).
pub trait KeepFocus: gpui_kit::InteractiveElement + Sized {
    /// `onMouseDown={keepFocusOnPress}`: a press of the main or the secondary
    /// button leaves the keyboard where it is.
    fn keep_focus_on_press(self) -> Self {
        self.on_mouse_down(gpui_kit::MouseButton::Left, |_, window, _| {
            window.prevent_default()
        })
        .on_mouse_down(gpui_kit::MouseButton::Right, |_, window, _| {
            window.prevent_default()
        })
    }

    /// [`keep_focus_on_press`](Self::keep_focus_on_press) for something that
    /// can be dragged: only the secondary button is held back.
    fn keep_focus_on_secondary_press(self) -> Self {
        self.on_mouse_down(gpui_kit::MouseButton::Right, |_, window, _| {
            window.prevent_default()
        })
    }

    /// `claimMiddleClick`, for both the press and the release of something a
    /// middle click acts on: neither goes on to what is around it, so that on
    /// Linux the release pastes no selected text into the terminal that has
    /// the keyboard.
    fn claim_middle_click(self) -> Self {
        self.on_mouse_down(gpui_kit::MouseButton::Middle, |_, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
        })
        .on_mouse_up(gpui_kit::MouseButton::Middle, |_, _, cx| {
            cx.stop_propagation()
        })
    }
}

impl<E: gpui_kit::InteractiveElement + Sized> KeepFocus for E {}

/// The key context of a focus trap (an open modal): Tab and Shift+Tab walk its controls.
pub const TRAP_KEY_CONTEXT: &str = "MuxusFocusTrap";

gpui_kit::actions!(muxus_focus, [FocusNext, FocusPrevious, Drawn]);

/// Set once [`init`] listens for [`Drawn`].
struct AsksWhatIsDrawn;

impl Global for AsksWhatIsDrawn {}

thread_local! {
    /// [`Drawn`] arrived ([`is_drawn`]).
    static DRAWN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether `focus` is a place of the frame the window drew last. What is not drawn gets
/// no key, and GPUI tells of keys lost only once, in the frame that first lacks what had
/// them: keys given to a place that is not drawn stay lost.
///
/// GPUI does not say which places a frame holds, but an action sent to a place reaches the
/// application's listeners only by way of that frame ([`FocusHandle::dispatch_action`]).
pub fn is_drawn(focus: &FocusHandle, window: &mut Window, cx: &mut App) -> bool {
    if !cx.has_global::<AsksWhatIsDrawn>() {
        return true;
    }
    DRAWN.set(false);
    focus.dispatch_action(&Drawn, window, cx);
    DRAWN.replace(false)
}

/// How many tab stops a Tab press passes at most looking for the next one
/// inside the trap (the window's others come first when it wraps around).
const MAX_TAB_STEPS: usize = 1024;

/// The key context of a window whose root walks its tab stops with Tab and
/// Shift+Tab ([`tab_order`]), as a browser page does.
pub const WINDOW_KEY_CONTEXT: &str = "MuxusWindow";

/// Bind Tab and Shift+Tab inside focus traps and windows with a tab order.
/// A terminal keeps both: Tab completes in the shell there, as in xterm.js.
pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("tab", FocusNext, Some(TRAP_KEY_CONTEXT)),
        KeyBinding::new("shift-tab", FocusPrevious, Some(TRAP_KEY_CONTEXT)),
        KeyBinding::new("tab", FocusNext, Some(WINDOW_KEY_CONTEXT)),
        KeyBinding::new("shift-tab", FocusPrevious, Some(WINDOW_KEY_CONTEXT)),
        KeyBinding::new("tab", NoAction, Some(crate::TERMINAL_KEY_CONTEXT)),
        KeyBinding::new("shift-tab", NoAction, Some(crate::TERMINAL_KEY_CONTEXT)),
    ]);
    // The answer to [`is_drawn`]. It is no deed of anyone: it counts as not handled.
    if !cx.has_global::<AsksWhatIsDrawn>() {
        cx.on_action(|_: &Drawn, cx| {
            DRAWN.set(true);
            cx.propagate();
        });
        cx.set_global(AsksWhatIsDrawn);
    }
}

/// A window root whose tab stops Tab and Shift+Tab walk in paint order,
/// wrapping at the ends (the browser's sequential focus navigation). Views
/// that need Tab themselves unbind it in their key context (a terminal does,
/// see [`init`]); dialogs keep the walk inside themselves ([`FocusTrap`]).
pub fn tab_order<E: InteractiveElement>(element: E) -> E {
    element
        .key_context(WINDOW_KEY_CONTEXT)
        .on_action(|_: &FocusNext, window, cx| window.focus_next(cx))
        .on_action(|_: &FocusPrevious, window, cx| window.focus_prev(cx))
}

/// `child` with its tab stops at `place` among the parts of a window, wherever it is
/// painted: Tab walks a page in the order of its document, and a part drawn over the others
/// (so painted after them) may come before them there. The parts are walked by ascending
/// `place`, each in its own paint order; give every part of the window a negative one, and
/// what is painted without one (menus, dialogs, notices: the end of a page's body) comes
/// after them all. What a part defers (a list that opens over the window) is painted
/// outside it and is walked with those.
///
/// The box is the child's: it is laid out as if it stood there alone, and nothing of it
/// takes the keyboard that did not before.
pub fn tab_region(place: isize, child: impl IntoElement) -> TabRegion {
    TabRegion {
        place,
        child: child.into_any_element(),
    }
}

/// See [`tab_region`].
pub struct TabRegion {
    place: isize,
    child: AnyElement,
}

impl Element for TabRegion {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        // Tab stops are noted as they are painted.
        window.with_tab_group(Some(self.place), |window| self.child.paint(window, cx));
    }
}

/// MUI's `FocusTrap` around a modal's paper: when it opens, the focus moves
/// into it unless something in it took the focus already; Tab and Shift+Tab
/// cycle through its controls only; when it closes, the focus goes back to
/// where it was before, unless the owner moved it elsewhere meanwhile.
///
/// `element` is the paper's container itself (no wrapper is added, so the
/// layout stays as it was); `key` names the trap's state among its siblings.
#[derive(IntoElement)]
pub struct FocusTrap {
    key: ElementId,
    element: Stateful<Div>,
}

impl FocusTrap {
    pub fn new(key: impl Into<ElementId>, element: Stateful<Div>) -> Self {
        Self {
            key: key.into(),
            element,
        }
    }
}

/// A trap's bookkeeping between frames.
struct TrapState {
    /// The trap's own focus (not a tab stop): what has the keyboard when
    /// none of its controls does.
    container: FocusHandle,
    /// What had the keyboard before the trap opened.
    previous: Option<FocusHandle>,
    /// What had the keyboard inside the trap last frame.
    inside: Option<FocusHandle>,
}

impl TrapState {
    fn new(window: &mut Window, cx: &mut gpui_kit::Context<Self>) -> Self {
        let container = cx.focus_handle();
        // A dialog opened from a menu item goes back to what had the keyboard
        // before the menu, which is gone by the time the dialog closes.
        let previous =
            crate::widgets::menu_keyboard::focus_before_menus(window.focused(cx), window);
        let this = cx.weak_entity();
        let enter = container.clone();
        window.on_next_frame(move |window, cx| {
            if enter.contains_focused(window, cx) {
                // The dialog focused a field of its own as it opened: what had the
                // focus before is that field, not something to go back to.
                let _ = this.update(cx, |this, _| this.previous = None);
            } else {
                window.focus(&enter, cx);
            }
        });
        let handle = window.window_handle();
        cx.on_release(move |this: &mut TrapState, cx| {
            let container = this.container.clone();
            let inside = this.inside.take();
            let Some(previous) = this.previous.take() else {
                return;
            };
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, window, cx| {
                    let own = |focused: &FocusHandle| {
                        *focused == container || Some(focused) == inside.as_ref()
                    };
                    return_keys(&previous, own, window, cx);
                });
            });
        })
        .detach();
        Self {
            container,
            previous,
            inside: None,
        }
    }
}

/// Move the focus to the next (or previous) tab stop inside `container`,
/// wrapping around within it.
fn cycle(container: &FocusHandle, forward: bool, window: &mut Window, cx: &mut App) {
    let start = window.focused(cx);
    for _ in 0..MAX_TAB_STEPS {
        if forward {
            window.focus_next(cx);
        } else {
            window.focus_prev(cx);
        }
        let Some(now) = window.focused(cx) else {
            break;
        };
        if now != *container && container.contains_focused(window, cx) {
            return;
        }
        if Some(&now) == start.as_ref() {
            break;
        }
    }
    // Nothing to tab to inside: the focus stays.
    window.focus(start.as_ref().unwrap_or(container), cx);
}

impl RenderOnce for FocusTrap {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(self.key, cx, TrapState::new);
        let container = state.read(cx).container.clone();
        if container.contains_focused(window, cx) {
            let inside = window.focused(cx);
            state.update(cx, |state, _| state.inside = inside);
        }
        let (next, previous) = (container.clone(), container.clone());
        self.element
            .key_context(TRAP_KEY_CONTEXT)
            .track_focus(&container)
            .on_action(move |_: &FocusNext, window, cx| cycle(&next, true, window, cx))
            .on_action(move |_: &FocusPrevious, window, cx| cycle(&previous, false, window, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::MouseButton;

    #[test]
    fn a_press_on_a_bars_button_leaves_the_keyboard_where_it_is() {
        assert!(keeps_focus_on_press(MouseButton::Left, false));
        assert!(keeps_focus_on_press(MouseButton::Right, false));
        // A button that can be dragged needs the press of the main button.
        assert!(!keeps_focus_on_press(MouseButton::Left, true));
        assert!(keeps_focus_on_press(MouseButton::Right, true));
        // The middle one is not held back.
        assert!(!keeps_focus_on_press(MouseButton::Middle, false));
        assert!(!keeps_focus_on_press(MouseButton::Middle, true));
    }
}
