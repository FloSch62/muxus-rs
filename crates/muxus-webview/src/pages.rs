//! Saved web pages shown inside Muxus tabs (`electron/src/web-pages.ts`): what a window may
//! ask for, and the sessions of the pages that are open.
//!
//! Every saved page has one session: its own cookie jar and storage, named after the host, so
//! logins survive and are never shared with another page or with Muxus. The session also
//! holds the page's route. With a gateway, every request, DNS lookups included, goes through
//! a SOCKS5 forward on that SSH host; names only the gateway knows resolve there.
//!
//! In Electron a session is a partition of the one browser; here it is a process of its own
//! (see [`crate::protocol`]) that shows the page's views, one for each tab.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use muxus_core::web_pages::{WebPageRoute, WebPageSession};
use serde_json::Value;

use crate::request::{is_forward_id, is_proxy, is_window_key, is_window_url};

const PARTITION_PREFIX: &str = "persist:muxus-web-";
/// A route waits this long for its first view before it is given up.
pub const FIRST_VIEW_GRACE: Duration = Duration::from_secs(30);
/// A session outlives its last view by this much, so a tab that moves to another window
/// keeps its route.
pub const LAST_VIEW_GRACE: Duration = Duration::from_secs(5);
const MAX_SHORTCUTS: usize = 2_000;

/// The name of a page's session, which a view must name to be let in.
pub fn web_page_partition(key: &str) -> String {
    format!("{PARTITION_PREFIX}{key}")
}

/// `isPageKey`: a saved host ID, or the name of a site.
pub fn is_page_key(value: &str) -> bool {
    is_window_key(value)
}

/// `isPageProxy`: a local SOCKS5 forward.
pub fn is_page_proxy(value: &str) -> bool {
    is_proxy(value)
}

/// `isWebUrl`: an address a page's view may show.
pub fn is_web_url(value: &str) -> bool {
    is_window_url(value)
}

/// `parseWebPageRoute`: the route a window sets, or `None` for one that must not be set.
pub fn parse_web_page_route(value: &Value) -> Option<WebPageRoute> {
    let object = value.as_object()?;
    // `undefined` is fine for the optional fields; anything else must be a valid string.
    let optional = |name: &str, valid: &dyn Fn(&str) -> bool| -> Result<Option<String>, ()> {
        match object.get(name) {
            None => Ok(None),
            Some(Value::String(text)) if valid(text) => Ok(Some(text.clone())),
            Some(_) => Err(()),
        }
    };
    let key = object
        .get("key")
        .and_then(Value::as_str)
        .filter(|key| is_page_key(key))?;
    let proxy = optional("proxy", &is_page_proxy).ok()?;
    let forward_id = optional("forwardId", &is_forward_id).ok()?;
    let gateway = optional("gateway", &|gateway| {
        !gateway.is_empty() && muxus_core::js::utf16_len(gateway) <= 500
    })
    .ok()?;
    // A forward or a gateway without the proxy they belong to means nothing.
    if proxy.is_none() && (forward_id.is_some() || gateway.is_some()) {
        return None;
    }
    Some(WebPageRoute {
        key: key.to_owned(),
        proxy,
        forward_id,
        gateway,
    })
}

/// The forward a rejected request names, so it can be stopped instead of leaking.
pub fn forward_of_request(value: &Value) -> Option<String> {
    crate::request::refused_forward_id(value)
}

/// `admitWebview`: the views a window may attach are those of a page whose session a tab has
/// set up, at an http(s) address. Electron also fixes every preference of the view that could
/// reach beyond the page; here a view has none of them to begin with (no preload, no Node, a
/// process apart from the app's).
pub fn admit_view(partition: &str, src: &str, known: impl Fn(&str) -> bool) -> bool {
    let Some(key) = partition.strip_prefix(PARTITION_PREFIX) else {
        return false;
    };
    is_page_key(key) && known(key) && is_web_url(src)
}

/// `muxus:web:shortcuts`: the chords of the app's own commands a window names, as far as
/// they can be chords.
pub fn reserved_chords(value: &Value) -> Vec<String> {
    let Some(chords) = value.as_array() else {
        return Vec::new();
    };
    chords
        .iter()
        .filter_map(Value::as_str)
        .filter(|chord| muxus_core::js::utf16_len(chord) <= 64)
        .take(MAX_SHORTCUTS)
        .map(str::to_owned)
        .collect()
}

struct PageSession {
    proxy: Option<String>,
    forward_id: Option<String>,
    gateway: Option<String>,
    /// The views showing the page.
    views: usize,
    /// When the session is given up, while it has no view.
    release_at: Option<Instant>,
}

