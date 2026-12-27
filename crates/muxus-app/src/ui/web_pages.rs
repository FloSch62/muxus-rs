//! Saved web pages in the tabs of the app's windows. This is the Electron main process's half
//! (`electron/src/web-pages.ts`: the sessions of the open pages, their routes, and what the
//! pages tell) together with the window's (`client/src/web-page-views.ts` and the page keys
//! of `shortcuts.ts`).
//!
//! A page is drawn by a process of its own (`muxus_webview::PageHosts`), one for all the tabs
//! of a saved page, so they share its cookies and its route. Where the display server lets a
//! window sit inside another one (X11), the page is in the tab; elsewhere it is in a window
//! of its own that follows the tab. `MUXUS_WEB_PAGES=window` (read once at startup) asks
//! for the window on X11 too.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::rc::Rc;
use std::time::Instant;

use muxus_app::features::forwarding::start::{DialAnswer, DialPrompt};
use muxus_app::features::web_hosts::prepare::{Preparations, SessionBridge, Started, route_page};
use muxus_app::features::web_hosts::routes::{
    Cancel, RouteDeps, RouteError, RouteOptions, web_page_key,
};
use muxus_app::features::web_hosts::view::{
    PageLink, WebPageView, WebPageViewEvent, WebPageViewOptions,
};
use muxus_app::features::web_hosts::views::{WebPageControl, web_page_key_control};
use muxus_app::features::web_hosts::{
    PageProxy, SystemRoutes, forward_running, saved_web_profile, web_tabs_available,
};
use muxus_app::keymap::bindings::{BindingIndex, KeybindingOverrides};
use muxus_app::keymap::chords::ChordEvent;
use muxus_app::keymap::command_buttons::command_button_commands;
use muxus_app::keymap::commands::CommandCategory;
use muxus_app::keymap::dispatch::web_page_reserved_chords;
use muxus_app::model::SessionProfile;
use muxus_app::state::tab_titles::tab_title;
use muxus_app::state::tabs::{DisconnectReason, TabPatch, TabStatus};
use muxus_core::protocol::{SshGateway, WebProfile};
use muxus_core::web_pages::{WebPageBrowsers, WebPageKey, WebPageRoute, WebPageSession};
use muxus_session::Backend;
use muxus_ui::gpui_kit::{
    AnyElement, AnyWindowHandle, App, AppContext, AsyncApp, Context, Entity, Global, IntoElement,
    Subscription, Task, WeakEntity, Window,
};
use muxus_ui::widgets::occlusion;
use muxus_webview::browser::{PageBrowserOptions, PageBrowsers, known_browser_named};
use muxus_webview::pages::{PageSessions, forward_of_request, parse_web_page_route};
use muxus_webview::{PageCommand, PageEvent, PageHostEvent, PageHosts, PageRouted};

use crate::ui::prompts::{PromptReply, SessionPrompt};
use crate::ui::shell::AppShell;

/// What a search for a page's route came to, for every tab that waited for it.
pub(crate) type Prepared = Result<WebPageSession, RouteError>;

/// A page's tab, as the pages know it.
pub(crate) struct ViewEntry {
    /// The number the page's process knows the view by.
    pub id: u64,
    /// The page's session (`webPageKey`).
    pub key: String,
    pub tab_id: String,
    pub shell: WeakEntity<AppShell>,
    pub view: WeakEntity<WebPageView>,
    pub window: AnyWindowHandle,
}

/// The pages of the app, for all its windows.
pub(crate) struct WebPages {
    backend: Backend,
    /// The processes that draw the pages; `None` where this build shows no pages in tabs.
    pub hosts: Option<PageHosts>,
    /// A page can be put inside a window of the app.
    pub embeds: bool,
    pub sessions: PageSessions,
    pub browsers: PageBrowsers,
    /// The browsers of this computer, as they were last looked for.
    pub browser_names: Option<WebPageBrowsers>,
    pub preparations: Preparations<Prepared>,
    views: Vec<ViewEntry>,
    next_view: u64,
    /// Pages being handed to a browser right now, so a double click does not dial twice.
    pub opening: HashSet<String>,
    /// Why a page's process could not show pages, until its tabs are told.
    host_errors: HashMap<String, String>,
    /// Ends the sessions no view holds any more.
    release: Option<Task<()>>,
}

impl Global for WebPages {}

