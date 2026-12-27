//! The hosts sidebar: `client/src/components/SessionSidebar.tsx` with the
//! tree of `components/sidebar/{HostTree,HostRow,FolderRow}.tsx`.
//!
//! One flattened row array (`flatten_visible_tree`) backs rendering, arrow
//! keys and the match highlight, so they cannot disagree about what is on
//! screen. Only the rows near the viewport are built; spacers of the exact
//! row pitch stand in for the rest (`tree_window`), so a catalog of
//! thousands of hosts renders like a screenful.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use muxus_app::features::environments::model::LOCAL_ENVIRONMENT_KEY;
use muxus_app::features::shared_sessions::logic::folder_link_tooltip;
use muxus_app::features::shared_sessions::store::{SharedSessions, link_for_folder};
use muxus_app::features::tmux::records::kept_servers_label;
use muxus_app::hosts::sidebar_sessions::{
    HostSessions, KeptListing, SessionNode, SidebarSessions, SidebarSessionsInput, SidebarTab,
    build_sidebar_sessions, is_session_row_key, narrow_host_groups, share_sidebar_sessions,
};
use muxus_app::hosts::table::{HostKind, host_folder_label, managed_host_kind};
use muxus_app::hosts::tree::{
    BuildOptions, FileGroups, SessionRows, SessionRowsAt, build_host_tree, flatten_session_rows,
    flatten_visible_tree_with, folder_segments,
};
use muxus_app::hosts::views::{
    HostListOptions, build_host_list_tree, build_host_scope_tree, is_section_key,
};
use muxus_app::hosts::{
    HostTree, ManagedHost, RowNode, VisibleNode, best_managed_host_match,
    managed::group_listed_hosts, managed_host_address,
};
use muxus_app::model::Catalog;
use muxus_app::sidebar::folder_icons::folder_icon_name;
use muxus_app::sidebar::folder_prefs::FolderPrefs;
use muxus_app::sidebar::host_details::host_detail_lines;
use muxus_app::sidebar::kind_icon::host_kind_icon_name;
use muxus_app::sidebar::live_counts::LiveCounts;
use muxus_app::sidebar::row_clicks::{
    HostActivation, HostClickOutcome, SidebarOpenGesture, click_opens_row, host_click_outcome,
};
use muxus_app::sidebar::row_style::{
    TREE_CHEVRON_SLOT, TREE_ROW_END, TREE_ROW_GAP, TREE_ROW_HEIGHT, TREE_ROW_PITCH, indent_guides,
    indent_px,
};
use muxus_app::sidebar::tree_navigation::focus_after_change;
use muxus_app::sidebar::tree_selection::{
    Selection, TreeSelectionAnchor, range_selection, toggle_selection,
};
use muxus_app::sidebar::tree_window::{
    RowSegment, RowWindow, TREE_OVERSCAN, next_row_window, rendered_row_indices, row_segments,
    visible_row_span,
};
use muxus_app::state::program_status::TabProgramStatus;
use muxus_app::state::session_actions::is_quick_connect_target;
use muxus_store::prefs::state::{LocalShellProfileConfig, SidebarHostGrouping, SidebarHostView};
use muxus_ui::color::try_hex;
use muxus_ui::gpui_kit::base::input::{InputEvent, InputState};
use muxus_ui::gpui_kit::prelude::FluentBuilder;
use muxus_ui::gpui_kit::{
    AnyElement, App, AppContext, Context, CursorStyle, ElementId, Entity, EventEmitter,
    FocusHandle, Focusable, Hsla, InteractiveElement, IntoElement, KeyDownEvent, MouseButton,
    MouseDownEvent, ParentElement, Pixels, Point, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Transformation, Window, canvas, div, img, px,
    radians,
};
use muxus_ui::icon::icon;
use muxus_ui::label::{Label, label, paragraph};
use muxus_ui::text::TextStyleExt;
use muxus_ui::theme::{ActiveTheme, Theme, layout};
use muxus_ui::widgets::form_field::FormField;
use muxus_ui::widgets::{
    Alert, AnchorBounds, Button, IconButton, Placement, Tooltip, bounds_probe, scrollbar,
};

use crate::ui::sidebar_keys::TypeAhead;
use crate::ui::sidebar_menus::{NewOn, SidebarMenu};
use crate::ui::sidebar_rows::{
    ROW_GAP, SessionRowPlace, row_action, row_chevron, row_filling_detail, row_note,
};
use crate::ui::sidebar_shells::LocalShells;

/// The key the group of hosts with kept sessions that are not saved folds by
/// (`UNSAVED_REX_KEY`).
const UNSAVED_KEPT_KEY: &str = "rex-unsaved";
/// How far the button or mark at a host row's end reaches past the padding of other rows.
const ROW_END_REACH: f32 = 3.;

/// Now, in milliseconds since the epoch.
pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as i64)
}

/// What the window tells the Hosts panel of what runs where: its tabs, the one in front,
/// what their programs report, and the sessions the hosts' servers keep. The panel lists it
/// beneath the hosts (`useSidebarSessions`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SidebarFeed {
    /// The window's tabs of hosts and of this computer, in the order the tab numbers follow.
    pub tabs: Vec<SidebarTab>,
    /// The tab in front.
    pub active_id: Option<String>,
    /// What programs report, by tab; empty while the setting hides it.
    pub reports: HashMap<String, TabProgramStatus>,
    /// What a tab shows, by tab, where that is not a terminal: a remote desktop, a page, a
    /// container (`paneIcon`). Its row beneath the host shows the same icon.
    pub icons: HashMap<String, &'static str>,
    /// The hosts whose kept sessions are listed, in the order they were found.
    pub listings: Vec<KeptListing>,
    /// The rows whose sessions are folded away, kept for every window and every run with
    /// the records of the hosts that keep sessions (`collapsed`).
    pub folded: BTreeSet<String>,
}

/// A right-click handler on a fixed row.
type ContextHandler = Box<dyn Fn(&MouseDownEvent, &mut Window, &mut App) + 'static>;

/// What the sidebar asks the window to do.
#[derive(Clone, Debug)]
pub enum SidebarEvent {
    /// Click or Enter on a host. `new_session` for a middle-click; `repeat` for the second
    /// click of a double-click; `anchor` where a click landed (the sessions menu opens there).
    OpenHost {
        host: ManagedHost,
        new_session: bool,
        repeat: bool,
        anchor: Option<Point<Pixels>>,
    },
    OpenLocalTerminal,
    /// A saved local shell profile or a listed WSL distribution.
    OpenLocalShell(LocalShellProfileConfig),
    QuickConnect(String),
    AddHost {
        prefill: Option<String>,
    },
    /// A host's connection command went to the clipboard.
    Copied(String),
    /// Dock the sidebar on the other side of the window.
    MoveSidebar,
    /// A host or folder action the window carries out (dialogs, store writes).
    Action(SidebarAction),
}

/// What the sidebar's menus ask the window to do (`SessionSidebar.tsx`'s handlers).
#[derive(Clone, Debug)]
pub enum SidebarAction {
    OpenInNewWindow(ManagedHost),
    /// "Open n hosts" of a selection: each in a tab of its own, the first in front
    /// (`openManagedHosts`).
    OpenHosts(Vec<ManagedHost>),
    /// "Connect without tmux": an ordinary session, where connecting starts one a server
    /// keeps (`connectManagedHost` with `plain`).
    ConnectPlain(ManagedHost),
    /// The menu of a row's +: an ordinary terminal there, whatever new terminals are set to
    /// be (`onPlain` of `NewOnHost`).
    PlainTerminal(crate::ui::sidebar_menus::NewOn),
    /// A saved page, in a browser of this computer or in a tab ("Open in browser",
    /// "Open in tab").
    OpenPage {
        host: ManagedHost,
        in_browser: bool,
    },
    /// What a host's menu asks of what keeps sessions on the host; `key` is its row's.
    KeptSessions {
        key: String,
        ask: crate::ui::sidebar_menus::KeptAsk,
    },
    /// What the menu of a session a server keeps, or of one terminal of it, asks of the
    /// server.
    KeptRow {
        node: Arc<SessionNode>,
        ask: crate::ui::sidebar_menus::KeptRowAsk,
    },
    /// Keep a WSL distribution running in the background, or stop it ("Stop…").
    Wsl {
        name: String,
        start: bool,
    },
    OpenSftp(ManagedHost),
    /// Swap a host with its neighbour among its siblings.
    MoveHost {
        key: String,
        delta: isize,
    },
    /// Pick a folder for these hosts.
    MoveHosts(Vec<ManagedHost>),
    Organize(ManagedHost),
    /// One host opens its editor; several open the bulk editor.
    EditHosts(Vec<ManagedHost>),
    Duplicate(ManagedHost),
    /// "Add gNMI/NETCONF host for it…".
    NewHost(muxus_app::features::host_editor::view::NewHost),
    DeleteHosts(Vec<ManagedHost>),
    LaunchHosts {
        label: String,
        hosts: Vec<ManagedHost>,
    },
    /// Open Scripts for these hosts; `what` names them in the notice.
    RunScript {
        hosts: Vec<ManagedHost>,
        what: String,
    },
    /// Write these hosts' order alphabetically.
    SortHosts(Vec<ManagedHost>),
    /// Hosts dragged into a folder or to a new place among their siblings.
    DropHosts(crate::ui::sidebar_dnd::HostDrop),
    /// A folder dragged into another folder or beside one.
    DropFolder(crate::ui::sidebar_dnd::FolderDrop),
    NewFolder {
        parent: Option<String>,
    },
    EditFolder {
        path: String,
    },
    DeleteFolder {
        key: String,
        path: String,
        label: String,
    },
    /// Follow a shared sessions link, or change the one with this ID.
    FollowLink {
        source: Option<String>,
    },
    /// Read a shared sessions link now.
    RefreshLink(String),
    /// Stop following a shared sessions link, after asking what happens to its hosts.
    StopFollowing(String),
    /// Write a folder as a session list for others to follow.
    ShareFolder {
        path: String,
    },
    /// Settings → Local shells, on the profile the menu was opened for.
    LocalShellSettings {
        item: Option<String>,
    },
    /// "Save as profile" on a listed WSL distribution.
    SaveWslProfile(LocalShellProfileConfig),
    /// Read the installed WSL distributions again: the window came to the front.
    ReadWsl,
    /// The Workloads panel: a row's mark or "Workloads".
    Environments(crate::ui::environments::EnvironmentsRequest),
    /// The layout of the hosts changed: the window keeps it (`sidebarHostView`).
    SetHostView(SidebarHostView),
    /// What the flat list is grouped by changed (`sidebarHostGrouping`).
    SetHostGrouping(SidebarHostGrouping),
    /// "Open the hosts as a tab".
    OpenHostsTab,
    /// Click or Enter on a row beneath a host: show what it stands for, attaching or
    /// reconnecting where it takes that (`openSessionRow`).
    OpenSession(Arc<SessionNode>),
    /// Close the tabs that show a row beneath a host (`closeSessionRow`).
    CloseSession(Arc<SessionNode>),
    /// Close these tabs: the × of a host's row.
    CloseTabs(Vec<String>),
    /// Move a kept session one place among the sessions listed with it (`moveSessionRow`).
    MoveSession {
        node: Arc<SessionNode>,
        up: bool,
    },
    /// What a row lists beneath itself was folded or unfolded: kept for every window.
    FoldSessions {
        key: String,
        folded: bool,
    },
    /// "Import hosts…" where there are none: the settings, on importing from other clients.
    ImportHosts,
    /// A destination that was only typed, with sessions its server keeps: go to its tab,
    /// or connect as it was typed (`typedHost`).
    OpenTypedHost {
        target: String,
        new_session: bool,
    },
}