impl PageSession {
    fn describe(&self, key: &str) -> WebPageSession {
        WebPageSession {
            partition: web_page_partition(key),
            proxy: self.proxy.clone(),
            forward_id: self.forward_id.clone(),
            gateway: self.gateway.clone(),
        }
    }
}

/// A session that ended: what it showed closes, and its route stops.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleasedSession {
    pub key: String,
    /// The forward behind its proxy, to stop now.
    pub forward_id: Option<String>,
}

/// The sessions of the pages that are open (`sessions` in `web-pages.ts`). Time is handed in,
/// so the one who owns the sessions decides when to look for those that are due
/// ([`PageSessions::next_release`]).
#[derive(Default)]
pub struct PageSessions {
    sessions: HashMap<String, PageSession>,
}

impl PageSessions {
    /// `setWebPageRoute`: set the route of a page's session, for the first view or when a
    /// lost route was found again. Views already showing the page go on through the new one.
    /// Returns the session, and the forward of the route it replaces, which is to be stopped.
    pub fn set_route(
        &mut self,
        route: &WebPageRoute,
        now: Instant,
    ) -> (WebPageSession, Option<String>) {
        let entry = self
            .sessions
            .entry(route.key.clone())
            .or_insert(PageSession {
                proxy: None,
                forward_id: None,
                gateway: None,
                views: 0,
                release_at: None,
            });
        let replaced = entry
            .forward_id
            .take()
            .filter(|id| route.forward_id.as_ref() != Some(id));
        entry.proxy = route.proxy.clone();
        entry.forward_id = route.forward_id.clone();
        entry.gateway = route.gateway.clone();
        if entry.views == 0 {
            entry.release_at = Some(now + FIRST_VIEW_GRACE);
        }
        (entry.describe(&route.key), replaced)
    }

    /// `webPageSession`: the session of a page some view is showing, for a tab that joins it.
    /// A session between views (its tab is moving to another window) waits for the one that
    /// asked.
    pub fn session(&mut self, key: &str, now: Instant) -> Option<WebPageSession> {
        let entry = self.sessions.get_mut(key)?;
        if entry.views == 0 {
            entry.release_at = Some(now + FIRST_VIEW_GRACE);
        }
        Some(entry.describe(key))
    }

    /// Whether a tab has set this page's session up.
    pub fn knows(&self, key: &str) -> bool {
        self.sessions.contains_key(key)
    }

    /// `adoptView`: a view a window attached holds its page's session until it is gone.
    /// False for a session no tab set up, whose view must not be shown.
    pub fn adopt_view(&mut self, key: &str) -> bool {
        let Some(entry) = self.sessions.get_mut(key) else {
            return false;
        };
        entry.release_at = None;
        entry.views += 1;
        true
    }

    /// A view is gone; the page's last one leaves its session a moment to be joined again.
    pub fn view_gone(&mut self, key: &str, now: Instant) {
        if let Some(entry) = self.sessions.get_mut(key) {
            entry.views = entry.views.saturating_sub(1);
            if entry.views == 0 {
                entry.release_at = Some(now + LAST_VIEW_GRACE);
            }
        }
    }

    /// How many views show a page.
    pub fn views(&self, key: &str) -> usize {
        self.sessions.get(key).map_or(0, |entry| entry.views)
    }

    /// When the next session without a view is due to end.
    pub fn next_release(&self) -> Option<Instant> {
        self.sessions
            .values()
            .filter_map(|entry| entry.release_at)
            .min()
    }

    /// End the sessions whose time without a view has run out.
    pub fn release_due(&mut self, now: Instant) -> Vec<ReleasedSession> {
        let due: Vec<String> = self
            .sessions
            .iter()
            .filter(|(_, entry)| entry.release_at.is_some_and(|at| at <= now))
            .map(|(key, _)| key.clone())
            .collect();
        due.iter().filter_map(|key| self.release(key)).collect()
    }

    /// `release`: the page has no view left, or its window process ended.
    pub fn release(&mut self, key: &str) -> Option<ReleasedSession> {
        let entry = self.sessions.remove(key)?;
        Some(ReleasedSession {
            key: key.to_owned(),
            forward_id: entry.forward_id,
        })
    }

    /// `closeAllWebPages`: stop every page's route and close what the pages opened, as the
    /// app's last window closes.
    pub fn close_all(&mut self) -> Vec<ReleasedSession> {
        let keys: Vec<String> = self.sessions.keys().cloned().collect();
        keys.iter().filter_map(|key| self.release(key)).collect()
    }
}