/// Set the pages up once at startup: each page keeps its cookies under
/// `<user data>/web-pages/<key>`, the browsers Muxus starts for pages keep their profiles
/// under `<user data>/web-browsers`, and everything closes with the app.
pub fn install(backend: &Backend, cx: &mut App) {
    let user_data = backend.paths().user_data.clone();
    // GPUI draws its windows itself; only on X11 can another process put one inside.
    let embeds = cfg!(target_os = "linux")
        && cx.compositor_name() == "X11"
        && std::env::var("MUXUS_WEB_PAGES").as_deref() != Ok("window");
    let hosts = muxus_webview::AVAILABLE
        .then(|| PageHosts::for_current_exe(user_data.join("web-pages")).ok())
        .flatten()
        .map(|hosts| {
            if embeds {
                // The page's process has to be on the display the window is on.
                hosts.with_env(vec![("GDK_BACKEND".into(), "x11".into())])
            } else {
                hosts
            }
        });

    // A browser that closes stops its page's forward, from whichever thread watched it.
    let (stopped, stops) = async_channel::unbounded::<String>();
    let browsers = PageBrowsers::new(PageBrowserOptions::system(
        user_data.join("web-browsers"),
        move |forward_id: &str| {
            let _ = stopped.try_send(forward_id.to_owned());
        },
    ));
    let stopping = backend.clone();
    cx.spawn(async move |_| {
        while let Ok(forward_id) = stops.recv().await {
            let _ = stopping.stop_forward(&forward_id).await;
        }
    })
    .detach();

    if let Some(hosts) = &hosts {
        let events = hosts.events();
        cx.spawn(async move |cx| {
            while let Ok(event) = events.recv().await {
                cx.update(|cx| dispatch(event, cx));
            }
        })
        .detach();
    }

    cx.on_app_quit(|cx| {
        let pages = cx.global_mut::<WebPages>();
        if let Some(hosts) = &pages.hosts {
            hosts.close_all();
        }
        // Their forwards are stopped by the browsers' own watchers.
        pages.browsers.close_all();
        let released = pages.sessions.close_all();
        let backend = pages.backend.clone();
        async move {
            for session in released {
                if let Some(forward_id) = session.forward_id {
                    let _ = backend.stop_forward(&forward_id).await;
                }
            }
        }
    })
    .detach();

    cx.set_global(WebPages {
        backend: backend.clone(),
        hosts,
        embeds,
        sessions: PageSessions::default(),
        browsers,
        browser_names: None,
        preparations: Preparations::default(),
        views: Vec::new(),
        next_view: 1,
        opening: HashSet::new(),
        host_errors: HashMap::new(),
        release: None,
    });
    refresh_browser_names(cx);
}

/// Look for the browsers of this computer again, off the window's thread: which are
/// installed can change while Muxus runs.
pub(crate) fn refresh_browser_names(cx: &mut App) {
    let Some(pages) = cx.try_global::<WebPages>() else {
        return;
    };
    let browsers = pages.browsers.clone();
    cx.spawn(async move |cx| {
        let found = cx
            .background_executor()
            .spawn(async move { browser_names(&browsers) })
            .await;
        cx.update(|cx| {
            if let Some(pages) = cx.try_global::<WebPages>()
                && pages.browser_names.as_ref() != Some(&found)
            {
                cx.global_mut::<WebPages>().browser_names = Some(found);
                cx.refresh_windows();
            }
        });
    })
    .detach();
}

/// `webPageBrowsers`, without whether one runs for a page: what the default browser is
/// called when it is a known one, and the browser a page behind a gateway would open in.
pub(crate) fn browser_names(browsers: &PageBrowsers) -> WebPageBrowsers {
    WebPageBrowsers {
        default_name: known_browser_named(browsers.default_browser_name().as_deref())
            .map(|browser| browser.name.to_owned()),
        gateway_name: browsers.browser().map(|browser| browser.name.to_owned()),
        running: false,
    }
}

impl WebPages {
    /// A number for a new view, which no other view of the app has.
    fn next_view_id(&mut self) -> u64 {
        let id = self.next_view;
        self.next_view += 1;
        id
    }

    fn register(&mut self, entry: ViewEntry) {
        self.views.push(entry);
    }

    fn unregister(&mut self, id: u64) {
        self.views.retain(|entry| entry.id != id);
    }

    fn views_of(&self, key: &str) -> Vec<WeakEntity<WebPageView>> {
        self.views
            .iter()
            .filter(|entry| entry.key == key)
            .map(|entry| entry.view.clone())
            .collect()
    }

    /// Ask something of a page's process; false when the page has none.
    pub fn send(&self, key: &str, command: PageCommand) -> bool {
        self.hosts
            .as_ref()
            .is_some_and(|hosts| hosts.send(key, command))
    }
}

/// Stop a forward nothing uses any more.
pub(crate) fn stop_forward(forward_id: String, cx: &mut App) {
    let backend = cx.global::<WebPages>().backend.clone();
    cx.spawn(async move |_| {
        let _ = backend.stop_forward(&forward_id).await;
    })
    .detach();
}

