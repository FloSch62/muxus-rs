//! The host monitor (`components/HostMonitorViewImpl.tsx`): this computer and every host Muxus
//! is connected to in one sortable table, read over the connections that already exist. Hosts
//! on the keep-connected list get a connection of their own while the monitor is open; nothing
//! else is ever dialed for it.
//!
//! The window owns one view per monitor tab and feeds it a [`MonitorInput`]; what the view asks
//! of the window (preferences, sessions, sign-in questions) comes back as
//! [`HostMonitorEvent`]s. The view reads hosts only while its tab is shown: hidden, it drops
//! its stream and the backend reads nothing for it.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use muxus_core::host_monitor::{
    HOST_MONITOR_INTERVALS_MS, HostMonitorServerMessage, HostMonitorWatch, MonitoredHost,
    MonitoredHostState,
};
use muxus_session::stats::monitor::HostMonitorHandle;
use muxus_session::stats::view::{MeterLevel, meter_level};
use muxus_session::{Backend, SessionHandle};
use muxus_store::prefs::state::{MonitorColumn, MonitorSort, MonitorSortKey};
use muxus_ui::color::{alpha, try_hex};
use muxus_ui::gpui_kit::base::input::{InputEvent, InputState};
use muxus_ui::gpui_kit::prelude::FluentBuilder;
use muxus_ui::gpui_kit::{
    Anchor, AnyElement, App, AppContext, AsyncApp, ClickEvent, ClipboardItem, Context, Div,
    DragMoveEvent, ElementId, EmptyView, Entity, EventEmitter, Hsla, InteractiveElement,
    IntoElement, MouseButton, MouseDownEvent, ParentElement, Pixels, Point, Render, ScrollHandle,
    SharedString, StatefulInteractiveElement, Styled, Subscription, Task, WeakEntity, Window, div,
    percentage, px,
};
use muxus_ui::icon::icon;
use muxus_ui::label::{label, paragraph};
use muxus_ui::theme::{ActiveTheme, Status, Theme, fonts, layout, weight};
use muxus_ui::widgets::menu::{self, MenuItem, menu_divider};
use muxus_ui::widgets::progress::CircularProgress;
use muxus_ui::widgets::scrollbar::{page_toward, scrolled_for_thumb_top, thumb_geometry};
use muxus_ui::widgets::search_field::search_field;
use muxus_ui::widgets::select::Select;
use muxus_ui::widgets::tooltip::{AnchorBounds, bounds_probe};
use muxus_ui::widgets::{Button, ButtonColor, Checkbox, IconButton, Tooltip};

use super::columns::{
    HOST_SORT_KEY, LATENCY_CRITICAL_MS, LATENCY_WARNING_MS, MONITOR_COLUMNS, MonitorCell,
    MonitorRowStatus, is_monitor_text_column, monitor_cell, monitor_column_hint,
    monitor_column_label, monitor_interval_label, next_monitor_sort, sort_monitor_rows,
    with_monitor_column,
};
use super::dial::{Ask, closed, dial_profile, refusal};
use super::keep::{
    DialAttempt, KeptHostState, KeptHostStatus, KeptHosts, Retry, TARGET_KEY, can_keep,
    resolve_kept_hosts,
};
use super::rows::{
    MonitorRow, MonitorRowsInput, build_monitor_rows, forced_connections, monitor_row_matches,
};
use super::stream::{MonitorStream, monitor_watch};
use crate::features::environments::model::{
    EnvironmentHost, environment_host_for_managed, environment_host_for_profile,
};
use crate::features::forwarding::start::{DialAnswer, DialPrompt};
use crate::features::host_icons::art::{chosen_host_icons, session_host_icon_name};
use crate::hosts::{ManagedHostGroup, group_managed_hosts, managed_host_key};
use crate::model::{Catalog, SessionProfile, SshProfile};
use crate::state::tabs::SessionSetEntry;

const ROW_HEIGHT: f32 = 30.;
/// Readings of many hosts arrive within moments of each other. They reach the table together,
/// so it draws once for the lot instead of once per host.
const FLUSH: Duration = Duration::from_millis(60);
/// Room for a meter: the bar, its gap and four characters of figures.
const METER_WIDTH: f32 = 44. + 6. + 4. * MONO_CHAR;
/// JetBrains Mono at 12px advances 0.6em per character; the arrows of the rates run wider, so
/// a little room is added rather than cut a figure short.
const MONO_CHAR: f32 = 7.5;
const CELL_PADDING: f32 = 10.;
const HOST_MIN_WIDTH: f32 = 200.;
const TEXT_MIN_WIDTH: f32 = 120.;
/// The row's buttons: a terminal, the pin and the menu, 24px each, and the cell's padding.
const ACTIONS_WIDTH: f32 = 3. * 24. + 8.;

/// A tab of the window, as far as the monitor needs it: the host's tab to go to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MonitorTab {
    pub id: String,
    pub conn_id: Option<String>,
    /// A shell on this computer that enters no container.
    pub plain_local: bool,
}

/// What the view reads of its window. The sidebar's hosts come separately, through
/// [`HostMonitorView::set_catalog`], as they change far less often.
#[derive(Clone, Debug, PartialEq)]
pub struct MonitorInput {
    /// The tab is in front in its pane and the window is on screen.
    pub shown: bool,
    pub columns: Vec<MonitorColumn>,
    pub sort: MonitorSort,
    pub interval_ms: f64,
    /// The keep-connected list, by sidebar key or `target:` key.
    pub kept_keys: Vec<String>,
    pub tabs: Vec<MonitorTab>,
    /// The SSH keepalive preference, sent with the monitor's own dials.
    pub keepalive_seconds: f64,
}

impl Default for MonitorInput {
    fn default() -> Self {
        Self {
            shown: false,
            columns: muxus_store::prefs::state::DEFAULT_MONITOR_COLUMNS.to_vec(),
            sort: MonitorSort::default(),
            interval_ms: muxus_core::host_monitor::DEFAULT_HOST_MONITOR_INTERVAL_MS as f64,
            kept_keys: Vec::new(),
            tabs: Vec::new(),
            keepalive_seconds: 0.,
        }
    }
}

/// What the monitor asks of its window.
pub enum HostMonitorEvent {
    Columns(Vec<MonitorColumn>),
    Sort(MonitorSort),
    Interval(f64),
    /// The keep-connected list, in its new order.
    Kept(Vec<String>),
    /// Show a tab of the window.
    Activate(String),
    /// A new shell on this computer.
    OpenLocal,
    Open(SessionSetEntry),
    /// The containers and VMs of a host.
    ShowEnvironments(EnvironmentHost),
    /// A dial the user started asks a sign-in question; answer on `reply` (dropping it cancels).
    Prompt {
        prompt: DialPrompt,
        reply: async_channel::Sender<DialAnswer>,
    },
}

/// What a row's buttons and menu entries do.
#[derive(Clone, Debug)]
enum RowAction {
    Activate(String),
    OpenLocal,
    Open(SessionSetEntry),
    ShowEnvironments(EnvironmentHost),
    Copy(String),
}

#[derive(Clone, Debug)]
struct MenuEntry {
    label: &'static str,
    action: RowAction,
    divider: bool,
}

/// What a row's note offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoteAction {
    Read,
    Retry,
    Connect,
}

/// Why a row has no numbers, and what the user can do about it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowNote {
    pub text: String,
    /// The longer story, shown when the pointer rests on the note.
    pub detail: Option<&'static str>,
    pub tone: Option<Status>,
    pub busy: bool,
    pub action: Option<NoteAction>,
}

impl RowNote {
    fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            detail: None,
            tone: None,
            busy: false,
            action: None,
        }
    }

    fn busy(text: &str) -> Self {
        Self {
            busy: true,
            ..Self::new(text)
        }
    }
}

