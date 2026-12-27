//! The process that shows the views of one saved page (`electron/src/web-pages.ts`, where a
//! view is a `<webview>` of the page's session partition). Every view shares the page's
//! cookie jar, storage and route. A view is a part of the app's window where the app names
//! one and the platform lets this process draw there; otherwise it gets a window of its own,
//! which follows its tab: it opens, comes to the front and closes with it.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::io::BufRead;
use std::rc::Rc;

use muxus_core::web_pages::WebPageKey;
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy, EventLoopWindowTarget};
use tao::window::{Window, WindowBuilder, WindowId};
use wry::dpi::{PhysicalPosition, PhysicalSize};
#[cfg(target_os = "linux")]
use wry::raw_window_handle as rwh;
use wry::{Rect, WebContext, WebViewBuilder};

use super::{guarded, set_app_icon};
use crate::keys::{BrowserKey, PageKeyAction, WindowChord, page_key_action};
use crate::pages::is_page_key;
use crate::protocol::{PageCommand, PageEvent, PageHostLaunch, ViewBounds};
use crate::report;
use crate::request::{is_proxy, is_window_url, proxy_port};

/// What every view of the page reads while it runs.
pub(super) struct Shared {
    /// The chords of the app's own commands.
    pub reserved: RefCell<HashSet<String>>,
    /// The port of the page's proxy, when it goes through one.
    pub proxy: Cell<Option<u16>>,
}

/// `<tab title> — <page title>`, or the tab's title while the page has none.
pub(super) fn window_title(tab_title: &str, page_title: &str) -> String {
    if page_title.is_empty() || page_title == tab_title {
        tab_title.to_owned()
    } else {
        format!("{tab_title} — {page_title}")
    }
}

/// What a key pressed in a page comes to (`before-input-event` of a page's view): whether
/// the page must not see it, and the browser's own doing for the one who holds the view.
pub(super) fn key_pressed(shared: &Shared, key: WebPageKey) -> (bool, Option<BrowserKey>) {
    let view = key.view_id;
    let action = page_key_action(&key, &shared.reserved.borrow(), cfg!(target_os = "macos"));
    match action {
        PageKeyAction::Window(WindowChord::CloseTab) | PageKeyAction::CloseTab => {
            report(&PageEvent::CloseTab { view });
        }
        PageKeyAction::Window(WindowChord::CycleTab { back }) => {
            report(&PageEvent::CycleTab { view, back });
        }
        PageKeyAction::Reserved => report(&PageEvent::Key { key }),
        PageKeyAction::Browser(browser) => return (true, Some(browser)),
        PageKeyAction::Page => return (false, None),
    }
    (true, None)
}

/// The app's window a view is a part of.
#[cfg(target_os = "linux")]
struct Parent(rwh::RawWindowHandle);

#[cfg(target_os = "linux")]
impl rwh::HasWindowHandle for Parent {
    fn window_handle(&self) -> Result<rwh::WindowHandle<'_>, rwh::HandleError> {
        // SAFETY: the handle names a window of the app that started this process. Should
        // that window be gone, the display server refuses the request made with its name,
        // which is an error the caller sees; nothing here reads memory through the handle.
        Ok(unsafe { rwh::WindowHandle::borrow_raw(self.0) })
    }
}

/// The window the app named, where another process can draw in it and that is known to
/// work: under X11. Wayland has no way to, and neither has macOS; a window of Windows could
/// take a view of another process, which nobody has tried with WebView2 here.
#[cfg(target_os = "linux")]
fn parent_handle(id: u64) -> Option<Parent> {
    if !super::linux::runs_on_x11() {
        return None;
    }
    let window = std::ffi::c_ulong::try_from(id)
        .ok()
        .filter(|window| *window != 0)?;
    Some(Parent(rwh::XlibWindowHandle::new(window).into()))
}

fn rect(bounds: ViewBounds) -> Rect {
    Rect {
        position: PhysicalPosition::new(bounds.x, bounds.y).into(),
        size: PhysicalSize::new(bounds.width.max(1), bounds.height.max(1)).into(),
    }
}

/// What a view is made from, kept to make it again.
#[derive(Clone)]
struct ViewSpec {
    view: u64,
    url: String,
    /// The window of the app the view is to be a part of.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    parent: Option<u64>,
    bounds: ViewBounds,
    visible: bool,
}