pub struct SessionSidebar {
    pub(crate) catalog: Catalog,
    pub folders: FolderPrefs,
    pub(crate) search: Entity<InputState>,
    pub(crate) filter: String,
    /// Folders collapsed during a search; discarded when the query changes.
    search_collapsed: BTreeSet<String>,
    /// Hosts picked for a bulk action. Kept while searching, so a selection can span queries.
    pub(crate) selection: Selection,
    pub(crate) anchor: Option<TreeSelectionAnchor>,
    pub(crate) focused_key: Option<String>,
    last_index: usize,
    live: BTreeMap<String, LiveCounts>,
    /// What each host runs, for the mark at the end of its row.
    pub(crate) environment_marks: crate::ui::environments::SidebarMarks,
    /// The hosts a connection is kept open to for reading their sessions
    /// (`rexConnectionKept`): their menus offer to let go of it.
    pub(crate) kept_connections: HashSet<String>,
    pub(crate) scroll: ScrollHandle,
    /// Where the tree starts in the scrolled content, as last painted (the rows above
    /// it, the shells and an ssh_config alert, vary).
    tree_top: Rc<Cell<Option<f32>>>,
    row_window: RowWindow,
    pub(crate) open_gesture: SidebarOpenGesture,
    pub(crate) on_right: bool,
    tree_focus: FocusHandle,
    pub(crate) menu: Option<SidebarMenu>,
    pub(crate) tree: HostTree,
    /// Where the latest host click landed, for the sessions menu.
    pub(crate) click_position: Option<Point<Pixels>>,
    /// Where the row that has the keyboard was painted: Enter on a host with several
    /// sessions lists them beside it, as a click does.
    pub(crate) focus_anchor: AnchorBounds,
    /// The drag in progress (`ui::sidebar_dnd`).
    pub(crate) drag: crate::ui::sidebar_dnd::TreeDrag,
    pub(crate) rows: Vec<VisibleNode>,
    match_key: Option<String>,
    /// The search finds a saved host, listed or not: there is nothing to connect to as typed.
    saved_match: bool,
    /// What runs on this computer, as it shows beneath its row.
    local_rows: Vec<VisibleNode>,
    /// What has been typed at the tree (`useTreeKeyboard`).
    pub(crate) type_ahead: TypeAhead,
    /// The local shell profiles and WSL distributions under "Local terminal".
    pub(crate) local_shells: LocalShells,
    /// Order and folder writes on their way to the store (`reorder.isPending`,
    /// `applyFolderMoves.isPending`).
    writes: usize,
    /// Counts the catalogs this panel was given, for whoever shows the same hosts elsewhere
    /// in the window and must not compare every host on every frame.
    pub(crate) catalog_rev: u64,
    /// The open menu was asked for outside the panel (a host of the hosts tab): the window
    /// draws it there, so it shows with the panel folded away too.
    pub(crate) menu_outside: bool,
    /// The hosts such a menu acts on where several are selected there.
    pub(crate) outside_selection: Option<Vec<ManagedHost>>,
    /// The host whose open-sessions menu the window shows (`sessionsMenuKey`).
    sessions_menu_key: Option<String>,
    /// How the hosts are laid out, and what the flat list is grouped by.
    pub(crate) host_view: SidebarHostView,
    pub(crate) host_grouping: SidebarHostGrouping,
    /// The folder the list is narrowed to, one folder at a time; empty at the top
    /// (`sidebarScopePath`).
    pub(crate) scope_path: String,
    /// Narrowed to the rows something runs on.
    pub(crate) active_only: bool,
    /// Sections of the flat list folded away; they start open.
    collapsed_sections: BTreeSet<String>,
    /// What the window says runs where.
    pub(crate) feed: SidebarFeed,
    /// The rows whose sessions are folded away: what the window said last, and what was
    /// folded here since, which the window hears of and says back.
    folded_hosts: BTreeSet<String>,
    /// What every row lists beneath itself, built from the feed.
    pub(crate) sessions: SidebarSessions,
    /// Sessions with several terminals that show them; they start folded.
    expanded_sessions: BTreeSet<String>,
    /// What was folded while searching, forgotten with the search.
    folded_in_search: BTreeSet<String>,
    /// The tree the rows are read from: the folder tree, or a view over it.
    pub(crate) shown_tree: HostTree,
    /// Every saved host, whatever the search hides (`allHosts.length`).
    pub(crate) host_total: usize,
    /// How deep the folder in scope is: a host's folder is named from there on.
    scope_depth: usize,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<SidebarEvent> for SessionSidebar {}

impl SessionSidebar {
    pub fn new(
        catalog: Catalog,
        folders: FolderPrefs,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search or user@host ⏎"));
        let subscription = cx.subscribe_in(&search, window, Self::on_search_event);
        let mut sidebar = Self {
            catalog,
            folders,
            search,
            filter: String::new(),
            search_collapsed: BTreeSet::new(),
            selection: Selection::new(),
            anchor: None,
            focused_key: None,
            last_index: 0,
            live: BTreeMap::new(),
            environment_marks: Default::default(),
            kept_connections: HashSet::new(),
            scroll: ScrollHandle::new(),
            tree_top: Rc::default(),
            // Enough rows for a tall window before the viewport has been measured.
            row_window: RowWindow {
                start: 0,
                end: (1080. / TREE_ROW_PITCH).ceil() as usize + TREE_OVERSCAN,
            },
            open_gesture: SidebarOpenGesture::Click,
            on_right: false,
            tree_focus: cx.focus_handle(),
            menu: None,
            tree: HostTree::default(),
            drag: Default::default(),
            click_position: None,
            focus_anchor: AnchorBounds::default(),
            rows: Vec::new(),
            match_key: None,
            saved_match: false,
            local_rows: Vec::new(),
            type_ahead: TypeAhead::default(),
            local_shells: LocalShells::default(),
            writes: 0,
            catalog_rev: 0,
            menu_outside: false,
            outside_selection: None,
            sessions_menu_key: None,
            host_view: SidebarHostView::Tree,
            host_grouping: SidebarHostGrouping::Recent,
            scope_path: String::new(),
            active_only: false,
            collapsed_sections: BTreeSet::new(),
            feed: SidebarFeed::default(),
            folded_hosts: BTreeSet::new(),
            sessions: SidebarSessions::default(),
            expanded_sessions: BTreeSet::new(),
            folded_in_search: BTreeSet::new(),
            shown_tree: HostTree::default(),
            host_total: 0,
            scope_depth: 0,
            _subscriptions: vec![
                subscription,
                // A folder that follows a shared sessions link shows how the link is doing.
                cx.observe_global::<SharedSessions>(|_, cx| cx.notify()),
                // A WSL distribution installed, started or stopped while the window was
                // away shows once it is back.
                cx.observe_window_activation(window, |this, window, cx| {
                    this.window_activated(window, cx)
                }),
            ],
        };
        sidebar.rebuild();
        sidebar
    }

    /// Live session counts per host key, for the row dots.
    pub fn set_live(&mut self, live: BTreeMap<String, LiveCounts>, cx: &mut Context<Self>) {
        if self.live != live {
            self.live = live;
            // The flat list files the hosts that are open under "Open now".
            if self.host_view == SidebarHostView::List {
                self.rebuild();
            }
            cx.notify();
        }
    }

    /// What runs where, as the window knows it: the rows beneath the hosts follow.
    pub fn set_feed(&mut self, feed: SidebarFeed, cx: &mut Context<Self>) {
        if self.feed != feed {
            self.folded_hosts.clone_from(&feed.folded);
            self.feed = feed;
            self.rebuild();
            cx.notify();
        }
    }

    /// The layout the preferences keep (`sidebarHostView`, `sidebarHostGrouping`).
    pub fn set_host_layout(
        &mut self,
        view: SidebarHostView,
        grouping: SidebarHostGrouping,
        cx: &mut Context<Self>,
    ) {
        if self.host_view != view || self.host_grouping != grouping {
            self.host_view = view;
            self.host_grouping = grouping;
            self.rebuild();
            cx.notify();
        }
    }

    /// Lay the hosts out another way, and have the window keep it.
    pub(crate) fn set_host_view(&mut self, view: SidebarHostView, cx: &mut Context<Self>) {
        if self.host_view == view {
            return;
        }
        self.host_view = view;
        self.rebuild();
        cx.emit(SidebarEvent::Action(SidebarAction::SetHostView(view)));
        cx.notify();
    }

    pub(crate) fn set_host_grouping(
        &mut self,
        grouping: SidebarHostGrouping,
        cx: &mut Context<Self>,
    ) {
        if self.host_grouping == grouping {
            return;
        }
        self.host_grouping = grouping;
        self.rebuild();
        cx.emit(SidebarEvent::Action(SidebarAction::SetHostGrouping(
            grouping,
        )));
        cx.notify();
    }

    /// Step into a folder, or back out of it, one folder at a time.
    pub fn set_scope_path(&mut self, path: &str, cx: &mut Context<Self>) {
        if self.scope_path != path {
            self.scope_path = path.to_string();
            self.rebuild();
            cx.notify();
        }
    }

    /// Narrow the hosts to those something runs on, or show them all again.
    pub(crate) fn toggle_active_only(&mut self, cx: &mut Context<Self>) {
        self.active_only = !self.active_only;
        // What was folded under one narrowing does not carry over to the next.
        self.search_collapsed.clear();
        self.folded_in_search.clear();
        self.rebuild();
        cx.notify();
    }

    /// Whether a host, or a session with several terminals, shows what is beneath it
    /// (`useSessionFolds`). A host shows what runs on it until it is folded, which is kept
    /// for every window and every run; a session with several terminals shows them once it
    /// is unfolded. A search unfolds everything it finds, and what is folded meanwhile is
    /// forgotten with the search.
    pub(crate) fn sessions_expanded(&self, key: &str) -> bool {
        sessions_expanded_in(
            self.filtering(),
            &self.folded_in_search,
            &self.expanded_sessions,
            &self.folded_hosts,
            key,
        )
    }

    pub(crate) fn set_sessions_expanded(
        &mut self,
        key: &str,
        expanded: bool,
        cx: &mut Context<Self>,
    ) {
        if self.filtering() {
            put(&mut self.folded_in_search, key, !expanded);
        } else if is_session_row_key(key) {
            put(&mut self.expanded_sessions, key, expanded);
        } else {
            put(&mut self.folded_hosts, key, !expanded);
            cx.emit(SidebarEvent::Action(SidebarAction::FoldSessions {
                key: key.to_string(),
                folded: !expanded,
            }));
        }
        self.rebuild();
        cx.notify();
    }

