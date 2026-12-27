//! The Workloads panel (`components/environments/EnvironmentsPanel.tsx`): what
//! this computer and the SSH hosts run, by host or by tool. By host it shows a
//! host's tools (Docker, Podman, Containerlab, Kubernetes, Proxmox, libvirt,
//! Rex and tmux), each with what runs there and every line with its own
//! actions, and ends in the host's listening ports. By tool it shows one tool
//! across the hosts that have it.
//!
//! The same view serves three places ([`PanelPlacement`]): the sidebar, a
//! tool pane bound to one host, and until the sidebar mounts it a column of
//! its own between the sidebar and the panes. Sessions it opens and hosts it
//! adds go to the window as [`EnvironmentsPanelEvent`]s.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use muxus_core::api::ForwardInfo;
use muxus_core::environments::{
    ContainerlabLab, EnvironmentAction, EnvironmentPortRequest, EnvironmentTarget, HostEnvironment,
    KubernetesPod, LibvirtUri, ListeningPort, ProxmoxGuestType, listening_port_target,
};
use muxus_session::environments::EnvironmentSource;
use muxus_store::prefs::layout::{
    DEFAULT_ENVIRONMENTS_PANEL_WIDTH, MIN_ENVIRONMENTS_PANEL_WIDTH, clamp_environments_panel_width,
};
use muxus_store::prefs::state::{SidebarPosition, WorkloadGrouping};
use muxus_ui::gpui_kit::base::input::{InputEvent, InputState};
use muxus_ui::gpui_kit::{
    AnyElement, App, AppContext, ClickEvent, ClipboardItem, Context, CursorStyle, ElementId,
    Entity, EventEmitter, InteractiveElement, IntoElement, KeyDownEvent, KeyboardButton,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point,
    Render, SharedString, StatefulInteractiveElement, Styled, Subscription, Task, Window, canvas,
    div, px, relative,
};
use muxus_ui::icon::icon;
use muxus_ui::label::{label, paragraph};
use muxus_ui::theme::{ActiveTheme, Status, Theme, fonts, layout};
use muxus_ui::widgets::menu::{self, MenuItem, menu_divider};
use muxus_ui::widgets::search_field::input_base;
use muxus_ui::widgets::{Button, ButtonColor, IconButton};
use muxus_webview::{TopologyWindowRequest, WebWindowResult};

use super::hosts::{
    HostDirectory, JumpHostOptions, enter_host_draft, jump_host_draft, local_enter_profile,
};
use super::hub::{EnvironmentsHub, PanelScope};
use super::kept::KeptSessions;
use super::logos::environment_logo;
use super::model::{
    EnvironmentHost, EnvironmentKind, EnvironmentStatus, HostEnvironmentsEntry,
    LOCAL_ENVIRONMENT_KEY, listable_environments,
};
use super::navigation::tool_search;
use super::sections::Section;
use super::sessions::{
    containerlab_node_entry, environment_entry, forwarded_port_url, local_port_url,
    ssh_to_address_entry, vnc_entry,
};
use super::topology::{TopologyDialog, TopologyEvent};
use super::tree::{LineSpec, PanelWidth, note_line, tree_line};
use super::viewer;
use super::workload_groups::{
    ToolView, WorkloadTool, has_ports, hosts_for_tool, idle_tool, workload_host, workload_tool,
    workload_tool_view, workload_tools,
};
use crate::features::host_editor::logic::draft::HostDraft;
use crate::features::launcher::kit::{show_error_toast, show_toast};
use crate::features::rex::section::RexRequest;
use crate::features::settings::SettingsPrefs;
use crate::features::sftp::dialogs::{ConfirmOptions, DialogQueue, PromptOptions};
use crate::state::tabs::SessionSetEntry;

/// Room the panel leaves for the host sidebar beside it and a usable workspace when widened.
const WIDENED_RESERVE: f32 = 560.;

/// What the panel asks its window to do.
pub enum EnvironmentsPanelEvent {
    /// Open a session in the window's focused pane.
    Open(Box<SessionSetEntry>),
    /// Open the host editor with a new host filled in, to name and file before saving.
    EditHost(Box<HostDraft>),
    /// Fill the window with the panel, or shrink it back to the sidebar.
    Fill(bool),
    /// A line of a Rex server's or tmux's sessions asks for something: the window hands it
    /// to its `RexHub` (`RexHub::request`).
    Kept(Box<RexRequest>),
}

/// Where the view is shown.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum PanelPlacement {
    /// A column of its own between the sidebar and the panes, with its own
    /// width and grip: where the window shows it until its sidebar does.
    #[default]
    Column,
    /// In the sidebar's panel, which gives it its size and the title row every panel
    /// opens with ([`EnvironmentsPanel::title`], [`EnvironmentsPanel::header_actions`]).
    /// It follows the hub's scope.
    Sidebar,
    /// A tool pane, bound to its own host independently of the sidebar's
    /// selection. The pane's heading names it and takes its actions, so it draws no
    /// title row.
    Pane { host_key: String },
}

impl PanelPlacement {
    fn fixed_host_key(&self) -> Option<&str> {
        match self {
            PanelPlacement::Pane { host_key } => Some(host_key),
            _ => None,
        }
    }
}

/// The host the panel shows by host: none chosen yet, every host, or one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum PickedHost {
    /// An unmade choice follows discovery.
    #[default]
    Unset,
    /// The explicit "All hosts" choice.
    All,
    Host(String),
}

/// A guest whose addresses the hypervisor knows.
#[derive(Clone, Debug, PartialEq)]
pub enum GuestRef {
    Proxmox(ProxmoxGuestType, u32),
    Libvirt(Option<LibvirtUri>, String),
}

/// What a line's button or menu entry does.
#[derive(Clone, Debug)]
pub enum PanelAction {
    Open(SessionSetEntry),
    Target(EnvironmentHost, EnvironmentTarget),
    /// SSH to an address, asking for the user first.
    SshAs {
        host: EnvironmentHost,
        address: String,
        name: String,
    },
    SshGuest {
        host: EnvironmentHost,
        guest: GuestRef,
        name: String,
    },
    Vnc {
        host: EnvironmentHost,
        uri: Option<LibvirtUri>,
        domain: String,
    },
    Act {
        host: EnvironmentHost,
        action: EnvironmentAction,
        confirm: Option<(String, String)>,
    },
    Port {
        host: EnvironmentHost,
        address: Option<String>,
        port: u16,
        scheme: &'static str,
    },
    Copy(String),
    AddEnter {
        host: EnvironmentHost,
        name: String,
        target: EnvironmentTarget,
    },
    AddAddress {
        host: EnvironmentHost,
        options: JumpHostOptions,
    },
    AddGuest {
        host: EnvironmentHost,
        name: String,
        guest: GuestRef,
        console: EnvironmentTarget,
    },
    Topology {
        host: EnvironmentHost,
        lab: ContainerlabLab,
    },
    Kubus(String),
    Refresh(EnvironmentHost),
    Forget(String),
    ReloadPods(String),
    Namespace(String, String),
    Toggle(String, bool),
    /// A line whose opening reads something: a context's pods, a host's ports.
    ToggleLazy(String, bool),
    GroupBy(WorkloadGrouping),
    /// The host picker's choice; `None` is "All hosts".
    PickHost(Option<String>),
    PickTool(ToolView),
    /// Read a host's listening ports again, by host key.
    ReloadPorts(String),
    /// Forward a port of an SSH host to this computer without opening anything.
    ForwardPort {
        host: EnvironmentHost,
        port: ListeningPort,
    },
    /// Open a listening port in the browser, through a forward when the host is remote.
    OpenListeningPort {
        host: EnvironmentHost,
        port: ListeningPort,
        scheme: &'static str,
    },
    StopForward(String),
    /// What a line of kept sessions asks for.
    Kept(Box<RexRequest>),
}

/// One entry of a line's "…" menu (`MenuEntry`).
#[derive(Clone, Debug)]
pub struct MenuEntry {
    /// An icon before the label, by its name under `assets/icons`.
    pub icon: Option<&'static str>,
    /// The entry is the current choice of its menu.
    pub checked: bool,
    /// The current choice is also ticked at its end.
    pub tick: bool,
    /// Said quietly at the end, such as when a host was read.
    pub detail: Option<String>,
    pub label: String,
    pub action: PanelAction,
    pub disabled: bool,
    pub destructive: bool,
    pub divider: bool,
}

impl MenuEntry {
    pub fn new(label: impl Into<String>, action: PanelAction) -> Self {
        Self {
            icon: None,
            checked: false,
            tick: false,
            detail: None,
            label: label.into(),
            action,
            disabled: false,
            destructive: false,
            divider: false,
        }
    }

    pub fn icon(mut self, icon: &'static str) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    pub fn ticked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self.tick = checked;
        self
    }

    pub fn detail(mut self, detail: Option<String>) -> Self {
        self.detail = detail;
        self
    }

    pub fn destructive(mut self) -> Self {
        self.destructive = true;
        self
    }

