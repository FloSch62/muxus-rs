//! The processes that show web content (`muxus --web-window`): the views of a saved page
//! ([`pages`]), or a lab's topology ([`topology`]).

#[cfg(target_os = "linux")]
mod linux;
mod pages;
mod topology;
#[cfg(target_os = "linux")]
mod x11;

use std::io::BufRead;

use tao::event_loop::EventLoopProxy;
use tao::window::Window;
use wry::{NewWindowFeatures, NewWindowResponse, PermissionResponse, WebViewBuilder};

use crate::protocol::{WebWindowCommand, WebWindowEvent, WebWindowLaunch};
use crate::report;
use crate::request::is_window_url;

enum UserEvent {
    Command(WebWindowCommand),
    /// The topology window's page finished loading: time to show the window.
    PageLoaded,
}

fn fail(message: impl Into<String>) -> i32 {
    report(&WebWindowEvent::Error {
        message: message.into(),
    });
    1
}

/// The app's icon, as Electron's windows have it: icon resource 1 of `muxus.exe` (muxus-app's
/// build script), at the sizes the title bar and the taskbar draw it. A binary without it (the
/// examples) leaves the system's.
#[cfg(windows)]
pub(super) fn set_app_icon(window: &Window) {
    use tao::dpi::PhysicalSize;
    use tao::platform::windows::{IconExtWindows, WindowExtWindows};
    use tao::window::Icon;
    let scale = window.scale_factor();
    let icon = |side: f64| {
        let side = (side * scale).round() as u32;
        Icon::from_resource(1, Some(PhysicalSize::new(side, side))).ok()
    };
    window.set_window_icon(icon(16.));
    window.set_taskbar_icon(icon(32.));
}

/// The app's icon on a window of this process.
#[cfg(not(windows))]
pub(super) fn set_app_icon(window: &Window) {
    #[cfg(target_os = "linux")]
    {
        use tao::platform::unix::WindowExtUnix;
        gtk::prelude::GtkWindowExt::set_icon_name(window.gtk_window(), Some("muxus"));
    }
    #[cfg(not(target_os = "linux"))]
    let _ = window;
}

/// The settings every page view gets, a tab's and those of pages it opens: it stays on
/// http(s), and pages never get the camera, microphone, location or notifications.
pub(super) fn guarded(builder: WebViewBuilder<'_>) -> WebViewBuilder<'_> {
    builder
        .with_navigation_handler(|url| is_window_url(&url))
        .with_permission_handler(|_| PermissionResponse::Deny)
        .with_devtools(false)
        .with_new_window_req_handler(open_page_window)
}

/// A page a page opens (target=_blank) gets a window of its own, in the page's session and on
/// its route, with the same rules, and closes with the session.
fn open_page_window(url: String, features: NewWindowFeatures) -> NewWindowResponse {
    if !is_window_url(&url) {
        return NewWindowResponse::Deny;
    }
    #[cfg(target_os = "linux")]
    {
        match linux::open_page_window(&url, &features.opener.webview) {
            Some(webview) => NewWindowResponse::Create { webview },
            None => NewWindowResponse::Deny,
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        // WebView2 and WKWebView open it in the opener's environment, so it keeps the
        // page's cookies and route.
        let _ = features;
        NewWindowResponse::Allow
    }
}

/// The app's commands, read from stdin on a thread of their own; its stdin ending (the app
/// quit or crashed) closes the window too.
fn read_commands(mut commands: impl BufRead + Send + 'static, proxy: EventLoopProxy<UserEvent>) {
    std::thread::spawn(move || {
        let mut text = String::new();
        loop {
            text.clear();
            match commands.read_line(&mut text) {
                Ok(read) if read > 0 => {
                    if let Ok(command) = serde_json::from_str::<WebWindowCommand>(&text) {
                        let _ = proxy.send_event(UserEvent::Command(command));
                    }
                }
                _ => break,
            }
        }
        let _ = proxy.send_event(UserEvent::Command(WebWindowCommand::Close));
    });
}

/// Show the page's views (or the lab's topology) and run until the app says to stop or goes
/// away.
pub(crate) fn run(launch: WebWindowLaunch, commands: impl BufRead + Send + 'static) -> i32 {
    if let Some(topology) = launch.topology {
        return topology::run(topology, commands);
    }
    match launch.pages {
        Some(page) => pages::run(page, commands),
        None => fail("The process was started without a page to show."),
    }
}