/// A view holds its page's session from now on (`adoptView`).
pub(crate) fn adopt_view(key: &str, cx: &mut App) -> bool {
    let adopted = cx.global_mut::<WebPages>().sessions.adopt_view(key);
    arm_release(cx);
    adopted
}

/// A view is gone; the page's last one leaves its session a moment to be joined again.
pub(crate) fn view_gone(key: &str, cx: &mut App) {
    cx.global_mut::<WebPages>()
        .sessions
        .view_gone(key, Instant::now());
    arm_release(cx);
}

/// Wake up when the next session without a view is due to end.
fn arm_release(cx: &mut App) {
    let Some(at) = cx.global::<WebPages>().sessions.next_release() else {
        cx.global_mut::<WebPages>().release = None;
        return;
    };
    let wait = at.saturating_duration_since(Instant::now());
    let task = cx.spawn(async move |cx| {
        cx.background_executor().timer(wait).await;
        cx.update(release_due);
    });
    cx.global_mut::<WebPages>().release = Some(task);
}

/// `release`: the sessions whose time without a view has run out end, with their routes and
/// the processes that drew them.
fn release_due(cx: &mut App) {
    let pages = cx.global_mut::<WebPages>();
    let released = pages.sessions.release_due(Instant::now());
    for session in released {
        let pages = cx.global_mut::<WebPages>();
        if let Some(hosts) = &pages.hosts {
            hosts.close(&session.key);
        }
        pages.host_errors.remove(&session.key);
        if let Some(forward_id) = session.forward_id {
            stop_forward(forward_id, cx);
        }
    }
    arm_release(cx);
}

/// `setWebPageRoute`: set the route of a page's session. `None` for a route that is refused,
/// whose forward is stopped by then.
fn set_page_route(route: WebPageRoute, cx: &mut App) -> Option<WebPageSession> {
    let asked = serde_json::to_value(&route).unwrap_or_default();
    let Some(route) = parse_web_page_route(&asked) else {
        if let Some(forward_id) = forward_of_request(&asked) {
            stop_forward(forward_id, cx);
        }
        return None;
    };
    let (session, replaced) = cx
        .global_mut::<WebPages>()
        .sessions
        .set_route(&route, Instant::now());
    if let Some(forward_id) = replaced {
        stop_forward(forward_id, cx);
    }
    arm_release(cx);
    Some(session)
}

/// The page's process runs on the session's route. One that had to be started, or started
/// again for the route, shows no view: the page's tabs open theirs anew.
fn route_host(key: &str, session: &WebPageSession, cx: &mut App) -> Result<(), String> {
    let pages = cx.global::<WebPages>();
    let Some(hosts) = &pages.hosts else {
        return Err("Pages are shown in tabs in the Muxus desktop app only.".into());
    };
    if hosts.set_route(key, session.proxy.as_deref())? == PageRouted::Started {
        for view in pages.views_of(key) {
            let _ = view.update(cx, |view, cx| view.host_started(cx));
        }
    }
    Ok(())
}

/// What a page's process told.
fn dispatch(event: PageHostEvent, cx: &mut App) {
    match event {
        PageHostEvent::Page { key, event } => match event {
            PageEvent::Ready => {}
            // The process ends after this; its tabs are told why when it has.
            PageEvent::Error { message } => {
                cx.global_mut::<WebPages>().host_errors.insert(key, message);
            }
            PageEvent::Key { key: pressed } => {
                in_shell(pressed.view_id, cx, |shell, _, window, cx| {
                    shell.run_web_page_key(&pressed, window, cx)
                })
            }
            PageEvent::CloseTab { view } => in_shell(view, cx, |shell, tab_id, window, cx| {
                shell.tabs.activate(tab_id);
                shell.run_command("tab.close", window, cx);
            }),
            PageEvent::CycleTab { view, back } => in_shell(view, cx, |shell, _, window, cx| {
                shell.run_command(if back { "tab.previous" } else { "tab.next" }, window, cx);
            }),
            PageEvent::Pressed { view } => {
                // A menu that was open closes as for a press beside it. What it tells may be
                // the window's shell, so that is not being updated meanwhile.
                in_window(view, cx, |window, cx| {
                    occlusion::press_outside(window, cx);
                });
                in_shell(view, cx, |shell, tab_id, window, cx| {
                    shell.web_page_pressed(tab_id, window, cx)
                })
            }
            PageEvent::Opened { view, embedded } => {
                in_view(view, cx, |view, _, cx| view.opened(embedded, cx))
            }
            PageEvent::Refused { view, message } => {
                in_view(view, cx, |view, _, cx| view.refused(message, cx))
            }
            PageEvent::State {
                view,
                url,
                loading,
                can_go_back,
                can_go_forward,
                ..
            } => in_view(view, cx, |view, window, cx| {
                view.told(&url, loading, can_go_back, can_go_forward, window, cx)
            }),
            PageEvent::Failed {
                view,
                code,
                description,
                url,
            } => in_view(view, cx, |view, window, cx| {
                view.load_failed(code, &description, &url, window, cx)
            }),
            PageEvent::Crashed { view } => in_view(view, cx, |view, _, cx| view.crashed(cx)),
            PageEvent::Focused { view, focused } => {
                in_view(view, cx, |view, _, cx| view.keyboard_told(focused, cx))
            }
            PageEvent::Closed { view } => in_view(view, cx, |view, _, cx| view.window_closed(cx)),
        },
        PageHostEvent::Exited { key, error } => {
            let pages = cx.global_mut::<WebPages>();
            let error = error.or_else(|| pages.host_errors.remove(&key));
            for view in pages.views_of(&key) {
                let error = error.clone();
                let _ = view.update(cx, |view, cx| view.host_exited(error, cx));
            }
        }
    }
}

