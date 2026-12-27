//! `components/HostMonitorViewImpl.tsx`: the host monitor as an element a window mounts
//! in a tab. The window feeds it what it reads of the window ([`MonitorInput`]) and the
//! host lists ([`MonitorCatalog`]), and does what it asks for ([`HostMonitorEvent`]).

use std::collections::{HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};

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
    Anchor, AnyElement, App, AppContext, ClickEvent, ClipboardItem, Context, DragMoveEvent,
    ElementId, EmptyView, Entity, EventEmitter, InteractiveElement, IntoElement, KeyDownEvent,
    MouseButton, MouseDownEvent, ParentElement, Pixels, Point, Render, ScrollEvent, ScrollHandle,
    SharedString, StatefulInteractiveElement, Styled, Subscription, Task, Window, div, px,
};
use muxus_ui::host_icon::host_icon;
use muxus_ui::host_name::host_name;
use muxus_ui::icon::{SMALL, icon};
use muxus_ui::label::{label, paragraph};
use muxus_ui::text::measure_text;
use muxus_ui::theme::{ActiveTheme, Status, Theme, fonts, layout};
use muxus_ui::widgets::form_field::{FieldBody, FormField};
use muxus_ui::widgets::list::{ListItemButton, list_item_text};
use muxus_ui::widgets::menu::{self, MenuItem};
use muxus_ui::widgets::scrollbar::{self, page_toward, scrolled_for_thumb_top, thumb_geometry};
use muxus_ui::widgets::tooltip::{AnchorBounds, Tooltip, bounds_probe};
use muxus_ui::widgets::tooltip_lines::LinesTooltip;
use muxus_ui::widgets::typography::{self, VariantExt};
use muxus_ui::widgets::{
    Button, ButtonColor, Checkbox, CircularProgress, IconButton, UsageLevel, UsageMeter,
};
use muxus_ui::zoom::unzoom;

use super::columns::{
    DEFAULT_MONITOR_COLUMNS, DEFAULT_MONITOR_SORT, MONITOR_COLUMNS, MonitorColumn, MonitorSort,
    MonitorSortKey, next_monitor_sort, with_monitor_column,
};
use super::keep::{KeptHosts, KeptHostsEvent, keepable};
use super::layout::{TableTracks, Track, scrolled_into_view, table_tracks};
use super::model::{
    LATENCY_CRITICAL_MS, LATENCY_WARNING_MS, MonitorCell, is_monitor_interval, monitor_cell,
    monitor_interval_label, sort_monitor_rows,
};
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
/// A row's buttons: three of 24px with 4px beside them.
const ACTION_SIZE: f32 = 24.;
const ACTIONS_WIDTH: f32 = 3. * ACTION_SIZE + 8.;
/// The sort arrow of a header, which keeps its room while hidden.
const SORT_ARROW: f32 = 16.;
/// An ad-hoc target on the keep-connected list, which no sidebar host stands for.
const TARGET_KEY: &str = "target:";
/// What the workloads panel is called (`ENVIRONMENTS_PANEL_LABEL`).
const ENVIRONMENTS_PANEL_LABEL: &str = "Workloads";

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

