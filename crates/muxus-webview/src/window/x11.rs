//! A view inside the app's window under X11: who has the keyboard, and where the app draws
//! over the view. The view's window is a child of the app's, which belongs to another
//! process; the X server is asked on a connection of this module's own.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::time::Duration;

use gtk::glib::{
    self,
    translate::{ToGlibPtr, ToGlibPtrMut},
};
use gtk::prelude::*;
use x11rb::connection::Connection;
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{self, ClipOrdering, ConnectionExt as _, InputFocus, Rectangle};
use x11rb::rust_connection::RustConnection;

use crate::protocol::{PageEvent, ViewBounds};
use crate::report;
use crate::shape::{Piece, visible_pieces};

/// How often the one who has the keyboard is looked up, while a view wants it.
const KEYBOARD_WATCH: Duration = Duration::from_millis(150);

/// The view that wants the keyboard.
struct Holder {
    view: u64,
    webview: glib::WeakRef<webkit2gtk::WebView>,
    /// The window that holds the view, which hears its keys.
    window: u32,
    /// The app's window the view is a part of.
    parent: u32,
    /// Whether the view has the keyboard, as far as it was told.
    focused: bool,
}

thread_local! {
    static SERVER: Option<RustConnection> = x11rb::connect(None).ok().map(|(server, _)| server);
    /// What each view's window was last cut to.
    static SHAPES: RefCell<HashMap<u32, Option<Vec<Piece>>>> = RefCell::default();
    static KEYBOARD: RefCell<Option<Holder>> = const { RefCell::new(None) };
    static WATCHING: Cell<bool> = const { Cell::new(false) };
}

fn x_window(window: Option<gtk::gdk::Window>) -> Option<u32> {
    let window = window?.downcast::<gdkx11::X11Window>().ok()?;
    u32::try_from(window.xid()).ok()
}

/// The window of the display server that holds a view inside the app's window.
fn window_of(webview: &webkit2gtk::WebView) -> Option<u32> {
    x_window(webview.toplevel()?.window())
}

/// The window that has the keyboard.
fn focused_window() -> Option<u32> {
    SERVER.with(|server| {
        let reply = server.as_ref()?.get_input_focus().ok()?.reply().ok()?;
        Some(reply.focus)
    })
}

fn focus(window: u32) {
    SERVER.with(|server| {
        let Some(server) = server else { return };
        // The keyboard goes back to the app's window should this one go away.
        let _ = server.set_input_focus(InputFocus::PARENT, window, x11rb::CURRENT_TIME);
        let _ = server.flush();
    });
}

/// Tell GTK and the page that the view got or lost the keyboard. The display server tells
/// a window of an application, and a view inside another application's window is none.
fn tell_focus(webview: &webkit2gtk::WebView, view: u64, focused: bool) {
    if let Some(toplevel) = webview.toplevel()
        && let Some(window) = toplevel.window()
    {
        if focused {
            webview.grab_focus();
        }
        let mut event = gtk::gdk::Event::new(gtk::gdk::EventType::FocusChange);
        let raw: *mut gtk::gdk::ffi::GdkEvent = event.to_glib_none_mut().0;
        // SAFETY: an event made as a focus change is a `GdkEventFocus`, alive for as long as
        // `event` is; it takes a reference to its window, which freeing the event gives up.
        unsafe {
            let change = raw.cast::<gtk::gdk::ffi::GdkEventFocus>();
            (*change).window = window.to_glib_full();
            (*change).send_event = 1;
            (*change).in_ = i16::from(focused);
        }
        toplevel.send_focus_change(&event);
    }
    report(&PageEvent::Focused { view, focused });
}

/// Give the keyboard to the view that wants it when the app's window has it, and notice
/// when it went elsewhere. False once no view wants it.
fn settle_keyboard() -> bool {
    KEYBOARD.with(|keyboard| {
        let mut keyboard = keyboard.borrow_mut();
        let Some(holder) = keyboard.as_mut() else {
            return false;
        };
        let Some(webview) = holder.webview.upgrade() else {
            *keyboard = None;
            return false;
        };
        let now = focused_window();
        // The window manager gives the keyboard to the app's window, never to a part of it.
        if now == Some(holder.parent) {
            focus(holder.window);
        }
        let focused = now == Some(holder.window) || now == Some(holder.parent);
        if focused != holder.focused {
            holder.focused = focused;
            tell_focus(&webview, holder.view, focused);
        }
        true
    })
}

fn watch_keyboard() {
    if WATCHING.replace(true) {
        return;
    }
    glib::timeout_add_local(KEYBOARD_WATCH, || {
        if settle_keyboard() {
            glib::ControlFlow::Continue
        } else {
            WATCHING.set(false);
            glib::ControlFlow::Break
        }
    });
}

