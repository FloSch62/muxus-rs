//! The hosts tab as a view: what the window hands it, what it works out of that, and the
//! frame around the list: the bar with the search and the filters, the scrolled list, and
//! the bar of a selection (`components/hosts/HostsViewImpl.tsx` at v0.18.0).
//!
//! It is the sidebar's list with room to spread out: the same hosts, the same clicks, the
//! same menus, and the place to arrange them. The window mounts it in a tab, tells it what
//! changed through the setters, and does what it asks for through [`HostsTabEvent`]:
//! opening hosts, showing menus and dialogs, and writing preferences and the hosts' order
//! are the window's. The decisions are in `model.rs` and the geometry in `layout.rs`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use muxus_core::environments::SessionServer;
use muxus_store::prefs::state::{HostsTabView, NewTerminalKind, SidebarOpenGesture};
use muxus_ui::gpui_kit::base::input::{InputEvent, InputState};
use muxus_ui::gpui_kit::prelude::FluentBuilder;
use muxus_ui::gpui_kit::{
    AnyElement, App, AppContext, Bounds, ClickEvent, Context, ElementId, Entity, EventEmitter,
    FocusHandle, Focusable, Hsla, Image, InteractiveElement, IntoElement, KeyDownEvent,
    ParentElement, Pixels, Point, Render, ScrollHandle, SharedString, StatefulInteractiveElement,
    Styled, Subscription, Window, canvas, div, img, point, px, size,
};
use muxus_ui::host_icon::host_icon;
use muxus_ui::icon::icon;
use muxus_ui::label::label;
use muxus_ui::theme::{ActiveTheme, Theme};
use muxus_ui::widgets::button::{ButtonColor, ButtonTint};
use muxus_ui::widgets::focus::focus_visible;
use muxus_ui::widgets::{AnchorBounds, Button, IconButton, TextField, bounds_probe, scrollbar};
use muxus_ui::zoom::unzoom;

use super::card::{HeldButton, RunItem};
use super::controls::{
    HeadingLook, drop_here, empty_folder_add, heading, kind_filter, layout_toggle,
};
use super::kept::{KeptTab, UnsavedAsk};
use super::layout::{
    EmptyFolder, HostItem, ListLayout, ListShape, PlacedSection, Rect, SectionItems,
    TABLE_ROW_HEIGHT, is_near, lay_out, scroll_to_show,
};
use super::model::{
    Activated, DropGate, EmptyList, HostFilter, HostSelection, KeyPress, ListKey, MenuMoves,
    SearchEnter, SearchMatch, SessionFolds, ShownSection, droppable, empty_list, found_by_sessions,
    is_arranged, kind_counts, list_key, local_shown, menu_moves, ordered_keys, pressed_kind,
    search_enter, search_match, section_rendered, settled_kind, shown_sections, sorted_rows,
    tab_stop,
};
use crate::features::environments::model::{EnvironmentCount, LOCAL_ENVIRONMENT_KEY};
use crate::features::rex::host_mark::HostMarkAsk;
use crate::hosts::managed::{ManagedHost, group_listed_hosts, in_list_order};
use crate::hosts::sections::{
    HostSection, SectionDropPlan, SectionDropTarget, SectionKind, host_sections,
};
use crate::hosts::sidebar_sessions::{
    KeptListing, SessionNode, SidebarSessions, SidebarSessionsInput, SidebarTab, UnlistedKept,
    build_sidebar_sessions,
};
use crate::hosts::table::{
    HOST_KIND_LABELS, HostKind, HostsTableRow, HostsTableSort, hosts_table_row,
};
use crate::hosts::tree::{
    BuildOptions, FileGroups, HostTree, SessionRowsAt, VisibleNode, build_host_tree,
    flatten_session_rows, narrow_folder,
};
use crate::hosts::wsl::WslListing;
use crate::model::Catalog;
use crate::sidebar::folder_icons::folder_icon_name;
use crate::sidebar::folder_prefs::FolderPrefs;
use crate::sidebar::host_drag::HostDragState;
use crate::sidebar::kind_icon::host_kind_icon_name;
use crate::sidebar::live_counts::LiveCounts;
use crate::sidebar::open_host::{ListPosition, OpenGesture};
use crate::sidebar::row_clicks::HostActivation;
use crate::sidebar::session_row_status::TabReports;
use crate::sidebar::tree_dnd::DragSource;
use crate::state::tab_state::Edge;

/// A key as the list and the rows beneath a host read it.
pub(super) fn key_press(event: &KeyDownEvent) -> KeyPress<'_> {
    let keystroke = &event.keystroke;
    let modifiers = keystroke.modifiers;
    KeyPress {
        key: keystroke.key.as_str(),
        command: modifiers.control || modifiers.platform,
        alt: modifiers.alt,
        shift: modifiers.shift,
        in_rows: false,
        on_button: false,
    }
}

/// The list's padding at its sides and beneath it (`px: 2.5, pb: 2.5`).
pub(super) const LIST_PAD: f32 = 20.;

/// Milliseconds since the epoch, for "today" in the last-used column and for how old a
/// listing is.
pub(super) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0)
}

/// What the window knows when it mounts the tab; everything else comes through the setters.
#[derive(Clone, Debug, Default)]
pub struct HostsTabInput {
    /// Both sources of hosts: the SSH config and the saved hosts.
    pub catalog: Catalog,
    /// The folders' styles, their order and the empty ones.
    pub folders: FolderPrefs,
    /// `hostsTabView` of the preferences.
    pub view: HostsTabView,
    /// `hostsTabSort` of the preferences.
    pub sort: HostsTableSort,
    /// `sidebarOpenGesture` of the preferences.
    pub open_gesture: SidebarOpenGesture,
    /// `newTerminals` of the preferences: what the + of a host does.
    pub new_terminals: NewTerminalKind,
}

/// What the window tells the tab of what runs where: its tabs, the one in front, what their
/// programs report, and the sessions the hosts' servers keep. The same the sidebar is told
/// (`useSidebarSessions`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HostsTabFeed {
    /// The window's tabs of hosts and of this computer, in the order the tab numbers follow.
    pub tabs: Vec<SidebarTab>,
    /// The tab in front.
    pub active_id: Option<String>,
    /// What programs report, by tab; empty while the setting hides it.
    pub reports: TabReports,
    /// What a tab shows, by tab, where that is not a terminal (`paneIcon`).
    pub icons: HashMap<String, &'static str>,
    /// The hosts whose kept sessions are listed, in the order they were found.
    pub listings: Vec<KeptListing>,
    /// The rows whose sessions are folded away, kept for every window and every run.
    pub folded: BTreeSet<String>,
    /// What was found on the hosts whose kept sessions are not listed, by key: the + of
    /// such a host offers a first session of it.
    pub unlisted: BTreeMap<String, UnlistedKept>,
}

