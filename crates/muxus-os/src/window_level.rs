//! Keeping a window above those of other programs (`BrowserWindow.setAlwaysOnTop` in
//! Electron, `electron/src/always-on-top.ts`).
//!
//! GPUI opens a window at one level and has no call that changes it afterwards. Every window
//! gives out the handle of its system, though, and the system is asked through that:
//!
//! - X11: a `_NET_WM_STATE` message to the root window adds or removes
//!   `_NET_WM_STATE_ABOVE`, the way the window manager hints have a program ask for it;
//! - Windows: `SetWindowPos` with `HWND_TOPMOST` or `HWND_NOTOPMOST`;
//! - macOS: the level of the view's `NSWindow`, floating or normal.
//!
//! Wayland has no request for it: there the desktop's own window menu does it, and
//! [`can_stay_on_top`] says no.

use std::fmt;

use raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// `canStayOnTop`: whether a window can be kept above those of other programs. Everywhere
/// but on Wayland, which has no request for it. `display_backend` is the one the windows are
/// shown through on Linux (`wayland`, `x11`); other systems have one only.
pub fn can_stay_on_top(linux: bool, display_backend: &str) -> bool {
    !linux || display_backend != "wayland"
}

/// Why a window's level stayed as it was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LevelError {
    /// The window gives out no handle: it is closing, or it was never shown.
    NoHandle,
    /// The window's system has no call for it (Wayland).
    Unsupported,
    /// The system could not be reached or refused, in its words.
    System(String),
}

impl fmt::Display for LevelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoHandle => f.write_str("the window has no handle"),
            Self::Unsupported => f.write_str("this display cannot keep a window on top"),
            Self::System(reason) => f.write_str(reason),
        }
    }
}

impl std::error::Error for LevelError {}

/// Keep `window` above the windows of other programs, or let it go back among them. On
/// macOS this must be called on the main thread, where GPUI runs the code of its windows.
pub fn set_always_on_top(window: &impl HasWindowHandle, on: bool) -> Result<(), LevelError> {
    let handle = window.window_handle().map_err(|_| LevelError::NoHandle)?;
    set_level(handle.as_raw(), on)
}

fn set_level(handle: RawWindowHandle, on: bool) -> Result<(), LevelError> {
    match handle {
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        RawWindowHandle::Xcb(window) => {
            x11::set_always_on_top(None, window.window.get(), on).map_err(LevelError::System)
        }
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        RawWindowHandle::Xlib(window) => match u32::try_from(window.window) {
            Ok(id) => x11::set_always_on_top(None, id, on).map_err(LevelError::System),
            Err(_) => Err(LevelError::NoHandle),
        },
        #[cfg(windows)]
        RawWindowHandle::Win32(window) => {
            windows::set_always_on_top(window.hwnd.get(), on).map_err(LevelError::System)
        }
        #[cfg(target_os = "macos")]
        RawWindowHandle::AppKit(window) => {
            macos::set_always_on_top(window.ns_view.as_ptr(), on).map_err(LevelError::System)
        }
        _ => {
            let _ = on;
            Err(LevelError::Unsupported)
        }
    }
}

