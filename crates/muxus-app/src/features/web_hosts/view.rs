//! The tab of a saved web page (`components/WebPageView.tsx`): the browser bar, the page
//! under it, and the notice that stands in for the page while there is none to show.
//!
//! The page itself is drawn by a process of its own (see `muxus_webview`). Where the display
//! server lets a window sit inside another one, the page is in the tab: the view tells the
//! process where its tab is, and what of it the window draws over. Elsewhere the page is in
//! a window of its own, which opens, comes forward and closes with the tab, and the tab
//! says so under the same bar.

use std::cell::Cell;
use std::rc::Rc;

use muxus_core::protocol::WebProfile;
use muxus_core::web_pages::{WebPageBrowsers, WebPageSession};
use muxus_ui::gpui_kit::base::input::{InputEvent, InputState};
use muxus_ui::gpui_kit::prelude::FluentBuilder;
use muxus_ui::gpui_kit::{
    AnyElement, App, AppContext, Bounds, Context, Div, Entity, EventEmitter, FocusHandle,
    Focusable, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Pixels, Render,
    SharedString, StatefulInteractiveElement, Styled, Subscription, Window, canvas, div, px,
    relative,
};
use muxus_ui::icon::icon;
use muxus_ui::label::{label, paragraph};
use muxus_ui::theme::{ActiveTheme, Theme};
use muxus_ui::widgets::progress::{CircularProgress, linear_progress_indeterminate};
use muxus_ui::widgets::search_field::input_base_disabled;
use muxus_ui::widgets::tooltip::Tooltip;
use muxus_ui::widgets::{Button, ButtonColor, IconButton};
use muxus_webview::{PageCommand, ViewBounds};

use super::offer::web_browser_offer;
use super::page::{NoticeKind, PageBar, PageNotice, PagePhase, PageState};
use super::routes::{RouteError, web_address, web_page_key};
use crate::features::host_editor::logic::web_draft::normalize_web_url;
use crate::state::tabs::TabStatus;

/// What stands where the page is while it is shown in a window of its own.
pub const OWN_WINDOW_NOTICE: &str = "This page is open in a window of its own.";
/// The button under it, which brings that window forward.
pub const SHOW_WINDOW: &str = "Show window";
/// What a tab says whose page's process ended by itself.
pub const PROCESS_ENDED: &str = "The page stopped working.";

/// What a page's tab asks of its window.
#[derive(Debug, Clone, PartialEq)]
pub enum WebPageViewEvent {
    /// Look for the page's route (`prepareWebPage`); `fresh` from the top of the list.
    Route { fresh: bool },
    /// Where the tab's page is (`updateTab`).
    Status {
        status: TabStatus,
        failure: Option<String>,
    },
    /// Hand the page to a browser of this computer, at the address it is on.
    OpenInBrowser {
        profile: WebProfile,
        title: String,
        url: String,
    },
    /// The page took the keyboard, or lost it. One that has it is in the pane in front.
    Keyboard { held: bool },
    /// The page's view is there and tells of itself for the first time.
    Ready,
}

/// Asks something of a page's process; false when the page has none.
pub type SendPage = Rc<dyn Fn(PageCommand, &mut App) -> bool>;
/// Tells that a view holds its page's session from now on, or lets go of it.
pub type HoldPage = Rc<dyn Fn(bool, &mut App)>;

/// How a view reaches what draws its page.
#[derive(Clone)]
pub struct PageLink {
    pub send: SendPage,
    pub hold: HoldPage,
}

/// A button of the browser bar: its icon, and how large that is drawn.
struct Tool {
    id: &'static str,
    icon: &'static str,
    size: f32,
}

impl Tool {
    const fn new(id: &'static str, icon: &'static str) -> Self {
        Self {
            id,
            icon,
            size: 18.,
        }
    }
}

impl PageLink {
    /// A link to nothing, for a view that is only looked at.
    pub fn none() -> Self {
        Self {
            send: Rc::new(|_, _| false),
            hold: Rc::new(|_, _| {}),
        }
    }
}