/// What the tab asks of the window.
#[derive(Clone, Debug)]
pub enum HostsTabEvent {
    /// Open a host as `open_host` decides for `gesture`: go to its tab, list its
    /// sessions, or connect. `anchor` is where the list of its sessions belongs: the
    /// host's card, the name in its row, or the search field (the list then goes under
    /// it); none for the + of a host. After a search opened something, or a session was
    /// chosen from the list, the window calls [`HostsTab::clear_search`]: while the list
    /// asks which session, the search still shows whose they are.
    OpenHost {
        host: ManagedHost,
        gesture: OpenGesture,
        anchor: Option<Bounds<Pixels>>,
        from_search: bool,
    },
    /// One more terminal on this computer; `plain` for an ordinary one whatever new
    /// terminals are set to be.
    OpenLocalTerminal {
        plain: bool,
    },
    /// Enter in the search on what no host is called: connect to it as `[user@]host[:port]`.
    QuickConnect(String),
    /// A click on a row beneath a host (`open_session_row`).
    OpenSession(Arc<SessionNode>),
    /// The × of a row beneath a host: close the tabs that show it (`close_session_row`).
    CloseSession(Arc<SessionNode>),
    /// The × of a host: close every tab of this window open to it.
    CloseTabs(Vec<String>),
    /// What a host lists was folded or unfolded: kept for every window and every run.
    FoldSessions {
        key: String,
        folded: bool,
    },
    /// The + of a host where new terminals are set to be asked for: an ordinary one
    /// (`NEW_PLAIN_SESSION`), or a session of one of `servers`. `host` is absent for
    /// this computer.
    NewSessionMenu {
        host: Option<ManagedHost>,
        position: Point<Pixels>,
        servers: Vec<SessionServer>,
    },
    /// The menu of a host. `selection` holds the selected hosts in the order they are
    /// listed when the host is one of several selected, and is empty otherwise; `moves`
    /// is what "Move up" and "Move down" write.
    HostMenu {
        host: ManagedHost,
        position: Point<Pixels>,
        selection: Vec<ManagedHost>,
        moves: MenuMoves,
    },
    /// The menu of a folder's heading. While the list is narrowed, `hosts` are the hosts
    /// of the folder the search and the kinds leave, which the menu then acts on.
    FolderMenu {
        key: String,
        position: Point<Pixels>,
        hosts: Option<Vec<ManagedHost>>,
        reorder_enabled: bool,
    },
    /// The menu of this computer's card.
    LocalMenu {
        position: Point<Pixels>,
    },
    /// The menu of a row beneath a host.
    SessionMenu {
        node: Arc<SessionNode>,
        position: Point<Pixels>,
    },
    /// The editor for a new host: with what was typed into the search, or in a folder.
    AddHost {
        prefill: Option<String>,
        group: Option<String>,
    },
    EditHosts(Vec<ManagedHost>),
    /// "Move to folder…" of the selection.
    MoveHosts(Vec<ManagedHost>),
    DeleteHosts(Vec<ManagedHost>),
    RunScript {
        hosts: Vec<ManagedHost>,
        what: String,
    },
    /// "Import hosts…", where nothing is saved yet.
    ImportHosts,
    /// Write `hostsTabView`.
    SetView(HostsTabView),
    /// Write `hostsTabSort`.
    SetSort(HostsTableSort),
    /// Hosts were dropped among the hosts of a section: file them and write their order
    /// (`dropHosts(plan.hostKeys, plan.path, plan.order)`).
    DropHosts(SectionDropPlan),
    /// A drag of hosts started here: what every other place that takes hosts needs to know
    /// of it (`useHostDragStore`).
    DragStarted(DragSource),
    /// The drag that started here is over, wherever it ended.
    DragEnded,
    /// The mark of what a host runs was clicked: show the containers and VMs of that host.
    Environments(String),
    /// The mark of the servers that keep a host's sessions was clicked: stop connecting,
    /// start its Rex server, or connect for its sessions. `key` is the key of its record.
    KeptMark {
        key: String,
        ask: HostMarkAsk,
    },
    /// What a host with kept sessions that is no saved host asks; `key` is the key of its
    /// record.
    UnsavedHost {
        key: String,
        ask: UnsavedAsk,
    },
    /// The row of a session was picked up (`onDragStart` of `SessionRow.tsx`): the window
    /// hears of it for where else than among its neighbours it may land, a pane or a row
    /// of tabs, and for the other lists of sessions it shows.
    SessionDragStarted(Arc<SessionNode>),
    /// A session was dragged to another place among the sessions of its host
    /// (`placeSession`): before or after `target`.
    PlaceSession {
        host: String,
        session: String,
        target: String,
        edge: Edge,
    },
}

/// The hosts tab.
pub struct HostsTab {
    pub(super) catalog: Catalog,
    /// What is known of the WSL distributions: they are hosts of the list like the saved
    /// ones.
    pub(super) wsl: WslListing,
    /// The picture each distribution ships, by its name.
    wsl_icons: HashMap<String, Arc<Image>>,
    pub(super) folders: FolderPrefs,
    pub(super) feed: HostsTabFeed,
    pub(super) live: BTreeMap<String, LiveCounts>,
    pub(super) mode: HostsTabView,
    pub(super) sort: HostsTableSort,
    pub(super) open_gesture: SidebarOpenGesture,
    pub(super) new_terminals: NewTerminalKind,
    config_ready: bool,
    saved_ready: bool,
    writing: bool,
    visible: bool,
    /// "Today" in the last-used column is settled once per look at the tab.
    pub(super) now: i64,
    marks: HashMap<String, Vec<EnvironmentCount>>,
    marks_open: Option<String>,
    /// The hosts in the air, wherever they were picked up.
    pub(super) drag: HostDragState,
    /// The drag started on a host of this tab.
    pub(super) drag_from_here: bool,

    search: Entity<InputState>,
    search_anchor: AnchorBounds,
    pub(super) query: String,
    pub(super) kind: Option<HostKind>,
    pub(super) selection: HostSelection,
    pub(super) focused_key: Option<String>,
    folds: SessionFolds,
    pub(super) list_focus: FocusHandle,
    /// The button of a host's line that was pressed last, which has the keys until they go
    /// elsewhere (`card.rs`).
    pub(super) held_button: Option<HeldButton>,
    pub(super) scroll: ScrollHandle,
    /// The control of the bar or the column of the table the pointer is over.
    pub(super) hot: Option<SharedString>,
    pub(super) drop_target: Option<SectionDropTarget>,
    pub(super) indicator: Option<Rect>,