    /// What each host runs, and the host the containers and VMs panel shows.
    pub fn set_environment_marks(
        &mut self,
        marks: crate::ui::environments::SidebarMarks,
        cx: &mut Context<Self>,
    ) {
        if self.environment_marks != marks {
            self.environment_marks = marks;
            cx.notify();
        }
    }

    /// The hosts a connection is kept open to for reading their sessions.
    pub fn set_kept_connections(&mut self, keys: HashSet<String>, cx: &mut Context<Self>) {
        if self.kept_connections != keys {
            self.kept_connections = keys;
            cx.notify();
        }
    }

    /// The mark at the end of a host's row (`EnvironmentBadges`); clicking it opens the panel
    /// on that host.
    fn environment_mark(
        &self,
        key: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let badges = self.environment_marks.marks.get(key)?;
        let open = self.environment_marks.open.as_deref() == Some(key);
        let request = key.to_string();
        let entity = cx.entity().downgrade();
        muxus_app::features::environments::sidebar_mark(
            key,
            badges,
            open,
            move |_, _, cx| {
                let request = request.clone();
                let _ = entity.update(cx, |_, cx| {
                    cx.emit(SidebarEvent::Action(SidebarAction::Environments(
                        crate::ui::environments::EnvironmentsRequest::Toggle(request),
                    )))
                });
            },
            window,
            cx,
        )
    }

    /// Replace the host catalog (the backend reloaded it).
    pub fn set_catalog(&mut self, catalog: Catalog, cx: &mut Context<Self>) {
        self.catalog = catalog;
        self.catalog_rev += 1;
        self.rebuild();
        cx.notify();
    }

    /// Whether the search field has focus (shortcuts stay out of text fields).
    pub fn search_focused(&self, window: &Window, cx: &App) -> bool {
        self.search.read(cx).focus_handle(cx).is_focused(window)
    }

    pub fn set_open_gesture(&mut self, gesture: SidebarOpenGesture) {
        self.open_gesture = gesture;
    }

    pub fn set_on_right(&mut self, on_right: bool) {
        self.on_right = on_right;
    }

    pub(crate) fn normalized_filter(&self) -> String {
        self.filter.trim().to_lowercase()
    }

    pub(crate) fn filtering(&self) -> bool {
        !self.normalized_filter().is_empty()
    }

    /// Either way the tree holds only some of the hosts: a search, or only what runs.
    pub(crate) fn narrowed(&self) -> bool {
        self.filtering() || self.active_only
    }

    /// Reordering writes the order to the store: only against the full,
    /// unfiltered list, and not while an order or folder write is still on its way
    /// (`reorderEnabled`). Folder edits follow the same rule (`folderEditsEnabled`).
    pub(crate) fn reorder_enabled(&self) -> bool {
        !self.narrowed() && self.writes == 0
    }

    /// Only the tree shows the hosts in their own order, so only there can a row be moved
    /// among its neighbours.
    pub(crate) fn tree_reorder_enabled(&self) -> bool {
        self.reorder_enabled() && self.host_view == SidebarHostView::Tree
    }

    /// The rows are a flat list in sections rather than nested folders: hosts drop their
    /// indent, and say at their end where each one is filed.
    pub(crate) fn flat(&self) -> bool {
        self.host_view != SidebarHostView::Tree
    }

    /// The host whose open-sessions menu the window shows, if any.
    pub fn set_sessions_menu_key(&mut self, key: Option<String>, cx: &mut Context<Self>) {
        if self.sessions_menu_key != key {
            self.sessions_menu_key = key;
            cx.notify();
        }
    }

    /// An order or folder write started (`true`) or ended.
    pub fn set_writing(&mut self, writing: bool, cx: &mut Context<Self>) {
        self.writes = if writing {
            self.writes + 1
        } else {
            self.writes.saturating_sub(1)
        };
        cx.notify();
    }

    /// Collapse or expand a folder of the tree without rebuilding (callers rebuild once
    /// after a batch). Expansion has two layers: normally it is the persisted one; while the
    /// list is narrowed every folder opens, and collapses made meanwhile live in a scratch
    /// set, so the persisted layer is never written to and clearing the box restores
    /// exactly the shape the sidebar had before.
    pub(crate) fn set_collapsed_quietly(&mut self, key: &str, collapsed: bool) {
        if self.narrowed() {
            put(&mut self.search_collapsed, key, collapsed);
        } else {
            self.folders.set_collapsed(key, collapsed);
        }
    }

    /// Whether a row of the list as it shows is open: a folder of the tree, a section of
    /// the flat list, or a host or session with rows beneath it (`isExpandedShown`).
    pub(crate) fn is_expanded(&self, key: &str) -> bool {
        if self.lists_sessions(key) {
            return self.sessions_expanded(key);
        }
        match self.host_view {
            SidebarHostView::Tree => {
                if self.narrowed() {
                    !self.search_collapsed.contains(key)
                } else {
                    self.folders.is_expanded(key)
                }
            }
            // Sections of the flat list fold in place and are never persisted. The folders
            // of the scope view do not unfold at all: opening one steps into it.
            _ => is_section_key(key) && !self.collapsed_sections.contains(key),
        }
    }

    /// A row that folds what runs on a host: the host's own, or one beneath it.
    fn lists_sessions(&self, key: &str) -> bool {
        is_session_row_key(key)
            || self
                .rows
                .iter()
                .any(|row| row.key == key && matches!(row.node, RowNode::Host { .. }))
    }

    /// Regroup, rebuild the tree and re-flatten after any change (`useSidebarTree`).
    pub(crate) fn rebuild(&mut self) {
        let needle = self.normalized_filter();
        let filtering = !needle.is_empty();
        let narrowed = self.narrowed();
        let ssh = &self.catalog.ssh;
        // The WSL distributions are hosts of the list like the saved ones.
        let wsl_hosts = &self.local_shells.listing.hosts;
        let grouped = |filter: &str| {
            group_listed_hosts(
                &ssh.hosts,
                &self.catalog.profiles,
                &ssh.files,
                Some(&ssh.path),
                filter,
                wsl_hosts,
            )
        };
        let all_groups = grouped("");
        let all_hosts: Vec<ManagedHost> = all_groups
            .iter()
            .flat_map(|group| group.hosts.iter().cloned())
            .collect();
        self.host_total = all_hosts.len();
        let host_keys: HashSet<String> = all_hosts
            .iter()
            .filter(|host| host.is_saved())
            .map(ManagedHost::key)
            .collect();
        // What runs in a distribution that has a row is listed beneath that row.
        let wsl_keys = self.local_shells.listing.keys();
        let matched_groups = filtering.then(|| grouped(&needle));
        // The hosts the search finds by themselves; what runs on them is all listed.
        let host_matches: Option<HashSet<String>> = matched_groups.as_ref().map(|groups| {
            groups
                .iter()
                .flat_map(|group| group.hosts.iter().map(ManagedHost::key))
                .collect()
        });
        // What did not change stays what it was: the servers are read every few seconds.
        self.sessions = share_sidebar_sessions(
            Some(&self.sessions),
            build_sidebar_sessions(SidebarSessionsInput {
                listings: &self.feed.listings,
                host_keys: &host_keys,
                wsl_keys: Some(&wsl_keys),
                tabs: &self.feed.tabs,
                active_id: self.feed.active_id.as_deref(),
                needle: &needle,
                host_matches: host_matches.as_ref(),
            }),
        );
        // A search also finds a host by what runs on it, a session's name or the program
        // in one of its terminals, and the list can be narrowed to the hosts something
        // runs on at all.
        let mut keep: Option<HashSet<String>> = None;
        let mut own_grouping = false;
        if let Some(found_hosts) = &host_matches {
            let found: Vec<String> = self
                .sessions
                .by_key
                .iter()
                .filter(|(key, entry)| !entry.rows.is_empty() && !found_hosts.contains(*key))
                .map(|(key, _)| key.clone())
                .collect();
            if found.is_empty() && !self.active_only {
                // Nothing more than the hosts themselves: the search's own grouping stands.
                own_grouping = true;
            } else {
                keep = Some(found_hosts.iter().cloned().chain(found).collect());
            }
        }
        if self.active_only {
            keep = Some(
                self.sessions
                    .active
                    .iter()
                    .filter(|key| keep.as_ref().is_none_or(|keep| keep.contains(*key)))
                    .cloned()
                    .collect(),
            );
        }
        let groups = match (own_grouping, matched_groups, keep) {
            (true, Some(matched), _) => matched,
            (_, _, Some(keep)) => narrow_host_groups(&all_groups, &keep),
            _ => all_groups,
        };
        let known = self.folders.empty_folders.clone();
        let folders = &self.folders;
        let order = |key: &str| folders.folder_order(key);
        self.tree = build_host_tree(
            &groups,
            &BuildOptions {
                known_folders: &known,
                folder_order: Some(&order),
                file_groups: FileGroups::Merged,
            },
        );
        // The other two layouts are views over the same tree. A search looks everywhere,
        // so it steps out of the folder the list is narrowed to.
        let scope =
            build_host_scope_tree(&self.tree, if filtering { "" } else { &self.scope_path });
        // A folder in scope that is gone — deleted, renamed, emptied — leaves the list at
        // the top; say so, or the bar would name a folder that no longer is.
        if !narrowed && self.host_view == SidebarHostView::Scope && scope.path != self.scope_path {
            self.scope_path = scope.path.clone();
        }
        self.scope_depth = folder_segments(Some(scope.path.as_str())).len();
        self.shown_tree = match self.host_view {
            SidebarHostView::Tree => self.tree.clone(),
            SidebarHostView::List => {
                let live_keys: HashSet<String> = self.live.keys().cloned().collect();
                build_host_list_tree(
                    &self.tree,
                    &HostListOptions {
                        grouping: self.host_grouping,
                        live_keys: &live_keys,
                        now: now_ms(),
                    },
                )
            }
            SidebarHostView::Scope => scope.tree,
        };

        let view = self.host_view;
        let search_collapsed = &self.search_collapsed;
        let collapsed_sections = &self.collapsed_sections;
        // Folders a drag opened to look inside count as open on top of the rest.
        let drag_expanded = &self.drag.expanded;
        let expanded = |key: &str| {
            drag_expanded.contains(key)
                || match view {
                    SidebarHostView::Tree => {
                        if narrowed {
                            !search_collapsed.contains(key)
                        } else {
                            folders.is_expanded(key)
                        }
                    }
                    _ => is_section_key(key) && !collapsed_sections.contains(key),
                }
        };
        let color = |key: &str| folders.folder_color(key);
        let by_key = &self.sessions.by_key;
        let rows_of = |key: &str| by_key.get(key).map(|entry| entry.rows.as_slice());
        let folded_in_search = &self.folded_in_search;
        let expanded_sessions = &self.expanded_sessions;
        let folded = &self.folded_hosts;
        let sessions_expanded = |key: &str| {
            sessions_expanded_in(filtering, folded_in_search, expanded_sessions, folded, key)
        };
        self.rows = flatten_visible_tree_with(
            &self.shown_tree,
            &expanded,
            &color,
            Some(&SessionRows {
                of: &rows_of,
                is_expanded: &sessions_expanded,
            }),
        );
        // This computer, above the tree: what runs here, while its row is unfolded.
        self.local_rows = match by_key.get(LOCAL_ENVIRONMENT_KEY) {
            Some(local) if sessions_expanded(LOCAL_ENVIRONMENT_KEY) => {
                flatten_session_rows(&local.rows, &sessions_expanded, SessionRowsAt::depth(1))
            }
            _ => Vec::new(),
        };
        // The host Enter would connect, scored against every host as typed: of the hosts
        // that are listed, that is.
        self.saved_match = best_managed_host_match(&all_hosts, &needle).is_some();
        self.match_key = if self.active_only {
            let active: Vec<ManagedHost> = all_hosts
                .iter()
                .filter(|host| self.sessions.active.contains(&host.key()))
                .cloned()
                .collect();
            best_managed_host_match(&active, &needle).map(ManagedHost::key)
        } else {
            best_managed_host_match(&all_hosts, &needle).map(ManagedHost::key)
        };
        // Deleting a host or collapsing its parent must not strand the tab stop.
        if let Some(current) = self.focused_key.clone() {
            self.focused_key = focus_after_change(&self.rows, Some(&current), self.last_index);
        }
    }

