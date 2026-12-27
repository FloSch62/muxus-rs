//! Opening saved web pages from a window: `connectSavedHost` and its helpers in
//! `client/src/session-actions.ts`, and `openWebPageInBrowser` in `client/src/web-hosts.ts`
//! with the Electron main process's `muxus:web:browsers` and `muxus:web:open-browser`
//! (`electron/src/web-browser.ts`).
//!
//! A page opens in a tab (`ui::web_pages`), unless it is set to open in a browser, or this
//! build shows no pages in tabs: then a browser of this computer gets it, with the page's
//! proxy and a profile of its own when it goes through a gateway.

use std::future::Future;

use muxus_app::features::forwarding::start::{DialAnswer, DialPrompt};
use muxus_app::features::host_editor::logic::web_draft::WebBrowsers;
use muxus_app::features::host_editor::view::HostEditor;
use muxus_app::features::web_hosts::offer::{
    BrowserBridge, open_in_browser, web_host_opens_in_browser,
};
use muxus_app::features::web_hosts::routes::{Cancel, RouteDeps, RouteError, web_page_key};
use muxus_app::features::web_hosts::{
    PageProxy, SystemRoutes, saved_web_profile, web_tabs_available,
};
use muxus_app::hosts::ManagedHost;
use muxus_app::hosts::saved::saved_host_display_name;
use muxus_app::model::SessionProfile;
use muxus_app::state::session_actions::{OpenOptions, close_picked_empty_tab};
use muxus_core::api::SavedHostProfile;
use muxus_core::protocol::{SavedHostSessionProfile, SshGateway, WebProfile};
use muxus_core::web_pages::{WebPageBrowserRequest, WebPageBrowserResult, WebPageBrowsers};
use muxus_session::Backend;
use muxus_ui::gpui_kit::{App, AsyncApp, Context, Entity};
use muxus_ui::theme::Status;
use muxus_webview::browser::{
    BrowserHandOff, PageBrowsers, parse_browser_request, refused_browser_request,
};

use crate::ui::shell::AppShell;
use crate::ui::web_pages::{WebPages, browser_names, refresh_browser_names, window_asker};

/// The routes of this computer for a page that goes to a browser, and the browsers.
struct BrowserRoutes<A> {
    routes: SystemRoutes<A>,
    backend: Backend,
    browsers: PageBrowsers,
    cx: AsyncApp,
}

impl<A, F> RouteDeps for BrowserRoutes<A>
where
    A: FnMut(DialPrompt) -> F,
    F: Future<Output = DialAnswer>,
{
    async fn reachable(&mut self, host: &str, port: u16, signal: Option<&Cancel>) -> bool {
        self.routes.reachable(host, port, signal).await
    }

    async fn start_proxy(
        &mut self,
        gateway: &SshGateway,
        destination: Option<&str>,
        on_status: &mut dyn FnMut(String),
        signal: Option<&Cancel>,
    ) -> Result<PageProxy, RouteError> {
        self.routes
            .start_proxy(gateway, destination, on_status, signal)
            .await
    }
}

