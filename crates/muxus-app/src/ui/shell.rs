//! The window: `client/src/layout/AppShell.tsx`. Top bar, the optional
//! command bar, the sidebar beside the pane canvas, and the status bar.

use std::collections::HashMap;
use std::sync::Arc;

use muxus_app::data_source::DataSource;
use muxus_app::features::settings::{PrefsChanged, SettingsPrefs};
use muxus_app::hosts::ManagedHost;
use muxus_app::model::Catalog;
use muxus_app::sidebar::folder_prefs::FolderPrefs;
use muxus_app::sidebar::live_counts::{LiveStatus, live_host_counts};
use muxus_app::state::session_actions::LaunchGuard;
use muxus_app::state::sidebar_rail::canvas_gaps;
use muxus_app::state::tabs::{TabStatus, TabsState};
use muxus_ui::gpui_kit::{
    AnyElement, AnyWindowHandle, App, AppContext, Context, Entity, InteractiveElement, IntoElement,
    ParentElement, Pixels, Point, Render, Styled, Subscription, Window, WindowAppearance, div, px,
};
use muxus_ui::theme::{ActiveTheme, Mode, Status, Theme};

use crate::ui::confirm::ConfirmDialog;
use crate::ui::paste_dialog::PasteDialog;
use crate::ui::prefs::{Prefs, Side, ThemeMode};
use crate::ui::prompts::{PromptDialog, SessionPrompt};
use crate::ui::sidebar::{SessionSidebar, SidebarEvent};
use crate::ui::terminal::TabTerminal;

/// Menus owned by the window chrome (the sidebar owns its own).
#[derive(Clone, Debug)]
pub enum ShellMenu {
    /// The menu of the workspace's name in the top bar (`WorkspaceMenu.tsx`).
    Workspaces {
        position: Point<Pixels>,
    },
    TerminalActions {
        position: Point<Pixels>,
    },
    Tab {
        tab_id: String,
        position: Point<Pixels>,
    },
    Pane {
        pane_id: String,
        position: Point<Pixels>,
    },
    AllTabs {
        pane_id: String,
        position: Point<Pixels>,
    },
    /// A menu of a row of tabs (`ui::strip`): "New", "Pane layout", a group's, "Arrange tabs".
    Strip(crate::ui::strip::StripMenu),
    StatusBar {
        position: Point<Pixels>,
    },
    /// The open sessions of a host (`HostSessionsMenu.tsx`).
    HostSessions {
        host: Box<ManagedHost>,
        position: Point<Pixels>,
    },
    /// A terminal's right-click menu, with the selection at the click.
    Terminal {
        tab_id: String,
        position: Point<Pixels>,
        selection: String,
    },
    /// The appearance menu of the sidebar's rail, beside its item (`ui::rail`).
    RailAppearance,
}

/// Painted bounds of the controls menus open from.
#[derive(Default)]
pub struct Anchors {
    pub terminal: muxus_ui::widgets::AnchorBounds,
    pub status_items: muxus_ui::widgets::AnchorBounds,
}