    pub(crate) fn all_hosts(&self) -> Vec<ManagedHost> {
        let ssh = &self.catalog.ssh;
        let groups = group_listed_hosts(
            &ssh.hosts,
            &self.catalog.profiles,
            &ssh.files,
            Some(&ssh.path),
            "",
            &self.local_shells.listing.hosts,
        );
        groups.into_iter().flat_map(|group| group.hosts).collect()
    }

    fn on_search_event(
        &mut self,
        _: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Change => {
                let text = self.search.read(cx).value().to_string();
                if text != self.filter {
                    self.filter = text;
                    self.search_collapsed.clear();
                    self.folded_in_search.clear();
                    self.rebuild();
                    self.scroll_to_match();
                    cx.notify();
                }
            }
            InputEvent::PressEnter { .. } => self.on_enter(window, cx),
            _ => {}
        }
    }

    pub(super) fn set_filter(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |state, cx| {
            state.set_value(text.to_string(), window, cx)
        });
        self.filter = text.to_string();
        self.search_collapsed.clear();
        self.folded_in_search.clear();
        self.rebuild();
        cx.notify();
    }

    /// Enter in the search box: the best match, else a quick-connect target.
    fn on_enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let filter = self.filter.trim().to_string();
        if let Some(key) = &self.match_key
            && let Some(host) = self.all_hosts().into_iter().find(|host| &host.key() == key)
        {
            cx.emit(SidebarEvent::OpenHost {
                host,
                new_session: false,
                repeat: false,
                anchor: None,
            });
        } else if self.quick_connectable() {
            cx.emit(SidebarEvent::QuickConnect(filter));
        } else {
            return;
        }
        self.set_filter("", window, cx);
    }

    fn quick_connectable(&self) -> bool {
        self.filtering() && !self.saved_match && is_quick_connect_target(&self.filter)
    }

    /// Fold or unfold a row by its key (`setRowExpanded`, `setExpandedShown`). A host and
    /// the rows beneath it fold what runs there, which is kept apart from the folders.
    pub(crate) fn set_expanded(&mut self, key: &str, expanded: bool, cx: &mut Context<Self>) {
        if self.lists_sessions(key) {
            self.set_sessions_expanded(key, expanded, cx);
            return;
        }
        match self.host_view {
            SidebarHostView::Tree => self.set_collapsed_quietly(key, !expanded),
            _ if is_section_key(key) => put(&mut self.collapsed_sections, key, !expanded),
            // One folder at a time: opening a folder steps into it.
            _ => {
                if let Some(folder) = self.tree.folder_by_key(key) {
                    self.scope_path = folder.path.clone();
                }
            }
        }
        self.rebuild();
        cx.notify();
    }

    fn scroll_to_match(&mut self) {
        if let Some(key) = &self.match_key
            && let Some(index) = self.rows.iter().position(|row| &row.key == key)
        {
            self.scroll_to_index(index);
        }
    }

    /// Scroll just enough to show a row, mounted or not.
    fn scroll_to_index(&self, index: usize) {
        let top = self.tree_top() + index as f32 * TREE_ROW_PITCH;
        let offset = -muxus_ui::zoom::unzoom(self.scroll.offset().y);
        let viewport = muxus_ui::zoom::unzoom(self.scroll.bounds().size.height);
        if viewport <= 0. {
            return;
        }
        if top < offset {
            self.scroll
                .set_offset(muxus_ui::gpui_kit::point(px(0.), px(-top)));
        } else if top + TREE_ROW_HEIGHT > offset + viewport {
            self.scroll.set_offset(muxus_ui::gpui_kit::point(
                px(0.),
                px(-(top + TREE_ROW_HEIGHT - viewport)),
            ));
        }
    }

    /// Where the tree starts in the scrolled content: as last painted, or, before the
    /// first paint, below the fixed rows.
    fn tree_top(&self) -> f32 {
        self.tree_top.get().unwrap_or_else(|| {
            let fixed =
                1 + self.visible_local_shells().len() + usize::from(self.quick_connectable());
            fixed as f32 * TREE_ROW_PITCH + TREE_ROW_GAP
        })
    }

    /// Re-measure which rows the viewport shows; a no-op while the window still covers them.
    fn sync_window(&mut self) -> bool {
        let scrolled_past = -muxus_ui::zoom::unzoom(self.scroll.offset().y) - self.tree_top();
        let viewport = muxus_ui::zoom::unzoom(self.scroll.bounds().size.height);
        if viewport <= 0. {
            return false;
        }
        let visible = visible_row_span(
            scrolled_past as f64,
            viewport as f64,
            TREE_ROW_PITCH as f64,
            self.rows.len(),
        );
        let next = next_row_window(self.row_window, visible, TREE_OVERSCAN);
        let changed = next != self.row_window;
        self.row_window = next;
        changed
    }

    /// Selection gestures never connect: Ctrl-click toggles a host, and
    /// Shift-click selects the range from the last host clicked.
    pub(crate) fn activate_host(
        &mut self,
        host: ManagedHost,
        gesture: HostActivation,
        cx: &mut Context<Self>,
    ) {
        let key = host.key();
        match host_click_outcome(gesture, self.open_gesture, !self.selection.is_empty()) {
            HostClickOutcome::Toggle => {
                let (selection, anchor) = toggle_selection(&self.selection, &key);
                self.selection = selection;
                self.anchor = Some(anchor);
            }
            HostClickOutcome::Extend => {
                let anchor = self
                    .anchor
                    .get_or_insert_with(|| TreeSelectionAnchor {
                        key: key.clone(),
                        base: self.selection.clone(),
                    })
                    .clone();
                self.selection = range_selection(&self.rows, &anchor, &key);
            }
            HostClickOutcome::Select => {
                self.anchor = Some(TreeSelectionAnchor {
                    key: key.clone(),
                    base: Selection::new(),
                });
                self.selection = Selection::from([key]);
            }
            HostClickOutcome::Open => {
                // Mouse clicks only: middle-click and Enter leave the anchor be.
                if self.open_gesture == SidebarOpenGesture::Click && gesture.clicks.unwrap_or(0) > 0
                {
                    self.anchor = Some(TreeSelectionAnchor {
                        key,
                        base: self.selection.clone(),
                    });
                }
                cx.emit(SidebarEvent::OpenHost {
                    host,
                    new_session: gesture.new_session,
                    // Where a double-click opens hosts, its second click is the first
                    // activation, so a host with open tabs still lists them.
                    repeat: gesture.repeat && self.open_gesture == SidebarOpenGesture::Click,
                    anchor: self.click_position.take(),
                });
            }
            HostClickOutcome::Ignore => {}
        }
        if self.selection.is_empty() {
            self.anchor = None;
        }
        cx.notify();
    }

    pub(crate) fn focus_index(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(row) = self.rows.get(index) {
            self.focused_key = Some(row.key.clone());
            self.last_index = index;
            self.scroll_to_index(index);
            window.focus(&self.tree_focus, cx);
            cx.notify();
        }
    }

    /// The search box's focus, where Escape in the tree goes.
    pub(crate) fn search_focus(&self, cx: &App) -> FocusHandle {
        self.search.read(cx).focus_handle(cx)
    }

    /// A row pressed with the pointer becomes the tree's focused row, as a clicked
    /// row button takes the focus in the client, so the keyboard carries on from it.
    fn focus_row(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.rows.iter().position(|row| row.key == key) {
            self.focused_key = Some(key.to_string());
            self.last_index = index;
            window.focus(&self.tree_focus, cx);
            cx.notify();
        }
    }

    pub(crate) fn close_menu(&mut self, cx: &mut Context<Self>) {
        self.menu_outside = false;
        self.outside_selection = None;
        if self.menu.take().is_some() {
            cx.notify();
        }
    }

    /// A menu of this panel for something listed elsewhere in the window: a host, a folder
    /// or a row of the hosts tab. `selection` is what is selected there, which a host's
    /// menu acts on when the host is one of several.
    pub(crate) fn open_menu_outside(
        &mut self,
        menu: SidebarMenu,
        selection: Vec<ManagedHost>,
        cx: &mut Context<Self>,
    ) {
        self.menu = Some(menu);
        self.menu_outside = true;
        self.outside_selection = Some(selection);
        cx.notify();
    }

    /// The menu asked for outside the panel, for the window to draw where it was asked for.
    pub(crate) fn render_outside_menu(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.menu.clone().filter(|_| self.menu_outside)?;
        let theme = *cx.theme();
        Some(self.render_menu(menu, &theme, cx))
    }

    /// What the hosts tab is told that this panel was told: the folders, how many sessions
    /// each host has, the marks of what the hosts run, and whether an order is being written.
    pub(crate) fn shared_state(
        &self,
    ) -> (
        FolderPrefs,
        BTreeMap<String, LiveCounts>,
        crate::ui::environments::SidebarMarks,
        bool,
    ) {
        (
            self.folders.clone(),
            self.live.clone(),
            self.environment_marks.clone(),
            self.writes > 0,
        )
    }
}

impl Focusable for SessionSidebar {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.tree_focus.clone()
    }
}