struct View {
    /// Dropped before its window.
    webview: Rc<wry::WebView>,
    /// The view's own window; none for a view that is a part of the app's.
    window: Option<Rc<Window>>,
    spec: ViewSpec,
    tab_title: Rc<RefCell<String>>,
    page_title: Rc<RefCell<String>>,
}

enum PageUserEvent {
    Command(PageCommand),
}

struct Host {
    context: WebContext,
    shared: Rc<Shared>,
    views: HashMap<u64, View>,
}

/// Where a view is built.
enum Place {
    #[cfg(target_os = "linux")]
    Child(Parent),
    Window(Rc<Window>),
}

impl Host {
    fn open(
        &mut self,
        target: &EventLoopWindowTarget<PageUserEvent>,
        spec: ViewSpec,
        title: String,
    ) {
        let view = spec.view;
        if self.views.contains_key(&view) {
            return;
        }
        if !is_window_url(&spec.url) {
            report(&PageEvent::Refused {
                view,
                message: format!("{} is not an address a tab can show.", spec.url),
            });
            return;
        }
        let tab_title = Rc::new(RefCell::new(title));
        // A part of the app's window where that works; a window of its own otherwise.
        #[cfg(target_os = "linux")]
        let embedded = spec
            .parent
            .and_then(parent_handle)
            .and_then(|parent| self.build(&spec, &tab_title, Place::Child(parent)).ok());
        #[cfg(not(target_os = "linux"))]
        let embedded = None;
        let built = match embedded {
            Some(built) => Ok(built),
            None => WindowBuilder::new()
                .with_title(tab_title.borrow().as_str())
                .with_inner_size(LogicalSize::new(1200., 800.))
                .build(target)
                .map_err(|error| format!("Cannot open a window for the page: {error}"))
                .and_then(|window| {
                    set_app_icon(&window);
                    self.build(&spec, &tab_title, Place::Window(Rc::new(window)))
                }),
        };
        match built {
            Ok(built) => {
                report(&PageEvent::Opened {
                    view,
                    embedded: built.window.is_none(),
                });
                self.views.insert(view, built);
            }
            Err(message) => report(&PageEvent::Refused { view, message }),
        }
    }

    fn build(
        &mut self,
        spec: &ViewSpec,
        tab_title: &Rc<RefCell<String>>,
        place: Place,
    ) -> Result<View, String> {
        let view = spec.view;
        let page_title = Rc::new(RefCell::new(String::new()));
        let window = match &place {
            Place::Window(window) => Some(window.clone()),
            #[cfg(target_os = "linux")]
            Place::Child(_) => None,
        };
        let mut builder =
            guarded(WebViewBuilder::new_with_web_context(&mut self.context)).with_url(&spec.url);
        #[cfg(not(target_os = "linux"))]
        let tracked = Rc::new(other::Tracked::default());
        #[cfg(not(target_os = "linux"))]
        {
            builder = other::prepare(builder, view, &self.shared, &tracked);
        }
        let (titled, tab, page) = (window.clone(), tab_title.clone(), page_title.clone());
        #[cfg(not(target_os = "linux"))]
        let told = tracked.clone();
        builder = builder.with_document_title_changed_handler(move |title| {
            if let Some(window) = &titled {
                window.set_title(&window_title(&tab.borrow(), &title));
            }
            #[cfg(not(target_os = "linux"))]
            told.titled(view, &title);
            *page.borrow_mut() = title;
        });
        let built = match &place {
            #[cfg(target_os = "linux")]
            Place::Child(parent) => builder
                .with_bounds(rect(spec.bounds))
                .with_visible(spec.visible)
                .with_focused(false)
                .build_as_child(parent),
            Place::Window(window) => {
                #[cfg(target_os = "linux")]
                {
                    use tao::platform::unix::WindowExtUnix;
                    use wry::WebViewBuilderExtUnix;
                    match window.default_vbox() {
                        Some(container) => builder.with_focused(true).build_gtk(container),
                        None => Err(wry::Error::UnsupportedWindowHandle),
                    }
                }
                #[cfg(not(target_os = "linux"))]
                {
                    builder.with_focused(true).build(window.as_ref())
                }
            }
        };
        let webview = Rc::new(built.map_err(|error| format!("Cannot show the page: {error}"))?);
        #[cfg(target_os = "linux")]
        {
            use wry::WebViewExtUnix;
            let hooks = super::linux::PageHooks {
                view,
                shared: self.shared.clone(),
                embedded: match &window {
                    Some(_) => None,
                    None => spec.parent.and_then(|parent| u32::try_from(parent).ok()),
                },
                held: Cell::new(None),
                told: RefCell::new(None),
            };
            super::linux::attach_page(&webview.webview(), Rc::new(hooks));
            super::linux::set_proxy(&webview.webview(), self.shared.proxy.get());
        }
        #[cfg(not(target_os = "linux"))]
        tracked.shows(&webview);
        // A view asked for out of sight, as for a tab that is not in front, stays there
        // until it is placed: what was built for it may have been put on the screen.
        if window.is_none() && !spec.visible {
            let _ = webview.set_visible(false);
        }
        Ok(View {
            webview,
            window,
            spec: spec.clone(),
            tab_title: tab_title.clone(),
            page_title,
        })
    }