/// Run something in the view a page's process names, with its window.
fn in_view(
    id: u64,
    cx: &mut App,
    run: impl FnOnce(&mut WebPageView, &mut Window, &mut Context<WebPageView>),
) {
    let Some((view, window)) = cx
        .global::<WebPages>()
        .views
        .iter()
        .find(|entry| entry.id == id)
        .map(|entry| (entry.view.clone(), entry.window))
    else {
        return;
    };
    let _ = window.update(cx, |_, window, cx| {
        let _ = view.update(cx, |view, cx| run(view, window, cx));
    });
}

/// Run something in the window of the view a page's process names, with nothing of it
/// being updated.
fn in_window(id: u64, cx: &mut App, run: impl FnOnce(&mut Window, &mut App)) {
    let Some(window) = cx
        .global::<WebPages>()
        .views
        .iter()
        .find(|entry| entry.id == id)
        .map(|entry| entry.window)
    else {
        return;
    };
    let _ = window.update(cx, |_, window, cx| run(window, cx));
}

/// Run something in the window of the view a page's process names.
fn in_shell(
    id: u64,
    cx: &mut App,
    run: impl FnOnce(&mut AppShell, &str, &mut Window, &mut Context<AppShell>),
) {
    let Some((shell, tab_id, window)) = cx
        .global::<WebPages>()
        .views
        .iter()
        .find(|entry| entry.id == id)
        .map(|entry| (entry.shell.clone(), entry.tab_id.clone(), entry.window))
    else {
        return;
    };
    let _ = window.update(cx, |_, window, cx| {
        let _ = shell.update(cx, |shell, cx| run(shell, &tab_id, window, cx));
    });
}

/// The routes of this computer for a page shown in a tab: the gateways are dialed over the
/// backend, and the page's session is the app's.
struct PageRoutes<A> {
    routes: SystemRoutes<A>,
    cx: AsyncApp,
}

impl<A, F> RouteDeps for PageRoutes<A>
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

impl<A, F> SessionBridge for PageRoutes<A>
where
    A: FnMut(DialPrompt) -> F,
    F: Future<Output = DialAnswer>,
{
    fn session(&mut self, key: &str) -> Option<WebPageSession> {
        self.cx.update(|cx| {
            let session = cx
                .global_mut::<WebPages>()
                .sessions
                .session(key, Instant::now());
            arm_release(cx);
            session
        })
    }

    async fn forward_running(&mut self, forward_id: &str) -> bool {
        forward_running(&self.routes.backend, forward_id).await
    }

    fn set_route(&mut self, route: WebPageRoute) -> Option<WebPageSession> {
        self.cx.update(|cx| set_page_route(route, cx))
    }
}

/// The gateway's sign-in and host-key questions, asked in this window under `key`.
pub(crate) fn window_asker(
    shell: WeakEntity<AppShell>,
    cx: AsyncApp,
    key: String,
) -> impl FnMut(DialPrompt) -> std::pin::Pin<Box<dyn Future<Output = DialAnswer>>> {
    move |prompt| {
        let (reply, answer) = async_channel::bounded::<DialAnswer>(1);
        let key = key.clone();
        let prompt = match prompt {
            DialPrompt::Auth(info) => SessionPrompt::Auth(info),
            DialPrompt::HostKey(challenge) => SessionPrompt::HostKey(challenge),
        };
        let mut cx = cx.clone();
        let shell = shell.clone();
        Box::pin(async move {
            let _ = shell.update(&mut cx, |shell, cx| {
                shell.queue_prompt(key, prompt, Some(PromptReply::Tunnel(reply)), cx)
            });
            // A question taken back (the window closed) cancels the dial.
            answer.recv().await.unwrap_or(DialAnswer::Auth(None))
        })
    }
}

