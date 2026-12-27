//! `client/src/components/SftpPanel.tsx`: the remote file browser, bound to a
//! live SSH connection. Files open in the editor on double-click; explicit
//! and outbound-drag downloads remain one gesture away.
//!
//! The panel is an entity the app embeds beside a terminal, docked in the
//! sidebar ([`SftpPanelOptions::in_sidebar`]) or filling an SFTP window
//! ([`SftpPanelOptions::fill`]). What it cannot do itself (open a file in the
//! editor, move between sidebar and pane, open a window, remember the width
//! or the follow choice) it reports as [`SftpPanelEvent`]s.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use futures_lite::FutureExt;
use muxus_core::api::{SftpEntry, SftpEntryType, SftpListResponse};
use muxus_session::ApiError;
use muxus_ssh::sftp::upload::{
    ConfirmRequest, DropPayload, UploadProgress, clean_relative_path, collect_drop,
    join_remote_path, upload_summary,
};
use muxus_ssh::sftp::{ByteProgress, SftpCopyRequest};
use muxus_ui::color::alpha;
use muxus_ui::gpui_kit::base::input::{InputEvent, InputState};
use muxus_ui::gpui_kit::{
    AnyElement, App, AppContext, AsyncApp, AsyncWindowContext, Bounds, ClickEvent, ClipboardItem,
    Context, CursorStyle, DragMoveEvent, ElementId, Entity, EventEmitter, ExternalDragPayload,
    ExternalPaths, FileDragPaths, FocusHandle, Focusable, InteractiveElement, IntoElement,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement,
    PathPromptOptions, Pixels, Point, Render, SharedString, StatefulInteractiveElement, Styled,
    Subscription, Task, WeakEntity, Window, canvas, div, px, relative, uniform_list,
};
use muxus_ui::icon::icon;
use muxus_ui::label::label;
use muxus_ui::theme::{ActiveTheme, Status, Theme, fonts};
use muxus_ui::widgets::focus::KeptStops;
use muxus_ui::widgets::menu::{self, MenuItem};
use muxus_ui::widgets::table::{SortDirection, TableSortLabel};
use muxus_ui::widgets::{Checkbox, IconButton};

use super::copy::{
    CopyDeps, CopyOptions, CopySide, copy_between, copy_refusal, copy_summary, is_local_side,
};
use super::dialogs::{ConfirmAnswer, ConfirmOptions, DialogQueue, PromptOptions, QueueOf};
use super::download::{
    DownloadDeps, DownloadEvents, DownloadOptions, DownloadQuestion, DownloadResume,
    DownloadTarget, FileProgress, create_folder_in, download_from_remote, download_summary,
    download_to_sink_with_progress, folder_name, local_file_name, new_file_in, remove_if_empty,
};
use super::download_file::{PickedDownload, PickedSink, SinkOutcome, SinkWork};
use super::file_preview::file_preview_format;
use super::file_side::THIS_COMPUTER;
use super::file_targets::{copied_paths, delete_in_turn, deletion_roots, renamed_part};
use super::file_transfers::{
    FileTransferRun, PaneSide, cancel_file_transfer, pane_slot, start_file_transfer, terminal_slot,
};
use super::format::{format_mtime, format_size, parent_path};
use super::icons::file_type_icon;
use super::placement::{
    COMPACT_PANEL_WIDTH, DEFAULT_SFTP_PANEL_WIDTH, NARROW_PANEL_WIDTH, SftpPlace,
    clamp_sftp_panel_width, empty_sftp_listing_label, is_file_entry, is_folder_entry,
    starting_sftp_place,
};
use super::selection::{
    SftpSelectGesture, SftpSelection, select_all_sftp_entries, select_sftp_entry,
    sftp_context_selection, sftp_entry_count, sftp_select_gesture, visible_sftp_selection,
};
use super::services::{
    SftpListings, SftpServices, notify, notify_error, notify_with_details, services,
};
use super::sort::{SftpSort, SftpSortKey, next_sftp_sort, sorted_sftp_entries};
use super::transfer::{
    StopMessages, StopReason, StoppedTransfer, TransferDirection, TransferPhase, TransferProgress,
    TransferProgressState, TransferStop, stopped_transfer,
};
use super::view::{FileRow, row_parent_path};
use crate::features::settings::SettingsPrefs;
use muxus_ui::widgets::form_field::FormField;
use muxus_ui::widgets::progress::CircularProgress;

/// How the panel is shown (the `SftpPanel` props that are not callbacks).
#[derive(Clone, Debug)]
pub struct SftpPanelOptions {
    pub conn_id: String,
    /// Where to start; `.` is the home directory.
    pub initial_path: String,
    /// Latest working directory reported by the terminal sharing this connection.
    pub terminal_path: Option<String>,
    /// Whether the browser follows terminal working-directory reports.
    pub follow_terminal_folder: bool,
    /// Fill a standalone window instead of using the saved side-panel width.
    pub fill: bool,
    /// Docked in the window sidebar: it fills the sidebar and is titled with its session.
    pub in_sidebar: bool,
    /// The session's name, for the sidebar title and messages about uploads.
    pub host_label: Option<String>,
    /// False while kept mounted out of sight, as in the sidebar behind the hosts.
    pub shown: bool,
    /// Offer "Open file browser in new window" (`onOpenInNewWindow`).
    pub opens_in_new_window: bool,
    /// Offer the "Follow terminal folder" box (`onFollowTerminalFolderChange`).
    pub follow_toggle: bool,
    /// The terminal has no shell integration to report its folder with (system OpenSSH).
    pub follow_terminal_folder_unavailable: bool,
    /// `sftpPanelWidth` preference.
    pub width: f32,
    /// Shown as a pane under a heading that already says what it shows and whose it is: the
    /// browser draws no title row of its own, and whoever draws the heading puts
    /// [`SftpPanel::header_actions`] there (`PanelActionsSlotContext`).
    pub headless: bool,
    /// One side of a browser with two: it has no header of its own and shares the width.
    pub pane: bool,
    /// The second side, whose title offers other files to show in its place.
    pub beside: bool,
    /// Whether an editor is in reach for this side's files (`onOpenFile`). Without one, a
    /// file goes to the other side, where the editor is.
    pub opens_files: bool,
    /// Offer "Fill the window" (`onFullChange`).
    pub full_toggle: bool,
    /// Spread over the panes instead of keeping to the sidebar's width (`full`).
    pub full: bool,
    /// The tab whose session the browser shows.
    pub tab_id: Option<String>,
    /// Where the browser was left in these files, to open there again.
    pub place: Option<SftpPlace>,
    /// Whether uploads of files dropped onto a terminal of the connection are reported
    /// here (`terminalUploads`).
    pub terminal_uploads: bool,
}

impl SftpPanelOptions {
    pub fn new(conn_id: impl Into<String>) -> Self {
        Self {
            conn_id: conn_id.into(),
            initial_path: ".".into(),
            terminal_path: None,
            follow_terminal_folder: false,
            fill: false,
            in_sidebar: false,
            host_label: None,
            shown: true,
            opens_in_new_window: false,
            follow_toggle: false,
            follow_terminal_folder_unavailable: false,
            width: DEFAULT_SFTP_PANEL_WIDTH,
            headless: false,
            pane: false,
            beside: false,
            opens_files: true,
            full_toggle: false,
            full: false,
            tab_id: None,
            place: None,
            terminal_uploads: true,
        }
    }
}

/// What the panel asks of its host.
#[derive(Clone, Debug, PartialEq)]
pub enum SftpPanelEvent {
    /// Open the remote file in the editor (`onOpenFile`).
    OpenFile(String),
    /// Show the file where the editor is, only looked at until a double-click or an edit
    /// keeps it (`onOpenFile(path, true)`): the editor's temporary tab.
    PreviewFile(String),
    /// Open a file browser window at this path (`onOpenInNewWindow`).
    OpenInNewWindow(String),
    /// The follow box changed (`onFollowTerminalFolderChange`).
    FollowTerminalFolder(bool),
    /// The user resized the panel; store it as `sftpPanelWidth`.
    WidthChanged(f32),
    /// Fill the window with the browser, or shrink it back to the sidebar (`onFullChange`).
    FullChanged(bool),
}

#[derive(Default)]
struct Listing {
    /// The path the data answers.
    requested: Option<String>,
    data: Option<SftpListResponse>,
    fetching: bool,
    error: Option<String>,
    generation: u64,
    /// The path and listing generation the request in flight answers. A repeated load of
    /// the same folder keeps it (as one query key keeps its one request) instead of
    /// starting over, which would cancel it.
    in_flight: Option<(String, u64)>,
}

/// Whether the file browser downloads this kind of entry: files, and folders with everything
/// in them.
fn downloadable(entry: &SftpEntry) -> bool {
    matches!(entry.kind, SftpEntryType::File | SftpEntryType::Dir)
}

/// "items" once a folder is among them.
fn download_noun(targets: &[SftpEntry]) -> &'static str {
    if targets.iter().any(|entry| entry.kind == SftpEntryType::Dir) {
        "items"
    } else {
        "files"
    }
}

struct ResizeDrag {
    start_x: f32,
    start_width: f32,
    width: f32,
}

/// The file browser.
pub struct SftpPanel {
    options: SftpPanelOptions,
    path: String,
    path_input: Entity<InputState>,
    /// The listing path last written into the field.
    shown_path: Option<String>,
    /// A listing path to write into the field at the next render.
    pending_input: Option<String>,
    home_path: Option<String>,
    /// The selected rows (`sftp-selection.ts`).
    selection: SftpSelection,
    menu: Option<(Point<Pixels>, FileRow)>,
    /// A file operation (new folder, rename, delete) is under way. Transfers are the
    /// window's, by this pane's slot: see [`Self::is_busy`].
    busy: bool,
    listing: Listing,
    /// The column the listing is sorted by. It is kept across refreshes and folder changes,
    /// and starts at Name again when the browser is reopened or moved.
    sort: SftpSort,
    filter_input: Entity<InputState>,
    /// The name filter as typed.
    filter: String,
    /// `showHiddenFiles` where no shared preferences are installed.
    show_hidden: bool,
    /// The listing in `sort` order.
    listed: Vec<SftpEntry>,
    /// The entries on show, in the order of their rows.
    entries: Vec<SftpEntry>,
    /// The rows of the view, the folders opened in the tree and where the keyboard is.
    list: listing::ListingState,
    fetch: Option<Task<()>>,
    dialogs: DialogQueue,
    resize: Option<ResizeDrag>,
    /// The table area's painted width, for the narrow layout and column fitting.
    body_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// The pane the panel sits in; caps the width at 70% of it.
    container_width: Option<f32>,
    attached: bool,
    open_with: Option<(Entity<super::open_with::OpenWithDialog>, Subscription)>,
    focus: FocusHandle,
    /// The listing: a click on a row brings its keys along (select all, delete, clear).
    listing_focus: FocusHandle,
    /// Where the keyboard is on each button, box and heading of the browser: kept here, so
    /// that one of them is the same place when its tab comes to the front again.
    stops: KeptStops,
    /// The button the keyboard was given back to, until the next frame shows whether it is
    /// still there.
    given_back: Cell<Option<FocusHandle>>,
    /// The other side of a browser with two, which this one copies to.
    peer: Option<CopyPeer>,
    /// The terminal folder the browser last went to; none while it does not follow one.
    followed: Option<String>,
    /// What a browser keeps of its second side.
    sides: sides::Sides,
    _subscriptions: Vec<Subscription>,
}

/// Where a pane sends what "Copy to …" is asked for: the other side of the browser.
#[derive(Clone)]
pub struct CopyPeer {
    /// What the other side is called, as its title says it.
    pub label: String,
    /// How messages name the files of the other side: a host's name, or "this computer".
    pub from: String,
    /// The arrow that points at it.
    pub arrow: &'static str,
    /// Hands the files over; the other side takes them into the folder it shows.
    pub send: SendToPeer,
}

/// Takes the files one side hands to the other, with whose files they are.
pub type SendToPeer = Rc<dyn Fn(CopySide, Vec<DownloadTarget>, &mut Window, &mut App)>;

/// What can hold the keyboard in a file browser for as long as it shows its files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyboardStop {
    /// The list of the files (`[data-file-listing]`).
    Listing,
    /// The field that filters them by name.
    Filter,
    /// The field of the folder's path.
    Path,
}

impl EventEmitter<SftpPanelEvent> for SftpPanel {}

impl Focusable for SftpPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

const QUEUE: QueueOf<SftpPanel> = |panel| &mut panel.dialogs;

