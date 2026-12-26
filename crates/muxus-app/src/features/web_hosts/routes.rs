//! The routes of a saved page (`client/src/web-hosts.ts`): straight from this computer, or
//! through an SSH gateway, where Muxus connects to the gateway (asking for passwords and host
//! keys like a tunnel does) and starts a SOCKS5 forward on a free local port that carries
//! every request of the page.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use muxus_core::gateways::{gateway_candidates, gateway_retry_status, stops_fallback};
use muxus_core::protocol::{SshGateway, WebProfile};

use super::PageProxy;

/// A way to reach a page: from this computer, or through an SSH host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebRouteCandidate {
    Direct,
    Gateway(SshGateway),
}

/// The route a page was given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebRoute {
    Direct,
    Gateway {
        gateway: SshGateway,
        forward_id: String,
        port: u16,
    },
}

/// The routes of a page in the order they are tried: its gateway, then the fallback
/// gateways, with a direct connection before them when the page asks for it. A page without
/// a gateway is only ever reached directly.
pub fn web_route_candidates(profile: &WebProfile) -> Vec<WebRouteCandidate> {
    let gateways = gateway_candidates(
        profile.ssh_gateway.as_ref(),
        profile.ssh_gateway_fallbacks.as_deref(),
    );
    if gateways.is_empty() {
        return vec![WebRouteCandidate::Direct];
    }
    let direct = (profile.direct_first == Some(true)).then_some(WebRouteCandidate::Direct);
    direct
        .into_iter()
        .chain(gateways.into_iter().map(WebRouteCandidate::Gateway))
        .collect()
}

/// The host and port a page's address names, as a TCP connection needs them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebAddress {
    /// As a URL writes it: an IPv6 address keeps its brackets.
    pub host: String,
    pub port: u16,
}

/// `webAddress`: `None` for anything that is not an http(s) address with a host.
pub fn web_address(url: &str) -> Option<WebAddress> {
    let parsed = url::Url::parse(url).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed.host_str().filter(|host| !host.is_empty())?;
    Some(WebAddress {
        host: host.to_owned(),
        port: parsed.port_or_known_default()?,
    })
}

/// Why a page got no route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteError {
    /// `RouteStopped`: a route search the person ended, by a cancelled sign-in or a refused
    /// host key, or one nobody waits for any more.
    Stopped(String),
    Failed(String),
}

impl RouteError {
    pub fn cancelled() -> Self {
        RouteError::Stopped("cancelled".into())
    }

    pub fn message(&self) -> &str {
        match self {
            RouteError::Stopped(message) | RouteError::Failed(message) => message,
        }
    }

    pub fn is_stopped(&self) -> bool {
        matches!(self, RouteError::Stopped(_))
    }
}

impl std::fmt::Display for RouteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

/// Gives up on a search in progress, sign-in prompts included (an `AbortSignal`).
#[derive(Debug, Clone)]
pub struct Cancel {
    cancelled: Arc<AtomicBool>,
    /// Never sent on: it closes when the search is given up.
    closed: (async_channel::Sender<()>, async_channel::Receiver<()>),
}

impl Default for Cancel {
    fn default() -> Self {
        Self {
            cancelled: Arc::default(),
            closed: async_channel::bounded(1),
        }
    }
}

impl Cancel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.closed.0.close();
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    /// Returns once the search was given up.
    pub async fn cancelled(&self) {
        let _ = self.closed.1.recv().await;
    }
}

/// What a route search asks of the rest of Muxus (`RouteDeps`).
pub trait RouteDeps {
    /// Whether the address answers from this computer.
    fn reachable(
        &mut self,
        host: &str,
        port: u16,
        signal: Option<&Cancel>,
    ) -> impl Future<Output = bool>;

    /// Dial the gateway and start the page's proxy on it. `destination` is what the
    /// gateway's sign-in names: the page, or its host.
    fn start_proxy(
        &mut self,
        gateway: &SshGateway,
        destination: Option<&str>,
        on_status: &mut dyn FnMut(String),
        signal: Option<&Cancel>,
    ) -> impl Future<Output = Result<PageProxy, RouteError>>;
}