    fn close_view(&mut self, id: u64) {
        let Some(view) = self.views.remove(&id) else {
            return;
        };
        if view.window.is_none() {
            #[cfg(target_os = "linux")]
            super::x11::return_keyboard(id);
            // Taken off the screen while its window is still there to be asked.
            let _ = view.webview.set_visible(false);
        }
    }

    /// The view a window of this process belongs to.
    fn view_of(&self, window: WindowId) -> Option<u64> {
        self.views
            .iter()
            .find(|(_, view)| view.window.as_ref().is_some_and(|own| own.id() == window))
            .map(|(id, _)| *id)
    }

    fn place(&mut self, id: u64, bounds: ViewBounds, visible: bool, holes: &[ViewBounds]) {
        let Some(view) = self.views.get_mut(&id) else {
            return;
        };
        // A window of its own is where the person put it.
        if view.window.is_some() {
            return;
        }
        // A view that is shown again is laid out anew, so its place is set after that.
        let shown = visible && !view.spec.visible;
        if visible != view.spec.visible {
            let _ = view.webview.set_visible(visible);
            view.spec.visible = visible;
        }
        if visible && (bounds != view.spec.bounds || shown) {
            let _ = view.webview.set_bounds(rect(bounds));
        }
        view.spec.bounds = bounds;
        if !visible {
            return;
        }
        #[cfg(target_os = "linux")]
        {
            use wry::WebViewExtUnix;
            super::x11::shape(&view.webview.webview(), bounds, holes);
        }
        #[cfg(not(target_os = "linux"))]
        let _ = holes;
    }

    fn focus(&self, id: u64) {
        let Some(view) = self.views.get(&id) else {
            return;
        };
        match &view.window {
            Some(window) => {
                if window.is_minimized() {
                    window.set_minimized(false);
                }
                window.set_focus();
            }
            None => {
                #[cfg(target_os = "linux")]
                if let Some(parent) = view
                    .spec
                    .parent
                    .and_then(|parent| u32::try_from(parent).ok())
                {
                    use wry::WebViewExtUnix;
                    super::x11::give_keyboard(&view.webview.webview(), id, parent);
                }
                #[cfg(not(target_os = "linux"))]
                let _ = view.webview.focus();
            }
        }
    }

    fn blur(&self, id: u64) {
        let Some(view) = self.views.get(&id) else {
            return;
        };
        if view.window.is_some() {
            return;
        }
        #[cfg(target_os = "linux")]
        super::x11::return_keyboard(id);
        #[cfg(not(target_os = "linux"))]
        let _ = view.webview.focus_parent();
    }

    fn reload(&self, id: u64, ignore_cache: bool) {
        let Some(view) = self.views.get(&id) else {
            return;
        };
        #[cfg(target_os = "linux")]
        {
            use wry::WebViewExtUnix;
            super::linux::run_browser_key(
                &view.webview.webview(),
                if ignore_cache {
                    BrowserKey::ReloadIgnoringCache
                } else {
                    BrowserKey::Reload
                },
            );
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = ignore_cache;
            let _ = view.webview.reload();
        }
    }

