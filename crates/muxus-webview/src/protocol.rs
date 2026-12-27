//! How the app talks to the processes that show web content. Each is the `muxus` binary
//! started with [`WEB_WINDOW_ARG`], so the browser engine's main loop never meets GPUI's.
//! Messages are JSON, one per line: the app writes a [`WebWindowLaunch`] and then commands to
//! the process's stdin; the process writes events to its stdout. It ends when its stdin ends,
//! so it never outlives the app.
//!
//! A process shows either the views of one saved page ([`PageHostLaunch`], [`PageCommand`],
//! [`PageEvent`]) or a lab's topology ([`WebWindowCommand`], [`WebWindowEvent`]).

use std::path::PathBuf;

use muxus_core::web_pages::WebPageKey;
use serde::{Deserialize, Serialize};

use crate::topology::{TopologyTheme, TopologyWindowRequest};

/// The hidden command line switch that turns the `muxus` binary into a page window.
pub const WEB_WINDOW_ARG: &str = "--web-window";

/// The first line a process reads: the page whose views it shows, or the lab a topology
/// window shows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebWindowLaunch {
    /// The views of one saved page (see [`crate::pages`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pages: Option<PageHostLaunch>,
    /// A topology window (see [`crate::topology`]); it keeps no data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topology: Option<TopologyWindowRequest>,
}

/// The session of one page: everything its views share.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageHostLaunch {
    /// The page's key: a saved host ID, or the name of a site.
    pub key: String,
    /// The page's own cookie jar and storage.
    pub data_directory: PathBuf,
    /// `socks5://127.0.0.1:<port>` through the page's SSH gateway; absent connects directly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy: Option<String>,
    /// The chords of the app's own commands, which a page leaves to the app.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shortcuts: Vec<String>,
}

/// Where a view is inside the window it is part of, in device pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ViewBounds {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// What the app asks of a page's process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum PageCommand {
    /// Show a view of the page. With `parent` (the app window's X11 window or HWND) the view
    /// is a part of that window, at `bounds`; without, it gets a window of its own.
    #[serde(rename_all = "camelCase")]
    Open {
        view: u64,
        url: String,
        /// What the tab is called: a window of its own is titled after it.
        title: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bounds: Option<ViewBounds>,
        #[serde(default)]
        visible: bool,
    },
    Navigate {
        view: u64,
        url: String,
    },
    Back {
        view: u64,
    },
    Forward {
        view: u64,
    },
    /// With `ignoreCache` the page is fetched again in full.
    #[serde(rename_all = "camelCase")]
    Reload {
        view: u64,
        #[serde(default)]
        ignore_cache: bool,
    },
    Stop {
        view: u64,
    },
    /// Where a view inside the app's window is now, whether it shows, and the parts of it
    /// something of the app's is drawn over (menus, tooltips), which the view leaves free.
    Place {
        view: u64,
        bounds: ViewBounds,
        #[serde(default)]
        visible: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        holes: Vec<ViewBounds>,
    },
    /// Give the view the keyboard; a window of its own comes to the front.
    Focus {
        view: u64,
    },
    /// Hand the keyboard back to the window the view is part of.
    Blur {
        view: u64,
    },
    /// The tab was renamed.
    Title {
        view: u64,
        title: String,
    },
    /// The tab is gone.
    CloseView {
        view: u64,
    },
    /// The page's route changed: every view goes on through the new one.
    Route {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        proxy: Option<String>,
    },
    /// The chords of the app's own commands changed.
    Shortcuts {
        chords: Vec<String>,
    },
    /// End the process, as the page's session ends.
    Close,
}

/// What a page's process tells the app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "camelCase")]
pub enum PageEvent {
    /// The process is up and takes commands.
    Ready,
    /// The process cannot show pages; it exits after this.
    Error { message: String },
    /// A view is up; `embedded` when it is a part of the app's window.
    Opened { view: u64, embedded: bool },
    /// A view could not be made.
    Refused { view: u64, message: String },
    /// Where a view is, and what its buttons can do.
    #[serde(rename_all = "camelCase")]
    State {
        view: u64,
        url: String,
        title: String,
        loading: bool,
        can_go_back: bool,
        can_go_forward: bool,
    },
    /// The page did not load. `code` is Chromium's number for the failure, as the client
    /// words its failures by them.
    Failed {
        view: u64,
        code: i32,
        description: String,
        url: String,
    },
    /// The page's own process stopped working.
    Crashed { view: u64 },
    /// A chord of one of the app's commands was pressed in the page.
    Key { key: WebPageKey },
    /// Ctrl+W (Cmd+W on macOS) was pressed in the page.
    CloseTab { view: u64 },
    /// Ctrl+Tab was pressed in the page.
    CycleTab { view: u64, back: bool },
    /// A mouse button went down inside the page.
    Pressed { view: u64 },
    /// The page has the keyboard now, or no longer.
    Focused { view: u64, focused: bool },
    /// The person closed the view's own window.
    Closed { view: u64 },
}

/// What the app asks of an open window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum WebWindowCommand {
    /// Bring the window (restored) to the front.
    Focus,
    /// Close the window, as the last app window closes.
    Close,
    /// The app's theme changed: a topology window follows it (page windows ignore this).
    Theme { theme: Box<TopologyTheme> },
}