impl SftpPanel {
    pub fn new(options: SftpPanelOptions, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let opening = starting_sftp_place(
            &options.initial_path,
            options.terminal_path.as_deref(),
            options.follow_terminal_folder,
            options.place.as_ref(),
        );
        let starting = opening.path.clone();
        let path_input = cx.new(|cx| InputState::new(window, cx).default_value(starting.clone()));
        let filter_input = cx.new(|cx| InputState::new(window, cx));
        let listings = services(cx).listings;
        let mut subscriptions = vec![
            cx.subscribe_in(&path_input, window, |this, input, event, window, cx| {
                match event {
                    InputEvent::PressEnter { .. } => {
                        let typed = input.read(cx).value().trim().to_string();
                        if !typed.is_empty() {
                            this.navigate(typed, window, cx);
                        }
                    }
                    // The folder is selected when one enters the field, ready to be typed
                    // over. After the click that brought the focus, which would place the
                    // caret instead.
                    InputEvent::Focus => cx.defer_in(window, |this, window, cx| {
                        let input = this.path_input.clone();
                        if input.read(cx).focus_handle(cx).is_focused(window) {
                            input.update(cx, |input, cx| input.select_all(window, cx));
                        }
                    }),
                    _ => {}
                }
            }),
            cx.subscribe(&filter_input, |this, input, event, cx| {
                if let InputEvent::Change = event {
                    let typed = input.read(cx).value().to_string();
                    if typed != this.filter {
                        this.filter = typed;
                        this.refresh_visible(cx);
                    }
                }
            }),
            cx.observe(&services(cx).transfers, |_, _, cx| cx.notify()),
            cx.observe(&listings, |this, listings, cx| {
                let generation = listings.read(cx).generation(&this.options.conn_id);
                if generation != this.listing.generation {
                    this.load(cx);
                }
            }),
        ];
        // The hidden-files button is shared by every file browser: beside the terminal, in
        // the sidebar and in its own window.
        if let Some(prefs) = SettingsPrefs::global(cx) {
            subscriptions.push(cx.observe(&prefs, |this, _, cx| this.refresh_visible(cx)));
        }
        let mut panel = Self {
            options,
            path: starting,
            path_input,
            shown_path: None,
            pending_input: None,
            home_path: None,
            selection: SftpSelection::default(),
            menu: None,
            busy: false,
            listing: Listing::default(),
            sort: SftpSort::default(),
            filter_input,
            filter: String::new(),
            show_hidden: true,
            listed: Vec::new(),
            entries: Vec::new(),
            list: listing::ListingState::default(),
            fetch: None,
            dialogs: DialogQueue::new(),
            resize: None,
            body_bounds: Rc::default(),
            container_width: None,
            attached: false,
            open_with: None,
            focus: cx.focus_handle(),
            listing_focus: cx.focus_handle(),
            stops: KeptStops::default(),
            given_back: Cell::new(None),
            peer: None,
            followed: opening.followed_path,
            sides: sides::Sides::new(window, cx),
            _subscriptions: subscriptions,
        };
        panel.sync_attachment(cx);
        // The folders that were open in the tree are opened again with the first listing.
        panel.list.restoring = Some(opening.expanded.into_iter().collect());
        cx.on_release(|this, cx| {
            // A transfer goes on without the pane; a corner of the window shows it from now on.
            if this.attached {
                let slots = this.shown_slots();
                services(cx).transfers.update(cx, |transfers, cx| {
                    for slot in &slots {
                        transfers.detach(slot);
                    }
                    cx.notify();
                });
            }
        })
        .detach();
        panel.load(cx);
        panel
    }

    pub fn conn_id(&self) -> &str {
        &self.options.conn_id
    }