pub struct AppShell {
    pub prefs: Prefs,
    pub tabs: TabsState,
    pub catalog: Catalog,
    pub sidebar: Entity<SessionSidebar>,
    pub launch_guard: LaunchGuard,
    /// The views of the hosts tabs (`ui::hosts_tab`).
    pub hosts_tabs: crate::ui::hosts_tab::HostsTabs,
    pub menu: Option<ShellMenu>,
    /// The menu that has closed and still fades out, with the moment it closed, and the
    /// menu the last frame showed (`ui::top_bar::follow_menu`).
    pub(crate) menu_leaving: Option<(ShellMenu, std::time::Instant)>,
    pub(crate) menu_shown: Option<ShellMenu>,
    /// How often the window asked the system again whether it wants less motion.
    #[cfg(test)]
    pub(crate) motion_asked: usize,
    /// How many tunnels the launcher started are still on their way to an outcome.
    #[cfg(test)]
    pub(crate) tunnel_starts: usize,
    pub focus_mode: bool,
    pub workspace_name: String,
    /// Forwards the backend reports (the top bar badge). The backend is not
    /// wired yet; the demo scenes set the count the docs screenshots show.
    /// The top bar's forwarding badge and tooltip, live from the backend.
    pub forwards: muxus_app::features::forwarding::model::ForwardsSummary,
    pub toast: Option<crate::ui::toast::Toast>,
    pub anchors: Anchors,
    pub toast_seq: u64,
    /// The tab-switch modifier (Alt, or Command on macOS) is held: tab numbers show in place
    /// of icons.
    pub alt_held: bool,
    /// The pane canvas: a divider being dragged, the surfaces of the panes, the tool panes.
    pub canvas: crate::ui::canvas::CanvasState,
    pub geometry: std::rc::Rc<crate::ui::canvas::PaneGeometry>,
    /// The pane whose strip the pointer last focused, for strip focus styling.
    pub window_active: bool,
    /// Where hosts come from and sessions go.
    pub data: Arc<dyn DataSource>,
    /// The terminal of every terminal tab, open or hidden.
    pub terminals: HashMap<String, TabTerminal>,
    pub next_generation: u64,
    /// The tab whose terminal was last given the keyboard.
    pub focused_tab: Option<String>,
    pub paste_dialog: Option<(Entity<PasteDialog>, Subscription)>,
    pub confirm: Option<(Entity<ConfirmDialog>, Subscription)>,
    /// Questions sessions asked, per tab, oldest first.
    pub prompts: Vec<(String, SessionPrompt)>,
    /// Where answers go for questions no terminal asked (tunnel dials).
    pub prompt_replies: HashMap<String, crate::ui::prompts::PromptReply>,
    /// The dialog of the oldest question.
    pub prompt_dialog: Option<(Entity<PromptDialog>, Subscription)>,
    /// The pending write of changed preferences.
    prefs_save: Option<muxus_ui::gpui_kit::Task<()>>,
    /// The status bar's readings of the active session's host.
    pub host_stats: crate::ui::status_bar::HostStatsPoller,
    /// The window's features (`ui::window_features`).
    pub features: crate::ui::window_features::WindowFeatures,
    /// The workspace runtime of this window.
    pub workspaces: Option<Entity<muxus_app::features::workspaces::Workspaces>>,
    /// Mirrored input (multi-execution).
    pub multi_exec: Entity<muxus_app::features::command_buttons::MultiExec>,
    /// Numbers questions that have no tab of their own.
    pub prompt_seq: u64,
    /// Frames of the window are shown (not minimized, covered or on a sleeping display).
    pub window_visible: bool,
    /// Sessions moved here from another window, by tab: (terminal id, buffer).
    pub transfers: HashMap<String, (String, String)>,
    /// Restored tabs whose stored output was already fetched (`snapshotFetchedRef`).
    pub snapshots_fetched: std::collections::HashSet<String>,
    /// Each pane's tab row scroll position.
    pub tab_scroll: HashMap<String, muxus_ui::gpui_kit::ScrollHandle>,
    /// File browsers and editors (`ui::sftp`).
    pub sftp: crate::ui::sftp::SftpState,
    /// Remote desktop and management tabs' views.
    pub session_views: crate::ui::session_views::SessionViews,
    /// The views of the tabs that show saved web pages (`ui::web_pages`).
    pub web_pages: crate::ui::web_pages::ShellPages,
    /// Feature dialogs drawn over the window (`ui::overlays`).
    pub overlays: Vec<crate::ui::overlays::Overlay>,
    /// This shell's window, for routing app-wide requests to it.
    pub window_handle: Option<AnyWindowHandle>,
    /// What programs reported with OSC 7501, per tab (`ui::program_status`).
    pub program_status: muxus_app::state::program_status::ProgramStatusStore,
    /// Tab drags, slides and the strips' scroll reveal (`ui::tab_drag`).
    pub tab_motion: crate::ui::tab_drag::TabMotion,
    /// What the rows of tabs keep between frames (`ui::strip`).
    pub strip: crate::ui::strip::StripState,
    /// What has the keyboard when no control does (a page's `body`): the
    /// window's shortcuts and its Tab order answer from there.
    pub body_focus: muxus_ui::gpui_kit::FocusHandle,
    /// What the top bar keeps between frames (`ui::top_bar`).
    pub bars: crate::ui::top_bar::BarsState,
    /// The sidebar: what its panel shows, and its rail (`ui::rail`).
    pub rail: crate::ui::rail::RailState,
    /// The pages of the tabs and panes that are still to be filled (`ui::new_tab`).
    pub new_tab: crate::ui::new_tab::NewTabState,
    /// What the panels of other packages keep in this window (`ui::panels`).
    pub panels: crate::ui::panels::WindowPanels,
    _subscriptions: Vec<Subscription>,
}

