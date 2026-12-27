//! `components/HostMonitorViewImpl.tsx`: the host monitor as an element a window mounts
//! in a tab. The window feeds it what it reads of the window ([`MonitorInput`]) and the
//! host lists ([`MonitorCatalog`]), and does what it asks for ([`HostMonitorEvent`]).

use std::collections::{HashMap, HashSet};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use muxus_core::api::{SavedHostProfile, SshHostEntry};
use muxus_core::host_monitor::{
    DEFAULT_HOST_MONITOR_INTERVAL_MS, HOST_MONITOR_INTERVALS_MS, HostMonitorClientMessage,
    HostMonitorServerMessage, MonitoredHost,
};
use muxus_session::Backend;
use muxus_session::stats::monitor::HostMonitorHandle;
use muxus_session::stats::view::{MeterLevel, meter_level};
use muxus_ui::color::try_hex;
use muxus_ui::gpui_kit::base::input::{InputEvent, InputState};
use muxus_ui::gpui_kit::{
    Anchor, AnyElement, App, AppContext, Bounds, ClickEvent, ClipboardItem, Context, Div,
    DragMoveEvent, ElementId, EmptyView, Entity, EventEmitter, FocusHandle, InteractiveElement,
    IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, ParentElement, Pixels, Point, Render,
    ScrollEvent, ScrollHandle, StatefulInteractiveElement, Styled, Subscription, Task, Window, div,
    point, px,
};
use muxus_ui::host_icon::host_icon;
use muxus_ui::host_name::host_name;
use muxus_ui::icon::{SMALL, icon};
use muxus_ui::label::{Truncation, label, paragraph};
use muxus_ui::text::measure_text;
use muxus_ui::theme::{ActiveTheme, Status, Theme, fonts, layout};
use muxus_ui::widgets::form_field::{FieldBody, FormField};
use muxus_ui::widgets::list::{ListItemButton, list_item_text};
use muxus_ui::widgets::menu::{self, MenuItem};
use muxus_ui::widgets::meter::{clamped, meter_fill};
use muxus_ui::widgets::scrollbar::{self, page_toward, scrolled_for_thumb_top, thumb_geometry};
use muxus_ui::widgets::tooltip::{AnchorBounds, Placement, Tooltip, bounds_probe, follow_anchor};
use muxus_ui::widgets::tooltip_lines::LinesTooltip;
use muxus_ui::widgets::transition::{Eased, ease};
use muxus_ui::widgets::typography::{self, VariantExt};
use muxus_ui::widgets::{
    Button, ButtonColor, Checkbox, CircularProgress, IconButton, UsageLevel, usage_meter,
};
use muxus_ui::zoom::unzoom;

use super::columns::{
    DEFAULT_MONITOR_COLUMNS, DEFAULT_MONITOR_SORT, MONITOR_COLUMNS, MonitorColumn, MonitorSort,
    MonitorSortKey, next_monitor_sort, with_monitor_column,
};
use super::keep::{KeptHosts, KeptHostsEvent, keepable};
use super::layout::{TableTracks, Track, scrolled_into_view, table_tracks};
use super::model::{
    LATENCY_CRITICAL_MS, LATENCY_WARNING_MS, MonitorCell, MonitorColumnText, is_monitor_interval,
    monitor_cell, monitor_interval_label, sort_monitor_rows,
};
use super::pace::{TooltipDelay, TooltipPace};
use super::rows::{
    MonitorRow, NoteAction, NoteTone, RowNote, build_monitor_rows, forced_connections,
    monitor_row_matches, row_is_stale, row_note,
};
use super::stream::MonitorStore;
use crate::features::environments::model::{
    EnvironmentHost, environment_host_for_managed, environment_host_for_profile,
};
use crate::features::forwarding::start::{DialAnswer, DialPrompt};
use crate::hosts::managed::{ManagedHostGroup, group_managed_hosts, managed_host_key};
use crate::model::{SessionProfile, SshProfile};

const ROW_HEIGHT: f32 = 30.;
const HEADER_HEIGHT: f32 = 28.;
/// `px: 1.25` beside a cell's content.
const CELL_PADDING: f32 = 10.;
/// `<UsageMeter sx={{ width: 44 }} />`.
const METER_WIDTH: f32 = 44.;
/// `<UsageMeter />` is 4px tall.
const METER_HEIGHT: f32 = 4.;
/// The line of a host's name: 13px type on a line as tall as the type.
const NAME_LINE: f32 = 16.;
/// The gap between a meter and its number, and between the parts of the host cell.
const CELL_GAP: f32 = 6.;
/// The mono size of numbers and the size of text in a cell.
const CELL_TEXT: f32 = 12.;
/// The size of the interval field's text and of its options (`fontSize: 13`).
const INTERVAL_TEXT: f32 = 13.;
/// The size of what the Columns menu says under a column's name.
const COLUMN_HINT: f32 = 11.;
/// The type of a host in the list of Keep connected, and of what is said under it.
const KEEP_NAME: f32 = 13.;
const KEEP_NOTE: f32 = 11.;
/// The box of a small checkbox with 4px around it, and the 1px between two lines of a list.
const KEEP_BOX: f32 = SMALL + 8.;
const LIST_GAP: f32 = 1.;
/// The line of a folder's name in that list (`lineHeight: '26px'`).
const KEEP_GROUP: f32 = 26.;
/// A row's buttons: three of 24px with 4px beside them.
const ACTION_SIZE: f32 = 24.;
const ACTIONS_WIDTH: f32 = 3. * ACTION_SIZE + 8.;
/// The sort arrow of a header, which keeps its room while hidden.
const SORT_ARROW: f32 = 16.;
/// An ad-hoc target on the keep-connected list, which no sidebar host stands for.
const TARGET_KEY: &str = "target:";
/// What the workloads panel is called (`ENVIRONMENTS_PANEL_LABEL`).
const ENVIRONMENTS_PANEL_LABEL: &str = "Workloads";
/// The buttons of a row that is neither kept nor under the pointer, and how long they take
/// to change (`opacity: 0.55`, `transition: 'opacity 120ms ease'`).
pub const ACTIONS_OPACITY: f32 = 0.55;
pub const ACTIONS_FADE_MS: u64 = 120;
/// The themed scrollbar's thickness (`layout.scrollbarSize`), which a table too wide for
/// its pane gives up along its lower edge.
pub const SIDEWAYS_SCROLLBAR: f32 = 10.;

/// The monitor's preferences, as `client-state.json` keeps them: `monitorColumns`,
/// `monitorSort`, `monitorIntervalMs` and `monitorKeptHosts`.
#[derive(Debug, Clone, PartialEq)]
pub struct MonitorPrefs {
    pub columns: Vec<MonitorColumn>,
    pub sort: MonitorSort,
    pub interval_ms: u32,
    /// Host keys; an ad-hoc target is `target:<what was dialed>`.
    pub kept_hosts: Vec<String>,
}

impl Default for MonitorPrefs {
    fn default() -> Self {
        Self {
            columns: DEFAULT_MONITOR_COLUMNS.to_vec(),
            sort: DEFAULT_MONITOR_SORT,
            interval_ms: DEFAULT_HOST_MONITOR_INTERVAL_MS,
            kept_hosts: Vec::new(),
        }
    }
}

/// A tab of the window, as far as "go to its tab" needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorTab {
    pub id: String,
    /// The connection the tab's session runs over.
    pub conn_id: Option<String>,
    /// A shell on this computer that entered no container or VM.
    pub plain_local: bool,
}

/// What the monitor reads of its window.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MonitorInput {
    /// The tab is the one shown, in a window that is. A monitor nobody looks at reads
    /// nothing.
    pub visible: bool,
    pub prefs: MonitorPrefs,
    /// The SSH keepalive preference, sent with the monitor's own dials.
    pub keepalive_seconds: f64,
    pub tabs: Vec<MonitorTab>,
}

/// The host lists the sidebar shows, which name the monitor's rows.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MonitorCatalog {
    pub ssh_hosts: Vec<SshHostEntry>,
    pub saved_profiles: Vec<SavedHostProfile>,
    /// Every ssh_config file read, the root first.
    pub files: Vec<String>,
    pub root_file: Option<String>,
}

/// What the monitor asks of its window.
#[derive(Debug, Clone)]
pub enum HostMonitorEvent {
    /// The user changed a preference; the view already shows it.
    PrefsChanged(MonitorPrefs),
    /// "Go to its tab".
    ActivateTab(String),
    /// A plain terminal on this computer (`openLocalTerminal(undefined, { plain: true })`).
    OpenLocalTerminal,
    /// A session to a host (`openSessionProfile(profile, label, color)`).
    OpenSession {
        profile: SshProfile,
        label: String,
        color: Option<String>,
    },
    /// Show the host in the workloads panel (`showHostEnvironments`).
    ShowEnvironments(EnvironmentHost),
    /// A connection the user started by hand asks a sign-in question; answer on `reply`.
    Prompt {
        prompt: DialPrompt,
        reply: async_channel::Sender<DialAnswer>,
    },
}

/// A menu or popover of the monitor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MonitorMenu {
    Interval,
    Columns,
    KeepConnected,
    /// The menu of the row with this id.
    Row(String),
}

/// What the stream was last asked for.
#[derive(Debug, Clone, PartialEq)]
struct Watching {
    interval_ms: u32,
    gpu: bool,
    force: Vec<String>,
}

impl Watching {
    fn message(&self) -> HostMonitorClientMessage {
        HostMonitorClientMessage::Watch {
            interval_ms: f64::from(self.interval_ms),
            gpu: self.gpu.then_some(true),
            force: (!self.force.is_empty()).then(|| self.force.clone()),
        }
    }
}