/// The search for a route that a tab waits for.
struct Waiting {
    key: String,
    waiter: u64,
    _task: Task<()>,
}

/// A page's tab in a window.
struct PageTab {
    view: Entity<WebPageView>,
    /// The restore of a layout it was started under (`TabsState::restore_count`).
    restore: u32,
    seen_reconnect_request: u32,
    title: String,
    active: bool,
    waiting: Option<Waiting>,
    _subscription: Subscription,
}

/// The pages a window shows in its tabs.
#[derive(Default)]
pub struct ShellPages {
    tabs: HashMap<String, PageTab>,
    /// The chords the pages were last told to leave to the app.
    chords: Option<KeybindingOverrides>,
}

/// The patch of a page's tab for where its page is (`updateTab` in `WebPageView.tsx`).
fn status_patch(status: TabStatus, failure: Option<String>) -> TabPatch {
    let failed = failure.is_some();
    TabPatch {
        status: Some(status),
        failure_reason: Some(failure),
        disconnect_reason: Some(failed.then_some(DisconnectReason::Failed)),
        ..Default::default()
    }
}

impl AppShell {
    /// Make the views of new page tabs, drop those whose tab closed, and pass on titles,
    /// reconnects and which tab is in front. Called while the window is rendered: what the
    /// frame draws over the pages is asked for here and applied once it is painted.
    pub fn sync_web_pages(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let wanted: Vec<(String, String, WebProfile, u32, bool)> = self
            .tabs
            .tabs
            .iter()
            .filter(|tab| tab.tool.is_none())
            .filter_map(|tab| match &tab.profile {
                Some(SessionProfile::Web(profile)) => Some((
                    tab.id.clone(),
                    tab_title(tab).to_owned(),
                    profile.clone(),
                    tab.reconnect_request,
                    tab.connect_on_mount,
                )),
                _ => None,
            })
            .collect();
        // A restored tab may have the id of one that is open: its page starts over with it
        // (`key={`${restoreCount}:${tab.id}`}` of `PaneCanvas.tsx`).
        let restore = self.tabs.restore_count;
        let gone: Vec<String> = self
            .web_pages
            .tabs
            .iter()
            .filter(|(id, page)| {
                page.restore != restore || !wanted.iter().any(|(wanted, ..)| wanted == *id)
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in gone {
            if let Some(tab) = self.web_pages.tabs.remove(&id) {
                leave_route(tab.waiting, cx);
            }
        }
        if wanted.is_empty() {
            return;
        }
        if cx.try_global::<WebPages>().is_none() {
            return;
        }
        self.reserve_web_page_chords(cx);
        let browsers = cx.global::<WebPages>().browser_names.clone();
        let active = self.tabs.active_id.clone();
        for (id, title, profile, reconnect_request, connect_on_mount) in wanted {
            let is_active = active.as_deref() == Some(id.as_str());
            // A saved page opens with its current settings, which may be newer than the
            // tab's copy.
            let current = self.current_web_profile(&profile);
            if let Some(existing) = self.web_pages.tabs.get_mut(&id) {
                let reconnect = existing.seen_reconnect_request != reconnect_request;
                existing.seen_reconnect_request = reconnect_request;
                let retitle = existing.title != title;
                existing.title = title.clone();
                let activate = existing.active != is_active;
                existing.active = is_active;
                let view = existing.view.clone();
                view.update(cx, |view, cx| {
                    view.set_profile(current, window, cx);
                    view.set_browsers(browsers.clone(), cx);
                    if retitle {
                        view.set_title(title, cx);
                    }
                    if activate {
                        view.set_active(is_active, window, cx);
                    }
                    // Asked for from the tab: look for a route again, even if the last one
                    // seems alive.
                    if reconnect {
                        view.open(true, cx);
                    }
                });
                continue;
            }
            let view =
                self.new_web_page_view(&id, profile, current, &title, connect_on_mount, window, cx);
            let tab_id = id.clone();
            let subscription = cx.subscribe_in(
                &view,
                window,
                move |this, _, event: &WebPageViewEvent, window, cx| {
                    this.on_web_page_view_event(&tab_id, event, window, cx)
                },
            );
            self.web_pages.tabs.insert(
                id,
                PageTab {
                    view: view.clone(),
                    restore,
                    seen_reconnect_request: reconnect_request,
                    title,
                    active: is_active,
                    waiting: None,
                    _subscription: subscription,
                },
            );
            view.update(cx, |view, cx| {
                view.set_browsers(browsers.clone(), cx);
                view.set_active(is_active, window, cx);
                view.start(cx);
            });
        }
        // The page of the tab in front takes the keyboard when its tab comes to the front,
        // and gets it back from a dialog, as a terminal does (`sync_terminals`); menus and
        // dialogs keep it.
        let front = self.tabs.active_id.clone();
        if front != self.focused_tab
            && self.menu.is_none()
            && !self.modal_open()
            && let Some(id) = front.filter(|id| self.web_pages.tabs.contains_key(id))
        {
            self.focused_tab = Some(id.clone());
            cx.defer_in(window, move |this, window, cx| {
                this.focus_web_page(&id, window, cx);
            });
        }
        // What this frame draws over the pages is known once it is painted.
        occlusion::watch_frame(window);
        let shell = cx.entity().downgrade();
        window.on_next_frame(move |window, cx| {
            let _ = shell.update(cx, |shell, cx| shell.place_web_pages(window, cx));
        });
    }

    /// The frame is painted: every page goes where its tab drew it, without what the window
    /// draws over it, and a page whose tab was not drawn is hidden.
    fn place_web_pages(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let layers = occlusion::finish_frame(window);
        // What is dragged over a page is the window's: the page must not swallow it.
        let dragging = cx.has_active_drag();
        let views: Vec<Entity<WebPageView>> = self
            .web_pages
            .tabs
            .values()
            .map(|tab| tab.view.clone())
            .collect();
        for view in views {
            view.update(cx, |view, cx| view.place(&layers, dragging, window, cx));
        }
    }

    /// What the tab of a page shows, for a pane to mount; `None` for a tab that is no page
    /// or whose view is not made yet.
    pub fn web_page_element(&self, tab_id: &str) -> Option<AnyElement> {
        self.web_pages
            .tabs
            .get(tab_id)
            .map(|tab| tab.view.clone().into_any_element())
    }

    /// A page of this window holds the keyboard: the window counts as the active one although
    /// the display server says the keys go elsewhere.
    pub fn web_page_has_keyboard(&self, cx: &App) -> bool {
        self.web_pages
            .tabs
            .values()
            .any(|tab| tab.view.read(cx).has_keyboard())
    }

    /// Give the keyboard to the page of a tab (`focusTab`). False for a tab that is no page.
    pub fn focus_web_page(
        &mut self,
        tab_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(tab) = self.web_pages.tabs.get(tab_id) else {
            return false;
        };
        let view = tab.view.clone();
        view.update(cx, |view, cx| view.take_keyboard(window, cx));
        true
    }

    /// The view of a page's tab, known to the pages under a number of its own.
    #[allow(clippy::too_many_arguments)]
    fn new_web_page_view(
        &mut self,
        tab_id: &str,
        profile: WebProfile,
        current: WebProfile,
        title: &str,
        connect_on_mount: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<WebPageView> {
        let key = web_page_key(&profile);
        let pages = cx.global_mut::<WebPages>();
        let id = pages.next_view_id();
        let desktop = web_tabs_available() && pages.hosts.is_some();
        let parent = pages.embeds.then(|| window_xid(window)).flatten();
        let (send_key, hold_key) = (key.clone(), key.clone());
        let link = PageLink {
            send: Rc::new(move |command, cx| {
                cx.try_global::<WebPages>()
                    .is_some_and(|pages| pages.send(&send_key, command))
            }),
            hold: Rc::new(move |held, cx| {
                if cx.try_global::<WebPages>().is_none() {
                    return;
                }
                if held {
                    adopt_view(&hold_key, cx);
                } else {
                    view_gone(&hold_key, cx);
                }
            }),
        };
        let options = WebPageViewOptions {
            id,
            profile,
            current,
            title: title.to_owned(),
            connect_on_mount,
            desktop,
            parent,
            link,
        };
        let view = cx.new(|cx| WebPageView::new(options, window, cx));
        let entry = ViewEntry {
            id,
            key,
            tab_id: tab_id.to_owned(),
            shell: cx.entity().downgrade(),
            view: view.downgrade(),
            window: window.window_handle(),
        };
        cx.global_mut::<WebPages>().register(entry);
        let app: &mut App = cx;
        app.observe_release(&view, move |_, cx| {
            if cx.try_global::<WebPages>().is_some() {
                cx.global_mut::<WebPages>().unregister(id);
            }
        })
        .detach();
        view
    }

    /// The saved page a tab's profile names, as it is saved now.
    fn current_web_profile(&self, profile: &WebProfile) -> WebProfile {
        profile
            .profile_id
            .as_deref()
            .and_then(|id| self.catalog.profiles.iter().find(|host| host.id == id))
            .and_then(saved_web_profile)
            .unwrap_or_else(|| profile.clone())
    }

    /// `reserveWebPageChords`: the pages leave the chords of the app's own commands to it,
    /// as the person bound them.
    fn reserve_web_page_chords(&mut self, cx: &mut Context<Self>) {
        let overrides = self.keybinding_overrides();
        if self.web_pages.chords.as_ref() == Some(&overrides) {
            return;
        }
        if let Some(hosts) = &cx.global::<WebPages>().hosts {
            hosts.set_shortcuts(web_page_reserved_chords(&overrides));
        }
        self.web_pages.chords = Some(overrides);
    }

    fn on_web_page_view_event(
        &mut self,
        tab_id: &str,
        event: &WebPageViewEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            WebPageViewEvent::Route { fresh } => self.route_web_page(tab_id, *fresh, window, cx),
            WebPageViewEvent::Status { status, failure } => {
                self.tabs
                    .update(tab_id, status_patch(*status, failure.clone()));
                self.tabs_changed(cx);
            }
            WebPageViewEvent::OpenInBrowser {
                profile,
                title,
                url,
            } => self.open_web_page_in_browser(profile.clone(), title.clone(), url.clone(), cx),
            // `dom-ready`: the page of the tab in front takes the keyboard; menus and
            // dialogs keep it.
            WebPageViewEvent::Ready => {
                if self.tabs.active_id.as_deref() == Some(tab_id)
                    && self.menu.is_none()
                    && !self.modal_open()
                {
                    self.focused_tab = Some(tab_id.to_owned());
                    self.focus_web_page(tab_id, window, cx);
                }
            }
            WebPageViewEvent::Keyboard { held } => {
                // The page takes the keyboard from the window as the display server sees
                // it; the window is the active one all the same.
                let any = *held || self.web_page_has_keyboard(cx);
                occlusion::hold_keyboard(window, any);
                self.window_active = window.is_window_active() || any;
                // The pane of the page that took it is the one in front.
                if let Some(pane_id) = self
                    .tabs
                    .tab(tab_id)
                    .filter(|tab| *held && tab.pane_id != self.tabs.active_pane_id)
                    .map(|tab| tab.pane_id.clone())
                {
                    self.tabs.focus_pane(&pane_id);
                    self.tabs_changed(cx);
                }
                cx.notify();
            }
        }
    }

    /// A mouse button went down inside a page: its pane is the one in front, and the page
    /// has the keyboard.
    fn web_page_pressed(&mut self, tab_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(pane_id) = self.tabs.tab(tab_id).map(|tab| tab.pane_id.clone()) {
            self.tabs.focus_pane(&pane_id);
            self.tabs_changed(cx);
        }
        if let Some(tab) = self.web_pages.tabs.get(tab_id) {
            let view = tab.view.clone();
            view.update(cx, |view, cx| view.pressed(window, cx));
        }
    }

    /// `prepareWebPage`: wait for the page's session, starting the search for its route when
    /// no other tab of the page did.
    fn route_web_page(
        &mut self,
        tab_id: &str,
        fresh: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.web_pages.tabs.get_mut(tab_id) else {
            return;
        };
        let left = tab.waiting.take();
        let (profile, key, title) = {
            let view = tab.view.read(cx);
            (
                view.profile().clone(),
                view.key().to_owned(),
                view.title().to_owned(),
            )
        };
        leave_route(left, cx);
        let (waiter, started) = cx.global_mut::<WebPages>().preparations.join(&key);
        if let Some(started) = started {
            self.search_web_route(key.clone(), profile, title, fresh, started, cx);
        }
        let result = waiter.result;
        let waiting_tab = tab_id.to_owned();
        let task = cx.spawn_in(window, async move |this, cx| {
            // The wait was left: nobody is told.
            let Ok(result) = result.recv().await else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.web_page_routed(&waiting_tab, result, window, cx)
            });
        });
        if let Some(tab) = self.web_pages.tabs.get_mut(tab_id) {
            tab.waiting = Some(Waiting {
                key,
                waiter: waiter.id,
                _task: task,
            });
        }
    }

