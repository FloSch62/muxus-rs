//! Handing a page to a browser of this computer (`webBrowserOffer`, `openInBrowser` in
//! `client/src/web-hosts.ts`).

use muxus_core::api::SavedHostProfile;
use muxus_core::protocol::{SavedHostSessionProfile, WebProfile};
use muxus_core::web_pages::{WebPageBrowserRequest, WebPageBrowserResult, WebPageBrowsers};

use super::routes::{RouteDeps, RouteError, RouteOptions, WebRoute, find_web_route};

/// How a page would open in a browser of this computer, and under which name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebBrowserOffer {
    /// "Open in Chrome", or "Open in browser" when the browser is not a known one.
    pub label: String,
}

fn offer(label: impl Into<String>) -> Option<WebBrowserOffer> {
    Some(WebBrowserOffer {
        label: label.into(),
    })
}

/// Whether a page can be handed to a browser, and what to call it. A page reached directly
/// opens in the default browser. A page behind a gateway needs a browser that takes a proxy
/// for one profile; without one it can still be tried when the page asks for a direct
/// connection first. `desktop` is false where no browser can be started for a page: there
/// the page is always offered to the default one.
pub fn web_browser_offer(
    profile: &WebProfile,
    browsers: Option<&WebPageBrowsers>,
    desktop: bool,
) -> Option<WebBrowserOffer> {
    if !desktop {
        return offer("Open in browser");
    }
    fn named(name: &Option<String>) -> Option<&str> {
        name.as_deref().filter(|name| !name.is_empty())
    }
    if profile.ssh_gateway.is_none() {
        return match browsers.and_then(|browsers| named(&browsers.default_name)) {
            Some(name) => offer(format!("Open in {name}")),
            None => offer("Open in browser"),
        };
    }
    let browsers = browsers?;
    let gateway_name = named(&browsers.gateway_name);
    if profile.direct_first == Some(true) {
        // Which browser it will be depends on the route that answers.
        return (gateway_name.is_some() || named(&browsers.default_name).is_some())
            .then(|| offer("Open in browser"))
            .flatten();
    }
    gateway_name.and_then(|name| offer(format!("Open in {name}")))
}

/// Whether opening a saved page starts a browser instead of a tab: the page asks for it, and
/// a browser of this computer can take it. A page behind a gateway that no installed browser
/// can use stays in its tab.
pub fn web_host_opens_in_browser(
    host: &SavedHostProfile,
    browsers: Option<&WebPageBrowsers>,
) -> bool {
    let SavedHostSessionProfile::Web(profile) = &host.profile else {
        return false;
    };
    profile.open_in_browser == Some(true) && web_browser_offer(profile, browsers, true).is_some()
}

/// The desktop's side of handing a page to a browser (`webPageBrowsers` and
/// `openWebPageInBrowser` of the bridge).
pub trait BrowserBridge {
    fn browsers(&mut self, key: &str) -> impl Future<Output = WebPageBrowsers>;
    fn open(
        &mut self,
        request: WebPageBrowserRequest,
    ) -> impl Future<Output = WebPageBrowserResult>;
}

/// What is said once a page went to a browser through a gateway.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserNotice {
    pub message: String,
    pub detail: String,
}

/// `openInBrowser`: hand the page to the browser that is open for it, or find its route and
/// start one. `url` is the address to show when it is not the saved one, such as the page a
/// tab is on.
pub async fn open_in_browser<D: RouteDeps + BrowserBridge>(
    profile: &WebProfile,
    key: &str,
    title: &str,
    url: &str,
    deps: &mut D,
) -> Result<Option<BrowserNotice>, RouteError> {
    if deps.browsers(key).await.running {
        let reused = deps
            .open(WebPageBrowserRequest {
                key: key.to_owned(),
                url: url.to_owned(),
                reuse: Some(true),
                ..Default::default()
            })
            .await;
        if reused.is_ok() {
            return Ok(None);
        }
        // It closed meanwhile: open it again below.
    }
    let options = RouteOptions {
        title: Some(title),
        signal: None,
    };
    let route = find_web_route(profile, options, &mut |_| {}, deps).await?;
    let mut request = WebPageBrowserRequest {
        key: key.to_owned(),
        url: url.to_owned(),
        ..Default::default()
    };
    if let WebRoute::Gateway {
        forward_id, port, ..
    } = &route
    {
        request.proxy = Some(muxus_webview::proxy_url(*port));
        request.forward_id = Some(forward_id.clone());
    }
    let browser = match deps.open(request).await {
        WebPageBrowserResult::Opened { browser } => browser,
        WebPageBrowserResult::Refused { message, .. } => {
            return Err(RouteError::Failed(format!(
                "“{title}” could not be opened in a browser: {message}"
            )));
        }
    };
    Ok(match route {
        WebRoute::Direct => None,
        WebRoute::Gateway { gateway, .. } => Some(BrowserNotice {
            message: format!(
                "“{title}” opened in {} through {}.",
                browser.as_deref().unwrap_or("a browser"),
                gateway.target
            ),
            detail: "It runs with a profile of its own, kept for this page. The route stops when that browser closes.".into(),
        }),
    })
}