impl Render for SessionSidebar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.settle_drag(cx);
        self.sync_window();
        let theme = *cx.theme();
        let p = theme.palette;
        let search_focus = self.search.read(cx).focus_handle(cx);

        // As tall as the other panels' title rows and the tab strip beside them, so search,
        // titles and tabs share one line.
        let mut search = FormField::input("sidebar-search", &self.search)
            .compact(layout::TAB_STRIP_HEIGHT - 6., 13.)
            .keep_placeholder()
            .start(icon("Search", 17., p.action.active));
        if !self.filter.is_empty() {
            search = search.end_edge().end(
                IconButton::new("sidebar-clear-search", "Clear")
                    .icon_size(15.)
                    .tooltip("Clear search")
                    .edge_end()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.set_filter("", window, cx);
                        let focus = this.search.read(cx).focus_handle(cx);
                        window.focus(&focus, cx);
                    })),
            );
        }
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(layout::TAB_STRIP_HEIGHT))
            .gap(px(6.))
            .pl(px(10.))
            .pr(px(6.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                        match event.keystroke.key.as_str() {
                            "escape" => {
                                this.set_filter("", window, cx);
                                cx.stop_propagation();
                            }
                            "down" => {
                                // Hand off to the tree rather than moving the text cursor.
                                cx.stop_propagation();
                                this.focus_index(0, window, cx);
                            }
                            _ => {}
                        }
                    }))
                    .child(search),
            )
            .child(
                IconButton::new("add-host", "Add")
                    .tooltip(if matches!(self.menu, Some(SidebarMenu::Add { .. })) {
                        ""
                    } else {
                        "Add a host, folder or shared hosts link"
                    })
                    .on_click(cx.listener(
                        |this, event: &muxus_ui::gpui_kit::ClickEvent, _, cx| {
                            this.menu = Some(SidebarMenu::Add {
                                position: event.mouse_position().unwrap_or_default(),
                            });
                            cx.notify();
                        },
                    )),
            );

        let mut list = div()
            .flex()
            .flex_col()
            .pt(px(TREE_ROW_GAP))
            .gap(px(TREE_ROW_GAP));
        // Narrowed to what runs, the shells that could be started are not it.
        let launchers = if self.active_only {
            Vec::new()
        } else {
            self.visible_local_shells()
        };
        let local_shown = !self.active_only || self.sessions.active.contains(LOCAL_ENVIRONMENT_KEY);
        if local_shown {
            list = list.children(self.local_terminal_rows(launchers, &theme, window, cx));
        }
        if self.quick_connectable() {
            let target = self.filter.trim().to_string();
            list = list.child(self.fixed_row(
                "quick-connect",
                icon("Bolt", 16., p.primary.main),
                format!("Connect to {target}").into(),
                Some(p.primary.main),
                cx.listener(
                    move |this, event: &muxus_ui::gpui_kit::ClickEvent, window, cx| {
                        if click_opens_row(event.click_count() as u32, this.open_gesture) {
                            cx.emit(SidebarEvent::QuickConnect(target.clone()));
                            this.set_filter("", window, cx);
                        }
                    },
                ),
                None,
                None,
                &theme,
            ));
        }
        let mut scroll_content = div().flex().flex_col().pb(px(8.)).child(list);
        let unsaved = self.unsaved_host_rows(&theme, cx);
        let unsaved_found = !unsaved.is_empty();
        if unsaved_found {
            scroll_content = scroll_content.child(
                div()
                    .flex()
                    .flex_col()
                    .pt(px(TREE_ROW_GAP))
                    .gap(px(TREE_ROW_GAP))
                    .children(unsaved),
            );
            scroll_content = scroll_content.child(
                div()
                    .flex_none()
                    .mx(px(8.))
                    .my(px(4.))
                    .h(px(1.))
                    .bg(p.divider),
            );
        }

        // The first problem reading ~/.ssh/config; the hosts may be partial.
        let config_error = self.catalog.ssh.error.clone();
        // Its margin and the first row's collapse into one, as CSS margins do.
        let tree_gap = if config_error.is_some() {
            0.
        } else {
            TREE_ROW_GAP
        };
        if let Some(error) = config_error {
            scroll_content = scroll_content.child(
                div().mx(px(8.)).my(px(4.)).child(
                    Alert::new(muxus_ui::theme::Status::Warning, "")
                        .compact()
                        // `fontSize: 12` on body2's 1.43 line height.
                        .content(paragraph(error).size(12.).line_height(12. * 1.43)),
                ),
            );
        }

        let focused_index = self
            .focused_key
            .as_ref()
            .and_then(|key| self.rows.iter().position(|row| &row.key == key));
        let pinned = focused_index.or(if self.rows.is_empty() { None } else { Some(0) });
        let segments = row_segments(
            &rendered_row_indices(self.row_window, self.rows.len(), pinned),
            self.rows.len(),
        );
        // Where the tree starts in the scrolled content, measured as it is painted.
        let tree_top = {
            let slot = self.tree_top.clone();
            let scroll = self.scroll.clone();
            canvas(
                move |bounds, _, _| {
                    let viewport = scroll.bounds();
                    let offset = scroll.offset();
                    slot.set(Some(muxus_ui::zoom::unzoom(
                        bounds.origin.y - viewport.origin.y - offset.y,
                    )));
                },
                |_, _, _, _| {},
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full()
        };
        let mut tree = div()
            .id("host-tree")
            .relative()
            .mt(px(tree_gap))
            .track_focus(&self.tree_focus)
            .on_key_down(cx.listener(Self::on_tree_key))
            .flex()
            .flex_col()
            .gap(px(TREE_ROW_GAP))
            .debug_selector(|| "host-tree".into())
            .child(tree_top);
        tree = self.tree_drop_zone(tree, cx);
        for segment in segments {
            tree = match segment {
                RowSegment::Row { index } => tree.child(self.render_row(index, &theme, window, cx)),
                // A spacer stands in for rows exactly: n rows and the n-1 gaps between them.
                RowSegment::Gap { rows } => tree.child(
                    div()
                        .flex_none()
                        .h(px(rows as f32 * TREE_ROW_PITCH - TREE_ROW_GAP)),
                ),
            };
        }
        let tree = tree.children(self.root_drop_row(&theme));
        scroll_content = scroll_content.child(tree);

        let empty = self.catalog.ssh.hosts.is_empty() && self.catalog.profiles.is_empty();
        // Something is listed above the tree: the list is not empty for it.
        let pinned_found = unsaved_found
            || (local_shown
                && self
                    .sessions
                    .by_key
                    .get(LOCAL_ENVIRONMENT_KEY)
                    .is_some_and(|local| !local.rows.is_empty()));
        let said = |text: &'static str| {
            paragraph(text)
                .size(theme.typography.body2.size)
                .line_height(theme.typography.body2.line_height)
                .color(p.text.secondary)
                .center()
        };
        if empty {
            scroll_content = scroll_content.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(12.))
                    .p(px(24.))
                    .child(icon("DnsOutlined", 36., p.text.disabled))
                    .child(said("No saved hosts yet."))
                    .child(
                        Button::new("add-first-host", "Add your first host")
                            .outlined()
                            .start_icon("Add")
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.stop_propagation();
                                cx.emit(SidebarEvent::AddHost { prefill: None })
                            })),
                    )
                    // Where there are no hosts yet: the way to bring them over from
                    // another client.
                    .child(
                        Button::new("import-hosts", "Import hosts…")
                            .tint(muxus_ui::widgets::button::ButtonTint {
                                ink: p.text.secondary,
                                border: None,
                                background: None,
                                hover_border: None,
                                hover_background: None,
                            })
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.stop_propagation();
                                cx.emit(SidebarEvent::Action(SidebarAction::ImportHosts))
                            })),
                    ),
            );
        } else if self.tree.hosts.is_empty()
            && !self.filtering()
            && self.active_only
            && !pinned_found
        {
            scroll_content = scroll_content.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(12.))
                    .p(px(16.))
                    .child(said("Nothing is running."))
                    .child(
                        Button::new("show-every-host", "Show every host")
                            .outlined()
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.toggle_active_only(cx);
                            })),
                    ),
            );
        } else if self.tree.hosts.is_empty() && !pinned_found {
            // Nothing matched is the moment you are most likely to want the host
            // you just typed, so offer to save it rather than only saying no.
            let typed = self.filter.trim().to_string();
            scroll_content = scroll_content.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(12.))
                    .p(px(16.))
                    .child(said("No hosts match."))
                    .child(
                        Button::new("add-typed-host", format!("Add “{typed}”"))
                            .outlined()
                            .start_icon("Add")
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.stop_propagation();
                                cx.emit(SidebarEvent::AddHost {
                                    prefill: Some(typed.clone()),
                                })
                            })),
                    ),
            );
        }

        let scroller = div()
            .id("sidebar-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .on_scroll(cx.listener(|this, _, _, cx| {
                if this.sync_window() {
                    cx.notify();
                }
            }))
            // Rows stop this from reaching the panel, so anything that gets here is
            // empty space: the one place a root-level folder can be asked for.
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    this.menu = Some(SidebarMenu::Panel {
                        position: event.position,
                    });
                    cx.notify();
                }),
            )
            // Where a plain click selects a host, a click beside the rows lets go of
            // it, as in a file manager (rows and buttons keep their clicks).
            .on_click(cx.listener(|this, _, _, cx| {
                if this.open_gesture == SidebarOpenGesture::DoubleClick {
                    this.clear_selection(cx);
                }
            }))
            .child(scroll_content);

        let mut root = div()
            .id("session-sidebar")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(header)
            .child(self.view_bar(&theme, cx))
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(scroller)
                    .child(scrollbar::vertical(&self.scroll, &theme)),
            )
            .children(self.selection_bar(&theme, cx));
        let _ = search_focus;
        if let Some(menu) = self.menu.clone()
            && !self.menu_outside
        {
            root = root.child(self.render_menu(menu, &theme, cx));
        }
        root
    }
}