    /// `routePage`, for every tab that waits for this page: the gateways' questions are
    /// asked in this window, which started the search.
    fn search_web_route(
        &mut self,
        key: String,
        profile: WebProfile,
        title: String,
        fresh: bool,
        started: Started,
        cx: &mut Context<Self>,
    ) {
        let Some(backend) = self.data.backend() else {
            cx.global_mut::<WebPages>().preparations.finish(
                &key,
                started.serial,
                Err(RouteError::Failed(
                    "Web pages need the Muxus backend.".into(),
                )),
            );
            return;
        };
        let prompt_key = format!("web:{key}");
        let ask = window_asker(cx.entity().downgrade(), cx.to_async(), prompt_key.clone());
        cx.spawn(async move |this, cx| {
            let mut deps = PageRoutes {
                routes: SystemRoutes { backend, ask },
                cx: cx.clone(),
            };
            let told = cx.clone();
            let status_key = key.clone();
            let mut on_status = move |message: String| {
                told.update(|cx| tell_status(&status_key, &message, cx));
            };
            let options = RouteOptions {
                title: Some(&title),
                signal: Some(&started.cancel),
            };
            let result =
                route_page(&profile, &key, fresh, options, &mut on_status, &mut deps).await;
            cx.update(|cx| {
                cx.global_mut::<WebPages>()
                    .preparations
                    .finish(&key, started.serial, result)
            });
            // A dial that gave up takes its waiting questions with it.
            let _ = this.update(cx, |this, cx| this.close_prompts_of(&prompt_key, cx));
        })
        .detach();
    }