    /// The whole tree, never filtered: a drag has to know every host of a folder to settle
    /// the order of the ones that stay.
    pub(super) tree: HostTree,
    pub(super) sections: Vec<HostSection>,
    all_hosts: Vec<ManagedHost>,
    pub(super) host_by_key: HashMap<String, ManagedHost>,
    pub(super) sessions: SidebarSessions,
    filter: HostFilter,
    kind_counts: Vec<(HostKind, usize)>,
    shown: Vec<ShownSection>,
    pub(super) table_rows: HashMap<String, HostsTableRow>,
    sorted: Vec<HostsTableRow>,
    pub(super) ordered: Vec<String>,
    /// What each host lists beneath itself, as it shows.
    pub(super) running: HashMap<String, Vec<VisibleNode>>,
    search_match: SearchMatch,
    pub(super) layout: ListLayout,
    /// The width and the drag the layout was worked out for; none once it is stale.
    laid_out: Option<(f32, bool)>,
    /// What is kept for the hosts that keep sessions: a session in the air, and the clock
    /// of what their lines say.
    pub(super) kept: KeptTab,
    /// The tab stops of the controls above the hosts and of the "Add host…" of an empty
    /// folder (`HostListControls.tsx`: each a `ButtonBase`).
    pub(super) stops: muxus_ui::widgets::focus::KeptStops,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<HostsTabEvent> for HostsTab {}

impl Focusable for HostsTab {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.list_focus.clone()
    }
}

impl HostsTab {
    pub fn new(input: HostsTabInput, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search or user@host ⏎"));
        let subscription = cx.subscribe_in(&search, window, Self::on_search_event);
        let mut tab = Self {
            catalog: input.catalog,
            wsl: WslListing::default(),
            wsl_icons: HashMap::new(),
            folders: input.folders,
            feed: HostsTabFeed::default(),
            live: BTreeMap::new(),
            mode: input.view,
            sort: input.sort,
            open_gesture: input.open_gesture,
            new_terminals: input.new_terminals,
            config_ready: true,
            saved_ready: true,
            writing: false,
            visible: true,
            now: now_ms(),
            marks: HashMap::new(),
            marks_open: None,
            drag: HostDragState::default(),
            drag_from_here: false,
            search,
            search_anchor: AnchorBounds::default(),
            query: String::new(),
            kind: None,
            selection: HostSelection::default(),
            focused_key: None,
            folds: SessionFolds::default(),
            list_focus: cx.focus_handle(),
            held_button: None,
            scroll: ScrollHandle::new(),
            hot: None,
            drop_target: None,
            indicator: None,
            tree: HostTree::default(),
            sections: Vec::new(),
            all_hosts: Vec::new(),
            host_by_key: HashMap::new(),
            sessions: SidebarSessions::default(),
            filter: HostFilter::default(),
            kind_counts: Vec::new(),
            shown: Vec::new(),
            table_rows: HashMap::new(),
            sorted: Vec::new(),
            ordered: Vec::new(),
            running: HashMap::new(),
            search_match: SearchMatch {
                best: None,
                dials: true,
            },
            layout: ListLayout::default(),
            laid_out: None,
            kept: KeptTab::default(),
            stops: muxus_ui::widgets::focus::KeptStops::default(),
            _subscriptions: vec![subscription],
        };
        tab.rebuild();
        tab
    }

    /// Replace the hosts (the backend reloaded them).
    pub fn set_catalog(&mut self, catalog: Catalog, cx: &mut Context<Self>) {
        if self.catalog != catalog {
            self.catalog = catalog;
            self.rebuild();
            cx.notify();
        }
    }

    /// The WSL distributions as they were last read, the rows that stand for them and
    /// their pictures.
    pub fn set_wsl(
        &mut self,
        listing: &WslListing,
        icons: &HashMap<String, Arc<Image>>,
        cx: &mut Context<Self>,
    ) {
        if &self.wsl != listing {
            self.wsl = listing.clone();
            self.wsl_icons = icons.clone();
            self.rebuild();
            cx.notify();
        }
    }

    /// What a host shows as its icon at `size`: the one chosen for it, that of its kind,
    /// or for a WSL distribution the picture it ships, else a terminal (`managedHostIcon`).
    pub(super) fn host_glyph(&self, host: &ManagedHost, size: f32, color: Hsla) -> AnyElement {
        let Some(entry) = host.wsl_entry() else {
            return host_icon(
                host.metadata()
                    .and_then(|metadata| metadata.icon.as_deref()),
                host_kind_icon_name(host.kind()),
                size,
                color,
            )
            .into_any_element();
        };
        let wanted = entry.name.to_lowercase();
        match self
            .wsl_icons
            .iter()
            .find(|(name, _)| name.to_lowercase() == wanted)
        {
            Some((_, image)) => img(image.clone())
                .size(px(size))
                .flex_none()
                .into_any_element(),
            None => icon("TerminalOutlined", size, color).into_any_element(),
        }
    }

    /// The folders' styles, their order and the empty ones changed.
    pub fn set_folders(&mut self, folders: FolderPrefs, cx: &mut Context<Self>) {
        if self.folders != folders {
            self.folders = folders;
            self.rebuild();
            cx.notify();
        }
    }

    /// What runs where changed. Behind another tab the list keeps what it had.
    pub fn set_feed(&mut self, feed: HostsTabFeed, cx: &mut Context<Self>) {
        if self.feed != feed {
            self.folds.folded_hosts = feed.folded.clone();
            self.feed = feed;
            self.rebuild();
            self.tick_ages(cx);
            cx.notify();
        }
    }

    /// How many tabs are open to each host, connected and on their way
    /// (`live_host_counts`).
    pub fn set_live(&mut self, live: BTreeMap<String, LiveCounts>, cx: &mut Context<Self>) {
        if self.live != live {
            self.live = live;
            cx.notify();
        }
    }

    /// `hostsTabView` and `hostsTabSort` as the preferences have them now.
    pub fn set_layout(&mut self, view: HostsTabView, sort: HostsTableSort, cx: &mut Context<Self>) {
        if self.mode != view || self.sort != sort {
            self.mode = view;
            self.sort = sort;
            self.rebuild();
            cx.notify();
        }
    }

    pub fn set_open_gesture(&mut self, gesture: SidebarOpenGesture, cx: &mut Context<Self>) {
        if self.open_gesture != gesture {
            self.open_gesture = gesture;
            cx.notify();
        }
    }

    pub fn set_new_terminals(&mut self, kind: NewTerminalKind, cx: &mut Context<Self>) {
        if self.new_terminals != kind {
            self.new_terminals = kind;
            cx.notify();
        }
    }

    /// Whether the SSH config and the saved hosts have been read: until both are, a drop
    /// cannot say where a host should go.
    pub fn set_ready(&mut self, config_ready: bool, saved_ready: bool, cx: &mut Context<Self>) {
        if (self.config_ready, self.saved_ready) != (config_ready, saved_ready) {
            self.config_ready = config_ready;
            self.saved_ready = saved_ready;
            cx.notify();
        }
    }

    /// A change to the hosts is being written (`mutating`): nothing is dropped meanwhile.
    pub fn set_writing(&mut self, writing: bool, cx: &mut Context<Self>) {
        if self.writing != writing {
            self.writing = writing;
            cx.notify();
        }
    }