/// Why a row has no numbers, and what the user can do about it (`rowNote`).
pub fn row_note(row: &MonitorRow) -> Option<RowNote> {
    if row.host.is_none() {
        return Some(match &row.kept_state {
            None => RowNote::busy("Connecting\u{2026}"),
            Some(state) => match state.status {
                KeptHostStatus::Connecting | KeptHostStatus::Connected => {
                    RowNote::busy("Connecting\u{2026}")
                }
                KeptHostStatus::SignIn => RowNote {
                    detail: Some(
                        "Muxus does not ask for passwords, codes or host key answers by itself. Connect asks for them now.",
                    ),
                    tone: Some(Status::Warning),
                    action: Some(NoteAction::Connect),
                    ..RowNote::new("Sign-in needed")
                },
                KeptHostStatus::Failed => RowNote {
                    detail: Some(
                        "Muxus tries again by itself. Connect tries now, and asks for whatever the login needs.",
                    ),
                    tone: Some(Status::Error),
                    action: Some(NoteAction::Connect),
                    ..RowNote::new(format!(
                        "Not connected: {}",
                        state.message.as_deref().unwrap_or("the connection failed")
                    ))
                },
            },
        });
    }
    let reading = &row.reading;
    if reading.status == MonitorRowStatus::Ok || reading.view.is_some() {
        return None;
    }
    Some(match reading.status {
        MonitorRowStatus::Ok => return None,
        MonitorRowStatus::Waiting => RowNote::busy("Reading\u{2026}"),
        MonitorRowStatus::Unread(MonitoredHostState::Idle) => RowNote {
            detail: Some(
                "A reading runs a command on the host, and some network devices drop the whole connection when asked. Muxus therefore only reads hosts whose shell session already ran one. Read anyway asks this host once.",
            ),
            action: Some(NoteAction::Read),
            ..RowNote::new("Not read: no command has run on this connection yet")
        },
        MonitorRowStatus::Unread(MonitoredHostState::Unsupported) => RowNote {
            action: Some(NoteAction::Retry),
            ..RowNote::new("No statistics: the host does not run the commands they are read with")
        },
        MonitorRowStatus::Unread(MonitoredHostState::Error) => RowNote {
            detail: Some("Muxus tries again by itself."),
            tone: Some(Status::Error),
            ..RowNote::new(
                reading
                    .message
                    .clone()
                    .unwrap_or_else(|| "The last reading failed".into()),
            )
        },
    })
}

/// The tab a row's host is open in: this computer's plain shell, or a tab on one of the host's
/// connections.
pub fn row_tab<'a>(row: &MonitorRow, tabs: &'a [MonitorTab]) -> Option<&'a MonitorTab> {
    if row.local {
        return tabs.iter().find(|tab| tab.plain_local);
    }
    let conn_ids = row.host.as_ref().map(|host| host.conn_ids.as_slice())?;
    tabs.iter().find(|tab| {
        tab.conn_id
            .as_ref()
            .is_some_and(|conn_id| conn_ids.contains(conn_id))
    })
}

/// How wide a column of numbers is: its widest cell or its header, as a table's
/// `max-content` would size it.
fn column_width(column: MonitorColumn, rows: &[MonitorRow]) -> f32 {
    let header = monitor_column_label(column).chars().count() as f32 * 6.3 + 16.;
    let widest = rows
        .iter()
        .map(|row| match monitor_cell(column, &row.reading) {
            MonitorCell::Meter { .. } => METER_WIDTH,
            MonitorCell::Text { text, .. } if column == MonitorColumn::Users => {
                text.chars().count() as f32 * 6.6
            }
            MonitorCell::Text { text, .. } => text.chars().count() as f32 * MONO_CHAR,
            MonitorCell::Empty => MONO_CHAR,
        })
        .fold(0., f32::max);
    header.max(widest) + 2. * CELL_PADDING
}

/// A column's share of the table: a fixed width, or (System, Kernel) a share of what is left.
#[derive(Clone, Copy, Debug, PartialEq)]
enum ColumnSize {
    Fixed(f32),
    Flexible,
}

fn sized(div: Div, basis: f32, grow: f32) -> Div {
    let mut div = div.flex_basis(px(basis)).min_w(px(basis)).flex_shrink_0();
    div.style().flex_grow = Some(grow);
    div
}

/// Where the Host and actions cells sit while the table is scrolled sideways (CSS
/// `position: sticky` at both ends): `left` px scrolled, `right` px still to scroll.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Pin {
    left: f32,
    right: f32,
}

impl Pin {
    /// Painted after the scrolling cells, so it covers them.
    fn host(self, background: Hsla) -> Div {
        div()
            .absolute()
            .top_0()
            .bottom_0()
            .left(px(self.left))
            .w(px(HOST_MIN_WIDTH))
            .flex()
            .bg(background)
    }

    fn actions(self, background: Hsla) -> Div {
        div()
            .absolute()
            .top_0()
            .bottom_0()
            .right(px(self.right))
            .w(px(ACTIONS_WIDTH))
            .flex()
            .bg(background)
    }
}

/// What dragging the table's scrollbar thumb carries.
struct TableThumbDrag;

/// The table scrollbar's thumb: its length and its start, or `None` when the table fits.
fn table_thumb(handle: &ScrollHandle) -> Option<(f32, f32)> {
    thumb_geometry(
        f32::from(handle.bounds().size.width),
        f32::from(handle.max_offset().x),
        -f32::from(handle.offset().x),
        20.,
    )
}

fn scroll_table_to(handle: &ScrollHandle, scrolled: f32) {
    let offset = handle.offset();
    handle.set_offset(Point::new(px(-scrolled), offset.y));
}

struct Dial {
    attempt: u64,
    handle: Option<Rc<SessionHandle>>,
    _task: Task<()>,
}