/// Keys go to the view from now on, wherever the pointer is, for as long as the app's
/// window has the keyboard.
pub(super) fn give_keyboard(webview: &webkit2gtk::WebView, view: u64, parent: u32) {
    let Some(window) = window_of(webview) else {
        return;
    };
    let previous = KEYBOARD.with(|keyboard| {
        let mut keyboard = keyboard.borrow_mut();
        if keyboard.as_ref().is_some_and(|holder| holder.view == view) {
            return None;
        }
        keyboard.replace(Holder {
            view,
            webview: webview.downgrade(),
            window,
            parent,
            focused: false,
        })
    });
    let mut now = focused_window();
    if let Some(previous) = previous {
        // From one view of the page to another.
        if now == Some(previous.window) {
            focus(parent);
            now = Some(parent);
        }
        if previous.focused
            && let Some(webview) = previous.webview.upgrade()
        {
            tell_focus(&webview, previous.view, false);
        }
    }
    // A press in the page of a window that is not the active one comes before the window
    // manager makes it so: the watch takes the keyboard then.
    if now == Some(parent) || now == Some(window) {
        focus(window);
    }
    settle_keyboard();
    watch_keyboard();
}

/// Keys go to the app's window again.
pub(super) fn return_keyboard(view: u64) {
    let holder = KEYBOARD.with(|keyboard| {
        let mut keyboard = keyboard.borrow_mut();
        if keyboard.as_ref().is_some_and(|holder| holder.view == view) {
            keyboard.take()
        } else {
            None
        }
    });
    let Some(holder) = holder else { return };
    // Only from the view: the keyboard may be with another application by now.
    if focused_window() == Some(holder.window) {
        focus(holder.parent);
    }
    if holder.focused
        && let Some(webview) = holder.webview.upgrade()
    {
        tell_focus(&webview, holder.view, false);
    }
}

fn coordinate(value: i32) -> i16 {
    i16::try_from(value).unwrap_or(if value < 0 { i16::MIN } else { i16::MAX })
}

fn extent(value: u32) -> u16 {
    u16::try_from(value).unwrap_or(u16::MAX)
}

/// Have the keys pressed while a view has the keyboard reach it. GTK hears the keys of its
/// own windows; the window that holds a view in the app's window is none of them until it
/// is told so.
pub(super) fn hear_keys(webview: &webkit2gtk::WebView) {
    if let Some(toplevel) = webview.toplevel()
        && let Some(window) = toplevel.window()
    {
        let keys = gtk::gdk::EventMask::KEY_PRESS_MASK | gtk::gdk::EventMask::KEY_RELEASE_MASK;
        window.set_events(window.events() | keys);
        toplevel.register_window(&window);
    }
}

/// Cut the view's window to what the app does not draw over.
pub(super) fn shape(webview: &webkit2gtk::WebView, bounds: ViewBounds, holes: &[ViewBounds]) {
    let Some(window) = window_of(webview) else {
        return;
    };
    let pieces = visible_pieces(bounds, holes);
    let same = SHAPES.with(|shapes| {
        let mut shapes = shapes.borrow_mut();
        // A window never cut is whole.
        let last = shapes.entry(window).or_insert(None);
        let same = *last == pieces;
        if !same {
            last.clone_from(&pieces);
        }
        same
    });
    if same {
        return;
    }
    SERVER.with(|server| {
        let Some(server) = server else { return };
        let _ = match &pieces {
            None => server.shape_mask(
                shape::SO::SET,
                shape::SK::BOUNDING,
                window,
                0,
                0,
                xproto::PixmapEnum::NONE,
            ),
            Some(pieces) => {
                let rectangles: Vec<Rectangle> = pieces
                    .iter()
                    .map(|piece| Rectangle {
                        x: coordinate(piece.x),
                        y: coordinate(piece.y),
                        width: extent(piece.width),
                        height: extent(piece.height),
                    })
                    .collect();
                server.shape_rectangles(
                    shape::SO::SET,
                    shape::SK::BOUNDING,
                    ClipOrdering::UNSORTED,
                    window,
                    0,
                    0,
                    &rectangles,
                )
            }
        };
        let _ = server.flush();
    });
}

/// A view that closes has no shape to remember, and wants no keyboard.
pub(super) fn forget(webview: &webkit2gtk::WebView, view: u64) {
    if let Some(window) = window_of(webview) {
        SHAPES.with(|shapes| shapes.borrow_mut().remove(&window));
    }
    KEYBOARD.with(|keyboard| {
        let mut keyboard = keyboard.borrow_mut();
        if keyboard.as_ref().is_some_and(|holder| holder.view == view) {
            *keyboard = None;
        }
    });
}