impl<A, F> BrowserBridge for BrowserRoutes<A>
where
    A: FnMut(DialPrompt) -> F,
    F: Future<Output = DialAnswer>,
{
    /// `muxus:web:browsers`.
    async fn browsers(&mut self, key: &str) -> WebPageBrowsers {
        let (browsers, key) = (self.browsers.clone(), key.to_owned());
        self.cx
            .background_executor()
            .spawn(async move {
                WebPageBrowsers {
                    running: browsers.is_running(&key),
                    ..browser_names(&browsers)
                }
            })
            .await
    }

    /// `muxus:web:open-browser`. A browser that is started waits until it has settled, off
    /// the window's thread.
    async fn open(&mut self, request: WebPageBrowserRequest) -> WebPageBrowserResult {
        let asked = serde_json::to_value(&request).unwrap_or_default();
        let browsers = self.browsers.clone();
        match parse_browser_request(&asked) {
            // Nothing will use the forward that was started for it.
            Err(forward_id) => {
                if let Some(forward_id) = forward_id {
                    let _ = self.backend.stop_forward(&forward_id).await;
                }
                refused_browser_request()
            }
            Ok(BrowserHandOff::Reuse { key, url }) => {
                self.cx
                    .background_executor()
                    .spawn(async move { browsers.reuse(&key, &url) })
                    .await
            }
            Ok(BrowserHandOff::Proxied(page)) => {
                self.cx
                    .background_executor()
                    .spawn(async move { browsers.open(&page) })
                    .await
            }
            // The default browser shows it, like any link.
            Ok(BrowserHandOff::Default { url }) => {
                self.cx.update(|cx| cx.open_url(&url));
                WebPageBrowserResult::Opened { browser: None }
            }
        }
    }
}

/// The saved page a host stands for.
fn saved_page(host: &ManagedHost) -> Option<&SavedHostProfile> {
    match host {
        ManagedHost::Profile(entry) if matches!(entry.profile, SavedHostSessionProfile::Web(_)) => {
            Some(entry)
        }
        _ => None,
    }
}

/// The browsers of this computer a page can be handed to, as they were last found
/// (`useWebBrowsers`).
pub fn known_web_browsers(cx: &App) -> Option<WebPageBrowsers> {
    cx.try_global::<WebPages>()
        .and_then(|pages| pages.browser_names.clone())
}

impl AppShell {
    /// `connectManagedHost`: the tab's id; empty for a saved page that a browser shows
    /// instead, which is handed over here.
    pub fn connect_host(
        &mut self,
        host: &ManagedHost,
        replace: Option<&str>,
        cx: &mut Context<Self>,
    ) -> String {
        self.connect_host_with(host, replace, OpenOptions::default(), false, cx)
    }

    /// `connectManagedHost(host, undefined, { plain: true })`: an ordinary session, also
    /// where new terminals are sessions a server keeps.
    pub fn connect_host_plain(&mut self, host: &ManagedHost, cx: &mut Context<Self>) -> String {
        self.connect_host_with(host, None, OpenOptions::default(), true, cx)
    }

    /// The same for a host that was given a place in the window (`inTab`): a page takes it
    /// whatever it says about browsers.
    pub fn connect_host_in_tab(
        &mut self,
        host: &ManagedHost,
        replace: Option<&str>,
        cx: &mut Context<Self>,
    ) -> String {
        self.connect_host_with(host, replace, OpenOptions::in_tab(), false, cx)
    }

    pub(crate) fn connect_host_with(
        &mut self,
        host: &ManagedHost,
        replace: Option<&str>,
        options: OpenOptions,
        plain: bool,
        cx: &mut Context<Self>,
    ) -> String {
        let id = self.connect_managed(host, replace, options, plain, cx);
        if id.is_empty()
            && let Some(page) = saved_page(host)
        {
            self.page_to_browser(page.clone(), replace.map(str::to_owned), cx);
        }
        id
    }

    /// A page that opening gave no tab goes to a browser.
    fn page_to_browser(
        &mut self,
        host: SavedHostProfile,
        replace: Option<String>,
        cx: &mut Context<Self>,
    ) {
        // Only a build with page views shows a page in a tab; elsewhere a browser does.
        if !web_tabs_available() {
            self.open_web_host_in_browser(&host, cx);
            return;
        }
        self.open_page_in_its_browser(host, replace, cx);
    }