/// What a view is made from.
pub struct WebPageViewOptions {
    /// The number the page's process knows the view by.
    pub id: u64,
    /// The page as the tab holds it; its session is named after this.
    pub profile: WebProfile,
    /// The page as it is saved now.
    pub current: WebProfile,
    pub title: String,
    /// The tab was just opened: it looks for its route at once.
    pub connect_on_mount: bool,
    /// This build shows pages in tabs.
    pub desktop: bool,
    /// The app's window, where a page can be put inside it.
    pub parent: Option<u64>,
    pub link: PageLink,
}

/// Where the tab drew the page, as the last frame painted it.
#[derive(Default)]
struct Slot {
    bounds: Cell<Option<Bounds<Pixels>>>,
    painted: Cell<bool>,
}

/// What the page's process was last told about the view's place.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Placed {
    bounds: ViewBounds,
    visible: bool,
    holes: Vec<ViewBounds>,
}

/// A rectangle of the window in the display's own pixels.
fn device_bounds(bounds: Bounds<Pixels>, scale: f32) -> ViewBounds {
    let left = (f32::from(bounds.origin.x) * scale).round();
    let top = (f32::from(bounds.origin.y) * scale).round();
    let right = (f32::from(bounds.origin.x + bounds.size.width) * scale).round();
    let bottom = (f32::from(bounds.origin.y + bounds.size.height) * scale).round();
    ViewBounds {
        x: left as i32,
        y: top as i32,
        width: (right - left).max(0.) as u32,
        height: (bottom - top).max(0.) as u32,
    }
}

/// What the window draws over the page: the layers that reach into `bounds`.
fn holes_over(bounds: Bounds<Pixels>, layers: &[Bounds<Pixels>], scale: f32) -> Vec<ViewBounds> {
    layers
        .iter()
        .map(|layer| layer.intersect(&bounds))
        .filter(|hole| hole.size.width > px(0.) && hole.size.height > px(0.))
        .map(|hole| device_bounds(hole, scale))
        .collect()
}

