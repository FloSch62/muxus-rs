//! Saved web pages (`client/src/web-hosts.ts`). A page is shown in a tab, in a session of its
//! own (see `muxus_webview`); it can also be handed to a browser of the computer. Either way
//! the page needs a route first: straight from this computer, or through an SSH gateway,
//! where Muxus connects to the gateway (asking for passwords and host keys like a tunnel
//! does) and starts a SOCKS5 forward on a free local port that carries every request of the
//! page.

pub mod failure;
pub mod offer;
pub mod prepare;
pub mod routes;
pub mod views;

use std::cell::Cell;
use std::future::Future;

use muxus_core::api::{ForwardRequest, ForwardStatus, ForwardType, SavedHostProfile};
use muxus_core::protocol::{
    SavedHostSessionProfile, SshGateway, SshProfile, TerminalClientMessage, WebProfile,
};
use muxus_session::Backend;

use crate::features::forwarding::start::{DialAnswer, DialPrompt, dial_connection};
use routes::{Cancel, RouteDeps, RouteError};

/// Whether pages can be shown in tabs here (`webTabsAvailable`): only a build with the page
/// views can.
pub fn web_tabs_available() -> bool {
    muxus_webview::AVAILABLE
}

/// A SOCKS5 forward started for a page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageProxy {
    pub forward_id: String,
    pub port: u16,
}

/// The page a saved host shows, in the session named after the host
/// (`{ ...host.profile, profileId: host.id }`).
pub fn saved_web_profile(host: &SavedHostProfile) -> Option<WebProfile> {
    match &host.profile {
        SavedHostSessionProfile::Web(profile) => Some(WebProfile {
            profile_id: Some(host.id.clone()),
            ..profile.clone()
        }),
        _ => None,
    }
}

/// The dial for a gateway: the saved SSH host or ssh_config alias it names.
pub fn gateway_dial(gateway: &SshGateway) -> TerminalClientMessage {
    let mut profile = SshProfile::new(gateway.target.clone());
    profile.profile_id = gateway.profile_id.clone();
    TerminalClientMessage::Dial {
        profile,
        quiet: None,
    }
}

/// The SOCKS5 forward a page goes through: on a free local port, independent of terminal tabs
/// on the same connection, so closing one does not stop the page's proxy.
pub fn proxy_forward_request(conn_id: &str) -> ForwardRequest {
    ForwardRequest {
        conn_id: conn_id.to_owned(),
        kind: ForwardType::Dynamic,
        bind_port: 0,
        target_host: None,
        target_port: None,
        tunnel_id: None,
        independent: Some(true),
    }
}

/// `startProxy`: dial the gateway and start a SOCKS5 forward on a free local port. `ask`
/// answers the gateway's sign-in questions, which name `destination` as what the gateway is
/// for; a dial that fails takes its questions with it. An answer of "no" from the person is
/// not a failure another gateway should paper over: it ends the search.
pub async fn start_proxy<A, F>(
    backend: &Backend,
    gateway: &SshGateway,
    destination: Option<&str>,
    on_status: &mut dyn FnMut(String),
    signal: Option<&Cancel>,
    ask: &mut A,
) -> Result<PageProxy, RouteError>
where
    A: FnMut(DialPrompt) -> F,
    F: Future<Output = DialAnswer>,
{
    let cancelled = || signal.is_some_and(Cancel::is_cancelled);
    let stopped = Cell::new(false);
    let asked = |prompt: DialPrompt| {
        let prompt = match prompt {
            DialPrompt::Auth(mut info) => {
                if info.host.as_deref().is_some_and(|host| !host.is_empty()) {
                    info.destination = destination.map(str::to_owned);
                }
                DialPrompt::Auth(info)
            }
            DialPrompt::HostKey(mut challenge) => {
                challenge.destination = destination.map(str::to_owned);
                DialPrompt::HostKey(challenge)
            }
        };
        let answer = ask(prompt);
        let stopped = &stopped;
        async move {
            let answer = answer.await;
            if matches!(answer, DialAnswer::Auth(None) | DialAnswer::HostKey(false)) && !cancelled()
            {
                stopped.set(true);
            }
            answer
        }
    };
    let dialed = dial_connection(
        backend,
        gateway_dial(gateway),
        |message| on_status(message),
        asked,
    )
    .await;
    let (dialed, conn_id) = match dialed {
        Ok(dialed) => dialed,
        Err(message) if stopped.get() => return Err(RouteError::Stopped(message)),
        Err(message) => return Err(RouteError::Failed(message)),
    };
    if cancelled() {
        // Nobody waits for this route any more.
        dialed.close();
        return Err(RouteError::cancelled());
    }
    let started = backend
        .start_forward(proxy_forward_request(&conn_id))
        .await
        .map_err(|error| RouteError::Failed(error.message));
    // The forward holds its own lease on the connection now.
    dialed.close();
    let started = started?;
    Ok(PageProxy {
        forward_id: started.id,
        port: started.bind_port,
    })
}

