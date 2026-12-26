//! An RDP or VNC tab against an in-process server showing the documentation's invented
//! desktop (`hack/demo-vnc.mjs`), placed where `docs/assets/screenshots/remote-desktop.png`
//! shows the pane. The window chrome around it (sidebar, tab strip, the pane's rounded
//! frame) is the app's; here it is a plain surface with the frame's outline.
//!
//! ```text
//! hack/shot.sh --env MUXUS_WINDOW=fullscreen out.png -- target/debug/examples/scenes remote_desktop
//! ```
//!
//! - `MUXUS_THEME=light|dark` (default light)
//! - `MUXUS_DESKTOP=vnc|rdp` (default vnc): the RFB server of the sandbox, or IronRDP's
//!   server (TLS, logon `demo`/`demo`, a self-signed certificate that is accepted)
//! - `MUXUS_DESKTOP_STATE=connected|connecting|ended|idle` (default connected): `connecting`
//!   leaves the logon or certificate question unanswered, `ended` dials a closed port,
//!   `idle` waits for Connect
//! - `MUXUS_DESKTOP_TOOLBAR=pinned|auto` (default pinned): keep the toolbar in view, as the
//!   screenshot caught it right after connecting
//! - `MUXUS_WINDOW=fullscreen` fills the monitor; `MUXUS_DATA_DIR=<dir>` keeps the sandbox
//! - `MUXUS_DESKTOP_TARGET=host:port` dials a real server instead (a live check, e.g. the
//!   `muxus-desktop-lab` container), answering logons as `MUXUS_DESKTOP_USER` with
//!   `MUXUS_DESKTOP_PASSWORD`
//!
//! Nothing touches the real home directory or data folder; the desktop host names resolve
//! to the loopback servers through `MUXUS_DEMO_HOSTMAP`, as `hack/demo-resolve.mjs` did.

mod demo_desktop;
mod demo_rdp;
mod demo_vnc;

use std::path::PathBuf;
use std::sync::Arc;

use muxus_app::features::remote_desktop::{
    self, DesktopPrompt, RemoteDesktopView, RemoteDesktopViewEvent, open_remote_desktop_view,
};
use muxus_core::protocol::{AuthPromptPurpose, AuthPromptResponse, DesktopProfile};
use muxus_session::desktop::DEMO_HOST_MAP_ENV;
use muxus_session::{Backend, BackendOptions};
use muxus_ui::gpui_kit::{
    App, AppContext, Bounds, Context, Entity, IntoElement, ParentElement, Render, Styled,
    Subscription, TitlebarOptions, Window, WindowBounds, WindowDecorations, WindowOptions, div,
    point, px, size,
};
use muxus_ui::theme::{ActiveTheme, Mode};

/// The pane of the documentation screenshot, inside its frame's 1px outline: right of the
/// sidebar's card, below the tab strip, above the status bar.
const PANE_LEFT: f32 = 334.;
const PANE_TOP: f32 = 97.;
const PANE_RIGHT: f32 = 7.;
const PANE_BOTTOM: f32 = 33.;
/// The frame's corners. The app's frame cuts the desktop's corners off; here they show.
const PANE_RADIUS: f32 = 8.;

fn scratch_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("MUXUS_DATA_DIR") {
        return PathBuf::from(dir);
    }
    let dir = std::env::temp_dir().join(format!(
        "muxus-remote-desktop-example-{}",
        std::process::id()
    ));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// The window: chrome-coloured surface, the desktop tab in the pane.
struct Shell {
    view: Entity<RemoteDesktopView>,
    _events: Subscription,
}

impl Render for Shell {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.theme().palette;
        div()
            .relative()
            .size_full()
            .bg(p.sidebar)
            .child(
                div()
                    .absolute()
                    .left(px(PANE_LEFT - 1.))
                    .top(px(PANE_TOP - 1.))
                    .right(px(PANE_RIGHT - 1.))
                    .bottom(px(PANE_BOTTOM - 1.))
                    .rounded(px(PANE_RADIUS))
                    .border_1()
                    .border_color(p.divider),
            )
            .child(
                div()
                    .absolute()
                    .left(px(PANE_LEFT))
                    .top(px(PANE_TOP))
                    .right(px(PANE_RIGHT))
                    .bottom(px(PANE_BOTTOM))
                    .child(self.view.clone()),
            )
    }
}

