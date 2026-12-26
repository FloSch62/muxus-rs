//! Port of tests/unit/client/web-hosts.test.ts, with the dial of a gateway against a test
//! SSH server.

use std::collections::HashMap;

use futures_lite::future::block_on;
use muxus_core::api::{OpenSshProfileMetadata, SavedHostKind};
use muxus_core::web_pages::{
    WebPageBrowserFailure, WebPageBrowserRequest, WebPageBrowserResult, WebPageBrowsers,
    WebPageKey, WebPageRoute, WebPageSession,
};
use serde_json::json;

use super::failure::{LoadFailure, load_failure_text};
use super::offer::{BrowserBridge, open_in_browser, web_browser_offer, web_host_opens_in_browser};
use super::prepare::{Preparations, SessionBridge, route_page};
use super::routes::{
    RouteOptions, WebAddress, WebRoute, WebRouteCandidate, find_web_route, web_address,
    web_page_key, web_route_candidates,
};
use super::views::{WebPageControl, WebPageViews};
use super::*;

fn a() -> SshGateway {
    SshGateway {
        target: "bastion-a".into(),
        profile_id: None,
    }
}

fn b() -> SshGateway {
    SshGateway {
        target: "bastion-b".into(),
        profile_id: None,
    }
}

const URL: &str = "https://ilo.lab/";

fn profile(
    gateway: Option<SshGateway>,
    fallbacks: &[SshGateway],
    direct_first: bool,
) -> WebProfile {
    WebProfile {
        url: URL.into(),
        ssh_gateway: gateway,
        ssh_gateway_fallbacks: (!fallbacks.is_empty()).then(|| fallbacks.to_vec()),
        direct_first: direct_first.then_some(true),
        ..Default::default()
    }
}

/// Gateways that fail with the given error; the rest start a proxy.
#[derive(Default)]
struct Deps {
    failing: HashMap<&'static str, RouteError>,
    reachable: bool,
    tried: Vec<String>,
    /// What each gateway's sign-in was told it is for.
    destinations: Vec<Option<String>>,
    asked_reachable: Vec<(String, u16)>,
    // The desktop's side.
    session: Option<WebPageSession>,
    forwards: Vec<&'static str>,
    routes: Vec<WebPageRoute>,
    refuses_routes: bool,
    browsers: WebPageBrowsers,
    opened: Vec<WebPageBrowserRequest>,
    browser_results: Vec<WebPageBrowserResult>,
}