pub struct HostMonitorView {
    backend: Option<Backend>,
    input: MonitorInput,
    catalog: Catalog,
    catalog_ready: bool,
    groups: Vec<ManagedHostGroup>,
    sidebar_hosts: HashMap<String, EnvironmentHost>,
    chosen_icons: HashMap<String, String>,
    kept_hosts: Vec<EnvironmentHost>,
    stream: MonitorStream,
    /// The rows are fixed readings handed in without a backend (the documentation scenes).
    fixed: bool,
    handle: Option<HostMonitorHandle>,
    watching: Option<HostMonitorWatch>,
    pump: Option<Task<()>>,
    kept: KeptHosts,
    dials: HashMap<String, Dial>,
    retries: HashMap<u64, Task<()>>,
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
    menu: Option<(Point<Pixels>, Vec<MenuEntry>)>,
    /// The table's sideways scroll, which the pinned Host and actions cells follow.
    table_scroll: ScrollHandle,
    /// Where the scrollbar's thumb was grabbed, from its start, while it is dragged.
    table_thumb_grab: Option<f32>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<HostMonitorEvent> for HostMonitorView {}

impl HostMonitorView {
    /// A monitor reading through `backend`; without one (the demo) it shows no host.
    pub fn new(backend: Option<Backend>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter hosts"));
        let keep_filter = cx.new(|cx| InputState::new(window, cx).placeholder("Search hosts"));
        let subscriptions = vec![
            cx.subscribe(&filter, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
            cx.subscribe(&keep_filter, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
        ];
        Self {
            backend,
            input: MonitorInput::default(),
            catalog: Catalog::default(),
            catalog_ready: false,
            groups: Vec::new(),
            sidebar_hosts: HashMap::new(),
            chosen_icons: HashMap::new(),
            kept_hosts: Vec::new(),
            stream: MonitorStream::default(),
            fixed: false,
            handle: None,
            watching: None,
            pump: None,
            kept: KeptHosts::new(),
            dials: HashMap::new(),
            retries: HashMap::new(),
            asked: HashSet::new(),
            filter,
            keep_filter,
            interval_open: false,
            interval_anchor: AnchorBounds::default(),
            columns_open: false,
            columns_anchor: AnchorBounds::default(),
            keep_open: false,
            keep_anchor: AnchorBounds::default(),
            menu: None,
            table_scroll: ScrollHandle::new(),
            table_thumb_grab: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    /// Whether the backend is asked for readings now.
    pub fn watching(&self) -> Option<&HostMonitorWatch> {
        self.watching.as_ref()
    }

    /// Every host the backend last named, this computer first.
    pub fn hosts(&self) -> &[MonitoredHost] {
        &self.stream.hosts
    }

    /// How the monitor's own connections stand, by host key.
    pub fn kept_states(&self) -> HashMap<String, KeptHostState> {
        self.kept.states()
    }

    /// The sidebar's hosts were (re)loaded. An empty catalog may not be loaded yet, so the
    /// keep-connected list is not followed until one arrives.
    pub fn set_catalog(&mut self, catalog: Catalog, cx: &mut Context<Self>) {
        self.catalog_ready = catalog != Catalog::default();
        self.groups = group_managed_hosts(
            &catalog.ssh.hosts,
            &catalog.profiles,
            &catalog.ssh.files,
            Some(catalog.ssh.path.as_str()),
            "",
        );
        self.sidebar_hosts = self
            .groups
            .iter()
            .flat_map(|group| &group.hosts)
            .filter_map(|host| {
                environment_host_for_managed(host).map(|found| (managed_host_key(host), found))
            })
            .collect();
        self.chosen_icons = chosen_host_icons(&catalog.ssh.hosts, &catalog.profiles);
        self.catalog = catalog;
        self.follow_kept(cx);
        self.update_watch(cx);
        cx.notify();
    }

    /// The window's tabs or preferences changed. Cheap when nothing did.
    pub fn set_input(&mut self, input: MonitorInput, cx: &mut Context<Self>) {
        if input == self.input {
            return;
        }
        let kept_changed = input.kept_keys != self.input.kept_keys;
        self.input = input;
        if kept_changed {
            self.follow_kept(cx);
        }
        self.update_watch(cx);
        cx.notify();
    }

    // -----------------------------------------------------------------------
    // Rows and the stream
    // -----------------------------------------------------------------------

    fn rows(&self) -> Vec<MonitorRow> {
        let states = self.kept.states();
        build_monitor_rows(MonitorRowsInput {
            hosts: &self.stream.hosts,
            readings: &self.stream.readings,
            kept_hosts: &self.kept_hosts,
            kept_states: &states,
            resolve: |host: &MonitoredHost| self.resolve(host),
        })
    }

    /// The sidebar host or ad-hoc target a connection was dialed for.
    fn resolve(&self, host: &MonitoredHost) -> Option<EnvironmentHost> {
        let target = host.target.clone()?;
        let profile = SessionProfile::Ssh(SshProfile {
            profile_id: host.profile_id.clone(),
            use_config: (host.use_config == Some(false)).then_some(false),
            ..SshProfile::new(target)
        });
        environment_host_for_profile(&profile, &self.catalog.ssh.hosts, &self.catalog.profiles)
    }

    /// Start, change or stop the backend's readings to match what is shown.
    fn update_watch(&mut self, cx: &mut Context<Self>) {
        let force = forced_connections(&self.rows(), &self.asked);
        let watch = monitor_watch(
            self.input.shown && self.backend.is_some(),
            self.input.interval_ms,
            &self.input.columns,
            force,
        );
        let Some(watch) = watch else {
            // Stopped, the backend reads no host for this window; the rows keep what they
            // last showed.
            self.handle = None;
            self.pump = None;
            self.watching = None;
            self.stream.live = self.fixed;
            return;
        };
        if self.watching.as_ref() == Some(&watch) {
            return;
        }
        if self.handle.is_none()
            && let Some(backend) = &self.backend
        {
            let handle = backend.host_monitor();
            self.pump = Some(self.pump_events(handle.events().clone(), cx));
            self.handle = Some(handle);
            self.stream.live = true;
        }
        if let Some(handle) = &self.handle {
            handle.watch(watch.clone());
        }
        self.watching = Some(watch);
    }

    fn pump_events(
        &self,
        events: async_channel::Receiver<HostMonitorServerMessage>,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        cx.spawn(async move |this, cx| {
            while let Ok(first) = events.recv().await {
                cx.background_executor().timer(FLUSH).await;
                let mut batch = vec![first];
                while let Ok(message) = events.try_recv() {
                    batch.push(message);
                }
                let alive = this.update(cx, |this, cx| {
                    let now = now_ms();
                    for message in batch {
                        this.stream.receive(message, this.input.interval_ms, now);
                    }
                    this.update_watch(cx);
                    cx.notify();
                });
                if alive.is_err() {
                    return;
                }
            }
        })
    }

    /// Show `messages` as if the backend had sent them, for a monitor without one.
    pub fn receive_fixed(
        &mut self,
        messages: Vec<HostMonitorServerMessage>,
        cx: &mut Context<Self>,
    ) {
        let now = now_ms();
        for message in messages {
            self.stream.receive(message, self.input.interval_ms, now);
        }
        self.fixed = true;
        self.stream.live = true;
        cx.notify();
    }

    fn read_anyway(&mut self, id: &str, cx: &mut Context<Self>) {
        self.asked.insert(id.to_owned());
        self.update_watch(cx);
        cx.notify();
    }

    fn retry_host(&mut self, id: &str, cx: &mut Context<Self>) {
        self.stream.retry(id);
        if let Some(handle) = &self.handle {
            handle.retry(id);
        }
        cx.notify();
    }

    // -----------------------------------------------------------------------
    // Keep connected
    // -----------------------------------------------------------------------

    /// The monitor's own connections follow the list, and end with the monitor.
    fn follow_kept(&mut self, cx: &mut Context<Self>) {
        self.kept_hosts = resolve_kept_hosts(&self.input.kept_keys, |key| {
            self.sidebar_hosts.get(key).cloned()
        });
        if !self.catalog_ready {
            return;
        }
        let changes = self.kept.sync(&self.kept_hosts);
        for key in changes.release {
            if let Some(dial) = self.dials.remove(&key)
                && let Some(handle) = dial.handle
            {
                handle.close();
            }
        }
        for attempt in changes.dial {
            self.start_dial(attempt, cx);
        }
    }

    fn set_kept(&mut self, key: &str, keep: bool, cx: &mut Context<Self>) {
        let mut keys: Vec<String> = self
            .input
            .kept_keys
            .iter()
            .filter(|entry| *entry != key)
            .cloned()
            .collect();
        if keep {
            keys.push(key.to_owned());
        }
        cx.emit(HostMonitorEvent::Kept(keys));
    }

    fn connect_by_hand(&mut self, key: &str, cx: &mut Context<Self>) {
        if let Some(attempt) = self.kept.connect_by_hand(key) {
            self.start_dial(attempt, cx);
            cx.notify();
        }
    }

    /// Dial for a kept host, replacing its current dial.
    fn start_dial(&mut self, attempt: DialAttempt, cx: &mut Context<Self>) {
        if let Some(previous) = self.dials.remove(&attempt.key)
            && let Some(handle) = previous.handle
        {
            handle.close();
        }
        let Some(backend) = self.backend.clone() else {
            return;
        };
        let keepalive = self.input.keepalive_seconds;
        let key = attempt.key.clone();
        let id = attempt.id;
        let task = cx.spawn(async move |this, cx| {
            let ask = attempt.interactive.then(|| ask_through(this.clone(), cx));
            let result = dial_profile(&backend, &attempt.profile, keepalive, ask).await;
            let (handle, conn_id) = match result {
                Ok(dialed) => dialed,
                Err(failure) => {
                    let _ = this.update(cx, |this, cx| {
                        let retry =
                            this.kept
                                .dial_failed(&attempt, &failure.message, failure.needs_user);
                        this.after_change(retry, cx);
                    });
                    return;
                }
            };
            let handle = Rc::new(handle);
            let held = this
                .update(cx, |this, cx| {
                    let current = this.kept.connected(&attempt, &conn_id);
                    if current && let Some(dial) = this.dials.get_mut(&attempt.key) {
                        dial.handle = Some(handle.clone());
                    }
                    this.after_change(None, cx);
                    current
                })
                .unwrap_or(false);
            if !held {
                handle.close();
                return;
            }
            let reason = closed(&handle).await;
            let _ = this.update(cx, |this, cx| {
                if this
                    .dials
                    .get(&attempt.key)
                    .is_some_and(|dial| dial.attempt == attempt.id)
                {
                    this.dials.remove(&attempt.key);
                }
                let retry = this.kept.closed(&attempt, reason.as_deref());
                this.after_change(retry, cx);
            });
        });
        self.dials.insert(
            key,
            Dial {
                attempt: id,
                handle: None,
                _task: task,
            },
        );
    }

    /// A kept host's connection changed: redial later if asked to, and read what changed.
    fn after_change(&mut self, retry: Option<Retry>, cx: &mut Context<Self>) {
        if let Some(Retry { attempt, delay }) = retry {
            let timer = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(delay).await;
                let _ = this.update(cx, |this, cx| {
                    this.retries.remove(&attempt);
                    if let Some(next) = this.kept.retry(attempt) {
                        this.start_dial(next, cx);
                        cx.notify();
                    }
                });
            });
            self.retries.insert(attempt, timer);
        }
        self.update_watch(cx);
        cx.notify();
    }

    // -----------------------------------------------------------------------
    // Actions
    // -----------------------------------------------------------------------

    fn run(&mut self, action: RowAction, cx: &mut Context<Self>) {
        self.menu = None;
        match action {
            RowAction::Activate(id) => cx.emit(HostMonitorEvent::Activate(id)),
            RowAction::OpenLocal => cx.emit(HostMonitorEvent::OpenLocal),
            RowAction::Open(entry) => cx.emit(HostMonitorEvent::Open(entry)),
            RowAction::ShowEnvironments(host) => cx.emit(HostMonitorEvent::ShowEnvironments(host)),
            RowAction::Copy(text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
        }
        cx.notify();
    }

    fn sort_by(&mut self, key: MonitorSortKey, cx: &mut Context<Self>) {
        cx.emit(HostMonitorEvent::Sort(next_monitor_sort(
            self.input.sort,
            key,
        )));
    }

    fn on_action(
        &self,
        action: RowAction,
        cx: &mut Context<Self>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let entity = cx.entity().downgrade();
        move |_, _, cx| {
            let _ = entity.update(cx, |this, cx| this.run(action.clone(), cx));
        }
    }

    fn on_self(
        &self,
        cx: &mut Context<Self>,
        f: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let entity = cx.entity().downgrade();
        move |_, _, cx| {
            let _ = entity.update(cx, |this, cx| f(this, cx));
        }
    }

    // -----------------------------------------------------------------------
    // Drawing
    // -----------------------------------------------------------------------

    fn render_toolbar(&self, remote: usize, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let p = theme.palette;
        let mut caption = if remote == 0 {
            "No host connected".to_owned()
        } else {
            format!("{remote} host{}", if remote == 1 { "" } else { "s" })
        };
        if !self.stream.live {
            caption.push_str(if self.input.shown {
                " \u{b7} connecting\u{2026}"
            } else {
                " \u{b7} paused"
            });
        }
        let filter = self.filter.clone();
        let interval = (self.input.interval_ms.max(0.)) as u64;
        let kept_count = self.kept_hosts.len();
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .min_h(px(layout::TAB_STRIP_HEIGHT))
            .px(px(12.))
            .border_b_1()
            .border_color(p.divider)
            .child(icon(
                "MonitorHeartOutlined",
                muxus_ui::icon::SMALL,
                p.primary.main,
            ))
            .child(
                label("Host monitor")
                    .variant(theme.typography.subtitle2)
                    .weight(weight::BOLD)
                    .color(p.text.primary),
            )
            .child(
                div().flex_1().min_w_0().child(
                    label(caption)
                        .variant(theme.typography.caption)
                        .color(p.text.secondary),
                ),
            )
            .child(
                div()
                    .id("monitor-filter")
                    .w(px(200.))
                    .flex_none()
                    .on_key_down(move |event, window, cx| {
                        if event.keystroke.key == "escape" && !filter.read(cx).value().is_empty() {
                            cx.stop_propagation();
                            filter.update(cx, |state, cx| state.set_value("", window, cx));
                        }
                    })
                    .child(search_field(&self.filter, 28., None, cx)),
            )
            .child(
                Select::new(
                    "monitor-interval",
                    format!("Every {}", monitor_interval_label(interval)),
                )
                .open(self.interval_open)
                .track_bounds(&self.interval_anchor)
                .on_click(self.on_self(cx, |this, cx| {
                    this.interval_open = !this.interval_open;
                    cx.notify();
                })),
            )
            .child(
                div()
                    .flex_none()
                    .child(
                        Button::new(
                            "monitor-keep",
                            if kept_count > 0 {
                                format!("Keep connected ({kept_count})")
                            } else {
                                "Keep connected".to_owned()
                            },
                        )
                        .color(ButtonColor::Inherit)
                        .start_icon(if self.input.kept_keys.is_empty() {
                            "PushPinOutlined"
                        } else {
                            "PushPin"
                        })
                        .on_click(self.on_self(cx, |this, cx| {
                            this.keep_open = true;
                            cx.notify();
                        })),
                    )
                    .child(bounds_probe(&self.keep_anchor)),
            )
            .child(
                div()
                    .flex_none()
                    .child(
                        Button::new("monitor-columns", "Columns")
                            .color(ButtonColor::Inherit)
                            .start_icon("ViewColumnOutlined")
                            .on_click(self.on_self(cx, |this, cx| {
                                this.columns_open = true;
                                cx.notify();
                            })),
                    )
                    .child(bounds_probe(&self.columns_anchor)),
            )
    }

    fn sizes(&self, rows: &[MonitorRow]) -> Vec<(MonitorColumn, ColumnSize)> {
        self.input
            .columns
            .iter()
            .map(|&column| {
                let size = if is_monitor_text_column(column) && column != MonitorColumn::Users {
                    ColumnSize::Flexible
                } else {
                    ColumnSize::Fixed(column_width(column, rows))
                };
                (column, size)
            })
            .collect()
    }

    fn header_cell(
        &self,
        text: &'static str,
        hint: Option<&'static str>,
        key: MonitorSortKey,
        numeric: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = theme.palette;
        let sorted = self.input.sort.key == key;
        let arrow =
            icon("ArrowDropDown", 16., p.text.secondary).with_transformation(
                muxus_ui::gpui_kit::Transformation::rotate(percentage(
                    if self.input.sort.descending { 0. } else { 0.5 },
                )),
            );
        let id: SharedString = format!("monitor-sort-{text}").into();
        let mut button = div()
            .id(ElementId::Name(id))
            .flex()
            .items_center()
            .h_full()
            .px(px(CELL_PADDING))
            .cursor_pointer()
            .text_color(if sorted {
                p.text.primary
            } else {
                p.text.secondary
            })
            .hover(|style| style.text_color(p.text.primary))
            .when(numeric, |el| el.flex_row_reverse())
            .child(
                label(text)
                    .size(11.)
                    .weight(weight::EMPHASIS)
                    .color(if sorted {
                        p.text.primary
                    } else {
                        p.text.secondary
                    }),
            )
            // The arrow keeps its room, so a click never shifts the header.
            .child(div().opacity(if sorted { 1. } else { 0. }).child(arrow))
            .on_click(self.on_self(cx, move |this, cx| this.sort_by(key, cx)));
        if let Some(hint) = hint {
            button = button
                .tooltip(Tooltip::text(hint))
                .tooltip_show_delay(Duration::from_millis(600));
        }
        div()
            .flex()
            .h_full()
            .min_w_0()
            .overflow_hidden()
            .when(numeric, |el| el.justify_end())
            .child(button)
    }

    fn render_header(
        &self,
        sizes: &[(MonitorColumn, ColumnSize)],
        pin: Option<Pin>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = theme.palette;
        let host = self.header_cell("Host", None, HOST_SORT_KEY, false, theme, cx);
        let mut row = div()
            .relative()
            .flex()
            .flex_none()
            .w_full()
            .h(px(28.))
            .border_b_1()
            .border_color(p.divider)
            .bg(p.background_default);
        let mut pinned_host = None;
        row = match pin {
            Some(pin) => {
                pinned_host = Some(pin.host(p.background_default).child(host.flex_1()));
                row.child(div().w(px(HOST_MIN_WIDTH)).flex_none())
            }
            None => row.child(sized(host, HOST_MIN_WIDTH, 1.6)),
        };
        for &(column, size) in sizes {
            let cell = self.header_cell(
                monitor_column_label(column),
                Some(monitor_column_hint(column)),
                MonitorSortKey::Column(column),
                !is_monitor_text_column(column),
                theme,
                cx,
            );
            row = row.child(match size {
                ColumnSize::Fixed(width) => cell.w(px(width)).flex_none(),
                ColumnSize::Flexible => sized(cell, TEXT_MIN_WIDTH, 1.),
            });
        }
        row = row.child(div().w(px(ACTIONS_WIDTH)).flex_none());
        if let Some(pin) = pin {
            row = row
                .children(pinned_host)
                .child(pin.actions(p.background_default));
        }
        row
    }

    fn render_cell(
        &self,
        column: MonitorColumn,
        row: &MonitorRow,
        stale: bool,
        theme: &Theme,
    ) -> Div {
        let p = theme.palette;
        let numeric = !is_monitor_text_column(column);
        let cell = monitor_cell(column, &row.reading);
        let number = |text: String| {
            label(text)
                .family(fonts::MONO)
                .size(12.)
                .line_height(16.)
                .tabular_nums()
        };
        let (content, detail): (AnyElement, Option<String>) = match cell {
            MonitorCell::Empty => (
                label("\u{2013}")
                    .size(12.)
                    .color(p.text.disabled)
                    .into_any_element(),
                None,
            ),
            MonitorCell::Meter { meter, detail } => {
                let fill = match meter_level(meter.fraction) {
                    MeterLevel::Critical => theme.status_text_color(Status::Error),
                    MeterLevel::Warning => theme.status_text_color(Status::Warning),
                    MeterLevel::Normal => alpha(p.text.secondary, 0.75),
                };
                (
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .w(px(44.))
                                .h(px(4.))
                                .rounded(px(2.))
                                .overflow_hidden()
                                .flex_none()
                                .bg(alpha(p.text.secondary, 0.2))
                                .child(div().h_full().w(px(44. * meter.fraction as f32)).bg(fill)),
                        )
                        .child(
                            div()
                                .w(px(4. * MONO_CHAR))
                                .flex()
                                .justify_end()
                                .child(number(meter.text).color(p.sidebar_ink)),
                        )
                        .into_any_element(),
                    detail,
                )
            }
            MonitorCell::Text { text, detail } => {
                let content = if numeric {
                    let ink = if column == MonitorColumn::Latency {
                        latency_color(row.reading.latency_ms, theme)
                    } else {
                        p.sidebar_ink
                    };
                    number(text).color(ink).into_any_element()
                } else {
                    label(text)
                        .size(12.)
                        .color(p.sidebar_ink)
                        .into_any_element()
                };
                (content, detail)
            }
        };
        let id: SharedString = format!("monitor-cell-{}-{column:?}", row.id).into();
        let mut cell = div()
            .id(ElementId::Name(id))
            .flex()
            .items_center()
            .h_full()
            .min_w_0()
            .overflow_hidden()
            .px(px(CELL_PADDING))
            .when(numeric, |el| el.justify_end())
            .when(stale, |el| el.opacity(0.5))
            .child(content);
        if let Some(detail) = detail {
            let mut lines = detail
                .lines()
                .map(|line| SharedString::from(line.to_owned()));
            let first = lines.next().unwrap_or_default();
            cell = cell
                .tooltip(Tooltip::card(
                    first,
                    lines.collect(),
                    None,
                    muxus_ui::widgets::Placement::Bottom,
                ))
                .tooltip_show_delay(Duration::from_millis(400));
        }
        div().size_full().child(cell)
    }

    fn render_note(
        &self,
        row: &MonitorRow,
        note: RowNote,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = theme.palette;
        let ink = note
            .tone
            .map_or(p.text.secondary, |tone| theme.status_text_color(tone));
        let id: SharedString = format!("monitor-note-{}", row.id).into();
        let mut text = div()
            .id(ElementId::Name(id))
            .min_w_0()
            .overflow_hidden()
            .child(label(note.text.clone()).size(12.).color(ink));
        if let Some(detail) = note.detail {
            text = text
                .tooltip(Tooltip::text(detail))
                .tooltip_show_delay(Duration::from_millis(400));
        }
        let button = |id: String, text: &'static str| {
            Button::new(ElementId::Name(id.into()), text)
                .font_size(12.)
                .padding_x(6.)
                .padding_y(0.)
        };
        let action = match note.action {
            Some(NoteAction::Read) => {
                let id = row.id.clone();
                Some(
                    button(format!("monitor-read-{}", row.id), "Read anyway")
                        .on_click(self.on_self(cx, move |this, cx| this.read_anyway(&id, cx))),
                )
            }
            Some(NoteAction::Retry) if row.host.is_some() => {
                let id = row.id.clone();
                Some(
                    button(format!("monitor-retry-{}", row.id), "Try again")
                        .on_click(self.on_self(cx, move |this, cx| this.retry_host(&id, cx))),
                )
            }
            Some(NoteAction::Connect) => row.source.as_ref().map(|source| {
                let key = source.key.clone();
                button(format!("monitor-connect-{}", row.id), "Connect")
                    .on_click(self.on_self(cx, move |this, cx| this.connect_by_hand(&key, cx)))
            }),
            _ => None,
        };
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .h_full()
            .min_w_0()
            .overflow_hidden()
            .px(px(CELL_PADDING))
            .when(note.busy, |el| {
                el.child(CircularProgress::new(
                    ElementId::Name(format!("monitor-busy-{}", row.id).into()),
                    12.,
                    p.primary.main,
                ))
            })
            .child(text)
            .children(action.map(|button| div().flex_none().child(button)))
    }

    fn render_row(
        &self,
        row: &MonitorRow,
        sizes: &[(MonitorColumn, ColumnSize)],
        pin: Option<Pin>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = theme.palette;
        let tab = row_tab(row, &self.input.tabs);
        let profile = row
            .source
            .as_ref()
            .and_then(|source| source.profile.clone());
        let open_terminal = if row.local {
            Some(RowAction::OpenLocal)
        } else {
            profile.clone().map(|profile| {
                RowAction::Open(SessionSetEntry {
                    profile: SessionProfile::Ssh(profile),
                    title: row.label.clone(),
                    color: row.color.clone(),
                })
            })
        };
        // The session that is already open, or a new one.
        let open = tab
            .map(|tab| RowAction::Activate(tab.id.clone()))
            .or_else(|| open_terminal.clone());
        let note = row_note(row);
        let stale = row.reading.status != MonitorRowStatus::Ok && row.reading.view.is_some();
        let host_icon = if row.local {
            "ComputerOutlined".to_owned()
        } else if let Some(profile) = &profile {
            session_host_icon_name(&SessionProfile::Ssh(profile.clone()), &self.chosen_icons)
                .into_owned()
        } else {
            "DnsOutlined".to_owned()
        };
        let icon_ink = row
            .color
            .as_deref()
            .and_then(try_hex)
            .unwrap_or(p.text.secondary);
        let group: SharedString = format!("monitor-row-{}", row.id).into();

        let mut name = div()
            .id(ElementId::Name(format!("monitor-name-{}", row.id).into()))
            .min_w_0()
            .overflow_hidden()
            .rounded(px(4.))
            .child(
                label(row.label.clone())
                    .size(13.)
                    .weight(450.)
                    .tracking(-0.1)
                    .color(p.sidebar_ink),
            );
        if let Some(action) = open.clone() {
            name = name
                .cursor_pointer()
                .hover(|style| style.text_color(p.primary.main))
                .tooltip(Tooltip::text(if tab.is_some() {
                    format!("Go to {}\u{2019}s tab", row.label)
                } else {
                    format!("Open a terminal on {}", row.label)
                }))
                .tooltip_show_delay(Duration::from_millis(600))
                .on_click(self.on_action(action, cx));
        }
        let mut host_cell = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .h_full()
            .min_w_0()
            .overflow_hidden()
            .px(px(CELL_PADDING))
            .child(icon(&host_icon, 16., icon_ink))
            .child(name);
        if let Some(address) = &row.address {
            host_cell = host_cell.child(
                div().min_w_0().overflow_hidden().child(
                    label(address.clone())
                        .family(fonts::MONO)
                        .size(11.)
                        .color(p.text.secondary),
                ),
            );
        }
        if stale {
            host_cell = host_cell.child(
                div()
                    .id(ElementId::Name(format!("monitor-stale-{}", row.id).into()))
                    .flex_none()
                    .tooltip(Tooltip::text(format!(
                        "{}. These values are older.",
                        row.reading
                            .message
                            .as_deref()
                            .unwrap_or("The last reading failed")
                    )))
                    .child(icon(
                        "WarningAmberOutlined",
                        14.,
                        theme.status_text_color(Status::Warning),
                    )),
            );
        }

        let mut line = div()
            .id(ElementId::Name(group.clone()))
            .group(group.clone())
            .relative()
            .flex()
            .flex_none()
            .w_full()
            .h(px(ROW_HEIGHT))
            .border_b_1()
            .border_color(p.divider)
            .hover(|style| style.bg(p.action.hover));
        // Pinned cells cover what scrolls beneath, so they tint with a layer of their own.
        let tinted = |cell: Div| {
            let hover = p.action.hover;
            cell.size_full()
                .group_hover(group.clone(), move |style| style.bg(hover))
        };
        let mut pinned_host = None;
        line = match pin {
            Some(pin) => {
                pinned_host = Some(pin.host(p.background_default).child(tinted(host_cell)));
                line.child(div().w(px(HOST_MIN_WIDTH)).flex_none())
            }
            None => line.child(sized(host_cell, HOST_MIN_WIDTH, 1.6)),
        };
        if let Some(action) = open {
            let entity = cx.entity().downgrade();
            line = line.on_click(move |event, _, cx| {
                if event.click_count() == 2 {
                    let _ = entity.update(cx, |this, cx| this.run(action.clone(), cx));
                }
            });
        }
        match note {
            Some(note) => {
                // The note takes the width the numbers of other rows give the columns.
                let fixed: f32 = sizes
                    .iter()
                    .map(|(_, size)| match size {
                        ColumnSize::Fixed(width) => *width,
                        ColumnSize::Flexible => TEXT_MIN_WIDTH,
                    })
                    .sum();
                let flexible = sizes
                    .iter()
                    .filter(|(_, size)| *size == ColumnSize::Flexible)
                    .count() as f32;
                let note = self.render_note(row, note, theme, cx);
                line = line.child(if flexible > 0. {
                    sized(note, fixed, flexible)
                } else {
                    note.w(px(fixed)).flex_none()
                });
            }
            None => {
                for &(column, size) in sizes {
                    let cell = self.render_cell(column, row, stale, theme);
                    line = line.child(match size {
                        ColumnSize::Fixed(width) => div().w(px(width)).flex_none().child(cell),
                        ColumnSize::Flexible => {
                            sized(div().overflow_hidden(), TEXT_MIN_WIDTH, 1.).child(cell)
                        }
                    });
                }
            }
        }
        let actions = self.render_actions(row, tab, open_terminal, &group, theme, cx);
        match pin {
            Some(pin) => line
                .child(div().w(px(ACTIONS_WIDTH)).flex_none())
                .children(pinned_host)
                .child(pin.actions(p.background_default).child(tinted(actions)))
                .into_any_element(),
            None => line.child(actions).into_any_element(),
        }
    }

    fn render_actions(
        &self,
        row: &MonitorRow,
        tab: Option<&MonitorTab>,
        open_terminal: Option<RowAction>,
        group: &SharedString,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = theme.palette;
        let source_key = row.source.as_ref().map(|source| source.key.clone());
        let keepable = !row.local && row.source.as_ref().is_some_and(can_keep);
        let mut entries = Vec::new();
        if let Some(tab) = tab {
            entries.push(MenuEntry {
                label: "Go to its tab",
                action: RowAction::Activate(tab.id.clone()),
                divider: false,
            });
        }
        if let Some(action) = open_terminal.clone() {
            entries.push(MenuEntry {
                label: "New terminal",
                action,
                divider: true,
            });
        }
        if let Some(source) = &row.source {
            entries.push(MenuEntry {
                label: "Containers & VMs",
                action: RowAction::ShowEnvironments(source.clone()),
                divider: false,
            });
        }
        if let Some(address) = &row.address {
            entries.push(MenuEntry {
                label: "Copy address",
                action: RowAction::Copy(address.clone()),
                divider: false,
            });
        }
        let button = |id: &str, icon_name: &'static str| {
            IconButton::new(
                ElementId::Name(format!("monitor-{id}-{}", row.id).into()),
                icon_name,
            )
            .icon_size(16.)
            .padding(4.)
        };
        let mut actions = div()
            .flex()
            .items_center()
            .opacity(if row.kept { 1. } else { 0.55 })
            .group_hover(group.clone(), |style| style.opacity(1.))
            // A press on a button is the button's, not the row's.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        if let Some(action) = open_terminal {
            actions = actions.child(
                button("terminal", "TerminalOutlined")
                    .tooltip(format!("New terminal on {}", row.label))
                    .on_click(self.on_action(action, cx)),
            );
        }
        actions = match (keepable, source_key) {
            (true, Some(key)) => {
                let kept = row.kept;
                let mut pin = button("pin", if kept { "PushPin" } else { "PushPinOutlined" })
                    .tooltip(if kept {
                        "Kept connected for the monitor. Click to stop."
                    } else {
                        "Keep connected for the monitor, without a session"
                    })
                    .on_click(self.on_self(cx, move |this, cx| this.set_kept(&key, !kept, cx)));
                if kept {
                    pin = pin.ink(p.primary.main);
                }
                actions.child(pin)
            }
            // The same room as the pin, so the buttons of every row line up.
            _ => actions.child(div().w(px(24.)).flex_none()),
        };
        if !entries.is_empty() {
            let entity = cx.entity().downgrade();
            actions = actions.child(
                button("more", "MoreHoriz")
                    .tooltip(format!("More actions for {}", row.label))
                    .on_click(move |event: &ClickEvent, window, cx| {
                        let position = event
                            .mouse_position()
                            .unwrap_or_else(|| window.mouse_position());
                        let entries = entries.clone();
                        let _ = entity.update(cx, |this, cx| {
                            this.menu = Some((position, entries));
                            cx.notify();
                        });
                    }),
            );
        }
        div()
            .flex()
            .flex_none()
            .justify_end()
            .items_center()
            .w(px(ACTIONS_WIDTH))
            .px(px(4.))
            .child(actions)
    }