    /// The search a tab waited for has ended: its page is shown on the route that was found,
    /// or the tab says why there is none.
    fn web_page_routed(
        &mut self,
        tab_id: &str,
        result: Prepared,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.web_pages.tabs.get_mut(tab_id) else {
            return;
        };
        // The task that waited is the one running this: it ends here.
        let waited = tab.waiting.take();
        cx.defer(move |_| drop(waited));
        let view = tab.view.clone();
        let key = view.read(cx).key().to_owned();
        let result = result.and_then(|session| {
            route_host(&key, &session, cx)
                .map(|()| session)
                .map_err(RouteError::Failed)
        });
        view.update(cx, |view, cx| match result {
            Ok(session) => view.routed(&session, window, cx),
            Err(error) => view.route_failed(&error, cx),
        });
    }

    /// A chord pressed inside a page, which the page left to the app (`onWebPageKey`): the
    /// first command that has a use for it runs; with none the key is the page's again, as a
    /// browser would take it.
    fn run_web_page_key(&mut self, key: &WebPageKey, window: &mut Window, cx: &mut Context<Self>) {
        // The shortcuts editor is recording a chord: every key belongs to it.
        if muxus_app::features::settings::view::shortcuts::chord_capture_active(cx) {
            return;
        }
        let chord = ChordEvent {
            key: key.key.clone(),
            code: key.code.clone(),
            ctrl_key: key.ctrl_key,
            alt_key: key.alt_key,
            shift_key: key.shift_key,
            meta_key: key.meta_key,
        };
        let button_commands = command_button_commands(&self.prefs.command_buttons);
        let overrides = self.keybinding_overrides();
        let index = BindingIndex::with_extra(&overrides, &button_commands);
        let commands: Vec<String> = index
            .commands_for_event(&chord)
            .iter()
            .filter(|command| {
                !matches!(
                    command.category,
                    CommandCategory::Terminal | CommandCategory::Buttons
                )
            })
            .map(|command| command.id.clone())
            .collect();
        for command in commands {
            if self.run_command(&command, window, cx) {
                return;
            }
        }
        // No command had a use for it (no pane on that side): the key is the page's again.
        let Some(control) = web_page_key_control(key, cfg!(target_os = "macos")) else {
            return;
        };
        let view = cx
            .global::<WebPages>()
            .views
            .iter()
            .find(|entry| entry.id == key.view_id)
            .map(|entry| entry.view.clone());
        if let Some(view) = view {
            let _ = view.update(cx, |view, cx| match control {
                WebPageControl::Back => view.go_back(cx),
                WebPageControl::Forward => view.go_forward(cx),
                WebPageControl::Reload => view.reload(cx),
                WebPageControl::Pressed => {}
            });
        }
    }
}

/// A tab stops waiting for its page's route. With nobody left to wait, the search ends.
fn leave_route(waiting: Option<Waiting>, cx: &mut App) {
    if let Some(waiting) = waiting {
        cx.global_mut::<WebPages>()
            .preparations
            .leave(&waiting.key, waiting.waiter);
    }
}

/// What the search for a page's route says meanwhile, for the tabs that wait for it.
fn tell_status(key: &str, message: &str, cx: &mut App) {
    for view in cx.global::<WebPages>().views_of(key) {
        let _ = view.update(cx, |view, cx| view.set_status(message, cx));
    }
}

/// The app's window as the display server knows it, where a page can be put inside it.
#[cfg(target_os = "linux")]
fn window_xid(window: &Window) -> Option<u64> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Xcb(handle) => Some(u64::from(handle.window.get())),
        _ => None,
    }
}

#[cfg(not(target_os = "linux"))]
fn window_xid(_: &Window) -> Option<u64> {
    None
}
