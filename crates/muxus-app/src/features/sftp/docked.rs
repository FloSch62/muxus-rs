//! The file browser in the window sidebar (`SidebarFileBrowser` of
//! `client/src/layout/Sidebar.tsx`): the active session's files. Behind another view
//! the browser stays on the session it last showed, so an upload in flight or the
//! folder it was in survives a look at the hosts.

use muxus_ui::gpui_kit::{
    AnyElement, AppContext, Context, Entity, EventEmitter, IntoElement, ParentElement, Render,
    Styled, Subscription, Window, div, px,
};
use muxus_ui::icon::icon;
use muxus_ui::label::paragraph;
use muxus_ui::theme::{ActiveTheme, Theme};
use muxus_ui::widgets::panel_header::PanelHeader;

use super::panel::{SftpPanel, SftpPanelEvent, SftpPanelOptions};
use super::placement::{BrowserTabFacts, file_browser_unavailable_reason};

/// The session the docked browser shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DockedTab {
    pub tab_id: String,
    /// The live connection; `None` until the session is ready.
    pub conn_id: Option<String>,
    pub facts: BrowserTabFacts,
    /// The tab's title.
    pub title: String,
    pub terminal_cwd: Option<String>,
    /// `sftpFollowTerminal !== false`.
    pub follow_terminal_folder: bool,
    /// The tab's session lost its connection (`tabLostConnection`).
    pub lost_connection: bool,
}

/// What the panel asks of the app, with the tab it was showing.
#[derive(Clone, Debug, PartialEq)]
pub struct DockedEvent {
    pub tab_id: String,
    pub event: SftpPanelEvent,
}

/// `SidebarFileBrowser`.
pub struct DockedFileBrowser {
    shown: bool,
    /// Nothing is listed until the files tab has been opened at least once.
    held: Option<Option<DockedTab>>,
    /// The latest active tab, adopted whenever the browser is on screen.
    active: Option<DockedTab>,
    panel: Option<(String, Entity<SftpPanel>, Subscription)>,
    /// The tab the panel was made for.
    panel_tab: Option<String>,
    /// Spread over the panes instead of keeping to the sidebar's width.
    full: bool,
}

impl EventEmitter<DockedEvent> for DockedFileBrowser {}

impl DockedFileBrowser {
    pub fn new(shown: bool) -> Self {
        Self {
            shown,
            held: None,
            active: None,
            panel: None,
            panel_tab: None,
            full: false,
        }
    }

    /// The window's active tab changed.
    pub fn set_active_tab(
        &mut self,
        tab: Option<DockedTab>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.active = tab;
        self.sync(window, cx);
    }

    /// The files tab came to the front, or went behind the hosts.
    pub fn set_shown(&mut self, shown: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.shown = shown;
        self.sync(window, cx);
    }

    pub fn set_full(&mut self, full: bool, cx: &mut Context<Self>) {
        self.full = full;
        if let Some((_, panel, _)) = &self.panel {
            panel.update(cx, |panel, cx| panel.set_full(full, cx));
        }
    }

    /// The browser of the session it shows, if it has one.
    pub fn panel(&self) -> Option<Entity<SftpPanel>> {
        self.panel.as_ref().map(|(_, panel, _)| panel.clone())
    }

    /// Whether the browser has files to show for its session.
    pub fn available(&self) -> bool {
        self.panel.is_some()
    }

    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.shown {
            self.held = Some(self.active.clone());
        }
        let tab = self.held.clone().flatten();
        // A lost connection also closes the browser: its transfer hears of it first, so it
        // reports the loss.
        if let (Some(tab), Some((_, panel, _))) = (&tab, &self.panel)
            && tab.lost_connection
            && self.panel_tab.as_deref() == Some(tab.tab_id.as_str())
        {
            panel.update(cx, |panel, cx| panel.connection_lost(cx));
        }
        let wanted = tab
            .as_ref()
            .filter(|tab| tab.facts.sftp_available != Some(false))
            .and_then(|tab| tab.conn_id.clone().map(|conn| (conn, tab.clone())));
        match wanted {
            Some((conn, tab)) => {
                let same = self
                    .panel
                    .as_ref()
                    .is_some_and(|(current, ..)| *current == conn);
                if same {
                    if let Some((_, panel, _)) = &self.panel {
                        let shown = self.shown;
                        panel.update(cx, |panel, cx| {
                            panel.set_shown(shown, cx);
                            panel.set_host_label(Some(tab.title.clone()), cx);
                            panel.set_follow_terminal_folder(
                                tab.follow_terminal_folder,
                                window,
                                cx,
                            );
                            panel.set_terminal_path(tab.terminal_cwd.clone(), window, cx);
                        });
                    }
                } else {
                    // A new connection gets a browser of its own (`key={connId}`).
                    let mut options = SftpPanelOptions::new(conn.clone());
                    options.in_sidebar = true;
                    options.shown = self.shown;
                    options.host_label = Some(tab.title.clone());
                    options.terminal_path = tab.terminal_cwd.clone();
                    options.follow_terminal_folder = tab.follow_terminal_folder;
                    options.follow_toggle = true;
                    options.follow_terminal_folder_unavailable = tab.facts.system_open_ssh;
                    options.fullable = true;
                    options.full = self.full;
                    options.opens_in_new_window = true;
                    let panel = cx.new(|cx| SftpPanel::new(options, window, cx));
                    let tab_id = tab.tab_id.clone();
                    let subscription = cx.subscribe(&panel, move |_, _, event, cx| {
                        cx.emit(DockedEvent {
                            tab_id: tab_id.clone(),
                            event: event.clone(),
                        })
                    });
                    self.panel = Some((conn, panel, subscription));
                    self.panel_tab = Some(tab.tab_id.clone());
                }
            }
            None => {
                self.panel = None;
                self.panel_tab = None;
            }
        }
        cx.notify();
    }

    fn render_unavailable(&self, theme: &Theme) -> AnyElement {
        let p = theme.palette;
        let body2 = theme.typography.body2;
        let tab = self.held.clone().flatten();
        let reason = file_browser_unavailable_reason(tab.as_ref().map(|tab| &tab.facts));
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(PanelHeader::new("FolderOpenOutlined", "File browser"))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(12.))
                    .p(px(24.))
                    .pt(px(40.))
                    .child(icon("FolderOffOutlined", 36., p.text.disabled))
                    .child(
                        paragraph(reason)
                            .size(body2.size)
                            .line_height(body2.line_height)
                            .color(p.text.secondary)
                            .center(),
                    ),
            )
            .into_any_element()
    }
}

impl Render for DockedFileBrowser {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let root = div().flex().flex_col().flex_1().min_h_0().h_full();
        if self.held.is_none() {
            return root;
        }
        match &self.panel {
            Some((_, panel, _)) => root.child(panel.clone()),
            None => root.child(self.render_unavailable(&theme)),
        }
    }
}