/// The tab of a saved web page.
pub struct WebPageView {
    id: u64,
    /// The page's session (`webPageKey` of the tab's profile): fixed when the tab is made.
    key: String,
    profile: WebProfile,
    title: String,
    state: PageState,
    desktop: bool,
    link: PageLink,
    /// The browsers of this computer, for what the page is offered.
    browsers: Option<WebPageBrowsers>,
    /// The page's session is held for this view.
    held: bool,
    /// The page's process was asked to show the view.
    asked: bool,
    /// The view told of itself since it was asked for.
    ready: bool,
    parent: Option<u64>,
    /// The page is inside the tab; otherwise in a window of its own.
    embedded: bool,
    slot: Rc<Slot>,
    placed: Option<Placed>,
    /// The page was told to take the keyboard.
    keyboard: bool,
    /// The page says it has the keyboard.
    has_keyboard: bool,
    active: bool,
    address: Entity<InputState>,
    /// Someone is typing an address.
    typing: bool,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<WebPageViewEvent> for WebPageView {}

impl Focusable for WebPageView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl WebPageView {
    pub fn new(options: WebPageViewOptions, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let WebPageViewOptions {
            id,
            profile,
            current,
            title,
            connect_on_mount,
            desktop,
            parent,
            link,
        } = options;
        let address = cx.new(|cx| InputState::new(window, cx).default_value(current.url.clone()));
        let subscriptions = vec![
            cx.subscribe_in(&address, window, Self::on_address_event),
            cx.on_release(|this: &mut Self, cx| this.released(cx)),
        ];
        Self {
            id,
            key: web_page_key(&profile),
            profile: current,
            title,
            state: PageState::new(connect_on_mount, desktop),
            desktop,
            link,
            browsers: None,
            held: false,
            asked: false,
            ready: false,
            embedded: parent.is_some(),
            parent,
            slot: Rc::new(Slot::default()),
            placed: None,
            keyboard: false,
            has_keyboard: false,
            active: false,
            address,
            typing: false,
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    /// The page's session.
    pub fn key(&self) -> &str {
        &self.key
    }

    /// The page as it is saved now.
    pub fn profile(&self) -> &WebProfile {
        &self.profile
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn state(&self) -> &PageState {
        &self.state
    }

    /// The page holds the keyboard, though the display server gives the keys to another
    /// window than the app's.
    pub fn has_keyboard(&self) -> bool {
        self.keyboard && self.has_keyboard
    }

    fn send(&self, command: PageCommand, cx: &mut App) -> bool {
        (self.link.send)(command, cx)
    }

    /// The tab is there: one that was just opened looks for its route.
    pub fn start(&mut self, cx: &mut Context<Self>) {
        if self.state.phase == PagePhase::Routing {
            cx.emit(WebPageViewEvent::Status {
                status: TabStatus::Connecting,
                failure: None,
            });
            cx.emit(WebPageViewEvent::Route { fresh: false });
        }
    }

    /// Look for the page's route ("Open page", "Try again", a reconnect asked from the
    /// tab). `fresh` looks again from the top of the list, even if the last route seems
    /// alive.
    pub fn open(&mut self, fresh: bool, cx: &mut Context<Self>) {
        if !self.desktop {
            return;
        }
        self.state.routing();
        cx.emit(WebPageViewEvent::Status {
            status: TabStatus::Connecting,
            failure: None,
        });
        cx.emit(WebPageViewEvent::Route { fresh });
        cx.notify();
    }

    /// What the search for a route says meanwhile.
    pub fn set_status(&mut self, message: &str, cx: &mut Context<Self>) {
        if self.state.phase == PagePhase::Routing {
            self.state.status(message);
            cx.notify();
        }
    }

    /// The page has its session: it is shown, and one that was already up loads again on
    /// the route just found.
    pub fn routed(
        &mut self,
        session: &WebPageSession,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let reload = self.state.routed(session);
        cx.emit(WebPageViewEvent::Status {
            status: TabStatus::Connected,
            failure: None,
        });
        if !self.held {
            self.held = true;
            (self.link.hold)(true, cx);
        }
        if reload && self.asked {
            let url = self.state.address(&self.profile.url).to_owned();
            self.send(PageCommand::Navigate { view: self.id, url }, cx);
        } else {
            self.ask_view(window, cx);
        }
        cx.notify();
    }

    /// No route was found.
    pub fn route_failed(&mut self, error: &RouteError, cx: &mut Context<Self>) {
        let message = self.state.route_failed(error);
        cx.emit(WebPageViewEvent::Status {
            status: TabStatus::Closed,
            failure: Some(message),
        });
        cx.notify();
    }

    /// Ask the page's process for this tab's view of the page.
    fn ask_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.asked || !self.state.usable() {
            return;
        }
        let url = self.state.address(&self.profile.url).to_owned();
        let parent = self.parent.filter(|_| self.embedded);
        // Until the tab is drawn the page loads out of sight.
        let bounds = parent.map(|_| {
            self.slot
                .bounds
                .get()
                .map(|bounds| device_bounds(bounds, window.scale_factor()))
                .unwrap_or(ViewBounds {
                    x: 0,
                    y: 0,
                    width: 800,
                    height: 600,
                })
        });
        self.placed = None;
        self.keyboard = false;
        self.has_keyboard = false;
        self.ready = false;
        self.asked = self.send(
            PageCommand::Open {
                view: self.id,
                url,
                title: self.title.clone(),
                parent,
                bounds,
                visible: parent.is_none(),
            },
            cx,
        );
        if !self.asked {
            self.route_failed(&RouteError::Failed(PROCESS_ENDED.into()), cx);
        }
    }

    /// The page's process was started (again): it shows none of the views it was asked for
    /// before.
    pub fn host_started(&mut self, cx: &mut Context<Self>) {
        self.asked = false;
        self.placed = None;
        self.keyboard = false;
        self.has_keyboard = false;
        cx.notify();
    }

    /// The page's process ended by itself, and the view with it.
    pub fn host_exited(&mut self, error: Option<String>, cx: &mut Context<Self>) {
        if !self.asked && !self.state.shown {
            return;
        }
        self.asked = false;
        self.placed = None;
        self.keyboard = false;
        self.has_keyboard = false;
        self.let_go(cx);
        self.state.closed();
        self.route_failed(
            &RouteError::Failed(error.unwrap_or_else(|| PROCESS_ENDED.into())),
            cx,
        );
    }

    fn let_go(&mut self, cx: &mut App) {
        if self.held {
            self.held = false;
            (self.link.hold)(false, cx);
        }
    }

    /// The page's process shows the view: inside the tab, or in a window of its own.
    pub fn opened(&mut self, embedded: bool, cx: &mut Context<Self>) {
        self.embedded = embedded;
        cx.notify();
    }

    /// The page's process would not show the view.
    pub fn refused(&mut self, message: String, cx: &mut Context<Self>) {
        self.asked = false;
        self.let_go(cx);
        self.state.closed();
        self.route_failed(&RouteError::Failed(message), cx);
    }

    /// What the page tells: where it is, whether it loads and where it can go.
    pub fn told(
        &mut self,
        url: &str,
        loading: bool,
        can_go_back: bool,
        can_go_forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.state.told(url, loading, can_go_back, can_go_forward);
        self.show_address(window, cx);
        // The first word of a view: it is there (`dom-ready`), and takes the keyboard when
        // its tab is the one in front.
        if !self.ready {
            self.ready = true;
            cx.emit(WebPageViewEvent::Ready);
        }
        cx.notify();
    }

    /// The page did not load.
    pub fn load_failed(
        &mut self,
        code: i32,
        description: &str,
        url: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.state.load_failed(code, description, url);
        self.show_address(window, cx);
        cx.notify();
    }

    /// What draws the page stopped working.
    pub fn crashed(&mut self, cx: &mut Context<Self>) {
        self.state.crashed();
        cx.notify();
    }

    /// The page says whether it has the keyboard. One that took it is in the pane in front.
    pub fn keyboard_told(&mut self, focused: bool, cx: &mut Context<Self>) {
        if self.has_keyboard == focused {
            return;
        }
        self.has_keyboard = focused;
        cx.emit(WebPageViewEvent::Keyboard {
            held: self.has_keyboard(),
        });
        cx.notify();
    }

    /// The page's own window was closed: the tab waits to be asked for the page again.
    pub fn window_closed(&mut self, cx: &mut Context<Self>) {
        self.asked = false;
        self.placed = None;
        self.let_go(cx);
        self.state.closed();
        cx.emit(WebPageViewEvent::Status {
            status: TabStatus::Closed,
            failure: None,
        });
        cx.notify();
    }

    /// A mouse button went down inside the page: it has the keyboard.
    pub fn pressed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        if self.embedded && self.asked {
            self.keyboard = true;
            self.has_keyboard = true;
        }
    }

    /// Give the keyboard to the page (`focusTab`): one in a window of its own comes forward.
    pub fn take_keyboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        if self.asked && !self.embedded && self.state.shows_page(self.desktop) {
            self.send(PageCommand::Focus { view: self.id }, cx);
        }
    }

