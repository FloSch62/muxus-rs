//! What the tab of a page shows (`components/WebPageView.tsx`): the phase the page is in,
//! what its browser bar offers and the notice that stands in for the page while there is
//! none to show. The view in the window draws this and passes on what the page tells.

use muxus_core::web_pages::WebPageSession;

use super::failure::{LOAD_ABORTED, LoadFailure, load_failure_text};
use super::routes::RouteError;

/// Where a page's tab is on its way to showing the page (`Phase`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PagePhase {
    /// Nothing was asked for yet: a restored tab waits for "Open page".
    Idle,
    /// A route to the page is being looked for.
    Routing,
    Ready,
    /// No route was found.
    Failed,
}

/// What a page's tab knows about its page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageState {
    pub phase: PagePhase,
    /// What the search for a route said last, its first line.
    pub status: Option<String>,
    /// Why no route was found.
    pub failure: Option<String>,
    /// The gateway of the session the page is shown in.
    pub gateway: Option<String>,
    /// A view was made for the page (`shown`).
    pub shown: bool,
    /// The address the page is on; empty until it went somewhere.
    pub url: String,
    pub loading: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub load_failure: Option<LoadFailure>,
}

/// The notice in place of the page, and what its buttons are called.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageNotice {
    pub kind: NoticeKind,
    pub title: String,
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeKind {
    /// This build shows no pages in tabs: "Open in browser".
    NoTabs,
    /// A ring turns around the globe while a route is looked for.
    Routing,
    /// "Open page".
    Idle,
    /// "Try again".
    Failed,
    /// "Try again", and the browser the page can be handed to.
    LoadFailed,
}

impl NoticeKind {
    /// What the notice's button says; the routing notice has none.
    pub fn action(self) -> Option<&'static str> {
        match self {
            NoticeKind::NoTabs => Some("Open in browser"),
            NoticeKind::Routing => None,
            NoticeKind::Idle => Some("Open page"),
            NoticeKind::Failed | NoticeKind::LoadFailed => Some("Try again"),
        }
    }

    /// Whether the notice tells of something that went wrong (its icon is red).
    pub fn failed(self) -> bool {
        matches!(self, NoticeKind::Failed | NoticeKind::LoadFailed)
    }
}

/// What the browser bar offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageBar {
    pub back: bool,
    pub forward: bool,
    /// "Stop loading" stands where "Reload" does while the page loads.
    pub stops: bool,
    /// Reload, home and the address field take input.
    pub usable: bool,
    /// "Go to https://…".
    pub home: String,
    pub address: String,
    /// "via bastion", and what hovering it says.
    pub gateway: Option<(String, String)>,
    /// The 2px bar under the buttons moves.
    pub progress: bool,
}

impl PageState {
    /// The state of a new tab: one that was just opened looks for its route at once.
    pub fn new(connect_on_mount: bool, desktop: bool) -> Self {
        Self {
            phase: if connect_on_mount && desktop {
                PagePhase::Routing
            } else {
                PagePhase::Idle
            },
            status: None,
            failure: None,
            gateway: None,
            shown: false,
            url: String::new(),
            loading: false,
            can_go_back: false,
            can_go_forward: false,
            load_failure: None,
        }
    }

    /// A route is being looked for.
    pub fn routing(&mut self) {
        self.phase = PagePhase::Routing;
        self.status = None;
        self.failure = None;
    }

    /// What the search says meanwhile; only its first line is shown.
    pub fn status(&mut self, message: &str) {
        self.status = Some(message.split('\n').next().unwrap_or_default().to_owned());
    }

    /// The page has its session. True when a view was already up: it loads again on the
    /// route just found.
    pub fn routed(&mut self, session: &WebPageSession) -> bool {
        let reload = self.shown;
        self.gateway = session.gateway.clone();
        self.shown = true;
        self.load_failure = None;
        self.phase = PagePhase::Ready;
        reload
    }