struct Stream {
    handle: HostMonitorHandle,
    watching: Watching,
    _reader: Task<()>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowAction {
    /// The session that is already open, or a new one.
    Open,
    GoToTab,
    NewTerminal,
    ShowEnvironments,
    CopyAddress,
    ToggleKeep,
    Note(NoteAction),
}

#[derive(Debug, Clone, PartialEq)]
enum Hovered {
    Name(String),
    Header(MonitorSortKey),
}

/// Where a row's menu opens: under its "…" button, or where the pointer pressed.
#[derive(Clone)]
enum RowMenuAt {
    Button(AnchorBounds),
    Pointer(Point<Pixels>),
}

struct RowMenu {
    at: RowMenuAt,
    row: String,
}

/// What tells whether the keyboard is on something of a row (`:focus-within`): its
/// buttons, or the button of what it says in place of numbers.
struct RowFocus {
    actions: FocusHandle,
    note: FocusHandle,
    _watch: [Subscription; 4],
}

impl RowFocus {
    fn within(&self, window: &Window, cx: &App) -> bool {
        self.actions.contains_focused(window, cx) || self.note.contains_focused(window, cx)
    }
}

/// `holder` tells through `focus` whether the keyboard is on something in it, and never
/// takes the keyboard itself: a press beside what it holds leaves it where it is.
fn holds_focus(holder: Div, focus: Option<&FocusHandle>) -> Div {
    match focus {
        Some(focus) => holder
            .track_focus(focus)
            .on_any_mouse_down(|_, window, _| window.prevent_default()),
        None => holder,
    }
}

pub struct HostMonitorView {
    backend: Backend,
    input: MonitorInput,
    catalog: MonitorCatalog,
    /// The host lists have been read: only then is the keep-connected list resolved.
    catalog_ready: bool,
    groups: Vec<ManagedHostGroup>,
    /// Every SSH host of the sidebar, by key: what the keep-connected list can name.
    sidebar_hosts: HashMap<String, EnvironmentHost>,
    /// The keep-connected list, resolved to hosts that still exist.
    kept_hosts: Vec<EnvironmentHost>,
    kept: Entity<KeptHosts>,
    store: MonitorStore,
    stream: Option<Stream>,
    /// Rows the user told to read although nothing ran a command there yet.
    asked: HashSet<String>,
    filter: Entity<InputState>,
    keep_filter: Entity<InputState>,
    interval_open: bool,
    interval_anchor: AnchorBounds,
    columns_open: bool,
    columns_anchor: AnchorBounds,
    keep_open: bool,
    keep_anchor: AnchorBounds,
    row_menu: Option<RowMenu>,
    /// The "…" button of each row, under which its menu opens.
    more_anchors: HashMap<String, AnchorBounds>,
    hovered: Option<Hovered>,
    /// The row under the pointer: its buttons are at full strength.
    hovered_row: Option<String>,
    /// By row; a row that holds the keyboard has its buttons at full strength too.
    row_focus: HashMap<String, RowFocus>,
    /// How strong each row's buttons are drawn, on their way to where they belong.
    action_fades: HashMap<String, Eased>,
    /// How full each meter is drawn, on its way to what was read last.
    meter_fills: HashMap<(String, MonitorColumn), Eased>,
    tooltips: TooltipPace,
    rows_scroll: ScrollHandle,
    /// How far the numbers are scrolled sideways under the host and the buttons.
    scroll_x: f32,
    max_scroll_x: f32,
    /// Where along the thumb of the sideways scrollbar the pointer holds it.
    scroll_grab: Option<f32>,
    table_bounds: AnchorBounds,
    /// The column that was just ticked: the table scrolls to it.
    added_column: Option<MonitorColumn>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<HostMonitorEvent> for HostMonitorView {}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0)
}

/// The icon chosen for the host a session was opened from (`useSessionHostIcon`).
fn chosen_host_icon<'a>(
    profile: &SshProfile,
    ssh_hosts: &'a [SshHostEntry],
    saved_profiles: &'a [SavedHostProfile],
) -> Option<&'a str> {
    if let Some(id) = &profile.profile_id {
        return saved_profiles
            .iter()
            .find(|saved| &saved.id == id)
            .and_then(|saved| saved.metadata.icon.as_deref());
    }
    if profile.use_config == Some(false) {
        return None;
    }
    ssh_hosts
        .iter()
        .rev()
        .filter(|host| host.aliases.contains(&profile.target))
        .find_map(|host| host.metadata.as_ref()?.icon.as_deref())
}

/// Where Chrome puts the top of an item `height` px tall that is centred in `within` px:
/// on a whole pixel, so where the room above is half a pixel short of one, half a pixel
/// below the middle. The reference pictures have every row and the toolbar this way.
fn centred(within: f32, height: f32) -> f32 {
    ((within - height) / 2.).round()
}

/// The top of an item in a row's cell, which is a pixel shorter than the row: its rule.
fn in_row(height: f32) -> Pixels {
    px(centred(ROW_HEIGHT - 1., height))
}

/// Where MUI puts a popover: on whole pixels (`Math.round` of the corner it opens from).
fn whole(position: Point<Pixels>) -> Point<Pixels> {
    point(
        px(unzoom(position.x).round()),
        px(unzoom(position.y).round()),
    )
}

/// A length as GPUI lays it out: on whole device pixels.
fn device_pixels(length: f32, window: &Window) -> f32 {
    let scale = window.scale_factor();
    (length * scale).round() / scale
}

/// GPUI lays a box out on whole device pixels and a browser at fractions of one, so a list
/// of lines of a fractional height ends above where the browser's does. This keeps count of
/// both and gives a line the device pixels the list is behind by.
struct Drift {
    scale: f32,
    behind: f32,
}

impl Drift {
    fn new(window: &Window) -> Self {
        Self {
            scale: window.scale_factor(),
            behind: 0.,
        }
    }

    /// The room under a line `height` px tall in a browser that is laid out `drawn` px tall.
    fn under(&mut self, height: f32, drawn: f32) -> f32 {
        self.behind += height - drawn;
        let extra = (self.behind * self.scale).round().max(0.) / self.scale;
        self.behind -= extra;
        extra
    }
}

/// A line of the list of Keep connected.
enum KeepEntry {
    /// A folder of the sidebar, above its hosts.
    Group(String),
    Host {
        key: String,
        label: String,
        ticked: bool,
        unavailable: Option<&'static str>,
    },
}

/// The line of a dense list's text at `size` px: body2's 1.43 of it.
fn keep_line(theme: &Theme, size: f32) -> f32 {
    let body2 = theme.typography.body2;
    size * body2.line_height / body2.size
}

/// How tall a host of the list is in a browser and how tall it is laid out: its checkbox,
/// or its text with MUI's margins (4px around one line, 6px around two) where that is more.
fn keep_row(theme: &Theme, noted: bool, window: &Window) -> (f32, f32) {
    let (name, note) = (keep_line(theme, KEEP_NAME), keep_line(theme, KEEP_NOTE));
    let drawn = |length: f32| device_pixels(length, window);
    if noted {
        (
            (12. + name + note).max(KEEP_BOX),
            (12. + drawn(name) + drawn(note)).max(drawn(KEEP_BOX)),
        )
    } else {
        (
            (8. + name).max(KEEP_BOX),
            (8. + drawn(name)).max(drawn(KEEP_BOX)),
        )
    }
}

/// Where a cell is in the table.
#[derive(Clone, Copy)]
struct Spot {
    row_index: usize,
    column: MonitorColumn,
    width: f32,
    /// The values of its row are older than the row's state.
    stale: bool,
    /// How full its meter is drawn in this frame.
    fill: Option<f32>,
}

/// What a drag of the sideways scrollbar's thumb carries.
struct SidewaysDrag;

pub(super) fn usage_level(fraction: f64) -> UsageLevel {
    match meter_level(fraction) {
        MeterLevel::Normal => UsageLevel::Normal,
        MeterLevel::Warning => UsageLevel::Warning,
        MeterLevel::Critical => UsageLevel::Critical,
    }
}