/// What a search is told (`RouteOptions`).
#[derive(Default)]
pub struct RouteOptions<'a> {
    /// What the page is called, for a gateway's sign-in to name. Its address, if left out.
    pub title: Option<&'a str>,
    /// Gives up on a search in progress, sign-in prompts included.
    pub signal: Option<&'a Cancel>,
}

/// Find the first route that works. A direct connection is tested only when a gateway could
/// take over: with nothing to fall back to, the page itself says what is wrong with it. A
/// gateway that fails passes the attempt to the next one; a cancelled sign-in or a refused
/// host key stops there, since the person chose to stop. The last failure is returned.
pub async fn find_web_route<D: RouteDeps>(
    profile: &WebProfile,
    options: RouteOptions<'_>,
    on_status: &mut dyn FnMut(String),
    deps: &mut D,
) -> Result<WebRoute, RouteError> {
    let signal = options.signal;
    let candidates = web_route_candidates(profile);
    let address = web_address(&profile.url);
    let mut index = 0;
    loop {
        let candidate = &candidates[index];
        let next = match candidates.get(index + 1) {
            Some(WebRouteCandidate::Gateway(gateway)) => Some(gateway),
            _ => None,
        };
        index += 1;
        if signal.is_some_and(Cancel::is_cancelled) {
            return Err(RouteError::cancelled());
        }
        let gateway = match candidate {
            WebRouteCandidate::Direct => {
                let (Some(next), Some(address)) = (next, &address) else {
                    return Ok(WebRoute::Direct);
                };
                on_status(format!("Trying {} from this computer …", address.host));
                if deps.reachable(&address.host, address.port, signal).await {
                    return Ok(WebRoute::Direct);
                }
                on_status(format!(
                    "{} does not answer from this computer — trying the SSH gateway {} …",
                    address.host, next.target
                ));
                continue;
            }
            WebRouteCandidate::Gateway(gateway) => gateway,
        };
        on_status(format!(
            "Connecting to the SSH gateway {} …",
            gateway.target
        ));
        let destination = options
            .title
            .or(address.as_ref().map(|address| address.host.as_str()));
        match deps
            .start_proxy(gateway, destination, on_status, signal)
            .await
        {
            Ok(proxy) => {
                return Ok(WebRoute::Gateway {
                    gateway: gateway.clone(),
                    forward_id: proxy.forward_id,
                    port: proxy.port,
                });
            }
            Err(error) => {
                let Some(next) = next else {
                    return Err(error);
                };
                if signal.is_some_and(Cancel::is_cancelled)
                    || error.is_stopped()
                    || stops_fallback(error.message())
                {
                    return Err(error);
                }
                on_status(gateway_retry_status(
                    &gateway.target,
                    error.message(),
                    &next.target,
                ));
            }
        }
    }
}

/// The session a page is shown in: one per saved host, so its tabs share the logins and the
/// route. A page opened by its address alone gets a session named after the site.
pub fn web_page_key(profile: &WebProfile) -> String {
    if let Some(id) = &profile.profile_id
        && muxus_webview::pages::is_page_key(id)
    {
        return id.clone();
    }
    // An address that cannot be read still gets a stable name.
    let origin = url::Url::parse(&profile.url)
        .map(|url| url.origin().ascii_serialization())
        .unwrap_or_else(|_| profile.url.clone());
    // FNV-1a: a short stable name, not a secret.
    let mut hash: u32 = 0x811c_9dc5;
    for unit in origin.encode_utf16() {
        hash ^= u32::from(unit);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    format!("site-{}", base36(hash))
}

/// `Number.prototype.toString(36)`.
fn base36(mut value: u32) -> String {
    if value == 0 {
        return "0".into();
    }
    let mut digits = Vec::new();
    while value > 0 {
        digits.push(char::from_digit(value % 36, 36).unwrap_or('0'));
        value /= 36;
    }
    digits.iter().rev().collect()
}