pub fn main() {
    let mode = match std::env::var("MUXUS_THEME").as_deref() {
        Ok("dark") => Mode::Dark,
        _ => Mode::Light,
    };
    let rdp = std::env::var("MUXUS_DESKTOP").as_deref() == Ok("rdp");
    let state = std::env::var("MUXUS_DESKTOP_STATE").unwrap_or_else(|_| "connected".into());
    let pinned = std::env::var("MUXUS_DESKTOP_TOOLBAR").as_deref() != Ok("auto");
    let fullscreen = std::env::var("MUXUS_WINDOW").as_deref() == Ok("fullscreen");

    let target = std::env::var("MUXUS_DESKTOP_TARGET")
        .ok()
        .and_then(|target| {
            let (host, port) = target.rsplit_once(':')?;
            Some((host.to_string(), port.parse::<u16>().ok()?))
        });
    let password =
        std::env::var("MUXUS_DESKTOP_PASSWORD").unwrap_or_else(|_| demo_rdp::PASSWORD.into());
    let user = std::env::var("MUXUS_DESKTOP_USER").unwrap_or_else(|_| demo_rdp::USER.into());

    // The servers' ports must be known before anything else runs: the host map is read from
    // the environment.
    let desktop = Arc::new(demo_desktop::draw(1132, 786));
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a loopback port");
    let port = if state == "ended" {
        let closed = std::net::TcpListener::bind("127.0.0.1:0").expect("a loopback port");
        closed.local_addr().unwrap().port()
    } else {
        listener.local_addr().unwrap().port()
    };
    let host = if rdp {
        "win-build.corp.internal"
    } else {
        "design-vm.lab.internal"
    };
    if target.is_none() {
        // SAFETY: no other thread has started yet.
        unsafe {
            std::env::set_var(
                DEMO_HOST_MAP_ENV,
                serde_json::json!({ host: port }).to_string(),
            );
        }
    }

    let scratch = scratch_dir();
    let home = scratch.join("home");
    let _ = std::fs::create_dir_all(&home);
    let backend = Backend::start_blocking(BackendOptions::sandbox(scratch.join("data"), &home))
        .expect("start the sandboxed backend");
    // A real server needs no demo one.
    match (&target, rdp) {
        (Some(_), _) => {}
        (None, true) => demo_rdp::serve(listener, desktop),
        (None, false) => {
            let _guard = backend.runtime().enter();
            demo_vnc::serve(listener, desktop, "design-vm");
        }
    }
    let (host, desktop_port) = match &target {
        Some((host, port)) => (host.as_str(), *port),
        None => (host, if rdp { 3389 } else { 5900 }),
    };
    let profile: DesktopProfile = serde_json::from_value(if rdp {
        serde_json::json!({ "kind": "rdp", "host": host, "port": desktop_port, "username": user })
    } else {
        serde_json::json!({ "kind": "vnc", "host": host, "port": desktop_port })
    })
    .expect("a desktop profile");
    let title = match &target {
        Some((host, _)) => host.clone(),
        None => if rdp { "win-build" } else { "design-vm" }.to_string(),
    };

    muxus_ui::gpui_kit::application()
        .with_assets(muxus_ui::assets::Assets)
        .run(move |cx: &mut App| {
            muxus_ui::init(mode, cx);
            remote_desktop::init(cx);
            let bounds = Bounds::centered(None, size(px(1420.), px(880.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Muxus".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(16.), px(18.))),
                }),
                window_decorations: Some(WindowDecorations::Client),
                app_id: Some("muxus".into()),
                ..Default::default()
            };
            let answer = state != "connecting";
            let connect = state != "idle";
            let opened = muxus_ui::gpui_kit::open_window(options, cx, move |window, cx| {
                if fullscreen {
                    window.toggle_fullscreen();
                }
                let view = open_remote_desktop_view(backend, profile, title, connect, window, cx);
                if pinned {
                    view.update(cx, |view, cx| view.pin_toolbar(true, cx));
                }
                let events = cx.subscribe(&view, move |view, event, cx| match event {
                    RemoteDesktopViewEvent::Prompt(prompt) if answer => {
                        // The app's dialogs answer these; the sandbox answers for the user.
                        view.update(cx, |view, cx| match prompt {
                            DesktopPrompt::Auth(info) => {
                                let skip = matches!(
                                    info.purpose,
                                    Some(AuthPromptPurpose::VaultCreate)
                                        | Some(AuthPromptPurpose::VaultUnlock)
                                );
                                view.answer_auth(
                                    Some(AuthPromptResponse {
                                        answers: if skip {
                                            Vec::new()
                                        } else {
                                            vec![password.clone()]
                                        },
                                        remember_password: None,
                                        skipped: skip.then_some(true),
                                    }),
                                    cx,
                                );
                            }
                            DesktopPrompt::HostKey(_) => view.answer_host_key(true, cx),
                            DesktopPrompt::Certificate(_) => view.answer_certificate(true, cx),
                        });
                    }
                    RemoteDesktopViewEvent::Prompt(prompt) => eprintln!("prompt: {prompt:?}"),
                    RemoteDesktopViewEvent::Status {
                        status,
                        failure_reason,
                        ..
                    } => eprintln!("tab: {status:?} {failure_reason:?}"),
                    RemoteDesktopViewEvent::Toast { message, .. } => eprintln!("toast: {message}"),
                    RemoteDesktopViewEvent::PromptsClosed => {}
                });
                cx.new(|_| Shell {
                    view,
                    _events: events,
                })
            });
            muxus_ui::widgets::window_frame::open_or_quit(opened, cx);
        });
}