impl SessionSidebar {
    /// The fixed rows above the tree share the tree rows' exact geometry.
    #[allow(clippy::too_many_arguments)]
    fn fixed_row(
        &self,
        id: &'static str,
        leading: impl IntoElement,
        label: SharedString,
        ink: Option<Hsla>,
        on_click: impl Fn(&muxus_ui::gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
        on_context: Option<ContextHandler>,
        trailing: Option<AnyElement>,
        theme: &Theme,
    ) -> AnyElement {
        let mut row = row_shell(id.into(), 0, None, theme)
            .gap(px(6.))
            .cursor_pointer()
            .child(leading)
            .child(div().flex_1().min_w_0().child(label_text(
                label,
                ink.unwrap_or(theme.palette.sidebar_ink),
                450.,
            )))
            .children(trailing)
            .on_click(move |event, window, cx| {
                cx.stop_propagation();
                on_click(event, window, cx)
            });
        if let Some(handler) = on_context {
            row = row.on_mouse_down(MouseButton::Right, move |event, window, cx| {
                handler(event, window, cx)
            });
        }
        row.into_any_element()
    }

    /// `LocalTerminalRows`: this computer, above the hosts and laid out like one of them.
    /// The row opens a terminal, and beneath it are the shells it can start and what runs
    /// here: its kept sessions and the local tabs of this window.
    fn local_terminal_rows(
        &self,
        launchers: Vec<crate::ui::sidebar_shells::LocalShellEntry>,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let p = theme.palette;
        let sessions = self.sessions.by_key.get(LOCAL_ENVIRONMENT_KEY);
        let kept = sessions.and_then(|sessions| sessions.kept.as_ref());
        let open_tabs = sessions.map_or(0, |sessions| sessions.tab_ids.len());
        let expanded = self.sessions_expanded(LOCAL_ENVIRONMENT_KEY);
        let foldable =
            !launchers.is_empty() || sessions.is_some_and(|sessions| !sessions.rows.is_empty());
        let group: SharedString = "local-terminal-row".into();
        let mut row = row_shell("local-terminal".into(), 0, None, theme)
            .group(group.clone())
            .gap(px(ROW_GAP))
            .cursor_pointer();
        if foldable {
            let entity = cx.entity().downgrade();
            row = row.child(row_chevron(
                "local-terminal-chevron".into(),
                expanded,
                false,
                theme,
                Some(Box::new(move |_, _, cx| {
                    let _ = entity.update(cx, |this, cx| {
                        this.set_sessions_expanded(LOCAL_ENVIRONMENT_KEY, !expanded, cx);
                    });
                })),
            ));
        }
        row = row
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_none()
                    .when(!foldable, |el| el.ml(px(TREE_CHEVRON_SLOT)))
                    .child(icon("Terminal", 16., p.text.secondary)),
            )
            .child(div().flex_1().min_w_0().child(label_text(
                "Local terminal".into(),
                p.sidebar_ink,
                450.,
            )));
        if !expanded
            && let Some(live) = sessions
                .map(|sessions| sessions.live_tabs)
                .filter(|live| *live > 0)
        {
            row = row.child(
                div()
                    .flex_none()
                    .child(row_note(format!("{live} open"), p.text.secondary)),
            );
        }
        if kept.is_some() || open_tabs > 0 {
            row = row.child(self.new_on_row(
                &group,
                "local-terminal-new".into(),
                NewOn::Local,
                kept,
                SidebarEvent::OpenLocalTerminal,
                cx,
            ));
        }
        if open_tabs > 0 {
            let ids = sessions
                .map(|sessions| sessions.tab_ids.clone())
                .unwrap_or_default();
            let entity = cx.entity().downgrade();
            row = row.child(row_action(
                &group,
                "local-terminal-close".into(),
                "Close",
                close_tabs_label(
                    open_tabs,
                    kept.map(|kept| kept_servers_label(Some(&kept.record))),
                ),
                move |_, _, cx| {
                    let ids = ids.clone();
                    let _ = entity.update(cx, |_, cx| {
                        cx.emit(SidebarEvent::Action(SidebarAction::CloseTabs(ids)));
                    });
                },
            ));
        }
        let row = row
            .children(self.environment_mark(LOCAL_ENVIRONMENT_KEY, window, cx))
            .on_click(
                cx.listener(|this, event: &muxus_ui::gpui_kit::ClickEvent, _, cx| {
                    cx.stop_propagation();
                    if click_opens_row(event.click_count() as u32, this.open_gesture) {
                        cx.emit(SidebarEvent::OpenLocalTerminal);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    this.menu = Some(SidebarMenu::LocalShell {
                        position: event.position,
                        profile: None,
                        wsl: false,
                    });
                    cx.stop_propagation();
                    cx.notify();
                }),
            );
        let mut rows = vec![row.into_any_element()];
        if expanded {
            // Saved local shells, then the installed WSL distributions, launched the same way.
            for entry in launchers {
                rows.push(self.local_shell_row(entry, theme, cx));
            }
            rows.extend(self.pinned_session_rows(&self.local_rows, theme, cx));
        }
        rows
    }

    /// The rows beneath a host that is listed outside the tree (`SessionRows`).
    fn pinned_session_rows(
        &self,
        rows: &[VisibleNode],
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        rows.iter()
            .filter_map(|row| {
                let RowNode::Session(node) = &row.node else {
                    return None;
                };
                let shell = row_shell(
                    ElementId::Name(format!("pinned-{}", row.key).into()),
                    row.depth,
                    None,
                    theme,
                );
                Some(self.session_row(row, node, SessionRowPlace::Pinned, shell, theme, cx))
            })
            .collect()
    }

    /// `UnsavedRexHosts`: the hosts kept sessions are listed for that are no hosts of the
    /// sidebar, such as a destination that was only typed. They have no folder to be listed
    /// in, so they get a group of their own above the tree, where each can be saved as a
    /// host and filed like any other.
    fn unsaved_host_rows(&self, theme: &Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = theme.palette;
        let hosts: Vec<(&String, &HostSessions, &KeptListing)> = self
            .sessions
            .unsaved
            .iter()
            .filter_map(|key| {
                let entry = self.sessions.by_key.get(key)?;
                let kept = entry.kept.as_ref()?;
                if self.active_only && !self.sessions.active.contains(key) {
                    return None;
                }
                Some((key, entry, kept))
            })
            .collect();
        if hosts.is_empty() {
            return Vec::new();
        }
        let open = self.sessions_expanded(UNSAVED_KEPT_KEY);
        let chevron = icon("ChevronRight", 16., p.text.disabled).with_transformation(
            Transformation::rotate(radians(if open {
                std::f32::consts::FRAC_PI_2
            } else {
                0.
            })),
        );
        let mut rows = vec![
            row_shell("unsaved-kept-hosts".into(), 0, None, theme)
                .gap(px(4.))
                .cursor_pointer()
                .child(chevron)
                .child(div().flex_1().min_w_0().child(
                    label_text("Session hosts not saved".into(), p.text.secondary, 550.).size(12.),
                ))
                .child(
                    div().flex_none().min_w(px(14.)).flex().justify_end().child(
                        label(hosts.len().to_string())
                            .size(11.)
                            .line_height(16.5)
                            .color(p.text.disabled)
                            .no_truncate(),
                    ),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.set_sessions_expanded(UNSAVED_KEPT_KEY, !open, cx);
                }))
                .into_any_element(),
        ];
        if !open {
            return rows;
        }
        for (key, entry, kept) in hosts {
            let host = &kept.host;
            let foldable = !entry.rows.is_empty();
            let expanded = foldable && self.sessions_expanded(key);
            let open_tabs = entry.tab_ids.len();
            let group: SharedString = format!("unsaved-host-{key}").into();
            // A destination that was only typed is opened as it was typed.
            let target = key.strip_prefix("target:").map(str::to_string);
            let mut row = row_shell(
                ElementId::Name(format!("unsaved-host-{key}").into()),
                0,
                None,
                theme,
            )
            .group(group.clone())
            .gap(px(ROW_GAP))
            .cursor_pointer();
            if foldable {
                let toggle_key = key.clone();
                let entity = cx.entity().downgrade();
                row = row.child(row_chevron(
                    ElementId::Name(format!("unsaved-chevron-{key}").into()),
                    expanded,
                    false,
                    theme,
                    Some(Box::new(move |_, _, cx| {
                        let key = toggle_key.clone();
                        let _ = entity.update(cx, |this, cx| {
                            this.set_sessions_expanded(&key, !expanded, cx);
                        });
                    })),
                ));
            }
            let color = host.color().and_then(try_hex);
            row = row
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .when(!foldable, |el| el.ml(px(TREE_CHEVRON_SLOT)))
                        .child(icon("DnsOutlined", 16., color.unwrap_or(p.text.secondary))),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(host_label(host.label.clone().into(), p.sidebar_ink)),
                );
            if !expanded && entry.live_tabs > 0 {
                row = row.child(div().flex_none().child(row_note(
                    format!("{} open", entry.live_tabs),
                    p.text.secondary,
                )));
            }
            if let Some(target) = target.clone() {
                row = row.child(self.new_on_row(
                    &group,
                    ElementId::Name(format!("unsaved-new-{key}").into()),
                    NewOn::Typed {
                        key: key.clone(),
                        target: target.clone(),
                    },
                    Some(kept),
                    SidebarEvent::Action(SidebarAction::OpenTypedHost {
                        target,
                        new_session: true,
                    }),
                    cx,
                ));
            }
            if open_tabs > 0 {
                let ids = entry.tab_ids.clone();
                let entity = cx.entity().downgrade();
                row = row.child(row_action(
                    &group,
                    ElementId::Name(format!("unsaved-close-{key}").into()),
                    "Close",
                    close_tabs_label(open_tabs, Some(kept_servers_label(Some(&kept.record)))),
                    move |_, _, cx| {
                        let ids = ids.clone();
                        let _ = entity.update(cx, |_, cx| {
                            cx.emit(SidebarEvent::Action(SidebarAction::CloseTabs(ids)));
                        });
                    },
                ));
            }
            if let Some(target) = target.clone() {
                // Save it as a host of the sidebar, so it can go in a folder.
                let entity = cx.entity().downgrade();
                row = row.child(
                    div().flex_none().child(
                        muxus_ui::widgets::link::Link::new(
                            ElementId::Name(format!("unsaved-save-{key}").into()),
                            "Save as host",
                        )
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            let target = target.clone();
                            let _ = entity.update(cx, |_, cx| {
                                cx.emit(SidebarEvent::AddHost {
                                    prefill: Some(target),
                                });
                            });
                        }),
                    ),
                );
            }
            if let Some(target) = target {
                row = row.on_click(cx.listener(
                    move |this, event: &muxus_ui::gpui_kit::ClickEvent, _, cx| {
                        cx.stop_propagation();
                        if !click_opens_row(event.click_count() as u32, this.open_gesture) {
                            return;
                        }
                        cx.emit(SidebarEvent::Action(SidebarAction::OpenTypedHost {
                            target: target.clone(),
                            new_session: false,
                        }));
                    },
                ));
            }
            rows.push(row.into_any_element());
            if expanded {
                let folded_in_search = &self.folded_in_search;
                let expanded_sessions = &self.expanded_sessions;
                let folded = &self.folded_hosts;
                let filtering = self.filtering();
                let is_expanded = |key: &str| {
                    sessions_expanded_in(
                        filtering,
                        folded_in_search,
                        expanded_sessions,
                        folded,
                        key,
                    )
                };
                let beneath =
                    flatten_session_rows(&entry.rows, &is_expanded, SessionRowsAt::depth(1));
                rows.extend(self.pinned_session_rows(&beneath, theme, cx));
            }
        }
        rows
    }

    fn render_row(
        &self,
        index: usize,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let row = &self.rows[index];
        let p = theme.palette;
        // MUI rings a row only for keyboard focus (`.Mui-focusVisible`).
        let focused = self.focused_key.as_deref() == Some(row.key.as_str())
            && self.tree_focus.is_focused(window)
            && window.last_input_was_keyboard();
        let pressed_key = row.key.clone();
        // A flat list draws its hosts without an indent, and what is beneath them one step in.
        let flat = self.flat();
        let (depth, rail_color, rail_level) = match &row.node {
            RowNode::Host { .. } if flat => (0, None, None),
            RowNode::Session(_) => {
                let host_depth = row.host.as_ref().map_or(0, |host| host.depth);
                if flat {
                    (row.depth.saturating_sub(host_depth), None, None)
                } else {
                    // The colour is the folder's: its line runs on past what the host lists.
                    (
                        row.depth,
                        row.rail_color.as_deref(),
                        Some(host_depth.wrapping_sub(1)),
                    )
                }
            }
            _ => (row.depth, row.rail_color.as_deref(), None),
        };
        let mut shell = row_shell_at(
            ElementId::Name(row.key.clone().into()),
            depth,
            rail_color,
            rail_level,
            theme,
        )
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, window, cx| this.focus_row(&pressed_key, window, cx)),
        );
        shell = self.with_drag(shell, index, theme, cx);
        if focused {
            // MUI's focus-visible ring on a ListItemButton is the focus overlay.
            shell = shell.bg(p.action.focus);
        }
        match &row.node {
            RowNode::Host { host, .. } => {
                let key = row.key.clone();
                let selected = self.selection.contains(&key);
                let is_match = self.match_key.as_deref() == Some(key.as_str());
                let color = host
                    .metadata()
                    .and_then(|m| m.color.as_deref())
                    .and_then(try_hex);
                // A distribution has no login: what its row says is whether it runs.
                let wsl = host.wsl_entry();
                let distribution = self.local_shells.listing.distribution_of(host);
                let stopped = self.local_shells.listing.is_stopped(host);
                let wsl_running =
                    distribution.is_some_and(|distribution| distribution.running == Some(true));
                let live = if wsl.is_some() {
                    LiveCounts::default()
                } else {
                    self.live.get(&key).copied().unwrap_or_default()
                };
                let title: SharedString = host.display_name().to_string().into();
                let address = managed_host_address(host);
                let group_name: SharedString = format!("host-row-{key}").into();
                // What runs on the host: the rows listed beneath it.
                let sessions = self.sessions.by_key.get(&key);
                // What a stopped distribution kept is gone: only one that runs says something
                // of its servers.
                let kept = sessions
                    .and_then(|sessions| sessions.kept.as_ref())
                    .filter(|_| !stopped);
                let open_tabs = sessions.map_or(0, |sessions| sessions.tab_ids.len());
                // Folds only what is listed beneath it: a host nothing runs on has no chevron.
                let foldable = row.expanded.is_some();
                let expanded = row.expanded.unwrap_or(false);
                // Said quietly at the row's end: the folder a host of a flat list is in.
                let detail = flat
                    .then(|| {
                        host_folder_label(
                            host,
                            if self.host_view == SidebarHostView::Scope {
                                self.scope_depth
                            } else {
                                0
                            },
                        )
                    })
                    .filter(|detail| !detail.is_empty());
                // An expanded SSH host shows its address in the space left by the name.
                let show_address = expanded
                    && detail.is_none()
                    && title.as_ref() != address
                    && managed_host_kind(host) == HostKind::Ssh;
                let mut icon_box = div()
                    .relative()
                    .flex()
                    .flex_none()
                    // The chevron and the row's gap take the slot a host without one leaves empty.
                    .when(!foldable, |el| el.ml(px(TREE_CHEVRON_SLOT)))
                    .child(
                        // A distribution shows the picture it ships, or a terminal
                        // (`wslHostIcon`).
                        match wsl.and_then(|entry| self.local_shells.icon_of(&entry.name)) {
                            Some(image) => img(image).size(px(16.)).flex_none().into_any_element(),
                            None => muxus_ui::host_icon::host_icon(
                                host.metadata().and_then(|m| m.icon.as_deref()),
                                if wsl.is_some() {
                                    "TerminalOutlined"
                                } else {
                                    host_kind_icon_name(host.kind())
                                },
                                16.,
                                color.unwrap_or(p.text.secondary),
                            )
                            .into_any_element(),
                        },
                    );
                if live.connected > 0 || wsl_running {
                    // 7px dot at right -3 / bottom -2 of the icon, inside a 2px
                    // ring in the sidebar color (MUI's box-shadow ring).
                    icon_box = icon_box.child(
                        div()
                            .absolute()
                            .left(px(10.))
                            .top(px(9.))
                            .size(px(11.))
                            .rounded(px(5.5))
                            .bg(p.sidebar)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(div().size(px(7.)).rounded(px(3.5)).bg(p.success.main)),
                    );
                }
                let mut label_row = div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .min_w_0()
                    .child(host_label(title.clone(), p.sidebar_ink));
                if !expanded && (live.connected > 0 || live.connecting > 0) {
                    label_row = label_row.child(div().flex_none().child(row_note(
                        if live.connected > 0 {
                            format!("{} open", live.connected)
                        } else {
                            "Connecting…".to_string()
                        },
                        p.text.secondary,
                    )));
                }
                let host_for_click = host.clone();
                let host_for_middle = host.clone();
                let host_for_menu = host.clone();
                let host_for_button = host.clone();
                // The row whose open-sessions menu shows is marked like the match.
                let sessions_open = self.sessions_menu_key.as_deref() == Some(key.as_str());
                let mut el = shell
                    .group(group_name.clone())
                    .gap(px(ROW_GAP))
                    .pr(px(TREE_ROW_END - ROW_END_REACH))
                    // A host that can be dragged says so (`cursor: grab`).
                    .cursor(if self.reorder_enabled() {
                        CursorStyle::OpenHand
                    } else {
                        CursorStyle::PointingHand
                    })
                    .when_bg(selected, p.action.selected)
                    .when_bg(is_match || sessions_open, p.action.selected);
                if foldable {
                    let toggle_key = key.clone();
                    let entity = cx.entity().downgrade();
                    el = el.child(row_chevron(
                        ElementId::Name(format!("host-chevron-{key}").into()),
                        expanded,
                        false,
                        theme,
                        Some(Box::new(move |_, _, cx| {
                            let key = toggle_key.clone();
                            let _ = entity.update(cx, |this, cx| {
                                this.set_sessions_expanded(&key, !expanded, cx);
                            });
                        })),
                    ));
                }
                // Beside a detail the name keeps its width: the detail gives way first
                // (`flex: 1 1 auto` against `0 1000000 auto`).
                let name_box = if show_address {
                    div().flex_initial().min_w_0()
                } else if detail.is_some() {
                    div().flex_auto().min_w_0()
                } else {
                    div().flex_1().min_w_0()
                };
                el = el.child(icon_box).child(name_box.child(label_row));
                if let Some(detail) = detail {
                    el = el.child(
                        div()
                            .flex_initial()
                            .flex_shrink(1_000_000.)
                            .min_w_0()
                            .overflow_hidden()
                            .child(row_note(detail, p.text.secondary)),
                    );
                } else if show_address {
                    el = el.child(row_filling_detail(address.clone(), theme));
                }
                if is_match {
                    el = el.child(
                        div()
                            .flex_none()
                            .ui_font(11., 400.)
                            .text_color(p.text.secondary)
                            .child("⏎"),
                    );
                }
                if kept.is_some() || open_tabs > 0 {
                    // The + of a row that something runs on: one more session there.
                    el = el.child(self.new_on_row(
                        &group_name,
                        ElementId::Name(format!("host-new-{key}").into()),
                        NewOn::Host(host.clone()),
                        kept,
                        SidebarEvent::OpenHost {
                            host: host.clone(),
                            new_session: true,
                            repeat: false,
                            anchor: None,
                        },
                        cx,
                    ));
                }
                if open_tabs > 0 {
                    let ids = sessions
                        .map(|sessions| sessions.tab_ids.clone())
                        .unwrap_or_default();
                    let entity = cx.entity().downgrade();
                    el = el.child(row_action(
                        &group_name,
                        ElementId::Name(format!("host-close-{key}").into()),
                        "Close",
                        close_tabs_label(
                            open_tabs,
                            kept.map(|kept| kept_servers_label(Some(&kept.record))),
                        ),
                        move |_, _, cx| {
                            let ids = ids.clone();
                            let _ = entity.update(cx, |_, cx| {
                                cx.emit(SidebarEvent::Action(SidebarAction::CloseTabs(ids)));
                            });
                        },
                    ));
                }
                if let Some(distribution) = distribution {
                    el = el.children(self.wsl_run_action(
                        &group_name,
                        &key,
                        distribution,
                        theme,
                        cx,
                    ));
                }
                let card = hover_card(
                    host,
                    &self.catalog.profiles,
                    self.local_shells.listing.host_state(host),
                );
                // Hover cards open toward the panes, wherever the sidebar docks.
                let placement = if self.on_right {
                    Placement::Left
                } else {
                    Placement::Right
                };
                let row_anchor = if focused {
                    self.focus_anchor.clone()
                } else {
                    AnchorBounds::default()
                };
                let on_right = self.on_right;
                // The sessions menu opens on the same side and the card would cover it.
                let menu_closed = self.menu.is_none() && !sessions_open;
                {
                    let entity = cx.entity().downgrade();
                    let title = title.clone();
                    // Until the row is hovered the options button takes no width (nor the
                    // row's gap), which goes to the name.
                    el = el.child(row_action(
                        &group_name,
                        ElementId::Name(format!("host-menu-{key}").into()),
                        "MoreVert",
                        format!("Options for {title}"),
                        move |event, _, cx| {
                            let host = host_for_button.clone();
                            let position = event.mouse_position().unwrap_or_default();
                            let _ = entity.update(cx, |this, cx| {
                                this.menu = Some(SidebarMenu::Host { host, position });
                                cx.notify();
                            });
                        },
                    ));
                }
                // The buttons unfold ahead of the marks, which stay where the pointer went
                // for them. The mark of the host's own server (Rex) follows them here.
                el.children(
                    (!stopped)
                        .then(|| self.environment_mark(&key, window, cx))
                        .flatten(),
                )
                .child(bounds_probe(&row_anchor))
                // The card would cover an open menu; MUI's modal menu takes
                // the hover away from the row.
                .when(menu_closed, |el| {
                    el.tooltip(Tooltip::filed_card(
                        card.folder,
                        title,
                        card.address,
                        card.details,
                        Some(row_anchor.clone()),
                        placement,
                    ))
                    .tooltip_show_delay(std::time::Duration::from_millis(400))
                })
                .on_click(cx.listener(
                    move |this, event: &muxus_ui::gpui_kit::ClickEvent, _, cx| {
                        cx.stop_propagation();
                        let modifiers = event.modifiers();
                        let clicks = event.click_count() as u32;
                        // The sessions menu opens beside the row, toward the panes
                        // (`anchorOrigin: top/toward`), its top on the row's top.
                        this.click_position = row_anchor
                            .get()
                            .map(|row| sessions_list_position(row, on_right))
                            .or_else(|| event.mouse_position());
                        this.activate_host(
                            host_for_click.clone(),
                            HostActivation {
                                new_session: modifiers.shift,
                                repeat: clicks > 1,
                                clicks: Some(clicks),
                                toggle_selection: modifiers.control || modifiers.platform,
                                extend_selection: modifiers.shift,
                            },
                            cx,
                        );
                    },
                ))
                .on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(move |this, _, _, cx| {
                        this.activate_host(
                            host_for_middle.clone(),
                            HostActivation {
                                new_session: true,
                                ..Default::default()
                            },
                            cx,
                        );
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.menu = Some(SidebarMenu::Host {
                            host: host_for_menu.clone(),
                            position: event.position,
                        });
                        cx.notify();
                    }),
                )
                .into_any_element()
            }
            RowNode::Folder {
                label,
                descendant_host_count,
                ..
            }
            | RowNode::File {
                label,
                descendant_host_count,
                ..
            } => {
                let is_folder = matches!(row.node, RowNode::Folder { .. });
                let key = row.key.clone();
                let expanded = row.expanded.unwrap_or(false);
                // A heading of the flat list rather than a folder: no icon, no actions and
                // a quieter label. It still folds and still counts what is under it.
                let section = is_section_key(&key);
                // An ssh_config file group names its file on hover.
                let file_tooltip = match &row.node {
                    RowNode::File { tooltip, .. } => tooltip.clone(),
                    _ => None,
                };
                // A folder being dropped into shows its chevron open.
                let chevron_open = expanded || self.drag.drop_into_key() == Some(key.as_str());
                let color = if is_folder {
                    self.folders.folder_color(&key).as_deref().and_then(try_hex)
                } else {
                    None
                };
                let icon_id = if is_folder {
                    self.folders.folder_icon(&key).map(str::to_string)
                } else {
                    Some("server".into())
                };
                // The shared sessions link the folder follows: what its tooltip says and
                // whether its last check failed.
                let link = if is_folder {
                    link_for_folder(&key, cx).map(folder_link_tooltip)
                } else {
                    None
                };
                let link_failing = link.as_ref().is_some_and(|(_, failing)| *failing);
                let count = *descendant_host_count;
                let group_name: SharedString = format!("folder-row-{key}").into();
                let chevron = icon("ChevronRight", 16., p.text.disabled).with_transformation(
                    Transformation::rotate(radians(if chevron_open {
                        std::f32::consts::FRAC_PI_2
                    } else {
                        0.
                    })),
                );
                let toggle_key = key.clone();
                let menu_key = key.clone();
                let button_key = key.clone();
                let heading = if section {
                    label_text(label.clone().into(), p.text.secondary, 550.).size(12.)
                } else {
                    label_text(label.clone().into(), p.sidebar_ink, 550.)
                };
                let mut el = shell
                    .group(group_name.clone())
                    .gap(px(4.))
                    .cursor_pointer()
                    .child(chevron)
                    .children((!section).then(|| {
                        icon(
                            folder_icon_name(icon_id.as_deref(), expanded, link.is_some()),
                            16.,
                            color.unwrap_or(p.text.secondary),
                        )
                    }))
                    .child(heading.grow())
                    .children(
                        link_failing.then(|| icon("ErrorOutlineOutlined", 14., p.error.main)),
                    );
                if !section {
                    el = el.child(
                        div()
                            .flex_none()
                            .invisible()
                            .group_hover(group_name.clone(), |s| s.visible())
                            .child(
                                IconButton::new(
                                    ElementId::Name(format!("folder-launch-{key}").into()),
                                    "PlayArrowOutlined",
                                )
                                .icon_size(14.)
                                .padding(1.)
                                .disabled(count == 0)
                                .tooltip(match count {
                                    0 => String::new(),
                                    1 => "Launch 1 host…".to_string(),
                                    _ => format!("Launch all {count} hosts…"),
                                })
                                .on_click(cx.listener({
                                    let key = key.clone();
                                    let label = label.clone();
                                    move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        let hosts = this
                                            .tree
                                            .find_container(&key)
                                            .map(|container| {
                                                muxus_app::hosts::tree::collect_hosts(
                                                    &this.tree, container,
                                                )
                                            })
                                            .unwrap_or_default();
                                        cx.emit(SidebarEvent::Action(SidebarAction::LaunchHosts {
                                            label: label.clone(),
                                            hosts,
                                        }));
                                    }
                                })),
                            ),
                    );
                }
                if is_folder {
                    el = el.child(
                        div()
                            .flex_none()
                            .invisible()
                            .group_hover(group_name, |s| s.visible())
                            .child(
                                IconButton::new(
                                    ElementId::Name(format!("folder-menu-{key}").into()),
                                    "MoreVert",
                                )
                                .icon_size(14.)
                                .padding(1.)
                                .on_click(cx.listener(
                                    move |this, event: &muxus_ui::gpui_kit::ClickEvent, _, cx| {
                                        cx.stop_propagation();
                                        this.menu = Some(SidebarMenu::Folder {
                                            key: button_key.clone(),
                                            position: event.mouse_position().unwrap_or_default(),
                                        });
                                        cx.notify();
                                    },
                                )),
                            ),
                    );
                }
                el = el.child(
                    div().flex_none().min_w(px(14.)).flex().justify_end().child(
                        muxus_ui::label::label(count.to_string())
                            .size(11.)
                            .line_height(16.5)
                            .color(p.text.disabled)
                            .no_truncate(),
                    ),
                );
                let mut el = el.on_click(cx.listener(
                    move |this, event: &muxus_ui::gpui_kit::ClickEvent, _, cx| {
                        cx.stop_propagation();
                        // Where a double-click opens hosts it is a habit, and must not
                        // toggle a folder open and straight back shut.
                        if this.open_gesture == SidebarOpenGesture::DoubleClick
                            && event.click_count() > 1
                        {
                            return;
                        }
                        let expanded = this.is_expanded(&toggle_key);
                        this.set_expanded(&toggle_key, !expanded, cx);
                    },
                ));
                if is_folder {
                    el = el.on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.menu = Some(SidebarMenu::Folder {
                                key: menu_key.clone(),
                                position: event.position,
                            });
                            cx.notify();
                        }),
                    );
                }
                let tooltip = if is_folder {
                    link.map(|(tooltip, _)| tooltip)
                } else {
                    file_tooltip
                };
                if let Some(tooltip) = tooltip {
                    let anchor = AnchorBounds::default();
                    let placement = if self.on_right {
                        Placement::Left
                    } else {
                        Placement::Right
                    };
                    el = el
                        .child(bounds_probe(&anchor))
                        .tooltip(Tooltip::anchored(tooltip, anchor, placement))
                        .tooltip_show_delay(std::time::Duration::from_millis(600));
                }
                el.into_any_element()
            }
            RowNode::Session(node) => {
                self.session_row(row, node, SessionRowPlace::Tree, shell, theme, cx)
            }
        }
    }
}