/// What a window tells the app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "lowercase")]
pub enum WebWindowEvent {
    /// The window is up and loading the page.
    Opened,
    /// The window cannot be shown; it exits after this.
    Error { message: String },
    /// A topology window's "SSH as admin" / "Open shell": open this node. The window closes
    /// after it.
    #[serde(rename = "openNode")]
    OpenNode { name: String },
}

/// One message as the line that carries it.
pub fn line<T: Serialize>(message: &T) -> String {
    let mut text = serde_json::to_string(message).unwrap_or_default();
    text.push('\n');
    text
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn writes_one_json_message_per_line() {
        assert_eq!(line(&WebWindowCommand::Focus), "{\"op\":\"focus\"}\n");
        assert_eq!(
            serde_json::from_str::<WebWindowCommand>("{\"op\":\"close\"}").unwrap(),
            WebWindowCommand::Close
        );
        assert_eq!(line(&WebWindowEvent::Opened), "{\"event\":\"opened\"}\n");
        assert_eq!(
            serde_json::from_value::<WebWindowEvent>(
                json!({ "event": "error", "message": "no display" })
            )
            .unwrap(),
            WebWindowEvent::Error {
                message: "no display".into()
            }
        );
        let launch = WebWindowLaunch {
            pages: Some(PageHostLaunch {
                key: "k".into(),
                data_directory: PathBuf::from("/data/web-pages/k"),
                proxy: Some("socks5://127.0.0.1:50123".into()),
                shortcuts: vec!["CS:KeyT".into()],
            }),
            topology: None,
        };
        assert_eq!(
            serde_json::to_value(&launch).unwrap(),
            json!({ "pages": {
                "key": "k", "dataDirectory": "/data/web-pages/k",
                "proxy": "socks5://127.0.0.1:50123", "shortcuts": ["CS:KeyT"],
            } })
        );
    }

    #[test]
    fn carries_what_a_page_is_asked_and_what_it_tells() {
        let open = PageCommand::Open {
            view: 7,
            url: "https://ilo.lab/".into(),
            title: "Rack 4 iLO".into(),
            parent: Some(0x60_0001),
            bounds: Some(ViewBounds {
                x: 0,
                y: 74,
                width: 1280,
                height: 600,
            }),
            visible: true,
        };
        assert_eq!(
            serde_json::to_value(&open).unwrap(),
            json!({
                "op": "open", "view": 7, "url": "https://ilo.lab/", "title": "Rack 4 iLO",
                "parent": 0x60_0001, "bounds": { "x": 0, "y": 74, "width": 1280, "height": 600 },
                "visible": true,
            })
        );
        // A view in a window of its own names no parent.
        assert_eq!(
            serde_json::from_value::<PageCommand>(
                json!({ "op": "open", "view": 7, "url": "https://ilo.lab/", "title": "t" })
            )
            .unwrap(),
            PageCommand::Open {
                view: 7,
                url: "https://ilo.lab/".into(),
                title: "t".into(),
                parent: None,
                bounds: None,
                visible: false,
            }
        );
        assert_eq!(
            line(&PageCommand::Reload {
                view: 7,
                ignore_cache: true
            }),
            concat!(r#"{"op":"reload","view":7,"ignoreCache":true}"#, "\n")
        );
        assert_eq!(
            line(&PageCommand::CloseView { view: 7 }),
            concat!(r#"{"op":"closeView","view":7}"#, "\n")
        );
        assert_eq!(
            line(&PageCommand::Route { proxy: None }),
            concat!(r#"{"op":"route"}"#, "\n")
        );
        assert_eq!(
            serde_json::to_value(PageEvent::State {
                view: 7,
                url: "https://ilo.lab/x".into(),
                title: "iLO".into(),
                loading: true,
                can_go_back: true,
                can_go_forward: false,
            })
            .unwrap(),
            json!({
                "event": "state", "view": 7, "url": "https://ilo.lab/x", "title": "iLO",
                "loading": true, "canGoBack": true, "canGoForward": false,
            })
        );
        let key: PageEvent = serde_json::from_value(json!({
            "event": "key",
            "key": { "viewId": 7, "key": "T", "code": "KeyT", "ctrlKey": true, "altKey": false,
                     "shiftKey": true, "metaKey": false, "repeat": false },
        }))
        .unwrap();
        assert!(matches!(key, PageEvent::Key { key } if key.signature() == "CS:KeyT"));
        assert_eq!(
            line(&PageEvent::CycleTab {
                view: 7,
                back: true
            }),
            concat!(r#"{"event":"cycleTab","view":7,"back":true}"#, "\n")
        );
    }

    #[test]
    fn carries_a_topology_window_and_its_messages() {
        let request = crate::topology::tests::request();
        let launch: WebWindowLaunch =
            serde_json::from_value(json!({ "topology": request.clone() })).unwrap();
        assert_eq!(launch.topology, Some(request));
        assert_eq!(launch.pages, None);
        assert_eq!(
            serde_json::to_value(WebWindowEvent::OpenNode {
                name: "srl1".into()
            })
            .unwrap(),
            json!({ "event": "openNode", "name": "srl1" })
        );
        let theme = crate::topology::tests::theme();
        let command = WebWindowCommand::Theme {
            theme: Box::new(theme.clone()),
        };
        let value = serde_json::to_value(&command).unwrap();
        assert_eq!(value["op"], "theme");
        assert_eq!(value["theme"]["mode"], "dark");
        assert_eq!(
            serde_json::from_str::<WebWindowCommand>(&line(&command)).unwrap(),
            WebWindowCommand::Theme {
                theme: Box::new(theme)
            }
        );
    }
}