    /// Give the keyboard to the list of files (`[data-file-listing]`, which `focusTab` looks
    /// for in a tab that has no terminal): its arrows and its shortcuts work from then on.
    pub fn focus_listing(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.listing_focus, cx);
    }

    /// Whether the list of files has the keyboard.
    pub fn listing_focused(&self, window: &Window) -> bool {
        self.listing_focus.is_focused(window)
    }

    /// Where the keyboard is while it is at `stop`.
    pub fn keyboard_stop(&self, stop: KeyboardStop, cx: &App) -> FocusHandle {
        match stop {
            KeyboardStop::Listing => self.listing_focus.clone(),
            KeyboardStop::Filter => self.filter_input.focus_handle(cx),
            KeyboardStop::Path => self.path_input.focus_handle(cx),
        }
    }

    /// Give the keyboard back to what had it last in the browser (`lastFocused` of
    /// `tab-focus.ts`); `last` is what lost it when it left the browser. The list of files
    /// takes it where nothing had it, and where that was the field of the path: in a plain
    /// text field no shortcut works, not even the one to the next tab
    /// (`typingTarget(last) !== 'text'`). The filter lets the shortcuts through
    /// (`data-app-shortcuts`) and takes the keyboard again, and so does a button, a box or
    /// a heading of the list that had it and is still there. Whatever else can have it in a
    /// browser, the field of a question or of a name being changed, is gone by then.
    pub fn focus_again(&self, last: Option<&FocusHandle>, window: &mut Window, cx: &mut App) {
        let filter = self.keyboard_stop(KeyboardStop::Filter, cx);
        match last {
            Some(last) if *last == filter => window.focus(last, cx),
            Some(last) if self.stops.drawn(last) => {
                // Drawn when the browser was last on screen: the frame to come says
                // whether it still is (`Render`).
                self.given_back.set(Some(last.clone()));
                window.focus(last, cx);
            }
            _ => self.focus_listing(window, cx),
        }
    }

    /// Where the keyboard is while it is on the button, box or heading `id` of the browser.
    pub fn control_stop(&self, id: &'static str, cx: &mut App) -> FocusHandle {
        self.stops.stop(id, false, cx)
    }

    /// A button of the browser's bars, which keeps its place for the keyboard while the
    /// browser is not on screen ([`Self::focus_again`]).
    fn bar_button(
        &self,
        id: &'static str,
        icon: impl Into<SharedString>,
        disabled: bool,
        cx: &mut App,
    ) -> IconButton {
        IconButton::new(id, icon)
            .focus_handle(&self.stops.stop(id, !disabled, cx))
            .disabled(disabled)
    }

    /// The names on screen, in their order.
    pub fn entry_names(&self) -> Vec<String> {
        self.list.rows.iter().map(|row| row.key.clone()).collect()
    }

    /// A listing request is running.
    pub fn is_fetching(&self) -> bool {
        self.listing.fetching
    }

    /// Select an entry by name (as a plain click does).
    pub fn select(&mut self, name: &str, cx: &mut Context<Self>) {
        self.select_with(name, SftpSelectGesture::Only, cx);
    }

    /// A click on an entry, with the gesture its modifiers make (`sftpSelectGesture`).
    pub fn select_with(&mut self, name: &str, gesture: SftpSelectGesture, cx: &mut Context<Self>) {
        self.selection = select_sftp_entry(&self.selection, name, gesture, &self.entry_names());
        cx.notify();
    }

    /// "Rename…" for the one selected entry (F2).
    pub fn rename_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(row) = self.single_row() {
            self.rename(row, window, cx);
        }
    }

    /// What the question on screen holds in its field, and the part of it that is selected.
    pub fn prompt_selection(&self, cx: &App) -> Option<(String, std::ops::Range<usize>)> {
        self.dialogs.prompt_selection(cx)
    }

    /// The folder a drop would go into while something is dragged over one of the rows.
    pub fn drop_folder(&self) -> Option<&str> {
        let key = self.list.drop_key.as_deref()?;
        self.list
            .rows
            .iter()
            .find(|row| row.key == key)
            .map(|row| row.path.as_str())
    }

    /// The selected names, in listing order.
    pub fn selected_names(&self) -> Vec<String> {
        self.selected_rows()
            .into_iter()
            .map(|row| row.key)
            .collect()
    }

    /// The folder on screen.
    pub fn current_path(&self) -> String {
        self.listing
            .data
            .as_ref()
            .filter(|_| self.listing.requested.as_deref() == Some(self.path.as_str()))
            .map(|data| data.path.clone())
            .unwrap_or_else(|| self.path.clone())
    }

    /// The terminal reported a new working directory; followed while following is on.
    ///
    /// Like the client's effect on `[followTerminalFolder, terminalPath]`, only a change
    /// navigates: the shell calls this on every sync, and navigating each time would
    /// cancel the listing in flight and throw away the folder the user went to.
    pub fn set_terminal_path(
        &mut self,
        path: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.options.terminal_path == path {
            return;
        }
        self.options.terminal_path = path;
        self.follow(window, cx);
    }

    pub fn set_follow_terminal_folder(
        &mut self,
        follow: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.options.follow_terminal_folder == follow {
            return;
        }
        self.options.follow_terminal_folder = follow;
        self.follow(window, cx);
        cx.notify();
    }

    /// The terminal and the choice to follow it, of the tab the browser is about to show:
    /// where to go is decided with where that tab's browser was left.
    pub fn set_follow_terminal_folder_quietly(&mut self, follow: bool, path: Option<String>) {
        self.options.follow_terminal_folder = follow;
        self.options.terminal_path = path;
    }

    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.options.follow_terminal_folder {
            self.followed = None;
            return;
        }
        if let Some(path) = self.options.terminal_path.clone() {
            self.followed = Some(path.clone());
            self.navigate(path, window, cx);
        }
    }

    /// Where the browser is, to be there again after showing other files (`onPlaceChange`).
    pub fn place_now(&self) -> SftpPlace {
        SftpPlace {
            path: self.current_path(),
            expanded: self.expanded_folders(),
            followed_path: self.followed.clone(),
        }
    }

    /// Another tab's files of the same connection: the browser goes where that tab left it,
    /// or to the folder of its terminal (`placeId`).
    pub fn go_to_place(
        &mut self,
        tab_id: Option<String>,
        left: Option<&SftpPlace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let next = starting_sftp_place(
            &self.options.initial_path,
            self.options.terminal_path.as_deref(),
            self.options.follow_terminal_folder,
            left,
        );
        self.options.tab_id = tab_id;
        self.followed = next.followed_path;
        self.list.restoring = Some(next.expanded.into_iter().collect());
        // The same folder is listed again, so that its tree opens as it was left.
        self.listing.requested = None;
        self.navigate(next.path, window, cx);
    }

    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        self.options.shown = shown;
        self.sync_attachment(cx);
        cx.notify();
    }

    /// Fills its parent (a window, the sidebar) instead of using its own width.
    pub fn fills(&self) -> bool {
        self.options.fill || self.options.in_sidebar
    }

    /// Spread over the panes, or back at the sidebar's width (`full`).
    pub fn set_full(&mut self, full: bool, cx: &mut Context<Self>) {
        self.options.full = full;
        cx.notify();
    }

    pub fn set_fill(&mut self, fill: bool, cx: &mut Context<Self>) {
        self.options.fill = fill;
        cx.notify();
    }

    /// Whether a heading above the browser takes its title row's place (`headless`). A tool
    /// pane without a heading, alone under its tab, leaves the row to the browser.
    pub fn set_headless(&mut self, headless: bool, cx: &mut Context<Self>) {
        if self.options.headless != headless {
            self.options.headless = headless;
            cx.notify();
        }
    }

    pub fn set_width(&mut self, width: f32, cx: &mut Context<Self>) {
        self.options.width = width;
        cx.notify();
    }

    pub fn set_host_label(&mut self, host: Option<String>, cx: &mut Context<Self>) {
        self.options.host_label = host;
        cx.notify();
    }

    /// The width of the pane the panel sits in (defaults to the window's).
    pub fn set_container_width(&mut self, width: Option<f32>) {
        self.container_width = width;
    }

    /// Files dropped onto a terminal of this connection report their upload here.
    fn sync_attachment(&mut self, cx: &mut Context<Self>) {
        if self.options.shown == self.attached {
            return;
        }
        self.attached = self.options.shown;
        let slots = self.shown_slots();
        let attach = self.attached;
        // On screen the pane shows its transfers; otherwise a corner of the window does.
        services(cx).transfers.update(cx, |transfers, cx| {
            for slot in &slots {
                if attach {
                    transfers.attach(slot);
                } else {
                    transfers.detach(slot);
                }
            }
            cx.notify();
        });
    }

    /// Go to a folder, as typing it into the path field does.
    pub fn navigate_to(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        self.navigate(path, window, cx);
    }

    fn navigate(&mut self, next: String, window: &mut Window, cx: &mut Context<Self>) {
        self.path = next.clone();
        self.path_input
            .update(cx, |input, cx| input.set_value(next.clone(), window, cx));
        self.shown_path = None;
        self.pending_input = None;
        self.selection = SftpSelection::default();
        self.clear_filter(window, cx);
        self.load(cx);
        cx.notify();
    }

    /// The column the listing is sorted by.
    pub fn sort(&self) -> SftpSort {
        self.sort
    }

    /// A click on a column header (`onSortChange(nextSftpSort(sort, key))`).
    pub fn sort_by(&mut self, key: SftpSortKey, cx: &mut Context<Self>) {
        self.sort = next_sftp_sort(self.sort, key);
        let entries = self
            .listing
            .data
            .as_ref()
            .map(|data| data.entries.as_slice())
            .unwrap_or_default();
        self.listed = sorted_sftp_entries(entries, self.sort);
        self.refresh_visible(cx);
    }

    /// The name filter as typed.
    pub fn filter(&self) -> &str {
        &self.filter
    }

    /// Type into the name filter.
    pub fn set_filter(&mut self, filter: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.filter = filter.to_string();
        self.filter_input.update(cx, |input, cx| {
            input.set_value(filter.to_string(), window, cx)
        });
        self.refresh_visible(cx);
    }

    fn clear_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.filter.is_empty() || !self.filter_input.read(cx).value().is_empty() {
            self.set_filter("", window, cx);
        }
    }

    /// Whether names starting with a dot are listed (`showHiddenFiles`).
    pub fn shows_hidden_files(&self, cx: &App) -> bool {
        SettingsPrefs::global(cx).map_or(self.show_hidden, |prefs| {
            prefs.read(cx).prefs().show_hidden_files
        })
    }

    /// The eye button: list or hide dotfiles in every file browser.
    pub fn set_show_hidden_files(&mut self, show: bool, cx: &mut Context<Self>) {
        self.show_hidden = show;
        if let Some(prefs) = SettingsPrefs::global(cx) {
            prefs.update(cx, |prefs, cx| {
                prefs.update(cx, |state| state.show_hidden_files = show)
            });
        }
        self.refresh_visible(cx);
    }

    /// Bring the rows on show in line with the listing, the filter and the hidden-files
    /// button. Rows that are no longer shown drop out of the selection and close their menu,
    /// so a bulk action cannot reach files the user cannot see.
    fn refresh_visible(&mut self, cx: &mut Context<Self>) {
        self.rebuild_rows(cx);
        let names = self.entry_names();
        if let Some(selection) = visible_sftp_selection(&self.selection, &names) {
            self.selection = selection;
        }
        if self
            .menu
            .as_ref()
            .is_some_and(|(_, row)| !names.contains(&row.key))
        {
            self.menu = None;
        }
        cx.notify();
    }

    /// What the listing says once no row is on show (`emptySftpListingLabel`).
    pub fn empty_label(&self) -> &'static str {
        empty_sftp_listing_label(&self.listed, &self.filter)
    }

    /// `refresh`: every browser of the connection lists again.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let conn = self.options.conn_id.clone();
        services(cx)
            .listings
            .update(cx, |listings, cx| listings.refresh(&conn, cx));
    }

    /// `useSftpList`: cached listings show at once; stale ones are fetched again
    /// (one retry after a second, as the client's queries retry once).
    fn load(&mut self, cx: &mut Context<Self>) {
        let conn = self.options.conn_id.clone();
        let path = self.path.clone();
        let listings = services(cx).listings;
        let (generation, cached, fresh) = {
            let listings: &SftpListings = listings.read(cx);
            (
                listings.generation(&conn),
                listings
                    .get(&conn, &path)
                    .map(|cached| cached.response.clone()),
                listings.is_fresh(&conn, &path),
            )
        };
        if self.listing.generation != generation {
            // Listed again: so are the folders opened in the tree.
            self.list.relist();
        }
        self.listing.generation = generation;
        if self.listing.requested.as_deref() != Some(path.as_str()) {
            // Another folder: nothing of the last one stays on screen (the query of a new
            // key has no data until it answers).
            self.listing.data = None;
            self.listing.error = None;
            self.listed.clear();
            self.entries.clear();
            let reopen = self.list.restoring.take();
            self.list.leave_folder();
            if let Some(reopen) = reopen {
                self.list.expanded = reopen;
            }
        }
        self.listing.requested = Some(path.clone());
        if let Some(cached) = cached {
            self.apply_listing(cached, cx);
        }
        if fresh {
            self.listing.fetching = false;
            self.listing.in_flight = None;
            self.fetch = None;
            return;
        }
        let key = (path.clone(), generation);
        if self.fetch.is_some() && self.listing.in_flight.as_ref() == Some(&key) {
            return;
        }
        self.listing.in_flight = Some(key);
        self.listing.fetching = true;
        let backend = services(cx).backend;
        self.fetch = Some(cx.spawn(async move |this, cx| {
            let mut result = backend.sftp_list(&conn, &path).await;
            if result.is_err() {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                result = backend.sftp_list(&conn, &path).await;
            }
            let _ = this.update(cx, |this, cx| {
                if this.listing.in_flight.as_ref() == Some(&(path.clone(), generation)) {
                    this.listing.in_flight = None;
                }
                if this.path != path {
                    return;
                }
                this.listing.fetching = false;
                match result {
                    Ok(response) => {
                        listings.update(cx, |listings, _| {
                            listings.store(&conn, &path, response.clone(), generation)
                        });
                        this.listing.error = None;
                        this.apply_listing(response, cx);
                    }
                    Err(error) => {
                        this.listing.error = Some(error.message);
                        this.listing.data = None;
                        this.listed.clear();
                        this.entries.clear();
                        this.list.rows.clear();
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn apply_listing(&mut self, response: SftpListResponse, cx: &mut Context<Self>) {
        if self.path == "." {
            self.home_path = Some(response.path.clone());
        }
        if self.shown_path.as_deref() != Some(response.path.as_str()) {
            self.shown_path = Some(response.path.clone());
            self.pending_input = Some(response.path.clone());
            cx.notify();
        }
        self.listed = sorted_sftp_entries(&response.entries, self.sort);
        self.listing.data = Some(response);
        self.refresh_visible(cx);
    }

    fn home(&self) -> String {
        self.home_path
            .clone()
            .or_else(|| {
                (self.path == ".")
                    .then(|| self.listing.data.as_ref().map(|data| data.path.clone()))
                    .flatten()
            })
            .unwrap_or_else(|| ".".into())
    }

    /// The selected entries in listing order; names gone since the last listing drop out.
    fn selected_entries(&self) -> Vec<SftpEntry> {
        self.selected_rows()
            .into_iter()
            .map(|row| row.entry)
            .collect()
    }

    /// The selected rows in listing order, each with the path it is at.
    fn selected_rows(&self) -> Vec<FileRow> {
        self.list
            .rows
            .iter()
            .filter(|row| self.selection.contains(&row.key))
            .cloned()
            .collect()
    }

    /// The one selected row, when exactly one is.
    fn single_row(&self) -> Option<FileRow> {
        let mut selected = self.selected_rows();
        (selected.len() == 1).then(|| selected.remove(0))
    }

    /// The one selected entry, when exactly one is.
    fn single_entry(&self) -> Option<SftpEntry> {
        let mut selected = self.selected_entries();
        (selected.len() == 1).then(|| selected.remove(0))
    }

    // --- transfers --------------------------------------------------------------------------

    fn warn_busy(cx: &mut App) {
        notify(
            Status::Warning,
            "Wait for the current file operation to finish.",
            cx,
        );
    }

    /// The slot of what this pane transfers.
    pub fn transfer_slot(&self) -> String {
        pane_slot(
            &self.options.conn_id,
            if self.options.beside {
                PaneSide::Beside
            } else {
                PaneSide::Session
            },
        )
    }

    /// What this pane reports while it is on screen: its own transfers, and the files dropped
    /// onto the session's terminal.
    fn shown_slots(&self) -> Vec<String> {
        let mut slots = vec![self.transfer_slot()];
        if self.options.terminal_uploads {
            slots.push(terminal_slot(&self.options.conn_id));
        }
        slots
    }

    /// The theme of where the browser is: in the sidebar it is drawn on the panel's sheet
    /// (`sheetTheme`).
    fn theme(&self, cx: &App) -> Theme {
        let theme = *cx.theme();
        if self.options.in_sidebar {
            theme.sheet()
        } else {
            theme
        }
    }

    /// The height of a one-line field of `font_size`: fields in a sidebar panel are as dense
    /// as the rows under them.
    fn field_height(&self, font_size: f32) -> f32 {
        if self.options.in_sidebar {
            30.
        } else {
            font_size * 1.4375 + 17.
        }
    }

    /// Whether the files on show are this computer's.
    pub fn is_local(&self) -> bool {
        is_local_side(&self.options.conn_id)
    }

    /// How messages name this side.
    fn place(&self) -> Option<String> {
        if self.is_local() {
            Some("this computer".into())
        } else {
            self.options.host_label.clone()
        }
    }

    /// A file operation or a transfer is under way. A finished transfer only lingers on
    /// screen.
    pub fn is_busy(&self, cx: &App) -> bool {
        self.busy || services(cx).transfers.read(cx).busy(&self.transfer_slot())
    }

    /// `runTransfer`: starts a transfer in this pane's slot. It goes on without the pane, as
    /// when another tab's files take its place.
    fn start_transfer(&self, first: TransferProgressState, cx: &mut App) -> Rc<FileTransferRun> {
        self.start_transfer_with(first, None, cx)
    }

    /// A transfer that also needs the connection of the side its files come from.
    fn start_transfer_with(
        &self,
        first: TransferProgressState,
        other: Option<&str>,
        cx: &mut App,
    ) -> Rc<FileTransferRun> {
        let mut conn_ids = vec![self.options.conn_id.as_str()];
        conn_ids.extend(other);
        Rc::new(start_file_transfer(
            &self.transfer_slot(),
            first,
            self.place(),
            &conn_ids,
            cx,
        ))
    }

    /// This side, as a copy names it.
    pub fn side(&self) -> CopySide {
        CopySide {
            conn_id: self.options.conn_id.clone(),
            label: self.place().unwrap_or_else(|| "Remote host".into()),
        }
    }

    fn cancel_transfer(&mut self, cx: &mut Context<Self>) {
        let slot = self.transfer_slot();
        let shown = services(cx)
            .transfers
            .read(cx)
            .get(&slot)
            .map(|shown| shown.id);
        if let Some(id) = shown {
            cancel_file_transfer(&slot, id, cx);
        }
    }

    /// The session this browser shows lost its connection. A transfer under way stops and
    /// says so.
    pub fn connection_lost(&mut self, cx: &mut Context<Self>) {
        let slot = self.transfer_slot();
        if let Some(transfer) = services(cx).transfers.read(cx).get(&slot) {
            transfer.stop().stop(StopReason::ConnectionLost);
        }
    }

    /// The transfer under way, as the progress bar shows it.
    pub fn transfer_state(&self, cx: &App) -> Option<TransferProgressState> {
        let transfers = services(cx).transfers.read(cx);
        transfers
            .get(&self.transfer_slot())
            .map(|transfer| transfer.state.clone())
    }

    /// The rows on show, in their order.
    pub fn entries(&self) -> &[SftpEntry] {
        &self.entries
    }

    /// The title of the question the panel is asking, such as the one before a folder
    /// download.
    pub fn question(&self) -> Option<&str> {
        self.dialogs.title()
    }

    /// Answer the confirmation the panel is asking, as its buttons do.
    pub fn answer_question(
        &mut self,
        confirmed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dialogs.answer_confirm(confirmed, window, cx);
    }

    /// Say why a transfer stopped with `error`: cancelled after Cancel, the lost connection,
    /// or the failure itself (`reportStoppedTransfer`).
    fn report_stopped(error: &ApiError, stop: &TransferStop, messages: StopMessages, cx: &mut App) {
        match stopped_transfer(error, stop, messages) {
            StoppedTransfer::Cancelled(message) => notify(Status::Info, message, cx),
            StoppedTransfer::ConnectionLost(message) => notify(Status::Error, message, cx),
            StoppedTransfer::Failed => notify_error(error, cx),
            StoppedTransfer::Silent => {}
        }
    }

    /// `fetchFile` for a program of this computer: the remote `file` goes into a copy here as
    /// it arrives, with progress, and the copy is opened once it is complete. What an
    /// interrupted download of the file received is continued.
    fn open_copy_of(
        &mut self,
        entry: SftpEntry,
        file: String,
        target: muxus_core::api::LocalOpenTarget,
        cx: &mut Context<Self>,
    ) {
        if self.is_busy(cx) {
            Self::warn_busy(cx);
            return;
        }
        let messages = StopMessages {
            cancelled: format!("Cancelled download of {}", entry.name),
            connection_lost: format!("Download of {} stopped: connection lost", entry.name),
        };
        let run = self.start_transfer(
            TransferProgressState::starting(
                TransferDirection::Download,
                entry.name.clone(),
                entry.size,
            ),
            cx,
        );
        let stop = run.stop().clone();
        let SftpServices {
            backend, downloads, ..
        } = services(cx);
        let conn = self.options.conn_id.clone();
        let host = self.options.host_label.clone();
        let name = entry.name.clone();
        cx.spawn(async move |_, cx| {
            let shown = single_file(TransferDirection::Download, name.clone());
            let copy_name = name.clone();
            let copy = cx
                .background_executor()
                .spawn(async move { super::local_open::begin_local_copy(&copy_name) })
                .await;
            let copy = match copy {
                Ok(copy) => copy,
                Err(message) => {
                    cx.update(|cx| {
                        run.end(false, cx);
                        notify(Status::Error, message, cx);
                    });
                    return;
                }
            };
            let executor = cx.background_executor().clone();
            let mut sink = super::local_open::LocalCopySink::new(copy, name.clone(), move |work| {
                executor.spawn(async move { work() })
            });
            let mut resume = DownloadResume::new(&file, &downloads, &stop);
            let mut mtime = None;
            let result = download_to_sink_with_progress(
                async |range| backend.sftp_download_from(&conn, &file, range).await,
                &mut sink,
                &mut resume,
                &stop,
                DownloadEvents {
                    on_head: &mut |stream: &muxus_session::routes::sftp::SftpDownloadStream| {
                        mtime = stream.mtime_ms
                    },
                    on_progress: &mut |progress: ByteProgress| {
                        let state = shown(
                            progress.loaded,
                            progress.total,
                            progress.bytes_per_second,
                            TransferPhase::Transferring,
                        );
                        cx.update(|cx| run.show(state, cx));
                    },
                    on_finalizing: &mut || {},
                },
            )
            .await;
            // Stopped early, it leaves what the file received for its next download, and no
            // copy.
            drop(resume);
            cx.update(|cx| match result {
                Ok(size) => {
                    run.show(shown(size, Some(size), 0., TransferPhase::Complete), cx);
                    if let Some(copied) = sink.into_file() {
                        super::local_open::open_copied_file(
                            super::local_open::CopiedFile {
                                conn_id: conn,
                                remote_path: file,
                                name,
                                host,
                                remote_mtime_ms: mtime,
                                file: copied,
                            },
                            target,
                            cx,
                        );
                    }
                    run.end(true, cx);
                }
                Err(error) => {
                    drop(sink);
                    run.end(false, cx);
                    Self::report_stopped(&error, &stop, messages, cx);
                }
            });
        })
        .detach();
    }

    /// `download`: the file, saved where the user picks. The question comes before the first
    /// byte is asked for.
    fn download(&mut self, row: FileRow, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_busy(cx) {
            Self::warn_busy(cx);
            return;
        }
        // Taken now: a followed terminal can change folders while the file is picked.
        let FileRow {
            entry, path: file, ..
        } = row;
        let target = crate::util::file_dialog::ask_save_path(
            &downloads_dir(),
            &local_file_name(&entry.name),
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let Some(target) = target.await.path().map(Path::to_path_buf) else {
                return;
            };
            let _ = this.update(cx, |this, cx| this.download_to(entry, file, target, cx));
        })
        .detach();
    }

    /// Stream the remote `file` to `target` (`downloadSingleFile`). A file of that name stays
    /// as it is until the download is complete, so one that fails or is cancelled costs
    /// nothing.
    pub fn download_to(
        &mut self,
        entry: SftpEntry,
        file: String,
        target: PathBuf,
        cx: &mut Context<Self>,
    ) {
        if self.is_busy(cx) {
            Self::warn_busy(cx);
            return;
        }
        let messages = StopMessages {
            cancelled: format!("Cancelled download of {}", entry.name),
            connection_lost: format!("Download of {} stopped: connection lost", entry.name),
        };
        let run = self.start_transfer(
            TransferProgressState::starting(
                TransferDirection::Download,
                entry.name.clone(),
                entry.size,
            ),
            cx,
        );
        let stop = run.stop().clone();
        let SftpServices {
            backend, downloads, ..
        } = services(cx);
        let conn = self.options.conn_id.clone();
        let name = entry.name.clone();
        cx.spawn(async move |_, cx| {
            let shown = single_file(TransferDirection::Download, name.clone());
            let loaded = Cell::new(0u64);
            let mut resume = DownloadResume::new(&file, &downloads, &stop);
            let mut sink =
                PickedSink::new(PickedDownload::new(target), off_the_ui_thread(cx)).named(&name);
            let result = download_to_sink_with_progress(
                async |range| backend.sftp_download_from(&conn, &file, range).await,
                &mut sink,
                &mut resume,
                &stop,
                DownloadEvents {
                    on_head: &mut |_| {},
                    on_progress: &mut |progress: ByteProgress| {
                        loaded.set(progress.loaded);
                        let state = shown(
                            progress.loaded,
                            progress.total,
                            progress.bytes_per_second,
                            TransferPhase::Transferring,
                        );
                        cx.update(|cx| run.show(state, cx));
                    },
                    on_finalizing: &mut || {
                        let size = loaded.get();
                        let state = shown(size, Some(size), 0., TransferPhase::Finalizing);
                        cx.update(|cx| run.show(state, cx));
                    },
                },
            )
            .await;
            // Stopped early, it leaves what the file received for its next download, and
            // nothing where it was to be saved.
            drop(resume);
            drop(sink);
            cx.update(|cx| match result {
                Ok(size) => {
                    run.show(shown(size, Some(size), 0., TransferPhase::Complete), cx);
                    notify(Status::Success, format!("Downloaded {name}"), cx);
                    run.end(true, cx);
                }
                Err(error) => {
                    run.end(false, cx);
                    Self::report_stopped(&error, &stop, messages, cx);
                }
            });
        })
        .detach();
    }

    /// `downloadFiles`: several files, or folders with everything in them, into one folder
    /// picked up front, so the app does not ask where to save each file. One file asks where
    /// to save it, as before.
    fn download_files(&mut self, items: Vec<FileRow>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(first) = items.first().cloned() else {
            return;
        };
        if items.len() == 1 && first.entry.kind == SftpEntryType::File {
            self.download(first, window, cx);
            return;
        }
        if self.is_busy(cx) {
            Self::warn_busy(cx);
            return;
        }
        // Taken now: a followed terminal can change folders while the folder is picked.
        let targets: Vec<DownloadTarget> = items
            .into_iter()
            .map(|row| DownloadTarget {
                path: row.path,
                entry: row.entry,
            })
            .collect();
        let folder = crate::util::file_dialog::pick_paths(
            PathPromptOptions {
                files: false,
                directories: true,
                multiple: false,
                prompt: Some("Download".into()),
            },
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let Some(folder) = folder.await.and_then(|paths| paths.into_iter().next()) else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.download_into(targets, folder, window, cx)
            });
        })
        .detach();
    }

    /// Download `targets` into `folder`: files beside the folders recreated there, numbering
    /// names already taken (`downloadFromRemote`).
    pub fn download_into(
        &mut self,
        targets: Vec<DownloadTarget>,
        folder: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(first) = targets.first() else {
            return;
        };
        if self.is_busy(cx) {
            Self::warn_busy(cx);
            return;
        }
        let messages = StopMessages {
            cancelled: "Download cancelled".into(),
            connection_lost: "Download stopped: connection lost".into(),
        };
        let run = self.start_transfer(
            TransferProgressState {
                file_index: Some(0),
                file_count: Some(0),
                ..TransferProgressState::starting(
                    TransferDirection::Download,
                    first.entry.name.clone(),
                    None,
                )
            },
            cx,
        );
        let stop = run.stop().clone();
        let SftpServices {
            backend, downloads, ..
        } = services(cx);
        let conn = self.options.conn_id.clone();
        let (panel, window) = (cx.entity().downgrade(), window.to_async(cx));
        cx.spawn(async move |_, cx| {
            let deps = PanelDownloads {
                backend,
                stop: stop.clone(),
                panel,
                window,
                cx: cx.clone(),
            };
            let result = download_from_remote(
                &conn,
                &targets,
                &folder,
                DownloadOptions {
                    stop: &stop,
                    interrupted: &downloads,
                    places: muxus_ssh::sftp::transfer_queue::Places::shared(),
                    on_progress: &mut |state: &TransferProgressState| {
                        let state = state.clone();
                        cx.update(|cx| run.show(state, cx));
                    },
                    deps: &deps,
                },
            )
            .await;
            let place = folder_name(&folder);
            cx.update(|cx| match result {
                // Declined, or cancelled: what was saved until then stays.
                Ok(None) => run.end(false, cx),
                Ok(Some(result)) if result.cancelled => {
                    run.end(false, cx);
                    notify(
                        Status::Info,
                        download_summary(&result, place.as_deref()),
                        cx,
                    );
                }
                Ok(Some(result)) => {
                    let status = if result.skipped.is_empty() {
                        Status::Success
                    } else {
                        Status::Warning
                    };
                    notify_with_details(
                        status,
                        download_summary(&result, place.as_deref()),
                        (!result.skipped.is_empty()).then(|| result.skipped.join("\n")),
                        cx,
                    );
                    run.end(true, cx);
                }
                Err(error) => {
                    run.end(false, cx);
                    Self::report_stopped(&error, &stop, messages, cx);
                }
            });
        })
        .detach();
    }

    /// `upload`: a drop or a pick of local files into the folder on screen.
    fn upload(
        &mut self,
        payload: DropPayload,
        directory: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_busy(cx) || payload.is_empty() {
            return;
        }
        // Files brought into a folder of this computer are copied, not uploaded.
        let local = self.is_local();
        let direction = if local {
            TransferDirection::Copy
        } else {
            TransferDirection::Upload
        };
        let messages = StopMessages {
            cancelled: if local {
                "Copy cancelled".into()
            } else {
                "Upload cancelled".into()
            },
            connection_lost: "Upload stopped: connection lost".into(),
        };
        let first = payload
            .files
            .first()
            .map(|file| file.relative_path.clone())
            .or_else(|| payload.directories.first().cloned())
            .unwrap_or_else(|| "Upload".into());
        let run = self.start_transfer(
            TransferProgressState {
                file_index: None,
                file_count: None,
                ..TransferProgressState::starting(direction, first, None)
            },
            cx,
        );
        let stop = run.stop().clone();
        let cancel = stop.signal().clone();
        let SftpServices {
            backend, listings, ..
        } = services(cx);
        let conn = self.options.conn_id.clone();
        let directory = directory.unwrap_or_else(|| self.current_path());
        let place = self.place();
        let (panel, window) = (cx.entity().downgrade(), window.to_async(cx));
        let (progress_tx, progress_rx) = async_channel::unbounded::<UploadProgress>();
        let (ask_tx, ask_rx) =
            async_channel::unbounded::<(ConfirmRequest, async_channel::Sender<bool>)>();
        cx.spawn(async move |_, cx| {
            // Progress and replace questions come from the backend's threads.
            let progress_task = cx.spawn({
                let run = run.clone();
                async move |cx| {
                    while let Ok(progress) = progress_rx.recv().await {
                        let state = TransferProgressState {
                            direction,
                            ..TransferProgressState::from_upload(&progress)
                        };
                        cx.update(|cx| run.show(state, cx));
                    }
                }
            });
            let ask_task = cx.spawn(async move |cx| {
                while let Ok((request, reply)) = ask_rx.recv().await {
                    let question = ConfirmOptions {
                        title: request.title,
                        description: Some(request.description),
                        confirm_label: request.confirm_label,
                        destructive: request.destructive,
                        ..ConfirmOptions::default()
                    };
                    let answer = ask_in_pane(&panel, &window, question, cx).await;
                    let _ = reply.try_send(answer.confirmed);
                }
            });
            let result = backend
                .sftp_upload_drop_to(
                    &conn,
                    &directory,
                    payload,
                    place,
                    cancel,
                    move |progress| {
                        let _ = progress_tx.try_send(progress.clone());
                    },
                    move |request| {
                        let ask = ask_tx.clone();
                        Box::pin(async move {
                            let (reply, answer) = async_channel::bounded(1);
                            if ask.send((request, reply)).await.is_err() {
                                return false;
                            }
                            answer.recv().await.unwrap_or(false)
                        })
                    },
                )
                .await;
            drop(ask_task);
            progress_task.await;
            cx.update(|cx| match result {
                Ok(result) => {
                    let summary = upload_summary(result, None);
                    let summary = if local {
                        summary.replacen("Uploaded", "Copied", 1)
                    } else {
                        summary
                    };
                    notify(Status::Success, summary, cx);
                    listings.update(cx, |listings, cx| listings.refresh(&conn, cx));
                    run.end(true, cx);
                }
                Err(error) => {
                    run.end(false, cx);
                    Self::report_stopped(&error, &stop, messages, cx);
                }
            });
        })
        .detach();
    }

    /// The other side of a browser with two; `None` where this one stands alone.
    pub fn set_peer(&mut self, peer: Option<CopyPeer>, cx: &mut Context<Self>) {
        self.peer = peer;
        cx.notify();
    }

    /// "Copy to …": the files and folders among `rows` go to the other side.
    fn send_to_peer(&mut self, rows: Vec<FileRow>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(peer) = self.peer.clone() else {
            return;
        };
        let targets: Vec<DownloadTarget> = rows
            .into_iter()
            .filter(|row| is_file_entry(&row.entry) || is_folder_entry(&row.entry))
            .map(|row| DownloadTarget {
                path: row.path,
                entry: row.entry,
            })
            .collect();
        if !targets.is_empty() {
            (peer.send)(self.side(), targets, window, cx);
        }
    }

    /// "Copy path": where the entries are, one to a line.
    fn copy_paths(&mut self, rows: &[FileRow], cx: &mut Context<Self>) {
        let paths: Vec<String> = rows.iter().map(|row| row.path.clone()).collect();
        let text = copied_paths(
            paths.iter().map(String::as_str),
            self.is_local() && cfg!(windows),
        );
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        let copied = if paths.len() > 1 {
            format!("Copied {} paths.", paths.len())
        } else {
            "Copied the path.".into()
        };
        notify(Status::Success, copied, cx);
    }

    /// `receive`: what the other side sends over, into the folder on show or into the one
    /// named. Between two servers the files pass through this computer.
    pub fn receive(
        &mut self,
        from: CopySide,
        targets: Vec<DownloadTarget>,
        directory: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(first) = targets.first() else {
            return;
        };
        if self.is_busy(cx) {
            Self::warn_busy(cx);
            return;
        }
        let to = self.side();
        let directory = directory.unwrap_or_else(|| self.current_path());
        if let Some(refusal) = copy_refusal(&from, &targets, &to, &directory) {
            notify(Status::Warning, refusal, cx);
            return;
        }
        let messages = StopMessages {
            cancelled: "Copy cancelled".into(),
            connection_lost: "Copy stopped: connection lost".into(),
        };
        let run = self.start_transfer_with(
            TransferProgressState {
                file_index: None,
                file_count: None,
                ..TransferProgressState::starting(
                    TransferDirection::Copy,
                    first.entry.name.clone(),
                    None,
                )
            },
            Some(&from.conn_id),
            cx,
        );
        let stop = run.stop().clone();
        let SftpServices {
            backend, listings, ..
        } = services(cx);
        let (panel, window) = (cx.entity().downgrade(), window.to_async(cx));
        cx.spawn(async move |_, cx| {
            let deps = PanelCopies {
                backend,
                stop: stop.clone(),
                panel,
                window,
                cx: cx.clone(),
            };
            let result = copy_between(
                &from,
                &targets,
                &to,
                &directory,
                CopyOptions {
                    stop: &stop,
                    places: muxus_ssh::sftp::transfer_queue::Places::shared(),
                    on_progress: &mut |state: &TransferProgressState| {
                        let state = state.clone();
                        cx.update(|cx| run.show(state, cx));
                    },
                    deps: &deps,
                },
            )
            .await;
            cx.update(|cx| {
                listings.update(cx, |listings, cx| listings.refresh(&to.conn_id, cx));
                match result {
                    Ok(result) => {
                        let status = if result.cancelled {
                            Status::Info
                        } else if result.skipped.is_empty() {
                            Status::Success
                        } else {
                            Status::Warning
                        };
                        notify_with_details(
                            status,
                            copy_summary(&result, &to.label),
                            (!result.skipped.is_empty()).then(|| result.skipped.join("\n")),
                            cx,
                        );
                        run.end(!result.cancelled, cx);
                    }
                    Err(error) => {
                        run.end(false, cx);
                        Self::report_stopped(&error, &stop, messages, cx);
                    }
                }
            });
        })
        .detach();
    }

    /// Upload files and folders of this computer into `directory`, or into the folder on
    /// show.
    pub fn upload_paths(
        &mut self,
        paths: Vec<PathBuf>,
        directory: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_busy(cx) {
            Self::warn_busy(cx);
            return;
        }
        let task = cx
            .background_executor()
            .spawn(async move { collect_drop(&paths) });
        cx.spawn_in(window, async move |this, cx| {
            let payload = task.await;
            let _ = this.update_in(cx, |this, window, cx| match payload {
                Ok(payload) => this.upload(payload, directory, window, cx),
                Err(error) => notify(Status::Error, error.to_string(), cx),
            });
        })
        .detach();
    }

    fn pick_upload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = crate::util::file_dialog::pick_paths(
            PathPromptOptions {
                files: true,
                directories: false,
                multiple: true,
                prompt: None,
            },
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if let Some(paths) = picked.await
                && !paths.is_empty()
            {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.upload_paths(paths, None, window, cx)
                });
            }
        })
        .detach();
    }

    /// `run`: one remote operation, then a fresh listing. Refused while another operation
    /// runs: its end would clear `busy` under a transfer still going, and the next transfer
    /// would replace (and so cancel) that one.
    fn run(
        &mut self,
        operation: impl std::future::Future<Output = Result<(), ApiError>> + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.is_busy(cx) {
            Self::warn_busy(cx);
            return;
        }
        self.busy = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = operation.await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(()) => this.refresh(cx),
                    Err(error) => notify_error(&error, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn valid_name() -> super::dialogs::Validator {
        Rc::new(|value: &str| {
            clean_relative_path(value)
                .is_empty()
                .then(|| "Enter a name without path separators.".to_string())
        })
    }

    fn mkdir(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_busy(cx) {
            Self::warn_busy(cx);
            return;
        }
        let current = self.current_path();
        let answer = self.dialogs.prompt(
            PromptOptions {
                title: "New folder".into(),
                description: Some(format!("Created in {current}")),
                label: "Folder name".into(),
                confirm_label: "Create".into(),
                validate: Some(Self::valid_name()),
                ..PromptOptions::default()
            },
            QUEUE,
            window,
            cx,
        );
        let backend = services(cx).backend;
        let conn = self.options.conn_id.clone();
        cx.spawn(async move |this, cx| {
            let Some(name) = answer.await else { return };
            let target = join_remote_path(&current, &clean_relative_path(&name));
            let _ = this.update(cx, |this, cx| {
                this.run(
                    async move {
                        backend.sftp_mkdir(&conn, &target, false).await?;
                        Ok(())
                    },
                    cx,
                )
            });
        })
        .detach();
    }

    fn rename(&mut self, row: FileRow, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_busy(cx) {
            Self::warn_busy(cx);
            return;
        }
        let FileRow {
            entry, path: from, ..
        } = row;
        // Beside where it is: in the tree that is the folder it was opened in.
        let current = row_parent_path(&from);
        let answer = self.dialogs.prompt(
            PromptOptions {
                title: format!("Rename {}", entry.name),
                label: "New name".into(),
                initial_value: entry.name.clone(),
                initial_selection: Some(renamed_part(&entry).len()),
                confirm_label: "Rename".into(),
                validate: Some(Self::valid_name()),
                ..PromptOptions::default()
            },
            QUEUE,
            window,
            cx,
        );
        let backend = services(cx).backend;
        let conn = self.options.conn_id.clone();
        cx.spawn(async move |this, cx| {
            let Some(name) = answer.await else { return };
            if name == entry.name {
                return;
            }
            let to = join_remote_path(&current, &clean_relative_path(&name));
            let _ = this.update(cx, |this, cx| {
                this.run(
                    async move {
                        backend.sftp_rename(&conn, &from, &to).await?;
                        Ok(())
                    },
                    cx,
                )
            });
        })
        .detach();
    }

    /// Delete the entries, after asking once for all of them.
    fn remove(&mut self, rows: Vec<FileRow>, window: &mut Window, cx: &mut Context<Self>) {
        if rows.is_empty() {
            return;
        }
        if self.is_busy(cx) {
            Self::warn_busy(cx);
            return;
        }
        // A folder takes what is in it along: nothing below it is deleted a second time.
        let tops = deletion_roots(&rows);
        let Some(first) = tops.first() else {
            return;
        };
        let folders = tops.iter().any(|row| row.entry.kind == SftpEntryType::Dir);
        let from = if self.is_local() {
            "this computer, not moved to its trash"
        } else {
            "the remote host"
        };
        let description = if tops.len() > 1 {
            let refs: Vec<&SftpEntry> = tops.iter().map(|row| &row.entry).collect();
            format!(
                "{} are removed from {from}{}. This cannot be undone.",
                sftp_entry_count(&refs),
                if folders {
                    ", with everything inside the folders"
                } else {
                    ""
                }
            )
        } else if first.entry.kind == SftpEntryType::Dir {
            format!(
                "The folder and everything inside it is removed from {from}. This cannot be undone."
            )
        } else {
            format!("The file is removed from {from}. This cannot be undone.")
        };
        let answer = self.dialogs.confirm(
            ConfirmOptions {
                title: if tops.len() == 1 {
                    format!("Delete {}?", first.entry.name)
                } else {
                    format!("Delete {} items?", tops.len())
                },
                description: Some(description),
                confirm_label: "Delete".into(),
                destructive: true,
                ..ConfirmOptions::default()
            },
            window,
            cx,
        );
        let backend = services(cx).backend;
        let conn = self.options.conn_id.clone();
        cx.spawn(async move |this, cx| {
            if !answer.await.confirmed {
                return;
            }
            let _ = this.update(cx, |this, cx| {
                if !this.is_busy(cx) {
                    this.selection = SftpSelection::default();
                }
                this.run(
                    async move {
                        // A few files at a time; a failure stops the rest.
                        let delete = |path: &str| {
                            let (backend, conn, path) =
                                (backend.clone(), conn.clone(), path.to_string());
                            async move { backend.sftp_delete(&conn, &path).await.map(|_| ()) }
                        };
                        delete_in_turn(
                            &tops,
                            delete,
                            muxus_ssh::sftp::transfer_queue::Places::shared(),
                        )
                        .await
                    },
                    cx,
                )
            });
        })
        .detach();
    }

    /// "Compare with…": the file, read over SFTP, as the compare dialog's first side.
    fn compare_file(&mut self, row: &FileRow, cx: &mut Context<Self>) {
        let path = row.path.clone();
        let conn = self.options.conn_id.clone();
        let host = self
            .options
            .host_label
            .clone()
            .unwrap_or_else(|| "SFTP".into());
        crate::features::compare::open_compare(
            move |backend| async move {
                crate::features::compare::sources::remote_file_compare_text(
                    &backend, &conn, &host, &path,
                )
                .await
            },
            cx,
        );
    }

    fn open_file(&mut self, path: String, cx: &mut Context<Self>) {
        cx.emit(SftpPanelEvent::OpenFile(path));
    }

    fn open_locally(
        &mut self,
        row: FileRow,
        target: muxus_core::api::LocalOpenTarget,
        cx: &mut Context<Self>,
    ) {
        let FileRow {
            entry, path: file, ..
        } = row;
        if self.is_local() {
            // This computer's files open where they are.
            let Some(native) = muxus_ssh::sftp::local::local_native_path(&file, cfg!(windows))
            else {
                return;
            };
            cx.spawn(async move |_, cx| {
                let opened = cx
                    .background_executor()
                    .spawn(async move {
                        super::local_open::open_local_copy(Path::new(&native), &target)
                    })
                    .await;
                if let Err(message) = opened {
                    cx.update(|cx| notify(Status::Error, message, cx));
                }
            })
            .detach();
            return;
        }
        self.open_copy_of(entry, file, target, cx);
    }

    /// "Open with…": the chooser this platform has.
    fn open_with(&mut self, row: FileRow, window: &mut Window, cx: &mut Context<Self>) {
        use super::local_open::OpenWithChooser;
        let entry = row.entry.clone();
        match super::local_open::open_with_chooser() {
            Some(OpenWithChooser::System) => {
                self.open_locally(row, muxus_core::api::LocalOpenTarget::SystemChooser, cx)
            }
            Some(OpenWithChooser::ApplicationList) => {
                // The path is taken now: a followed terminal can change folders
                // while a program is being picked.
                let dialog = cx.new(|cx| {
                    super::open_with::OpenWithDialog::new(entry.name.clone(), window, cx)
                });
                let subscription =
                    cx.subscribe_in(&dialog, window, move |this, _, event, _, cx| {
                        let event = event.clone();
                        this.open_with = None;
                        if let super::open_with::OpenWithEvent::Open(target) = event {
                            this.open_locally(row.clone(), target, cx);
                        }
                        cx.notify();
                    });
                self.open_with = Some((dialog, subscription));
                cx.notify();
            }
            Some(OpenWithChooser::ProgramPicker) => {
                // macOS: an application picked with the native file picker
                // (`chooseLocalProgram`).
                let picked = crate::util::file_dialog::pick_paths(
                    muxus_ui::gpui_kit::PathPromptOptions {
                        files: true,
                        directories: false,
                        multiple: false,
                        prompt: Some("Open".into()),
                    },
                    cx,
                );
                cx.spawn_in(window, async move |this, cx| {
                    let Some(program) = picked.await.and_then(|paths| paths.into_iter().next())
                    else {
                        return;
                    };
                    let _ = this.update(cx, |this, cx| {
                        if let Err(message) = super::local_open::check_picked_program(&program) {
                            super::services::notify(Status::Error, message, cx);
                            return;
                        }
                        let id =
                            format!("{}{}", super::open_with::PICKED_PREFIX, program.display());
                        this.open_locally(
                            row,
                            muxus_core::api::LocalOpenTarget::Application { id },
                            cx,
                        );
                    });
                })
                .detach();
            }
            None => {}
        }
    }

    // --- events --------------------------------------------------------------------------

    /// Files of this computer are dropped here: they go into `directory`, the folder row
    /// under the pointer, or into the folder on show.
    fn on_drop_paths(
        &mut self,
        paths: &ExternalPaths,
        directory: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.list.drop_key = None;
        if self.is_busy(cx) {
            Self::warn_busy(cx);
            return;
        }
        self.upload_paths(paths.paths().to_vec(), directory, window, cx);
    }

    /// Something is dragged across the pane and has moved. The folder row under the pointer
    /// is the one a drop goes into (`folderUnder`): the pane hears of the move before its
    /// rows do, forgets the folder it had, and the row under the pointer names itself with
    /// [`Self::drag_over_folder`]. Once all of them have heard, the pane is drawn again if
    /// the folder is another one.
    fn drag_moved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let before = self.list.drop_key.take();
        cx.defer_in(window, move |this, _, cx| {
            if this.list.drop_key != before {
                cx.notify();
            }
        });
    }

    /// The drag is over the folder row `key`.
    pub(super) fn drag_over_folder(&mut self, key: &str) {
        self.list.drop_key = Some(key.to_string());
    }

    /// A drag starts on `row`: a row outside the selection is dragged alone, and selected.
    /// Returns how many entries the drag carries.
    fn begin_row_drag(&mut self, row: &FileRow, cx: &mut Context<Self>) -> usize {
        if !self.selection.contains(&row.key) {
            self.selection = sftp_context_selection(&self.selection, &row.key);
            cx.notify();
        }
        self.dragged_targets(row).len()
    }

    /// What a drag that started on `row` carries to the other side.
    fn dragged_targets(&self, row: &FileRow) -> Vec<DownloadTarget> {
        let rows = if self.selection.contains(&row.key) {
            self.selected_rows()
        } else {
            vec![row.clone()]
        };
        rows.into_iter()
            .filter(|row| is_file_entry(&row.entry) || is_folder_entry(&row.entry))
            .map(|row| DownloadTarget {
                path: row.path,
                entry: row.entry,
            })
            .collect()
    }

    /// Entries of another pane are dropped here: they are copied into `directory`, or into
    /// the folder on show.
    fn on_drop_rows(
        &mut self,
        dragged: &DraggedRows,
        directory: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(source) = dragged.source.upgrade() else {
            return;
        };
        self.list.drop_key = None;
        if source == cx.entity() {
            return;
        }
        let (from, targets) = {
            let source = source.read(cx);
            (source.side(), source.dragged_targets(&dragged.row))
        };
        self.receive(from, targets, directory, window, cx);
    }

    /// Whether what is dragged may be dropped here: a pane does not take its own entries back.
    fn takes_drop(
        &self,
        cx: &mut Context<Self>,
    ) -> impl Fn(&dyn std::any::Any, &mut Window, &mut App) -> bool + 'static {
        let me = cx.entity_id();
        move |dragged, _, _| {
            dragged
                .downcast_ref::<DraggedRows>()
                .is_none_or(|rows| rows.source.entity_id() != me)
        }
    }

    // --- rendering ------------------------------------------------------------------------

    /// The title row the browser opens with: whose files these are, and the browser's few
    /// actions.
    fn render_header(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let in_sidebar = self.options.in_sidebar;
        // Away from its terminal, the browser says whose files these are.
        let title = match (&self.options.host_label, in_sidebar) {
            (Some(host), true) => host.clone(),
            _ => "File browser".into(),
        };
        let caption = if self.is_local() {
            Some(THIS_COMPUTER)
        } else if in_sidebar && self.options.host_label.is_some() {
            Some("File browser")
        } else {
            None
        };
        panel_header(theme, title, caption, self.header_actions(cx))
    }

    /// The browser's few actions, at the far end of its title row: the second side, filling
    /// the window, and a window of its own.
    pub fn header_actions(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let beside = self.shows_second_side(cx);
        // In a pane's heading the buttons are as small as the heading's own (`PaneHeading`).
        let size = if self.options.headless { 15. } else { 18. };
        let mut sides = self
            .bar_button("sftp-sides", "VerticalSplitOutlined", false, cx)
            .icon_size(size)
            .tooltip(if beside {
                "Hide the second side"
            } else {
                "Show other files beside"
            })
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if beside {
                    this.set_second_side(false, cx);
                } else {
                    this.open_side_picker(event.position(), window, cx);
                }
            }));
        if beside {
            sides = sides.color(muxus_ui::widgets::button::ButtonColor::Primary);
        }
        let mut actions = vec![sides.into_any_element()];
        if self.options.full_toggle {
            let full = self.options.full;
            let icon = if full {
                "CloseFullscreen"
            } else {
                "OpenInFull"
            };
            actions.push(
                self.bar_button("sftp-fill", icon, false, cx)
                    .icon_size(size)
                    .tooltip(if full {
                        "Back to the sidebar (Esc)"
                    } else {
                        "Fill the window"
                    })
                    .on_click(
                        cx.listener(move |_, _, _, cx| cx.emit(SftpPanelEvent::FullChanged(!full))),
                    )
                    .into_any_element(),
            );
        }
        if self.options.opens_in_new_window {
            actions.push(
                self.bar_button("sftp-new-window", "OpenInNewOutlined", false, cx)
                    .icon_size(size)
                    .tooltip("Open file browser in new window")
                    .on_click(cx.listener(|this, _, _, cx| {
                        let path = this.current_path();
                        cx.emit(SftpPanelEvent::OpenInNewWindow(path))
                    }))
                    .into_any_element(),
            );
        }
        actions
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let current = self.current_path();
        div()
            .flex()
            .items_center()
            .gap(px(2.))
            .p(px(6.))
            .child(
                self.bar_button("sftp-parent", "ArrowUpward", current == "/", cx)
                    .tooltip("Parent directory")
                    .on_click(cx.listener(|this, _, window, cx| {
                        let parent = parent_path(&this.current_path());
                        this.navigate(parent, window, cx);
                    })),
            )
            .child(
                self.bar_button("sftp-home", "HomeOutlined", false, cx)
                    .tooltip("Home")
                    .on_click(cx.listener(|this, _, window, cx| {
                        let home = this.home();
                        this.navigate(home, window, cx);
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    // Esc puts back the folder on show in place of what was typed.
                    .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                        if event.keystroke.key != "escape" {
                            return;
                        }
                        let shown = this.current_path();
                        if this.path_input.read(cx).value().as_ref() != shown.as_str() {
                            this.path_input
                                .update(cx, |input, cx| input.set_value(shown, window, cx));
                            cx.stop_propagation();
                        }
                    }))
                    .child(
                        // The toolbar's path: MUI's small outlined field with the input in
                        // JetBrains Mono at 11.5px.
                        FormField::input("sftp-path", &self.path_input)
                            .compact(self.field_height(11.5), 11.5)
                            .mono(11.5)
                            .flexible(),
                    ),
            )
            .child(
                self.bar_button("sftp-refresh", "Refresh", false, cx)
                    .tooltip("Refresh")
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            )
    }

    /// The actions under the path: New folder, Upload, Download and Open in editor, then the
    /// name filter with the hidden-files button. A panel too narrow for both, such as the
    /// browser docked in the sidebar, gives the filter a row of its own.
    fn render_actions(
        &self,
        theme: &Theme,
        narrow: bool,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = theme.palette;
        let busy = self.is_busy(cx);
        let single = self.single_entry();
        let selected = self.selected_entries();
        let downloads: Vec<SftpEntry> = selected
            .iter()
            .filter(|e| downloadable(e))
            .cloned()
            .collect();
        let file_selected = single
            .as_ref()
            .is_some_and(|entry| entry.kind == SftpEntryType::File);
        let download_label = if downloads.len() > 1 {
            format!(
                "Download {} selected {}",
                downloads.len(),
                download_noun(&downloads)
            )
        } else if downloads
            .first()
            .is_some_and(|entry| entry.kind == SftpEntryType::Dir)
        {
            "Download selected folder".into()
        } else {
            "Download selected file".to_string()
        };
        let caption = theme.typography.caption;
        let mut buttons = div()
            .flex()
            .items_center()
            .gap(px(2.))
            .min_w_0()
            .child(
                self.bar_button("sftp-mkdir", "CreateNewFolderOutlined", busy, cx)
                    .tooltip("New folder")
                    .on_click(cx.listener(|this, _, window, cx| this.mkdir(window, cx))),
            )
            .child(
                self.bar_button("sftp-upload", "UploadFileOutlined", busy, cx)
                    .tooltip("Upload files")
                    .on_click(cx.listener(|this, _, window, cx| this.pick_upload(window, cx))),
            )
            .child(
                self.bar_button(
                    "sftp-download",
                    "DownloadOutlined",
                    busy || downloads.is_empty(),
                    cx,
                )
                .tooltip(download_label)
                .on_click(cx.listener(move |this, _, window, cx| {
                    let items: Vec<FileRow> = this
                        .selected_rows()
                        .into_iter()
                        .filter(|row| downloadable(&row.entry))
                        .collect();
                    this.download_files(items, window, cx);
                })),
            )
            .children(self.options.opens_files.then(|| {
                self.bar_button("sftp-edit", "EditOutlined", busy || !file_selected, cx)
                    .tooltip("Open selected file in editor")
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(row) = this.single_row() {
                            this.open_file(row.path, cx);
                        }
                    }))
            }))
            .children(self.render_copy_button(cx));
        if selected.len() > 1 {
            buttons = buttons.child(
                div().ml(px(4.)).min_w_0().child(
                    label(format!("{} selected", selected.len()))
                        .size(caption.size)
                        .line_height(caption.line_height)
                        .color(p.text.secondary),
                ),
            );
        } else if !compact {
            // `flex: 1 1 0`: the hint gives way to the filter before the buttons do.
            buttons = buttons.flex_1().child(
                div().ml(px(4.)).flex_1().min_w_0().child(
                    label(match &self.peer {
                        Some(peer) => format!("Drag to {} to copy", peer.label),
                        None if self.is_local() => String::new(),
                        None => "Drag in to upload · drag out to download".into(),
                    })
                    .size(caption.size)
                    .line_height(caption.line_height)
                    .color(p.text.disabled),
                ),
            );
        }
        let show_hidden = self.shows_hidden_files(cx);
        let filter = div()
            .flex()
            .items_center()
            .gap(px(2.))
            .min_w_0()
            // Esc empties the filter before it reaches anything else.
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && !this.filter.is_empty() {
                    this.clear_filter(window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                FormField::input("sftp-filter", &self.filter_input)
                    .compact(self.field_height(12.), 12.)
                    .placeholder("Filter by name")
                    .start(icon("Search", 16., p.action.active))
                    .flexible(),
            )
            .child(self.render_view_button(cx))
            .child(
                self.bar_button(
                    "sftp-hidden",
                    if show_hidden {
                        "VisibilityOutlined"
                    } else {
                        "VisibilityOffOutlined"
                    },
                    false,
                    cx,
                )
                .tooltip(if show_hidden {
                    "Hide hidden files"
                } else {
                    "Show hidden files"
                })
                .on_click(
                    cx.listener(move |this, _, _, cx| this.set_show_hidden_files(!show_hidden, cx)),
                ),
            );
        let row = div().flex().px(px(6.)).pb(px(6.));
        if narrow {
            row.flex_col()
                .gap(px(6.))
                .child(buttons)
                .child(filter.w_full())
        } else {
            // `flex: 1 1 140px` up to 232px, kept at the end of the row (`ml: auto`).
            row.items_center().gap(px(2.)).child(buttons).child(
                filter
                    .ml_auto()
                    .flex_grow(1.)
                    .flex_shrink(1.)
                    .flex_basis(px(140.))
                    .max_w(px(264.)),
            )
        }
    }

    fn render_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (position, row) = self.menu.clone()?;
        let theme = *cx.theme();
        let entity = cx.entity().downgrade();
        // A right-click inside a selection of several acts on all of them.
        let selected = self.selected_rows();
        let targets = if selected.len() > 1 && self.selection.contains(&row.key) {
            selected
        } else {
            vec![row.clone()]
        };
        let single = targets.len() == 1;
        let is_file = single && row.entry.kind == SftpEntryType::File;
        let downloads: Vec<FileRow> = targets
            .iter()
            .filter(|target| downloadable(&target.entry))
            .cloned()
            .collect();
        let copies: Vec<FileRow> = targets
            .iter()
            .filter(|target| is_file_entry(&target.entry) || is_folder_entry(&target.entry))
            .cloned()
            .collect();
        let is_local = self.is_local();
        // This computer's files open where they are; a host's through a copy.
        let local = is_local || super::local_open::can_open_locally();
        let chooser = super::local_open::open_with_chooser().is_some();
        let mut items: Vec<AnyElement> = Vec::new();
        let close = |this: &mut Self, cx: &mut Context<Self>| {
            this.menu = None;
            cx.notify();
        };
        if single && is_folder_entry(&row.entry) {
            let path = row.path.clone();
            items.push(
                MenuItem::new("sftp-menu-open", "Open")
                    .icon("FolderOpenOutlined")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        close(this, cx);
                        this.navigate(path.clone(), window, cx);
                    }))
                    .into_any_element(),
            );
        }
        if is_file && self.options.opens_files {
            let path = row.path.clone();
            let preview = file_preview_format(&row.entry.name).is_some();
            items.push(
                MenuItem::new(
                    "sftp-menu-edit",
                    if preview { "Preview" } else { "Open in editor" },
                )
                .icon(if preview {
                    "VisibilityOutlined"
                } else {
                    "EditOutlined"
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    close(this, cx);
                    this.open_file(path.clone(), cx);
                }))
                .into_any_element(),
            );
            if local {
                let r = row.clone();
                items.push(
                    MenuItem::new("sftp-menu-default", "Open with default program")
                        .icon("LaunchOutlined")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            close(this, cx);
                            this.open_locally(
                                r.clone(),
                                muxus_core::api::LocalOpenTarget::Default,
                                cx,
                            );
                        }))
                        .into_any_element(),
                );
            }
            if chooser {
                let r = row.clone();
                items.push(
                    MenuItem::new("sftp-menu-open-with", "Open with…")
                        .icon("AppsOutlined")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            close(this, cx);
                            this.open_with(r.clone(), window, cx);
                        }))
                        .into_any_element(),
                );
            }
        }
        if single && is_local {
            let path = row.path.clone();
            items.push(
                MenuItem::new("sftp-menu-reveal", "Show in file manager")
                    .icon("LaunchOutlined")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        close(this, cx);
                        if let Some(native) =
                            muxus_ssh::sftp::local::local_native_path(&path, cfg!(windows))
                        {
                            cx.reveal_path(Path::new(&native));
                        }
                    }))
                    .into_any_element(),
            );
        }
        if !copies.is_empty()
            && let Some(peer) = &self.peer
        {
            let text = if copies.len() > 1 {
                format!("Copy {} items to {}", copies.len(), peer.label)
            } else {
                format!("Copy to {}", peer.label)
            };
            items.push(
                MenuItem::new("sftp-menu-copy-to", text)
                    .icon(peer.arrow)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        close(this, cx);
                        this.send_to_peer(copies.clone(), window, cx);
                    }))
                    .into_any_element(),
            );
        }
        if !downloads.is_empty() {
            let entries: Vec<SftpEntry> = downloads.iter().map(|row| row.entry.clone()).collect();
            let download = if downloads.len() > 1 {
                format!("Download {} {}", downloads.len(), download_noun(&entries))
            } else {
                "Download".into()
            };
            items.push(
                MenuItem::new("sftp-menu-download", download)
                    .icon("DownloadOutlined")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        close(this, cx);
                        this.download_files(downloads.clone(), window, cx);
                    }))
                    .into_any_element(),
            );
        }
        // Compare takes one file, so a selection of several does not offer it.
        if is_file {
            let r = row.clone();
            items.push(
                MenuItem::new("sftp-menu-compare", "Compare with…")
                    .icon("CompareArrows")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        close(this, cx);
                        this.compare_file(&r, cx);
                    }))
                    .into_any_element(),
            );
        }
        if targets.len() < 2 {
            let r = row.clone();
            items.push(
                MenuItem::new("sftp-menu-rename", "Rename…")
                    .icon("DriveFileRenameOutline")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        close(this, cx);
                        this.rename(r.clone(), window, cx);
                    }))
                    .into_any_element(),
            );
        }
        let delete = if targets.len() > 1 {
            format!("Delete {} items…", targets.len())
        } else {
            "Delete…".into()
        };
        let copied = targets.clone();
        items.push(
            MenuItem::new("sftp-menu-delete", delete)
                .icon("DeleteOutlined")
                .destructive()
                .on_click(cx.listener(move |this, _, window, cx| {
                    close(this, cx);
                    this.remove(targets.clone(), window, cx);
                }))
                .into_any_element(),
        );
        items.push(menu::menu_divider(&theme).into_any_element());
        items.push(
            MenuItem::new("sftp-menu-copy-path", "Copy path")
                .icon("ContentCopyOutlined")
                .on_click(cx.listener(move |this, _, _, cx| {
                    close(this, cx);
                    this.copy_paths(&copied, cx);
                }))
                .into_any_element(),
        );
        Some(
            menu::popup(
                position,
                move |_, cx| {
                    let _ = entity.update(cx, |this, cx| {
                        this.menu = None;
                        cx.notify();
                    });
                },
                menu::paper(&theme).children(items),
            )
            .into_any_element(),
        )
    }

    /// What the pane says a drop would do: one of files of this computer, and one of entries
    /// of the other side. They go into the folder under the pointer, or into the one on show.
    pub fn drop_captions(&self) -> (String, String) {
        let into = self
            .drop_folder()
            .map_or_else(|| self.current_path(), str::to_string);
        let from = self
            .peer
            .as_ref()
            .map_or_else(|| "the other side".to_string(), |peer| peer.from.clone());
        let files = if self.is_local() {
            format!("Copy into {into}")
        } else {
            format!("Upload into {into}")
        };
        (files, format!("Copy from {from} into {into}"))
    }

    /// What a drop here would do, while something is dragged over the pane: a frame and a
    /// line of text, so the folders a drop can go into stay in view.
    fn render_drop_overlay(&self, theme: &Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = theme.palette;
        let caption = theme.typography.caption;
        let (files, rows) = self.drop_captions();
        let frame = |text: String| {
            div()
                .absolute()
                .top(px(4.))
                .left(px(4.))
                .right(px(4.))
                .bottom(px(4.))
                .flex()
                .items_end()
                .justify_center()
                .pb(px(12.))
                .border_2()
                .border_dashed()
                .border_color(p.primary.main)
                .rounded(px(16.))
                .invisible()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .max_w(relative(0.9))
                        .px(px(10.))
                        .py(px(4.8))
                        .rounded_full()
                        .bg(p.primary.main)
                        .shadow(muxus_ui::widgets::button::elevation(4, theme))
                        .child(icon("UploadFileOutlined", 16., p.primary.contrast_text))
                        .child(
                            label(text)
                                .size(caption.size)
                                .weight(600.)
                                .line_height(caption.line_height)
                                .color(p.primary.contrast_text),
                        ),
                )
        };
        vec![
            frame(files)
                .group_drag_over::<ExternalPaths>("sftp-drop", |s| s.visible())
                .into_any_element(),
            frame(rows)
                .can_drop(self.takes_drop(cx))
                .group_drag_over::<DraggedRows>("sftp-drop", |s| s.visible())
                .into_any_element(),
        ]
    }

    fn render_resize_grip(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let group: SharedString = "sftp-resize".into();
        let dragging = self.resize.is_some();
        let line = div()
            .absolute()
            .top_0()
            .bottom_0()
            .left(px(2.5))
            .w(px(3.))
            .bg(theme.palette.primary.main);
        let line = if dragging {
            line
        } else {
            line.invisible().group_hover(group.clone(), |s| s.visible())
        };
        div()
            .id("sftp-resize")
            .group(group)
            .absolute()
            .top_0()
            .bottom_0()
            .left(px(-4.))
            .w(px(8.))
            .cursor(CursorStyle::ResizeLeftRight)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    let container = this
                        .container_width
                        .unwrap_or(muxus_ui::zoom::unzoom(window.viewport_size().width));
                    if event.click_count == 2 {
                        this.resize = None;
                        let width = clamp_sftp_panel_width(DEFAULT_SFTP_PANEL_WIDTH, container);
                        this.options.width = width;
                        cx.emit(SftpPanelEvent::WidthChanged(width));
                    } else {
                        this.resize = Some(ResizeDrag {
                            start_x: muxus_ui::zoom::unzoom(event.position.x),
                            start_width: this.options.width,
                            width: this.options.width,
                        });
                    }
                    cx.notify();
                }),
            )
            .child(line)
    }

    /// While resizing, follow the pointer anywhere in the window.
    fn render_resize_tracker(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.resize.as_ref()?;
        let entity = cx.entity().downgrade();
        Some(
            canvas(
                |_, _, _| (),
                move |_, _, window, _| {
                    let moving = entity.clone();
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                        if !phase.bubble() {
                            return;
                        }
                        let _ = moving.update(cx, |this, cx| {
                            let container = this
                                .container_width
                                .unwrap_or(muxus_ui::zoom::unzoom(window.viewport_size().width));
                            if let Some(drag) = &mut this.resize {
                                // The grip is on the left edge: dragging left widens.
                                let delta = muxus_ui::zoom::unzoom(event.position.x) - drag.start_x;
                                drag.width =
                                    clamp_sftp_panel_width(drag.start_width - delta, container);
                                cx.notify();
                            }
                        });
                    });
                    let ending = entity.clone();
                    window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                        if !phase.bubble() {
                            return;
                        }
                        let _ = ending.update(cx, |this, cx| {
                            if let Some(drag) = this.resize.take() {
                                this.options.width = drag.width;
                                cx.emit(SftpPanelEvent::WidthChanged(drag.width));
                                cx.notify();
                            }
                        });
                    });
                },
            )
            .absolute()
            .size_0()
            .into_any_element(),
        )
    }
}