/// The routes of this computer: its backend dials the gateways, and `ask` puts their
/// sign-in questions to the person.
pub struct SystemRoutes<A> {
    pub backend: Backend,
    pub ask: A,
}

impl<A, F> RouteDeps for SystemRoutes<A>
where
    A: FnMut(DialPrompt) -> F,
    F: Future<Output = DialAnswer>,
{
    async fn reachable(&mut self, host: &str, port: u16, _signal: Option<&Cancel>) -> bool {
        // Not knowing is no reason to skip the gateways.
        self.backend
            .reachable(host, port)
            .await
            .is_ok_and(|answer| answer.reachable)
    }

    async fn start_proxy(
        &mut self,
        gateway: &SshGateway,
        destination: Option<&str>,
        on_status: &mut dyn FnMut(String),
        signal: Option<&Cancel>,
    ) -> Result<PageProxy, RouteError> {
        start_proxy(
            &self.backend,
            gateway,
            destination,
            on_status,
            signal,
            &mut self.ask,
        )
        .await
    }
}

/// Whether a page's forward still runs: it may have been stopped from the forwarding panel,
/// or lost with its gateway.
pub async fn forward_running(backend: &Backend, forward_id: &str) -> bool {
    backend.forwards(None).await.is_ok_and(|forwards| {
        forwards
            .iter()
            .any(|forward| forward.id == forward_id && forward.status == ForwardStatus::Active)
    })
}

/// The page a saved host opens: its address and the gateway it goes through.
pub fn web_page(host: &SavedHostProfile) -> Option<(&str, Option<&SshGateway>)> {
    match &host.profile {
        SavedHostSessionProfile::Web(profile) => {
            Some((profile.url.as_str(), profile.ssh_gateway.as_ref()))
        }
        _ => None,
    }
}

/// What the page window is asked to show (`bridge.openWebWindow({ key, url, title, … })`).
pub fn window_request(
    host: &SavedHostProfile,
    proxy: Option<&PageProxy>,
) -> Option<serde_json::Value> {
    let (url, _) = web_page(host)?;
    let mut request = serde_json::json!({
        "key": host.id,
        "url": url,
        "title": crate::hosts::saved::saved_host_display_name(host),
    });
    if let Some(proxy) = proxy {
        request["proxy"] = muxus_webview::proxy_url(proxy.port).into();
        request["forwardId"] = proxy.forward_id.clone().into();
    }
    Some(request)
}

/// The error for a page the window refused.
pub fn refused_message(host: &SavedHostProfile) -> String {
    let url = web_page(host).map(|(url, _)| url).unwrap_or_default();
    format!(
        "“{}” cannot be opened: {url} is not an address a browser window can show.",
        crate::hosts::saved::saved_host_display_name(host)
    )
}

/// Without a page window a browser cannot be given a proxy: say where the page's proxy runs.
pub fn browser_proxy_notice(title: &str, port: u16, url: &str) -> String {
    format!(
        "SOCKS5 proxy for “{title}” is running on 127.0.0.1:{port}. Set it as your browser's SOCKS5 proxy (with remote DNS) and open {url}. Stop it in the forwarding panel."
    )
}

#[cfg(test)]
mod tests;