#[cfg(test)]
mod tests {
    //! Port of tests/unit/electron/web-pages.test.ts, and the life of a session.

    use serde_json::json;

    use super::*;

    // describe: web page routes

    #[test]
    fn accepts_a_direct_route_and_a_route_through_a_gateway() {
        assert_eq!(
            parse_web_page_route(&json!({ "key": "abc_1" })),
            Some(WebPageRoute {
                key: "abc_1".into(),
                ..Default::default()
            })
        );
        let through = json!({
            "key": "abc_1", "proxy": "socks5://127.0.0.1:50123", "forwardId": "Ab3_-x9",
            "gateway": "bastion-a",
        });
        let parsed = parse_web_page_route(&through).unwrap();
        assert_eq!(serde_json::to_value(&parsed).unwrap(), through);
    }

    #[test]
    fn refuses_a_proxy_that_is_not_a_local_socks5_forward() {
        assert_eq!(
            parse_web_page_route(&json!({ "key": "a", "proxy": "socks5://10.0.0.1:1080" })),
            None
        );
        assert_eq!(
            parse_web_page_route(&json!({ "key": "a", "proxy": "http://127.0.0.1:8080" })),
            None
        );
        assert_eq!(
            parse_web_page_route(&json!({ "key": "a", "proxy": "socks5://127.0.0.1:1080/x" })),
            None
        );
    }

    #[test]
    fn refuses_names_that_could_leave_their_place() {
        assert_eq!(parse_web_page_route(&json!({ "key": "a b" })), None);
        assert_eq!(parse_web_page_route(&json!({ "key": "../x" })), None);
        assert_eq!(
            parse_web_page_route(
                &json!({ "key": "a", "proxy": "socks5://127.0.0.1:1", "forwardId": "../../x" })
            ),
            None
        );
        assert_eq!(parse_web_page_route(&Value::Null), None);
    }

    #[test]
    fn refuses_a_forward_or_a_gateway_without_the_proxy_they_belong_to() {
        assert_eq!(
            parse_web_page_route(&json!({ "key": "a", "forwardId": "f1" })),
            None
        );
        assert_eq!(
            parse_web_page_route(&json!({ "key": "a", "gateway": "bastion-a" })),
            None
        );
        assert_eq!(
            parse_web_page_route(
                &json!({ "key": "a", "proxy": "socks5://127.0.0.1:1", "gateway": "" })
            ),
            None
        );
    }

    #[test]
    fn still_names_the_forward_of_a_refused_request_so_it_can_be_stopped() {
        assert_eq!(
            forward_of_request(&json!({ "key": "a b", "forwardId": "f1" })).as_deref(),
            Some("f1")
        );
        assert_eq!(forward_of_request(&json!({ "forwardId": "../x" })), None);
        assert_eq!(forward_of_request(&Value::Null), None);
    }

    #[test]
    fn knows_web_addresses_from_the_rest() {
        assert!(is_web_url("https://ilo.lab/"));
        assert!(is_web_url("http://10.0.0.5:8080/x"));
        assert!(!is_web_url("file:///etc/passwd"));
        assert!(!is_web_url("javascript:alert(1)"));
        assert!(!is_web_url("not an address"));
    }

    // describe: embedded views an app window may attach

    fn known(key: &str) -> bool {
        key == "abc_1"
    }

    #[test]
    fn admits_a_page_whose_session_a_tab_set_up() {
        assert_eq!(web_page_partition("abc_1"), "persist:muxus-web-abc_1");
        assert!(admit_view(
            &web_page_partition("abc_1"),
            "https://ilo.lab/",
            known
        ));
    }

    #[test]
    fn refuses_a_session_no_tab_set_up_or_one_that_is_not_a_page_session() {
        assert!(!admit_view(
            &web_page_partition("other"),
            "https://ilo.lab/",
            known
        ));
        assert!(!admit_view(
            "persist:something-else",
            "https://ilo.lab/",
            known
        ));
        assert!(!admit_view("", "https://ilo.lab/", known));
    }

    #[test]
    fn refuses_an_address_that_is_not_a_web_page() {
        assert!(!admit_view(
            &web_page_partition("abc_1"),
            "file:///etc/passwd",
            known
        ));
        assert!(!admit_view(&web_page_partition("abc_1"), "", known));
    }