    /// The table's horizontal scrollbar (the themed one of `MuiCssBaseline`, along the
    /// bottom): the thumb drags the table with it, a press beside it pages toward it.
    fn render_table_scrollbar(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let track = div()
            .absolute()
            .left_0()
            .right_0()
            .bottom_0()
            .h(px(layout::SCROLLBAR_SIZE));
        let handle = &self.table_scroll;
        let Some((length, start)) = table_thumb(handle) else {
            return track.into_any_element();
        };
        let components = theme.components;
        let dragging = self.table_thumb_grab.is_some();
        let thumb = div()
            .id("monitor-table-thumb")
            .absolute()
            .top(px(2.))
            .left(px(start))
            .w(px(length))
            .h(px(layout::SCROLLBAR_SIZE - 4.))
            .rounded(px(8.))
            .bg(if dragging {
                components.scroll_thumb_hover
            } else {
                components.scroll_thumb
            })
            .hover(move |style| style.bg(components.scroll_thumb_hover))
            .on_drag(TableThumbDrag, |_, _, _, cx| cx.new(|_| EmptyView))
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<TableThumbDrag>, _, cx| {
                    let (Some(grab), Some((length, _))) =
                        (this.table_thumb_grab, table_thumb(&this.table_scroll))
                    else {
                        return;
                    };
                    let handle = &this.table_scroll;
                    let start = f32::from(event.event.position.x)
                        - f32::from(handle.bounds().origin.x)
                        - grab;
                    let viewport = f32::from(handle.bounds().size.width);
                    let max = f32::from(handle.max_offset().x);
                    scroll_table_to(handle, scrolled_for_thumb_top(viewport, max, length, start));
                    cx.notify();
                }),
            );
        track
            .id("monitor-table-scrollbar")
            // Presses belong to the scrollbar; the wheel still scrolls the table.
            .block_mouse_except_scroll()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    let handle = &this.table_scroll;
                    let Some(thumb) = table_thumb(handle) else {
                        return;
                    };
                    let press = f32::from(event.position.x) - f32::from(handle.bounds().origin.x);
                    if press >= thumb.1 && press <= thumb.1 + thumb.0 {
                        this.table_thumb_grab = Some(press - thumb.1);
                    } else {
                        let viewport = f32::from(handle.bounds().size.width);
                        let max = f32::from(handle.max_offset().x);
                        let scrolled = -f32::from(handle.offset().x);
                        scroll_table_to(handle, page_toward(viewport, max, scrolled, thumb, press));
                    }
                    cx.notify();
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.end_table_thumb_drag(cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.end_table_thumb_drag(cx)),
            )
            .child(thumb)
            .into_any_element()
    }

    fn end_table_thumb_drag(&mut self, cx: &mut Context<Self>) {
        if self.table_thumb_grab.take().is_some() {
            cx.notify();
        }
    }

    fn render_row_menu(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (position, entries) = self.menu.clone()?;
        let entity = cx.entity().downgrade();
        let mut content = menu::paper(theme);
        let count = entries.len();
        for (index, entry) in entries.into_iter().enumerate() {
            let target = entity.clone();
            let action = entry.action.clone();
            content = content.child(
                MenuItem::new(("monitor-row-menu", index), entry.label)
                    .dense()
                    .on_click(move |_, _, cx| {
                        let _ = target.update(cx, |this, cx| this.run(action.clone(), cx));
                    }),
            );
            if entry.divider && index + 1 < count {
                content = content.child(menu_divider(theme));
            }
        }
        Some(
            menu::popup(
                position,
                move |_, cx| {
                    let _ = entity.update(cx, |this, cx| {
                        this.menu = None;
                        cx.notify();
                    });
                },
                content,
            )
            .into_any_element(),
        )
    }

    fn render_interval_menu(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.interval_open {
            return None;
        }
        let position = menu::below(&self.interval_anchor)?;
        let entity = cx.entity().downgrade();
        let mut content = menu::paper(theme);
        for value in HOST_MONITOR_INTERVALS_MS {
            let target = entity.clone();
            content = content.child(
                MenuItem::new(
                    ("monitor-interval-option", value as usize),
                    format!("Every {}", monitor_interval_label(value)),
                )
                .selected(self.input.interval_ms == value as f64)
                .on_click(move |_, _, cx| {
                    let _ = target.update(cx, |this, cx| {
                        this.interval_open = false;
                        cx.emit(HostMonitorEvent::Interval(value as f64));
                        cx.notify();
                    });
                }),
            );
        }
        Some(
            menu::popup(
                position,
                move |_, cx| {
                    let _ = entity.update(cx, |this, cx| {
                        this.interval_open = false;
                        cx.notify();
                    });
                },
                content,
            )
            .into_any_element(),
        )
    }

    fn render_columns_menu(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.columns_open {
            return None;
        }
        let position = menu::below(&self.columns_anchor)?;
        let entity = cx.entity().downgrade();
        let mut content = menu::paper(theme);
        for column in MONITOR_COLUMNS {
            let on = self.input.columns.contains(&column);
            let target = entity.clone();
            content = content.child(
                MenuItem::new(
                    ElementId::Name(format!("monitor-column-{column:?}").into()),
                    monitor_column_label(column),
                )
                .dense()
                .detail(monitor_column_hint(column))
                .leading(
                    Checkbox::new(
                        ElementId::Name(format!("monitor-column-check-{column:?}").into()),
                        on,
                    )
                    .small()
                    .padding(4.),
                )
                .on_click(move |_, _, cx| {
                    let _ = target.update(cx, |this, cx| {
                        let columns = with_monitor_column(&this.input.columns, column, !on);
                        cx.emit(HostMonitorEvent::Columns(columns));
                    });
                }),
            );
        }
        Some(
            menu::popup(
                position,
                move |_, cx| {
                    let _ = entity.update(cx, |this, cx| {
                        this.columns_open = false;
                        cx.notify();
                    });
                },
                content,
            )
            .into_any_element(),
        )
    }

    /// One host of the keep-connected list; one that runs system OpenSSH cannot be ticked.
    fn keep_item(
        &self,
        key: String,
        text: String,
        system_open_ssh: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = theme.palette;
        let id = format!("monitor-keep-{key}");
        let checked = self.input.kept_keys.contains(&key);
        let disabled = system_open_ssh;
        let note =
            system_open_ssh.then_some("Uses system OpenSSH, which only connects in a terminal");
        let mut text_block = div()
            .flex()
            .flex_col()
            .min_w_0()
            .child(label(text).size(13.).color(if disabled {
                p.text.disabled
            } else {
                p.text.primary
            }));
        if let Some(note) = note {
            text_block = text_block.child(label(note).size(11.).color(p.text.secondary));
        }
        // The whole line is the checkbox's label, so a click anywhere on it ticks the box.
        let mut line = div()
            .id(ElementId::Name(id.clone().into()))
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(16.))
            .min_h(px(32.))
            .child(
                Checkbox::new(ElementId::Name(format!("{id}-check").into()), checked)
                    .small()
                    .padding(4.)
                    .disabled(disabled),
            )
            .child(text_block);
        if !disabled {
            line = line
                .cursor_pointer()
                .hover(|style| style.bg(p.action.hover))
                .on_click(self.on_self(cx, move |this, cx| this.set_kept(&key, !checked, cx)));
        }
        line.into_any_element()
    }

    fn render_keep_popover(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.keep_open {
            return None;
        }
        let position = self.keep_anchor.get()?.bottom_right();
        let p = theme.palette;
        let query = self.keep_filter.read(cx).value().trim().to_lowercase();
        let mut list = div()
            .id("monitor-keep-list")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .pb(px(8.));
        // Ad-hoc targets have no sidebar entry to tick, so they are listed here to untick.
        let ad_hoc: Vec<&String> = self
            .input
            .kept_keys
            .iter()
            .filter(|key| key.starts_with(TARGET_KEY))
            .collect();
        for key in &ad_hoc {
            list = list.child(self.keep_item(
                (*key).clone(),
                key[TARGET_KEY.len()..].to_owned(),
                false,
                theme,
                cx,
            ));
        }
        let mut sections = 0;
        for group in &self.groups {
            let hosts: Vec<(String, EnvironmentHost)> = group
                .hosts
                .iter()
                .filter_map(|host| {
                    let found = environment_host_for_managed(host)?;
                    (query.is_empty() || found.label.to_lowercase().contains(&query))
                        .then(|| (managed_host_key(host), found))
                })
                .collect();
            if hosts.is_empty() {
                continue;
            }
            sections += 1;
            list = list.child(
                div()
                    .px(px(16.))
                    .h(px(26.))
                    .flex()
                    .items_center()
                    .child(label(group.label.clone()).size(11.).color(p.text.secondary)),
            );
            for (key, host) in hosts {
                let system = host.uses_system_open_ssh();
                list = list.child(self.keep_item(key, host.label.clone(), system, theme, cx));
            }
        }
        if sections == 0 && ad_hoc.is_empty() {
            list = list.child(
                div().px(px(16.)).py(px(12.)).child(
                    label(if query.is_empty() {
                        "No SSH hosts saved yet."
                    } else {
                        "No SSH host matches."
                    })
                    .size(12.)
                    .color(p.text.secondary),
                ),
            );
        }
        let content = menu::popover_paper(theme)
            .w(px(340.))
            .max_h(px(520.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .px(px(12.))
                    .pt(px(12.))
                    .pb(px(8.))
                    .child(
                        paragraph(
                            "Muxus connects to the hosts ticked here while the monitor is open, so they are read without a session. It never asks for a password or code by itself: such a host waits for you to connect it.",
                        )
                        .size(12.)
                        .color(p.text.secondary),
                    )
                    .child(search_field(&self.keep_filter, 32., None, cx)),
            )
            .child(list);
        let entity = cx.entity().downgrade();
        Some(
            menu::popup_at(
                position,
                Anchor::TopRight,
                move |window, cx| {
                    let _ = entity.update(cx, |this, cx| {
                        this.keep_open = false;
                        this.keep_filter
                            .update(cx, |state, cx| state.set_value("", window, cx));
                        cx.notify();
                    });
                },
                content,
            )
            .into_any_element(),
        )
    }
}