impl AppShell {
    pub fn new(
        data: Arc<dyn DataSource>,
        catalog: Catalog,
        folders: FolderPrefs,
        prefs: Prefs,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let sidebar = cx.new(|cx| SessionSidebar::new(catalog.clone(), folders, window, cx));
        sidebar.update(cx, |sidebar, cx| {
            sidebar.set_open_gesture(prefs.sidebar_open_gesture);
            sidebar.set_on_right(prefs.sidebar_position == Side::Right);
            sidebar.set_host_layout(prefs.sidebar_host_view, prefs.sidebar_host_grouping, cx);
        });
        let body_focus = cx.focus_handle();
        let mut subscriptions = vec![
            cx.subscribe_in(&sidebar, window, Self::on_sidebar_event),
            cx.observe_window_appearance(window, |this, window, cx| {
                if this.prefs.theme_mode == ThemeMode::Os {
                    this.apply_theme(window, cx);
                }
            }),
            // The status bar's host statistics pause while no frame of the window is shown
            // (`document.visibilityState === 'hidden'`), and resume when it shows again.
            cx.observe_window_visibility(window, |this, visibility, _, cx| {
                let visible = matches!(visibility, muxus_ui::gpui_kit::WindowVisibility::Visible);
                if this.window_visible != visible {
                    this.window_visible = visible;
                    if visible {
                        this.host_stats.key = None;
                    }
                    cx.notify();
                }
            }),
            cx.observe_window_activation(window, |this, window, cx| {
                // A page in a tab that holds the keyboard takes it from the window as the
                // display server sees it; the window is the active one all the same.
                this.window_active = window.is_window_active() || this.web_page_has_keyboard(cx);
                if this.window_active {
                    this.sftp.window_in_focus();
                    // Whether the system wants less motion is read at start-up; on macOS
                    // and Windows nothing tells of a change, so the window asks again when
                    // it comes to the front, as it does after a visit to the settings.
                    muxus_ui::follow_system_motion(cx);
                    #[cfg(test)]
                    {
                        this.motion_asked += 1;
                    }
                }
                cx.notify();
            }),
            // What had the keyboard is no longer in the window (its tab went behind one with
            // nothing to take it, its pane or its panel was put away): the body takes it, as
            // the document's body does, so that the window goes on hearing its shortcuts. A
            // menu or a dialog that closes still gives the keyboard back to what had it
            // before: the kit knows the body, and keys the body has are with nobody for it.
            muxus_ui::widgets::focus::keys_fall_back_to(&body_focus, window, cx),
            // Folder collapse, order and styles live in the preferences.
            cx.observe(&sidebar, |this, sidebar, cx| {
                let folders = sidebar.read(cx).folders.clone();
                if this.folder_prefs_differ(&folders) {
                    this.prefs.sidebar_collapsed_folders = folders.collapsed;
                    this.prefs.sidebar_folder_styles = folders.styles;
                    this.prefs.sidebar_folder_order = folders.order;
                    this.prefs.sidebar_empty_folders = folders.empty_folders;
                    this.prefs_changed(cx);
                }
            }),
        ];
        // Settings, other windows and restored backups change the shared preferences; this
        // window applies them live (theme, fonts, schemes, sidebar, status bar).
        if let Some(shared) = SettingsPrefs::global(cx) {
            subscriptions.push(cx.subscribe_in(
                &shared,
                window,
                |this, _, event: &PrefsChanged, window, cx| {
                    if this.prefs != event.current {
                        this.apply_prefs(event.current.clone(), window, cx);
                    }
                },
            ));
        }
        crate::ui::features::register_shell(cx.entity().downgrade(), cx);
        let mut shell = Self {
            prefs,
            tabs: TabsState::default(),
            catalog,
            sidebar,
            launch_guard: LaunchGuard::default(),
            hosts_tabs: Default::default(),
            menu: None,
            menu_leaving: None,
            menu_shown: None,
            #[cfg(test)]
            motion_asked: 0,
            #[cfg(test)]
            tunnel_starts: 0,
            focus_mode: false,
            workspace_name: "Unsaved workspace".into(),
            alt_held: false,
            toast: None,
            anchors: Anchors::default(),
            toast_seq: 0,
            forwards: Default::default(),
            canvas: Default::default(),
            geometry: Default::default(),
            window_active: true,
            data,
            terminals: HashMap::new(),
            next_generation: 0,
            focused_tab: None,
            paste_dialog: None,
            confirm: None,
            prompts: Vec::new(),
            prompt_dialog: None,
            prompt_replies: HashMap::new(),
            prefs_save: None,
            host_stats: Default::default(),
            overlays: Vec::new(),
            session_views: HashMap::new(),
            web_pages: Default::default(),
            sftp: Default::default(),
            tab_scroll: HashMap::new(),
            transfers: HashMap::new(),
            snapshots_fetched: Default::default(),
            window_visible: true,
            features: Default::default(),
            workspaces: None,
            multi_exec: cx.new(|_| muxus_app::features::command_buttons::MultiExec::new()),
            prompt_seq: 0,
            window_handle: Some(window.window_handle()),
            program_status: Default::default(),
            tab_motion: Default::default(),
            strip: Default::default(),
            body_focus,
            bars: Default::default(),
            rail: Default::default(),
            new_tab: Default::default(),
            panels: Default::default(),
            _subscriptions: subscriptions,
        };
        shell.sync_tab_grouping(cx);
        shell.apply_theme(window, cx);
        shell.load_catalog(cx);
        shell.sync_sidebar_shells(cx);
        shell.load_wsl_distributions(cx);
        if crate::ui::perf::perf().is_some() {
            // The heartbeat: a timer on the UI thread that notes how late it wakes.
            cx.spawn(async move |_, cx| {
                const BEAT: std::time::Duration = std::time::Duration::from_millis(4);
                loop {
                    if !crate::ui::perf::perf().is_some_and(|perf| perf.beating()) {
                        cx.background_executor()
                            .timer(std::time::Duration::from_secs(1))
                            .await;
                        continue;
                    }
                    let due = std::time::Instant::now() + BEAT;
                    cx.background_executor().timer(BEAT).await;
                    if let Some(perf) = crate::ui::perf::perf() {
                        perf.heartbeat(std::time::Instant::now().saturating_duration_since(due));
                    }
                }
            })
            .detach();
            cx.spawn(async move |_, cx| {
                loop {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(1))
                        .await;
                    if let Some(perf) = crate::ui::perf::perf() {
                        perf.tick();
                    }
                }
            })
            .detach();
        }
        shell
    }

    fn folder_prefs_differ(&self, folders: &FolderPrefs) -> bool {
        self.prefs.sidebar_collapsed_folders != folders.collapsed
            || self.prefs.sidebar_folder_styles != folders.styles
            || self.prefs.sidebar_folder_order != folders.order
            || self.prefs.sidebar_empty_folders != folders.empty_folders
    }

    /// The preferences changed: store them (debounced, the way the client's
    /// persisted store writes `client-state.json`) and apply what terminals read.
    pub fn prefs_changed(&mut self, cx: &mut Context<Self>) {
        // With the shared preferences installed, they write `client-state.json` and tell the
        // other windows; this window already shows the change.
        if let Some(shared) = SettingsPrefs::global(cx) {
            let prefs = self.prefs.clone();
            shared.update(cx, |shared, cx| {
                shared.update(cx, |current| *current = prefs)
            });
            self.refresh_terminal_settings(cx);
            cx.notify();
            return;
        }
        let save = self.data.save_prefs(self.prefs.clone());
        self.prefs_save = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(300))
                .await;
            if let Err(message) = save.await {
                let _ = this.update(cx, |this, cx| {
                    this.show_toast(
                        Status::Error,
                        format!("Could not save the preferences: {message}"),
                        cx,
                    )
                });
            }
        }));
        self.refresh_terminal_settings(cx);
        cx.notify();
    }

    /// Replace the preferences (another window or the settings changed them).
    pub fn apply_prefs(&mut self, prefs: Prefs, window: &mut Window, cx: &mut Context<Self>) {
        self.prefs = prefs;
        self.sync_tab_grouping(cx);
        let folders = FolderPrefs {
            collapsed: self.prefs.sidebar_collapsed_folders.clone(),
            styles: self.prefs.sidebar_folder_styles.clone(),
            order: self.prefs.sidebar_folder_order.clone(),
            empty_folders: self.prefs.sidebar_empty_folders.clone(),
        };
        let gesture = self.prefs.sidebar_open_gesture;
        let on_right = self.prefs.sidebar_position == Side::Right;
        let layout = (
            self.prefs.sidebar_host_view,
            self.prefs.sidebar_host_grouping,
        );
        self.sidebar.update(cx, |sidebar, cx| {
            sidebar.folders = folders;
            sidebar.set_open_gesture(gesture);
            sidebar.set_on_right(on_right);
            sidebar.host_view = layout.0;
            sidebar.host_grouping = layout.1;
            sidebar.rebuild();
            cx.notify();
        });
        self.sync_sidebar_shells(cx);
        self.apply_theme(window, cx);
        self.refresh_terminal_settings(cx);
        cx.notify();
    }

    /// Read the host catalog from the data source and show it.
    pub fn load_catalog(&mut self, cx: &mut Context<Self>) {
        let load = self.data.load_catalog();
        cx.spawn(async move |this, cx| {
            let result = load.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(catalog) => this.set_catalog(catalog, cx),
                Err(message) => this.show_toast(
                    Status::Error,
                    format!("Could not load the hosts: {message}"),
                    cx,
                ),
            });
        })
        .detach();
    }

    pub fn set_catalog(&mut self, catalog: Catalog, cx: &mut Context<Self>) {
        self.environments_catalog_loaded(&catalog, cx);
        self.source_control_catalog_loaded(&catalog, cx);
        if self.catalog == catalog {
            return;
        }
        self.catalog = catalog.clone();
        self.sidebar
            .update(cx, |sidebar, cx| sidebar.set_catalog(catalog, cx));
        // Host schemes and highlighting follow the catalog.
        self.refresh_terminal_settings(cx);
        cx.notify();
    }

    /// The light/dark mode `themeMode` resolves to in this window.
    pub fn resolved_mode(&self, window: &Window) -> Mode {
        match self.prefs.theme_mode {
            ThemeMode::Light => Mode::Light,
            ThemeMode::Dark => Mode::Dark,
            ThemeMode::Os => match window.appearance() {
                WindowAppearance::Dark | WindowAppearance::VibrantDark => Mode::Dark,
                _ => Mode::Light,
            },
        }
    }

    pub fn apply_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mode = self.resolved_mode(window);
        // The theme the preferences remember for that mode (`themeForMode`).
        let wanted = muxus_ui::theme::theme_for_mode(&self.theme_preferences(), mode);
        if cx.theme().app.id != wanted.id {
            Theme::install_theme(wanted, cx);
            // Terminals follow the light or dark scheme preference.
            self.refresh_terminal_settings(cx);
        }
    }

    fn on_sidebar_event(
        &mut self,
        _: &Entity<SessionSidebar>,
        event: &SidebarEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            SidebarEvent::OpenHost {
                host,
                new_session,
                repeat,
                anchor,
            } => self.open_sidebar_host(host, *new_session, *repeat, *anchor, window, cx),
            SidebarEvent::OpenLocalTerminal => self.open_local(None, cx),
            SidebarEvent::OpenLocalShell(profile) => {
                self.open_shell_profile(profile, None, false, cx);
            }
            SidebarEvent::QuickConnect(target) => {
                self.connect_to_target(target, target, None, cx);
            }
            SidebarEvent::AddHost { prefill } => self.add_host(prefill.clone(), window, cx),
            SidebarEvent::Copied(text) => {
                self.show_toast(Status::Success, format!("Copied \"{text}\""), cx)
            }
            SidebarEvent::MoveSidebar => {
                self.prefs.sidebar_position = if self.prefs.sidebar_position == Side::Right {
                    Side::Left
                } else {
                    Side::Right
                };
                let on_right = self.prefs.sidebar_position == Side::Right;
                self.sidebar
                    .update(cx, |sidebar, _| sidebar.set_on_right(on_right));
                self.prefs_changed(cx);
            }
            SidebarEvent::Action(action) => self.on_sidebar_action(action, window, cx),
        }
        self.tabs_changed(cx);
    }

    /// `activateHost`: a host that already has tabs in this window lists them first, so a
    /// click lands on the session you had instead of stacking up duplicates. A middle-click,
    /// a repeat click and any host with nothing open connect straight away.
    pub fn open_host(
        &mut self,
        host: &ManagedHost,
        connect_now: bool,
        anchor: Option<Point<Pixels>>,
        cx: &mut Context<Self>,
    ) {
        let key = host.key();
        let has_sessions = !muxus_app::features::launcher::sessions::host_session_tabs(
            &self.tabs.root,
            &self.tabs.tabs,
            &key,
        )
        .is_empty();
        match anchor {
            Some(position) if has_sessions && !connect_now => {
                self.menu = Some(ShellMenu::HostSessions {
                    host: Box::new(host.clone()),
                    position,
                });
                cx.notify();
            }
            _ => {
                self.connect_host(host, None, cx);
                self.tabs_changed(cx);
            }
        }
    }

    /// Push everything derived from the tabs to the views that show it.
    pub fn tabs_changed(&mut self, cx: &mut Context<Self>) {
        let counts = live_host_counts(self.tabs.tabs.iter().map(|tab| {
            let status = match tab.status {
                TabStatus::Connected => LiveStatus::Connected,
                TabStatus::Connecting => LiveStatus::Connecting,
                _ => LiveStatus::Other,
            };
            (tab.profile.as_ref(), status)
        }));
        self.sidebar
            .update(cx, |sidebar, cx| sidebar.set_live(counts, cx));
        if self.workspaces.is_none()
            && self.workspace_name == "Unsaved workspace"
            && !self.tabs.tabs.is_empty()
        {
            self.workspace_name = "Workspace 1".into();
        }
        self.publish_layout(cx);
        self.sync_rex_tabs(cx);
        cx.notify();
    }

    pub fn close_menu(&mut self, cx: &mut Context<Self>) {
        if self.menu.take().is_some() {
            cx.notify();
        }
    }

    /// `showSidebar` of `AppShell.tsx`: the sidebar is on screen unless it was put away or
    /// the window is in focus mode.
    pub fn show_sidebar(&self) -> bool {
        !self.focus_mode && !self.prefs.sidebar_collapsed
    }
}