/// What a folder download needs of the panel: the backend, the question before it starts,
/// and the local folder, written off the UI thread.
struct PanelDownloads {
    backend: muxus_session::Backend,
    stop: TransferStop,
    panel: WeakEntity<SftpPanel>,
    window: AsyncWindowContext,
    cx: AsyncApp,
}

/// The progress of a transfer of the one file `name`, from its bytes, speed and phase.
fn single_file(
    direction: TransferDirection,
    name: String,
) -> impl Fn(u64, Option<u64>, f64, TransferPhase) -> TransferProgressState {
    move |loaded, total, bytes_per_second, phase| TransferProgressState {
        direction,
        name: name.clone(),
        loaded,
        total,
        bytes_per_second,
        phase,
        file_index: Some(1),
        file_count: Some(1),
    }
}

/// Asks in the pane while it is there. A transfer goes on without it, and then the window
/// asks.
async fn ask_in_pane(
    panel: &WeakEntity<SftpPanel>,
    window: &AsyncWindowContext,
    question: ConfirmOptions,
    cx: &AsyncApp,
) -> ConfirmAnswer {
    let asked = panel.update_in(&mut window.clone(), |this, window, cx| {
        this.dialogs.confirm(question.clone(), window, cx)
    });
    match asked {
        Ok(answer) => answer.await,
        Err(_) => {
            let answer = cx.update(|cx| super::local_open::ask(question, cx));
            answer.await
        }
    }
}