    /// The tab came to the front or went behind another. "Today" in the last-used column
    /// is settled once per look at the tab, and what runs on the hosts is read again.
    pub fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.visible != visible {
            self.visible = visible;
            if visible {
                self.now = now_ms();
                self.rebuild();
            }
            cx.notify();
        }
    }

    /// What each host runs, and the host the containers and VMs panel shows.
    pub fn set_environment_marks(
        &mut self,
        marks: HashMap<String, Vec<EnvironmentCount>>,
        open: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.marks != marks || self.marks_open != open {
            self.marks = marks;
            self.marks_open = open;
            cx.notify();
        }
    }

    /// The hosts in the air as the window knows them: a drag that started in the sidebar
    /// lands here too, and over the canvas the tab shows no place of its own.
    pub fn set_host_drag(&mut self, drag: HostDragState, cx: &mut Context<Self>) {
        if self.drag != drag {
            self.drag = drag;
            if self.drag.source.is_none() {
                self.drag_from_here = false;
            }
            if self.drag.source.is_none() || self.drag.over_canvas {
                self.clear_drop_target();
            }
            cx.notify();
        }
    }

    /// Empty the search, once what it found was opened or chosen.
    pub fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_query("", window, cx);
    }

    /// Whether the search field has the keys (shortcuts stay out of text fields).
    pub fn search_focused(&self, window: &Window, cx: &App) -> bool {
        self.search.read(cx).focus_handle(cx).is_focused(window)
    }

    /// Put the keys into the search field.
    pub fn focus_search(&self, window: &mut Window, cx: &mut App) {
        let focus = self.search.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    }

    /// Everything the tab lists beneath its hosts: what the menu of a row needs to say
    /// whether the row can move (`can_move_session_row`) and where to (`move_session_row`).
    pub fn sessions(&self) -> &SidebarSessions {
        &self.sessions
    }

    /// The selected hosts, in no particular order (`selectedHosts`).
    pub fn selected_hosts(&self) -> Vec<ManagedHost> {
        self.hosts_of(self.selection.keys.iter())
    }

    /// Let go of every selected host.
    pub fn clear_selection(&mut self, cx: &mut Context<Self>) {
        if !self.selection.keys.is_empty() || self.selection.anchor.is_some() {
            self.selection.clear();
            cx.notify();
        }
    }

    pub(super) fn hosts_of<'a>(
        &self,
        keys: impl IntoIterator<Item = &'a String>,
    ) -> Vec<ManagedHost> {
        keys.into_iter()
            .filter_map(|key| self.host_by_key.get(key).cloned())
            .collect()
    }

    fn needle(&self) -> String {
        self.query.trim().to_lowercase()
    }

    pub(super) fn cards(&self) -> bool {
        self.mode == HostsTabView::Cards
    }

    /// Cards always follow the folders; the table does until a column is picked.
    pub(super) fn arranged(&self) -> bool {
        is_arranged(self.mode, self.sort)
    }

    /// Only the hosts' own order, whole, can take a drop that says where to go.
    pub(super) fn droppable(&self) -> bool {
        droppable(DropGate {
            config_ready: self.config_ready,
            saved_ready: self.saved_ready,
            filtering: self.filter.filtering(),
            arranged: self.arranged(),
            mutating: self.writing,
        })
    }

    /// Something that could be dropped here is in the air, from here or from the sidebar.
    pub(super) fn dragging_here(&self) -> bool {
        matches!(self.drag.source, Some(DragSource::Host { .. })) && self.droppable()
    }

    fn local_rows(&self) -> usize {
        self.sessions
            .by_key
            .get(LOCAL_ENVIRONMENT_KEY)
            .map_or(0, |entry| entry.rows.len())
    }

    fn local_shown(&self) -> bool {
        local_shown(self.kind, &self.needle(), self.local_rows())
    }

    /// Work out everything the list shows from what the window handed over.
    pub(super) fn rebuild(&mut self) {
        let ssh = &self.catalog.ssh;
        let profiles = &self.catalog.profiles;
        let needle = self.needle();
        let wsl = &self.wsl.hosts;
        let groups = group_listed_hosts(&ssh.hosts, profiles, &ssh.files, Some(&ssh.path), "", wsl);
        let folders = &self.folders;
        let order = |key: &str| folders.folder_order(key);
        self.tree = build_host_tree(
            &groups,
            &BuildOptions {
                known_folders: &folders.empty_folders,
                folder_order: Some(&order),
                file_groups: FileGroups::Merged,
            },
        );
        self.sections = host_sections(&self.tree);
        self.all_hosts = groups.into_iter().flat_map(|group| group.hosts).collect();
        self.host_by_key = self
            .all_hosts
            .iter()
            .map(|host| (host.key(), host.clone()))
            .collect();

        let matching: Option<HashSet<String>> = (!needle.is_empty()).then(|| {
            group_listed_hosts(
                &ssh.hosts,
                profiles,
                &ssh.files,
                Some(&ssh.path),
                &needle,
                wsl,
            )
            .into_iter()
            .flat_map(|group| group.hosts)
            .map(|host| host.key())
            .collect()
        });
        // What runs on the hosts. Behind another tab the list keeps what it had.
        if self.visible {
            let host_keys: HashSet<String> = self
                .all_hosts
                .iter()
                .filter(|host| host.is_saved())
                .map(ManagedHost::key)
                .collect();
            // What runs in a distribution that has a row is listed beneath that row.
            let wsl_keys = self.wsl.keys();
            self.sessions = build_sidebar_sessions(SidebarSessionsInput {
                listings: &self.feed.listings,
                host_keys: &host_keys,
                wsl_keys: Some(&wsl_keys),
                tabs: &self.feed.tabs,
                active_id: self.feed.active_id.as_deref(),
                needle: &needle,
                host_matches: matching.as_ref(),
            });
        }

        self.kind_counts = kind_counts(&self.all_hosts);
        self.kind = settled_kind(self.kind, &self.kind_counts);
        self.filter = HostFilter {
            kind: self.kind,
            // A search also finds a host by what runs on it, which is then all it lists.
            found_by_sessions: matching.as_ref().map(|_| found_by_sessions(&self.sessions)),
            matching,
        };
        let arranged = self.arranged();
        self.shown = shown_sections(&self.sections, &self.filter);
        self.table_rows = if self.cards() {
            HashMap::new()
        } else {
            self.all_hosts
                .iter()
                .map(|host| (host.key(), hosts_table_row(host, Some(profiles))))
                .collect()
        };
        self.sorted = sorted_rows(&self.all_hosts, profiles, &self.filter, self.sort, arranged);
        self.ordered = ordered_keys(arranged, &self.shown, &self.sorted);
        // A deleted host simply drops out of the selection.
        let listed = &self.host_by_key;
        self.selection.retain(|key| listed.contains_key(key));

        // What a host lists beneath itself. The tab has the room to show it all, so only a
        // session with several terminals folds.
        let searching = !needle.is_empty();
        let folds = &self.folds;
        let expanded = |key: &str| folds.is_expanded(searching, key);
        self.running = self
            .sessions
            .by_key
            .iter()
            .map(|(key, entry)| {
                (
                    key.clone(),
                    flatten_session_rows(&entry.rows, &expanded, SessionRowsAt::depth(0)),
                )
            })
            .collect();
        self.forget_session_rows_gone();
        self.search_match = search_match(&self.all_hosts, self.kind, &self.query);
        self.laid_out = None;
    }

    /// What the list holds, in the order it is drawn.
    fn list_shape(&self, width: f32, dragging: bool) -> ListShape {
        let rows_of = |key: &str| self.running.get(key).map_or(0, Vec::len);
        let filtering = self.filter.filtering();
        let rendered: Vec<&ShownSection> = if self.arranged() {
            self.shown
                .iter()
                .filter(|shown| section_rendered(shown, filtering, dragging))
                .collect()
        } else {
            Vec::new()
        };
        let items = |shown: &&ShownSection| SectionItems {
            key: shown.section.key.clone(),
            headless: shown.section.headless,
            hosts: shown
                .hosts
                .iter()
                .map(|host| {
                    let key = host.key();
                    HostItem {
                        rows: rows_of(&key),
                        key,
                    }
                })
                .collect(),
        };
        ListShape {
            cards: self.cards(),
            width,
            local_rows: self.local_shown().then(|| rows_of(LOCAL_ENVIRONMENT_KEY)),
            // The hosts in no folder follow this computer directly: only a folder is a heading.
            sections: rendered
                .iter()
                .filter(|shown| shown.section.headless)
                .chain(rendered.iter().filter(|shown| !shown.section.headless))
                .map(items)
                .collect(),
            unsaved: self
                .unsaved_keys()
                .into_iter()
                .map(|key| HostItem {
                    key: key.clone(),
                    rows: rows_of(key),
                })
                .collect(),
            unsaved_heading: self.arranged(),
            sorted: self
                .sorted
                .iter()
                .map(|row| HostItem {
                    key: row.key.clone(),
                    rows: rows_of(&row.key),
                })
                .collect(),
            dragging,
        }
    }

    /// The boxes of the list for the width it has now.
    fn ensure_layout(&mut self, width: f32, dragging: bool) {
        if self.laid_out != Some((width, dragging)) {
            self.layout = lay_out(&self.list_shape(width, dragging));
            self.laid_out = Some((width, dragging));
        }
    }

    /// How far the list is scrolled, across and down.
    pub(super) fn scrolled(&self) -> (f32, f32) {
        let offset = self.scroll.offset();
        ((-unzoom(offset.x)).max(0.), (-unzoom(offset.y)).max(0.))
    }

    /// Where a box of the list is in the window.
    pub(super) fn in_window(&self, rect: &Rect) -> Bounds<Pixels> {
        let origin = self.scroll.bounds().origin + self.scroll.offset();
        Bounds {
            origin: point(origin.x + px(LIST_PAD + rect.left), origin.y + px(rect.top)),
            size: size(px(rect.width), px(rect.height)),
        }
    }

    /// A point of the window in the list's own coordinates.
    pub(super) fn in_list(&self, position: Point<Pixels>) -> (f32, f32) {
        let origin = self.scroll.bounds().origin + self.scroll.offset();
        (
            unzoom(position.x - origin.x) - LIST_PAD,
            unzoom(position.y - origin.y),
        )
    }

    /// The roving tab stop of the list.
    fn tab_stop(&self) -> Option<String> {
        tab_stop(self.focused_key.as_deref(), &self.ordered).map(str::to_string)
    }

    /// Give the keys to a host of the list, scrolling just enough to show it.
    fn focus_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.focused_key = Some(key.to_string());
        window.focus(&self.list_focus, cx);
        if let Some(host) = self.layout.host(key) {
            let (_, scrolled) = self.scrolled();
            let viewport = unzoom(self.scroll.bounds().size.height);
            // The table's header stays at the top and covers what is scrolled beneath it.
            let covered = if self.cards() { 0. } else { TABLE_ROW_HEIGHT };
            if let Some(top) = scroll_to_show(&host.rect, scrolled, viewport, covered) {
                self.scroll
                    .set_offset(point(self.scroll.offset().x, px(-top)));
            }
        }
        cx.notify();
    }

    /// A press on a host: the keys of the list carry on from it.
    pub(super) fn press_host(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.focused_key = Some(key.to_string());
        window.focus(&self.list_focus, cx);
        cx.notify();
    }

    /// The sidebar's click rules: Ctrl/Cmd-click toggles, Shift-click selects a range, and
    /// a plain click connects, or selects where hosts open on a double-click
    /// (`activate`). `position` is where a row of the table was clicked, for the list
    /// of its sessions.
    pub(super) fn activate(
        &mut self,
        key: &str,
        gesture: HostActivation,
        position: Option<ListPosition>,
        anchored: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(host) = self.host_by_key.get(key).cloned() else {
            return;
        };
        match self
            .selection
            .activate(key, gesture, self.open_gesture, &self.ordered)
        {
            Activated::Selected => cx.notify(),
            Activated::Open { repeat } => cx.emit(HostsTabEvent::OpenHost {
                host,
                gesture: OpenGesture {
                    new_session: gesture.new_session,
                    repeat,
                    plain: false,
                    position,
                },
                anchor: anchored.then(|| self.host_anchor(key)).flatten(),
                from_search: false,
            }),
            Activated::Nothing => {}
        }
    }

    /// Where the list of a host's sessions belongs: at its card, or at the name in its row.
    fn host_anchor(&self, key: &str) -> Option<Bounds<Pixels>> {
        let rect = self.layout.host(key)?.rect;
        Some(self.in_window(&super::table::name_box(&self.layout, rect)))
    }

    /// The menu of a host, at the pointer or at its button.
    pub(super) fn open_host_menu(
        &mut self,
        key: &str,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(host) = self.host_by_key.get(key).cloned() else {
            // What is listed like a host without being a saved one has a menu of its own.
            self.run_item_menu(key, position, cx);
            return;
        };
        let selected = self.selected_hosts();
        let selection = if selected.len() > 1 && self.selection.keys.contains(key) {
            in_list_order(&selected, &self.hosts_of(self.ordered.iter()))
        } else {
            Vec::new()
        };
        cx.emit(HostsTabEvent::HostMenu {
            host,
            position,
            selection,
            moves: menu_moves(&self.sections, key, self.droppable()),
        });
    }

    /// The menu of a folder's heading. As in the sidebar, it acts on the hosts a search
    /// leaves of the folder (`openSectionMenu`).
    fn open_section_menu(&mut self, key: &str, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(&folder) = self.tree.folders_by_key.get(key) else {
            return;
        };
        let filter = &self.filter;
        let hosts = filter
            .filtering()
            .then(|| narrow_folder(&self.tree, folder, &|host| filter.shows(host)));
        cx.emit(HostsTabEvent::FolderMenu {
            key: key.to_string(),
            position,
            hosts,
            reorder_enabled: self.droppable(),
        });
    }

    /// Fold or unfold what a row lists beneath itself.
    pub(super) fn set_sessions_expanded(
        &mut self,
        key: &str,
        expanded: bool,
        cx: &mut Context<Self>,
    ) {
        let searching = !self.needle().is_empty();
        if let Some((key, folded)) = self.folds.set_expanded(searching, key, expanded) {
            cx.emit(HostsTabEvent::FoldSessions { key, folded });
        }
        self.rebuild();
        cx.notify();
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
                if text != self.query {
                    self.query_changed(text);
                    cx.notify();
                }
            }
            InputEvent::PressEnter { shift, .. } => self.on_search_enter(*shift, window, cx),
            _ => {}
        }
    }

    fn query_changed(&mut self, text: String) {
        let before = self.needle();
        self.query = text;
        if self.needle() != before {
            // The folds made under one search do not carry over to the next.
            self.folds.narrowed();
        }
        self.rebuild();
    }

    fn set_query(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |state, cx| {
            state.set_value(text.to_string(), window, cx)
        });
        if self.query != text {
            self.query_changed(text.to_string());
        }
        cx.notify();
    }

    /// Enter in the search: the best match, else what was typed as an address
    /// (`onSearchEnter`). With Shift, another session.
    fn on_search_enter(&mut self, new_session: bool, window: &mut Window, cx: &mut Context<Self>) {
        match search_enter(&self.search_match, &self.query) {
            // While the list asks which session, the search still shows whose they are:
            // the window empties it once something opened.
            SearchEnter::Open(host) => cx.emit(HostsTabEvent::OpenHost {
                host,
                gesture: OpenGesture {
                    new_session,
                    ..OpenGesture::default()
                },
                anchor: self.search_anchor.get(),
                from_search: true,
            }),
            SearchEnter::Dial(target) => {
                cx.emit(HostsTabEvent::QuickConnect(target));
                self.set_query("", window, cx);
            }
            SearchEnter::Nothing => {}
        }
    }

    /// The keys of the list (`onListKeyDown`).
    fn on_list_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // A button of a line that was pressed has the keys: of a saved host, or of what is
        // listed like one, which the list leaves alone as it does the rows beneath a host.
        let on_button = self.keys_on_button(window);
        let press = KeyPress {
            in_rows: self.keys_in_session_rows(window, cx)
                || self.keys_on_run_line(window, cx)
                || on_button == Some(false),
            on_button: on_button == Some(true),
            ..key_press(event)
        };
        let layout = &self.layout;
        let pressed = list_key(
            press,
            &self.ordered,
            &self.selection,
            self.focused_key.as_deref(),
            &|key| layout.card_bounds(key),
            self.mode,
        );
        match pressed {
            ListKey::SelectAll => self.selection.select_all(&self.ordered),
            ListKey::ClearSelection => self.selection.clear(),
            ListKey::Delete(keys) => {
                let hosts = self.hosts_of(keys.iter());
                if hosts.is_empty() {
                    return;
                }
                cx.emit(HostsTabEvent::DeleteHosts(hosts));
            }
            ListKey::Move { to, extend } => {
                if extend && let Some(stop) = self.tab_stop() {
                    self.selection.extend_to(&stop, &to, &self.ordered);
                }
                self.focus_key(&to, window, cx);
            }
            ListKey::Activate { key, gesture } => {
                self.focused_key = Some(key.clone());
                self.activate(&key, gesture, None, true, cx);
            }
            ListKey::Pass => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// What the pointer rests on, for the controls whose ink follows it.
    pub(super) fn track_hover(
        &self,
        id: &SharedString,
        cx: &mut Context<Self>,
    ) -> impl Fn(&bool, &mut Window, &mut App) + 'static {
        let id = id.clone();
        cx.listener(move |this, hovered: &bool, _, cx| {
            if *hovered {
                this.hot = Some(id.clone());
            } else if this.hot.as_ref() == Some(&id) {
                this.hot = None;
            }
            cx.notify();
        })
    }

    pub(super) fn is_hot(&self, id: &SharedString) -> bool {
        self.hot.as_ref() == Some(id)
    }

    /// The mark at the end of a host's line (`EnvironmentBadges`); clicking it opens the
    /// containers and VMs of that host.
    pub(super) fn environment_mark(
        &self,
        key: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let badges = self.marks.get(key)?;
        let open = self.marks_open.as_deref() == Some(key);
        let request = key.to_string();
        let entity = cx.entity().downgrade();
        crate::features::environments::sidebar_mark(
            key,
            badges,
            open,
            move |_, _, cx| {
                cx.stop_propagation();
                let request = request.clone();
                let _ = entity.update(cx, |_, cx| cx.emit(HostsTabEvent::Environments(request)));
            },
            window,
            cx,
        )
    }

    /// The search, the kinds, the layout and the way to add a host.
    fn control_bar(&self, theme: &Theme, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let p = theme.palette;
        let mut field = TextField::new("hosts-tab-search", &self.search)
            .start_icon("Search")
            .full_width();
        if !self.query.is_empty() {
            // Escape does this from the keyboard, and Enter here would also connect.
            field = field.end(
                IconButton::new("hosts-tab-search-clear", "Clear")
                    .icon_size(15.)
                    .edge_end()
                    .skip_tab()
                    .tooltip("Clear search")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.set_query("", window, cx);
                        this.focus_search(window, cx);
                    })),
            );
        }
        let search = div()
            .relative()
            .flex_grow(1.)
            .flex_shrink(1.)
            .flex_basis(px(240.))
            .max_w(px(360.))
            .min_w_0()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "escape" if !this.query.is_empty() => {
                        cx.stop_propagation();
                        this.set_query("", window, cx);
                    }
                    "down" => {
                        // Hand off to the list rather than moving the text cursor.
                        cx.stop_propagation();
                        let best = this.search_match.best.as_ref().map(ManagedHost::key);
                        let to = best
                            .filter(|key| this.ordered.contains(key))
                            .or_else(|| this.ordered.first().cloned());
                        if let Some(to) = to {
                            this.focus_key(&to, window, cx);
                        }
                    }
                    _ => {}
                }
            }))
            .child(field)
            .child(bounds_probe(&self.search_anchor));

        let mut kinds = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .min_w_0();
        let total = self.all_hosts.len();
        let mut filters = vec![(None, "All", total)];
        for (kind, text) in HOST_KIND_LABELS {
            if let Some((_, count)) = self
                .kind_counts
                .iter()
                .find(|(counted, _)| *counted == kind)
            {
                filters.push((Some(kind), text, *count));
            }
        }
        for (kind, text, count) in filters {
            let id: SharedString = format!("hosts-tab-kind-{text}").into();
            let stop = self.stops.stop(id.clone(), true, cx);
            kinds = kinds.child(
                kind_filter(
                    ElementId::Name(id.clone()),
                    text,
                    count,
                    self.kind == kind,
                    self.is_hot(&id),
                    focus_visible(&stop, window),
                    theme,
                )
                .track_focus(&stop)
                .on_hover(self.track_hover(&id, cx))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.kind = pressed_kind(this.kind, kind);
                    this.rebuild();
                    cx.notify();
                })),
            );
        }

        let mut bar = div()
            .flex()
            .flex_none()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .px(px(LIST_PAD))
            .pt(px(14.))
            .pb(px(10.))
            .child(search)
            .child(kinds)
            .child(div().flex_1());
        if !self.cards() && self.sort.column.is_some() {
            bar = bar.child(
                Button::new("hosts-tab-arrange", "Arrange by folder")
                    .color(ButtonColor::Inherit)
                    .tooltip(
                        "Back to the folders, in the sidebar's order, where rows can be dragged",
                    )
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.emit(HostsTabEvent::SetSort(HostsTableSort {
                            column: None,
                            descending: false,
                        }));
                    })),
            );
        }
        let mut layouts = div()
            .flex()
            .flex_none()
            .rounded(px(7.))
            .border_1()
            .border_color(p.divider)
            .overflow_hidden();
        for (mode, text, glyph) in [
            (HostsTabView::Cards, "Cards", "GridViewOutlined"),
            (HostsTabView::Table, "Table", "TableRowsOutlined"),
        ] {
            let id: SharedString = format!("hosts-tab-layout-{text}").into();
            let stop = self.stops.stop(id.clone(), true, cx);
            let main = p.primary.main;
            layouts = layouts.child(
                layout_toggle(
                    ElementId::Name(id.clone()),
                    glyph,
                    text,
                    self.mode == mode,
                    self.is_hot(&id),
                    theme,
                )
                // `'&.Mui-focusVisible': { outline: 2, outlineColor: 'primary.main',
                // outlineOffset: -2 }`: inside the box, around the icon in its middle.
                .track_focus(&stop)
                .focus_visible(move |s| s.border_2().border_color(main))
                // The frame's corners do not clip what is pressed: it is rounded with them.
                .when(mode == HostsTabView::Cards, |el| el.rounded_l(px(6.)))
                .when(mode == HostsTabView::Table, |el| el.rounded_r(px(6.)))
                .on_hover(self.track_hover(&id, cx))
                .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                    cx.emit(HostsTabEvent::SetView(mode));
                })),
            );
        }
        bar.child(layouts)
            .child(
                Button::new("hosts-tab-add", "Add host…")
                    .outlined()
                    .start_icon("Add")
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.emit(HostsTabEvent::AddHost {
                            prefill: None,
                            group: None,
                        });
                    })),
            )
            .into_any_element()
    }

    /// One section: its heading, the hosts of it that are near, and what an empty folder holds.
    #[allow(clippy::too_many_arguments)]
    fn section(
        &self,
        placed: &PlacedSection,
        near: &dyn Fn(&Rect) -> bool,
        ring: Option<&str>,
        theme: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
        out: &mut Vec<AnyElement>,
    ) {
        let Some(shown) = self
            .shown
            .iter()
            .find(|shown| shown.section.key == placed.key)
        else {
            return;
        };
        let section = &shown.section;
        let cards = self.cards();
        let accepting = self.dragging_here()
            && self
                .drop_target
                .as_ref()
                .is_some_and(|target| target.section_key == section.key);
        if let Some(rect) = placed.heading.filter(|rect| near(rect)) {
            let folder = section.kind == SectionKind::Folder;
            let color = folder
                .then(|| self.folders.folder_color(&section.key))
                .flatten()
                .as_deref()
                .and_then(muxus_ui::color::try_hex);
            let glyph = if folder {
                folder_icon_name(self.folders.folder_icon(&section.key), true, false)
            } else {
                "DnsOutlined"
            };
            let mut el = heading(
                ElementId::Name(format!("hosts-tab-heading-{}", section.key).into()),
                HeadingLook {
                    glyph,
                    color,
                    label: section.label.clone().into(),
                    count: Some(shown.hosts.len()),
                    tooltip: section.tooltip.clone().map(SharedString::from),
                    accepting,
                    table: !cards,
                },
                rect,
                theme,
            );
            if folder {
                // The menu of a folder; what is no folder has none.
                let key = section.key.clone();
                el = el.on_mouse_down(
                    muxus_ui::gpui_kit::MouseButton::Right,
                    cx.listener(
                        move |this, event: &muxus_ui::gpui_kit::MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.open_section_menu(&key, event.position, cx);
                        },
                    ),
                );
            }
            out.push(el.into_any_element());
        }
        for host in placed.hosts.iter() {
            if !near(&host.rect) && self.focused_key.as_deref() != Some(host.key.as_str()) {
                continue;
            }
            if let Some(element) = self.host_item(&host.key, host.rect, ring, theme, window, cx) {
                out.push(element);
            }
        }
        if let Some((what, rect)) = placed.empty.filter(|(_, rect)| near(rect)) {
            out.push(match what {
                EmptyFolder::DropHere => drop_here(rect, accepting, theme).into_any_element(),
                EmptyFolder::AddHost => {
                    let id: SharedString = format!("hosts-tab-add-in-{}", section.key).into();
                    let group = section.path.clone();
                    let stop = self.stops.stop(id.clone(), true, cx);
                    // `'&:hover, &.Mui-focusVisible'`: reached with the keyboard it looks
                    // as under the pointer.
                    let hot = self.is_hot(&id) || focus_visible(&stop, window);
                    empty_folder_add(ElementId::Name(id.clone()), rect, hot, theme)
                        .track_focus(&stop)
                        .on_hover(self.track_hover(&id, cx))
                        .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            cx.emit(HostsTabEvent::AddHost {
                                prefill: None,
                                group: group.clone(),
                            });
                        }))
                        .into_any_element()
                }
            });
        }
    }

    /// A host as the layout shows it: a card, or a row of the table.
    fn host_item(
        &self,
        key: &str,
        rect: Rect,
        ring: Option<&str>,
        theme: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let host = self.host_by_key.get(key)?;
        let ring = ring == Some(key);
        Some(if self.cards() {
            self.host_card(key, host, rect, ring, theme, window, cx)
        } else {
            let row = self.table_rows.get(key)?;
            self.host_row(key, host, row, rect, ring, theme, window, cx)
        })
    }

    /// What the list says where it has no host to show (`EmptyState`).
    fn empty_state(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = theme.palette;
        let empty = empty_list(
            self.all_hosts.len(),
            self.ordered.len(),
            self.local_shown(),
            self.unsaved_keys().len(),
            &self.query,
        )?;
        let mut state = div()
            .flex()
            .flex_col()
            .flex_none()
            .items_center()
            .gap(px(12.))
            .py(px(48.))
            .child(icon("DnsOutlined", 36., p.text.disabled))
            .child(
                label(empty.title())
                    .size(theme.typography.body2.size)
                    .line_height(theme.typography.body2.line_height)
                    .color(p.text.secondary)
                    .no_truncate(),
            );
        if let Some(action) = empty.action() {
            let prefill = match &empty {
                EmptyList::NoMatch { add } => add.clone(),
                EmptyList::NoHosts => None,
            };
            state = state.child(
                Button::new("hosts-tab-empty-add", action)
                    .outlined()
                    .start_icon("Add")
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.stop_propagation();
                        cx.emit(HostsTabEvent::AddHost {
                            prefill: prefill.clone(),
                            group: None,
                        });
                    })),
            );
        }
        if empty == EmptyList::NoHosts {
            // Where there are no hosts yet: the way to bring them over from another client.
            state = state.child(
                Button::new("hosts-tab-import", "Import hosts…")
                    .tint(ButtonTint {
                        ink: p.text.secondary,
                        border: None,
                        background: None,
                        hover_border: None,
                        hover_background: None,
                    })
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.stop_propagation();
                        cx.emit(HostsTabEvent::ImportHosts);
                    })),
            );
        }
        Some(state.into_any_element())
    }

    /// Pinned under the list while hosts are selected: how many, the actions that apply to
    /// all of them, and the way out (`SelectionBar`).
    fn selection_bar(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let hosts = self.selected_hosts();
        if hosts.is_empty() {
            return None;
        }
        let p = theme.palette;
        let count = hosts.len();
        fn ask(
            event: HostsTabEvent,
            cx: &mut Context<HostsTab>,
        ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
            cx.listener(move |_, _: &ClickEvent, _, cx| cx.emit(event.clone()))
        }
        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(2.))
                .px(px(10.))
                .py(px(6.))
                .bg(p.sidebar)
                .border_t_1()
                .border_color(p.divider)
                .child(
                    div().flex_1().min_w_0().child(
                        label(format!("{count} selected"))
                            .size(theme.typography.body2.size)
                            .line_height(theme.typography.body2.line_height)
                            .color(p.text.primary),
                    ),
                )
                .child(
                    Button::new("hosts-tab-selection-edit", "Edit…")
                        .contained()
                        // No wider than its label (`minWidth: 0`).
                        .min_width(0.)
                        .on_click(ask(HostsTabEvent::EditHosts(hosts.clone()), cx)),
                )
                .child(
                    IconButton::new("hosts-tab-selection-move", "DriveFileMoveOutlined")
                        .tooltip("Move to folder…")
                        .on_click(ask(HostsTabEvent::MoveHosts(hosts.clone()), cx)),
                )
                .child(
                    IconButton::new("hosts-tab-selection-run-script", "TerminalOutlined")
                        .tooltip("Run script…")
                        .on_click(ask(
                            HostsTabEvent::RunScript {
                                hosts: hosts.clone(),
                                what: "The selection".into(),
                            },
                            cx,
                        )),
                )
                .child(
                    IconButton::new("hosts-tab-selection-delete", "DeleteOutlined")
                        .tooltip("Delete")
                        .on_click(ask(HostsTabEvent::DeleteHosts(hosts), cx)),
                )
                .child(
                    IconButton::new("hosts-tab-selection-clear", "Close")
                        .tooltip("Clear selection (Esc)")
                        .on_click(cx.listener(|this, _, _, cx| this.clear_selection(cx))),
                )
                .into_any_element(),
        )
    }
}