/// Answer a dial's questions through the window's dialogs.
fn ask_through(this: WeakEntity<HostMonitorView>, cx: &AsyncApp) -> Ask {
    let cx = cx.clone();
    Rc::new(move |prompt: DialPrompt| {
        let (reply, answer) = async_channel::bounded(1);
        let fallback = refusal(&prompt);
        let mut cx = cx.clone();
        let asked = this
            .update(&mut cx, |_, cx| {
                cx.emit(HostMonitorEvent::Prompt { prompt, reply })
            })
            .is_ok();
        Box::pin(async move {
            if !asked {
                return fallback;
            }
            answer.recv().await.unwrap_or(fallback)
        })
    })
}

fn latency_color(latency_ms: Option<u64>, theme: &Theme) -> Hsla {
    match latency_ms {
        Some(latency) if latency >= LATENCY_CRITICAL_MS => theme.status_text_color(Status::Error),
        Some(latency) if latency >= LATENCY_WARNING_MS => theme.status_text_color(Status::Warning),
        _ => theme.palette.sidebar_ink,
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as i64)
}

impl Render for HostMonitorView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let rows = self.rows();
        let query = self.filter.read(cx).value().trim().to_lowercase();
        let shown = sort_monitor_rows(
            &rows
                .iter()
                .filter(|row| monitor_row_matches(row, &query))
                .cloned()
                .collect::<Vec<_>>(),
            self.input.sort,
        );
        let remote = rows.iter().filter(|row| !row.local).count();
        let sizes = self.sizes(&shown);
        let min_width: f32 = HOST_MIN_WIDTH
            + ACTIONS_WIDTH
            + sizes
                .iter()
                .map(|(_, size)| match size {
                    ColumnSize::Fixed(width) => *width,
                    ColumnSize::Flexible => TEXT_MIN_WIDTH,
                })
                .sum::<f32>();

        let mut body = div()
            .id("monitor-rows")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        let max_x = f32::from(self.table_scroll.max_offset().x);
        let pin = (max_x > 0.5).then(|| {
            let scrolled = (-f32::from(self.table_scroll.offset().x)).clamp(0., max_x);
            Pin {
                left: scrolled,
                right: max_x - scrolled,
            }
        });
        for row in &shown {
            body = body.child(self.render_row(row, &sizes, pin, &theme, cx));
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
        } else if shown.is_empty() {
            body = body.child(
                div().px(px(16.)).py(px(16.)).child(
                    label(format!(
                        "No host matches \u{201c}{}\u{201d}.",
                        self.filter.read(cx).value().trim()
                    ))
                    .variant(theme.typography.body2)
                    .color(p.text.secondary),
                ),
            );
        }
        let table = div()
            .id("monitor-table")
            .size_full()
            .overflow_x_scroll()
            .track_scroll(&self.table_scroll)
            // The pinned cells are placed from the scroll position at render.
            .on_scroll(cx.listener(|_, _, _, cx| cx.notify()))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .size_full()
                    .min_w(px(min_width))
                    .child(self.render_header(&sizes, pin, &theme, cx))
                    .child(body),
            );
        let table = div()
            .relative()
            .flex_1()
            .min_h_0()
            .child(table)
            .child(self.render_table_scrollbar(&theme, cx));

        div()
            .size_full()
            .flex()
            .flex_col()
            .min_w_0()
            .bg(p.background_default)
            .font_family(fonts::UI)
            .child(self.render_toolbar(remote, &theme, cx))
            .child(table)
            .children(self.render_row_menu(&theme, cx))
            .children(self.render_interval_menu(&theme, cx))
            .children(self.render_columns_menu(&theme, cx))
            .children(self.render_keep_popover(&theme, cx))
    }
}