impl HostMonitorView {
    pub fn new(
        backend: Backend,
        input: MonitorInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx));
        let keep_filter = cx.new(|cx| InputState::new(window, cx));
        let kept = cx.new(|_| KeptHosts::new(backend.clone()));
        let redraw =
            |_: &mut Self, _: Entity<InputState>, event: &InputEvent, cx: &mut Context<Self>| {
                if let InputEvent::Change = event {
                    cx.notify();
                }
            };
        let subscriptions = vec![
            cx.subscribe(&filter, redraw),
            cx.subscribe(&keep_filter, redraw),
            // A kept host that connected has a row of its own from the backend, which is
            // read without a command having run there.
            cx.observe(&kept, |this, _, cx| {
                this.sync_stream(cx);
                cx.notify();
            }),
            cx.subscribe(&kept, |_, _, event: &KeptHostsEvent, cx| match event {
                KeptHostsEvent::Prompt { prompt, reply } => cx.emit(HostMonitorEvent::Prompt {
                    prompt: prompt.clone(),
                    reply: reply.clone(),
                }),
            }),
        ];
        let mut view = Self {
            backend,
            input: MonitorInput::default(),
            catalog: MonitorCatalog::default(),
            catalog_ready: false,
            groups: Vec::new(),
            sidebar_hosts: HashMap::new(),
            kept_hosts: Vec::new(),
            kept,
            store: MonitorStore::default(),
            stream: None,
            asked: HashSet::new(),
            filter,
            keep_filter,
            interval_open: false,
            interval_anchor: AnchorBounds::default(),
            columns_open: false,
            columns_anchor: AnchorBounds::default(),
            keep_open: false,
            keep_anchor: AnchorBounds::default(),
            row_menu: None,
            more_anchors: HashMap::new(),
            hovered: None,
            hovered_row: None,
            row_focus: HashMap::new(),
            action_fades: HashMap::new(),
            meter_fills: HashMap::new(),
            tooltips: TooltipPace::default(),
            rows_scroll: ScrollHandle::new(),
            scroll_x: 0.,
            max_scroll_x: 0.,
            scroll_grab: None,
            table_bounds: AnchorBounds::default(),
            added_column: None,
            _subscriptions: subscriptions,
        };
        view.sync(input, cx);
        view
    }

    /// The window changed: its tabs, its preferences, or whether the monitor is shown.
    pub fn sync(&mut self, input: MonitorInput, cx: &mut Context<Self>) {
        if self.input == input {
            return;
        }
        self.input = input;
        if !is_monitor_interval(self.input.prefs.interval_ms) {
            self.input.prefs.interval_ms = DEFAULT_HOST_MONITOR_INTERVAL_MS;
        }
        self.sync_kept(cx);
        self.sync_stream(cx);
        cx.notify();
    }

    /// The host lists of the sidebar, once they are read and whenever they change.
    pub fn set_catalog(&mut self, catalog: MonitorCatalog, cx: &mut Context<Self>) {
        if self.catalog_ready && self.catalog == catalog {
            return;
        }
        self.groups = group_managed_hosts(
            &catalog.ssh_hosts,
            &catalog.saved_profiles,
            &catalog.files,
            catalog.root_file.as_deref(),
            "",
        );
        self.sidebar_hosts = self
            .groups
            .iter()
            .flat_map(|group| &group.hosts)
            .filter_map(|host| Some((managed_host_key(host), environment_host_for_managed(host)?)))
            .collect();
        self.catalog = catalog;
        self.catalog_ready = true;
        self.sync_kept(cx);
        self.sync_stream(cx);
        cx.notify();
    }

    /// Take in a message of the backend's stream. The stream's own reader calls this; a
    /// scene or a test may too.
    pub fn receive(&mut self, message: HostMonitorServerMessage, cx: &mut Context<Self>) {
        self.store
            .receive(message, self.input.prefs.interval_ms, now_ms());
        self.sync_stream(cx);
        cx.notify();
    }

    /// Show the monitor as reading, without a stream (a scene on fixed readings).
    pub fn set_live(&mut self, live: bool, cx: &mut Context<Self>) {
        self.store.live = live;
        cx.notify();
    }

    /// The monitor's own connections to the kept hosts.
    pub fn kept(&self) -> &Entity<KeptHosts> {
        &self.kept
    }

    /// What the stream last said.
    pub fn store(&self) -> &MonitorStore {
        &self.store
    }

    pub fn prefs(&self) -> &MonitorPrefs {
        &self.input.prefs
    }

    /// Every row, before the filter and in no order.
    pub fn rows(&self, cx: &App) -> Vec<MonitorRow> {
        build_monitor_rows(
            &self.store.hosts,
            &self.store.readings,
            &self.kept_hosts,
            self.kept.read(cx).states(),
            |host| self.resolve(host),
        )
    }

    /// The rows the table shows: filtered and in the chosen order.
    pub fn shown_rows(&self, cx: &App) -> Vec<MonitorRow> {
        let query = self.filter.read(cx).value().trim().to_lowercase();
        let mut rows: Vec<MonitorRow> = self
            .rows(cx)
            .into_iter()
            .filter(|row| monitor_row_matches(row, &query))
            .collect();
        sort_monitor_rows(&mut rows, self.input.prefs.sort);
        rows
    }

    /// Read a host although no command has run on its connection yet ("Read anyway").
    pub fn read_anyway(&mut self, row: &str, cx: &mut Context<Self>) {
        self.asked.insert(row.to_string());
        self.sync_stream(cx);
        cx.notify();
    }

    /// Ask a host again that the backend gave up on ("Try again").
    pub fn retry(&mut self, row: &str, cx: &mut Context<Self>) {
        self.store.retry(row);
        if let Some(stream) = &self.stream {
            stream.handle.send(HostMonitorClientMessage::Retry {
                id: row.to_string(),
            });
        }
        cx.notify();
    }

    /// Put a host on the keep-connected list, or take it off.
    pub fn set_kept(&mut self, key: &str, keep: bool, cx: &mut Context<Self>) {
        self.change_prefs(cx, |prefs| {
            prefs.kept_hosts.retain(|entry| entry != key);
            if keep {
                prefs.kept_hosts.push(key.to_string());
            }
        });
    }

    /// Open the list of the interval field, as a click on the field does.
    pub fn open_interval_menu(&mut self, cx: &mut Context<Self>) {
        self.interval_open = true;
        cx.notify();
    }

    /// Open the Columns menu.
    pub fn open_columns_menu(&mut self, cx: &mut Context<Self>) {
        self.columns_open = true;
        cx.notify();
    }

    /// Open the list of Keep connected, its search empty and holding the keyboard.
    pub fn open_keep_connected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.keep_open = true;
        self.keep_filter.update(cx, |state, cx| {
            state.set_value("", window, cx);
            state.focus(window, cx);
        });
        cx.notify();
    }

    /// Open a row's menu under its "…" button.
    pub fn open_row_menu(&mut self, row: &str, cx: &mut Context<Self>) {
        let anchor = self.more_anchors.entry(row.to_string()).or_default();
        self.row_menu = Some(RowMenu {
            at: RowMenuAt::Button(anchor.clone()),
            row: row.to_string(),
        });
        cx.notify();
    }

    /// Open a row's menu where the pointer pressed its other button.
    pub fn open_row_menu_at(&mut self, row: &str, position: Point<Pixels>, cx: &mut Context<Self>) {
        self.row_menu = Some(RowMenu {
            at: RowMenuAt::Pointer(position),
            row: row.to_string(),
        });
        cx.notify();
    }

    /// Which menu or popover is open.
    pub fn open_menu(&self) -> Option<MonitorMenu> {
        if self.interval_open {
            Some(MonitorMenu::Interval)
        } else if self.columns_open {
            Some(MonitorMenu::Columns)
        } else if self.keep_open {
            Some(MonitorMenu::KeepConnected)
        } else {
            let menu = self.row_menu.as_ref()?;
            Some(MonitorMenu::Row(menu.row.clone()))
        }
    }

    /// How far the columns are scrolled sideways, and how far they go, in px.
    pub fn sideways_scroll(&self) -> (f32, f32) {
        (self.scroll_x, self.max_scroll_x)
    }

    /// Scroll the columns sideways; the next frame keeps it within what there is.
    pub fn scroll_sideways_to(&mut self, to: f32, cx: &mut Context<Self>) {
        self.scroll_x = to.max(0.);
        cx.notify();
    }

    /// How strong a row's buttons are drawn at this moment: 0.55 to 1.
    pub fn actions_opacity(&self, row: &str, cx: &App) -> Option<f32> {
        let now = cx.background_executor().now();
        Some(self.action_fades.get(row)?.value_at(now))
    }

    /// How full a row's meter is drawn at this moment: 0 to 1.
    pub fn meter_fill(&self, row: &str, column: MonitorColumn, cx: &App) -> Option<f32> {
        let now = cx.background_executor().now();
        let fill = self.meter_fills.get(&(row.to_string(), column))?;
        Some(fill.value_at(now))
    }

    /// The pace of the monitor's tooltips: how many are open, and how long the next waits.
    pub fn tooltips(&self) -> &TooltipPace {
        &self.tooltips
    }

    /// The sidebar host or ad-hoc target a connection was dialed for.
    fn resolve(&self, host: &MonitoredHost) -> Option<EnvironmentHost> {
        let profile = SshProfile {
            profile_id: host.profile_id.clone(),
            use_config: (host.use_config == Some(false)).then_some(false),
            ..SshProfile::new(host.target.clone()?)
        };
        environment_host_for_profile(
            &SessionProfile::Ssh(profile),
            &self.catalog.ssh_hosts,
            &self.catalog.saved_profiles,
        )
    }

    fn change_prefs(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut MonitorPrefs)) {
        let before = self.input.prefs.clone();
        change(&mut self.input.prefs);
        if self.input.prefs == before {
            return;
        }
        cx.emit(HostMonitorEvent::PrefsChanged(self.input.prefs.clone()));
        self.sync_kept(cx);
        self.sync_stream(cx);
        cx.notify();
    }

    /// The monitor's own connections follow the list, and end with the monitor.
    fn sync_kept(&mut self, cx: &mut Context<Self>) {
        self.kept_hosts = self
            .input
            .prefs
            .kept_hosts
            .iter()
            .filter_map(|key| {
                if let Some(host) = self.sidebar_hosts.get(key) {
                    return Some(host.clone());
                }
                let target = key.strip_prefix(TARGET_KEY)?;
                Some(EnvironmentHost {
                    key: key.clone(),
                    label: target.to_string(),
                    profile: Some(SshProfile::new(target)),
                    ..EnvironmentHost::default()
                })
            })
            .collect();
        if !self.catalog_ready {
            return;
        }
        let (hosts, keepalive) = (self.kept_hosts.clone(), self.input.keepalive_seconds);
        self.kept.update(cx, |kept, cx| {
            kept.set_keepalive(keepalive);
            kept.sync(&hosts, cx);
        });
    }

    /// The stream runs while the monitor is shown, and is told what to read whenever that
    /// changes: the interval, the GPU column, the connections read on request.
    fn sync_stream(&mut self, cx: &mut Context<Self>) {
        if !self.input.visible {
            if self.stream.take().is_some() {
                self.store.live = false;
                cx.notify();
            }
            return;
        }
        let watching = Watching {
            interval_ms: self.input.prefs.interval_ms,
            gpu: self.input.prefs.columns.contains(&MonitorColumn::Gpu),
            force: forced_connections(&self.rows(cx), &self.asked),
        };
        if let Some(stream) = &mut self.stream {
            if stream.watching != watching {
                stream.handle.send(watching.message());
                stream.watching = watching;
            }
            return;
        }
        let handle = self.backend.open_host_monitor();
        handle.send(watching.message());
        let messages = handle.messages();
        let reader = cx.spawn(async move |this, cx| {
            while let Ok(first) = messages.recv().await {
                // Readings of many hosts arrive together; they are drawn together.
                let mut batch = vec![first];
                while let Ok(next) = messages.try_recv() {
                    batch.push(next);
                }
                let taken = this.update(cx, |this, cx| {
                    for message in batch {
                        this.receive(message, cx);
                    }
                });
                if taken.is_err() {
                    return;
                }
            }
        });
        self.store.live = true;
        self.stream = Some(Stream {
            handle,
            watching,
            _reader: reader,
        });
        cx.notify();
    }

    fn tab_of(&self, row: &MonitorRow) -> Option<&MonitorTab> {
        if row.local {
            return self.input.tabs.iter().find(|tab| tab.plain_local);
        }
        let conn_ids = &row.host.as_ref()?.conn_ids;
        self.input.tabs.iter().find(|tab| {
            tab.conn_id
                .as_ref()
                .is_some_and(|conn_id| conn_ids.contains(conn_id))
        })
    }

    /// A new terminal on the row's host can be opened.
    fn opens_terminal(row: &MonitorRow) -> bool {
        row.local
            || row
                .source
                .as_ref()
                .is_some_and(|source| source.profile.is_some())
    }

    fn can_keep(row: &MonitorRow) -> bool {
        !row.local && row.source.as_ref().is_some_and(keepable)
    }

    fn new_terminal(&mut self, row: &MonitorRow, cx: &mut Context<Self>) {
        if row.local {
            cx.emit(HostMonitorEvent::OpenLocalTerminal);
        } else if let Some(profile) = row
            .source
            .as_ref()
            .and_then(|source| source.profile.clone())
        {
            cx.emit(HostMonitorEvent::OpenSession {
                profile,
                label: row.label.clone(),
                color: row.color.clone(),
            });
        }
    }

    fn run_row(&mut self, id: &str, action: RowAction, cx: &mut Context<Self>) {
        let Some(row) = self.rows(cx).into_iter().find(|row| row.id == id) else {
            return;
        };
        let tab = self.tab_of(&row).map(|tab| tab.id.clone());
        match action {
            RowAction::Open | RowAction::GoToTab => match tab {
                Some(tab) => cx.emit(HostMonitorEvent::ActivateTab(tab)),
                None if action == RowAction::Open => self.new_terminal(&row, cx),
                None => {}
            },
            RowAction::NewTerminal => self.new_terminal(&row, cx),
            RowAction::ShowEnvironments => {
                if let Some(source) = row.source {
                    cx.emit(HostMonitorEvent::ShowEnvironments(source));
                }
            }
            RowAction::CopyAddress => {
                if let Some(address) = row.address {
                    cx.write_to_clipboard(ClipboardItem::new_string(address));
                }
            }
            RowAction::ToggleKeep => {
                if let Some(source) = &row.source {
                    self.set_kept(&source.key, !row.kept, cx);
                }
            }
            RowAction::Note(NoteAction::Read) => self.read_anyway(&row.id, cx),
            RowAction::Note(NoteAction::Retry) => self.retry(&row.id, cx),
            RowAction::Note(NoteAction::Connect) => {
                if let Some(source) = &row.source {
                    let key = source.key.clone();
                    self.kept
                        .update(cx, |kept, cx| kept.connect_by_hand(&key, cx));
                }
            }
        }
    }

    fn on_row(
        &self,
        row: &MonitorRow,
        action: RowAction,
        cx: &mut Context<Self>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let id = row.id.clone();
        cx.listener(move |this, _: &ClickEvent, _, cx| {
            this.row_menu = None;
            this.run_row(&id, action, cx);
        })
    }

    /// The entries of a row's menu, with a divider after the ones that have one.
    fn row_menu_entries(&self, row: &MonitorRow) -> Vec<(&'static str, RowAction, bool)> {
        let mut entries = Vec::new();
        if self.tab_of(row).is_some() {
            entries.push(("Go to its tab", RowAction::GoToTab, false));
        }
        if Self::opens_terminal(row) {
            let divider = row.source.is_some() || row.address.is_some();
            entries.push(("New terminal", RowAction::NewTerminal, divider));
        }
        if row.source.is_some() {
            entries.push((ENVIRONMENTS_PANEL_LABEL, RowAction::ShowEnvironments, false));
        }
        if row.address.is_some() {
            entries.push(("Copy address", RowAction::CopyAddress, false));
        }
        entries
    }

    fn set_hovered(&mut self, target: Hovered, hovered: bool, cx: &mut Context<Self>) {
        if hovered {
            self.hovered = Some(target);
        } else if self.hovered.as_ref() == Some(&target) {
            self.hovered = None;
        } else {
            return;
        }
        cx.notify();
    }

    // --- the toolbar -------------------------------------------------------------------

    fn toolbar(&self, remote: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let prefs = &self.input.prefs;
        // Between the 2px above and below, and the rule under the toolbar.
        let top = |height: f32| px(centred(layout::TAB_STRIP_HEIGHT - 5., height));
        let title = typography::subtitle2().weight(700.);
        let counted = typography::caption();
        let button = theme.typography.px_to_rem(13.) * 1.75 + 8.;
        let interval = format!("Every {}", monitor_interval_label(prefs.interval_ms));
        let mut caption = match remote {
            0 => "No host connected".to_string(),
            1 => "1 host".to_string(),
            count => format!("{count} hosts"),
        };
        if !self.store.live {
            caption.push_str(if self.input.visible {
                " · connecting…"
            } else {
                " · paused"
            });
        }
        let kept = self.kept_hosts.len();
        let keep_label = if kept > 0 {
            format!("Keep connected ({kept})")
        } else {
            "Keep connected".to_string()
        };
        let pin = if prefs.kept_hosts.is_empty() {
            "PushPinOutlined"
        } else {
            "PushPin"
        };
        let filter = self.filter.clone();
        div()
            .flex()
            .flex_none()
            .flex_wrap()
            .items_start()
            .gap_x(px(8.))
            .gap_y(px(4.))
            .min_h(px(layout::TAB_STRIP_HEIGHT))
            .px(px(12.))
            .py(px(2.))
            .border_b_1()
            .border_color(p.divider)
            .child(div().flex_none().mt(top(SMALL)).child(icon(
                "MonitorHeartOutlined",
                SMALL,
                p.primary.main,
            )))
            .child(
                div().flex_none().mt(top(title.line_height)).child(
                    label("Host monitor")
                        .variant(title)
                        .color(p.text.primary)
                        .no_truncate(),
                ),
            )
            .child(
                div()
                    .flex_grow(1.)
                    .flex_shrink_0()
                    .mt(top(counted.line_height))
                    .child(typography::text(caption, counted, p.text.secondary).no_truncate()),
            )
            .child(
                div()
                    .flex_none()
                    .mt(top(28.))
                    // Escape empties the filter before it does anything else.
                    .on_key_down(cx.listener(move |_, event: &KeyDownEvent, window, cx| {
                        if event.keystroke.key != "escape" || filter.read(cx).value().is_empty() {
                            return;
                        }
                        cx.stop_propagation();
                        filter.update(cx, |state, cx| state.set_value("", window, cx));
                    }))
                    .child(
                        FormField::input("monitor-filter", &self.filter)
                            .compact(28., 13.)
                            .width(200.)
                            .placeholder("Filter hosts")
                            .start(icon("Search", 16., p.action.active)),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .mt(top(28.))
                    .debug_selector(|| "monitor-interval".into())
                    .child(
                        FormField::new("monitor-interval", FieldBody::Value(interval.into()))
                            .select(self.interval_open)
                            .compact(28., 13.)
                            .intrinsic()
                            .no_shrink()
                            .anchor(&self.interval_anchor)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.interval_open = !this.interval_open;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .relative()
                    .flex_none()
                    .mt(top(button))
                    // The button's box as MUI sizes it, which its menu opens under: the
                    // line of its label is laid out a fraction taller.
                    .h(px(button))
                    .child(
                        Button::new("monitor-keep", keep_label)
                            .color(ButtonColor::Inherit)
                            .start_icon(pin)
                            .min_width(0.)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_keep_connected(window, cx);
                            })),
                    )
                    .child(bounds_probe(&self.keep_anchor))
                    .debug_selector(|| "monitor-keep".into()),
            )
            .child(
                div()
                    .relative()
                    .flex_none()
                    .mt(top(button))
                    .h(px(button))
                    .child(
                        Button::new("monitor-columns", "Columns")
                            .color(ButtonColor::Inherit)
                            .start_icon("ViewColumnOutlined")
                            .min_width(0.)
                            .on_click(cx.listener(|this, _, _, cx| this.open_columns_menu(cx))),
                    )
                    .child(bounds_probe(&self.columns_anchor))
                    .debug_selector(|| "monitor-columns".into()),
            )
            .into_any_element()
    }

    // --- the table ---------------------------------------------------------------------

    /// How wide a column's cells are, from its header and what its rows show.
    fn track(
        &self,
        column: MonitorColumn,
        cells: &[Option<MonitorCell>],
        theme: &Theme,
        window: &Window,
    ) -> Track {
        let numeric = !column.is_text();
        let header = measure_text(window, column.label(), fonts::UI, 11., 550.) + SORT_ARROW;
        let digit = measure_text(window, "0", fonts::MONO, CELL_TEXT, 400.);
        let content = cells
            .iter()
            .flatten()
            .map(|cell| match cell {
                MonitorCell::Empty => {
                    measure_text(window, "–", fonts::UI, theme.typography.body1.size, 400.)
                }
                MonitorCell::Meter { .. } => METER_WIDTH + CELL_GAP + 4. * digit,
                MonitorCell::Text { text, .. } if numeric => {
                    measure_text(window, text, fonts::MONO, CELL_TEXT, 400.)
                }
                // A column of text is as wide as its longest line, and that is laid out
                // on whole device pixels: a fraction of one less would cut it short.
                MonitorCell::Text { text, .. } => {
                    let scale = window.scale_factor();
                    let line = measure_text(window, text, fonts::UI, CELL_TEXT, 400.);
                    (line * scale).ceil() / scale
                }
            })
            .fold(header, f32::max)
            + 2. * CELL_PADDING;
        if column.is_text() && column != MonitorColumn::Users {
            Track::Share { content }
        } else {
            Track::Content(content)
        }
    }

    fn header_cell(
        &self,
        text: &'static str,
        hint: &'static str,
        key: MonitorSortKey,
        numeric: bool,
        width: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = cx.theme().palette;
        let sort = self.input.prefs.sort;
        let sorted = sort.key == key;
        let hovered = self.hovered == Some(Hovered::Header(key));
        let ink = if sorted || hovered {
            p.text.primary
        } else {
            p.text.secondary
        };
        // The arrow keeps its room, so a click never shifts the header.
        let arrow = if sorted {
            let name = if sort.descending {
                "ArrowDropDown"
            } else {
                "ArrowDropUp"
            };
            icon(name, SORT_ARROW, ink).into_any_element()
        } else {
            div().size(px(SORT_ARROW)).flex_none().into_any_element()
        };
        let mut button = div()
            .id(ElementId::Name(format!("monitor-sort-{}", key.id()).into()))
            .flex()
            .flex_none()
            .items_center()
            .h_full()
            .px(px(CELL_PADDING))
            .cursor_pointer()
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                this.set_hovered(Hovered::Header(key), *hovered, cx);
            }))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.change_prefs(cx, |prefs| prefs.sort = next_monitor_sort(prefs.sort, key));
            }))
            .child(label(text).size(11.).weight(550.).color(ink).no_truncate())
            .child(arrow);
        if numeric {
            button = button.flex_row_reverse();
        }
        if !hint.is_empty() {
            let anchor = AnchorBounds::default();
            button = button
                .relative()
                .child(bounds_probe(&anchor))
                .tooltip(
                    self.tooltips
                        .paced(Tooltip::anchored(hint, anchor, Placement::Bottom)),
                )
                .tooltip_show_delay(self.tooltips.delay(TooltipDelay::HEADING));
        }
        let button = button.debug_selector(|| format!("monitor-sort-{}", key.id()));
        let mut cell = div()
            .flex()
            .flex_none()
            .items_center()
            .w(px(width))
            .h_full()
            .overflow_hidden()
            .child(button);
        if numeric {
            cell = cell.justify_end();
        }
        cell.into_any_element()
    }

    fn cell(
        &self,
        spot: Spot,
        row: &MonitorRow,
        cell: &MonitorCell,
        theme: &Theme,
        window: &Window,
    ) -> AnyElement {
        let Spot {
            row_index,
            column,
            width,
            stale,
            fill,
        } = spot;
        let p = theme.palette;
        let numeric = !column.is_text();
        let ink = p.sidebar_ink;
        let mut element = div()
            .id(ElementId::Name(
                format!("monitor-cell-{}-{row_index}", column.id()).into(),
            ))
            .relative()
            .flex()
            .flex_none()
            .items_start()
            .gap(px(CELL_GAP))
            .w(px(width))
            .h_full()
            .px(px(CELL_PADDING))
            .overflow_hidden();
        // A line of the numbers, and of text.
        let line = in_row(CELL_TEXT * 1.5);
        if numeric {
            element = element.justify_end();
        }
        if stale {
            element = element.opacity(0.5);
        }
        element = match cell {
            MonitorCell::Empty => {
                let size = theme.typography.body1.size;
                element.child(
                    div()
                        .flex_none()
                        .mt(in_row(size * 1.5))
                        .child(label("–").size(size).color(p.text.disabled).no_truncate()),
                )
            }
            MonitorCell::Meter { fraction, text, .. } => {
                let digit = measure_text(window, "0", fonts::MONO, CELL_TEXT, 400.);
                // The bar is as full as it is on its way to this reading, in the colour of
                // the reading.
                let shown = fill.unwrap_or(*fraction as f32);
                element
                    .child(
                        usage_meter(theme, shown, usage_level(*fraction))
                            .w(px(METER_WIDTH))
                            .mt(in_row(METER_HEIGHT)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .justify_end()
                            .mt(line)
                            .w(px(4. * digit))
                            .child(
                                label(text.clone())
                                    .family(fonts::MONO)
                                    .size(CELL_TEXT)
                                    .tabular_nums()
                                    .color(ink)
                                    .no_truncate(),
                            ),
                    )
            }
            MonitorCell::Text { text, .. } if numeric => {
                let ink = match row.reading.latency_ms {
                    Some(latency) if column == MonitorColumn::Latency => {
                        if latency < LATENCY_WARNING_MS {
                            ink
                        } else if latency < LATENCY_CRITICAL_MS {
                            theme.status_text_color(Status::Warning)
                        } else {
                            theme.status_text_color(Status::Error)
                        }
                    }
                    _ => ink,
                };
                element.child(
                    div().flex_none().mt(line).child(
                        label(text.clone())
                            .family(fonts::MONO)
                            .size(CELL_TEXT)
                            .tabular_nums()
                            .color(ink)
                            .no_truncate(),
                    ),
                )
            }
            MonitorCell::Text { text, .. } => element.child(
                div()
                    .min_w_0()
                    .flex_shrink(1.)
                    .mt(line)
                    .child(label(text.clone()).size(CELL_TEXT).color(ink)),
            ),
        };
        let element = element.debug_selector(|| format!("monitor-cell-{}-{}", column.id(), row.id));
        let Some(detail) = cell.detail() else {
            return element.into_any_element();
        };
        // Under the middle of the cell, as MUI centres a tooltip on what it describes.
        let anchor = AnchorBounds::default();
        let element = element
            .child(bounds_probe(&anchor))
            .tooltip_show_delay(self.tooltips.delay(TooltipDelay::CELL));
        if detail.contains('\n') {
            // One line per card.
            let lines = detail.lines().map(str::to_string).collect();
            element
                .tooltip(
                    self.tooltips
                        .paced(LinesTooltip::builder(lines, None, anchor)),
                )
                .into_any_element()
        } else {
            let bubble = Tooltip::anchored(detail.to_string(), anchor, Placement::Bottom);
            element
                .tooltip(self.tooltips.paced(bubble))
                .into_any_element()
        }
    }

    fn note_cell(
        &self,
        row_index: usize,
        row: &MonitorRow,
        note: &RowNote,
        width: f32,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = theme.palette;
        let focus = self.row_focus.get(&row.id).map(|focus| &focus.note);
        let ink = match note.tone {
            Some(NoteTone::Warning) => theme.status_text_color(Status::Warning),
            Some(NoteTone::Error) => theme.status_text_color(Status::Error),
            None => p.text.secondary,
        };
        let mut text = div()
            .id(("monitor-note", row_index))
            .min_w_0()
            .flex_shrink(1.)
            .mt(in_row(CELL_TEXT * 1.5))
            .child(label(note.text.clone()).size(CELL_TEXT).color(ink));
        if let Some(detail) = note.detail {
            let anchor = AnchorBounds::default();
            text = text
                .relative()
                .child(bounds_probe(&anchor))
                .tooltip(
                    self.tooltips
                        .paced(Tooltip::anchored(detail, anchor, Placement::Bottom)),
                )
                .tooltip_show_delay(self.tooltips.delay(TooltipDelay::NOTE));
        }
        let button = match note.action {
            Some(NoteAction::Read) => Some("Read anyway"),
            Some(NoteAction::Retry) if row.host.is_some() => Some("Try again"),
            Some(NoteAction::Connect) if row.source.is_some() => Some("Connect"),
            _ => None,
        };
        div()
            .flex()
            .flex_none()
            .items_start()
            .gap(px(8.))
            .w(px(width))
            .h_full()
            .px(px(CELL_PADDING))
            .overflow_hidden()
            .children(note.busy.then(|| {
                div()
                    .flex_none()
                    .mt(in_row(12.))
                    .child(CircularProgress::new(
                        ("monitor-busy", row_index),
                        12.,
                        p.primary.main,
                    ))
            }))
            .child(text)
            .children(button.zip(note.action).map(|(text, action)| {
                let id = row.id.clone();
                // The button's line: 12px type on a line 1.75 of it.
                holds_focus(div(), focus)
                    .flex_none()
                    .mt(in_row(12. * 1.75))
                    .child(
                        Button::new(("monitor-note-button", row_index), text)
                            .min_width(0.)
                            .padding_y(0.)
                            .padding_x(6.)
                            .font_size(12.)
                            .on_click(self.on_row(row, RowAction::Note(action), cx)),
                    )
                    .debug_selector(move || format!("monitor-note-action-{id}"))
            }))
            .into_any_element()
    }

    fn host_cell(
        &self,
        row_index: usize,
        row: &MonitorRow,
        width: f32,
        stale: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = theme.palette;
        let profile = row
            .source
            .as_ref()
            .and_then(|source| source.profile.as_ref());
        let icon_ink = row
            .color
            .as_deref()
            .and_then(try_hex)
            .unwrap_or(p.text.secondary);
        let host_glyph = if row.local {
            icon("ComputerOutlined", 16., icon_ink)
        } else {
            let chosen = profile.and_then(|profile| {
                chosen_host_icon(
                    profile,
                    &self.catalog.ssh_hosts,
                    &self.catalog.saved_profiles,
                )
            });
            host_icon(chosen, "DnsOutlined", 16., icon_ink)
        };
        let opens = self.tab_of(row).is_some() || Self::opens_terminal(row);
        let hovered = opens && self.hovered == Some(Hovered::Name(row.id.clone()));
        let name_ink = if hovered {
            p.primary.main
        } else {
            p.sidebar_ink
        };
        // The name is a button, whose line is as tall as its type (`line-height: normal`),
        // not one and a half of it as the text around it.
        let mut name = div()
            .id(("monitor-name", row_index))
            .min_w_0()
            .flex_shrink(1.)
            .mt(in_row(NAME_LINE))
            .rounded(px(4.))
            .child(
                host_name(row.label.clone())
                    .size(13.)
                    .weight(450.)
                    .line_height(NAME_LINE)
                    // Chrome sets it on the type's own ascent, half a pixel above the
                    // whole one a line of text has.
                    .nudge(-0.5)
                    .tracking(-0.1)
                    .color(name_ink),
            );
        if opens {
            let id = row.id.clone();
            let tooltip = if self.tab_of(row).is_some() {
                format!("Go to {}’s tab", row.label)
            } else {
                format!("Open a terminal on {}", row.label)
            };
            let anchor = AnchorBounds::default();
            name = name
                .relative()
                .cursor_pointer()
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    this.set_hovered(Hovered::Name(id.clone()), *hovered, cx);
                }))
                .on_click(self.on_row(row, RowAction::Open, cx))
                .child(bounds_probe(&anchor))
                .tooltip(
                    self.tooltips
                        .paced(Tooltip::anchored(tooltip, anchor, Placement::Bottom)),
                )
                .tooltip_show_delay(self.tooltips.delay(TooltipDelay::NAME));
        }
        let name = name.debug_selector(|| format!("monitor-name-{}", row.id));
        let mut cell = div()
            .flex()
            .flex_none()
            .items_start()
            .gap(px(CELL_GAP))
            .w(px(width))
            .h_full()
            .px(px(CELL_PADDING))
            .overflow_hidden()
            .child(div().flex_none().mt(in_row(16.)).child(host_glyph))
            .child(name);
        if let Some(address) = &row.address {
            // The name comes first, and the address has what is left beside it. Where it
            // is cut, all of it is said under its start (`TruncationTooltip`).
            let (cut, anchor) = (Truncation::default(), AnchorBounds::default());
            let whole = Tooltip::truncated(address.clone(), &cut, anchor.clone());
            let shows = {
                let cut = cut.clone();
                move || cut.get()
            };
            cell = cell.child(
                div()
                    .id(("monitor-address", row_index))
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .mt(in_row(11. * 1.5))
                    .child(
                        label(address.clone())
                            .family(fonts::MONO)
                            .size(11.)
                            .color(p.text.secondary)
                            .truncation(&cut),
                    )
                    .child(bounds_probe(&anchor))
                    .tooltip(self.tooltips.paced_when(shows, whole))
                    .tooltip_show_delay(self.tooltips.delay(TooltipDelay::ADDRESS))
                    .debug_selector(|| format!("monitor-address-{}", row.id)),
            );
        }
        if stale {
            let message = row
                .reading
                .message
                .as_deref()
                .unwrap_or("The last reading failed");
            let anchor = AnchorBounds::default();
            let older = format!("{message}. These values are older.");
            cell = cell.child(
                div()
                    .id(("monitor-stale", row_index))
                    .relative()
                    .flex()
                    .flex_none()
                    .mt(in_row(14.))
                    .child(icon(
                        "WarningAmberOutlined",
                        14.,
                        theme.status_text_color(Status::Warning),
                    ))
                    .child(bounds_probe(&anchor))
                    .tooltip(self.tooltips.paced(Tooltip::anchored(
                        older,
                        anchor,
                        Placement::Bottom,
                    )))
                    .tooltip_show_delay(self.tooltips.delay(TooltipDelay::DEFAULT))
                    .debug_selector(|| format!("monitor-stale-{}", row.id)),
            );
        }
        cell.into_any_element()
    }

    fn actions_cell(
        &self,
        row_index: usize,
        row: &MonitorRow,
        more: AnchorBounds,
        opacity: f32,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = theme.palette;
        let focus = self.row_focus.get(&row.id).map(|focus| &focus.actions);
        let action = |name: &'static str, glyph: &'static str| {
            IconButton::new(ElementId::Name(format!("{name}-{row_index}").into()), glyph)
                .icon_size(16.)
                .padding(4.)
        };
        // The tooltip is on what holds the button, as MUI's is on the span around it, and
        // comes after MUI's own delay.
        let tipped =
            |name: &'static str, button: IconButton, anchor: AnchorBounds, text: String| {
                let id = row.id.clone();
                div()
                    .id(ElementId::Name(format!("{name}-tip-{row_index}").into()))
                    .flex()
                    .flex_none()
                    .child(button.track_bounds(&anchor))
                    .tooltip(self.tooltips.paced(Tooltip::anchored(
                        text,
                        anchor,
                        Placement::Bottom,
                    )))
                    .tooltip_show_delay(self.tooltips.delay(TooltipDelay::DEFAULT))
                    .debug_selector(move || format!("{name}-{id}"))
            };
        let mut buttons = holds_focus(div(), focus)
            .flex()
            .flex_none()
            .items_center()
            .mt(in_row(ACTION_SIZE))
            .opacity(opacity)
            // A press on a button is the button's, not the row's.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        if Self::opens_terminal(row) {
            buttons = buttons.child(tipped(
                "monitor-terminal",
                action("monitor-terminal", "TerminalOutlined").on_click(self.on_row(
                    row,
                    RowAction::NewTerminal,
                    cx,
                )),
                AnchorBounds::default(),
                format!("New terminal on {}", row.label),
            ));
        }
        if Self::can_keep(row) {
            let (glyph, tooltip) = if row.kept {
                ("PushPin", "Kept connected for the monitor. Click to stop.")
            } else {
                (
                    "PushPinOutlined",
                    "Keep connected for the monitor, without a session",
                )
            };
            let mut pin =
                action("monitor-pin", glyph).on_click(self.on_row(row, RowAction::ToggleKeep, cx));
            if row.kept {
                pin = pin.ink(p.primary.main);
            }
            buttons = buttons.child(tipped(
                "monitor-pin",
                pin,
                AnchorBounds::default(),
                tooltip.to_string(),
            ));
        } else {
            // The same room as the pin, so the buttons of every row line up.
            buttons = buttons.child(div().w(px(ACTION_SIZE)).flex_none());
        }
        if !self.row_menu_entries(row).is_empty() {
            let id = row.id.clone();
            // The menu opens under the button, wherever on it the press landed.
            let open = action("monitor-more", "MoreHoriz").on_click(
                cx.listener(move |this, _: &ClickEvent, _, cx| this.open_row_menu(&id, cx)),
            );
            buttons = buttons.child(tipped(
                "monitor-more",
                open,
                more,
                format!("More actions for {}", row.label),
            ));
        }
        div()
            .flex()
            .flex_none()
            .items_start()
            .justify_end()
            .w(px(ACTIONS_WIDTH))
            .h_full()
            .px(px(4.))
            .child(buttons)
            .into_any_element()
    }

    /// The part of a row between the host and the buttons, which scrolls sideways under
    /// them where the table is wider than its pane.
    fn middle(
        viewport: f32,
        tracks: &TableTracks,
        scroll_x: f32,
        cells: Vec<AnyElement>,
    ) -> AnyElement {
        div()
            .relative()
            .flex_none()
            .w(px(viewport))
            .h_full()
            .overflow_hidden()
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left(px(-scroll_x))
                    .flex()
                    .w(px(tracks.middle()))
                    .h_full()
                    .children(cells),
            )
            .into_any_element()
    }

    /// The scrollbar of a table wider than its pane. As a browser's it has the 10px along
    /// the pane's lower edge to itself and runs from one side of the pane to the other,
    /// while the host and the buttons stay where they are and the columns between them
    /// move. The kit's scrollbar follows a scroll container; these columns are moved by
    /// hand, so the thumb is drawn here on the same sizes and worked the same way.
    fn sideways_scrollbar(
        &self,
        container: f32,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (length, left) = thumb_geometry(container, self.max_scroll_x, self.scroll_x, 20.)?;
        let bounds = self.table_bounds.clone();
        // Where the pointer is along the track.
        let along = move |position: Point<Pixels>| {
            let origin = bounds
                .get()
                .map(|bounds| bounds.origin.x)
                .unwrap_or_default();
            unzoom(position.x - origin)
        };
        let (ink, strong) = (
            theme.components.scroll_thumb,
            theme.components.scroll_thumb_hover,
        );
        let thumb = div()
            .id("monitor-sideways-thumb")
            .absolute()
            .top(px(2.))
            .left(px(left))
            .w(px(length))
            .h(px(SIDEWAYS_SCROLLBAR - 4.))
            .rounded(px(8.))
            .bg(if self.scroll_grab.is_some() {
                strong
            } else {
                ink
            })
            .hover(move |style| style.bg(strong))
            .on_drag(SidewaysDrag, |_, _, _, cx| cx.new(|_| EmptyView))
            .on_drag_move::<SidewaysDrag>(cx.listener({
                let along = along.clone();
                move |this, event: &DragMoveEvent<SidewaysDrag>, _, cx| {
                    let Some(grab) = this.scroll_grab else {
                        return;
                    };
                    let to = scrolled_for_thumb_top(
                        container,
                        this.max_scroll_x,
                        length,
                        along(event.event.position) - grab,
                    );
                    if to != this.scroll_x {
                        this.scroll_x = to;
                        cx.notify();
                    }
                }
            }))
            .debug_selector(|| "monitor-sideways-thumb".into());
        let release = |this: &mut Self, cx: &mut Context<Self>| {
            if this.scroll_grab.take().is_some() {
                cx.notify();
            }
        };
        Some(
            div()
                .id("monitor-sideways")
                .relative()
                .flex_none()
                .w_full()
                .h(px(SIDEWAYS_SCROLLBAR))
                // A press is the scrollbar's; the wheel still scrolls the rows.
                .block_mouse_except_scroll()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        let press = along(event.position);
                        if press >= left && press <= left + length {
                            this.scroll_grab = Some(press - left);
                        } else {
                            this.scroll_x = page_toward(
                                container,
                                this.max_scroll_x,
                                this.scroll_x,
                                (length, left),
                                press,
                            );
                        }
                        cx.notify();
                    }),
                )
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| release(this, cx)),
                )
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| release(this, cx)),
                )
                .child(thumb)
                .debug_selector(|| "monitor-sideways".into())
                .into_any_element(),
        )
    }

    fn set_row_hovered(&mut self, row: &str, hovered: bool, cx: &mut Context<Self>) {
        let this_row = self.hovered_row.as_deref() == Some(row);
        if hovered && !this_row {
            self.hovered_row = Some(row.to_string());
        } else if !hovered && this_row {
            self.hovered_row = None;
        } else {
            return;
        }
        cx.notify();
    }

    /// What moves between frames, at this one: how full each meter is drawn (a column of
    /// the table each) and how strong each row's buttons are. A value on its way asks for
    /// the next frame; where motion is to be reduced, each is where it belongs at once.
    fn eased(
        &mut self,
        rows: &[MonitorRow],
        columns: &[MonitorColumn],
        cells: &[Vec<Option<MonitorCell>>],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Vec<Vec<Option<f32>>>, Vec<f32>) {
        let now = cx.background_executor().now();
        let at_once = cx.reduce_motion();
        let mut moving = false;
        let mut send = |value: &mut Eased, to: f32| {
            if at_once {
                value.set(to);
            } else {
                value.aim(to, now);
            }
            moving |= !value.settled_at(now);
            value.value_at(now)
        };
        let mut drawn = HashSet::new();
        let mut fills = Vec::with_capacity(columns.len());
        for (column, column_cells) in columns.iter().zip(cells) {
            let mut column_fills = Vec::with_capacity(rows.len());
            for (row, cell) in rows.iter().zip(column_cells) {
                let Some(MonitorCell::Meter { fraction, .. }) = cell else {
                    column_fills.push(None);
                    continue;
                };
                let key = (row.id.clone(), *column);
                let to = clamped(*fraction as f32);
                // A meter that was not drawn before starts where it belongs.
                let fill = self
                    .meter_fills
                    .entry(key.clone())
                    .or_insert_with(|| meter_fill(to));
                column_fills.push(Some(send(fill, to)));
                drawn.insert(key);
            }
            fills.push(column_fills);
        }
        self.meter_fills.retain(|key, _| drawn.contains(key));

        let mut strengths = Vec::with_capacity(rows.len());
        for row in rows {
            // `&:hover .monitor-row-actions, &:focus-within .monitor-row-actions`.
            let held = self
                .row_focus
                .get(&row.id)
                .is_some_and(|focus| focus.within(window, cx));
            let full = row.kept || held || self.hovered_row.as_deref() == Some(row.id.as_str());
            let to = if full { 1. } else { ACTIONS_OPACITY };
            let fade = self
                .action_fades
                .entry(row.id.clone())
                .or_insert_with(|| Eased::new(to, Duration::from_millis(ACTIONS_FADE_MS), ease));
            strengths.push(send(fade, to));
        }
        self.action_fades
            .retain(|id, _| rows.iter().any(|row| &row.id == id));
        if moving {
            window.request_animation_frame();
        }
        (fills, strengths)
    }

    fn table(
        &mut self,
        rows: &[MonitorRow],
        remote: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let columns = self.input.prefs.columns.clone();
        let notes: Vec<Option<RowNote>> = rows.iter().map(row_note).collect();
        // A row that shows a note has no cells, and none of them widens a column.
        let cells: Vec<Vec<Option<MonitorCell>>> = columns
            .iter()
            .map(|column| {
                rows.iter()
                    .zip(&notes)
                    .map(|(row, note)| note.is_none().then(|| monitor_cell(*column, &row.reading)))
                    .collect()
            })
            .collect();
        let specs: Vec<Track> = columns
            .iter()
            .zip(&cells)
            .map(|(column, cells)| self.track(*column, cells, &theme, window))
            .collect();
        for row in rows {
            if self.row_focus.contains_key(&row.id) {
                continue;
            }
            let (actions, note) = (cx.focus_handle(), cx.focus_handle());
            let watch = [&actions, &note].map(|handle| {
                [
                    cx.on_focus_in(handle, window, |_, _, cx| cx.notify()),
                    cx.on_focus_out(handle, window, |_, _, _, cx| cx.notify()),
                ]
            });
            let [[a, b], [c, d]] = watch;
            self.row_focus.insert(
                row.id.clone(),
                RowFocus {
                    actions,
                    note,
                    _watch: [a, b, c, d],
                },
            );
        }
        self.row_focus
            .retain(|id, _| rows.iter().any(|row| &row.id == id));
        let (fills, strengths) = self.eased(rows, &columns, &cells, window, cx);
        let more: Vec<AnchorBounds> = rows
            .iter()
            .map(|row| self.more_anchors.entry(row.id.clone()).or_default().clone())
            .collect();
        self.more_anchors
            .retain(|id, _| rows.iter().any(|row| &row.id == id));

        // The width of the pane as it was painted last; a frame that finds it changed
        // draws once more.
        let measured = self.table_bounds.get().map(|bounds| bounds.size.width);
        let container = unzoom(measured.unwrap_or_else(|| window.viewport_size().width));
        let anchor = self.table_bounds.clone();
        cx.on_next_frame(window, move |_, _, cx| {
            if anchor.get().map(|bounds| bounds.size.width) != measured {
                cx.notify();
            }
        });
        let tracks = table_tracks(container, &specs, ACTIONS_WIDTH);
        let viewport = (container - tracks.host - tracks.actions).max(0.);
        self.max_scroll_x = (tracks.middle() - viewport).max(0.);
        if let Some(added) = self.added_column.take()
            && let Some(index) = columns.iter().position(|column| *column == added)
        {
            let (start, end) = tracks.span(index);
            self.scroll_x = scrolled_into_view(self.scroll_x, viewport, start, end);
        }
        // What the first frame works out is for a width it has not measured yet, so it
        // holds nobody to it.
        if measured.is_some() {
            self.scroll_x = self.scroll_x.clamp(0., self.max_scroll_x);
        }
        let scroll_x = self.scroll_x.clamp(0., self.max_scroll_x);

        let mut header_cells = Vec::with_capacity(columns.len());
        for (column, width) in columns.iter().zip(&tracks.columns) {
            header_cells.push(self.header_cell(
                column.label(),
                column.hint(),
                MonitorSortKey::Column(*column),
                !column.is_text(),
                *width,
                cx,
            ));
        }
        let host_heading =
            self.header_cell("Host", "", MonitorSortKey::Host, false, tracks.host, cx);
        let header = div()
            .flex()
            .flex_none()
            .h(px(HEADER_HEIGHT))
            .border_b_1()
            .border_color(p.divider)
            .child(host_heading)
            .child(Self::middle(viewport, &tracks, scroll_x, header_cells))
            .child(div().flex_none().w(px(tracks.actions)).h_full());

        let mut body = div()
            .id("monitor-rows")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.rows_scroll);
        for (row_index, (row, note)) in rows.iter().zip(&notes).enumerate() {
            let stale = row_is_stale(row);
            let middle = match note {
                Some(note) => self.note_cell(row_index, row, note, viewport, &theme, cx),
                None => {
                    let row_cells = columns
                        .iter()
                        .enumerate()
                        .filter_map(|(index, column)| {
                            let cell = cells[index][row_index].as_ref()?;
                            let spot = Spot {
                                row_index,
                                column: *column,
                                width: tracks.columns[index],
                                stale,
                                fill: fills[index][row_index],
                            };
                            Some(self.cell(spot, row, cell, &theme, window))
                        })
                        .collect();
                    Self::middle(viewport, &tracks, scroll_x, row_cells)
                }
            };
            let (id, hovered_id) = (row.id.clone(), row.id.clone());
            let selector = format!("monitor-row-{}", row.id);
            let open = self.on_row(row, RowAction::Open, cx);
            let has_menu = !self.row_menu_entries(row).is_empty();
            let actions = self.actions_cell(
                row_index,
                row,
                more[row_index].clone(),
                strengths[row_index],
                &theme,
                cx,
            );
            body = body.child(
                div()
                    .id(ElementId::Name(selector.clone().into()))
                    .flex()
                    .flex_none()
                    .h(px(ROW_HEIGHT))
                    .border_b_1()
                    .border_color(p.divider)
                    .hover(|style| style.bg(p.action.hover))
                    // The buttons of the row under the pointer come to full strength.
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        this.set_row_hovered(&hovered_id, *hovered, cx);
                    }))
                    .on_click(move |event: &ClickEvent, window, cx| {
                        if event.click_count() == 2 {
                            open(event, window, cx);
                        }
                    })
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                            if has_menu {
                                this.open_row_menu_at(&id, event.position, cx);
                            }
                        }),
                    )
                    .child(self.host_cell(row_index, row, tracks.host, stale, &theme, cx))
                    .child(middle)
                    .child(actions)
                    .debug_selector(move || selector),
            );
        }
        if remote == 0 {
            body = body.child(
                div().px(px(16.)).py(px(16.)).max_w(px(640.)).child(
                    paragraph(
                        "Hosts appear here while a session to them is connected, and are read over that connection. To watch a host without a session, add it under Keep connected.",
                    )
                    .variant(theme.typography.body2)
                    .color(p.text.secondary),
                ),
            );
        } else if rows.is_empty() {
            let filter = self.filter.read(cx).value().trim().to_string();
            body = body.child(
                div().px(px(16.)).py(px(16.)).child(
                    paragraph(format!("No host matches “{filter}”."))
                        .variant(theme.typography.body2)
                        .color(p.text.secondary),
                ),
            );
        }

        div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .on_scroll(cx.listener(|this, event: &ScrollEvent, window, cx| {
                if this.max_scroll_x <= 0. {
                    return;
                }
                let delta = event.delta.pixel_delta(window.line_height());
                // Shift turns the wheel sideways, as it does in a browser.
                let sideways = if delta.x == px(0.) && event.modifiers.shift {
                    delta.y
                } else {
                    delta.x
                };
                if sideways == px(0.) {
                    return;
                }
                let to = (this.scroll_x - unzoom(sideways)).clamp(0., this.max_scroll_x);
                if to != this.scroll_x {
                    this.scroll_x = to;
                    cx.notify();
                }
            }))
            .child(header)
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(body)
                    .child(scrollbar::vertical(&self.rows_scroll, &theme)),
            )
            .children(self.sideways_scrollbar(container, &theme, cx))
            .child(bounds_probe(&self.table_bounds))
            .into_any_element()
    }

    // --- the menus ---------------------------------------------------------------------

    /// The bounds a popover opens from. Where its control was not painted yet (opened by
    /// the window before its first frame), the next frame draws it.
    fn anchored(
        anchor: &AnchorBounds,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let Some(bounds) = anchor.get() else {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
            return None;
        };
        follow_anchor(anchor, bounds, window, cx);
        Some(bounds)
    }

    fn interval_menu(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.interval_open {
            return None;
        }
        let field = Self::anchored(&self.interval_anchor, window, cx)?;
        let theme = *cx.theme();
        let current = self.input.prefs.interval_ms;
        let text = |value: u32| format!("Every {}", monitor_interval_label(value));
        // The list of a select field: as wide as its widest option with the 16px beside it
        // and the paper's border, never narrower than the field, and centred under it.
        let widest = HOST_MONITOR_INTERVALS_MS
            .into_iter()
            .map(|value| measure_text(window, &text(value), fonts::UI, INTERVAL_TEXT, 400.))
            .fold(0., f32::max);
        let width = (widest + 2. * 16. + 2.).max(unzoom(field.size.width));
        let position = whole(point(field.center().x - px(width / 2.), field.bottom()));
        let items = HOST_MONITOR_INTERVALS_MS.into_iter().map(|value| {
            let item = MenuItem::new(("monitor-interval-item", value as usize), text(value))
                .option()
                .font_size(INTERVAL_TEXT)
                .selected(value == current)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.interval_open = false;
                    this.change_prefs(cx, |prefs| prefs.interval_ms = value);
                    cx.notify();
                }));
            named(format!("monitor-interval-{value}"), item)
        });
        let entity = cx.entity().downgrade();
        Some(
            menu::popup(
                position,
                move |_, cx| {
                    let _ = entity.update(cx, |this, cx| {
                        this.interval_open = false;
                        cx.notify();
                    });
                },
                menu::select_paper(&theme)
                    .min_w(px(width))
                    .children(items)
                    .debug_selector(|| "monitor-interval-menu".into()),
            )
            .into_any_element(),
        )
    }

    fn columns_menu(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.columns_open {
            return None;
        }
        let button = Self::anchored(&self.columns_anchor, window, cx)?;
        let theme = *cx.theme();
        let shown = &self.input.prefs.columns;
        // A row is its two lines and the 4px above and below them: a fraction of a pixel
        // more than the whole device pixels it is laid out on.
        let body2 = theme.typography.body2;
        let lines = menu::item_line_height(&theme) + COLUMN_HINT * body2.line_height / body2.size;
        let pitch = 2. * menu::ITEM_PADDING_Y + lines;
        let laid_out = 2. * menu::ITEM_PADDING_Y + device_pixels(lines, window);
        let mut drift = Drift::new(window);
        let items = MONITOR_COLUMNS.into_iter().map(|column| {
            let on = shown.contains(&column);
            let mut item = MenuItem::new(
                ElementId::Name(format!("monitor-column-{}", column.id()).into()),
                column.label(),
            )
            .prefix(
                Checkbox::new(
                    ElementId::Name(format!("monitor-column-box-{}", column.id()).into()),
                    on,
                )
                .small()
                .padding(4.),
                8.,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.added_column = (!on).then_some(column);
                this.change_prefs(cx, |prefs| {
                    prefs.columns = with_monitor_column(&prefs.columns, column, !on);
                });
            }));
            if !column.hint().is_empty() {
                item = item.detail(column.hint()).detail_size(COLUMN_HINT);
            }
            named(format!("monitor-column-{}", column.id()), item)
                .pb(px(drift.under(pitch, laid_out)))
        });
        let entity = cx.entity().downgrade();
        Some(
            menu::popup(
                whole(button.bottom_left()),
                move |_, cx| {
                    let _ = entity.update(cx, |this, cx| {
                        this.columns_open = false;
                        cx.notify();
                    });
                },
                menu::paper(&theme)
                    .children(items)
                    .debug_selector(|| "monitor-columns-menu".into()),
            )
            .into_any_element(),
        )
    }

    /// A host in the list of Keep connected. `unavailable` says why it cannot be ticked;
    /// `under` is the room below the line.
    fn keep_item(
        &self,
        key: String,
        text: String,
        checked: bool,
        unavailable: Option<&'static str>,
        under: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let id = ElementId::Name(format!("monitor-keep-{key}").into());
        let selector = format!("monitor-keep-{key}");
        let (note, disabled) = (unavailable, unavailable.is_some());
        let ink = if disabled {
            p.text.disabled
        } else {
            p.text.primary
        };
        // A line of its own height, which a label alone would round up to a device pixel.
        let line = |size: f32, text: String, ink| {
            let height = keep_line(&theme, size);
            div()
                .h(px(height))
                .child(label(text).size(size).line_height(height).color(ink))
        };
        // The whole line ticks the box.
        let item = ListItemButton::new(id.clone())
            .disabled(disabled)
            .padding(16., 0.)
            .extra_bottom(under)
            .child(
                div().flex().flex_none().mr(px(8.)).child(
                    Checkbox::new((id, "box"), checked)
                        .small()
                        .padding(4.)
                        .disabled(disabled),
                ),
            )
            .child(list_item_text(
                line(KEEP_NAME, text, ink),
                note.map(|note| {
                    line(KEEP_NOTE, note.to_string(), p.text.secondary).into_any_element()
                }),
            ))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.set_kept(&key, !checked, cx);
            }));
        named(selector, item).into_any_element()
    }

    fn keep_popover(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.keep_open {
            return None;
        }
        let bounds = Self::anchored(&self.keep_anchor, window, cx)?;
        let theme = *cx.theme();
        let p = theme.palette;
        let body2 = theme.typography.body2;
        // `variant="body2"` at `fontSize: 12`: the line stays 1.43 of the type.
        let small = body2
            .size(12.)
            .line_height(12. * body2.line_height / body2.size);
        let kept_keys = &self.input.prefs.kept_hosts;
        let query = self.keep_filter.read(cx).value().trim().to_lowercase();
        // Ad-hoc targets have no sidebar entry to tick, so they are listed here to untick.
        let mut entries: Vec<KeepEntry> = kept_keys
            .iter()
            .filter(|key| key.starts_with(TARGET_KEY))
            .map(|key| KeepEntry::Host {
                key: key.clone(),
                label: key[TARGET_KEY.len()..].to_string(),
                ticked: true,
                unavailable: None,
            })
            .collect();
        for group in &self.groups {
            let hosts: Vec<(String, EnvironmentHost)> = group
                .hosts
                .iter()
                .filter_map(|host| {
                    let environment_host = environment_host_for_managed(host)?;
                    (query.is_empty() || environment_host.label.to_lowercase().contains(&query))
                        .then(|| (managed_host_key(host), environment_host))
                })
                .collect();
            if hosts.is_empty() {
                continue;
            }
            entries.push(KeepEntry::Group(group.label.clone()));
            for (key, host) in hosts {
                entries.push(KeepEntry::Host {
                    ticked: kept_keys.contains(&key),
                    key,
                    label: host.label.clone(),
                    unavailable: host
                        .uses_system_open_ssh()
                        .then_some("Uses system OpenSSH, which only connects in a terminal"),
                });
            }
        }
        let mut list = div()
            .id("monitor-keep-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        let none = entries.is_empty();
        let mut drift = Drift::new(window);
        let mut entries = entries.into_iter().peekable();
        while let Some(entry) = entries.next() {
            match entry {
                KeepEntry::Group(text) => {
                    drift.under(KEEP_GROUP, device_pixels(KEEP_GROUP, window));
                    list = list.child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .h(px(KEEP_GROUP))
                            .px(px(16.))
                            .bg(p.background_paper)
                            .child(label(text).size(11.).weight(500.).color(p.text.secondary)),
                    );
                }
                KeepEntry::Host {
                    key,
                    label,
                    ticked,
                    unavailable,
                } => {
                    // The 1px between two lines is one margin of the two that meet there;
                    // the last line of a run has its own under it.
                    let last = !matches!(entries.peek(), Some(KeepEntry::Host { .. }));
                    let (height, drawn) = keep_row(&theme, unavailable.is_some(), window);
                    let under = drift.under(LIST_GAP + height, LIST_GAP + drawn)
                        + if last { LIST_GAP } else { 0. };
                    list = list.child(self.keep_item(key, label, ticked, unavailable, under, cx));
                }
            }
        }
        if none {
            let text = if query.is_empty() {
                "No SSH hosts saved yet."
            } else {
                "No SSH host matches."
            };
            list = list.child(
                div()
                    .px(px(16.))
                    .py(px(12.))
                    .child(paragraph(text).variant(small).color(p.text.secondary))
                    .debug_selector(|| "monitor-keep-none".into()),
            );
        }
        let most = (unzoom(window.viewport_size().height) - 96.).min(520.);
        let paper = menu::popover_paper(&theme)
            .w(px(340.))
            .max_h(px(most))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .px(px(12.))
                    .pt(px(12.))
                    .pb(px(8.))
                    .child(
                        div().mb(px(8.)).child(
                            paragraph(
                                "Muxus connects to the hosts ticked here while the monitor is open, so they are read without a session. It never asks for a password or code by itself: such a host waits for you to connect it.",
                            )
                            .variant(small)
                            .color(p.text.secondary),
                        ),
                    )
                    .child(
                        FormField::input("monitor-keep-filter", &self.keep_filter)
                            .compact(13. * 1.4375 + 17., 13.)
                            .placeholder("Search hosts"),
                    ),
            )
            .child(list)
            .debug_selector(|| "monitor-keep-popover".into());
        let entity = cx.entity().downgrade();
        Some(
            menu::popup_at(
                // Its right edge under the button's; the popup keeps 16px of room on its
                // far side.
                whole(bounds.bottom_right()) + point(px(16.), px(0.)),
                Anchor::TopRight,
                move |_, cx| {
                    let _ = entity.update(cx, |this, cx| {
                        this.keep_open = false;
                        cx.notify();
                    });
                },
                paper,
            )
            .into_any_element(),
        )
    }

    fn row_menu(
        &self,
        rows: &[MonitorRow],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let open = self.row_menu.as_ref()?;
        let row = rows.iter().find(|row| row.id == open.row)?;
        // Under the left end of the "…" button, or where the pointer pressed.
        let position = match &open.at {
            RowMenuAt::Button(anchor) => whole(Self::anchored(anchor, window, cx)?.bottom_left()),
            RowMenuAt::Pointer(position) => *position,
        };
        let theme = *cx.theme();
        let mut paper = menu::paper(&theme);
        for (index, (text, action, divider)) in self.row_menu_entries(row).into_iter().enumerate() {
            let item = MenuItem::new(("monitor-row-menu", index), text)
                .on_click(self.on_row(row, action, cx));
            paper = paper.child(named(format!("monitor-row-menu-{text}"), item));
            if divider {
                paper = paper.child(menu::menu_divider(&theme));
            }
        }
        let entity = cx.entity().downgrade();
        Some(
            menu::popup(
                position,
                move |_, cx| {
                    let _ = entity.update(cx, |this, cx| {
                        this.row_menu = None;
                        cx.notify();
                    });
                },
                paper.debug_selector(|| "monitor-row-menu".into()),
            )
            .into_any_element(),
        )
    }
}

/// An entry of a menu under a name a test finds it by.
fn named(name: String, entry: impl IntoElement) -> Div {
    div().debug_selector(move || name).child(entry)
}

impl Render for HostMonitorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.tooltips.frame(cx.entity_id(), cx);
        let p = cx.theme().palette;
        let all = self.rows(cx);
        let remote = all.iter().filter(|row| !row.local).count();
        let rows = self.shown_rows(cx);
        div()
            .flex()
            .flex_col()
            .size_full()
            .min_w_0()
            .bg(p.background_default)
            .child(self.toolbar(remote, cx))
            .child(self.table(&rows, remote, window, cx))
            .children(self.interval_menu(window, cx))
            .children(self.columns_menu(window, cx))
            .children(self.keep_popover(window, cx))
            .children(self.row_menu(&all, window, cx))
    }
}