/// The parts of the window that Tab walks one after the other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WindowPart {
    TopBar,
    CommandBar,
    Rail,
    Panel,
    Panes,
    StatusBar,
}

impl WindowPart {
    /// Its place among the others for `tab_region`: the order of the client's document,
    /// which Tab walks there (`AppShell.tsx`, `Sidebar.tsx`; measured in the client with Tab
    /// and Shift+Tab). The top bar, the command bar at the top, the sidebar on its side of
    /// the panes with its rail at the window's edge, the command bar at the bottom, the
    /// status bar. Here the rail is painted over the row, after the panes. Negative: what is
    /// painted over the window (menus, dialogs, notices) is walked after all of it.
    pub(crate) fn place(self, sidebar_on_right: bool, command_bar_at_bottom: bool) -> isize {
        use WindowPart::*;
        let [first, second, third] = if sidebar_on_right {
            [Panes, Panel, Rail]
        } else {
            [Rail, Panel, Panes]
        };
        let order = if command_bar_at_bottom {
            [TopBar, first, second, third, CommandBar, StatusBar]
        } else {
            [TopBar, CommandBar, first, second, third, StatusBar]
        };
        let at = order.iter().position(|part| *part == self).unwrap_or(0);
        at as isize - order.len() as isize
    }
}