struct RowMenu {
    position: Point<Pixels>,
    row: String,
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
    hovered: Option<Hovered>,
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

/// Where a cell is in the table.
#[derive(Clone, Copy)]
struct Spot {
    row_index: usize,
    column: MonitorColumn,
    width: f32,
    /// The values of its row are older than the row's state.
    stale: bool,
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
            hovered: None,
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
                div().flex_none().mt(top(28.)).child(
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
                    .child(
                        Button::new("monitor-keep", keep_label)
                            .color(ButtonColor::Inherit)
                            .start_icon(pin)
                            .min_width(0.)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.keep_open = true;
                                this.keep_filter.update(cx, |state, cx| {
                                    state.set_value("", window, cx);
                                    state.focus(window, cx);
                                });
                                cx.notify();
                            })),
                    )
                    .child(bounds_probe(&self.keep_anchor)),
            )
            .child(
                div()
                    .relative()
                    .flex_none()
                    .mt(top(button))
                    .child(
                        Button::new("monitor-columns", "Columns")
                            .color(ButtonColor::Inherit)
                            .start_icon("ViewColumnOutlined")
                            .min_width(0.)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.columns_open = true;
                                cx.notify();
                            })),
                    )
                    .child(bounds_probe(&self.columns_anchor)),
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
                MonitorCell::Text { text, .. } => {
                    measure_text(window, text, fonts::UI, CELL_TEXT, 400.)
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
            button = button.tooltip(Tooltip::text(hint));
        }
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
                element
                    .child(
                        // Named by its host, so a row that moves takes its meter along.
                        UsageMeter::new(
                            SharedString::from(format!("meter-{}-{column:?}", row.id)),
                            *fraction as f32,
                            usage_level(*fraction),
                        )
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
        match cell.detail() {
            Some(detail) if detail.contains('\n') => {
                // One line per card.
                let anchor = AnchorBounds::default();
                let lines = detail.lines().map(str::to_string).collect();
                element
                    .child(bounds_probe(&anchor))
                    .tooltip(LinesTooltip::builder(lines, None, anchor))
                    .into_any_element()
            }
            Some(detail) => element
                .tooltip(Tooltip::text(detail.to_string()))
                .into_any_element(),
            None => element.into_any_element(),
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
            text = text.tooltip(Tooltip::text(detail));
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
                // The button's line: 12px type on a line 1.75 of it.
                div().flex_none().mt(in_row(12. * 1.75)).child(
                    Button::new(("monitor-note-button", row_index), text)
                        .min_width(0.)
                        .padding_y(0.)
                        .padding_x(6.)
                        .font_size(12.)
                        .on_click(self.on_row(row, RowAction::Note(action), cx)),
                )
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
            name = name
                .cursor_pointer()
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    this.set_hovered(Hovered::Name(id.clone()), *hovered, cx);
                }))
                .on_click(self.on_row(row, RowAction::Open, cx))
                .tooltip(Tooltip::text(tooltip));
        }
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
            // The name comes first, and the address has what is left beside it.
            cell = cell.child(
                div().flex_1().min_w_0().mt(in_row(11. * 1.5)).child(
                    label(address.clone())
                        .family(fonts::MONO)
                        .size(11.)
                        .color(p.text.secondary),
                ),
            );
        }
        if stale {
            let message = row
                .reading
                .message
                .as_deref()
                .unwrap_or("The last reading failed");
            cell = cell.child(
                div()
                    .id(("monitor-stale", row_index))
                    .flex()
                    .flex_none()
                    .mt(in_row(14.))
                    .child(icon(
                        "WarningAmberOutlined",
                        14.,
                        theme.status_text_color(Status::Warning),
                    ))
                    .tooltip(Tooltip::text(format!("{message}. These values are older."))),
            );
        }
        cell.into_any_element()
    }

    fn actions_cell(
        &self,
        row_index: usize,
        row: &MonitorRow,
        group: SharedString,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = theme.palette;
        let action = |name: &'static str, glyph: &'static str, tooltip: String| {
            IconButton::new(ElementId::Name(format!("{name}-{row_index}").into()), glyph)
                .icon_size(16.)
                .padding(4.)
                .tooltip(tooltip)
        };
        let mut buttons = div()
            .flex()
            .flex_none()
            .items_center()
            .mt(in_row(ACTION_SIZE))
            .opacity(if row.kept { 1. } else { 0.55 })
            .group_hover(group, |style| style.opacity(1.))
            // A press on a button is the button's, not the row's.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        if Self::opens_terminal(row) {
            buttons = buttons.child(
                action(
                    "monitor-terminal",
                    "TerminalOutlined",
                    format!("New terminal on {}", row.label),
                )
                .on_click(self.on_row(row, RowAction::NewTerminal, cx)),
            );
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
            let mut pin = action("monitor-pin", glyph, tooltip.to_string()).on_click(self.on_row(
                row,
                RowAction::ToggleKeep,
                cx,
            ));
            if row.kept {
                pin = pin.ink(p.primary.main);
            }
            buttons = buttons.child(pin);
        } else {
            // The same room as the pin, so the buttons of every row line up.
            buttons = buttons.child(div().w(px(ACTION_SIZE)).flex_none());
        }
        if !self.row_menu_entries(row).is_empty() {
            let id = row.id.clone();
            buttons = buttons.child(
                action(
                    "monitor-more",
                    "MoreHoriz",
                    format!("More actions for {}", row.label),
                )
                .on_click(cx.listener(
                    move |this, event: &ClickEvent, window, cx| {
                        let position = event
                            .mouse_position()
                            .unwrap_or_else(|| window.mouse_position());
                        this.row_menu = Some(RowMenu {
                            position,
                            row: id.clone(),
                        });
                        cx.notify();
                    },
                )),
            );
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

    /// The scrollbar of the part that scrolls sideways, along the table's lower edge. The
    /// kit's scrollbar follows a scroll container; this part is moved by hand, because the
    /// host and the buttons stay where they are, so its thumb is drawn here on the same
    /// sizes and worked the same way.
    fn sideways_scrollbar(
        &self,
        host: f32,
        viewport: f32,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (length, left) = thumb_geometry(viewport, self.max_scroll_x, self.scroll_x, 20.)?;
        let bounds = self.table_bounds.clone();
        // Where the pointer is along the track.
        let along = move |position: Point<Pixels>| {
            let origin = bounds
                .get()
                .map(|bounds| bounds.origin.x)
                .unwrap_or_default();
            unzoom(position.x - origin) - host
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
            .h(px(6.))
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
                        viewport,
                        this.max_scroll_x,
                        length,
                        along(event.event.position) - grab,
                    );
                    if to != this.scroll_x {
                        this.scroll_x = to;
                        cx.notify();
                    }
                }
            }));
        let release = |this: &mut Self, cx: &mut Context<Self>| {
            if this.scroll_grab.take().is_some() {
                cx.notify();
            }
        };
        Some(
            div()
                .id("monitor-sideways")
                .absolute()
                .bottom_0()
                .left(px(host))
                .w(px(viewport))
                .h(px(10.))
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
                                viewport,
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
                .into_any_element(),
        )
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
        self.scroll_x = self.scroll_x.clamp(0., self.max_scroll_x);
        let scroll_x = self.scroll_x;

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
        let header = div()
            .flex()
            .flex_none()
            .h(px(HEADER_HEIGHT))
            .border_b_1()
            .border_color(p.divider)
            .child(self.header_cell("Host", "", MonitorSortKey::Host, false, tracks.host, cx))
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
            let group: SharedString = format!("monitor-row-{row_index}").into();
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
                            };
                            Some(self.cell(spot, row, cell, &theme, window))
                        })
                        .collect();
                    Self::middle(viewport, &tracks, scroll_x, row_cells)
                }
            };
            let id = row.id.clone();
            let open = self.on_row(row, RowAction::Open, cx);
            let has_menu = !self.row_menu_entries(row).is_empty();
            body = body.child(
                div()
                    .id(ElementId::Name(format!("monitor-row-{}", row.id).into()))
                    .group(group.clone())
                    .flex()
                    .flex_none()
                    .h(px(ROW_HEIGHT))
                    .border_b_1()
                    .border_color(p.divider)
                    .hover(|style| style.bg(p.action.hover))
                    .on_click(move |event: &ClickEvent, window, cx| {
                        if event.click_count() == 2 {
                            open(event, window, cx);
                        }
                    })
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                            if has_menu {
                                this.row_menu = Some(RowMenu {
                                    position: event.position,
                                    row: id.clone(),
                                });
                                cx.notify();
                            }
                        }),
                    )
                    .child(self.host_cell(row_index, row, tracks.host, stale, &theme, cx))
                    .child(middle)
                    .child(self.actions_cell(row_index, row, group, &theme, cx)),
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
            .children(self.sideways_scrollbar(tracks.host, viewport, &theme, cx))
            .child(bounds_probe(&self.table_bounds))
            .into_any_element()
    }

    // --- the menus ---------------------------------------------------------------------

    fn interval_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.interval_open {
            return None;
        }
        let position = menu::below(&self.interval_anchor)?;
        let theme = *cx.theme();
        let current = self.input.prefs.interval_ms;
        let items = HOST_MONITOR_INTERVALS_MS.into_iter().map(|value| {
            MenuItem::new(
                ("monitor-interval-item", value as usize),
                format!("Every {}", monitor_interval_label(value)),
            )
            .option()
            .dense()
            .selected(value == current)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.interval_open = false;
                this.change_prefs(cx, |prefs| prefs.interval_ms = value);
                cx.notify();
            }))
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
                menu::select_paper(&theme).children(items),
            )
            .into_any_element(),
        )
    }

    fn columns_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.columns_open {
            return None;
        }
        let position = menu::below(&self.columns_anchor)?;
        let theme = *cx.theme();
        let shown = &self.input.prefs.columns;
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
                item = item.detail(column.hint());
            }
            item
        });
        let entity = cx.entity().downgrade();
        Some(
            menu::popup(
                position,
                move |_, cx| {
                    let _ = entity.update(cx, |this, cx| {
                        this.columns_open = false;
                        cx.notify();
                    });
                },
                menu::paper(&theme).children(items),
            )
            .into_any_element(),
        )
    }

    /// A host in the list of Keep connected. `unavailable` says why it cannot be ticked.
    fn keep_item(
        &self,
        key: String,
        text: String,
        checked: bool,
        unavailable: Option<&'static str>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = cx.theme().palette;
        let id = ElementId::Name(format!("monitor-keep-{key}").into());
        let (note, disabled) = (unavailable, unavailable.is_some());
        let ink = if disabled {
            p.text.disabled
        } else {
            p.text.primary
        };
        // The whole line ticks the box.
        ListItemButton::new(id.clone())
            .disabled(disabled)
            .padding(16., 0.)
            .child(
                div().flex().flex_none().mr(px(8.)).child(
                    Checkbox::new((id, "box"), checked)
                        .small()
                        .padding(4.)
                        .disabled(disabled),
                ),
            )
            .child(list_item_text(
                label(text).size(13.).color(ink),
                note.map(|note| {
                    label(note)
                        .size(11.)
                        .color(p.text.secondary)
                        .into_any_element()
                }),
            ))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.set_kept(&key, !checked, cx);
            }))
            .into_any_element()
    }

    fn keep_popover(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.keep_open {
            return None;
        }
        let bounds = self.keep_anchor.get()?;
        let theme = *cx.theme();
        let p = theme.palette;
        let kept_keys = &self.input.prefs.kept_hosts;
        let query = self.keep_filter.read(cx).value().trim().to_lowercase();
        let mut list = div()
            .id("monitor-keep-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        // Ad-hoc targets have no sidebar entry to tick, so they are listed here to untick.
        let ad_hoc: Vec<&String> = kept_keys
            .iter()
            .filter(|key| key.starts_with(TARGET_KEY))
            .collect();
        for key in &ad_hoc {
            list = list.child(self.keep_item(
                (*key).clone(),
                key[TARGET_KEY.len()..].to_string(),
                true,
                None,
                cx,
            ));
        }
        let mut sections = 0;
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
            sections += 1;
            list = list.child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .h(px(26.))
                    .px(px(16.))
                    .bg(p.background_paper)
                    .child(
                        label(group.label.clone())
                            .size(11.)
                            .weight(500.)
                            .color(p.text.secondary),
                    ),
            );
            for (key, host) in hosts {
                let system = host.uses_system_open_ssh();
                let ticked = kept_keys.contains(&key);
                list = list.child(self.keep_item(
                    key,
                    host.label.clone(),
                    ticked,
                    system.then_some("Uses system OpenSSH, which only connects in a terminal"),
                    cx,
                ));
            }
        }
        if sections == 0 && ad_hoc.is_empty() {
            let text = if query.is_empty() {
                "No SSH hosts saved yet."
            } else {
                "No SSH host matches."
            };
            list = list.child(
                div().px(px(16.)).py(px(12.)).child(
                    paragraph(text)
                        .variant(theme.typography.body2)
                        .size(12.)
                        .color(p.text.secondary),
                ),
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
                            .variant(theme.typography.body2)
                            .size(12.)
                            .color(p.text.secondary),
                        ),
                    )
                    .child(
                        FormField::input("monitor-keep-filter", &self.keep_filter)
                            .compact(13. * 1.4375 + 17., 13.)
                            .placeholder("Search hosts"),
                    ),
            )
            .child(list);
        let entity = cx.entity().downgrade();
        Some(
            menu::popup_at(
                bounds.bottom_right(),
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

    fn row_menu(&self, rows: &[MonitorRow], cx: &mut Context<Self>) -> Option<AnyElement> {
        let open = self.row_menu.as_ref()?;
        let row = rows.iter().find(|row| row.id == open.row)?;
        let theme = *cx.theme();
        let mut paper = menu::paper(&theme);
        for (index, (text, action, divider)) in self.row_menu_entries(row).into_iter().enumerate() {
            paper = paper.child(
                MenuItem::new(("monitor-row-menu", index), text)
                    .on_click(self.on_row(row, action, cx)),
            );
            if divider {
                paper = paper.child(menu::menu_divider(&theme));
            }
        }
        let entity = cx.entity().downgrade();
        Some(
            menu::popup(
                open.position,
                move |_, cx| {
                    let _ = entity.update(cx, |this, cx| {
                        this.row_menu = None;
                        cx.notify();
                    });
                },
                paper,
            )
            .into_any_element(),
        )
    }
}

impl Render for HostMonitorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
            .children(self.interval_menu(cx))
            .children(self.columns_menu(cx))
            .children(self.keep_popover(window, cx))
            .children(self.row_menu(&all, cx))
    }
}