impl Render for HostsTab {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.settle_drag(cx);
        self.settle_session_drag(cx);
        self.stops.start_frame();
        let theme = *cx.theme();
        let p = theme.palette;
        let cards = self.cards();
        // The list's box as it was painted last: the cards are placed from its width, and
        // only what is near the part of it that shows is drawn.
        let painted = self.scroll.bounds().size;
        let width = unzoom(painted.width) - 2. * LIST_PAD;
        let viewport = unzoom(painted.height);
        // Before the list was ever painted it has no width to place anything in.
        let measured = width > 0.;
        if measured {
            self.ensure_layout(width, self.dragging_here());
        }
        let (_, scrolled) = self.scrolled();
        let near = |rect: &Rect| is_near(rect, scrolled, viewport);
        let ring = (self.list_focus.is_focused(window) && window.last_input_was_keyboard())
            .then(|| self.tab_stop())
            .flatten();

        let mut items: Vec<AnyElement> = Vec::new();
        if measured {
            if let Some(rect) = self.layout.local {
                let local = RunItem::local();
                items.push(if cards {
                    self.run_card(&local, rect, &theme, window, cx)
                } else {
                    self.run_row(&local, rect, &theme, window, cx)
                });
            }
            if let Some(placed) = &self.layout.unsaved {
                self.unsaved_group(placed, &near, &theme, window, cx, &mut items);
            }
            for placed in &self.layout.sections {
                self.section(
                    placed,
                    &near,
                    ring.as_deref(),
                    &theme,
                    window,
                    cx,
                    &mut items,
                );
            }
            for host in &self.layout.sorted {
                if !near(&host.rect) && self.focused_key.as_deref() != Some(host.key.as_str()) {
                    continue;
                }
                items.extend(self.host_item(
                    &host.key,
                    host.rect,
                    ring.as_deref(),
                    &theme,
                    window,
                    cx,
                ));
            }
            if let Some(line) = self.indicator.filter(|_| self.dragging_here()) {
                items.push(super::dnd::drop_line(line, &theme).into_any_element());
            }
            // The header stays at the top of what shows (`position: sticky`), over the rows.
            if let Some(rect) = self.layout.header {
                items.push(self.table_header(
                    Rect {
                        top: rect.top + scrolled,
                        ..rect
                    },
                    &theme,
                    cx,
                ));
            }
        }
        let content = div()
            .relative()
            .flex_none()
            .when(measured, |el| {
                el.w(px(self.layout.width)).h(px(self.layout.height))
            })
            .children(items);