    /// No route was found; what the tab says about it.
    pub fn route_failed(&mut self, error: &RouteError) -> String {
        let message = if error.is_stopped() {
            "Opening the page was cancelled.".to_owned()
        } else {
            error.message().to_owned()
        };
        self.phase = PagePhase::Failed;
        self.failure = Some(message.clone());
        message
    }

    /// The page's view is gone (its own window was closed): the tab waits to be asked again.
    pub fn closed(&mut self) {
        self.phase = PagePhase::Idle;
        self.shown = false;
        self.loading = false;
        self.can_go_back = false;
        self.can_go_forward = false;
        self.load_failure = None;
    }

    /// What the page's view tells: where it is, whether it loads and where it can go.
    pub fn told(&mut self, url: &str, loading: bool, can_go_back: bool, can_go_forward: bool) {
        // `did-start-loading`: what failed before is over.
        if loading && !self.loading {
            self.load_failure = None;
        }
        self.loading = loading;
        if !url.is_empty() {
            self.url = url.to_owned();
        }
        self.can_go_back = can_go_back;
        self.can_go_forward = can_go_forward;
    }

    /// `did-fail-load` of the page itself. A load another one replaced is no failure.
    pub fn load_failed(&mut self, code: i32, description: &str, url: &str) {
        if code == LOAD_ABORTED {
            return;
        }
        if !url.is_empty() {
            self.url = url.to_owned();
        }
        self.load_failure = Some(LoadFailure {
            code,
            description: description.to_owned(),
            url: self.url.clone(),
        });
    }

    /// `render-process-gone`.
    pub fn crashed(&mut self) {
        self.load_failure = Some(LoadFailure {
            code: 0,
            description: "The page stopped working.".into(),
            url: self.url.clone(),
        });
    }

    /// The page can be driven: it has a route and a view.
    pub fn usable(&self) -> bool {
        self.phase == PagePhase::Ready && self.shown
    }

    /// The page itself is on screen, with nothing standing in for it.
    pub fn shows_page(&self, desktop: bool) -> bool {
        desktop && self.usable() && self.load_failure.is_none()
    }