impl AppShell {
    /// `part` with its tab stops in their place among the window's ([`WindowPart::place`]).
    pub(crate) fn in_tab_order(
        &self,
        part: WindowPart,
        element: impl IntoElement,
        cx: &App,
    ) -> AnyElement {
        let place = part.place(self.sidebar_on_right(), self.command_bar_at_bottom(cx));
        muxus_ui::widgets::focus::tab_region(place, element).into_any_element()
    }
}

impl Render for AppShell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        muxus_ui::zoom::apply_to_window(window);
        self.sync_feature_state(cx);
        self.sync_rail(window, cx);
        // Before the terminals: the page of the tab in front takes the keyboard as a
        // terminal would.
        self.sync_web_pages(window, cx);
        self.sync_terminals(window, cx);
        self.sync_session_views(window, cx);
        self.sync_sftp(window, cx);
        self.sync_prompt_dialog(window, cx);
        self.sync_environments(cx);
        self.sync_rex(window, cx);
        self.sync_source_control(cx);
        self.sync_program_status();
        self.feed_sidebar(window, cx);
        let theme = *cx.theme();
        let p = theme.palette;
        let show_sidebar = self.show_sidebar();
        let on_right = self.sidebar_on_right();
        let command_bar_bottom = self.command_bar_at_bottom(cx);

        // The pane canvas keeps the gap of a sheet on every side but the sidebar's, which
        // brings the gap on its own side; with the sidebar's panel closed the panes stand a
        // pixel into the rail, where its card would (`AppShell.tsx`).
        let gaps = canvas_gaps(
            self.focus_mode,
            show_sidebar,
            on_right,
            self.rail.sidebar.sidebar_panel_open,
        );
        let (beside_left, beside_right) = if on_right {
            (0., gaps.beside_rail)
        } else {
            (gaps.beside_rail, 0.)
        };
        let canvas = div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .mt(px(gaps.top))
            .mb(px(gaps.bottom))
            .ml(px(gaps.left + beside_left))
            .mr(px(gaps.right + beside_right))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .child(self.render_pane_canvas(window, cx)),
            );
        let canvas = self.in_tab_order(WindowPart::Panes, canvas, cx);
        // The sidebar on its side of the panes. Its rail, and a panel that fills the window,
        // are drawn over the row: a label carved out of the rail lies over panel and panes.
        let mut middle = div().relative().flex().flex_1().min_h_0();
        if show_sidebar {
            let sidebar = self.render_sidebar(window, cx);
            middle = if on_right {
                middle
                    .child(canvas)
                    .children(sidebar.frame)
                    .child(sidebar.spacer)
            } else {
                middle
                    .child(sidebar.spacer)
                    .children(sidebar.frame)
                    .child(canvas)
            };
            middle = middle.children(sidebar.over);
        } else {
            middle = middle.child(canvas);
        }

        // Nothing has the keyboard (the window just opened, or what had it went
        // away): the body takes it, so shortcuts and Tab still reach the window.
        if window.focused(cx).is_none() {
            cx.defer_in(window, |this, window, cx| {
                if window.focused(cx).is_none() {
                    window.focus(&this.body_focus, cx);
                }
            });
        }
        // Tab walks the window's controls as it does a page; a terminal keeps it.
        let mut root = muxus_ui::widgets::focus::tab_order(div().id("app-shell"))
            .relative()
            .flex()
            .flex_col()
            .size_full()
            // Everything is on the one canvas color; the sheets sit on it.
            .bg(p.sidebar)
            .text_color(p.text.primary)
            .font_family(muxus_ui::theme::fonts::UI)
            // App shortcuts run before the terminal sees the key, so a bound
            // chord never reaches the shell (`installShortcuts`, capture phase).
            .capture_key_down(cx.listener(Self::on_key_down))
            .on_modifiers_changed(cx.listener(
                |this, event: &muxus_ui::gpui_kit::ModifiersChangedEvent, _, cx| {
                    let held = muxus_app::keymap::dispatch::tab_number_modifier_held(
                        event.modifiers.alt,
                        event.modifiers.platform,
                    );
                    if this.alt_held != held {
                        this.alt_held = held;
                        cx.notify();
                    }
                },
            ))
            .child(
                div()
                    .id("shell-body-focus")
                    .absolute()
                    .size_0()
                    .track_focus(&self.body_focus),
            )
            .child({
                let bar = self.render_top_bar(window, cx);
                self.in_tab_order(WindowPart::TopBar, bar, cx)
            });
        let command_bar = |this: &mut Self, cx: &mut Context<Self>| {
            let bar = this.render_action_bar(cx)?;
            Some(this.in_tab_order(WindowPart::CommandBar, bar, cx))
        };
        if !self.focus_mode && !command_bar_bottom {
            root = root.children(command_bar(self, cx));
        }
        root = root.child(middle);
        if !self.focus_mode && command_bar_bottom {
            root = root.children(command_bar(self, cx));
        }
        if !self.focus_mode && self.prefs.show_status_bar {
            let bar = self.render_status_bar(window, cx);
            root = root.child(self.in_tab_order(WindowPart::StatusBar, bar, cx));
        }
        if let Some((menu, left)) = self.follow_menu(muxus_ui::clock::now(cx)) {
            // Drawn anew for every frame until nothing of it is left.
            window.request_animation_frame();
            root = root.child(self.render_shell_menu(menu, Some(left), window, cx));
        }
        if let Some(menu) = self.menu.clone() {
            root = root.child(self.render_shell_menu(menu, None, window, cx));
        }
        if let Some((dialog, _)) = &self.paste_dialog {
            root = root.child(dialog.clone());
        }
        if let Some((dialog, _)) = &self.confirm {
            root = root.child(dialog.clone());
        }
        root = root.children(self.feature_layers());
        root = root.children(self.overlays.iter().map(|overlay| overlay.view.clone()));
        root = root.children(self.question_layer());
        // Questions draw over feature dialogs: a script's hosts ask while Scripts is open.
        if let Some((dialog, _)) = &self.prompt_dialog {
            root = root.child(dialog.clone());
        }
        if let Some(toast) = self.render_toast(window, cx) {
            root = root.child(toast);
        }
        // A tab drag ends wherever the button is let go, inside the window or not.
        root = root.children(self.render_tab_drag_listener(cx));
        if let Some(perf) = crate::ui::perf::perf() {
            root = root.child(
                muxus_ui::gpui_kit::canvas(|_, _, _| {}, move |_, _, _, _| perf.frame())
                    .absolute()
                    .size_0(),
            );
        }
        muxus_ui::widgets::window_frame::decorate_window(root, window, cx)
    }
}