/// What a copy between two sides needs from the app.
struct PanelCopies {
    backend: muxus_session::Backend,
    stop: TransferStop,
    panel: WeakEntity<SftpPanel>,
    window: AsyncWindowContext,
    cx: AsyncApp,
}

impl CopyDeps for PanelCopies {
    async fn list(&self, conn_id: &str, path: &str) -> Result<SftpListResponse, ApiError> {
        self.backend.sftp_list(conn_id, path).await
    }

    async fn mkdir(&self, conn_id: &str, path: &str) -> Result<(), ApiError> {
        self.backend.sftp_mkdir(conn_id, path, true).await?;
        Ok(())
    }

    async fn copy(
        &self,
        conn_id: &str,
        request: SftpCopyRequest,
        on_progress: &mut dyn FnMut(ByteProgress),
    ) -> Result<(), ApiError> {
        enum Step {
            Progress(ByteProgress),
            Done(Result<(), ApiError>),
        }
        // The backend reports from its own threads.
        let (sent, arrived) = async_channel::unbounded::<ByteProgress>();
        let copy = self.backend.sftp_copy(
            conn_id,
            request,
            self.stop.signal().clone(),
            move |progress| {
                let _ = sent.try_send(progress);
            },
        );
        let mut copy = std::pin::pin!(copy);
        loop {
            let done = async { Step::Done((&mut copy).await.map(|_| ())) };
            let progress = async {
                match arrived.recv().await {
                    Ok(progress) => Step::Progress(progress),
                    Err(_) => std::future::pending().await,
                }
            };
            match done.or(progress).await {
                Step::Progress(progress) => on_progress(progress),
                Step::Done(result) => {
                    while let Ok(progress) = arrived.try_recv() {
                        on_progress(progress);
                    }
                    return result;
                }
            }
        }
    }