    /// `data-web-phase`.
    pub fn phase_name(&self) -> &'static str {
        match self.phase {
            PagePhase::Ready if self.load_failure.is_some() => "load-failed",
            PagePhase::Idle => "idle",
            PagePhase::Routing => "routing",
            PagePhase::Ready => "ready",
            PagePhase::Failed => "failed",
        }
    }

    /// The address a browser is handed: where the page is, or where it starts.
    pub fn address<'a>(&'a self, saved: &'a str) -> &'a str {
        if self.url.is_empty() {
            saved
        } else {
            &self.url
        }
    }

    /// What stands in for the page. `title` is the tab's, `saved` the page's own address,
    /// `desktop` whether this build shows pages in tabs.
    pub fn notice(&self, title: &str, saved: &str, desktop: bool) -> Option<PageNotice> {
        let notice = |kind, title: &str, detail: String| {
            Some(PageNotice {
                kind,
                title: title.to_owned(),
                detail,
            })
        };
        if !desktop {
            return notice(
                NoticeKind::NoTabs,
                title,
                "Pages are shown in tabs in the Muxus desktop app. Here the page opens in your browser."
                    .into(),
            );
        }
        match self.phase {
            PagePhase::Routing => notice(
                NoticeKind::Routing,
                title,
                self.status
                    .clone()
                    .unwrap_or_else(|| format!("Opening {saved} …")),
            ),
            PagePhase::Idle => notice(NoticeKind::Idle, title, saved.to_owned()),
            PagePhase::Failed => notice(
                NoticeKind::Failed,
                title,
                self.failure
                    .clone()
                    .unwrap_or_else(|| "The page could not be opened.".into()),
            ),
            PagePhase::Ready => {
                let failure = self.load_failure.as_ref()?;
                notice(
                    NoticeKind::LoadFailed,
                    &load_failure_text(failure, self.gateway.as_deref()),
                    failure.description.clone(),
                )
            }
        }
    }

    /// What the bar above the page offers. `saved` is the page's own address.
    pub fn bar(&self, saved: &str) -> PageBar {
        let usable = self.usable();
        PageBar {
            back: usable && self.can_go_back,
            forward: usable && self.can_go_forward,
            stops: self.loading && usable,
            usable,
            home: format!("Go to {saved}"),
            address: self.address(saved).to_owned(),
            gateway: self
                .gateway
                .as_ref()
                .filter(|gateway| !gateway.is_empty())
                .map(|gateway| {
                    (
                        format!("via {gateway}"),
                        format!(
                            "Every request of this page goes through the SSH gateway {gateway}."
                        ),
                    )
                }),
            progress: self.loading && usable,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAVED: &str = "https://grafana.internal/";

    fn session(gateway: Option<&str>) -> WebPageSession {
        WebPageSession {
            partition: "persist:web-w1".into(),
            gateway: gateway.map(str::to_owned),
            ..Default::default()
        }
    }

    #[test]
    fn a_tab_just_opened_looks_for_its_route_and_a_restored_one_waits() {
        let opened = PageState::new(true, true);
        assert_eq!(opened.phase_name(), "routing");
        let notice = opened.notice("Grafana", SAVED, true).expect("a notice");
        assert_eq!(notice.kind, NoticeKind::Routing);
        assert_eq!(notice.detail, "Opening https://grafana.internal/ …");
        assert_eq!(notice.kind.action(), None);

        let restored = PageState::new(false, true);
        let notice = restored.notice("Grafana", SAVED, true).expect("a notice");
        assert_eq!(
            (notice.kind, notice.detail.as_str()),
            (NoticeKind::Idle, SAVED)
        );
        assert_eq!(notice.kind.action(), Some("Open page"));
        // Nothing of the bar takes input before the page is there.
        let bar = restored.bar(SAVED);
        assert!(!bar.usable && !bar.back && !bar.forward && !bar.stops && !bar.progress);
        assert_eq!(bar.home, "Go to https://grafana.internal/");
        assert_eq!(bar.address, SAVED);
    }

    #[test]
    fn a_build_without_page_views_sends_the_page_to_the_browser() {
        let state = PageState::new(true, false);
        assert_eq!(state.phase, PagePhase::Idle);
        let notice = state.notice("Grafana", SAVED, false).expect("a notice");
        assert_eq!(notice.kind, NoticeKind::NoTabs);
        assert_eq!(
            notice.detail,
            "Pages are shown in tabs in the Muxus desktop app. Here the page opens in your browser."
        );
        assert_eq!(notice.kind.action(), Some("Open in browser"));
    }

    #[test]
    fn the_search_shows_the_first_line_of_what_it_says() {
        let mut state = PageState::new(true, true);
        state.status("Connecting to bastion …\nlooking up the host key");
        let notice = state.notice("Grafana", SAVED, true).expect("a notice");
        assert_eq!(notice.detail, "Connecting to bastion …");
        // Asking again starts with the plain line.
        state.routing();
        assert_eq!(
            state
                .notice("Grafana", SAVED, true)
                .expect("a notice")
                .detail,
            "Opening https://grafana.internal/ …"
        );
    }

    #[test]
    fn a_page_with_a_route_shows_and_names_its_gateway() {
        let mut state = PageState::new(true, true);
        assert!(!state.routed(&session(Some("bastion"))));
        assert!(state.usable() && state.shows_page(true));
        assert_eq!(state.notice("Grafana", SAVED, true), None);
        assert_eq!(
            state.bar(SAVED).gateway,
            Some((
                "via bastion".into(),
                "Every request of this page goes through the SSH gateway bastion.".into()
            ))
        );
        // A page that was already up loads again on a route found later.
        assert!(state.routed(&session(None)));
        assert_eq!(state.bar(SAVED).gateway, None);
    }

    #[test]
    fn the_bar_follows_the_page() {
        let mut state = PageState::new(true, true);
        state.routed(&session(None));
        state.told("https://grafana.internal/login", true, false, false);
        let bar = state.bar(SAVED);
        assert!(bar.stops && bar.progress && bar.usable && !bar.back);
        assert_eq!(bar.address, "https://grafana.internal/login");
        state.told("https://grafana.internal/d/1", false, true, false);
        let bar = state.bar(SAVED);
        assert!(!bar.stops && !bar.progress && bar.back && !bar.forward);
        assert_eq!(state.address(SAVED), "https://grafana.internal/d/1");
    }

    #[test]
    fn a_route_that_was_not_found_says_why() {
        let mut state = PageState::new(true, true);
        let said = state.route_failed(&RouteError::Failed("bastion did not answer".into()));
        assert_eq!(said, "bastion did not answer");
        let notice = state.notice("Grafana", SAVED, true).expect("a notice");
        assert_eq!(
            (notice.kind, notice.detail.as_str(), notice.kind.action()),
            (
                NoticeKind::Failed,
                "bastion did not answer",
                Some("Try again")
            )
        );
        assert_eq!(state.phase_name(), "failed");
        // Stopping at a sign-in is no failure of the gateway.
        let said = state.route_failed(&RouteError::cancelled());
        assert_eq!(said, "Opening the page was cancelled.");
        state.failure = None;
        assert_eq!(
            state
                .notice("Grafana", SAVED, true)
                .expect("a notice")
                .detail,
            "The page could not be opened."
        );
    }

    #[test]
    fn a_page_that_does_not_load_says_so_in_words() {
        let mut state = PageState::new(true, true);
        state.routed(&session(Some("bastion")));
        // A load another one replaced is no failure.
        state.load_failed(LOAD_ABORTED, "ERR_ABORTED", SAVED);
        assert_eq!(state.load_failure, None);
        state.load_failed(-102, "ERR_CONNECTION_REFUSED", "https://grafana.internal/x");
        assert_eq!(state.phase_name(), "load-failed");
        assert!(!state.shows_page(true) && state.usable());
        let notice = state.notice("Grafana", SAVED, true).expect("a notice");
        assert_eq!(notice.kind, NoticeKind::LoadFailed);
        assert_eq!(
            notice.title,
            "grafana.internal refused the connection through bastion."
        );
        assert_eq!(notice.detail, "ERR_CONNECTION_REFUSED");
        assert!(notice.kind.failed());
        assert_eq!(state.url, "https://grafana.internal/x");
        // Loading again takes the notice away.
        state.told("", true, false, false);
        assert_eq!(state.load_failure, None);
    }

    #[test]
    fn a_page_whose_process_is_gone_stopped_working() {
        let mut state = PageState::new(true, true);
        state.routed(&session(None));
        state.told("https://grafana.internal/d/1", false, true, false);
        state.crashed();
        let failure = state.load_failure.clone().expect("a failure");
        assert_eq!(
            (
                failure.code,
                failure.description.as_str(),
                failure.url.as_str()
            ),
            (
                0,
                "The page stopped working.",
                "https://grafana.internal/d/1"
            )
        );
    }

    #[test]
    fn a_page_whose_window_closed_waits_to_be_opened_again() {
        let mut state = PageState::new(true, true);
        state.routed(&session(None));
        state.told("https://grafana.internal/d/1", true, true, true);
        state.closed();
        assert_eq!(state.phase, PagePhase::Idle);
        assert!(!state.shown && !state.loading && !state.can_go_back);
        // It opens where it was.
        assert_eq!(state.address(SAVED), "https://grafana.internal/d/1");
    }
}