    fn stop(&self, id: u64) {
        let Some(view) = self.views.get(&id) else {
            return;
        };
        #[cfg(target_os = "linux")]
        {
            use webkit2gtk::WebViewExt;
            use wry::WebViewExtUnix;
            view.webview.webview().stop_loading();
        }
        #[cfg(not(target_os = "linux"))]
        let _ = view.webview.evaluate_script("window.stop()");
    }

    /// The page's route changed: every view goes on through the new one. True when this
    /// process cannot do that and ends, for the app to start the page again: WebView2 and
    /// WKWebView take their proxy when the first view is made.
    fn route(&mut self, proxy: Option<String>) -> bool {
        if proxy.as_deref().is_some_and(|proxy| !is_proxy(proxy)) {
            return false;
        }
        let port = proxy.as_deref().and_then(proxy_port);
        if port == self.shared.proxy.get() {
            return false;
        }
        self.shared.proxy.set(port);
        #[cfg(target_os = "linux")]
        {
            if let Some(view) = self.views.values().next() {
                use wry::WebViewExtUnix;
                super::linux::set_proxy(&view.webview.webview(), port);
            }
            false
        }
        #[cfg(not(target_os = "linux"))]
        true
    }

    /// True when the process is to end.
    fn handle(
        &mut self,
        command: PageCommand,
        target: &EventLoopWindowTarget<PageUserEvent>,
    ) -> bool {
        match command {
            PageCommand::Open {
                view,
                url,
                title,
                parent,
                bounds,
                visible,
            } => {
                let spec = ViewSpec {
                    view,
                    url,
                    parent,
                    bounds: bounds.unwrap_or_default(),
                    visible,
                };
                self.open(target, spec, title);
            }
            PageCommand::Navigate { view, url } => {
                if is_window_url(&url)
                    && let Some(view) = self.views.get(&view)
                {
                    let _ = view.webview.load_url(&url);
                }
            }
            PageCommand::Back { view } => {
                if let Some(view) = self.views.get(&view)
                    && view.webview.can_go_back().unwrap_or(false)
                {
                    let _ = view.webview.go_back();
                }
            }
            PageCommand::Forward { view } => {
                if let Some(view) = self.views.get(&view)
                    && view.webview.can_go_forward().unwrap_or(false)
                {
                    let _ = view.webview.go_forward();
                }
            }
            PageCommand::Reload { view, ignore_cache } => self.reload(view, ignore_cache),
            PageCommand::Stop { view } => self.stop(view),
            PageCommand::Place {
                view,
                bounds,
                visible,
                holes,
            } => self.place(view, bounds, visible, &holes),
            PageCommand::Focus { view } => self.focus(view),
            PageCommand::Blur { view } => self.blur(view),
            PageCommand::Title { view, title } => {
                if let Some(view) = self.views.get(&view) {
                    if let Some(window) = &view.window {
                        window.set_title(&window_title(&title, &view.page_title.borrow()));
                    }
                    *view.tab_title.borrow_mut() = title;
                }
            }
            PageCommand::CloseView { view } => self.close_view(view),
            PageCommand::Route { proxy } => return self.route(proxy),
            PageCommand::Shortcuts { chords } => {
                *self.shared.reserved.borrow_mut() = chords.into_iter().collect();
                #[cfg(not(target_os = "linux"))]
                for view in self.views.values() {
                    other::tell_chords(&view.webview, &self.shared);
                }
            }
            PageCommand::Close => return true,
        }
        false
    }
}

/// The app's commands, read from stdin on a thread of their own; its stdin ending (the app
/// quit or crashed) ends the process too.
fn read_commands(
    mut commands: impl BufRead + Send + 'static,
    proxy: EventLoopProxy<PageUserEvent>,
) {
    std::thread::spawn(move || {
        let mut text = String::new();
        loop {
            text.clear();
            match commands.read_line(&mut text) {
                Ok(read) if read > 0 => {
                    if let Ok(command) = serde_json::from_str::<PageCommand>(&text) {
                        let _ = proxy.send_event(PageUserEvent::Command(command));
                    }
                }
                _ => break,
            }
        }
        let _ = proxy.send_event(PageUserEvent::Command(PageCommand::Close));
    });
}

fn fail(message: impl Into<String>) -> i32 {
    report(&PageEvent::Error {
        message: message.into(),
    });
    1
}

