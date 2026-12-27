//! Saved web pages beside the terminals (`electron/src/web-pages.ts`), and the browsers of the
//! computer a page can be handed to (`electron/src/web-browser.ts`).
//!
//! A page is shown by a process of its own: the `muxus` binary started with
//! [`protocol::WEB_WINDOW_ARG`], running a tao event loop and wry webviews (WebKitGTK on
//! Linux, WKWebView on macOS, WebView2 on Windows). That keeps the browser engine's main loop
//! (GTK's, on Linux) away from GPUI's, and a crashing page away from the app. The app drives
//! the processes through [`PageHosts`]: one per page, showing every view of it; a page keeps
//! its own cookie jar and storage, and with an SSH gateway sends every request (name lookups
//! included) through its SOCKS5 proxy. A view is a part of the app's window where the
//! platform lets another process draw there (X11), and a window of its own that follows its
//! tab elsewhere.
//!
//! The same process also shows a running lab's topology with the containerlab viewer
//! ([`topology`]).
//!
//! Showing pages needs the `webview` feature. Without it [`AVAILABLE`] is false and the app
//! hands pages to a browser of the computer (and draws topologies itself).

pub mod browser;
pub mod failures;
mod hosts;
pub mod keys;
mod manager;
pub mod pages;
pub mod protocol;
pub mod request;
pub mod shape;
pub mod topology;
#[cfg(feature = "webview")]
mod window;

use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Write};

pub use hosts::{PageHostEvent, PageHosts, PageRouted};
pub use manager::{ClosedWebWindow, OpenedNode, WebWindows};
pub use protocol::{
    PageCommand, PageEvent, PageHostLaunch, ViewBounds, WEB_WINDOW_ARG, WebWindowCommand,
    WebWindowEvent, WebWindowLaunch,
};
pub use request::{WebWindowResult, is_window_url, proxy_port, proxy_url, refused_forward_id};
pub use topology::{TopologyNode, TopologyTheme, TopologyWindowRequest, WindowPlacement};

/// Whether this build shows pages itself.
pub const AVAILABLE: bool = cfg!(feature = "webview");

/// Tell the app something; a process whose app is gone has no one to tell.
fn report<T: serde::Serialize>(event: &T) {
    let mut stdout = std::io::stdout().lock();
    let _ = stdout.write_all(protocol::line(event).as_bytes());
    let _ = stdout.flush();
}

/// Run as a page window when the command line asks for one (`muxus --web-window`), before
/// anything else of the app starts. Returns the exit code, or `None` for a normal start.
pub fn run_if_requested() -> Option<i32> {
    let first = std::env::args_os().nth(1)?;
    if first != OsStr::new(WEB_WINDOW_ARG) {
        return None;
    }
    let mut input = BufReader::new(std::io::stdin());
    let mut text = String::new();
    let launch = match input.read_line(&mut text) {
        Ok(read) if read > 0 => serde_json::from_str::<WebWindowLaunch>(&text).ok(),
        _ => None,
    };
    let Some(launch) = launch else {
        report(&WebWindowEvent::Error {
            message: "The process was started without a page to show.".into(),
        });
        return Some(2);
    };
    Some(run(launch, input))
}

#[cfg(feature = "webview")]
fn run(launch: WebWindowLaunch, commands: impl BufRead + Send + 'static) -> i32 {
    window::run(launch, commands)
}

#[cfg(not(feature = "webview"))]
fn run(_launch: WebWindowLaunch, _commands: impl BufRead + Send + 'static) -> i32 {
    report(&WebWindowEvent::Error {
        message: "This build of Muxus cannot show web pages.".into(),
    });
    2
}