    /// Whether the tab is the one in front. A page in a window of its own follows it there.
    pub fn set_active(&mut self, active: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.active == active {
            return;
        }
        self.active = active;
        if active && self.asked && !self.embedded {
            self.take_keyboard(window, cx);
        }
    }

    pub fn set_title(&mut self, title: String, cx: &mut Context<Self>) {
        if self.title == title {
            return;
        }
        self.title = title;
        if self.asked {
            self.send(
                PageCommand::Title {
                    view: self.id,
                    title: self.title.clone(),
                },
                cx,
            );
        }
        cx.notify();
    }

    /// The page as it is saved now: a tab opens with its current settings.
    pub fn set_profile(
        &mut self,
        current: WebProfile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.profile == current {
            return;
        }
        self.profile = current;
        self.show_address(window, cx);
        cx.notify();
    }

    /// The browsers of this computer, as they were last looked for.
    pub fn set_browsers(&mut self, browsers: Option<WebPageBrowsers>, cx: &mut Context<Self>) {
        if self.browsers != browsers {
            self.browsers = browsers;
            cx.notify();
        }
    }

    pub fn go_back(&mut self, cx: &mut Context<Self>) {
        if self.state.usable() && self.state.can_go_back {
            self.send(PageCommand::Back { view: self.id }, cx);
        }
    }

    pub fn go_forward(&mut self, cx: &mut Context<Self>) {
        if self.state.usable() && self.state.can_go_forward {
            self.send(PageCommand::Forward { view: self.id }, cx);
        }
    }

