//! Giving a page's session a route (`prepareWebPage` and `routePage` in
//! `client/src/web-hosts.ts`).

use std::collections::HashMap;

use muxus_core::protocol::WebProfile;
use muxus_core::web_pages::{WebPageRoute, WebPageSession};

use super::routes::{Cancel, RouteDeps, RouteError, RouteOptions, WebRoute, find_web_route};

/// The desktop's side of a page's session (`webPageSession` and `setWebPageRoute` of the
/// bridge, and the list of forwards).
pub trait SessionBridge {
    /// The session of a page some tab is showing.
    fn session(&mut self, key: &str) -> Option<WebPageSession>;
    /// Whether the forward behind a session's proxy still runs.
    fn forward_running(&mut self, forward_id: &str) -> impl Future<Output = bool>;
    /// Set the route of the page's session; `None` for a route that was refused, whose
    /// forward is stopped by then.
    fn set_route(&mut self, route: WebPageRoute) -> Option<WebPageSession>;
}

/// `routePage`: the route the page's other tabs already use is kept while it works; `fresh`
/// looks for one again from the top of the list, for a route that seems lost.
pub async fn route_page<D: RouteDeps + SessionBridge>(
    profile: &WebProfile,
    key: &str,
    fresh: bool,
    options: RouteOptions<'_>,
    on_status: &mut dyn FnMut(String),
    deps: &mut D,
) -> Result<WebPageSession, RouteError> {
    if !fresh && let Some(current) = deps.session(key) {
        let alive = match &current.forward_id {
            Some(forward_id) => deps.forward_running(forward_id).await,
            None => true,
        };
        if alive {
            return Ok(current);
        }
    }
    let route = find_web_route(profile, options, on_status, deps).await?;
    let route = match route {
        WebRoute::Direct => WebPageRoute {
            key: key.to_owned(),
            ..Default::default()
        },
        WebRoute::Gateway {
            gateway,
            forward_id,
            port,
        } => WebPageRoute {
            key: key.to_owned(),
            proxy: Some(muxus_webview::proxy_url(port)),
            forward_id: Some(forward_id),
            gateway: Some(gateway.target),
        },
    };
    // A refused route has already had its forward stopped.
    deps.set_route(route).ok_or_else(|| {
        RouteError::Failed(format!("{} is not an address a tab can show.", profile.url))
    })
}

/// What a tab that waits for a page's session holds.
pub struct Waiter<T> {
    pub id: u64,
    /// The session, or why there is none; it closes without either when the wait was left.
    pub result: async_channel::Receiver<T>,
}

/// The work a first waiter starts: it ends with [`Preparations::finish`].
pub struct Started {
    pub serial: u64,
    /// Set off when nobody waits any more: stop dialing and take back the prompts.
    pub cancel: Cancel,
}

struct Preparation<T> {
    serial: u64,
    cancel: Cancel,
    waiting: Vec<(u64, async_channel::Sender<T>)>,
}

/// Sessions being prepared, so two tabs of one page dial once (`preparing`).
pub struct Preparations<T> {
    preparing: HashMap<String, Preparation<T>>,
    next: u64,
}

impl<T> Default for Preparations<T> {
    fn default() -> Self {
        Self {
            preparing: HashMap::new(),
            next: 1,
        }
    }
}

impl<T: Clone> Preparations<T> {
    fn next_id(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    /// Wait for the page's session. The first to wait is told to start the work.
    pub fn join(&mut self, key: &str) -> (Waiter<T>, Option<Started>) {
        let id = self.next_id();
        let (sender, result) = async_channel::bounded(1);
        let started = if self.preparing.contains_key(key) {
            None
        } else {
            let started = Started {
                serial: self.next_id(),
                cancel: Cancel::new(),
            };
            self.preparing.insert(
                key.to_owned(),
                Preparation {
                    serial: started.serial,
                    cancel: started.cancel.clone(),
                    waiting: Vec::new(),
                },
            );
            Some(started)
        };
        if let Some(preparation) = self.preparing.get_mut(key) {
            preparation.waiting.push((id, sender));
        }
        (Waiter { id, result }, started)
    }

    /// A waiter gave up. Nobody waits for it any more: the work is cancelled, and the next
    /// to ask starts over.
    pub fn leave(&mut self, key: &str, waiter: u64) {
        let Some(preparation) = self.preparing.get_mut(key) else {
            return;
        };
        preparation.waiting.retain(|(id, _)| *id != waiter);
        if preparation.waiting.is_empty() {
            preparation.cancel.cancel();
            self.preparing.remove(key);
        }
    }

    /// The work ended: everyone who still waits for it gets its result. A preparation that
    /// was given up meanwhile has nobody to tell.
    pub fn finish(&mut self, key: &str, serial: u64, result: T) {
        if self
            .preparing
            .get(key)
            .is_none_or(|preparation| preparation.serial != serial)
        {
            return;
        }
        if let Some(preparation) = self.preparing.remove(key) {
            for (_, waiter) in preparation.waiting {
                let _ = waiter.try_send(result.clone());
            }
        }
    }

    /// Whether a page's session is being prepared.
    pub fn is_preparing(&self, key: &str) -> bool {
        self.preparing.contains_key(key)
    }
}