    /// `openPageInItsBrowser`: open a page that asks for the browser there. Without a
    /// browser that can take it, such as for a gateway's proxy, it opens in a tab after all.
    fn open_page_in_its_browser(
        &mut self,
        host: SavedHostProfile,
        replace: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(browsers) = cx
            .try_global::<WebPages>()
            .map(|pages| pages.browsers.clone())
        else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_executor()
                .spawn(async move { browser_names(&browsers) })
                .await;
            let _ = this.update(cx, |this, cx| {
                cx.global_mut::<WebPages>().browser_names = Some(found.clone());
                if !web_host_opens_in_browser(&host, Some(&found)) {
                    this.show_toast_with_details(
                        Status::Info,
                        format!("“{}” opened in a tab.", saved_host_display_name(&host)),
                        Some(
                            "No browser on this computer can open the page through its gateway."
                                .into(),
                        ),
                        cx,
                    );
                    this.connect_host_in_tab(&ManagedHost::profile(host), replace.as_deref(), cx);
                    this.tabs_changed(cx);
                    return;
                }
                this.open_web_host_in_browser(&host, cx);
                // The "New tab" it was picked in has nothing left to show.
                if close_picked_empty_tab(&mut this.tabs, replace.as_deref()) {
                    this.tabs_changed(cx);
                }
            });
        })
        .detach();
    }

    /// What a group of hosts opens in the window itself: without page views in this build
    /// every page among them goes to a browser instead. For hosts that were given a place
    /// (dropped on a pane, opened in a window of their own).
    pub fn open_web_hosts_of(
        &mut self,
        hosts: &[ManagedHost],
        cx: &mut Context<Self>,
    ) -> Vec<ManagedHost> {
        if web_tabs_available() {
            return hosts.to_vec();
        }
        self.pages_to_browser(hosts, |_| true, cx)
    }

    /// `launchManagedHostGroup`: a page set to open in the browser, and in a build without
    /// page views every page, opens there, next to the tabs; only the rest replaces them.
    pub fn open_browser_pages_of(
        &mut self,
        hosts: &[ManagedHost],
        cx: &mut Context<Self>,
    ) -> Vec<ManagedHost> {
        let found = cx
            .try_global::<WebPages>()
            .and_then(|pages| pages.browser_names.clone());
        refresh_browser_names(cx);
        self.pages_to_browser(
            hosts,
            |page| !web_tabs_available() || web_host_opens_in_browser(page, found.as_ref()),
            cx,
        )
    }

    fn pages_to_browser(
        &mut self,
        hosts: &[ManagedHost],
        goes: impl Fn(&SavedHostProfile) -> bool,
        cx: &mut Context<Self>,
    ) -> Vec<ManagedHost> {
        let mut rest = Vec::new();
        for host in hosts {
            match saved_page(host) {
                Some(page) if goes(page) => self.open_web_host_in_browser(page, cx),
                _ => rest.push(host.clone()),
            }
        }
        rest
    }

    /// `openManagedHosts` leaves a page without a tab when a browser shows it instead (its
    /// `connectSavedHost` answers ''): those of `hosts` go there now.
    pub fn pages_without_tab_to_browser(&mut self, hosts: &[ManagedHost], cx: &mut Context<Self>) {
        for host in hosts {
            let Some(page) = saved_page(host) else {
                continue;
            };
            let shown = self.tabs.tabs.iter().any(|tab| {
                tab.tool.is_none()
                    && matches!(&tab.profile, Some(SessionProfile::Web(profile))
                        if profile.profile_id.as_deref() == Some(page.id.as_str()))
            });
            if !shown {
                self.page_to_browser(page.clone(), None, cx);
            }
        }
    }

    /// `openSavedHostInNewWindow` for a page: a window of the app with the page in a tab,
    /// or a browser where this build shows no pages in tabs. `None` for a host that is no
    /// page.
    pub fn open_page_in_new_window(
        &mut self,
        host: &ManagedHost,
        cx: &mut Context<Self>,
    ) -> Option<()> {
        let page = saved_page(host)?;
        if !web_tabs_available() {
            self.open_web_host_in_browser(page, cx);
            return Some(());
        }
        let profile = saved_web_profile(page)?;
        crate::ui::open_main_window(
            crate::ui::MainWindowLaunch::Session {
                profile: Box::new(SessionProfile::Web(profile)),
                title: saved_host_display_name(page).to_owned(),
                auto_title: None,
                color: page
                    .metadata
                    .color
                    .clone()
                    .filter(|color| !color.is_empty()),
            },
            cx,
        );
        Some(())
    }

    /// `openWebHostInBrowser`.
    pub fn open_web_host_in_browser(&mut self, host: &SavedHostProfile, cx: &mut Context<Self>) {
        let Some(profile) = saved_web_profile(host) else {
            return;
        };
        let url = profile.url.clone();
        self.open_web_page_in_browser(profile, saved_host_display_name(host).to_owned(), url, cx);
    }

    /// `openWebPageInBrowser`: open a page in a browser of this computer. `url` is the
    /// address to show when it is not the saved one, such as the page a tab is on.
    pub fn open_web_page_in_browser(
        &mut self,
        profile: WebProfile,
        title: String,
        url: String,
        cx: &mut Context<Self>,
    ) {
        let Some(backend) = self.data.backend() else {
            self.show_toast(Status::Info, "Web pages need the Muxus backend.", cx);
            return;
        };
        if cx.try_global::<WebPages>().is_none() {
            return;
        }
        let key = web_page_key(&profile);
        let pages = cx.global_mut::<WebPages>();
        // A double click does not dial twice.
        if !pages.opening.insert(key.clone()) {
            return;
        }
        let browsers = pages.browsers.clone();
        let prompt_key = format!("web-browser:{key}");
        let ask = window_asker(cx.entity().downgrade(), cx.to_async(), prompt_key.clone());
        cx.spawn(async move |this, cx| {
            let mut deps = BrowserRoutes {
                routes: SystemRoutes {
                    backend: backend.clone(),
                    ask,
                },
                backend,
                browsers,
                cx: cx.clone(),
            };
            let result = open_in_browser(&profile, &key, &title, &url, &mut deps).await;
            cx.update(|cx| {
                cx.global_mut::<WebPages>().opening.remove(&key);
            });
            let _ = this.update(cx, |this, cx| {
                // A dial that gave up takes its waiting questions with it.
                this.close_prompts_of(&prompt_key, cx);
                match result {
                    Ok(Some(notice)) => this.show_toast_with_details(
                        Status::Info,
                        notice.message,
                        Some(notice.detail.into()),
                        cx,
                    ),
                    Ok(None) => {}
                    // Stopping at a gateway's sign-in is no failure to tell of.
                    Err(error) if error.is_stopped() => {}
                    Err(error) => this.show_toast(Status::Error, error.message().to_owned(), cx),
                }
            });
        })
        .detach();
    }

    /// Tell the editor of a saved host which browsers of this computer a page can open in
    /// (`useWebBrowsers`): as they were last found at once, and as they are now once they
    /// were looked for again.
    pub fn tell_web_browsers(&mut self, editor: &Entity<HostEditor>, cx: &mut Context<Self>) {
        let Some(pages) = cx.try_global::<WebPages>() else {
            return;
        };
        let known = pages.browser_names.clone();
        let browsers = pages.browsers.clone();
        let named = |found: &WebPageBrowsers| WebBrowsers {
            default_name: found.default_name.clone(),
            gateway_name: found.gateway_name.clone(),
        };
        if let Some(known) = &known {
            let known = named(known);
            editor.update(cx, |editor, cx| editor.set_web_browsers(Some(known), cx));
        }
        let editor = editor.downgrade();
        cx.spawn(async move |_, cx| {
            let found = cx
                .background_executor()
                .spawn(async move { browser_names(&browsers) })
                .await;
            cx.update(|cx| {
                if cx.try_global::<WebPages>().is_some() {
                    cx.global_mut::<WebPages>().browser_names = Some(found.clone());
                }
            });
            let _ = editor.update(cx, |editor, cx| {
                editor.set_web_browsers(Some(named(&found)), cx)
            });
        })
        .detach();
    }
}