    /// Load the page again. One that failed asks for its route again; one that is up just
    /// reloads.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        if !self.state.usable() {
            return;
        }
        if self.state.load_failure.is_some() {
            self.open(false, cx);
        } else {
            self.send(
                PageCommand::Reload {
                    view: self.id,
                    ignore_cache: false,
                },
                cx,
            );
        }
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        self.send(PageCommand::Stop { view: self.id }, cx);
    }

    /// Go to an address typed into the field, or to the page's own.
    fn navigate(&mut self, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        let target = normalize_web_url(value);
        if !self.state.usable() || !self.asked || web_address(&target).is_none() {
            return;
        }
        self.typing = false;
        self.state.url = target.clone();
        self.send(
            PageCommand::Navigate {
                view: self.id,
                url: target,
            },
            cx,
        );
        self.show_address(window, cx);
        self.back_to_page(window, cx);
        cx.notify();
    }

    /// After the toolbar was used the page has the keyboard again.
    fn back_to_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.shows_page(self.desktop) {
            self.take_keyboard(window, cx);
        }
    }

    fn open_in_browser(&mut self, cx: &mut Context<Self>) {
        cx.emit(WebPageViewEvent::OpenInBrowser {
            profile: self.profile.clone(),
            title: self.title.clone(),
            url: self.state.address(&self.profile.url).to_owned(),
        });
    }

    /// The field shows where the page is, unless someone is typing in it.
    fn show_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.typing {
            return;
        }
        let address = self.state.address(&self.profile.url).to_owned();
        if self.address.read(cx).value().as_ref() != address {
            self.address
                .update(cx, |state, cx| state.set_value(address, window, cx));
        }
    }

    fn on_address_event(
        &mut self,
        address: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::PressEnter { .. } => {
                let value = address.read(cx).value().to_string();
                self.navigate(&value, window, cx);
            }
            // The whole address is replaced by what is typed, as in a browser.
            InputEvent::Focus => {
                self.typing = true;
                address.update(cx, |state, cx| state.select_all(window, cx));
            }
            // Leaving the field drops what was typed; leaving the window keeps it.
            InputEvent::Blur => {
                if window.is_window_active() {
                    self.typing = false;
                    self.show_address(window, cx);
                }
            }
            InputEvent::Change => {}
        }
    }

    /// The frame is painted: tell the page's process where the tab drew the page and what
    /// of it the window draws over (`layers`, in the window's own units). A page whose tab
    /// was not drawn is hidden, and so is every page while something is dragged over the
    /// window, which the page must not swallow.
    pub fn place(
        &mut self,
        layers: &[Bounds<Pixels>],
        dragging: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let painted = self.slot.painted.replace(false);
        if !self.asked {
            // Its process started again while it was up.
            if self.state.usable() {
                self.ask_view(window, cx);
            }
            return;
        }
        if !self.embedded {
            return;
        }
        let Some(bounds) = self.slot.bounds.get() else {
            return;
        };
        let scale = window.scale_factor();
        let visible = painted && !dragging && self.state.shows_page(self.desktop);
        let placed = Placed {
            bounds: device_bounds(bounds, scale),
            visible,
            holes: if visible {
                holes_over(bounds, layers, scale)
            } else {
                Vec::new()
            },
        };
        if self.placed.as_ref() != Some(&placed) {
            self.send(
                PageCommand::Place {
                    view: self.id,
                    bounds: placed.bounds,
                    visible: placed.visible,
                    holes: placed.holes.clone(),
                },
                cx,
            );
            self.placed = Some(placed);
        }
        // The page has the keyboard while the window's keyboard is the tab's and the page
        // is on screen.
        let wants = visible && self.focus.is_focused(window);
        if wants != self.keyboard {
            self.keyboard = wants;
            let command = if wants {
                PageCommand::Focus { view: self.id }
            } else {
                self.has_keyboard = false;
                PageCommand::Blur { view: self.id }
            };
            self.send(command, cx);
        }
    }

    /// The view is gone with its tab: the page's process closes it, and the page's session
    /// is left a moment to be joined again.
    fn released(&mut self, cx: &mut App) {
        if self.asked {
            self.send(PageCommand::CloseView { view: self.id }, cx);
        }
        self.let_go(cx);
    }

    fn tool_button(
        &self,
        tool: Tool,
        label: impl Into<SharedString>,
        enabled: bool,
        run: fn(&mut Self, &mut Window, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) -> IconButton {
        let button = IconButton::new(tool.id, tool.icon)
            .icon_size(tool.size)
            .padding(4.)
            .radius(cx.theme().radius)
            .skip_tab()
            .disabled(!enabled);
        if !enabled {
            // A disabled button fires no events, so a tooltip on it would never close.
            return button;
        }
        button
            .tooltip(label)
            .on_click(cx.listener(move |this, _, window, cx| run(this, window, cx)))
    }

    /// The row above the page: back, forward, reload or stop, home, the address, the
    /// gateway the page goes through and the browser it can be handed to.
    fn render_bar(
        &mut self,
        bar: &PageBar,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let p = theme.palette;
        let offer = web_browser_offer(&self.profile, self.browsers.as_ref(), true);
        let address_focused = self.typing;
        let field = div()
            .id("web-address")
            .flex()
            .items_center()
            .gap(px(8.))
            .flex_1()
            .min_w_0()
            .h(px(26.))
            .mx(px(4.))
            .px(px(8.))
            .rounded(px(theme.radius))
            .bg(p.background_default)
            .border_1()
            .border_color(if address_focused {
                p.primary.main
            } else {
                p.divider
            })
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.typing = false;
                    this.show_address(window, cx);
                    this.back_to_page(window, cx);
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .child(input_base_disabled(&self.address, 12.5, !bar.usable, cx))
            .when_some(bar.gateway.clone(), |field, (via, tip)| {
                field.child(
                    div()
                        .id("web-route")
                        .flex_none()
                        .max_w(relative(0.4))
                        .overflow_hidden()
                        .child(label(via).size(11.5).color(p.text.secondary))
                        .tooltip(Tooltip::text(tip)),
                )
            });
        div()
            .id("web-bar")
            .flex()
            .flex_none()
            .items_center()
            .h(px(36.))
            .gap(px(2.))
            .px(px(6.))
            .bg(p.sidebar)
            .border_b_1()
            .border_color(p.divider)
            .child(self.tool_button(
                Tool::new("web-back", "ArrowBack"),
                "Back",
                bar.back,
                |this, window, cx| {
                    this.go_back(cx);
                    this.back_to_page(window, cx);
                },
                cx,
            ))
            .child(self.tool_button(
                Tool::new("web-forward", "ArrowForward"),
                "Forward",
                bar.forward,
                |this, window, cx| {
                    this.go_forward(cx);
                    this.back_to_page(window, cx);
                },
                cx,
            ))
            .child(if bar.stops {
                self.tool_button(
                    Tool::new("web-stop", "Close"),
                    "Stop loading",
                    true,
                    |this, window, cx| {
                        this.stop(cx);
                        this.back_to_page(window, cx);
                    },
                    cx,
                )
            } else {
                self.tool_button(
                    Tool::new("web-reload", "Refresh"),
                    "Reload",
                    bar.usable,
                    |this, window, cx| {
                        this.reload(cx);
                        this.back_to_page(window, cx);
                    },
                    cx,
                )
            })
            .child(self.tool_button(
                Tool::new("web-home", "HomeOutlined"),
                bar.home.clone(),
                bar.usable,
                |this, window, cx| {
                    let home = this.profile.url.clone();
                    this.navigate(&home, window, cx);
                },
                cx,
            ))
            .child(field)
            .when_some(offer, |row, offer| {
                row.child(self.tool_button(
                    Tool {
                        id: "web-open-in-browser",
                        icon: "OpenInNew",
                        size: 17.,
                    },
                    offer.label,
                    true,
                    |this, window, cx| {
                        this.open_in_browser(cx);
                        this.back_to_page(window, cx);
                    },
                    cx,
                ))
            })
    }

    /// `Notice`: a round badge with what the notice is about, the title, what is to be said
    /// and what can be done.
    fn notice_stack(
        theme: &Theme,
        badge: AnyElement,
        title: String,
        detail: String,
        width: f32,
        actions: Vec<AnyElement>,
    ) -> Div {
        let p = theme.palette;
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(16.))
            .child(badge)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div().max_w(px(560.)).child(
                            paragraph(title)
                                .variant(theme.typography.subtitle1)
                                .color(p.text.primary)
                                .center(),
                        ),
                    )
                    .child(
                        div().max_w(px(width)).child(
                            paragraph(detail)
                                .variant(theme.typography.body2)
                                .color(p.text.secondary)
                                .center(),
                        ),
                    ),
            )
            .when(!actions.is_empty(), |stack| {
                stack.child(div().flex().items_center().gap(px(8.)).children(actions))
            })
    }

    fn badge(theme: &Theme, name: &str, failed: bool) -> AnyElement {
        let p = theme.palette;
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(64.))
            .rounded(px(32.))
            .bg(p.action.hover)
            .child(icon(
                name,
                30.,
                if failed {
                    p.error.main
                } else {
                    p.text.secondary
                },
            ))
            .into_any_element()
    }

    fn render_notice(&mut self, notice: PageNotice, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let p = theme.palette;
        let offer = web_browser_offer(&self.profile, self.browsers.as_ref(), true);
        let (badge, width) = match notice.kind {
            NoticeKind::Routing => (
                div()
                    .relative()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(px(56.))
                    .child(div().absolute().top_0().left_0().child(
                        CircularProgress::new("web-routing", 56., p.primary.main).thickness(2.5),
                    ))
                    .child(icon("PublicOutlined", 24., p.primary.main))
                    .into_any_element(),
                520.,
            ),
            kind => (
                Self::badge(
                    theme,
                    if kind.failed() {
                        "LinkOffOutlined"
                    } else {
                        "PublicOutlined"
                    },
                    kind.failed(),
                ),
                560.,
            ),
        };
        let mut actions: Vec<AnyElement> = Vec::new();
        if let Some(action) = notice.kind.action() {
            let button = Button::new("web-notice-action", action)
                .contained()
                .start_icon(if notice.kind == NoticeKind::NoTabs {
                    "OpenInNew"
                } else {
                    "Refresh"
                });
            actions.push(
                match notice.kind {
                    NoticeKind::NoTabs => {
                        button.on_click(cx.listener(|this, _, _, cx| this.open_in_browser(cx)))
                    }
                    _ => button.on_click(cx.listener(|this, _, _, cx| this.open(false, cx))),
                }
                .into_any_element(),
            );
        }
        if notice.kind == NoticeKind::LoadFailed
            && let Some(offer) = offer
        {
            actions.push(
                Button::new("web-notice-browser", offer.label)
                    .color(ButtonColor::Inherit)
                    .start_icon("OpenInNew")
                    .on_click(cx.listener(|this, _, _, cx| this.open_in_browser(cx)))
                    .into_any_element(),
            );
        }
        Self::notice_stack(theme, badge, notice.title, notice.detail, width, actions)
    }

    /// What the tab says while its page is in a window of its own.
    fn render_own_window(&mut self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let actions = vec![
            Button::new("web-show-window", SHOW_WINDOW)
                .contained()
                .start_icon("OpenInNew")
                .on_click(cx.listener(|this, _, window, cx| this.take_keyboard(window, cx)))
                .into_any_element(),
        ];
        Self::notice_stack(
            theme,
            Self::badge(theme, "PublicOutlined", false),
            self.title.clone(),
            OWN_WINDOW_NOTICE.into(),
            560.,
            actions,
        )
    }
}

impl Render for WebPageView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let saved = self.profile.url.clone();
        let bar = self.state.bar(&saved);
        let notice = self.state.notice(&self.title, &saved, self.desktop);
        let centred = |content: Div| {
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .px(px(24.))
                .bg(p.background_default)
                .child(content)
        };
        let body = div()
            .id("web-page")
            .relative()
            .flex_1()
            .min_h_0()
            .track_focus(&self.focus);
        let body = match notice {
            Some(notice) => body.child(centred(self.render_notice(notice, &theme, cx))),
            None if self.embedded => {
                let slot = self.slot.clone();
                body.child(
                    canvas(
                        |_, _, _| {},
                        move |bounds, (), _, _| {
                            slot.bounds.set(Some(bounds));
                            slot.painted.set(true);
                        },
                    )
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
                )
            }
            None => body.child(centred(self.render_own_window(&theme, cx))),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.background_default)
            .child(self.render_bar(&bar, &theme, cx))
            .child(div().h(px(2.)).flex_none().when(bar.progress, |row| {
                row.child(linear_progress_indeterminate(&theme, 2.))
            }))
            .child(body)
    }
}

#[cfg(test)]
mod tests;