    async fn confirm(&self, question: ConfirmOptions) -> ConfirmAnswer {
        ask_in_pane(&self.panel, &self.window, question, &self.cx).await
    }
}

impl DownloadDeps for PanelDownloads {
    async fn list(&self, conn_id: &str, path: &str) -> Result<SftpListResponse, ApiError> {
        self.backend.sftp_list(conn_id, path).await
    }

    async fn download(
        &self,
        conn_id: &str,
        path: &str,
        output: &Path,
        resume: &mut DownloadResume,
        progress: FileProgress<'_>,
    ) -> Result<u64, ApiError> {
        // Beside the empty file first, which the bytes replace once all of them are here.
        let mut sink = PickedSink::new(PickedDownload::new(output), off_the_ui_thread(&self.cx));
        download_to_sink_with_progress(
            async |range| self.backend.sftp_download_from(conn_id, path, range).await,
            &mut sink,
            resume,
            &self.stop,
            DownloadEvents {
                on_head: &mut |_| {},
                on_progress: progress.on_progress,
                on_finalizing: progress.on_finalizing,
            },
        )
        .await
    }

    async fn confirm(&self, question: DownloadQuestion) -> bool {
        let question = ConfirmOptions {
            title: question.title,
            description: Some(question.description),
            confirm_label: question.confirm_label,
            ..ConfirmOptions::default()
        };
        ask_in_pane(&self.panel, &self.window, question, &self.cx)
            .await
            .confirmed
    }