    pub fn divider(mut self) -> Self {
        self.divider = true;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

struct OpenMenu {
    position: Point<Pixels>,
    entries: Vec<MenuEntry>,
    /// At least as wide as what opened it (the host picker's list).
    min_width: Option<f32>,
}

/// The listening ports of one host.
pub(super) enum PortsState {
    Loading,
    Ready {
        ports: Vec<ListeningPort>,
        /// The connection they were read over, which is the one a forward goes through.
        conn_id: Option<String>,
    },
    Error(String),
}

pub(super) struct HostPorts {
    pub state: PortsState,
    pub generation: u64,
    /// The read-again request the shown list is of.
    pub requested: Option<u64>,
    pub _task: Option<Task<()>>,
}

impl Default for HostPorts {
    fn default() -> Self {
        Self {
            state: PortsState::Loading,
            generation: 0,
            requested: None,
            _task: None,
        }
    }
}

/// The pods of one opened context.
pub(super) enum PodsState {
    Loading,
    Ready(Vec<KubernetesPod>),
    Error(String),
}

pub(super) struct ContextPods {
    pub namespace: String,
    pub namespaces: Vec<String>,
    pub namespaces_asked: bool,
    pub state: PodsState,
    pub generation: u64,
    /// The list, read and host reading the shown list is of.
    pub requested: Option<(String, u64, Option<u64>)>,
    pub _task: Option<Task<()>>,
}

impl Default for ContextPods {
    fn default() -> Self {
        Self {
            namespace: "default".into(),
            namespaces: Vec::new(),
            namespaces_asked: false,
            state: PodsState::Loading,
            generation: 0,
            requested: None,
            _task: None,
        }
    }
}

struct WidthDrag {
    start_x: f32,
    start_width: f32,
    width: f32,
}

pub struct EnvironmentsPanel {
    pub(super) hub: Entity<EnvironmentsHub>,
    placement: PanelPlacement,
    /// It fills the window (`full`). The column widens instead.
    full: bool,
    /// The actions stand in a pane's heading, whose buttons are smaller than a title row's.
    actions_in_heading: bool,
    filter_input: Entity<InputState>,
    placeholder: &'static str,
    /// Lower-cased search text; empty shows everything.
    pub(super) filter: String,
    /// The tool tab the user picked by tool.
    picked_tool: Option<ToolView>,
    picked_host: PickedHost,
    expansion: HashMap<String, bool>,
    /// Lines closed during the search that is on. Search reveals matches
    /// without disturbing the tree the user left.
    search_closed: HashSet<String>,
    /// Lines that read when they open and were opened during this search.
    lazy_touched: HashSet<String>,
    pub(super) pods: HashMap<String, ContextPods>,
    /// Listening ports, by host key.
    pub(super) ports: HashMap<String, HostPorts>,
    /// The running forwards, to tell which ports already have one.
    pub(super) forwards: Vec<ForwardInfo>,
    /// Ports being forwarded now, by host key and number.
    pub(super) forwarding: HashSet<(String, u16)>,
    /// A ports list of an SSH host is on screen, so forwards are worth reading again.
    watches_forwards: bool,
    /// The forwards were handed to the panel by a scene: they are not read.
    shown_forwards: bool,
    /// How wide the panel was laid out last, in window px.
    width_probe: Rc<Cell<f32>>,
    menu: Option<OpenMenu>,
    dialogs: DialogQueue,
    topology: Option<(Entity<TopologyDialog>, Subscription)>,
    /// Remembered per host: the user each SSH to a guest last logged in as.
    last_users: HashMap<String, String>,
    drag: Option<WidthDrag>,
    /// The sections of Rex and tmux sessions: what the sidebar hides, what is read again.
    pub(super) kept: KeptSessions,
    now: u64,
    _subscriptions: Vec<Subscription>,
    _clock: Task<()>,
    _forwards_clock: Task<()>,
}

impl EventEmitter<EnvironmentsPanelEvent> for EnvironmentsPanel {}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

/// What a press on a line asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LinePress {
    /// The line's main action: a double click, or Enter on a line that has one.
    Open,
    /// Open or close what is under it: a click, Space, an arrow, Enter otherwise.
    Toggle,
}

/// `TreeLine`'s `onClick`, `onDoubleClick` and `onKeyDown` as one reading of a press.
pub(super) fn line_press(event: &ClickEvent, has_main_action: bool) -> LinePress {
    let enter = matches!(
        event,
        ClickEvent::Keyboard(key) if matches!(key.button, KeyboardButton::Enter)
    );
    if event.click_count() >= 2 || (enter && has_main_action) {
        LinePress::Open
    } else {
        LinePress::Toggle
    }
}

impl EnvironmentsPanel {
    pub fn new(
        hub: Entity<EnvironmentsHub>,
        placement: PanelPlacement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        const PLACEHOLDER: &str = "Search workloads";
        let filter_input = cx.new(|cx| InputState::new(window, cx).placeholder(PLACEHOLDER));
        let subscriptions = vec![
            cx.observe(&hub, |_, _, cx| cx.notify()),
            cx.subscribe(&filter_input, |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let filter = input.read(cx).value().trim().to_lowercase();
                    this.set_filter(filter);
                    cx.notify();
                }
            }),
        ];
        // Forwards start and stop elsewhere too: in the forwarding panel, with a session.
        let forwards_clock = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(5)).await;
                let Ok(watching) = this.update(cx, |this, _| this.watches_forwards) else {
                    return;
                };
                if watching
                    && this
                        .update(cx, |this, cx| this.refresh_forwards(cx))
                        .is_err()
                {
                    return;
                }
            }
        });
        let clock = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(30))
                    .await;
                if this
                    .update(cx, |this, cx| {
                        this.now = now_ms();
                        cx.notify();
                    })
                    .is_err()
                {
                    return;
                }
            }
        });
        // A pane's actions go to its heading unless the pane is told it has none.
        let actions_in_heading = matches!(placement, PanelPlacement::Pane { .. });
        Self {
            hub,
            placement,
            full: false,
            actions_in_heading,
            filter_input,
            placeholder: PLACEHOLDER,
            filter: String::new(),
            picked_tool: None,
            picked_host: PickedHost::Unset,
            expansion: HashMap::new(),
            search_closed: HashSet::new(),
            lazy_touched: HashSet::new(),
            pods: HashMap::new(),
            ports: HashMap::new(),
            forwards: Vec::new(),
            forwarding: HashSet::new(),
            watches_forwards: false,
            shown_forwards: false,
            width_probe: Rc::new(Cell::new(0.)),
            menu: None,
            dialogs: DialogQueue::new(),
            topology: None,
            last_users: HashMap::new(),
            drag: None,
            kept: KeptSessions::new(cx),
            now: now_ms(),
            _subscriptions: subscriptions,
            _clock: clock,
            _forwards_clock: forwards_clock,
        }
    }

    /// The clock the ages of the readings are told by.
    pub(super) fn now(&self) -> u64 {
        self.now
    }

    /// Where the view is shown.
    pub fn placement(&self) -> &PanelPlacement {
        &self.placement
    }

    /// Whether it fills the window.
    pub fn is_full(&self) -> bool {
        self.full
    }

    /// The place that holds the view filled the window with it, or shrank it back.
    pub fn set_full(&mut self, full: bool, cx: &mut Context<Self>) {
        if self.full != full {
            self.full = full;
            cx.notify();
        }
    }

    /// Where the place that holds a pane's view shows [`Self::header_actions`]: in the
    /// pane's heading, or, for a pane without one, in a title row above the view
    /// (`PanelActionsSlotContext`). The heading's buttons are smaller.
    pub fn set_actions_in_heading(&mut self, in_heading: bool, cx: &mut Context<Self>) {
        if self.actions_in_heading != in_heading {
            self.actions_in_heading = in_heading;
            cx.notify();
        }
    }

    /// Fill the window or shrink back, and tell the place that holds the view.
    fn fill(&mut self, full: bool, cx: &mut Context<Self>) {
        self.full = full;
        cx.emit(EnvironmentsPanelEvent::Fill(full));
        cx.notify();
    }

    /// The host the view is about: a pane's own, else the one the sidebar opened.
    fn scope_key(&self, cx: &App) -> Option<String> {
        match &self.placement {
            PanelPlacement::Pane { host_key } => Some(host_key.clone()),
            _ => self.hub.read(cx).panel().host_key().map(str::to_string),
        }
    }

    pub(super) fn searching(&self) -> bool {
        !self.filter.is_empty()
    }

    /// The lines opened or closed by hand, by their key.
    pub fn expansion(&self) -> &HashMap<String, bool> {
        &self.expansion
    }

    /// Open or close a line by its key, as a click on it does.
    pub fn set_open(&mut self, key: &str, open: bool, cx: &mut Context<Self>) {
        self.expansion.insert(key.to_string(), open);
        cx.notify();
    }

    /// What a line's own choice says, whatever a search shows (`stored`).
    pub(super) fn stored(&self, key: &str, fallback: bool) -> bool {
        self.expansion.get(key).copied().unwrap_or(fallback)
    }

    /// Which lines are open. Each line has its own default, so lists the user never touched
    /// open the way their kind suggests. A search opens every line, until one is closed
    /// during it (`useExpansion`).
    pub(super) fn is_open(&self, key: &str, fallback: bool) -> bool {
        if self.searching() {
            !self.search_closed.contains(key)
        } else {
            self.stored(key, fallback)
        }
    }

    fn toggle(&mut self, key: &str, fallback: bool, cx: &mut Context<Self>) {
        if self.searching() {
            if !self.search_closed.remove(key) {
                self.search_closed.insert(key.to_string());
            }
        } else {
            let open = self.stored(key, fallback);
            self.expansion.insert(key.to_string(), !open);
        }
        cx.notify();
    }

    /// Whether a line that reads when it opens is open. Showing a search result must not
    /// start a new cluster or ports request, so a search opens none of them (`useLazyLine`).
    pub(super) fn lazy_open(&self, key: &str, fallback: bool) -> bool {
        if self.searching() && !self.lazy_touched.contains(key) {
            return false;
        }
        self.stored(key, fallback)
    }

    fn toggle_lazy(&mut self, key: &str, fallback: bool, cx: &mut Context<Self>) {
        let open = self.lazy_open(key, fallback);
        self.lazy_touched.insert(key.to_string());
        self.expansion.insert(key.to_string(), !open);
        cx.notify();
    }

    /// A click handler that runs `action`.
    pub(super) fn on(
        &self,
        action: PanelAction,
        cx: &mut Context<Self>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let entity = cx.entity().downgrade();
        move |_, window, cx| {
            let action = action.clone();
            let _ = entity.update(cx, |this, cx| this.run(action, window, cx));
        }
    }

    /// A line's click: a single click toggles an expandable line, a double click runs `open`.
    pub(super) fn line_click(
        &self,
        toggle: Option<(String, bool)>,
        open: Option<PanelAction>,
        cx: &mut Context<Self>,
    ) -> Option<super::tree::Click> {
        if toggle.is_none() && open.is_none() {
            return None;
        }
        let entity = cx.entity().downgrade();
        Some(Box::new(move |event, window, cx| {
            let action = if line_press(event, open.is_some()) == LinePress::Open {
                open.clone()
            } else {
                toggle
                    .clone()
                    .map(|(key, fallback)| PanelAction::Toggle(key, fallback))
            };
            if let Some(action) = action {
                let _ = entity.update(cx, |this, cx| this.run(action, window, cx));
            }
        }))
    }

    /// A row action: an icon button with its name as tooltip (`LineAction`).
    pub(super) fn line_action(
        &self,
        id: impl Into<String>,
        label: impl Into<SharedString>,
        icon_name: &'static str,
        action: PanelAction,
        disabled: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        IconButton::new(ElementId::Name(id.into().into()), icon_name)
            .icon_size(16.)
            .padding(4.)
            .tooltip(label)
            .disabled(disabled)
            .on_click(self.on(action, cx))
            .into_any_element()
    }

    /// The "…" button with the rest of a line's actions (`LineMenu`).
    pub(super) fn line_menu(
        &self,
        id: impl Into<String>,
        label: impl Into<SharedString>,
        entries: Vec<MenuEntry>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if entries.is_empty() {
            return None;
        }
        let entity = cx.entity().downgrade();
        Some(
            IconButton::new(ElementId::Name(id.into().into()), "MoreHoriz")
                .icon_size(16.)
                .padding(4.)
                .tooltip(label)
                .on_click(move |event: &ClickEvent, window, cx| {
                    let position = event
                        .mouse_position()
                        .unwrap_or_else(|| window.mouse_position());
                    let entries = entries.clone();
                    let _ = entity.update(cx, |this, cx| this.open_menu(position, entries, cx));
                })
                .into_any_element(),
        )
    }

    /// Give a line its "…" menu: the button at its end, and a right-click anywhere on it
    /// (`LineMenu` with `useLineContextMenu`).
    pub(super) fn with_menu(
        &self,
        mut spec: LineSpec,
        id: impl Into<String>,
        label: impl Into<SharedString>,
        entries: Vec<MenuEntry>,
        cx: &mut Context<Self>,
    ) -> LineSpec {
        if entries.is_empty() {
            return spec;
        }
        let entity = cx.entity().downgrade();
        let at_pointer = entries.clone();
        spec.context = Some(Box::new(move |event: &MouseDownEvent, _, cx| {
            cx.stop_propagation();
            let (position, entries) = (event.position, at_pointer.clone());
            let _ = entity.update(cx, |this, cx| this.open_menu(position, entries, cx));
        }));
        match self.line_menu(id, label, entries, cx) {
            Some(menu) => spec.action(menu),
            None => spec,
        }
    }

    /// A lazily read line's click: it toggles, and starts the reading when it opens.
    pub(super) fn lazy_click(
        &self,
        key: String,
        fallback: bool,
        open: Option<PanelAction>,
        cx: &mut Context<Self>,
    ) -> Option<super::tree::Click> {
        let entity = cx.entity().downgrade();
        Some(Box::new(move |event, window, cx| {
            let action = if event.click_count() >= 2 && open.is_some() {
                open.clone()
            } else {
                Some(PanelAction::ToggleLazy(key.clone(), fallback))
            };
            if let Some(action) = action {
                let _ = entity.update(cx, |this, cx| this.run(action, window, cx));
            }
        }))
    }

    /// Open a menu of `entries` at `position`.
    pub(super) fn open_menu(
        &mut self,
        position: Point<Pixels>,
        entries: Vec<MenuEntry>,
        cx: &mut Context<Self>,
    ) {
        self.menu = Some(OpenMenu {
            position,
            entries,
            min_width: None,
        });
        cx.notify();
    }

    /// Open a menu under what was clicked, at least as wide as it.
    pub(super) fn open_menu_wide(
        &mut self,
        position: Point<Pixels>,
        min_width: f32,
        entries: Vec<MenuEntry>,
        cx: &mut Context<Self>,
    ) {
        self.menu = Some(OpenMenu {
            position,
            entries,
            min_width: Some(min_width),
        });
        cx.notify();
    }

    fn source_task(
        &mut self,
        host: &EnvironmentHost,
        cx: &mut Context<Self>,
    ) -> Task<Result<Option<EnvironmentSource>, String>> {
        self.hub.update(cx, |hub, cx| hub.source(host, true, cx))
    }

    /// Run `action`.
    pub(super) fn run(&mut self, action: PanelAction, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        // A shell, log or console opened from the filled panel must be visible immediately.
        if self.full
            && matches!(
                action,
                PanelAction::Open(_) | PanelAction::Target(..) | PanelAction::Vnc { .. }
            )
        {
            self.fill(false, cx);
        }
        match action {
            PanelAction::Open(entry) => cx.emit(EnvironmentsPanelEvent::Open(Box::new(entry))),
            PanelAction::Target(host, target) => cx.emit(EnvironmentsPanelEvent::Open(Box::new(
                environment_entry(&host, target),
            ))),
            PanelAction::SshAs {
                host,
                address,
                name,
            } => self.ssh_as(host, address, name, window, cx),
            PanelAction::SshGuest { host, guest, name } => {
                let lookup = self.addresses(&host, guest, cx);
                cx.spawn_in(window, async move |this, cx| {
                    let Some(addresses) = lookup.await else {
                        return;
                    };
                    let _ = this.update_in(cx, |this, window, cx| match addresses.first() {
                        Some(address) => this.ssh_as(host, address.clone(), name, window, cx),
                        None => {
                            show_toast(Status::Warning, format!("{name} reports no address."), cx)
                        }
                    });
                })
                .detach();
            }
            PanelAction::Vnc { host, uri, domain } => {
                let source = self.source_task(&host, cx);
                let backend = self.hub.read(cx).backend().clone();
                cx.spawn(async move |this, cx| {
                    let result = match source.await {
                        Ok(Some(source)) => backend
                            .environment_libvirt_display(source, uri, domain.clone())
                            .await
                            .map_err(|error| error.message),
                        Ok(None) => Err(format!("{} is not connected", host.label)),
                        Err(message) => Err(message),
                    };
                    let _ = this.update(cx, |_, cx| match result {
                        Ok(display) => match display.vnc {
                            Some(vnc) => cx.emit(EnvironmentsPanelEvent::Open(Box::new(
                                vnc_entry(&host, &vnc.host, vnc.port, &domain),
                            ))),
                            None => show_toast(
                                Status::Warning,
                                format!("{domain} has no VNC display."),
                                cx,
                            ),
                        },
                        Err(message) => show_error_toast(message, cx),
                    });
                })
                .detach();
            }
            PanelAction::Act {
                host,
                action,
                confirm,
            } => self.act(host, action, confirm, window, cx),
            PanelAction::Port {
                host,
                address,
                port,
                scheme,
            } => self.open_port(host, address, port, scheme, cx),
            PanelAction::Copy(text) => {
                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                show_toast(Status::Success, format!("Copied \"{text}\""), cx);
            }
            PanelAction::AddEnter { host, name, target } => self.add_enter(host, name, target, cx),
            PanelAction::AddAddress { host, options } => {
                let draft = {
                    let hub = self.hub.read(cx);
                    let directory = HostDirectory {
                        ssh_hosts: hub.ssh_hosts(),
                        saved_profiles: hub.saved_profiles(),
                    };
                    jump_host_draft(&host, directory, &options, new_host_storage(cx))
                };
                cx.emit(EnvironmentsPanelEvent::EditHost(Box::new(draft)));
            }
            PanelAction::AddGuest {
                host,
                name,
                guest,
                console,
            } => {
                // Keep a guest as a sidebar host: SSH to the address it reports, through the
                // hypervisor, or its console when it reports none.
                let lookup = self.addresses(&host, guest, cx);
                cx.spawn_in(window, async move |this, cx| {
                    let Some(addresses) = lookup.await else {
                        return;
                    };
                    let _ = this.update_in(cx, |this, window, cx| match addresses.first() {
                        Some(address) => this.run(
                            PanelAction::AddAddress {
                                host,
                                options: JumpHostOptions {
                                    name,
                                    address: address.clone(),
                                    ..JumpHostOptions::default()
                                },
                            },
                            window,
                            cx,
                        ),
                        None => this.add_enter(host, name, console, cx),
                    });
                })
                .detach();
            }
            PanelAction::Topology { host, lab } => self.show_topology(host, lab, window, cx),
            PanelAction::Kubus(route) => {
                if let Some(url) = muxus_session::environments::kubus_url(&route) {
                    cx.open_url(&url);
                }
            }
            PanelAction::Refresh(host) => self.hub.update(cx, |hub, cx| hub.refresh_host(host, cx)),
            PanelAction::Forget(key) => self.hub.update(cx, |hub, cx| hub.forget(&key, cx)),
            PanelAction::ReloadPods(key) => {
                if let Some(pods) = self.pods.get_mut(&key) {
                    pods.generation += 1;
                }
            }
            PanelAction::Namespace(key, namespace) => {
                let pods = self.pods.entry(key).or_default();
                pods.namespace = namespace;
            }
            PanelAction::Toggle(key, fallback) => self.toggle(&key, fallback, cx),
            PanelAction::ToggleLazy(key, fallback) => self.toggle_lazy(&key, fallback, cx),
            PanelAction::GroupBy(grouping) => self.group_by(grouping, cx),
            PanelAction::PickHost(key) => self.pick_host(key, cx),
            PanelAction::PickTool(view) => self.picked_tool = Some(view),
            PanelAction::ReloadPorts(key) => {
                if let Some(ports) = self.ports.get_mut(&key) {
                    ports.generation += 1;
                }
            }
            PanelAction::ForwardPort { host, port } => {
                self.forward_port(host, port, cx).detach();
            }
            PanelAction::OpenListeningPort { host, port, scheme } => {
                self.open_listening_port(host, port, scheme, cx)
            }
            PanelAction::Kept(request) => {
                // A terminal attached from the filled panel must be visible immediately.
                if self.full && request.opens() {
                    self.fill(false, cx);
                }
                cx.emit(EnvironmentsPanelEvent::Kept(request));
            }
            PanelAction::StopForward(id) => {
                let backend = self.hub.read(cx).backend().clone();
                cx.spawn(async move |this, cx| {
                    let result = backend.stop_forward(&id).await;
                    let _ = this.update(cx, |this, cx| {
                        if let Err(error) = result {
                            show_error_toast(error.message, cx);
                        }
                        this.refresh_forwards(cx);
                    });
                })
                .detach();
            }
        }
        cx.notify();
    }

    /// Group by host or by tool, and remember it. A host opened from the sidebar stays the
    /// picked one when the view leaves it for the tools (`groupBy`).
    pub fn group_by(&mut self, grouping: WorkloadGrouping, cx: &mut Context<Self>) {
        if grouping == WorkloadGrouping::Tool
            && let Some(key) = self.scope_key(cx)
        {
            self.picked_host = PickedHost::Host(key);
            self.hub
                .update(cx, |hub, cx| hub.set_panel(PanelScope::All, cx));
        }
        if let Some(prefs) = SettingsPrefs::global(cx) {
            prefs.update(cx, |prefs, cx| {
                prefs.update(cx, |state| state.workload_grouping = grouping)
            });
        }
    }

    // -----------------------------------------------------------------------
    // Listening ports
    // -----------------------------------------------------------------------

    /// A ports list of an SSH host is on screen: keep reading the forwards.
    pub(super) fn watch_forwards(&mut self) {
        self.watches_forwards = true;
    }

    /// List a host's listening ports as a reading left them, with the forwards that carry
    /// some of them to this computer, without asking the host: what the scenes show.
    pub fn show_ports(
        &mut self,
        host_key: &str,
        ports: Vec<ListeningPort>,
        conn_id: Option<String>,
        forwards: Vec<ForwardInfo>,
        cx: &mut Context<Self>,
    ) {
        let entry = self.ports.entry(host_key.to_string()).or_default();
        entry.requested = Some(entry.generation);
        entry.state = PortsState::Ready { ports, conn_id };
        self.forwards = forwards;
        self.shown_forwards = true;
        self.expansion.insert(format!("{host_key}/ports"), true);
        cx.notify();
    }

    /// Look for `text`, as typing it into the search does.
    pub fn search(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.filter_input.update(cx, |state, cx| {
            state.set_value(text.to_string(), window, cx)
        });
        self.set_filter(text.trim().to_lowercase());
        cx.notify();
    }

    fn set_filter(&mut self, filter: String) {
        if filter != self.filter {
            // Every search starts with its matches revealed.
            self.search_closed.clear();
            if filter.is_empty() {
                self.lazy_touched.clear();
            }
            self.filter = filter;
        }
    }

    /// Show one host by its key, or every host, as the host picker does.
    pub fn pick_host(&mut self, key: Option<String>, cx: &mut Context<Self>) {
        self.picked_host = match &key {
            Some(key) => PickedHost::Host(key.clone()),
            None => PickedHost::All,
        };
        if self.placement.fixed_host_key().is_none() {
            let scope = key.map(PanelScope::Host).unwrap_or(PanelScope::All);
            self.hub.update(cx, |hub, cx| hub.set_panel(scope, cx));
        }
        cx.notify();
    }

    /// Go to one tool's tab of the tool view, by the tool's id, as a click on it does.
    pub fn show_tool(&mut self, id: &str, cx: &mut Context<Self>) {
        let tools = workload_tools(&self.view(cx).hosts);
        let view = if id == "all" {
            Some(ToolView::All)
        } else {
            tools
                .into_iter()
                .find(|tool| tool.id() == id)
                .map(ToolView::Tool)
        };
        if let Some(view) = view {
            self.picked_tool = Some(view);
            cx.notify();
        }
    }

    /// Read the running forwards again.
    pub(super) fn refresh_forwards(&mut self, cx: &mut Context<Self>) {
        if self.shown_forwards {
            return;
        }
        let backend = self.hub.read(cx).backend().clone();
        cx.spawn(async move |this, cx| {
            if let Ok(forwards) = backend.forwards(None).await {
                let _ = this.update(cx, |this, cx| {
                    if this.forwards != forwards {
                        this.forwards = forwards;
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    /// Start reading an opened ports list, unless it is read for this read-again request.
    /// Reading the same host again keeps its list on screen until the new one arrives.
    pub(super) fn ensure_ports(&mut self, entry: &HostEnvironmentsEntry, cx: &mut Context<Self>) {
        let key = entry.host.key.clone();
        let ports = self.ports.entry(key.clone()).or_default();
        if ports.requested == Some(ports.generation) {
            return;
        }
        ports.requested = Some(ports.generation);
        let host = entry.host.clone();
        let source = self.hub.update(cx, |hub, cx| hub.source(&host, true, cx));
        let backend = self.hub.read(cx).backend().clone();
        let task_key = key.clone();
        let task = cx.spawn(async move |this, cx| {
            let state = match source.await {
                Ok(Some(source)) => {
                    let conn_id = match &source {
                        EnvironmentSource::Ssh { conn_id } => Some(conn_id.clone()),
                        _ => None,
                    };
                    match backend.environment_listening_ports(source).await {
                        Ok(muxus_core::environments::ListeningPortsResponse::Ok {
                            ports, ..
                        }) => PortsState::Ready { ports, conn_id },
                        Ok(muxus_core::environments::ListeningPortsResponse::Unavailable {
                            message,
                        }) => PortsState::Error(message),
                        Err(error) => PortsState::Error(error.message),
                    }
                }
                Ok(None) => PortsState::Error(format!("{} is not connected", host.label)),
                Err(message) => PortsState::Error(message),
            };
            let _ = this.update(cx, |this, cx| {
                if let Some(ports) = this.ports.get_mut(&key) {
                    ports.state = state;
                }
                this.refresh_forwards(cx);
                cx.notify();
            });
        });
        if let Some(ports) = self.ports.get_mut(&task_key) {
            ports._task = Some(task);
        }
    }

    /// Forward a port an SSH host listens on to this computer without opening anything, on
    /// the same port number when that is free here. A forward that already carries the port
    /// is reused. Resolves to the local port (`forwardHostPort`).
    fn forward_port(
        &mut self,
        host: EnvironmentHost,
        port: ListeningPort,
        cx: &mut Context<Self>,
    ) -> Task<Option<u16>> {
        let busy = (host.key.clone(), port.port);
        self.forwarding.insert(busy.clone());
        let source = self.source_task(&host, cx);
        let backend = self.hub.read(cx).backend().clone();
        cx.spawn(async move |this, cx| {
            let result = match source.await {
                Ok(Some(EnvironmentSource::Ssh { conn_id })) => backend
                    .environment_port(
                        &conn_id,
                        EnvironmentPortRequest {
                            host: listening_port_target(&port),
                            port: port.port,
                            same_port: Some(true),
                        },
                    )
                    .await
                    .map_err(|error| error.message),
                Ok(_) => Err(format!("{} is not connected", host.label)),
                Err(message) => Err(message),
            };
            this.update(cx, |this, cx| {
                this.forwarding.remove(&busy);
                this.refresh_forwards(cx);
                cx.notify();
                match result {
                    Ok(forward) => Some(forward.local_port),
                    Err(message) => {
                        show_error_toast(
                            format!("Could not forward port {}: {message}", port.port),
                            cx,
                        );
                        None
                    }
                }
            })
            .ok()
            .flatten()
        })
    }

    /// Open a listening port in the browser: where it answers on this computer, or through
    /// the forward that carries it, started now if there is none yet.
    fn open_listening_port(
        &mut self,
        host: EnvironmentHost,
        port: ListeningPort,
        scheme: &'static str,
        cx: &mut Context<Self>,
    ) {
        if host.profile.is_none() {
            let target = listening_port_target(&port);
            cx.open_url(&local_port_url(scheme, Some(&target), port.port));
            return;
        }
        let conn_id = match self.ports.get(&host.key).map(|ports| &ports.state) {
            Some(PortsState::Ready { conn_id, .. }) => conn_id.clone(),
            _ => None,
        };
        if let Some(forward) =
            super::listening_ports::forward_for_port(&self.forwards, conn_id.as_deref(), &port)
        {
            cx.open_url(&forwarded_port_url(scheme, forward.bind_port));
            return;
        }
        let forwarded = self.forward_port(host, port, cx);
        cx.spawn(async move |_, cx| {
            if let Some(local_port) = forwarded.await {
                cx.update(|cx| cx.open_url(&forwarded_port_url(scheme, local_port)));
            }
        })
        .detach();
    }

    /// Ask which user to log in as, offering the last one used for this host, then open SSH to
    /// `address` through the host (`openSshToAddress`).
    fn ssh_as(
        &mut self,
        host: EnvironmentHost,
        address: String,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let asked = self.dialogs.prompt(
            PromptOptions {
                title: format!("SSH to {address}"),
                description: host
                    .profile
                    .as_ref()
                    .map(|_| format!("Through {}.", host.label)),
                label: "User".into(),
                initial_value: self.last_users.get(&host.key).cloned().unwrap_or_default(),
                placeholder: Some("Your local user name".into()),
                confirm_label: "Connect".into(),
                allow_empty: true,
                ..PromptOptions::default()
            },
            |this: &mut Self| &mut this.dialogs,
            window,
            cx,
        );
        cx.spawn(async move |this, cx| {
            let Some(user) = asked.await else {
                return;
            };
            let user = user.trim().to_string();
            let _ = this.update(cx, |this, cx| {
                this.last_users.insert(host.key.clone(), user.clone());
                cx.emit(EnvironmentsPanelEvent::Open(Box::new(
                    ssh_to_address_entry(
                        &host,
                        &address,
                        &name,
                        (!user.is_empty()).then_some(user.as_str()),
                    ),
                )));
            });
        })
        .detach();
    }

    /// A guest's addresses, or `None` after a toast saying why there are none.
    fn addresses(
        &mut self,
        host: &EnvironmentHost,
        guest: GuestRef,
        cx: &mut Context<Self>,
    ) -> Task<Option<Vec<String>>> {
        let source = self.source_task(host, cx);
        let backend = self.hub.read(cx).backend().clone();
        let label = host.label.clone();
        cx.spawn(async move |_, cx| {
            let result = match source.await {
                Ok(Some(source)) => match guest {
                    GuestRef::Proxmox(guest_type, vmid) => {
                        backend
                            .environment_proxmox_addresses(source, guest_type, vmid)
                            .await
                    }
                    GuestRef::Libvirt(uri, domain) => {
                        backend
                            .environment_libvirt_addresses(source, uri, domain)
                            .await
                    }
                }
                .map(|response| response.addresses)
                .map_err(|error| error.message),
                Ok(None) => Err(format!("{label} is not connected")),
                Err(message) => Err(message),
            };
            match result {
                Ok(addresses) => Some(addresses),
                Err(message) => {
                    cx.update(|cx| show_error_toast(message, cx));
                    None
                }
            }
        })
    }

    /// Run a lifecycle action, asking first when `confirm` says so, then read the host again.
    fn act(
        &mut self,
        host: EnvironmentHost,
        action: EnvironmentAction,
        confirm: Option<(String, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let asked = confirm.map(|(title, description)| {
            self.dialogs.confirm(
                ConfirmOptions {
                    title,
                    description: Some(description),
                    confirm_label: "Continue".into(),
                    destructive: true,
                    ..ConfirmOptions::default()
                },
                window,
                cx,
            )
        });
        let backend = self.hub.read(cx).backend().clone();
        cx.spawn(async move |this, cx| {
            if let Some(asked) = asked
                && !asked.await.confirmed
            {
                return;
            }
            let Ok(source) = this.update(cx, |this, cx| this.source_task(&host, cx)) else {
                return;
            };
            let result = match source.await {
                Ok(Some(source)) => backend
                    .environment_action(source, action)
                    .await
                    .map_err(|error| error.message),
                Ok(None) => Err(format!("{} is not connected", host.label)),
                Err(message) => Err(message),
            };
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(response) if !response.ok => show_error_toast(
                        if response.output.is_empty() {
                            "The action failed.".to_string()
                        } else {
                            response.output
                        },
                        cx,
                    ),
                    Err(message) => show_error_toast(message, cx),
                    Ok(_) => {}
                }
                this.hub.update(cx, |hub, cx| hub.refresh_host(host, cx));
            });
        })
        .detach();
    }

    /// Open a port the host serves in the browser: directly on this computer, through an SSH
    /// forward otherwise. The forward shows in the forwarding panel and stops with the
    /// connection (`openHostPort`).
    fn open_port(
        &mut self,
        host: EnvironmentHost,
        address: Option<String>,
        port: u16,
        scheme: &'static str,
        cx: &mut Context<Self>,
    ) {
        if host.profile.is_none() {
            cx.open_url(&local_port_url(scheme, address.as_deref(), port));
            return;
        }
        let source = self.source_task(&host, cx);
        let backend = self.hub.read(cx).backend().clone();
        cx.spawn(async move |_, cx| {
            let result = match source.await {
                Ok(Some(EnvironmentSource::Ssh { conn_id })) => backend
                    .environment_port(
                        &conn_id,
                        muxus_core::environments::EnvironmentPortRequest {
                            host: super::sessions::loopback_for(address.as_deref()),
                            port,
                            same_port: None,
                        },
                    )
                    .await
                    .map_err(|error| error.message),
                Ok(_) => Err(format!("{} is not connected", host.label)),
                Err(message) => Err(message),
            };
            cx.update(|cx| match result {
                Ok(forward) => cx.open_url(&forwarded_port_url(scheme, forward.local_port)),
                Err(message) => {
                    show_error_toast(format!("Could not open port {port}: {message}"), cx)
                }
            });
        })
        .detach();
    }

    /// Keep something found on a host as a sidebar entry. On this computer it becomes a local
    /// terminal profile; on an SSH host the host editor opens with a new host filled in
    /// (`addEnvironmentToHosts`).
    fn add_enter(
        &mut self,
        host: EnvironmentHost,
        name: String,
        target: EnvironmentTarget,
        cx: &mut Context<Self>,
    ) {
        if host.profile.is_none() {
            let Some(prefs) = SettingsPrefs::global(cx) else {
                return;
            };
            let profile = muxus_store::prefs::state::LocalShellProfileConfig {
                id: muxus_local::profile::new_local_shell_profile_id(),
                ..local_enter_profile(&name, &target, host.wsl.as_deref())
            };
            prefs.update(cx, |prefs, cx| {
                prefs.update(cx, |state| state.local_shell_profiles.push(profile))
            });
            show_toast(
                Status::Success,
                format!("{name} was added to the local terminals."),
                cx,
            );
            return;
        }
        let draft = {
            let hub = self.hub.read(cx);
            let directory = HostDirectory {
                ssh_hosts: hub.ssh_hosts(),
                saved_profiles: hub.saved_profiles(),
            };
            enter_host_draft(&host, directory, &name, &target, new_host_storage(cx))
        };
        match draft {
            Some(draft) => cx.emit(EnvironmentsPanelEvent::EditHost(Box::new(draft))),
            None => show_toast(
                Status::Warning,
                format!(
                    "{} is not a saved host, so {name} cannot be added.",
                    host.label
                ),
                cx,
            ),
        }
    }

    fn show_topology(
        &mut self,
        host: EnvironmentHost,
        lab: ContainerlabLab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let source = self.source_task(&host, cx);
        let backend = self.hub.read(cx).backend().clone();
        let dialog = cx.new(|cx| TopologyDialog::new(host, lab, source, backend, window, cx));
        let subscription = cx.subscribe_in(
            &dialog,
            window,
            |this, _, event: &TopologyEvent, window, cx| match event {
                TopologyEvent::Close => {
                    this.topology = None;
                    cx.notify();
                }
                TopologyEvent::Open(entry) => {
                    this.topology = None;
                    this.run(PanelAction::Open((**entry).clone()), window, cx);
                }
                TopologyEvent::Window(request) => this.show_topology_window(request, window, cx),
            },
        );
        self.topology = Some((dialog, subscription));
    }

    /// The topology in the containerlab viewer's window, shown where the dialog is: the
    /// dialog closes once the window shows (or at once, when the lab's window was already
    /// open); should the window not come up, the dialog draws the topology natively.
    fn show_topology_window(
        &mut self,
        request: &TopologyWindowRequest,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some((dialog, _)) = &self.topology else {
            return;
        };
        let dialog = dialog.clone();
        let (host, lab) = {
            let dialog = dialog.read(cx);
            (dialog.host().clone(), dialog.lab().clone())
        };
        let panel = cx.entity().downgrade();
        // "SSH as admin" or "Open shell" in the window (openContainerlabNode).
        let open_node = move |name: String, cx: &mut App| {
            let Some(node) = lab.nodes.iter().find(|node| node.name == name) else {
                return;
            };
            let entry = containerlab_node_entry(&host, &lab, node);
            let _ = panel.update(cx, |_, cx| {
                cx.emit(EnvironmentsPanelEvent::Open(Box::new(entry)));
            });
        };
        let panel = cx.entity().downgrade();
        let waiting = dialog.downgrade();
        let on_shown = move |shown: bool, cx: &mut App| {
            let _ = panel.update(cx, |this, cx| {
                // Only the dialog that asked, should another have replaced it meanwhile.
                if !this
                    .topology
                    .as_ref()
                    .is_some_and(|(dialog, _)| dialog.entity_id() == waiting.entity_id())
                {
                    return;
                }
                if shown {
                    this.topology = None;
                } else if let Some(dialog) = waiting.upgrade() {
                    dialog.update(cx, |dialog, cx| dialog.stop_handover(cx));
                }
                cx.notify();
            });
        };
        let request = TopologyWindowRequest {
            placement: Some(viewer::dialog_placement(window)),
            ..request.clone()
        };
        match viewer::open(&request, open_node, on_shown, cx) {
            // The dialog waits for the new window to show.
            Some(Ok(WebWindowResult::Opened)) => {}
            Some(Ok(WebWindowResult::Focused)) => {
                self.topology = None;
                cx.notify();
            }
            Some(Err(error)) => {
                show_toast(Status::Error, error, cx);
                dialog.update(cx, |dialog, cx| dialog.stop_handover(cx));
            }
            Some(Ok(WebWindowResult::Invalid)) | None => {
                dialog.update(cx, |dialog, cx| dialog.stop_handover(cx));
            }
        }
    }

    fn panel_width(&self, window: &Window, cx: &App) -> f32 {
        let container = muxus_ui::zoom::unzoom(window.viewport_size().width);
        if self.full {
            // Filling the window, the column takes what the sidebar and a usable workspace leave.
            return (container - WIDENED_RESERVE)
                .min(container * 0.75)
                .max(MIN_ENVIRONMENTS_PANEL_WIDTH as f32);
        }
        if let Some(drag) = &self.drag {
            return drag.width;
        }
        let stored = SettingsPrefs::global(cx)
            .map(|prefs| prefs.read(cx).prefs().environments_panel_width)
            .unwrap_or(DEFAULT_ENVIRONMENTS_PANEL_WIDTH);
        clamp_environments_panel_width(stored, container as f64) as f32
    }

    fn sidebar_on_right(cx: &App) -> bool {
        SettingsPrefs::global(cx)
            .is_some_and(|prefs| prefs.read(cx).prefs().sidebar_position == SidebarPosition::Right)
    }

    /// The edge grip: the panel sits between the sidebar and the panes and grows toward the
    /// panes (`PanelResizeHandle`).
    fn render_grip(
        &self,
        width: f32,
        on_right: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let group: SharedString = "environments-resize".into();
        let dragging = self.drag.is_some();
        let line = div()
            .absolute()
            .top_0()
            .bottom_0()
            .left(px(2.5))
            .w(px(3.))
            .bg(theme.palette.primary.main);
        let grip = div()
            .id("environments-resize")
            .group(group.clone())
            .absolute()
            .top_0()
            .bottom_0()
            .w(px(8.))
            .cursor(CursorStyle::ResizeLeftRight)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    if event.click_count == 2 {
                        let default = DEFAULT_ENVIRONMENTS_PANEL_WIDTH;
                        if let Some(prefs) = SettingsPrefs::global(cx) {
                            prefs.update(cx, |prefs, cx| {
                                prefs.update(cx, |state| state.environments_panel_width = default)
                            });
                        }
                    } else {
                        this.drag = Some(WidthDrag {
                            start_x: muxus_ui::zoom::unzoom(event.position.x),
                            start_width: width,
                            width,
                        });
                    }
                    cx.notify();
                }),
            )
            .child(if dragging {
                line
            } else {
                line.invisible().group_hover(group, |s| s.visible())
            });
        if on_right {
            grip.left(px(-4.)).into_any_element()
        } else {
            grip.right(px(-4.)).into_any_element()
        }
    }

    /// While resizing, follow the pointer anywhere in the window.
    fn render_drag_tracker(&self, on_right: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.drag.as_ref()?;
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
                            let container = muxus_ui::zoom::unzoom(window.viewport_size().width);
                            if let Some(drag) = &mut this.drag {
                                let delta = muxus_ui::zoom::unzoom(event.position.x) - drag.start_x;
                                let direction = if on_right { -1. } else { 1. };
                                drag.width = clamp_environments_panel_width(
                                    (drag.start_width + delta * direction) as f64,
                                    container as f64,
                                ) as f32;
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
                            if let Some(drag) = this.drag.take() {
                                let width = f64::from(drag.width);
                                if let Some(prefs) = SettingsPrefs::global(cx) {
                                    prefs.update(cx, |prefs, cx| {
                                        prefs.update(cx, |state| {
                                            state.environments_panel_width = width
                                        })
                                    });
                                }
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

    fn render_menu(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = theme.palette;
        let open = self.menu.as_ref()?;
        let entity = cx.entity().downgrade();
        let mut content = menu::paper(theme);
        if let Some(min_width) = open.min_width {
            content = content.min_w(px(min_width));
        }
        for (index, entry) in open.entries.iter().enumerate() {
            let mut item = MenuItem::new(
                SharedString::from(format!("environment-menu-{index}")),
                entry.label.clone(),
            )
            .dense()
            .selected(entry.checked)
            .disabled(entry.disabled);
            if let Some(name) = entry.icon {
                item = item.icon(name).icon_color(p.text.secondary);
            }
            if entry.tick {
                item = item.trailing(icon("Check", 16., p.primary.main));
            } else if let Some(detail) = &entry.detail {
                item = item.trailing(
                    label(detail.clone())
                        .size(11.)
                        .line_height(16.5)
                        .color(p.text.secondary),
                );
            }
            if entry.destructive {
                item = item.destructive();
            }
            let (entity, action) = (entity.clone(), entry.action.clone());
            content = content.child(item.on_click(move |_, window, cx| {
                let action = action.clone();
                let _ = entity.update(cx, |this, cx| this.run(action, window, cx));
            }));
            if entry.divider && index + 1 < open.entries.len() {
                content = content.child(menu_divider(theme));
            }
        }
        let dismiss = entity;
        Some(
            menu::popup(
                open.position,
                move |_, cx| {
                    let _ = dismiss.update(cx, |this, cx| {
                        this.menu = None;
                        cx.notify();
                    });
                },
                content,
            )
            .into_any_element(),
        )
    }

    /// What the place that holds the view calls it: "Workloads", and as a pane of one host
    /// "Workloads · web-01".
    pub fn title(&self, cx: &App) -> String {
        let host = self
            .placement
            .fixed_host_key()
            .and_then(|key| self.hub.read(cx).entry(key))
            .map(|entry| entry.host.label.clone());
        match host {
            Some(label) => format!("{ENVIRONMENTS_PANEL_LABEL} · {label}"),
            None => ENVIRONMENTS_PANEL_LABEL.to_string(),
        }
    }

    /// The panel's actions: how it groups, read again, fill the window. A pane's heading
    /// shows them in the place of the title row the panel leaves out there.
    pub fn header_actions(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = *cx.theme();
        let view = self.view(cx);
        self.render_actions(&view, &theme, cx)
    }

    fn render_actions(
        &self,
        view: &PanelView,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut actions = Vec::new();
        if self.placement.fixed_host_key().is_none() {
            actions.push(self.grouping_menu(view.by_tool, theme, cx));
        }
        let refresh: Vec<EnvironmentHost> = view
            .visible_hosts()
            .into_iter()
            .map(|entry| entry.host.clone())
            .collect();
        let hub = self.hub.clone();
        // A pane's heading has icons of 15 px, a title row of 18 (`PaneHeading`,
        // `PanelHeader`).
        let size = if self.actions_in_heading { 15. } else { 18. };
        actions.push(
            IconButton::new("environments-refresh", "RefreshOutlined")
                .icon_size(size)
                .padding(5.)
                .tooltip(match (&view.selected_host, view.selected_tool) {
                    (Some(key), _) => format!(
                        "Read {} again",
                        view.host(key)
                            .map(|entry| entry.host.label.as_str())
                            .unwrap_or_default()
                    ),
                    (None, Some(_)) => "Read hosts with this tool again".into(),
                    (None, None) => "Read every host again".to_string(),
                })
                .on_click(move |_, _, cx| {
                    let hosts = refresh.clone();
                    hub.update(cx, |hub, cx| {
                        for host in hosts {
                            hub.refresh_host(host, cx);
                        }
                    });
                })
                .into_any_element(),
        );
        if !matches!(self.placement, PanelPlacement::Pane { .. }) {
            let full = self.full;
            actions.push(
                IconButton::new(
                    "environments-fill",
                    if full {
                        "CloseFullscreen"
                    } else {
                        "OpenInFull"
                    },
                )
                .icon_size(18.)
                .padding(5.)
                .tooltip(if full {
                    "Back to the sidebar (Esc)"
                } else {
                    "Fill the window"
                })
                .on_click(cx.listener(move |this, _, _, cx| this.fill(!full, cx)))
                .into_any_element(),
            );
        }
        actions
    }

    /// The title row a sidebar panel opens with (`PanelHeader`): as tall as a pane's tab
    /// strip and ending on the same hairline.
    fn render_header(&self, view: &PanelView, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let p = theme.palette;
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(2.))
            .h(px(layout::TAB_STRIP_HEIGHT))
            .pl(px(12.))
            .pr(px(6.))
            .border_b_1()
            .border_color(p.divider)
            .child(div().flex().flex_none().mr(px(6.)).child(icon(
                "ViewInArOutlined",
                18.,
                p.primary.main,
            )))
            .child(
                div().flex_1().min_w_0().child(
                    label(ENVIRONMENTS_PANEL_LABEL)
                        .variant(theme.typography.subtitle2)
                        .color(p.text.primary),
                ),
            )
            .children(self.render_actions(view, theme, cx))
            .into_any_element()
    }

    /// The search box (`TextField` with its adornments).
    fn render_search(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let p = theme.palette;
        let mut field = div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(8.))
            .h(px(30.))
            .pl(px(13.))
            .pr(px(8.))
            .border_1()
            .border_color(p.divider)
            .rounded(px(theme.radius))
            .child(icon("Search", 16., p.text.secondary))
            .child(input_base(&self.filter_input, 13., false, cx));
        if self.searching() {
            let input = self.filter_input.clone();
            field = field.child(
                IconButton::new("environments-search-clear", "Clear")
                    .icon_size(15.)
                    .padding(4.)
                    .tooltip("Clear search")
                    .on_click(move |_, window, cx| {
                        input.update(cx, |state, cx| state.set_value("", window, cx));
                    }),
            );
        }
        field.into_any_element()
    }

    /// The host picker and the search, under the tool tabs when the view is by tool.
    fn render_navigation(
        &mut self,
        view: &PanelView,
        width: PanelWidth,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let roomy = width.roomy();
        let mut controls = div()
            .flex()
            .flex_none()
            .px(px(12.))
            .py(px(10.))
            .gap(px(if roomy { 16. } else { 8. }));
        controls = if roomy {
            controls.items_center()
        } else {
            controls.flex_col()
        };
        if !view.by_tool && self.placement.fixed_host_key().is_none() && !view.hosts.is_empty() {
            let selected = view.selected_host.as_deref().and_then(|key| view.host(key));
            let mut picker = div().flex().items_center().gap(px(4.));
            if roomy {
                picker = picker.w(relative(0.32)).flex_none();
            }
            picker = picker.child(self.host_picker(&view.hosts, selected, theme, cx));
            if let Some(selected) = selected.filter(|entry| entry.host.key != LOCAL_ENVIRONMENT_KEY)
                && let Some(menu) = self.line_menu(
                    "env-picked-host-menu",
                    format!("More actions for {}", selected.host.label),
                    vec![MenuEntry::new(
                        "Remove from this list",
                        PanelAction::Forget(selected.host.key.clone()),
                    )],
                    cx,
                )
            {
                picker = picker.child(menu);
            }
            controls = controls.child(picker);
        }
        controls = controls.child(self.render_search(theme, cx));
        let beside = view.show_tools && width.tabs_beside_search();
        let mut navigation = div().flex().flex_none();
        navigation = if beside {
            controls = controls.w(relative(0.28)).max_w(px(400.)).py(px(4.));
            navigation
                .items_center()
                .mb(px(4.))
                .border_b_1()
                .border_color(theme.palette.divider)
        } else {
            navigation.flex_col()
        };
        if view.show_tools {
            navigation = navigation.child(self.tool_tabs(
                &view.tools,
                view.tool_view,
                width,
                theme,
                window,
                cx,
            ));
        }
        navigation.child(controls).into_any_element()
    }

    /// One host and what it runs, or what it runs of one tool (`HostCard`). The second value
    /// says whether anything under the host's own line was drawn.
    #[allow(clippy::too_many_arguments)]
    fn render_host(
        &mut self,
        entry: &HostEnvironmentsEntry,
        tool: Option<WorkloadTool>,
        show_host: bool,
        depth: usize,
        width: PanelWidth,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Vec<AnyElement>, bool) {
        let p = theme.palette;
        let host = &entry.host;
        let key = format!("host:{}", host.key);
        let idle_key = format!("{key}/idle");
        let open = !show_host || self.is_open(&key, true);
        let local = host.key == LOCAL_ENVIRONMENT_KEY;
        let searching = self.searching();
        let mut idle: Vec<&HostEnvironment> = Vec::new();
        let mut visible: Vec<&HostEnvironment> = Vec::new();
        for environment in &entry.environments {
            let kind = workload_tool(environment);
            if tool.is_some_and(|tool| tool != WorkloadTool::Kind(kind)) {
                continue;
            }
            if tool.is_none() && !searching && idle_tool(environment) {
                idle.push(environment);
            } else {
                visible.push(environment);
            }
        }
        let section = Section {
            entry,
            by_tool: tool.is_some(),
            depth,
            width,
            theme,
        };
        let mut lines: Vec<AnyElement> = Vec::new();
        if open {
            for problem in entry.problems.iter().filter(|problem| {
                tool.is_none_or(|tool| {
                    tool == WorkloadTool::Kind(EnvironmentKind::provider(problem.provider))
                })
            }) {
                let color = theme.status_text_color(Status::Warning);
                let named = if tool.is_some() {
                    host.label.as_str()
                } else {
                    EnvironmentKind::provider(problem.provider).label()
                };
                lines.push(
                    div()
                        .flex()
                        .items_start()
                        .gap(px(6.))
                        .px(px(8.))
                        .py(px(6.))
                        .child(div().flex_none().mt(px(1.)).child(icon(
                            "WarningAmberOutlined",
                            15.,
                            color,
                        )))
                        .child(
                            div().flex_1().min_w_0().child(
                                paragraph(format!("{named}: {}", problem.message))
                                    .size(12.)
                                    .line_height(18.)
                                    .color(color),
                            ),
                        )
                        .into_any_element(),
                );
            }
            let named = |message: &str| match tool {
                Some(_) => format!("{} · {message}", host.label),
                None => message.to_string(),
            };
            match entry.status {
                EnvironmentStatus::Offline => {
                    lines.push(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .px(px(8.))
                            .py(px(4.))
                            .child(
                                div().flex_1().min_w_0().child(
                                    paragraph(named(
                                        entry.message.as_deref().unwrap_or("Not connected."),
                                    ))
                                    .variant(theme.typography.caption)
                                    .color(p.text.secondary),
                                ),
                            )
                            .child(
                                Button::new(
                                    SharedString::from(format!(
                                        "env-connect-{}-{}",
                                        tool.map(WorkloadTool::id).unwrap_or("host"),
                                        host.key
                                    )),
                                    "Connect",
                                )
                                .color(ButtonColor::Primary)
                                .on_click(self.on(PanelAction::Refresh(host.clone()), cx)),
                            )
                            .into_any_element(),
                    );
                }
                EnvironmentStatus::Error | EnvironmentStatus::Unsupported => {
                    let color = if entry.status == EnvironmentStatus::Error {
                        theme.status_text_color(Status::Error)
                    } else {
                        p.text.secondary
                    };
                    lines.push(note_line(
                        0,
                        named(entry.message.as_deref().unwrap_or_default()),
                        color,
                    ));
                }
                EnvironmentStatus::Ready if tool.is_none() && entry.environments.is_empty() => {
                    lines.push(note_line(
                        0,
                        format!(
                            "No workload tools found{}.",
                            if local { " on this computer" } else { "" }
                        ),
                        p.text.secondary,
                    ));
                }
                _ => {}
            }
            for environment in visible {
                lines.extend(self.workload_section(&section, environment, window, cx));
            }
            if tool.is_none_or(|tool| tool == WorkloadTool::Ports) && has_ports(entry) {
                lines.extend(self.ports_section(&section, window, cx));
            }
            if !idle.is_empty() {
                let idle_open = self.is_open(&idle_key, false);
                let mut logos = div().flex().items_center().gap(px(8.));
                for environment in &idle {
                    logos = logos.child(environment_logo(
                        workload_tool(environment),
                        16.,
                        window,
                        cx,
                    ));
                }
                let spec = LineSpec::new(idle_key.clone(), depth, "Idle tools")
                    .open(idle_open)
                    .status(logos);
                let click = self.line_click(Some((idle_key, false)), None, cx);
                lines.push(tree_line(spec, width, theme, click));
                if idle_open {
                    let deeper = Section {
                        depth: depth + 1,
                        ..section
                    };
                    for environment in idle {
                        lines.extend(self.workload_section(&deeper, environment, window, cx));
                    }
                }
            }
        }
        let filled = !lines.is_empty();
        if !show_host {
            return (lines, filled);
        }
        // A host heading left on its own when every section filtered itself out is hidden.
        if open && searching && !filled {
            return (Vec::new(), false);
        }
        let mut spec = LineSpec::new(key.clone(), 0, host.label.clone())
            .icon(self.host_icon(Some(host), theme, cx))
            .open(open)
            .maybe_status(Some(self.host_status(entry, theme)))
            .action(self.line_action(
                format!("env-refresh-{}", host.key),
                format!("Read {} again", host.label),
                "RefreshOutlined",
                PanelAction::Refresh(host.clone()),
                false,
                cx,
            ));
        spec.emphasis = true;
        spec.host_heading = true;
        if !local {
            spec = self.with_menu(
                spec,
                format!("env-host-menu-{}", host.key),
                format!("More actions for {}", host.label),
                vec![MenuEntry::new(
                    "Remove from this list",
                    PanelAction::Forget(host.key.clone()),
                )],
                cx,
            );
        }
        let click = self.line_click(Some((key, true)), None, cx);
        let mut card = vec![tree_line(spec, width, theme, click)];
        card.extend(lines);
        (card, filled)
    }

    /// The section of one tool a host has (`WorkloadSection`).
    fn workload_section(
        &mut self,
        section: &Section,
        environment: &HostEnvironment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        match environment {
            HostEnvironment::Containers(runtime) => {
                self.containers_section(section, runtime, window, cx)
            }
            HostEnvironment::Containerlab(labs) => {
                self.containerlab_section(section, labs, window, cx)
            }
            HostEnvironment::Kubernetes(kube) => self.kubernetes_section(section, kube, window, cx),
            HostEnvironment::Proxmox(pve) => self.proxmox_section(section, pve, window, cx),
            HostEnvironment::Libvirt(libvirt) => self.libvirt_section(section, libvirt, window, cx),
            HostEnvironment::Rex(_) | HostEnvironment::Tmux(_) => {
                self.kept_sessions_section(section, environment, window, cx)
            }
        }
    }

    /// What the panel shows now: the hosts, and the host or tool it is on.
    fn view(&self, cx: &App) -> PanelView {
        let scope_key = self.scope_key(cx);
        let fixed = self.placement.fixed_host_key().map(str::to_string);
        let entries: Vec<HostEnvironmentsEntry> =
            self.hub.read(cx).store().entries().cloned().collect();
        let hosts: Vec<HostEnvironmentsEntry> = match &fixed {
            Some(key) => entries
                .into_iter()
                .filter(|entry| &entry.host.key == key)
                .collect(),
            None => entries
                .into_iter()
                // Hosts found on connect that run nothing listable stay out of the overview.
                .filter(|entry| {
                    entry.host.key == LOCAL_ENVIRONMENT_KEY
                        || Some(&entry.host.key) == scope_key.as_ref()
                        || !entry.automatic
                        || !entry.problems.is_empty()
                        || !listable_environments(&entry.environments).is_empty()
                })
                .collect(),
        };
        let grouping = SettingsPrefs::global(cx)
            .map(|prefs| prefs.read(cx).prefs().workload_grouping)
            .unwrap_or(WorkloadGrouping::Host);
        // A host badge always opens its host. A pane stays bound to its session.
        let by_tool = scope_key.is_none() && grouping == WorkloadGrouping::Tool;
        let tools = workload_tools(&hosts);
        let show_tools = by_tool && !tools.is_empty();
        let tool_view = workload_tool_view(&tools, &hosts, self.picked_tool);
        let selected_tool = match tool_view {
            ToolView::Tool(tool) if show_tools => Some(tool),
            _ => None,
        };
        let all_tools = show_tools && tool_view == ToolView::All;
        let selected_host =
            if by_tool || (scope_key.is_none() && self.picked_host == PickedHost::All) {
                None
            } else {
                let wanted = scope_key.clone().or(match &self.picked_host {
                    PickedHost::Host(key) => Some(key.clone()),
                    _ => None,
                });
                workload_host(&hosts, wanted.as_deref()).map(|entry| entry.host.key.clone())
            };
        PanelView {
            hosts,
            by_tool,
            tools,
            show_tools,
            tool_view,
            selected_tool,
            all_tools,
            selected_host,
        }
    }
}

/// What the sidebar's panel is called (`ENVIRONMENTS_PANEL_LABEL`).
pub const ENVIRONMENTS_PANEL_LABEL: &str = "Workloads";

/// The hosts the panel lists and the host or tool it is on (the derived state of
/// `EnvironmentsPanel`).
struct PanelView {
    hosts: Vec<HostEnvironmentsEntry>,
    by_tool: bool,
    tools: Vec<WorkloadTool>,
    show_tools: bool,
    tool_view: ToolView,
    selected_tool: Option<WorkloadTool>,
    all_tools: bool,
    /// By host: the key of the one host shown; `None` shows all of them under their headings.
    selected_host: Option<String>,
}

impl PanelView {
    fn host(&self, key: &str) -> Option<&HostEnvironmentsEntry> {
        self.hosts.iter().find(|entry| entry.host.key == key)
    }

    /// Whether each host has a heading of its own (`showHost`).
    fn show_host(&self) -> bool {
        !self.show_tools && self.selected_host.is_none()
    }

    fn visible_hosts(&self) -> Vec<&HostEnvironmentsEntry> {
        match (self.selected_tool, &self.selected_host) {
            (Some(tool), _) => hosts_for_tool(&self.hosts, tool),
            (None, Some(key)) => self.host(key).into_iter().collect(),
            (None, None) => self.hosts.iter().collect(),
        }
    }
}

/// Where new SSH hosts are saved by default (Settings → Behavior).
fn new_host_storage(cx: &App) -> muxus_store::prefs::state::NewSshHostStorage {
    SettingsPrefs::global(cx)
        .map(|prefs| prefs.read(cx).prefs().new_ssh_host_storage)
        .unwrap_or(muxus_store::prefs::state::NewSshHostStorage::Openssh)
}

impl Render for EnvironmentsPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let view = self.view(cx);
        let column = self.placement == PanelPlacement::Column;
        let on_right = Self::sidebar_on_right(cx);
        let column_width = column.then(|| self.panel_width(window, cx));
        // The column knows its width; elsewhere the place that holds the view gives it one,
        // measured as it was laid out last. Unmeasured, it is taken for the sidebar's.
        let width = PanelWidth::of(match column_width {
            Some(width) => width,
            None => muxus_ui::zoom::unzoom(px(self.width_probe.get())),
        });
        self.watches_forwards = false;

        // The search says what it looks through.
        let placeholder = view
            .selected_tool
            .map(tool_search)
            .unwrap_or("Search workloads");
        if placeholder != self.placeholder {
            self.placeholder = placeholder;
            self.filter_input.update(cx, |state, cx| {
                state.set_placeholder(placeholder, window, cx)
            });
        }

        // Only the column draws its title row: the sidebar and a pane draw it for the view.
        let header = column.then(|| self.render_header(&view, &theme, cx));
        let navigation = self.render_navigation(&view, width, &theme, window, cx);
        let show_host = view.show_host();
        let nested = show_host || view.all_tools;
        let depth = usize::from(nested);
        // A block, not a column: its lines keep their height when the list is longer than
        // the panel, and the list scrolls.
        let mut tree = div()
            .id("environments-tree")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(12.))
            .pb(px(16.));
        if view.hosts.is_empty() {
            tree = tree.child(
                div().px(px(12.)).py(px(16.)).child(
                    paragraph(
                        "Nothing found yet. Hosts appear here once Muxus connects to them and finds Docker, Podman, Containerlab, Kubernetes, Proxmox, libvirt or Rex. To look at a host now, right-click it in the sidebar and choose Workloads.",
                    )
                    .variant(theme.typography.body2)
                    .color(p.text.secondary),
                ),
            );
        }
        let mut matched = false;
        if view.all_tools {
            for tool in view.tools.clone() {
                let group = hosts_for_tool(&view.hosts, tool);
                let key = format!("tool:{}", tool.id());
                let open = self.is_open(&key, false);
                let mut lines = Vec::new();
                if open {
                    for entry in &group {
                        let (card, filled) = self.render_host(
                            entry,
                            Some(tool),
                            false,
                            depth,
                            width,
                            &theme,
                            window,
                            cx,
                        );
                        matched |= filled;
                        lines.extend(card);
                    }
                    // An opened group that a search leaves empty is hidden.
                    if lines.is_empty() {
                        continue;
                    }
                }
                tree = tree
                    .child(self.tool_group(
                        tool,
                        group.len(),
                        &key,
                        open,
                        width,
                        &theme,
                        window,
                        cx,
                    ))
                    .children(lines);
            }
        } else {
            let visible: Vec<HostEnvironmentsEntry> =
                view.visible_hosts().into_iter().cloned().collect();
            for entry in &visible {
                let (card, filled) = self.render_host(
                    entry,
                    view.selected_tool,
                    show_host,
                    depth,
                    width,
                    &theme,
                    window,
                    cx,
                );
                matched |= filled;
                tree = tree.children(card);
            }
        }
        if self.searching() && !view.hosts.is_empty() && !matched {
            tree = tree.child(
                div().p(px(12.)).child(
                    paragraph("No matching workloads.")
                        .variant(theme.typography.body2)
                        .color(p.text.secondary),
                ),
            );
        }
        let menu = self.render_menu(&theme, cx);
        let dialogs = self
            .dialogs
            .render(|this: &mut Self| &mut this.dialogs, window, cx);
        let grip = (column && !self.full)
            .then(|| self.render_grip(column_width.unwrap_or_default(), on_right, &theme, cx));
        let tracker = self.render_drag_tracker(on_right, cx);
        let probe = self.width_probe.clone();
        let entity = cx.entity().downgrade();
        let measure = canvas(
            move |bounds, _, cx| {
                let measured = f32::from(bounds.size.width);
                let before = probe.replace(measured);
                // A line lays its parts out by the panel's width: draw again where that changed.
                let bucket = |width: f32| PanelWidth::of(muxus_ui::zoom::unzoom(px(width)));
                if bucket(before) != bucket(measured) {
                    let entity = entity.clone();
                    cx.defer(move |cx| {
                        let _ = entity.update(cx, |_, cx| cx.notify());
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        let mut panel = div()
            .id("environments-panel")
            .relative()
            .flex()
            .flex_col()
            .min_w_0()
            .min_h_0()
            .bg(p.sidebar_sheet)
            .font_family(fonts::UI)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key != "escape" {
                    return;
                }
                if this.searching() {
                    cx.stop_propagation();
                    this.filter_input
                        .update(cx, |state, cx| state.set_value("", window, cx));
                } else if this.full {
                    cx.stop_propagation();
                    this.fill(false, cx);
                }
            }));
        panel = match column_width {
            // On its own between the sidebar and the panes, it draws its own edges.
            Some(width) => panel
                .w(px(width))
                .min_w(px(MIN_ENVIRONMENTS_PANEL_WIDTH as f32))
                .flex_none()
                .h_full()
                .border_l_1()
                .border_r_1()
                .border_color(p.divider),
            None => panel.flex_1().size_full(),
        };
        panel
            .child(measure)
            .children(header)
            .child(navigation)
            .child(tree)
            .children(grip)
            .children(tracker)
            .children(menu)
            .children(
                self.topology
                    .as_ref()
                    .map(|(dialog, _)| dialog.clone().into_any_element()),
            )
            .children(dialogs)
    }
}

/// Create the view for a window's hub: in the sidebar's panel, in a tool pane of one host,
/// or as a column of its own. The place that holds it subscribes to its
/// [`EnvironmentsPanelEvent`]s.
pub fn workloads_view(
    hub: Entity<EnvironmentsHub>,
    placement: PanelPlacement,
    window: &mut Window,
    cx: &mut App,
) -> Entity<EnvironmentsPanel> {
    cx.new(|cx| EnvironmentsPanel::new(hub, placement, window, cx))
}

/// The column the window shows between its sidebar and its panes.
pub fn environments_panel(
    hub: Entity<EnvironmentsHub>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<EnvironmentsPanel> {
    workloads_view(hub, PanelPlacement::Column, window, cx)
}