    #[test]
    fn takes_the_chords_a_window_names_as_far_as_they_can_be_chords() {
        assert_eq!(
            reserved_chords(&json!(["CS:KeyT", 7, "x".repeat(65), "C:PageDown"])),
            ["CS:KeyT", "C:PageDown"]
        );
        assert!(reserved_chords(&json!("CS:KeyT")).is_empty());
        let many: Vec<String> = (0..2_500).map(|n| format!("C:F{n}")).collect();
        assert_eq!(reserved_chords(&json!(many)).len(), 2_000);
    }

    // The life of a session (`setWebPageRoute`, `webPageSession`, `adoptView`, `release`).

    fn route(forward: Option<&str>) -> WebPageRoute {
        WebPageRoute {
            key: "abc_1".into(),
            proxy: forward.map(|_| "socks5://127.0.0.1:50123".into()),
            forward_id: forward.map(str::to_owned),
            gateway: forward.map(|_| "bastion-a".into()),
        }
    }

    #[test]
    fn a_route_waits_for_its_first_view_and_is_given_up_without_one() {
        let start = Instant::now();
        let mut sessions = PageSessions::default();
        let (session, replaced) = sessions.set_route(&route(Some("f1")), start);
        assert_eq!(session.partition, "persist:muxus-web-abc_1");
        assert_eq!(session.gateway.as_deref(), Some("bastion-a"));
        assert_eq!(replaced, None);
        assert_eq!(sessions.next_release(), Some(start + FIRST_VIEW_GRACE));
        assert!(
            sessions
                .release_due(start + Duration::from_secs(29))
                .is_empty()
        );
        assert_eq!(
            sessions.release_due(start + FIRST_VIEW_GRACE),
            [ReleasedSession {
                key: "abc_1".into(),
                forward_id: Some("f1".into())
            }]
        );
        assert!(!sessions.knows("abc_1"));
        assert!(!sessions.adopt_view("abc_1"));
    }

    #[test]
    fn a_session_outlives_its_last_view_by_a_moment_and_can_be_joined_meanwhile() {
        let start = Instant::now();
        let mut sessions = PageSessions::default();
        sessions.set_route(&route(Some("f1")), start);
        assert!(sessions.adopt_view("abc_1"));
        assert!(sessions.adopt_view("abc_1"));
        assert_eq!(sessions.next_release(), None);
        // A tab that joins sees the route the others use.
        assert_eq!(
            sessions
                .session("abc_1", start)
                .and_then(|session| session.forward_id)
                .as_deref(),
            Some("f1")
        );
        assert_eq!(sessions.session("other", start), None);
        sessions.view_gone("abc_1", start);
        assert_eq!(sessions.next_release(), None);
        sessions.view_gone("abc_1", start);
        assert_eq!(sessions.next_release(), Some(start + LAST_VIEW_GRACE));
        // Its tab arrives in another window: the session waits for the one that asked.
        let later = start + Duration::from_secs(4);
        assert!(sessions.session("abc_1", later).is_some());
        assert_eq!(sessions.next_release(), Some(later + FIRST_VIEW_GRACE));
        assert!(sessions.adopt_view("abc_1"));
        assert!(
            sessions
                .release_due(later + Duration::from_secs(60))
                .is_empty()
        );
        assert_eq!(sessions.views("abc_1"), 1);
    }

    #[test]
    fn a_route_found_again_replaces_the_lost_one_and_names_its_forward() {
        let start = Instant::now();
        let mut sessions = PageSessions::default();
        sessions.set_route(&route(Some("f1")), start);
        sessions.adopt_view("abc_1");
        let (session, replaced) = sessions.set_route(&route(Some("f2")), start);
        assert_eq!(session.forward_id.as_deref(), Some("f2"));
        assert_eq!(replaced.as_deref(), Some("f1"));
        // The same route set again stops nothing; a direct one stops the forward before it.
        assert_eq!(sessions.set_route(&route(Some("f2")), start).1, None);
        let (direct, replaced) = sessions.set_route(&route(None), start);
        assert_eq!((direct.proxy, replaced.as_deref()), (None, Some("f2")));
        // A view was there all along: nothing is due.
        assert_eq!(sessions.next_release(), None);
    }

    #[test]
    fn closing_everything_names_every_forward() {
        let start = Instant::now();
        let mut sessions = PageSessions::default();
        sessions.set_route(&route(Some("f1")), start);
        sessions.adopt_view("abc_1");
        let mut closed = sessions.close_all();
        closed.sort_by(|a, b| a.key.cmp(&b.key));
        assert_eq!(
            closed,
            [ReleasedSession {
                key: "abc_1".into(),
                forward_id: Some("f1".into())
            }]
        );
        assert_eq!(sessions.next_release(), None);
    }
}