    async fn create_folder(&self, parent: &Path, name: &str) -> std::io::Result<PathBuf> {
        let (parent, name) = (parent.to_path_buf(), name.to_string());
        self.cx
            .background_executor()
            .spawn(async move { create_folder_in(&parent, &name) })
            .await
    }

    async fn new_file(&self, folder: &Path, name: &str) -> std::io::Result<PathBuf> {
        let (folder, name) = (folder.to_path_buf(), name.to_string());
        self.cx
            .background_executor()
            .spawn(async move { new_file_in(&folder, &name) })
            .await
    }

    async fn remove_if_empty(&self, file: &Path) {
        let file = file.to_path_buf();
        self.cx
            .background_executor()
            .spawn(async move { remove_if_empty(&file) })
            .await
    }
}

/// Where a download writes its file: off the UI thread.
fn off_the_ui_thread(cx: &AsyncApp) -> impl Fn(SinkWork) -> Task<SinkOutcome> + use<> {
    let executor = cx.background_executor().clone();
    move |work| executor.spawn(async move { work() })
}

/// Rows being dragged out of a pane: onto the other side, which copies them, or out of the
/// window, where a single file downloads (`files-drag.ts`).
pub(super) struct DraggedRows {
    /// The pane the drag started in, which does not take its own entries back.
    source: WeakEntity<SftpPanel>,
    /// The row it started on: with the selection it is in, or alone.
    row: FileRow,
    /// Out of the window, a single file downloads where it is dropped.
    out: Option<DraggedFile>,
}