impl Deps {
    fn failing(failing: &[(&'static str, RouteError)]) -> Self {
        Self {
            failing: failing.iter().cloned().collect(),
            ..Default::default()
        }
    }
}

impl RouteDeps for Deps {
    async fn reachable(&mut self, host: &str, port: u16, _signal: Option<&Cancel>) -> bool {
        self.tried.push("direct".into());
        self.asked_reachable.push((host.to_owned(), port));
        self.reachable
    }

    async fn start_proxy(
        &mut self,
        gateway: &SshGateway,
        destination: Option<&str>,
        _on_status: &mut dyn FnMut(String),
        _signal: Option<&Cancel>,
    ) -> Result<PageProxy, RouteError> {
        self.tried.push(gateway.target.clone());
        self.destinations.push(destination.map(str::to_owned));
        match self.failing.get(gateway.target.as_str()) {
            Some(failure) => Err(failure.clone()),
            None => Ok(PageProxy {
                forward_id: format!("f-{}", gateway.target),
                port: 50123,
            }),
        }
    }
}

fn find(profile: &WebProfile, deps: &mut Deps) -> Result<WebRoute, RouteError> {
    block_on(find_web_route(
        profile,
        RouteOptions::default(),
        &mut |_| {},
        deps,
    ))
}

fn failed(message: &str) -> RouteError {
    RouteError::Failed(message.into())
}

// describe: the routes of a page

#[test]
fn is_reached_directly_without_a_gateway_whatever_else_is_set() {
    assert_eq!(
        web_route_candidates(&profile(None, &[], false)),
        [WebRouteCandidate::Direct]
    );
    assert_eq!(
        web_route_candidates(&profile(None, &[b()], true)),
        [WebRouteCandidate::Direct]
    );
}

#[test]
fn tries_its_gateway_then_the_fallbacks_with_a_direct_connection_first_when_asked() {
    assert_eq!(
        web_route_candidates(&profile(Some(a()), &[b()], false)),
        [
            WebRouteCandidate::Gateway(a()),
            WebRouteCandidate::Gateway(b())
        ]
    );
    assert_eq!(
        web_route_candidates(&profile(Some(a()), &[b()], true)),
        [
            WebRouteCandidate::Direct,
            WebRouteCandidate::Gateway(a()),
            WebRouteCandidate::Gateway(b())
        ]
    );
}

#[test]
fn reads_the_host_and_port_of_an_address() {
    let address = |host: &str, port| {
        Some(WebAddress {
            host: host.into(),
            port,
        })
    };
    assert_eq!(web_address("https://ilo.lab/x"), address("ilo.lab", 443));
    assert_eq!(
        web_address("http://10.0.0.5:8080"),
        address("10.0.0.5", 8080)
    );
    assert_eq!(web_address("http://[fd00::1]/"), address("[fd00::1]", 80));
    assert_eq!(web_address("ftp://files.lab"), None);
    assert_eq!(web_address("nonsense"), None);
}

// describe: finding a route

#[test]
fn opens_a_page_without_a_gateway_directly_without_testing_it_first() {
    let mut deps = Deps::default();
    assert_eq!(
        find(&profile(None, &[], false), &mut deps),
        Ok(WebRoute::Direct)
    );
    assert!(deps.tried.is_empty());
}

#[test]
fn uses_the_gateway() {
    let mut deps = Deps::default();
    assert_eq!(
        find(&profile(Some(a()), &[b()], false), &mut deps),
        Ok(WebRoute::Gateway {
            gateway: a(),
            forward_id: "f-bastion-a".into(),
            port: 50123,
        })
    );
    assert_eq!(deps.tried, ["bastion-a"]);
    // The gateway's sign-in names the page's host, or the page where it has a name.
    assert_eq!(deps.destinations.last(), Some(&Some("ilo.lab".into())));
    let options = RouteOptions {
        title: Some("Rack 4 iLO"),
        signal: None,
    };
    block_on(find_web_route(
        &profile(Some(a()), &[], false),
        options,
        &mut |_| {},
        &mut deps,
    ))
    .unwrap();
    assert_eq!(deps.destinations.last(), Some(&Some("Rack 4 iLO".into())));
}

#[test]
fn falls_back_to_the_next_gateway_and_says_what_happened() {
    let mut deps = Deps::failing(&[("bastion-a", failed("connection refused"))]);
    let mut status = Vec::new();
    let route = block_on(find_web_route(
        &profile(Some(a()), &[b()], false),
        RouteOptions::default(),
        &mut |message| status.push(message),
        &mut deps,
    ));
    assert!(matches!(route, Ok(WebRoute::Gateway { gateway, .. }) if gateway == b()));
    assert_eq!(deps.tried, ["bastion-a", "bastion-b"]);
    assert_eq!(
        status,
        [
            "Connecting to the SSH gateway bastion-a …",
            "The SSH gateway bastion-a failed (connection refused) — trying bastion-b …",
            "Connecting to the SSH gateway bastion-b …",
        ]
    );
}

#[test]
fn returns_the_last_failure_when_every_gateway_fails() {
    let mut deps = Deps::failing(&[
        ("bastion-a", failed("refused")),
        ("bastion-b", failed("timed out")),
    ]);
    assert_eq!(
        find(&profile(Some(a()), &[b()], false), &mut deps),
        Err(failed("timed out"))
    );
}

#[test]
fn stops_at_a_cancelled_sign_in_or_a_refused_host_key_instead_of_trying_the_next_gateway() {
    for failure in [
        RouteError::cancelled(),
        failed("Authentication cancelled"),
        failed("Host key verification failed"),
    ] {
        let mut deps = Deps::failing(&[("bastion-a", failure.clone())]);
        assert_eq!(
            find(&profile(Some(a()), &[b()], false), &mut deps),
            Err(failure)
        );
        assert_eq!(deps.tried, ["bastion-a"]);
    }
}

#[test]
fn with_direct_first_skips_the_gateways_when_the_address_answers() {
    let mut deps = Deps {
        reachable: true,
        ..Default::default()
    };
    assert_eq!(
        find(&profile(Some(a()), &[], true), &mut deps),
        Ok(WebRoute::Direct)
    );
    assert_eq!(deps.asked_reachable, [("ilo.lab".to_owned(), 443)]);
    assert_eq!(deps.tried, ["direct"]);
}

#[test]
fn with_direct_first_goes_through_the_gateway_when_the_address_does_not_answer() {
    let mut deps = Deps::default();
    let mut status = Vec::new();
    let route = block_on(find_web_route(
        &profile(Some(a()), &[], true),
        RouteOptions::default(),
        &mut |message| status.push(message),
        &mut deps,
    ));
    assert!(matches!(route, Ok(WebRoute::Gateway { gateway, .. }) if gateway == a()));
    assert_eq!(deps.tried, ["direct", "bastion-a"]);
    assert_eq!(
        status[..2],
        [
            "Trying ilo.lab from this computer …",
            "ilo.lab does not answer from this computer — trying the SSH gateway bastion-a …",
        ]
    );
}

#[test]
fn gives_up_when_the_search_is_cancelled() {
    let mut deps = Deps::default();
    let cancel = Cancel::new();
    cancel.cancel();
    let options = RouteOptions {
        title: None,
        signal: Some(&cancel),
    };
    let route = block_on(find_web_route(
        &profile(Some(a()), &[], false),
        options,
        &mut |_| {},
        &mut deps,
    ));
    assert!(matches!(route, Err(RouteError::Stopped(_))));
    assert!(deps.tried.is_empty());
    // The wait for it ends too.
    block_on(cancel.cancelled());
}

// describe: the session a page is shown in

#[test]
fn is_the_saved_host_or_a_stable_name_for_the_site() {
    let page = |profile_id: Option<&str>, url: &str| WebProfile {
        profile_id: profile_id.map(str::to_owned),
        url: url.into(),
        ..Default::default()
    };
    assert_eq!(web_page_key(&page(Some("h_1-a"), URL)), "h_1-a");
    let site = web_page_key(&page(None, "https://ilo.lab/a"));
    assert!(site.strip_prefix("site-").is_some_and(|name| {
        !name.is_empty()
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    }));
    // What the TypeScript client names the site: FNV-1a of its origin, in base 36.
    assert_eq!(site, "site-zwcrsd");
    assert_eq!(web_page_key(&page(None, "https://ilo.lab/b?x=1")), site);
    assert_ne!(web_page_key(&page(None, "https://other.lab/")), site);
    // An id that could not name a session falls back to the site.
    assert_eq!(web_page_key(&page(Some("a b"), "https://ilo.lab/")), site);
}

// describe: offering a browser

fn browsers(default_name: Option<&str>, gateway_name: Option<&str>) -> WebPageBrowsers {
    WebPageBrowsers {
        default_name: default_name.map(str::to_owned),
        gateway_name: gateway_name.map(str::to_owned),
        running: false,
    }
}

fn label(offer: Option<offer::WebBrowserOffer>) -> Option<String> {
    offer.map(|offer| offer.label)
}

#[test]
fn names_the_default_browser_for_a_page_reached_directly() {
    let direct = profile(None, &[], false);
    assert_eq!(
        label(web_browser_offer(
            &direct,
            Some(&browsers(Some("Edge"), Some("Chrome"))),
            true
        ))
        .as_deref(),
        Some("Open in Edge")
    );
    assert_eq!(
        label(web_browser_offer(
            &direct,
            Some(&browsers(None, None)),
            true
        ))
        .as_deref(),
        Some("Open in browser")
    );
    assert_eq!(
        label(web_browser_offer(&direct, None, true)).as_deref(),
        Some("Open in browser")
    );
}

#[test]
fn names_the_browser_that_will_take_the_proxy_for_a_page_behind_a_gateway() {
    let behind = profile(Some(a()), &[], false);
    assert_eq!(
        label(web_browser_offer(
            &behind,
            Some(&browsers(Some("Edge"), Some("Edge"))),
            true
        ))
        .as_deref(),
        Some("Open in Edge")
    );
    // Safari is the default: the page opens in the browser that can take a proxy.
    assert_eq!(
        label(web_browser_offer(
            &behind,
            Some(&browsers(None, Some("Chrome"))),
            true
        ))
        .as_deref(),
        Some("Open in Chrome")
    );
}

#[test]
fn offers_nothing_behind_a_gateway_when_no_browser_can_take_a_proxy() {
    let behind = profile(Some(a()), &[], false);
    assert_eq!(
        web_browser_offer(&behind, Some(&browsers(None, None)), true),
        None
    );
    assert_eq!(web_browser_offer(&behind, None, true), None);
}

#[test]
fn does_not_name_the_browser_when_the_route_decides_which_one_it_is() {
    assert_eq!(
        label(web_browser_offer(
            &profile(Some(a()), &[], true),
            Some(&browsers(Some("Edge"), Some("Chrome"))),
            true
        ))
        .as_deref(),
        Some("Open in browser")
    );
}

#[test]
fn always_offers_the_browser_where_none_can_be_started_for_a_page() {
    assert_eq!(
        label(web_browser_offer(
            &profile(Some(a()), &[], false),
            None,
            false
        ))
        .as_deref(),
        Some("Open in browser")
    );
}

// describe: a page that did not load

#[test]
fn says_what_went_wrong_and_through_which_gateway() {
    let failure = |code| LoadFailure {
        code,
        description: "ERR".into(),
        url: "https://ilo.lab/x".into(),
    };
    assert_eq!(
        load_failure_text(&failure(-105), Some("bastion-a")),
        "The name ilo.lab could not be found through bastion-a."
    );
    assert_eq!(
        load_failure_text(&failure(-102), None),
        "ilo.lab refused the connection."
    );
    assert_eq!(
        load_failure_text(&failure(-118), Some("bastion-a")),
        "ilo.lab did not answer through bastion-a."
    );
    assert_eq!(
        load_failure_text(&failure(-120), Some("bastion-a")),
        "The SSH gateway bastion-a could not connect to ilo.lab."
    );
    assert_eq!(
        load_failure_text(&failure(-130), Some("bastion-a")),
        "The route through bastion-a is no longer there."
    );
    assert_eq!(
        load_failure_text(&failure(-202), None),
        "The certificate of ilo.lab was not accepted."
    );
    assert_eq!(
        load_failure_text(&failure(-999), None),
        "ilo.lab could not be loaded."
    );
    assert_eq!(
        load_failure_text(&failure(-109), None),
        "ilo.lab cannot be reached."
    );
    assert_eq!(
        load_failure_text(&failure(-130), None),
        "ilo.lab cannot be reached."
    );
}

// describe: browser keys the app had no use for

fn key(name: &str, modifiers: &str) -> WebPageKey {
    WebPageKey {
        view_id: 7,
        key: name.into(),
        ctrl_key: modifiers.contains('C'),
        alt_key: modifiers.contains('A'),
        shift_key: modifiers.contains('S'),
        meta_key: modifiers.contains('M'),
        ..Default::default()
    }
}

#[test]
fn go_back_forward_and_reload_the_page_they_were_pressed_in() {
    let ran = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let count = |control| ran.borrow().iter().filter(|ran| **ran == control).count();
    let mut views = WebPageViews::default();
    let log = ran.clone();
    views.register(7, move |control| log.borrow_mut().push(control));
    // A mouse press inside a page is reported by its view; other views do not hear of it.
    views.press(8);
    assert_eq!(count(WebPageControl::Pressed), 0);
    views.press(7);
    assert_eq!(count(WebPageControl::Pressed), 1);
    assert!(views.run_key(&key("ArrowLeft", "A"), false));
    assert!(views.run_key(&key("ArrowRight", "A"), false));
    assert!(views.run_key(&key("F5", ""), false));
    assert!(views.run_key(&key("r", "M"), true));
    assert_eq!(count(WebPageControl::Back), 1);
    assert_eq!(count(WebPageControl::Forward), 1);
    assert_eq!(count(WebPageControl::Reload), 2);
    // Option+arrow moves by word on macOS, and a tab-moving chord is not a history key.
    assert!(!views.run_key(&key("ArrowLeft", "A"), true));
    assert!(!views.run_key(&key("ArrowLeft", "AS"), false));
    assert!(views.run_key(&key("[", "M"), true));
    assert_eq!(count(WebPageControl::Back), 2);
    // Ctrl+R is the browser's reload on Linux and Windows, not on macOS.
    assert!(!views.run_key(&key("r", "C"), true));
    assert!(!views.run_key(&key("a", ""), false));
    let other = WebPageKey {
        view_id: 8,
        ..key("F5", "")
    };
    assert!(!views.run_key(&other, false));
    views.unregister(7);
    assert!(!views.run_key(&key("F5", ""), false));
}

/// The chord a page reports for a key is the chord the app's keymap knows the key by.
#[test]
fn a_key_pressed_in_a_page_has_the_signature_of_the_same_key_pressed_in_the_window() {
    use crate::keymap::chords::{ChordEvent, event_signature};
    for (name, code, modifiers) in [
        ("T", "KeyT", "CS"),
        ("ArrowLeft", "ArrowLeft", "A"),
        ("PageDown", "PageDown", "C"),
        ("+", "Equal", "CS"),
        ("-", "Minus", "C"),
        ("/", "Slash", "C"),
        ("[", "BracketLeft", "M"),
        ("1", "Digit1", "A"),
        ("F5", "F5", ""),
    ] {
        let pressed = WebPageKey {
            code: code.into(),
            ..key(name, modifiers)
        };
        let event = ChordEvent {
            key: name.into(),
            code: code.into(),
            ctrl_key: pressed.ctrl_key,
            alt_key: pressed.alt_key,
            shift_key: pressed.shift_key,
            meta_key: pressed.meta_key,
        };
        assert_eq!(pressed.signature(), event_signature(&event), "{name}");
    }
}

// The session of a page (`routePage` and `prepareWebPage`).

impl SessionBridge for Deps {
    fn session(&mut self, _key: &str) -> Option<WebPageSession> {
        self.session.clone()
    }

    async fn forward_running(&mut self, forward_id: &str) -> bool {
        self.forwards.contains(&forward_id)
    }

    fn set_route(&mut self, route: WebPageRoute) -> Option<WebPageSession> {
        self.routes.push(route.clone());
        (!self.refuses_routes).then(|| WebPageSession {
            partition: muxus_webview::pages::web_page_partition(&route.key),
            proxy: route.proxy,
            forward_id: route.forward_id,
            gateway: route.gateway,
        })
    }
}

fn route(profile: &WebProfile, fresh: bool, deps: &mut Deps) -> Result<WebPageSession, RouteError> {
    block_on(route_page(
        profile,
        "p1",
        fresh,
        RouteOptions::default(),
        &mut |_| {},
        deps,
    ))
}

fn through(forward: &str) -> WebPageSession {
    WebPageSession {
        partition: "persist:muxus-web-p1".into(),
        proxy: Some("socks5://127.0.0.1:50123".into()),
        forward_id: Some(forward.into()),
        gateway: Some("bastion-a".into()),
    }
}

#[test]
fn a_page_gets_the_first_route_that_works_as_its_session() {
    let mut deps = Deps::default();
    assert_eq!(
        route(&profile(Some(a()), &[], false), false, &mut deps),
        Ok(through("f-bastion-a"))
    );
    assert_eq!(
        serde_json::to_value(&deps.routes).unwrap(),
        json!([{ "key": "p1", "proxy": "socks5://127.0.0.1:50123", "forwardId": "f-bastion-a", "gateway": "bastion-a" }])
    );
    let mut deps = Deps::default();
    route(&profile(None, &[], false), false, &mut deps).unwrap();
    assert_eq!(
        serde_json::to_value(&deps.routes).unwrap(),
        json!([{ "key": "p1" }])
    );
}

#[test]
fn the_route_the_other_tabs_use_is_kept_while_it_works() {
    let page = profile(Some(a()), &[], false);
    let mut deps = Deps {
        session: Some(through("f1")),
        forwards: vec!["f1"],
        ..Default::default()
    };
    assert_eq!(route(&page, false, &mut deps), Ok(through("f1")));
    assert!(deps.tried.is_empty());
    // A route that seems lost is looked for again from the top of the list.
    assert_eq!(route(&page, true, &mut deps), Ok(through("f-bastion-a")));
    assert_eq!(deps.tried, ["bastion-a"]);
    // So is one whose forward was stopped, or lost with its gateway.
    deps.forwards.clear();
    deps.tried.clear();
    assert_eq!(route(&page, false, &mut deps), Ok(through("f-bastion-a")));
    assert_eq!(deps.tried, ["bastion-a"]);
    // A direct session has nothing that could be lost.
    let mut deps = Deps {
        session: Some(WebPageSession {
            partition: "persist:muxus-web-p1".into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    route(&page, false, &mut deps).unwrap();
    assert!(deps.tried.is_empty());
}

#[test]
fn a_refused_route_says_that_the_address_cannot_be_shown() {
    let mut deps = Deps {
        refuses_routes: true,
        ..Default::default()
    };
    assert_eq!(
        route(&profile(None, &[], false), false, &mut deps),
        Err(failed("https://ilo.lab/ is not an address a tab can show."))
    );
}

#[test]
fn two_tabs_of_one_page_dial_once() {
    let mut preparing: Preparations<Result<u32, RouteError>> = Preparations::default();
    let (first, started) = preparing.join("p1");
    let started = started.expect("the first tab starts the search");
    let (second, again) = preparing.join("p1");
    assert!(again.is_none());
    let (other, other_started) = preparing.join("p2");
    assert!(other_started.is_some());
    preparing.finish("p1", started.serial, Ok(7));
    assert_eq!(first.result.try_recv(), Ok(Ok(7)));
    assert_eq!(second.result.try_recv(), Ok(Ok(7)));
    assert!(other.result.try_recv().is_err());
    assert!(!preparing.is_preparing("p1"));
    assert!(preparing.is_preparing("p2"));
}

#[test]
fn a_search_nobody_waits_for_is_given_up() {
    let mut preparing: Preparations<Result<u32, RouteError>> = Preparations::default();
    let (first, started) = preparing.join("p1");
    let started = started.unwrap();
    let (second, _) = preparing.join("p1");
    preparing.leave("p1", first.id);
    assert!(!started.cancel.is_cancelled());
    preparing.leave("p1", second.id);
    assert!(started.cancel.is_cancelled());
    // The next tab starts over, and the search that was given up tells nobody how it ended.
    let (third, restarted) = preparing.join("p1");
    let restarted = restarted.expect("a new search");
    preparing.finish("p1", started.serial, Ok(1));
    assert!(third.result.try_recv().is_err());
    preparing.finish("p1", restarted.serial, Err(failed("refused")));
    assert_eq!(third.result.try_recv(), Ok(Err(failed("refused"))));
}

// Handing a page to a browser (`openInBrowser`).

impl BrowserBridge for Deps {
    async fn browsers(&mut self, _key: &str) -> WebPageBrowsers {
        self.browsers.clone()
    }

    async fn open(&mut self, request: WebPageBrowserRequest) -> WebPageBrowserResult {
        self.opened.push(request);
        if self.browser_results.is_empty() {
            WebPageBrowserResult::Opened {
                browser: Some("Chrome".into()),
            }
        } else {
            self.browser_results.remove(0)
        }
    }
}

fn hand_over(
    profile: &WebProfile,
    deps: &mut Deps,
) -> Result<Option<offer::BrowserNotice>, RouteError> {
    block_on(open_in_browser(
        profile,
        "p1",
        "Rack 4 iLO",
        "https://ilo.lab/x",
        deps,
    ))
}

#[test]
fn a_page_reached_directly_goes_to_the_default_browser_without_a_word() {
    let mut deps = Deps::default();
    assert_eq!(hand_over(&profile(None, &[], false), &mut deps), Ok(None));
    assert_eq!(
        serde_json::to_value(&deps.opened).unwrap(),
        json!([{ "key": "p1", "url": "https://ilo.lab/x" }])
    );
}

#[test]
fn a_page_behind_a_gateway_goes_to_a_browser_on_its_proxy_and_says_so() {
    let mut deps = Deps::default();
    let notice = hand_over(&profile(Some(a()), &[], false), &mut deps)
        .unwrap()
        .unwrap();
    assert_eq!(
        notice.message,
        "“Rack 4 iLO” opened in Chrome through bastion-a."
    );
    assert_eq!(
        notice.detail,
        "It runs with a profile of its own, kept for this page. The route stops when that browser closes."
    );
    assert_eq!(
        serde_json::to_value(&deps.opened).unwrap(),
        json!([{ "key": "p1", "url": "https://ilo.lab/x", "proxy": "socks5://127.0.0.1:50123", "forwardId": "f-bastion-a" }])
    );
    assert_eq!(deps.destinations, [Some("Rack 4 iLO".to_owned())]);
}

#[test]
fn the_browser_that_is_open_for_a_page_gets_the_address_without_another_route() {
    let mut deps = Deps {
        browsers: WebPageBrowsers {
            running: true,
            ..Default::default()
        },
        ..Default::default()
    };
    assert_eq!(
        hand_over(&profile(Some(a()), &[], false), &mut deps),
        Ok(None)
    );
    assert!(deps.tried.is_empty());
    assert_eq!(
        serde_json::to_value(&deps.opened).unwrap(),
        json!([{ "key": "p1", "url": "https://ilo.lab/x", "reuse": true }])
    );
    // It closed meanwhile: the page is opened again.
    deps.opened.clear();
    deps.browser_results = vec![WebPageBrowserResult::refused(
        WebPageBrowserFailure::NotRunning,
        "The browser for this page is no longer open.",
    )];
    assert!(
        hand_over(&profile(Some(a()), &[], false), &mut deps)
            .unwrap()
            .is_some()
    );
    assert_eq!(deps.tried, ["bastion-a"]);
    assert_eq!(deps.opened.len(), 2);
}

#[test]
fn a_browser_that_could_not_be_started_is_an_error_naming_the_page() {
    let mut deps = Deps {
        browser_results: vec![WebPageBrowserResult::refused(
            WebPageBrowserFailure::NoBrowser,
            "No browser that can be given a proxy was found. Chrome, Edge, Brave, Vivaldi, Chromium and Firefox can.",
        )],
        ..Default::default()
    };
    assert_eq!(
        hand_over(&profile(Some(a()), &[], false), &mut deps),
        Err(failed(
            "“Rack 4 iLO” could not be opened in a browser: No browser that can be given a proxy was found. Chrome, Edge, Brave, Vivaldi, Chromium and Firefox can."
        ))
    );
}

// Saved pages.

fn page(gateway: Option<SshGateway>, open_in_browser: bool) -> SavedHostProfile {
    SavedHostProfile {
        id: "w1".into(),
        kind: SavedHostKind::Web,
        name: "Grafana".into(),
        profile: SavedHostSessionProfile::Web(WebProfile {
            url: "https://grafana.internal:3000".into(),
            ssh_gateway: gateway,
            open_in_browser: open_in_browser.then_some(true),
            ..Default::default()
        }),
        metadata: OpenSshProfileMetadata::default(),
        created_at: String::new(),
        updated_at: String::new(),
    }
}

#[test]
fn a_saved_page_is_shown_in_the_session_of_its_host() {
    let profile = saved_web_profile(&page(None, false)).unwrap();
    assert_eq!(profile.profile_id.as_deref(), Some("w1"));
    assert_eq!(web_page_key(&profile), "w1");
}

#[test]
fn a_page_set_to_open_in_the_browser_does_so_when_a_browser_can_take_it() {
    let found = browsers(Some("Edge"), None);
    assert!(web_host_opens_in_browser(&page(None, true), Some(&found)));
    assert!(web_host_opens_in_browser(&page(None, true), None));
    assert!(!web_host_opens_in_browser(&page(None, false), Some(&found)));
    // Behind a gateway that no installed browser can use, the page stays in its tab.
    assert!(!web_host_opens_in_browser(
        &page(Some(a()), true),
        Some(&found)
    ));
    assert!(web_host_opens_in_browser(
        &page(Some(a()), true),
        Some(&browsers(Some("Edge"), Some("Chrome")))
    ));
}

#[test]
fn dials_the_gateway_and_asks_for_an_independent_socks_proxy_on_any_port() {
    let gateway = SshGateway {
        target: "bastion-a".into(),
        profile_id: Some("p2".into()),
    };
    assert_eq!(
        serde_json::to_value(gateway_dial(&gateway)).unwrap(),
        json!({ "op": "dial", "profile": { "kind": "ssh", "target": "bastion-a", "profileId": "p2" } })
    );
    assert_eq!(
        serde_json::to_value(proxy_forward_request("c1")).unwrap(),
        json!({ "connId": "c1", "type": "dynamic", "bindPort": 0, "independent": true })
    );
}

/// The gateway signs in through the prompts, and the page's proxy carries a connection to
/// a name the gateway resolves.
#[test]
fn starts_a_socks_proxy_through_the_gateway() {
    use std::time::Duration;

    use muxus_core::api::ForwardLifecycle;
    use muxus_core::protocol::AuthPromptResponse;
    use muxus_session::{BackendOptions, RuntimeChoice};
    use muxus_ssh::testing::server::{ServerSpec, start as start_sshd};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let scratch = tempfile::tempdir().unwrap();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let server = runtime.block_on(start_sshd(
        ServerSpec::new()
            .password("pw")
            .methods(&[russh::MethodKind::Password]),
    ));
    let echo = runtime
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let echo_port = echo.local_addr().unwrap().port();
    runtime.spawn(async move {
        while let Ok((mut socket, _)) = echo.accept().await {
            tokio::spawn(async move {
                let mut buffer = [0u8; 64];
                while let Ok(read) = socket.read(&mut buffer).await {
                    if read == 0 || socket.write_all(&buffer[..read]).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    let home = scratch.path().join("home");
    std::fs::create_dir_all(home.join(".ssh")).unwrap();
    std::fs::write(
        home.join(".ssh/config"),
        format!(
            "Host bastion\n  HostName 127.0.0.1\n  User ops\n  Port {}\n",
            server.port()
        ),
    )
    .unwrap();
    let mut options = BackendOptions::sandbox(scratch.path().join("data"), &home);
    options.runtime = RuntimeChoice::Handle(runtime.handle().clone());
    let backend = runtime.block_on(Backend::start(options)).unwrap();

    let gateway = SshGateway {
        target: "bastion".into(),
        profile_id: None,
    };
    let asked = std::cell::RefCell::new(Vec::new());

    // A sign-in the person cancels ends the search instead of failing over.
    let declined = runtime.block_on(async {
        let mut ask = |prompt: DialPrompt| async move {
            match prompt {
                DialPrompt::HostKey(_) => DialAnswer::HostKey(true),
                DialPrompt::Auth(_) => DialAnswer::Auth(None),
            }
        };
        start_proxy(&backend, &gateway, None, &mut |_| {}, None, &mut ask).await
    });
    assert!(
        matches!(declined, Err(RouteError::Stopped(_))),
        "{declined:?}"
    );
    // A search nobody waits for any more starts no proxy.
    let cancel = Cancel::new();
    cancel.cancel();
    let cancelled = runtime.block_on(async {
        let mut ask = |prompt: DialPrompt| async move {
            match prompt {
                DialPrompt::HostKey(_) => DialAnswer::HostKey(true),
                DialPrompt::Auth(_) => DialAnswer::Auth(Some(AuthPromptResponse {
                    answers: vec!["pw".into()],
                    remember_password: None,
                    skipped: None,
                })),
            }
        };
        start_proxy(
            &backend,
            &gateway,
            None,
            &mut |_| {},
            Some(&cancel),
            &mut ask,
        )
        .await
    });
    assert_eq!(cancelled, Err(RouteError::cancelled()));
    assert!(runtime.block_on(backend.forwards(None)).unwrap().is_empty());

    let proxy = runtime
        .block_on(async {
            let mut ask = |prompt: DialPrompt| {
                asked.borrow_mut().push(match &prompt {
                    DialPrompt::HostKey(challenge) => challenge.destination.clone(),
                    DialPrompt::Auth(info) => info.destination.clone(),
                });
                async move {
                    match prompt {
                        DialPrompt::HostKey(_) => DialAnswer::HostKey(true),
                        DialPrompt::Auth(_) => DialAnswer::Auth(Some(AuthPromptResponse {
                            answers: vec!["pw".into()],
                            remember_password: None,
                            skipped: None,
                        })),
                    }
                }
            };
            start_proxy(
                &backend,
                &gateway,
                Some("Rack 4 iLO"),
                &mut |_| {},
                None,
                &mut ask,
            )
            .await
        })
        .unwrap();
    // The gateway's questions say what it is the gateway for.
    assert!(!asked.borrow().is_empty());
    assert!(
        asked
            .borrow()
            .iter()
            .all(|destination| destination.as_deref() == Some("Rack 4 iLO"))
    );
    assert!(proxy.port > 0);
    let forwards = runtime.block_on(backend.forwards(None)).unwrap();
    assert_eq!(forwards.len(), 1);
    assert_eq!(forwards[0].id, proxy.forward_id);
    assert_eq!(forwards[0].bind_port, proxy.port);
    assert_eq!(forwards[0].lifecycle, ForwardLifecycle::Independent);
    assert!(runtime.block_on(forward_running(&backend, &proxy.forward_id)));

    // SOCKS5 CONNECT by name: `localhost` resolves on the gateway's side.
    let echoed = runtime.block_on(async {
        let mut socket = tokio::net::TcpStream::connect(("127.0.0.1", proxy.port))
            .await
            .unwrap();
        socket.write_all(&[5, 1, 0]).await.unwrap();
        let mut choice = [0u8; 2];
        socket.read_exact(&mut choice).await.unwrap();
        assert_eq!(choice, [5, 0]);
        let mut request = vec![5, 1, 0, 3, 9];
        request.extend_from_slice(b"localhost");
        request.extend_from_slice(&echo_port.to_be_bytes());
        socket.write_all(&request).await.unwrap();
        let mut reply = [0u8; 10];
        tokio::time::timeout(Duration::from_secs(10), socket.read_exact(&mut reply))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(reply[1], 0, "SOCKS reply {reply:?}");
        socket.write_all(b"ping").await.unwrap();
        let mut buffer = [0u8; 4];
        tokio::time::timeout(Duration::from_secs(10), socket.read_exact(&mut buffer))
            .await
            .unwrap()
            .unwrap();
        buffer
    });
    assert_eq!(&echoed, b"ping");

    // Closing the page stops it.
    runtime
        .block_on(backend.stop_forward(&proxy.forward_id))
        .unwrap();
    assert!(!runtime.block_on(forward_running(&backend, &proxy.forward_id)));
    runtime.block_on(backend.shutdown());
}