        let mut scroller = div()
            .id("hosts-tab-scroll")
            .flex()
            .flex_col()
            .size_full()
            .px(px(LIST_PAD))
            .pb(px(LIST_PAD))
            .track_scroll(&self.scroll)
            .track_focus(&self.list_focus)
            .on_key_down(cx.listener(Self::on_list_key))
            // Only what is near the part that shows is drawn, and the header follows it.
            .on_scroll(cx.listener(|_, _, _, cx| cx.notify()))
            // A click beside the hosts lets go of a selection, as in a file manager.
            .on_click(cx.listener(|this, _, _, cx| this.clear_selection(cx)));
        // The table scrolls sideways rather than squeeze its columns.
        scroller = if cards {
            scroller.overflow_y_scroll()
        } else {
            scroller.overflow_scroll()
        };
        let scroller = self
            .drop_zone(scroller, cx)
            .child(content)
            .when(measured, |el| el.children(self.empty_state(&theme, cx)));

        // The list is placed from the box it had when it was last painted: where that has
        // changed since (the window settling at its size, the first frame), draw once more.
        let entity = cx.entity().downgrade();
        let probe = canvas(
            move |bounds, window, _| {
                if bounds.size != painted {
                    window.on_next_frame(move |_, cx| {
                        let _ = entity.update(cx, |_, cx| cx.notify());
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();

        div()
            .id("hosts-tab")
            .flex()
            .flex_col()
            .size_full()
            .bg(p.background_default)
            .child(self.control_bar(&theme, window, cx))
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(scroller)
                    .child(scrollbar::vertical(&self.scroll, &theme))
                    .child(probe),
            )
            .children(self.selection_bar(&theme, cx))
    }
}