/// Show the page's views until the app says to stop or goes away.
pub(super) fn run(launch: PageHostLaunch, commands: impl BufRead + Send + 'static) -> i32 {
    if !is_page_key(&launch.key)
        || launch
            .proxy
            .as_deref()
            .is_some_and(|proxy| !is_proxy(proxy))
    {
        return fail("The page cannot be shown: its session has no valid name or route.");
    }
    #[cfg(target_os = "linux")]
    {
        if let Err(error) = gtk::init() {
            return fail(format!("Cannot show the page: {error}"));
        }
        super::linux::survive_display_errors();
    }
    let event_loop = EventLoopBuilder::<PageUserEvent>::with_user_event().build();
    read_commands(commands, event_loop.create_proxy());
    // One cookie jar and storage for each page, so a page keeps its logins and never shares
    // them with another page or with Muxus.
    let mut host = Host {
        context: WebContext::new(Some(launch.data_directory.clone())),
        shared: Rc::new(Shared {
            reserved: RefCell::new(launch.shortcuts.into_iter().collect()),
            proxy: Cell::new(launch.proxy.as_deref().and_then(proxy_port)),
        }),
        views: HashMap::new(),
    };
    report(&PageEvent::Ready);

    event_loop.run(move |event, target, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(PageUserEvent::Command(command)) => {
                if host.handle(command, target) {
                    // The views go before the loop does.
                    host.views.clear();
                    *control_flow = ControlFlow::Exit;
                }
            }
            Event::WindowEvent {
                window_id,
                event: WindowEvent::CloseRequested,
                ..
            } => {
                if let Some(view) = host.view_of(window_id) {
                    host.close_view(view);
                    report(&PageEvent::Closed { view });
                }
            }
            Event::WindowEvent {
                window_id,
                event: WindowEvent::Focused(focused),
                ..
            } => {
                if let Some(view) = host.view_of(window_id) {
                    report(&PageEvent::Focused { view, focused });
                }
            }
            _ => {}
        }
    })
}

/// What WebView2 and WKWebView are told and asked through wry alone: the page's keys and
/// presses come from a script in the page, and its state from the load and title handlers.
#[cfg(not(target_os = "linux"))]
mod other {
    use std::cell::{Cell, RefCell};
    use std::rc::{Rc, Weak};

    use muxus_core::web_pages::WebPageKey;
    use wry::{PageLoadEvent, ProxyConfig, ProxyEndpoint, WebViewBuilder};

    use super::{Shared, key_pressed};
    use crate::keys::{BrowserKey, browser_chords};
    use crate::protocol::PageEvent;
    use crate::report;

    /// What is known of a view between two things it tells.
    #[derive(Default)]
    pub(super) struct Tracked {
        url: RefCell<String>,
        title: RefCell<String>,
        loading: Cell<bool>,
        webview: RefCell<Weak<wry::WebView>>,
    }

    impl Tracked {
        pub(super) fn shows(&self, webview: &Rc<wry::WebView>) {
            *self.webview.borrow_mut() = Rc::downgrade(webview);
        }

        pub(super) fn titled(&self, view: u64, title: &str) {
            *self.title.borrow_mut() = title.to_owned();
            self.tell(view);
        }

        fn tell(&self, view: u64) {
            let webview = self.webview.borrow().upgrade();
            let can = |ask: fn(&wry::WebView) -> wry::Result<bool>| {
                webview
                    .as_deref()
                    .is_some_and(|webview| ask(webview).unwrap_or(false))
            };
            report(&PageEvent::State {
                view,
                url: self.url.borrow().clone(),
                title: self.title.borrow().clone(),
                loading: self.loading.get(),
                can_go_back: can(wry::WebView::can_go_back),
                can_go_forward: can(wry::WebView::can_go_forward),
            });
        }
    }