/// `treeRowSx`: the shared geometry of every tree row (26px, 1px gaps, 6px
/// corners, 8px + 18px-per-level indent, indent guides).
pub(crate) fn row_shell(
    id: ElementId,
    depth: usize,
    rail_color: Option<&str>,
    theme: &Theme,
) -> muxus_ui::gpui_kit::Stateful<muxus_ui::gpui_kit::Div> {
    row_shell_at(id, depth, rail_color, None, theme)
}

/// `row_shell` with the guide that carries the colour named (`railLevel`): a row beneath
/// a host names the level of the host's folder.
pub(crate) fn row_shell_at(
    id: ElementId,
    depth: usize,
    rail_color: Option<&str>,
    rail_level: Option<usize>,
    theme: &Theme,
) -> muxus_ui::gpui_kit::Stateful<muxus_ui::gpui_kit::Div> {
    let p = theme.palette;
    let hover = theme.components.list_hover;
    let mut row = div()
        .id(id)
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .mx(px(6.))
        .h(px(TREE_ROW_HEIGHT))
        .py(px(2.))
        .pr(px(TREE_ROW_END))
        .pl(px(indent_px(depth)))
        .rounded(px(6.))
        .hover(move |s| s.bg(hover));
    for guide in indent_guides(depth, rail_color, rail_level) {
        let color = guide
            .color
            .as_deref()
            .and_then(try_hex)
            .unwrap_or(p.divider);
        row = row.child(
            div()
                .absolute()
                .top(px(0.))
                .bottom(px(0.))
                .left(px(guide.x))
                .w(px(guide.width))
                .bg(color),
        );
    }
    row
}

