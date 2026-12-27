//! The tab of a saved web page: the browser bar, and what the tab says while the page is
//! not shown. No page is loaded and nothing is dialled: the view is driven into each state
//! by hand.
//!
//! ```text
//! hack/shot.sh --env MUXUS_WINDOW=fullscreen --env MUXUS_SCENE=routing out.png -- \
//!     target/debug/examples/scenes web_page
//! ```
//!
//! `MUXUS_SCENE`: `page` (default, the bar over a page that is up), `loading` (the page
//! loads: "Stop loading" and the progress row), `routing` (the route is being found),
//! `idle` ("Open page"), `failed` (no route: "Try again"), `load_failed` (the page did
//! not load), `crashed` ("The page stopped working."), `own_window` (the page is in a
//! window of its own that follows the tab), `no_tabs` (a build that shows no pages in
//! tabs: "Open in browser").
//!
//! `MUXUS_TITLE` and `MUXUS_URL` name the page ("Grafana",
//! `https://grafana.lab.example/dashboards`), `MUXUS_GATEWAY` its SSH gateway ("bastion";
//! empty for a page reached directly), `MUXUS_BROWSER` the browser of this computer the
//! bar offers ("Chrome"; empty for none). `MUXUS_THEME=dark` for the dark variant.

use std::rc::Rc;

use crate::support::scene;

use muxus_app::features::web_hosts::routes::RouteError;
use muxus_app::features::web_hosts::view::{PageLink, WebPageView, WebPageViewOptions};
use muxus_core::protocol::{SshGateway, WebProfile};
use muxus_core::web_pages::{WebPageBrowsers, WebPageSession};
use muxus_ui::gpui_kit::AppContext;

fn env(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_owned())
}

pub fn main() {
    let which = scene::scene("page");
    let title = env("MUXUS_TITLE", "Grafana");
    let url = env("MUXUS_URL", "https://grafana.lab.example/dashboards");
    let gateway = Some(env("MUXUS_GATEWAY", "bastion")).filter(|name| !name.is_empty());
    let browser = Some(env("MUXUS_BROWSER", "Chrome")).filter(|name| !name.is_empty());
    muxus_ui::gpui_kit::application()
        .with_assets(muxus_ui::assets::Assets)
        .run(move |cx| {
            muxus_ui::init(scene::mode(), cx);
            scene::open(cx, move |window, cx| {
                let profile = WebProfile {
                    profile_id: Some("web-page".into()),
                    url: url.clone(),
                    ssh_gateway: gateway.as_ref().map(|target| SshGateway {
                        target: target.clone(),
                        profile_id: None,
                    }),
                    ssh_gateway_fallbacks: None,
                    direct_first: None,
                    open_in_browser: None,
                };
                let options = WebPageViewOptions {
                    id: 1,
                    profile: profile.clone(),
                    current: profile,
                    title,
                    // A tab that was restored waits for "Open page".
                    connect_on_mount: which != "idle",
                    desktop: which != "no_tabs",
                    parent: None,
                    // Whatever the view asks of its page is taken as done.
                    link: PageLink {
                        send: Rc::new(|_, _| true),
                        hold: Rc::new(|_, _| {}),
                    },
                };
                let session = WebPageSession {
                    partition: "persist:muxus-web-page".into(),
                    proxy: gateway.as_ref().map(|_| "socks5://127.0.0.1:1080".into()),
                    forward_id: gateway.as_ref().map(|_| "forward-1".into()),
                    gateway: gateway.clone(),
                };
                cx.new(|cx| {
                    let mut view = WebPageView::new(options, window, cx);
                    view.set_browsers(
                        Some(WebPageBrowsers {
                            default_name: browser.clone(),
                            gateway_name: browser.clone(),
                            running: false,
                        }),
                        cx,
                    );
                    let up = |view: &mut WebPageView,
                              loading: bool,
                              window: &mut muxus_ui::gpui_kit::Window,
                              cx: &mut muxus_ui::gpui_kit::Context<WebPageView>| {
                        view.routed(&session, window, cx);
                        view.opened(true, cx);
                        view.told(&url, loading, true, false, window, cx);
                    };
                    match which.as_str() {
                        "idle" | "no_tabs" => {}
                        "routing" => {
                            if let Some(gateway) = &gateway {
                                view.set_status(&format!("Connecting to {gateway} …"), cx);
                            }
                        }
                        "failed" => view.route_failed(
                            &RouteError::Failed(
                                "ssh: connect to host bastion port 22: Connection timed out".into(),
                            ),
                            cx,
                        ),
                        "loading" => up(&mut view, true, window, cx),
                        "load_failed" => {
                            up(&mut view, false, window, cx);
                            view.load_failed(-105, "ERR_NAME_NOT_RESOLVED", &url, window, cx);
                        }
                        "crashed" => {
                            up(&mut view, false, window, cx);
                            view.crashed(cx);
                        }
                        "own_window" => {
                            view.routed(&session, window, cx);
                            view.opened(false, cx);
                            view.told(&url, false, true, false, window, cx);
                        }
                        _ => up(&mut view, false, window, cx),
                    }
                    view
                })
                .into()
            });
        });
}