impl Drop for HostMonitorView {
    fn drop(&mut self) {
        // The monitor's own connections end with it.
        self.kept.release_all();
        for (_, dial) in self.dials.drain() {
            if let Some(handle) = dial.handle {
                handle.close();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::host_monitor::columns::MonitorReading;
    use muxus_core::host_monitor::MonitoredHostKind;

    fn ssh_row(reading: MonitorReading) -> MonitorRow {
        MonitorRow {
            id: "ssh::deploy@10.0.0.4:22".into(),
            label: "web-01".into(),
            address: None,
            color: None,
            local: false,
            host: Some(MonitoredHost {
                id: "ssh::deploy@10.0.0.4:22".into(),
                kind: MonitoredHostKind::Ssh,
                conn_ids: vec!["c1".into(), "c2".into()],
                ..MonitoredHost::local()
            }),
            source: None,
            kept: false,
            kept_state: None,
            reading,
            pinned: false,
        }
    }

    fn kept_row(state: Option<KeptHostState>) -> MonitorRow {
        MonitorRow {
            host: None,
            kept: true,
            kept_state: state,
            ..ssh_row(MonitorReading::WAITING)
        }
    }

    #[test]
    fn says_why_a_row_has_no_numbers_and_what_can_be_done() {
        let note = |row: &MonitorRow| row_note(row).map(|note| (note.text, note.action));
        assert_eq!(
            note(&ssh_row(MonitorReading::with_status(
                MonitorRowStatus::Unread(MonitoredHostState::Idle)
            ))),
            Some((
                "Not read: no command has run on this connection yet".into(),
                Some(NoteAction::Read)
            ))
        );
        assert_eq!(
            note(&ssh_row(MonitorReading::with_status(
                MonitorRowStatus::Unread(MonitoredHostState::Unsupported)
            )))
            .and_then(|(_, action)| action),
            Some(NoteAction::Retry)
        );
        assert_eq!(
            row_note(&ssh_row(MonitorReading::WAITING)).map(|note| note.busy),
            Some(true)
        );
        assert_eq!(
            note(&ssh_row(MonitorReading::with_status(MonitorRowStatus::Ok))),
            None
        );
        assert_eq!(
            note(&kept_row(Some(KeptHostState::new(KeptHostStatus::SignIn)))),
            Some(("Sign-in needed".into(), Some(NoteAction::Connect)))
        );
        let failed = KeptHostState {
            message: Some("refused".into()),
            ..KeptHostState::new(KeptHostStatus::Failed)
        };
        assert_eq!(
            note(&kept_row(Some(failed))),
            Some(("Not connected: refused".into(), Some(NoteAction::Connect)))
        );
        assert_eq!(
            note(&kept_row(None)),
            Some(("Connecting\u{2026}".into(), None))
        );
    }

    #[test]
    fn goes_to_the_tab_on_one_of_the_hosts_connections() {
        let tabs = vec![
            MonitorTab {
                id: "shell".into(),
                conn_id: None,
                plain_local: true,
            },
            MonitorTab {
                id: "web".into(),
                conn_id: Some("c2".into()),
                plain_local: false,
            },
        ];
        let row = ssh_row(MonitorReading::WAITING);
        assert_eq!(row_tab(&row, &tabs).map(|tab| tab.id.as_str()), Some("web"));
        let local = MonitorRow {
            local: true,
            host: Some(MonitoredHost::local()),
            ..row.clone()
        };
        assert_eq!(
            row_tab(&local, &tabs).map(|tab| tab.id.as_str()),
            Some("shell")
        );
        assert_eq!(row_tab(&row, &tabs[..1]), None);
    }
}