/// `treeLabelSx`: 13px, weight 450 (folders 550), -0.1px tracking, sidebar ink, one line.
pub(crate) fn label_text(text: SharedString, ink: Hsla, weight: f32) -> Label {
    // Electron draws these rows' text one device pixel below the line
    // model's baseline; the nudge follows it.
    label(text)
        .size(13.)
        .weight(weight)
        .line_height(19.5)
        .tracking(-0.1)
        .color(ink)
        .nudge(0.5)
}

/// A host's name on its row: cut in its middle where it does not fit (`HostName` with
/// `treeLabelSx`).
pub(crate) fn host_label(name: SharedString, ink: Hsla) -> Label {
    muxus_ui::host_name::host_name(name)
        .size(13.)
        .weight(450.)
        .line_height(19.5)
        .tracking(-0.1)
        .color(ink)
        .nudge(0.5)
}

/// What the × of a row says. `kept` names what keeps the host's sessions, where something
/// does (`closeTabsLabel`).
fn close_tabs_label(count: usize, kept: Option<&str>) -> String {
    let tabs = if count == 1 {
        "its tab".to_string()
    } else {
        format!("its {count} tabs")
    };
    match kept {
        Some(kept) => format!("Close {tabs}. {kept} sessions keep running."),
        None => format!("Close {tabs}"),
    }
}

/// Where a host's open sessions are listed: beside its row, toward the panes
/// (`anchorOrigin: top/toward`), its top on the row's top.
pub(crate) fn sessions_list_position(
    row: muxus_ui::gpui_kit::Bounds<Pixels>,
    on_right: bool,
) -> Point<Pixels> {
    if on_right {
        row.origin
    } else {
        muxus_ui::gpui_kit::point(row.right(), row.top())
    }
}

/// What a host's hover card says around its name.
struct HoverCard {
    /// The folder it is filed in, above the name.
    folder: Option<SharedString>,
    /// Its address, where the name is not the address.
    address: Vec<SharedString>,
    /// The reference details, set apart below.
    details: Vec<SharedString>,
}

/// `wsl_state`: whether the distribution a WSL host stands for runs, which is all its
/// card says of it.
fn hover_card(
    host: &ManagedHost,
    saved: &[muxus_app::model::SavedHostProfile],
    wsl_state: Option<String>,
) -> HoverCard {
    let address = managed_host_address(host);
    let path = folder_segments(host.group());
    HoverCard {
        folder: (!path.is_empty()).then(|| path.join(" / ").into()),
        address: if address == host.display_name() {
            Vec::new()
        } else {
            vec![address.into()]
        },
        details: match wsl_state {
            Some(state) => vec![state.into()],
            None => host_detail_lines(host, Some(saved))
                .into_iter()
                .map(Into::into)
                .collect(),
        },
    }
}

/// Put a key into a set or take it out.
fn put(set: &mut BTreeSet<String>, key: &str, present: bool) {
    if present {
        set.insert(key.to_string());
    } else {
        set.remove(key);
    }
}

/// `useSessionFolds`'s rule, over the sets it reads.
fn sessions_expanded_in(
    filtering: bool,
    folded_in_search: &BTreeSet<String>,
    expanded_sessions: &BTreeSet<String>,
    folded: &BTreeSet<String>,
    key: &str,
) -> bool {
    if filtering {
        return !folded_in_search.contains(key);
    }
    if is_session_row_key(key) {
        expanded_sessions.contains(key)
    } else {
        !folded.contains(key)
    }
}

trait WhenBg: Sized {
    fn when_bg(self, condition: bool, color: Hsla) -> Self;
}

impl WhenBg for muxus_ui::gpui_kit::Stateful<muxus_ui::gpui_kit::Div> {
    fn when_bg(self, condition: bool, color: Hsla) -> Self {
        if condition { self.bg(color) } else { self }
    }
}