/// A file row being dragged out of the window.
struct DraggedFile {
    conn_id: String,
    ticket: String,
    name: String,
    /// Where the downloaded copy goes (it appears there once complete).
    local: Rc<std::cell::RefCell<Option<PathBuf>>>,
}

impl DraggedFile {
    fn fetch(&self, cx: &mut App) {
        let root = super::local_open::local_copy_root();
        let Ok(pending) = super::local_open::create_pending_local_copy(&root, &self.name) else {
            return;
        };
        *self.local.borrow_mut() = Some(pending.file.clone());
        let backend = services(cx).backend;
        let (conn, ticket) = (self.conn_id.clone(), self.ticket.clone());
        cx.spawn(async move |cx| {
            let bytes = match backend.sftp_drag_download(&conn, &ticket).await {
                Ok(stream) => stream.read_all().await.ok(),
                Err(_) => None,
            };
            cx.background_executor()
                .spawn(async move {
                    use std::io::Write;
                    let mut pending = pending;
                    match bytes {
                        Some(bytes) if pending.handle.write_all(&bytes).is_ok() => {
                            let _ = pending.finish();
                        }
                        _ => pending.discard(),
                    }
                })
                .await;
        })
        .detach();
    }
}

/// What follows the pointer while a file row is dragged.
struct DragPreview {
    name: String,
}

impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.theme().palette;
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(8.))
            .py(px(4.))
            .rounded(px(6.))
            .bg(p.background_paper)
            .border_1()
            .border_color(p.divider)
            .child(file_type_icon(&self.name, SftpEntryType::File))
            .child(
                label(self.name.clone())
                    .size(12.)
                    .line_height(17.16)
                    .color(p.text.primary)
                    .no_truncate(),
            )
    }
}

/// The title row a sidebar panel opens with (`PanelHeader`): what it shows, and its few
/// actions. It is as tall as a pane's tab strip and ends on the same hairline, so the line
/// under it carries on across the gap into the panes.
pub fn panel_header(
    theme: &Theme,
    title: impl Into<SharedString>,
    caption: Option<&'static str>,
    actions: Vec<AnyElement>,
) -> muxus_ui::gpui_kit::Div {
    let p = theme.palette;
    let subtitle2 = theme.typography.subtitle2;
    let small = theme.typography.caption;
    let mut row = div()
        .flex()
        .flex_none()
        .items_center()
        .h(px(muxus_ui::theme::layout::TAB_STRIP_HEIGHT))
        .pl(px(12.))
        .pr(px(6.))
        .gap(px(2.))
        .border_b_1()
        .border_color(p.divider)
        .child(
            div()
                .mr(px(6.))
                .child(icon("FolderOpenOutlined", 18., p.primary.main)),
        )
        .child(
            div().flex_1().min_w_0().flex().child(
                label(title)
                    .size(subtitle2.size)
                    .weight(subtitle2.weight)
                    .line_height(subtitle2.line_height)
                    .color(p.text.primary)
                    .grow(),
            ),
        );
    if let Some(text) = caption {
        row = row.child(
            div().mr(px(4.)).child(
                label(text)
                    .size(small.size)
                    .line_height(small.line_height)
                    .color(p.text.secondary)
                    .no_truncate(),
            ),
        );
    }
    row.children(actions)
}

/// `saveDownload`: the save dialog Electron shows for a download, then the file. `name`
/// comes from the server: it is cleaned, so it cannot point outside the downloads folder
/// (the dialog's suggestion, or the folder itself when no dialog can be shown).
pub fn save_bytes(name: String, bytes: Vec<u8>, cx: &mut App) {
    let name = local_file_name(&name);
    let directory = downloads_dir();
    let target = crate::util::file_dialog::ask_save_path(&directory, &name, cx);
    cx.spawn(async move |cx| {
        let target = target.await;
        let Some(path) = target.path().map(Path::to_path_buf) else {
            return;
        };
        let written = std::fs::write(&path, &bytes);
        cx.update(|cx| match written {
            Ok(()) => notify(Status::Success, format!("Downloaded {name}"), cx),
            Err(error) => notify(Status::Error, format!("Could not save {name}: {error}"), cx),
        });
    })
    .detach();
}

/// The user's downloads folder (`XDG_DOWNLOAD_DIR`, else `~/Downloads`, else home).
pub fn downloads_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_DOWNLOAD_DIR")
        && !dir.is_empty()
    {
        return PathBuf::from(dir);
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let downloads = home.join("Downloads");
    if downloads.is_dir() { downloads } else { home }
}

impl Render for SftpPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.stops.start_frame();
        if let Some(value) = self.pending_input.take() {
            self.path_input
                .update(cx, |input, cx| input.set_value(value, window, cx));
        }
        self.sync_sides(window, cx);
        if !cx.has_active_drag() {
            // A drag that left the window without a drop.
            self.list.drop_key = None;
        }
        let theme = self.theme(cx);
        let p = theme.palette;
        let pane = self.options.pane;
        let fills = pane || self.options.fill || self.options.in_sidebar;
        let beside = self.shows_second_side(cx);
        let width = self
            .resize
            .as_ref()
            .map_or(self.options.width, |drag| drag.width);
        let measured = self
            .body_bounds
            .get()
            .map(|bounds| muxus_ui::zoom::unzoom(bounds.size.width));
        let inline_size = if fills {
            measured.unwrap_or(width)
        } else {
            width - 1.
        };
        let narrow = inline_size < NARROW_PANEL_WIDTH;
        let compact = inline_size < COMPACT_PANEL_WIDTH;
        let conn = self.options.conn_id.clone();
        let terminal_upload = self
            .options
            .terminal_uploads
            .then(|| {
                services(cx)
                    .transfers
                    .read(cx)
                    .get(&terminal_slot(&conn))
                    .cloned()
            })
            .flatten();

        let mut root = div()
            .id("sftp-panel")
            .key_context("SftpPanel")
            .track_focus(&self.focus)
            .relative()
            .flex()
            .flex_col()
            .h_full()
            .bg(if self.options.in_sidebar {
                p.sidebar
            } else {
                p.background_paper
            })
            .font_family(fonts::UI)
            .text_color(p.text.primary);
        root = if pane {
            // One side of two: they share the room.
            root.flex_1().min_w_0().min_h_0()
        } else if fills {
            root.flex_none().w(relative(1.))
        } else {
            root.flex_none()
                .w(px(width))
                .max_w(relative(0.7))
                .border_l_1()
                .border_color(p.divider)
                .child(self.render_resize_grip(&theme, cx))
        };
        if !pane && !self.options.headless {
            root = root.child(self.render_header(&theme, cx));
        }
        // The files of one side: what is dropped on them is uploaded there.
        let mut column = div()
            .group("sftp-drop")
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .can_drop(self.takes_drop(cx))
            .on_drag_move(
                cx.listener(|this, _: &DragMoveEvent<ExternalPaths>, window, cx| {
                    this.drag_moved(window, cx)
                }),
            )
            .on_drag_move(
                cx.listener(|this, _: &DragMoveEvent<DraggedRows>, window, cx| {
                    this.drag_moved(window, cx)
                }),
            )
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.on_drop_paths(paths, None, window, cx)
            }))
            .on_drop(cx.listener(|this, dragged: &DraggedRows, window, cx| {
                this.on_drop_rows(dragged, None, window, cx)
            }));
        if pane || beside {
            column = column.child(self.render_pane_title(&theme, cx));
        }
        column = column
            .child(self.render_toolbar(cx))
            .child(self.render_actions(&theme, narrow, compact, cx));
        let transfer = services(cx)
            .transfers
            .read(cx)
            .get(&self.transfer_slot())
            .cloned();
        if let Some(transfer) = &transfer {
            let mut bar = TransferProgress::new("sftp-transfer", transfer.state.clone())
                .on_cancel(cx.listener(|this, _, _, cx| this.cancel_transfer(cx)));
            if let Some(host) = &transfer.host {
                bar = bar.host(host.clone());
            }
            column = column.child(div().mx(px(6.)).mb(px(6.)).child(bar));
        }
        if let Some(upload) = terminal_upload {
            let (slot, id) = (upload.slot.clone(), upload.id);
            let bar = TransferProgress::new("sftp-terminal-upload", upload.state.clone())
                .on_cancel(move |_, _, cx| cancel_file_transfer(&slot, id, cx));
            column = column.child(div().mx(px(6.)).mb(px(6.)).child(bar));
        }
        let probe = self.body_bounds.clone();
        let mut body = div()
            .id("sftp-listing")
            .track_focus(&self.listing_focus)
            .on_key_down(cx.listener(Self::on_listing_key))
            // Empty space below the rows clears the selection, as in a file manager (a row's
            // click stops here).
            .on_click(cx.listener(|this, _, _, cx| {
                if !this.selection.is_empty() {
                    this.selection = SftpSelection::default();
                    cx.notify();
                }
            }))
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .child(
                canvas(move |bounds, _, _| probe.set(Some(bounds)), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            );
        if (self.listing.fetching || self.busy) && transfer.is_none() {
            let grid = self.view(cx).is_grid();
            body = body.child(
                div()
                    .absolute()
                    .top(px(if grid { 8. } else { 6. }))
                    .right(px(12.))
                    .child(CircularProgress::new("sftp-spinner", 16., p.primary.main)),
            );
        }
        body = if let Some(error) = &self.listing.error {
            let body2 = theme.typography.body2;
            body.child(
                div().p(px(16.)).child(
                    muxus_ui::label::paragraph(error.clone())
                        .size(body2.size)
                        .line_height(body2.line_height)
                        .color(p.error.main),
                ),
            )
        } else {
            body.child(self.render_listing(&theme, window, cx))
        };
        column = column.child(body);
        if self.options.follow_toggle {
            let follow = self.options.follow_terminal_folder;
            column = column.child(
                div()
                    .flex()
                    .items_center()
                    .px(px(6.))
                    .py(px(2.))
                    .border_t_1()
                    .border_color(p.divider)
                    .child(
                        Checkbox::new("sftp-follow", follow)
                            .small()
                            .focus_handle(&self.stops.stop(
                                "sftp-follow",
                                !self.options.follow_terminal_folder_unavailable,
                                cx,
                            ))
                            .disabled(self.options.follow_terminal_folder_unavailable)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.set_follow_terminal_folder(!follow, window, cx);
                                cx.emit(SftpPanelEvent::FollowTerminalFolder(!follow));
                            })),
                    )
                    .child(
                        label("Follow terminal folder")
                            .size(12.)
                            .line_height(12. * 1.5)
                            .color(p.text.primary)
                            .no_truncate(),
                    ),
            );
        }
        column = column.children(self.render_drop_overlay(&theme, cx));
        root = if beside {
            root.child(self.render_sides(column.into_any_element(), &theme, cx))
        } else {
            root.child(column)
        };
        if let Some(picker) = self.render_side_picker(cx) {
            root = root.child(picker);
        }
        if let Some(menu) = self.render_menu(cx) {
            root = root.child(menu);
        }
        if let Some(menu) = self.render_view_menu(cx) {
            root = root.child(menu);
        }
        if let Some(tracker) = self.render_resize_tracker(cx) {
            root = root.child(tracker);
        }
        if let Some((dialog, _)) = &self.open_with {
            root = root.child(dialog.clone());
        }
        if let Some(dialog) = self.dialogs.render(QUEUE, window, cx) {
            root = root.child(dialog);
        }
        // A button that got the keyboard back and is not there any more leaves it to the
        // list (`focus_again`).
        if let Some(given) = self.given_back.take()
            && given.is_focused(window)
            && !self.stops.drawn(&given)
        {
            self.focus_listing(window, cx);
        }
        root
    }
}

mod listing;
mod sides;
#[cfg(test)]
mod tests;