/// The five words of a `_NET_WM_STATE` message that adds (`_NET_WM_STATE_ADD`, 1) or
/// removes (`_NET_WM_STATE_REMOVE`, 0) one state: the action, the state, no second state,
/// and the source, which is a normal program (1) and not a pager.
pub fn net_wm_state_message(on: bool, state: u32) -> [u32; 5] {
    [u32::from(on), state, 0, 1, 0]
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub mod x11 {
    //! The window manager is asked over a connection of its own: GPUI keeps its connection to
    //! itself, and any program may send this message for a window.

    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{
        AtomEnum, ClientMessageEvent, ConnectionExt, EventMask, MapState, PropMode,
    };
    use x11rb::rust_connection::RustConnection;
    use x11rb::wrapper::ConnectionExt as _;

    use super::net_wm_state_message;

    /// Ask the window manager of `display` (`$DISPLAY` without one) to keep `window` above
    /// the others, or to stop doing so.
    pub fn set_always_on_top(display: Option<&str>, window: u32, on: bool) -> Result<(), String> {
        let (connection, _) =
            RustConnection::connect(display).map_err(|error| error.to_string())?;
        ask(&connection, window, on)
    }

    /// The same over a connection that is there already.
    pub fn ask(connection: &impl Connection, window: u32, on: bool) -> Result<(), String> {
        let text = |error: &dyn std::fmt::Display| error.to_string();
        let atom = |name: &[u8]| -> Result<u32, String> {
            Ok(connection
                .intern_atom(false, name)
                .map_err(|error| text(&error))?
                .reply()
                .map_err(|error| text(&error))?
                .atom)
        };
        let state = atom(b"_NET_WM_STATE")?;
        let above = atom(b"_NET_WM_STATE_ABOVE")?;
        // The message goes to the root window of the screen the window is on.
        let root = connection
            .get_geometry(window)
            .map_err(|error| text(&error))?
            .reply()
            .map_err(|error| text(&error))?
            .root;
        // A window that is not shown yet has no window manager looking after it, which
        // reads the property when it takes the window in.
        let shown = connection
            .get_window_attributes(window)
            .map_err(|error| text(&error))?
            .reply()
            .map_err(|error| text(&error))?
            .map_state
            == MapState::VIEWABLE;
        if !shown {
            let mut states: Vec<u32> = connection
                .get_property(false, window, state, AtomEnum::ATOM, 0, 1024)
                .map_err(|error| text(&error))?
                .reply()
                .map_err(|error| text(&error))?
                .value32()
                .map(Iterator::collect)
                .unwrap_or_default();
            states.retain(|other| *other != above);
            if on {
                states.push(above);
            }
            connection
                .change_property32(PropMode::REPLACE, window, state, AtomEnum::ATOM, &states)
                .map_err(|error| text(&error))?
                .check()
                .map_err(|error| text(&error))?;
        }
        let message = ClientMessageEvent::new(32, window, state, net_wm_state_message(on, above));
        connection
            .send_event(
                false,
                root,
                EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
                message,
            )
            .map_err(|error| text(&error))?
            .check()
            .map_err(|error| text(&error))
    }
}

#[cfg(windows)]
mod windows {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos,
    };

    pub(super) fn set_always_on_top(hwnd: isize, on: bool) -> Result<(), String> {
        let after = if on { HWND_TOPMOST } else { HWND_NOTOPMOST };
        // SAFETY: SetWindowPos takes any window handle and fails for one that is gone; with
        // these flags it changes nothing but the window's place among the others.
        let moved = unsafe {
            SetWindowPos(
                hwnd as HWND,
                after,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            )
        };
        if moved == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::{c_char, c_void};

    /// `NSNormalWindowLevel` and `NSFloatingWindowLevel`, the level Electron's
    /// `setAlwaysOnTop(true)` gives a window.
    const NORMAL_WINDOW_LEVEL: isize = 0;
    const FLOATING_WINDOW_LEVEL: isize = 3;

    #[link(name = "objc")]
    unsafe extern "C" {
        fn sel_registerName(name: *const c_char) -> *const c_void;
        fn objc_msgSend();
    }

    pub(super) fn set_always_on_top(view: *mut c_void, on: bool) -> Result<(), String> {
        let level = if on {
            FLOATING_WINDOW_LEVEL
        } else {
            NORMAL_WINDOW_LEVEL
        };
        // SAFETY: `view` is the NSView GPUI draws the window in, alive while its window is
        // open, and this runs on the main thread, where AppKit may be called. objc_msgSend
        // is called through the signature of the method each selector names: `-[NSView
        // window]` returns an object, `-[NSWindow setLevel:]` takes an NSInteger.
        unsafe {
            let send = objc_msgSend as unsafe extern "C" fn();
            let window_of: unsafe extern "C" fn(*mut c_void, *const c_void) -> *mut c_void =
                std::mem::transmute(send);
            let set_level: unsafe extern "C" fn(*mut c_void, *const c_void, isize) =
                std::mem::transmute(send);
            let window = window_of(view, sel_registerName(c"window".as_ptr()));
            if window.is_null() {
                return Err("the view is in no window".into());
            }
            set_level(window, sel_registerName(c"setLevel:".as_ptr()), level);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// tests/unit/electron/always-on-top.test.ts: where a window can stay on top.
    #[test]
    fn a_window_can_stay_on_top_everywhere_but_on_wayland() {
        assert!(can_stay_on_top(false, ""));
        assert!(can_stay_on_top(true, "x11"));
        assert!(!can_stay_on_top(true, "wayland"));
    }

    #[test]
    fn the_message_adds_or_removes_one_state_for_a_normal_program() {
        assert_eq!(net_wm_state_message(true, 361), [1, 361, 0, 1, 0]);
        assert_eq!(net_wm_state_message(false, 361), [0, 361, 0, 1, 0]);
    }

    #[test]
    fn a_window_without_a_handle_keeps_its_level() {
        struct Closed;
        impl HasWindowHandle for Closed {
            fn window_handle(
                &self,
            ) -> Result<raw_window_handle::WindowHandle<'_>, raw_window_handle::HandleError>
            {
                Err(raw_window_handle::HandleError::Unavailable)
            }
        }
        assert_eq!(set_always_on_top(&Closed, true), Err(LevelError::NoHandle));
    }

    #[test]
    fn a_wayland_window_is_not_asked_for_what_it_cannot_do() {
        let surface = std::ptr::NonNull::<std::ffi::c_void>::dangling();
        let handle = RawWindowHandle::Wayland(raw_window_handle::WaylandWindowHandle::new(surface));
        assert_eq!(set_level(handle, true), Err(LevelError::Unsupported));
    }

    /// The window manager's side of the request, on a display of its own: the test takes the
    /// place of the window manager and reads what the root window is sent.
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    #[test]
    fn the_window_manager_is_asked_to_keep_the_window_above_and_to_let_it_go() {
        use std::io::{BufRead, BufReader};
        use std::process::{Command, Stdio};
        use std::time::{Duration, Instant};

        use x11rb::connection::Connection;
        use x11rb::protocol::Event;
        use x11rb::protocol::xproto::{
            AtomEnum, ChangeWindowAttributesAux, ConnectionExt, CreateWindowAux, EventMask,
            WindowClass,
        };
        use x11rb::rust_connection::{DefaultStream, RustConnection};

        // A display nobody else uses; without Xvfb there is nothing to ask.
        let start = |display: &[&str]| {
            Command::new("Xvfb")
                .args(display)
                .args(["-screen", "0", "320x240x24", "-nolisten", "tcp"])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
        };
        struct Stop(std::process::Child);
        impl Drop for Stop {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        // Connected without the person's X authority file: the display asks for none.
        let connect_to = |display: &str| -> Option<RustConnection> {
            let parsed = x11rb_protocol::parse_display::parse_display(Some(display)).ok()?;
            let address = parsed.connect_instruction().next()?;
            let (stream, _) = DefaultStream::connect(&address).ok()?;
            RustConnection::connect_to_stream(stream, 0).ok()
        };
        let Ok(server) = start(&["-displayfd", "1"]) else {
            eprintln!("not run: Xvfb is not installed");
            return;
        };
        let mut server = Stop(server);
        let mut number = String::new();
        BufReader::new(server.0.stdout.take().expect("the display number"))
            .read_line(&mut number)
            .expect("the display number");
        let mut display = format!(":{}", number.trim());
        if number.trim().is_empty() {
            // Xvfb names no display where one of its sockets cannot be made (a system folder
            // that is not this user's to write). Told which display to be, it goes on with
            // the socket it has.
            let first = 300 + std::process::id() % 600;
            let found = (first..first + 4).find_map(|number| {
                let display = format!(":{number}");
                let mut candidate = Stop(start(&[&display]).ok()?);
                let until = Instant::now() + Duration::from_secs(10);
                loop {
                    if connect_to(&display).is_some() {
                        return Some((candidate, display));
                    }
                    // Taken by another server, or it could not start at all.
                    if candidate.0.try_wait().ok()?.is_some() || Instant::now() > until {
                        return None;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
            });
            let Some((candidate, found)) = found else {
                eprintln!("not run: Xvfb could not open a display");
                return;
            };
            server = candidate;
            display = found;
        }
        let connect = || connect_to(&display).expect("the display of the test");
        let manager = connect();
        let root = manager.setup().roots[0].root;
        let window = manager.generate_id().unwrap();
        manager
            .create_window(
                0,
                window,
                root,
                0,
                0,
                64,
                64,
                0,
                WindowClass::INPUT_OUTPUT,
                0,
                &CreateWindowAux::new(),
            )
            .unwrap()
            .check()
            .unwrap();
        manager
            .change_window_attributes(
                root,
                &ChangeWindowAttributesAux::new()
                    .event_mask(EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY),
            )
            .unwrap()
            .check()
            .unwrap();
        let atom = |name: &[u8]| {
            manager
                .intern_atom(false, name)
                .unwrap()
                .reply()
                .unwrap()
                .atom
        };
        let (state, above) = (atom(b"_NET_WM_STATE"), atom(b"_NET_WM_STATE_ABOVE"));

        let asked = |on: bool| {
            x11::ask(&connect(), window, on).unwrap();
            let until = Instant::now() + Duration::from_secs(10);
            loop {
                match manager.poll_for_event().unwrap() {
                    Some(Event::ClientMessage(message)) => {
                        assert_eq!(message.window, window);
                        assert_eq!(message.type_, state);
                        assert_eq!(message.format, 32);
                        return message.data.as_data32();
                    }
                    Some(_) => {}
                    None => {
                        assert!(Instant::now() < until, "the root window was sent nothing");
                        std::thread::sleep(Duration::from_millis(10));
                    }
                }
            }
        };
        // What a window that is not shown yet carries for the window manager to read.
        let states = || -> Vec<u32> {
            manager
                .get_property(false, window, state, AtomEnum::ATOM, 0, 1024)
                .unwrap()
                .reply()
                .unwrap()
                .value32()
                .map(Iterator::collect)
                .unwrap_or_default()
        };
        assert_eq!(asked(true), [1, above, 0, 1, 0]);
        assert_eq!(states(), [above]);
        assert_eq!(asked(true), [1, above, 0, 1, 0]);
        assert_eq!(states(), [above]);
        assert_eq!(asked(false), [0, above, 0, 1, 0]);
        assert!(states().is_empty());
        // Once it is shown, the property is the window manager's to write.
        manager.map_window(window).unwrap().check().unwrap();
        assert_eq!(asked(true), [1, above, 0, 1, 0]);
        assert!(states().is_empty());
        drop(server);
    }
}