    /// The script every page starts with: it holds back the keys that are not the page's
    /// and says when a mouse button goes down or the page gets the keyboard.
    const BRIDGE: &str = r#"(() => {
  if (window.__muxusChords) return;
  let taken = new Set();
  window.__muxusChords = (list) => { taken = new Set(list); };
  const tell = (message) => window.ipc.postMessage(JSON.stringify(message));
  const punctuation = { '-': 'Minus', '_': 'Minus', '=': 'Equal', '+': 'Equal', '/': 'Slash',
    '?': 'Slash', ',': 'Comma', '.': 'Period', '[': 'BracketLeft', ']': 'BracketRight' };
  const printed = (key) => {
    if (key.length !== 1) return undefined;
    if (/^[a-z]$/i.test(key)) return 'Key' + key.toUpperCase();
    if (/^[0-9]$/.test(key)) return 'Digit' + key;
    return punctuation[key];
  };
  const signature = (e) => (e.ctrlKey ? 'C' : '') + (e.altKey ? 'A' : '') + (e.shiftKey ? 'S' : '')
    + (e.metaKey ? 'M' : '') + ':' + (printed(e.key) || e.code);
  window.addEventListener('keydown', (e) => {
    if (!taken.has(signature(e))) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    tell({ t: 'key', key: e.key, code: e.code, ctrlKey: e.ctrlKey, altKey: e.altKey,
      shiftKey: e.shiftKey, metaKey: e.metaKey, repeat: e.repeat });
  }, true);
  window.addEventListener('mousedown', () => tell({ t: 'press' }), true);
  window.addEventListener('focus', () => tell({ t: 'focus', focused: true }));
  window.addEventListener('blur', () => tell({ t: 'focus', focused: false }));
})();"#;

    fn chords(shared: &Shared) -> String {
        let mut taken: Vec<String> = shared.reserved.borrow().iter().cloned().collect();
        taken.extend(
            browser_chords(cfg!(target_os = "macos"))
                .into_iter()
                .map(str::to_owned),
        );
        serde_json::to_string(&taken).unwrap_or_else(|_| "[]".into())
    }

    /// The chords of the app's commands changed: tell the page that is loaded.
    pub(super) fn tell_chords(webview: &wry::WebView, shared: &Shared) {
        let _ = webview.evaluate_script(&format!(
            "window.__muxusChords && window.__muxusChords({})",
            chords(shared)
        ));
    }

    #[derive(serde::Deserialize)]
    #[serde(tag = "t", rename_all = "camelCase")]
    enum Told {
        Key(WebPageKey),
        Press,
        Focus { focused: bool },
    }

    pub(super) fn prepare<'a>(
        mut builder: WebViewBuilder<'a>,
        view: u64,
        shared: &Rc<Shared>,
        tracked: &Rc<Tracked>,
    ) -> WebViewBuilder<'a> {
        if let Some(port) = shared.proxy.get() {
            // Every request, name lookups included, goes through the SOCKS5 forward on the
            // page's SSH gateway; names only the gateway knows resolve there.
            builder = builder.with_proxy_config(ProxyConfig::Socks5(ProxyEndpoint {
                host: "127.0.0.1".into(),
                port: port.to_string(),
            }));
        }
        let (loads, keys, hears) = (tracked.clone(), shared.clone(), tracked.clone());
        builder
            .with_initialization_script_for_main_only(
                format!("{BRIDGE}\nwindow.__muxusChords({});", chords(shared)),
                true,
            )
            .with_on_page_load_handler(move |event, url| {
                *loads.url.borrow_mut() = url;
                loads.loading.set(matches!(event, PageLoadEvent::Started));
                loads.tell(view);
            })
            .with_ipc_handler(
                move |request| match serde_json::from_str::<Told>(request.body()) {
                    Ok(Told::Key(key)) => {
                        let key = WebPageKey {
                            view_id: view,
                            ..key
                        };
                        let (_, browser) = key_pressed(&keys, key);
                        let webview = hears.webview.borrow().upgrade();
                        if let (Some(browser), Some(webview)) = (browser, webview) {
                            let _ = match browser {
                                BrowserKey::Back => webview.go_back(),
                                BrowserKey::Forward => webview.go_forward(),
                                BrowserKey::Reload | BrowserKey::ReloadIgnoringCache => {
                                    webview.reload()
                                }
                            };
                        }
                    }
                    Ok(Told::Press) => report(&PageEvent::Pressed { view }),
                    Ok(Told::Focus { focused }) => report(&PageEvent::Focused { view, focused }),
                    Err(_) => {}
                },
            )
    }
}

#[cfg(test)]
mod tests {
    use super::window_title;

    #[test]
    fn titles_a_window_after_its_tab_and_the_page() {
        assert_eq!(window_title("Grafana", ""), "Grafana");
        assert_eq!(window_title("Grafana", "Home"), "Grafana — Home");
        assert_eq!(window_title("Grafana", "Grafana"), "Grafana");
    }
}
