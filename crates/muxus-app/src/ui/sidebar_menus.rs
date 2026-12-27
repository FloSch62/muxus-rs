//! The sidebar's context menus as of v0.18.0: `components/sidebar/{HostContextMenu,
//! FolderContextMenu, PanelContextMenu, AddMenu, LocalShellContextMenu}.tsx`, row for
//! row. A menu is built as rows of data first ([`MenuRow`]): what each says, how it looks
//! and what a click does, so that a menu can be read without drawing it. One renderer
//! draws them all. What opens a dialog or writes to the store goes to the window as
//! [`SidebarEvent::Action`].

use std::sync::Arc;

use muxus_app::features::environments::model::{
    LOCAL_ENVIRONMENT_KEY, environment_host_for_managed,
};
use muxus_app::features::host_editor::logic::management_prefill::management_host_prefill;
use muxus_app::features::host_editor::view::NewHost;
use muxus_app::features::hosts_tab::HostsTab;
use muxus_app::features::hosts_tab::model::{NewOnHost, new_on_host_found};
use muxus_app::features::rex::actions::can_rename_rex_terminal;
use muxus_app::features::rex::save_host::typed_target;
use muxus_app::features::settings::SettingsPrefs;
use muxus_app::features::shared_sessions::store::{is_reading, link_for_folder};
use muxus_app::features::tmux::names::server_name;
use muxus_app::features::tmux::records::{
    TmuxHostRecord, kept_servers_label, record_has_server, record_listed, session_servers_of,
    startable_servers_of,
};
use muxus_app::hosts::ManagedHost;
use muxus_app::hosts::managed::{
    in_list_order, managed_host_copy_command, managed_host_display_name, managed_host_supports_sftp,
};
use muxus_app::hosts::session_row_actions::{can_move_session_row, move_session_row};
use muxus_app::hosts::sidebar_sessions::{
    HostSessionRow, KeptLink, KeptLinkReason, KeptLinkState, KeptListing, SessionNode, SessionStep,
    SidebarSessions,
};
use muxus_app::hosts::system_openssh::{
    SYSTEM_OPENSSH_UNAVAILABLE, SYSTEM_OPENSSH_WINDOWS_UNAVAILABLE,
    managed_host_uses_system_open_ssh,
};
use muxus_app::hosts::tree::{
    ContainerRef, TreeChild, all_containers, folder_hosts, folder_siblings, sibling_host_keys,
};
use muxus_app::state::tabs::TabStatus;
use muxus_core::api::{SavedHostProfile, WslDistribution};
use muxus_core::protocol::{SavedHostSessionProfile, WebProfile};
use muxus_core::tmux::SessionServer;
use muxus_core::web_pages::WebPageBrowsers;
use muxus_store::prefs::state::{LocalShellProfileConfig, NewTerminalKind};
use muxus_ui::gpui_kit::{
    AnyElement, App, ClickEvent, ClipboardItem, Context, Div, ElementId, Entity, IntoElement,
    ParentElement, Pixels, Point, SharedString, Stateful, Styled, Transformation, WeakEntity,
    Window, px, size,
};
use muxus_ui::icon::icon;
use muxus_ui::theme::Theme;
use muxus_ui::widgets::menu::{self, MenuItem, menu_divider};
use muxus_ui::widgets::{AnchorBounds, Submenu, bounds_probe};

use crate::ui::environments::EnvironmentsRequest;
use crate::ui::sidebar::{SessionSidebar, SidebarAction, SidebarEvent};
use crate::ui::sidebar_rows::row_action;

/// What the panel of what hosts run is called (`ENVIRONMENTS_PANEL_LABEL` of `panel-names.ts`).
const ENVIRONMENTS_PANEL_LABEL: &str = "Workloads";

/// The widest the menu of several hosts grows: one of its rows names a host (`maxWidth: 360`).
const SELECTION_MENU_MAX_WIDTH: f32 = 360.;

/// Which context menu is showing, and where.
#[derive(Clone, Debug)]
pub enum SidebarMenu {
    Host {
        host: ManagedHost,
        position: Point<Pixels>,
    },
    Folder {
        key: String,
        position: Point<Pixels>,
    },
    Panel {
        position: Point<Pixels>,
    },
    /// What the header's + adds (`AddMenu.tsx`).
    Add {
        position: Point<Pixels>,
    },
    /// Right-click on Local terminal, a saved shell profile or a WSL distribution.
    LocalShell {
        position: Point<Pixels>,
        /// `None` for the Local terminal row, which opens the default shell.
        profile: Option<LocalShellProfileConfig>,
        /// An installed WSL distribution listed automatically, not a saved profile.
        wsl: bool,
    },
    /// Right-click on a row beneath a host, or its options button: a session a server
    /// keeps, one of its terminals, or a tab (`SessionRowMenu.tsx`).
    Session {
        node: Arc<SessionNode>,
        position: Point<Pixels>,
    },
    /// The + of a row where new terminals are asked for: an ordinary one, or a session one
    /// of `servers` keeps (the menu of `NewOnHost.tsx`).
    NewOnHost {
        on: NewOn,
        servers: Vec<SessionServer>,
        position: Point<Pixels>,
    },
    /// Right-click on a host with kept sessions that is no host of the sidebar, or its
    /// options button; `key` is its row's (`RexHostMenu` of `SessionRowMenu.tsx`).
    KeptHost {
        key: String,
        position: Point<Pixels>,
    },
}

/// Where the + of a row opens one more terminal.
#[derive(Clone, Debug)]
pub enum NewOn {
    /// This computer.
    Local,
    /// A host of the list.
    Host(ManagedHost),
    /// A host that was typed and is listed for what it keeps running; `key` is its row's.
    Typed { key: String, target: String },
}

impl NewOn {
    /// The key the host's sessions are kept under.
    pub(crate) fn key(&self) -> String {
        match self {
            NewOn::Local => LOCAL_ENVIRONMENT_KEY.to_string(),
            NewOn::Host(host) => host.key(),
            NewOn::Typed { key, .. } => key.clone(),
        }
    }

    /// What an ordinary tab there is called: a session, or a terminal on this computer.
    pub(crate) fn plain_label(&self) -> &'static str {
        match self {
            NewOn::Local => "New terminal",
            // A distribution is entered by a shell of this computer.
            NewOn::Host(host) if host.wsl_entry().is_some() => "New terminal",
            NewOn::Host(_) | NewOn::Typed { .. } => "New session",
        }
    }
}

impl SidebarMenu {
    fn position(&self) -> Point<Pixels> {
        match self {
            SidebarMenu::Host { position, .. }
            | SidebarMenu::Folder { position, .. }
            | SidebarMenu::Panel { position }
            | SidebarMenu::Add { position }
            | SidebarMenu::LocalShell { position, .. }
            | SidebarMenu::Session { position, .. }
            | SidebarMenu::NewOnHost { position, .. }
            | SidebarMenu::KeptHost { position, .. } => *position,
        }
    }
}

/// What a host's menu asks of what keeps sessions on the host (`rex-sessions.ts`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeptAsk {
    /// "Connect in tmux session": a new terminal in a session of that server
    /// (`connectInRex`).
    Connect(SessionServer),
    /// "Look for Rex and tmux sessions": connect and read what the host keeps running
    /// (`addRexHost`).
    Look,
    /// "New tmux session…" (`askNewRexSession`).
    NewSession(SessionServer),
    /// "Stop connecting" (`cancelRexConnect`).
    StopConnecting,
    /// "Sign in for its tmux sessions…", "Try its tmux sessions again" and "Read its tmux
    /// sessions" (`connectRexHost`).
    Read,
    /// "Refresh its tmux sessions" (`refreshRex`).
    Refresh,
    /// "Monitor tmux in the background", on or off (`setRexMonitoring`).
    Monitor(bool),
    /// "Hide its tmux sessions", or "Show its tmux sessions" to put them back
    /// (`setHidden`).
    Hide(bool),
    /// "Start the Rex server" (`rexAct` with `start-server`).
    StartServer,
    /// "Disconnect from tmux": let go of the connection kept for reading its sessions
    /// (`disconnectRexHost`).
    Disconnect,
}

/// What the menu of a session a server keeps, or of one terminal of it, asks of the server
/// (`SessionRowMenu.tsx`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeptRowAsk {
    /// "New terminal" of a session (`newRexTerminal`).
    NewTerminal,
    /// "Rename…" of a session or of a terminal (`askRenameRexSession`,
    /// `askRenameRexTerminal`).
    Rename,
    /// "End session…" of a session, "Close terminal…" of a terminal (`askEndRexSession`,
    /// `askCloseRexTerminal`).
    End,
}

/// What a click on a row does.
#[derive(Clone, Debug)]
pub(crate) enum MenuCommand {
    /// Tell the window.
    Emit(SidebarEvent),
    /// Copy a host's connection command, and say that it was copied.
    Copy(String),
    /// Swap a folder with the sibling folder next to it.
    MoveFolder { key: String, delta: isize },
    /// Fold a folder and everything inside it.
    CollapseSubtree(String),
    /// Trade a kept session's place with the session listed above it or below it, where the
    /// menu was asked for.
    MoveSession { node: Arc<SessionNode>, up: bool },
}

/// A row that does something.
#[derive(Clone, Debug)]
pub(crate) struct MenuEntry {
    pub id: String,
    pub label: String,
    pub icon: Option<&'static str>,
    /// Drawn mirrored (`transform: scaleX(-1)`).
    pub mirrored: bool,
    /// The quiet line beneath the label (the `secondary` of `ListItemText`).
    pub detail: Option<&'static str>,
    pub disabled: bool,
    pub destructive: bool,
    pub command: MenuCommand,
}

impl MenuEntry {
    fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Disabled for a reason, which the row says beneath its label.
    fn unavailable(mut self, why: Option<&'static str>) -> Self {
        self.disabled = why.is_some();
        self.detail = why;
        self
    }

    fn detail(mut self, detail: &'static str) -> Self {
        self.detail = Some(detail);
        self
    }

    fn destructive(mut self) -> Self {
        self.destructive = true;
        self
    }

    fn mirrored(mut self, mirrored: bool) -> Self {
        self.mirrored = mirrored;
        self
    }
}

/// One row of a menu.
#[derive(Clone, Debug)]
pub(crate) enum MenuRow {
    Item(Box<MenuEntry>),
    Divider,
    /// A row that opens more rows beside it (`Submenu` of `NestedMenu.tsx`).
    Submenu {
        id: &'static str,
        label: &'static str,
        icon: &'static str,
        rows: Vec<MenuRow>,
    },
}

impl From<MenuEntry> for MenuRow {
    fn from(entry: MenuEntry) -> Self {
        MenuRow::Item(Box::new(entry))
    }
}

/// A row with an icon.
fn entry(
    id: impl Into<String>,
    label: impl Into<String>,
    icon: &'static str,
    command: MenuCommand,
) -> MenuEntry {
    MenuEntry {
        icon: Some(icon),
        ..plain_entry(id, label, command)
    }
}

/// A row of a menu whose rows have no icons.
fn plain_entry(id: impl Into<String>, label: impl Into<String>, command: MenuCommand) -> MenuEntry {
    MenuEntry {
        id: id.into(),
        label: label.into(),
        icon: None,
        mirrored: false,
        detail: None,
        disabled: false,
        destructive: false,
        command,
    }
}

/// The command that hands the window an action.
fn act(action: SidebarAction) -> MenuCommand {
    MenuCommand::Emit(SidebarEvent::Action(action))
}

/// "Close its tab", or how many there are to close.
fn close_tabs_label(count: usize) -> String {
    if count > 1 {
        format!("Close its {count} tabs")
    } else {
        "Close its tab".into()
    }
}

/// The saved page a host stands for: it is opened, not connected, and a browser can show
/// it too.
fn web_page(host: &ManagedHost) -> Option<&WebProfile> {
    match host {
        ManagedHost::Profile(entry) => match &entry.profile {
            SavedHostSessionProfile::Web(page) => Some(page),
            _ => None,
        },
        ManagedHost::Ssh(_) | ManagedHost::Wsl(_) => None,
    }
}

/// Whether a page can be handed to a browser of this computer, and what to call that
/// (`useWebBrowserOffer`): "Open in Chrome" for a browser that is known, "Open in browser"
/// otherwise, and nothing for a page behind a gateway while no browser that takes a proxy
/// for one profile was found.
fn web_browser_offer(page: &WebProfile, browsers: Option<&WebPageBrowsers>) -> Option<String> {
    muxus_app::features::web_hosts::offer::web_browser_offer(page, browsers, true)
        .map(|offer| offer.label)
}

/// What is known of what keeps sessions on a row's host: its record as last read, and how
/// current that is (`RexListing`; in `HostContextMenu.tsx` also the record of a host that
/// lists nothing).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct KeptFacts<'a> {
    pub record: Option<&'a TmuxHostRecord>,
    pub link: Option<&'a KeptLink>,
    /// A connection is kept open for reading its sessions (`rexConnectionKept`).
    pub connection_kept: bool,
}

impl KeptFacts<'_> {
    /// The record says a tmux that tabs cannot attach to: it is older than control mode.
    fn tmux_unsupported(&self) -> bool {
        self.record
            .and_then(|record| record.tmux.as_ref())
            .and_then(|tmux| tmux.unsupported.as_deref())
            .is_some_and(|why| !why.is_empty())
    }

    /// Its sessions were taken out of the sidebar by hand.
    fn hidden(&self) -> bool {
        self.record
            .is_some_and(|record| record.hidden == Some(true))
    }
}

/// What a host's menu reads (the stores and props of `HostMenu`).
#[derive(Clone, Copy, Debug)]
pub(crate) struct HostMenuInput<'a> {
    pub host: &'a ManagedHost,
    /// The saved hosts: the command to copy spells out the ones it jumps through.
    pub profiles: &'a [SavedHostProfile],
    pub can_move_up: bool,
    pub can_move_down: bool,
    /// The tabs of this window open to the host, which the menu closes together.
    pub open_tabs: &'a [String],
    pub kept: KeptFacts<'a>,
    /// A terminal of the window holds a connection to the host (`liveConnectionFor`).
    pub live_connection: bool,
    /// What new terminals are (`newTerminals` of the preferences).
    pub new_terminals: NewTerminalKind,
    /// Kept sessions are read over connections that stay up anyway (`rexStayConnected`).
    pub stay_connected: bool,
    /// This computer runs Windows.
    pub windows: bool,
    /// The browsers of this computer a web page can be handed to, as they were last found.
    pub browsers: Option<&'a WebPageBrowsers>,
}

/// The menu of one host (`HostMenu`).
///
/// A WSL distribution as a host (`host.kind === 'wsl'`) never opens this menu: it is
/// entered by a shell, and its menu is that shell's ([`local_shell_menu_rows`]).
pub(crate) fn host_menu_rows(input: &HostMenuInput<'_>) -> Vec<MenuRow> {
    let host = input.host;
    let key = host.key();
    let record = input.kept.record;
    let copy = managed_host_copy_command(host, input.profiles);
    // Offered where tmux has been found before: what a host runs is not known until it is
    // connected.
    let kept_host = environment_host_for_managed(host);
    // The servers found on it that a tab can be a session of. A tmux too old to attach to
    // is not one.
    let kept_servers: Vec<SessionServer> = [SessionServer::Rex, SessionServer::Tmux]
        .into_iter()
        .filter(|server| {
            record_has_server(record, *server)
                && !(*server == SessionServer::Tmux && input.kept.tmux_unsupported())
        })
        .collect();
    // Connecting starts a session Rex or tmux keeps here, as new terminals are set to: the
    // menu then names the way to an ordinary session, which nothing else does.
    let plain_ssh = match host {
        ManagedHost::Ssh(_) => true,
        ManagedHost::Profile(entry) => matches!(
            &entry.profile,
            SavedHostSessionProfile::Ssh(profile) if profile.environment.is_none()
        ),
        ManagedHost::Wsl(_) => false,
    };
    let connects_in = match input.new_terminals {
        NewTerminalKind::Rex => Some(SessionServer::Rex),
        NewTerminalKind::Tmux => Some(SessionServer::Tmux),
        NewTerminalKind::Normal | NewTerminalKind::Ask => None,
    }
    .filter(|server| session_servers_of(record).contains(server) && plain_ssh);

    let page = web_page(host);
    let browser_offer = page.and_then(|page| web_browser_offer(page, input.browsers));
    // A page set to open in the browser: that is what opening it does, and the tab is the
    // other way.
    let browser_first =
        page.is_some_and(|page| page.open_in_browser == Some(true)) && browser_offer.is_some();

    let system_host = managed_host_uses_system_open_ssh(host);
    let system_on_windows = system_host && input.windows;
    // These hosts are only read over a terminal's login; nothing can dial one just for this.
    let environments_unavailable = if system_on_windows {
        Some(SYSTEM_OPENSSH_WINDOWS_UNAVAILABLE)
    } else if system_host && kept_host.is_some() && !input.live_connection {
        Some("Connect a terminal to this host first")
    } else {
        None
    };
    let kept_ask = |ask: KeptAsk| {
        act(SidebarAction::KeptSessions {
            key: key.clone(),
            ask,
        })
    };

    // What few people need, out of the way of the rest. Only an SSH host has any of it.
    let mut tools: Vec<MenuRow> = Vec::new();
    if kept_host.is_some() {
        tools.push(
            entry(
                "host-environments",
                ENVIRONMENTS_PANEL_LABEL,
                "ViewInArOutlined",
                act(SidebarAction::Environments(EnvironmentsRequest::Show(
                    host.clone(),
                ))),
            )
            .unavailable(environments_unavailable)
            .into(),
        );
        tools.push(
            entry(
                "host-run-script",
                "Run script…",
                "TerminalOutlined",
                act(SidebarAction::RunScript {
                    hosts: vec![host.clone()],
                    what: "This host".into(),
                }),
            )
            .unavailable(system_host.then_some(SYSTEM_OPENSSH_UNAVAILABLE))
            .into(),
        );
        for server in &kept_servers {
            tools.push(
                entry(
                    format!("host-connect-in-{}", server.as_str()),
                    format!("Connect in {} session", server_name(*server)),
                    "RestoreOutlined",
                    kept_ask(KeptAsk::Connect(*server)),
                )
                .disabled(system_host)
                .detail(if system_host {
                    SYSTEM_OPENSSH_UNAVAILABLE
                } else {
                    "A shell that keeps running"
                })
                .into(),
            );
        }
        if record.is_none() && !system_host {
            // Connects, which asks what the login needs, and reads what the host keeps
            // running.
            tools.push(
                entry(
                    "host-look",
                    "Look for Rex and tmux sessions",
                    "RestoreOutlined",
                    kept_ask(KeptAsk::Look),
                )
                .into(),
            );
        }
        // A host that merely has tmux installed lists nothing: it gets the way in above, and
        // no more.
        if let Some(record) = record.filter(|record| record_listed(Some(*record)) && !system_host) {
            tools.extend(kept_host_rows(&KeptHostInput {
                key: &key,
                record,
                link: input.kept.link,
                remote: true,
                system_open_ssh: system_host,
                compact: true,
                stay_connected: input.stay_connected,
                connection_kept: input.kept.connection_kept,
            }));
        }
        // Its sessions were taken out of the sidebar: the menu puts them back.
        if input.kept.hidden() {
            tools.push(
                entry(
                    "host-show-kept",
                    format!("Show its {} sessions", kept_servers_label(record)),
                    "PushPinOutlined",
                    kept_ask(KeptAsk::Hide(false)),
                )
                .into(),
            );
        }
        tools.push(MenuRow::Divider);
        for (gnmi, id, label, glyph) in [
            (true, "host-gnmi", "gNMI", "SensorsOutlined"),
            (false, "host-netconf", "NETCONF", "AccountTreeOutlined"),
        ] {
            tools.push(
                entry(
                    id,
                    format!("Add {label} host for it…"),
                    glyph,
                    act(SidebarAction::NewHost(management_host_prefill(
                        host,
                        gnmi,
                        input.profiles,
                    ))),
                )
                .into(),
            );
        }
    }

    let mut rows: Vec<MenuRow> = Vec::new();
    rows.push(
        match (browser_first, browser_offer.clone()) {
            (true, Some(label)) => entry(
                "host-connect",
                label,
                "PublicOutlined",
                act(SidebarAction::OpenPage {
                    host: host.clone(),
                    in_browser: true,
                }),
            ),
            _ => entry(
                "host-connect",
                if page.is_some() { "Open" } else { "Connect" },
                "PlayArrowOutlined",
                MenuCommand::Emit(SidebarEvent::OpenHost {
                    host: host.clone(),
                    new_session: true,
                    repeat: false,
                    anchor: None,
                }),
            ),
        }
        .into(),
    );
    if browser_first {
        rows.push(
            entry(
                "host-open-in-tab",
                "Open in tab",
                "PlayArrowOutlined",
                act(SidebarAction::OpenPage {
                    host: host.clone(),
                    in_browser: false,
                }),
            )
            .into(),
        );
    }
    if let Some(server) = connects_in {
        rows.push(
            entry(
                "host-connect-plain",
                format!("Connect without {}", server_name(server)),
                "TerminalOutlined",
                act(SidebarAction::ConnectPlain(host.clone())),
            )
            .into(),
        );
    }
    rows.push(
        entry(
            "host-new-window",
            "Open in new window",
            "OpenInNewOutlined",
            act(SidebarAction::OpenInNewWindow(host.clone())),
        )
        .into(),
    );
    if let Some(label) = browser_offer.filter(|_| !browser_first) {
        rows.push(
            entry(
                "host-open-in-browser",
                label,
                "PublicOutlined",
                act(SidebarAction::OpenPage {
                    host: host.clone(),
                    in_browser: true,
                }),
            )
            .into(),
        );
    }
    if managed_host_supports_sftp(host) {
        rows.push(
            entry(
                "host-sftp",
                "Open file browser",
                "FolderOpenOutlined",
                act(SidebarAction::OpenSftp(host.clone())),
            )
            // Windows OpenSSH cannot share a login, so nothing runs beside its terminal.
            .unavailable(system_on_windows.then_some(SYSTEM_OPENSSH_WINDOWS_UNAVAILABLE))
            .into(),
        );
    }
    rows.push(MenuRow::Divider);
    rows.push(
        entry(
            "host-edit",
            "Edit host…",
            "EditOutlined",
            act(SidebarAction::EditHosts(vec![host.clone()])),
        )
        .into(),
    );
    rows.push(
        entry(
            "host-duplicate",
            "Duplicate…",
            "LibraryAddOutlined",
            act(SidebarAction::Duplicate(host.clone())),
        )
        .into(),
    );
    rows.push(
        entry(
            "host-organize",
            "Color & icon…",
            "PaletteOutlined",
            act(SidebarAction::Organize(host.clone())),
        )
        .into(),
    );
    // The keyboard and assistive-tech equivalent of dragging a host: the tree must not need
    // a mouse to be organized.
    rows.push(MenuRow::Submenu {
        id: "host-move",
        label: "Move",
        icon: "DriveFileMoveOutlined",
        rows: vec![
            entry(
                "host-move-to-folder",
                "To folder…",
                "DriveFileMoveOutlined",
                act(SidebarAction::MoveHosts(vec![host.clone()])),
            )
            .into(),
            entry(
                "host-up",
                "Up",
                "KeyboardArrowUp",
                act(SidebarAction::MoveHost {
                    key: key.clone(),
                    delta: -1,
                }),
            )
            .disabled(!input.can_move_up)
            .into(),
            entry(
                "host-down",
                "Down",
                "KeyboardArrowDown",
                act(SidebarAction::MoveHost {
                    key: key.clone(),
                    delta: 1,
                }),
            )
            .disabled(!input.can_move_down)
            .into(),
        ],
    });
    rows.push(
        entry(
            "host-copy",
            copy.label,
            "ContentCopy",
            MenuCommand::Copy(copy.text),
        )
        .into(),
    );
    rows.push(MenuRow::Divider);
    if !tools.is_empty() {
        rows.push(MenuRow::Submenu {
            id: "host-tools",
            label: "Tools",
            icon: "HandymanOutlined",
            rows: tools,
        });
        rows.push(MenuRow::Divider);
    }
    if !input.open_tabs.is_empty() {
        rows.push(
            entry(
                "host-close-tabs",
                close_tabs_label(input.open_tabs.len()),
                "TabUnselectedOutlined",
                act(SidebarAction::CloseTabs(input.open_tabs.to_vec())),
            )
            .into(),
        );
    }
    rows.push(
        entry(
            "host-delete",
            "Delete host…",
            "DeleteOutlined",
            act(SidebarAction::DeleteHosts(vec![host.clone()])),
        )
        .destructive()
        .into(),
    );
    rows
}

/// The menu of a host inside a selection of several (`SelectedHostsMenu`). Every row names
/// what it acts on: all of the hosts, or the one under the pointer. `listed` is every host
/// in the order the list shows them, which is the order they open in.
pub(crate) fn selected_hosts_menu_rows(
    host: &ManagedHost,
    selected: &[ManagedHost],
    listed: &[ManagedHost],
) -> Vec<MenuRow> {
    let hosts = format!("{} hosts", selected.len());
    vec![
        entry(
            "selection-open",
            format!("Open {hosts}"),
            "PlayArrowOutlined",
            act(SidebarAction::OpenHosts(in_list_order(selected, listed))),
        )
        .into(),
        MenuRow::Divider,
        entry(
            "selection-edit",
            format!("Edit {hosts}…"),
            "EditNoteOutlined",
            act(SidebarAction::EditHosts(selected.to_vec())),
        )
        .into(),
        // One host has a fuller editor than several at once.
        entry(
            "selection-edit-host",
            format!("Edit {}…", managed_host_display_name(host)),
            "EditOutlined",
            act(SidebarAction::EditHosts(vec![host.clone()])),
        )
        .into(),
        entry(
            "selection-move",
            format!("Move {hosts}…"),
            "DriveFileMoveOutlined",
            act(SidebarAction::MoveHosts(selected.to_vec())),
        )
        .into(),
        entry(
            "selection-run-script",
            format!("Run script on {hosts}…"),
            "TerminalOutlined",
            act(SidebarAction::RunScript {
                hosts: selected.to_vec(),
                what: "The selection".into(),
            }),
        )
        .into(),
        MenuRow::Divider,
        entry(
            "selection-delete",
            format!("Delete {hosts}…"),
            "DeleteOutlined",
            act(SidebarAction::DeleteHosts(selected.to_vec())),
        )
        .destructive()
        .into(),
    ]
}

/// What `kept_host_rows` is given.
#[derive(Clone, Copy, Debug)]
pub(crate) struct KeptHostInput<'a> {
    /// The key of the host's row.
    pub key: &'a str,
    pub record: &'a TmuxHostRecord,
    /// `None` until something was tried: a host that takes a connection is not connected.
    pub link: Option<&'a KeptLink>,
    /// The host takes a connection; this computer does not (`host.profile`).
    pub remote: bool,
    pub system_open_ssh: bool,
    /// The menu is a long one already: leave out reading the sessions again while they are
    /// read every few seconds anyway.
    pub compact: bool,
    pub stay_connected: bool,
    /// A connection is kept open for reading its sessions (`rexConnectionKept`).
    pub connection_kept: bool,
}

/// What a host's menu offers for what keeps sessions on it (`rexHostMenuItems` of
/// `SessionRowMenu.tsx`): start the server or a session, bring the list up to date in
/// whatever way its state calls for, let go of the connection that reads it, and take its
/// sessions out of the sidebar. Rows, not a menu: a sidebar host shows them among its own,
/// and so does this computer's row.
pub(crate) fn kept_host_rows(input: &KeptHostInput<'_>) -> Vec<MenuRow> {
    let KeptHostInput {
        key,
        record,
        link,
        remote,
        system_open_ssh,
        compact,
        stay_connected,
        connection_kept,
    } = *input;
    // `Rex`, `tmux`, or both: what the host's sessions are.
    let kept = kept_servers_label(Some(record));
    // A host that takes a connection has none until something was tried.
    let state = link.map_or(
        if remote {
            KeptLinkState::Offline
        } else {
            KeptLinkState::Live
        },
        |link| link.state,
    );
    let reason = link.and_then(|link| link.reason);
    let ask = |ask: KeptAsk| {
        act(SidebarAction::KeptSessions {
            key: key.to_owned(),
            ask,
        })
    };
    let mut rows: Vec<MenuRow> = Vec::new();
    // Rex is there and its server is not running.
    let stopped = record_has_server(Some(record), SessionServer::Rex)
        && state == KeptLinkState::Live
        && !record.running;
    if stopped {
        rows.push(
            entry(
                "kept-start-server",
                "Start the Rex server",
                "PlayCircleOutlined",
                ask(KeptAsk::StartServer),
            )
            .into(),
        );
    }
    let startable = startable_servers_of(Some(record), state == KeptLinkState::Live);
    for server in startable {
        rows.push(
            entry(
                format!("kept-new-{}", server.as_str()),
                format!("New {} session…", server_name(server)),
                "Add",
                ask(KeptAsk::NewSession(server)),
            )
            .into(),
        );
    }
    if remote && state == KeptLinkState::Connecting {
        rows.push(
            entry(
                "kept-stop-connecting",
                "Stop connecting",
                "StopCircleOutlined",
                ask(KeptAsk::StopConnecting),
            )
            .into(),
        );
    } else if remote && state != KeptLinkState::Live {
        let (label, glyph) = match reason {
            Some(KeptLinkReason::Login) => {
                (format!("Sign in for its {kept} sessions…"), "KeyOutlined")
            }
            Some(KeptLinkReason::Unreachable) => {
                (format!("Try its {kept} sessions again"), "RefreshOutlined")
            }
            None => (format!("Read its {kept} sessions"), "RefreshOutlined"),
        };
        rows.push(entry("kept-read", label, glyph, ask(KeptAsk::Read)).into());
    } else if !compact {
        rows.push(
            entry(
                "kept-refresh",
                format!("Refresh its {kept} sessions"),
                "RefreshOutlined",
                ask(KeptAsk::Refresh),
            )
            .into(),
        );
    }
    if remote && !system_open_ssh && !stay_connected {
        let enabled = record.monitor_sessions == Some(true);
        rows.push(
            entry(
                "kept-monitor",
                format!("Monitor {kept} in the background"),
                if enabled {
                    "CheckBoxOutlined"
                } else {
                    "CheckBoxOutlineBlank"
                },
                ask(KeptAsk::Monitor(!enabled)),
            )
            .into(),
        );
    }
    if remote && connection_kept {
        rows.push(
            entry(
                "kept-disconnect",
                format!("Disconnect from {kept}"),
                "LinkOffOutlined",
                ask(KeptAsk::Disconnect),
            )
            .into(),
        );
    }
    rows.push(
        entry(
            "kept-hide",
            format!("Hide its {kept} sessions"),
            "VisibilityOffOutlined",
            ask(KeptAsk::Hide(true)),
        )
        .into(),
    );
    rows
}

/// What the menu of a host with kept sessions that is no sidebar host reads (`RexHostMenu`).
#[derive(Clone, Copy, Debug)]
pub(crate) struct KeptHostMenuInput<'a> {
    /// The key of the host's row.
    pub key: &'a str,
    pub kept: &'a KeptListing,
    /// The tabs of this window open to the host.
    pub open_tabs: &'a [String],
    /// What new terminals are (`newTerminals` of the preferences).
    pub new_terminals: NewTerminalKind,
    pub stay_connected: bool,
    pub connection_kept: bool,
}

/// The menu of a host with kept sessions that is no sidebar host: a destination that was
/// only typed. It has no row in the tree to carry these, so it gets a menu of its own
/// (`RexHostMenu` of `SessionRowMenu.tsx`).
pub(crate) fn kept_host_menu_rows(input: &KeptHostMenuInput<'_>) -> Vec<MenuRow> {
    let KeptHostMenuInput {
        key,
        kept,
        open_tabs,
        new_terminals,
        stay_connected,
        connection_kept,
    } = *input;
    let mut rows = kept_host_rows(&KeptHostInput {
        key,
        record: &kept.record,
        link: Some(&kept.link),
        remote: kept.host.is_remote(),
        system_open_ssh: kept.host.system_open_ssh,
        compact: false,
        stay_connected,
        connection_kept,
    });
    // The rows of this menu have no icons, but for the box of what is ticked.
    for row in &mut rows {
        if let MenuRow::Item(entry) = row
            && entry.id != "kept-monitor"
        {
            entry.icon = None;
        }
    }
    // The last of them takes the host out of the sidebar, and ends the menu.
    let mut remove = rows.pop();
    if let Some(MenuRow::Item(entry)) = &mut remove {
        entry.label = "Remove from the sidebar".into();
    }
    // Where a click on the host starts a session Rex or tmux keeps, the menu names the way
    // to an ordinary one.
    let server = match new_terminals {
        NewTerminalKind::Rex => Some(SessionServer::Rex),
        NewTerminalKind::Tmux => Some(SessionServer::Tmux),
        NewTerminalKind::Normal | NewTerminalKind::Ask => None,
    }
    .filter(|server| session_servers_of(Some(&kept.record)).contains(server));
    if let Some(server) = server
        && let Some(target) = typed_target(&kept.host)
    {
        rows.push(
            plain_entry(
                "kept-host-plain",
                format!("Connect without {}", server_name(server)),
                act(SidebarAction::PlainTerminal(NewOn::Typed {
                    key: key.to_owned(),
                    target,
                })),
            )
            .into(),
        );
    }
    rows.push(
        plain_entry(
            "kept-host-close-tabs",
            close_tabs_label(open_tabs.len()),
            act(SidebarAction::CloseTabs(open_tabs.to_vec())),
        )
        .disabled(open_tabs.is_empty())
        .into(),
    );
    rows.push(MenuRow::Divider);
    rows.push(
        plain_entry(
            "kept-host-save",
            "Save as host…",
            act(SidebarAction::SaveKeptHost {
                key: key.to_owned(),
            }),
        )
        .into(),
    );
    rows.push(
        plain_entry(
            "kept-host-environments",
            format!("Show in {ENVIRONMENTS_PANEL_LABEL}"),
            act(SidebarAction::ShowKeptHost {
                key: key.to_owned(),
            }),
        )
        .into(),
    );
    rows.extend(remove);
    rows
}

/// What a folder's menu reads (the props `useFolderMenu` gives `FolderContextMenu`).
#[derive(Clone, Copy, Debug)]
pub(crate) struct FolderMenuInput<'a> {
    pub key: &'a str,
    pub path: &'a str,
    pub label: &'a str,
    /// Every host inside, those of nested folders included (`folderHosts`).
    pub hosts: &'a [ManagedHost],
    /// The hosts directly in the folder, which sorting puts in order.
    pub direct_hosts: &'a [ManagedHost],
    pub can_move_up: bool,
    pub can_move_down: bool,
    pub reorder_enabled: bool,
    /// The shared hosts link this folder follows, when it follows one.
    pub link: Option<FolderLink<'a>>,
}

/// The shared hosts link a folder follows.
#[derive(Clone, Copy, Debug)]
pub(crate) struct FolderLink<'a> {
    pub id: &'a str,
    /// The link is being read right now.
    pub busy: bool,
}

/// The menu of a folder (`FolderContextMenu.tsx`).
pub(crate) fn folder_menu_rows(input: &FolderMenuInput<'_>) -> Vec<MenuRow> {
    let FolderMenuInput {
        key,
        path,
        label,
        hosts,
        direct_hosts,
        can_move_up,
        can_move_down,
        reorder_enabled,
        link,
    } = *input;
    let count = hosts.len();
    let mut rows: Vec<MenuRow> = vec![
        entry(
            "folder-launch",
            if count > 0 {
                format!("Launch {count} host{}…", if count == 1 { "" } else { "s" })
            } else {
                "Launch hosts…".into()
            },
            "PlayArrowOutlined",
            act(SidebarAction::LaunchHosts {
                label: label.to_owned(),
                hosts: hosts.to_vec(),
            }),
        )
        .disabled(count == 0)
        .into(),
        // Edit every host inside, nested folders included, in one go.
        entry(
            "folder-edit-hosts",
            match count {
                0 => "Edit hosts…".to_owned(),
                1 => "Edit host…".to_owned(),
                count => format!("Edit {count} hosts…"),
            },
            "EditNoteOutlined",
            act(SidebarAction::EditHosts(hosts.to_vec())),
        )
        .disabled(count == 0)
        .into(),
        // Open Scripts with the folder's SSH hosts, subfolders included.
        entry(
            "folder-run-script",
            "Run script on hosts in this folder…",
            "TerminalOutlined",
            act(SidebarAction::RunScript {
                hosts: hosts.to_vec(),
                what: format!("“{label}”"),
            }),
        )
        .disabled(count == 0)
        .into(),
        MenuRow::Divider,
    ];
    if let Some(link) = link {
        rows.push(
            entry(
                "folder-refresh-link",
                if link.busy {
                    "Reading shared hosts…"
                } else {
                    "Refresh shared hosts"
                },
                "Refresh",
                act(SidebarAction::RefreshLink(link.id.to_owned())),
            )
            .disabled(link.busy)
            .into(),
        );
        rows.push(
            entry(
                "folder-edit-link",
                "Edit shared hosts link…",
                "LinkOutlined",
                act(SidebarAction::FollowLink {
                    source: Some(link.id.to_owned()),
                }),
            )
            .into(),
        );
        rows.push(MenuRow::Divider);
    }
    rows.extend([
        entry(
            "folder-up",
            "Move up",
            "KeyboardArrowUp",
            MenuCommand::MoveFolder {
                key: key.to_owned(),
                delta: -1,
            },
        )
        .disabled(!can_move_up)
        .into(),
        entry(
            "folder-down",
            "Move down",
            "KeyboardArrowDown",
            MenuCommand::MoveFolder {
                key: key.to_owned(),
                delta: 1,
            },
        )
        .disabled(!can_move_down)
        .into(),
        entry(
            "folder-sort",
            "Sort hosts alphabetically",
            "SortByAlpha",
            act(SidebarAction::SortHosts(direct_hosts.to_vec())),
        )
        .disabled(!(reorder_enabled && direct_hosts.len() > 1))
        .into(),
        MenuRow::Divider,
        entry(
            "folder-new-host",
            "Add host…",
            "DnsOutlined",
            act(SidebarAction::NewHost(NewHost {
                group: Some(path.to_owned()),
                ..NewHost::default()
            })),
        )
        .into(),
        entry(
            "folder-new-folder",
            "Add folder inside…",
            "CreateNewFolderOutlined",
            act(SidebarAction::NewFolder {
                parent: Some(path.to_owned()),
            }),
        )
        .into(),
        entry(
            "folder-edit",
            "Rename, move & style…",
            "EditOutlined",
            act(SidebarAction::EditFolder {
                path: path.to_owned(),
            }),
        )
        .into(),
        entry(
            "folder-collapse",
            "Collapse all inside",
            "UnfoldLess",
            MenuCommand::CollapseSubtree(key.to_owned()),
        )
        .into(),
        // Write the folder as a list of hosts for others to follow.
        entry(
            "folder-share",
            "Share folder…",
            "IosShareOutlined",
            act(SidebarAction::ShareFolder {
                path: path.to_owned(),
            }),
        )
        .disabled(count == 0)
        .into(),
        MenuRow::Divider,
        match link {
            // Deleting the folder would only last until the next check brings it back.
            Some(link) => entry(
                "folder-stop-following",
                "Stop following…",
                "LinkOffOutlined",
                act(SidebarAction::StopFollowing(link.id.to_owned())),
            ),
            None => entry(
                "folder-delete",
                "Delete folder…",
                "DeleteOutlined",
                act(SidebarAction::DeleteFolder {
                    key: key.to_owned(),
                    path: path.to_owned(),
                    label: label.to_owned(),
                }),
            ),
        }
        .destructive()
        .into(),
    ]);
    rows
}

/// What both the header's + and the panel's own menu add: a host, a folder, a shared hosts
/// link. The host stays first, so + and Enter is all it takes.
fn add_rows(menu: &str, folder_edits: bool) -> Vec<MenuRow> {
    vec![
        entry(
            format!("{menu}-new-host"),
            "Add host…",
            "DnsOutlined",
            MenuCommand::Emit(SidebarEvent::AddHost { prefill: None }),
        )
        .into(),
        entry(
            format!("{menu}-new-folder"),
            "Add folder…",
            "CreateNewFolderOutlined",
            act(SidebarAction::NewFolder { parent: None }),
        )
        .disabled(!folder_edits)
        .into(),
        entry(
            format!("{menu}-follow-link"),
            "Shared hosts link…",
            "FolderSharedOutlined",
            act(SidebarAction::FollowLink { source: None }),
        )
        .into(),
    ]
}

/// What the header's + adds (`AddMenu.tsx`). Folder paths are rewritten across the full
/// list, never a narrowed one (`folder_edits`).
pub(crate) fn add_menu_rows(folder_edits: bool) -> Vec<MenuRow> {
    add_rows("add", folder_edits)
}

/// The menu of a row's + where new terminals are asked for (`NewOnHost.tsx`): an ordinary
/// one, which ends with its tab, or a session one of `servers` keeps, which runs on.
pub(crate) fn new_on_host_rows(on: &NewOn, servers: &[SessionServer]) -> Vec<MenuRow> {
    let key = on.key();
    let mut rows: Vec<MenuRow> = vec![
        plain_entry(
            "new-on-plain",
            on.plain_label(),
            act(SidebarAction::PlainTerminal(on.clone())),
        )
        .into(),
    ];
    rows.extend(servers.iter().map(|server| {
        plain_entry(
            format!("new-on-{}", server.as_str()),
            format!("New {} session…", server_name(*server)),
            act(SidebarAction::KeptSessions {
                key: key.clone(),
                ask: KeptAsk::NewSession(*server),
            }),
        )
        .into()
    }));
    rows
}

/// What the panel's menu reads (`PanelContextMenu.tsx`).
#[derive(Clone, Copy, Debug)]
pub(crate) struct PanelMenuInput<'a> {
    /// Folder edits rewrite paths across hosts the search may be hiding, so they are only
    /// offered against the full list.
    pub folder_edits: bool,
    /// Every host, which "Sort all hosts alphabetically" puts in order.
    pub all_hosts: &'a [ManagedHost],
    pub reorder_enabled: bool,
    /// The sidebar is on the right of the window.
    pub on_right: bool,
}

/// The menu of the panel itself: a right-click where no row is.
pub(crate) fn panel_menu_rows(input: &PanelMenuInput<'_>) -> Vec<MenuRow> {
    let mut rows = add_rows("panel", input.folder_edits);
    rows.extend([
        MenuRow::Divider,
        entry(
            "panel-sort",
            "Sort all hosts alphabetically",
            "SortByAlpha",
            act(SidebarAction::SortHosts(input.all_hosts.to_vec())),
        )
        .disabled(!(input.reorder_enabled && input.all_hosts.len() > 1))
        .into(),
        MenuRow::Divider,
        entry(
            "panel-move-sidebar",
            if input.on_right {
                "Move sidebar to the left"
            } else {
                "Move sidebar to the right"
            },
            "ViewSidebarOutlined",
            MenuCommand::Emit(SidebarEvent::MoveSidebar),
        )
        // The glyph draws its panel on the right; mirrored, it shows the left.
        .mirrored(input.on_right)
        .into(),
    ]);
    rows
}

/// What the menu of a local shell's row reads (`LocalShellContextMenu.tsx`).
#[derive(Clone, Copy, Debug)]
pub(crate) struct LocalShellMenuInput<'a> {
    /// `None` for the Local terminal row, which opens the default shell.
    pub profile: Option<&'a LocalShellProfileConfig>,
    /// An installed WSL distribution listed automatically, not a saved profile.
    pub wsl: bool,
    /// The key what the row stands for keeps its sessions under: this computer's, or that
    /// of the WSL distribution it is the row of.
    pub key: &'a str,
    /// The tabs of what the row stands for: this computer's, for the Local terminal row.
    pub open_tabs: &'a [String],
    /// What keeps sessions where the row stands for.
    pub kept: KeptFacts<'a>,
    /// The installed WSL distribution the row's launch starts (`useWslDistribution`).
    pub distribution: Option<&'a WslDistribution>,
    /// The WSL distribution the row stands for as a host of the lists, where it is the one
    /// that lists what the distribution keeps (`wslHost`).
    pub wsl_host: Option<&'a ManagedHost>,
    /// The distribution is being started or stopped (`useWslActionPending`).
    pub wsl_pending: bool,
    pub stay_connected: bool,
}

/// Right-click on Local terminal, a saved shell profile or a WSL distribution.
pub(crate) fn local_shell_menu_rows(input: &LocalShellMenuInput<'_>) -> Vec<MenuRow> {
    let mut rows: Vec<MenuRow> = vec![
        // Beside "New Rex session" the row's own entry says which kind it opens: this one
        // is the ordinary terminal, whatever new terminals are set to be.
        entry(
            "shell-open",
            if input.profile.is_none() {
                "New terminal"
            } else {
                "Open"
            },
            "Terminal",
            act(match input.profile {
                Some(profile) => SidebarAction::PlainShell(profile.clone()),
                None => SidebarAction::PlainTerminal(NewOn::Local),
            }),
        )
        .into(),
    ];
    let listed = input
        .kept
        .record
        .filter(|record| record_listed(Some(*record)));
    if let Some(record) = listed {
        rows.extend(kept_host_rows(&KeptHostInput {
            key: input.key,
            record,
            link: input.kept.link,
            remote: false,
            system_open_ssh: false,
            compact: false,
            stay_connected: input.stay_connected,
            connection_kept: false,
        }));
    }
    // A running distribution that keeps nothing yet is not listed with its servers, and
    // can still take a first session.
    let running = input
        .distribution
        .is_some_and(|distribution| distribution.running == Some(true));
    if input.wsl_host.is_some() && running && listed.is_none() && !input.kept.hidden() {
        let live = input
            .kept
            .link
            .is_some_and(|link| link.state == KeptLinkState::Live);
        for server in startable_servers_of(input.kept.record, live) {
            rows.push(
                entry(
                    format!("shell-new-{}", server.as_str()),
                    format!("New {} session…", server_name(server)),
                    "Add",
                    act(SidebarAction::KeptSessions {
                        key: input.key.to_owned(),
                        ask: KeptAsk::NewSession(server),
                    }),
                )
                .into(),
            );
        }
    }
    // The row's sessions were taken out of the sidebar: the menu puts them back.
    if input.kept.hidden() {
        rows.push(
            entry(
                "shell-show-kept",
                "Show its Rex sessions",
                "PushPinOutlined",
                act(SidebarAction::KeptSessions {
                    key: input.key.to_owned(),
                    ask: KeptAsk::Hide(false),
                }),
            )
            .into(),
        );
    }
    if !input.open_tabs.is_empty() {
        rows.push(
            entry(
                "shell-close-tabs",
                close_tabs_label(input.open_tabs.len()),
                "TabUnselectedOutlined",
                act(SidebarAction::CloseTabs(input.open_tabs.to_vec())),
            )
            .into(),
        );
    }
    if let Some(distribution) = input.distribution {
        if distribution.kept != Some(true) {
            rows.push(
                entry(
                    "shell-wsl-start",
                    if distribution.running == Some(true) {
                        "Keep running in background"
                    } else {
                        "Start in background"
                    },
                    "PlayArrowOutlined",
                    act(SidebarAction::Wsl {
                        name: distribution.name.clone(),
                        start: true,
                    }),
                )
                .disabled(input.wsl_pending)
                .into(),
            );
        }
        if distribution.running != Some(false) {
            rows.push(
                entry(
                    "shell-wsl-stop",
                    "Stop…",
                    "StopCircleOutlined",
                    act(SidebarAction::Wsl {
                        name: distribution.name.clone(),
                        start: false,
                    }),
                )
                .disabled(input.wsl_pending)
                .into(),
            );
        }
    }
    // A distribution is listed with the hosts, and filed in a folder like one.
    if let Some(host) = input.wsl_host {
        rows.push(
            entry(
                "shell-move-to-folder",
                "Move to folder…",
                "DriveFileMoveOutlined",
                act(SidebarAction::MoveHosts(vec![host.clone()])),
            )
            .into(),
        );
    }
    if let Some(profile) = input.profile.filter(|_| input.wsl) {
        rows.push(
            entry(
                "shell-save",
                "Save as profile",
                "BookmarkAddOutlined",
                act(SidebarAction::SaveWslProfile(profile.clone())),
            )
            .into(),
        );
    }
    rows.push(MenuRow::Divider);
    rows.push(
        entry(
            "shell-settings",
            if input.wsl {
                "WSL settings…"
            } else {
                "Local shell settings…"
            },
            "SettingsOutlined",
            act(SidebarAction::LocalShellSettings {
                item: input.profile.map(|profile| profile.id.clone()),
            }),
        )
        .into(),
    );
    rows
}

/// Right-click on a row beneath a host (`SessionRowMenu.tsx`), as far as the window has an
/// answer: showing what the row stands for, closing its tabs, and moving a session among
/// the sessions of its host. What is asked of the server that keeps a session ("New
/// terminal", "Rename…", "End session…", "Close terminal…") comes with that server's
/// package. `can_move`: whether a session has another one to trade places with above it and
/// below it.
pub(crate) fn session_menu_rows(node: &Arc<SessionNode>, can_move: (bool, bool)) -> Vec<MenuRow> {
    let open = || act(SidebarAction::OpenSession(node.clone()));
    let close = || act(SidebarAction::CloseSession(node.clone()));
    let kept = |ask: KeptRowAsk| {
        act(SidebarAction::KeptRow {
            node: node.clone(),
            ask,
        })
    };
    match &node.row {
        HostSessionRow::KeptTerminal {
            tab_id,
            session,
            terminal,
            ..
        } => {
            let mut rows: Vec<MenuRow> = vec![
                plain_entry(
                    "session-attach",
                    if tab_id.is_some() {
                        "Show its tab"
                    } else {
                        "Attach in a tab"
                    },
                    open(),
                )
                .into(),
            ];
            // tmux names windows, not the panes that share one.
            if can_rename_rex_terminal(session, terminal) {
                rows.push(
                    plain_entry("session-rename", "Rename…", kept(KeptRowAsk::Rename)).into(),
                );
            }
            rows.extend([
                plain_entry("session-close-tab", "Close its tab", close())
                    .disabled(tab_id.is_none())
                    .into(),
                MenuRow::Divider,
                plain_entry("session-end", "Close terminal…", kept(KeptRowAsk::End))
                    .destructive()
                    .into(),
            ]);
            rows
        }
        HostSessionRow::KeptSession { tab_ids, .. } => {
            let (up, down) = can_move;
            let mut rows: Vec<MenuRow> = vec![
                plain_entry(
                    "session-open",
                    if tab_ids.is_empty() {
                        "Open"
                    } else {
                        "Show its tabs"
                    },
                    open(),
                )
                .into(),
                plain_entry(
                    "session-new-terminal",
                    "New terminal",
                    kept(KeptRowAsk::NewTerminal),
                )
                .into(),
                plain_entry("session-rename", "Rename…", kept(KeptRowAsk::Rename)).into(),
            ];
            if up || down {
                rows.push(MenuRow::Divider);
                for (label, id, step_up, possible) in [
                    ("Move up", "session-up", true, up),
                    ("Move down", "session-down", false, down),
                ] {
                    let moved = MenuCommand::MoveSession {
                        node: node.clone(),
                        up: step_up,
                    };
                    rows.push(plain_entry(id, label, moved).disabled(!possible).into());
                }
            }
            rows.push(MenuRow::Divider);
            rows.push(
                plain_entry(
                    "session-close-tabs",
                    close_tabs_label(tab_ids.len()),
                    close(),
                )
                .disabled(tab_ids.is_empty())
                .into(),
            );
            rows.push(
                plain_entry("session-end", "End session…", kept(KeptRowAsk::End))
                    .destructive()
                    .into(),
            );
            rows
        }
        HostSessionRow::Tab { status, .. } => vec![
            plain_entry(
                "session-show",
                if *status == TabStatus::Closed {
                    "Show and reconnect"
                } else {
                    "Show its tab"
                },
                open(),
            )
            .into(),
            plain_entry("session-close", "Close tab", close()).into(),
        ],
    }
}

impl SessionSidebar {
    /// The hosts of the selection, resolved against every host (a host the search hides
    /// is still selected; a deleted one drops out).
    pub(crate) fn selected_hosts(&self) -> Vec<ManagedHost> {
        let all = self.all_hosts();
        self.selection
            .iter()
            .filter_map(|key| all.iter().find(|host| &host.key() == key).cloned())
            .collect()
    }

    /// The selection a host's menu acts on: only from a host inside a selection of several.
    fn menu_selection(&self, host: &ManagedHost) -> Option<Vec<ManagedHost>> {
        // A menu asked for in the hosts tab acts on what is selected there.
        if let Some(selected) = &self.outside_selection {
            let key = host.key();
            return (selected.len() > 1 && selected.iter().any(|host| host.key() == key))
                .then(|| selected.clone());
        }
        let selected = self.selected_hosts();
        (selected.len() > 1 && self.selection.contains(&host.key())).then_some(selected)
    }

    /// Where a host sits among its siblings: (index, total).
    fn host_position(&self, key: &str) -> (Option<usize>, usize) {
        for container in all_containers(&self.tree) {
            let keys = sibling_host_keys(&self.tree, container);
            if let Some(index) = keys.iter().position(|candidate| candidate == key) {
                return (Some(index), keys.len());
            }
        }
        (None, 0)
    }

    /// Alt+Arrow on a folder, or Move up/down in its menu: swap it with the
    /// sibling folder next to it.
    pub fn move_folder(&mut self, key: &str, delta: isize, cx: &mut Context<Self>) {
        if !self.reorder_enabled() {
            return;
        }
        let Some(siblings) = folder_siblings(&self.tree, key) else {
            return;
        };
        let mut keys = siblings.keys.clone();
        let Some(from) = keys.iter().position(|candidate| candidate == key) else {
            return;
        };
        let to = from as isize + delta;
        if to < 0 || to as usize >= keys.len() {
            return;
        }
        keys.swap(from, to as usize);
        self.folders.set_folder_order(&siblings.parent_key, &keys);
        self.rebuild();
        cx.notify();
    }

    /// Collapse a folder and everything nested inside it, in one write.
    fn collapse_subtree(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(root) = self.tree.find_container(key) else {
            return;
        };
        let mut keys = Vec::new();
        let mut stack = vec![root];
        while let Some(container) = stack.pop() {
            if let ContainerRef::Folder(id) = container {
                let folder = self.tree.folder(id);
                keys.push(folder.key.clone());
                for child in &folder.children {
                    if let TreeChild::Folder(child) = child {
                        stack.push(ContainerRef::Folder(*child));
                    }
                }
            }
        }
        for key in keys {
            self.set_collapsed_quietly(&key, true);
        }
        self.rebuild();
        cx.notify();
    }

    /// What is known of what keeps sessions on the host of a row: of a host whose sessions
    /// the panel lists, or else of one that lists nothing or whose sessions were hidden,
    /// which its menu puts back.
    fn kept_facts(&self, key: &str) -> KeptFacts<'_> {
        let kept = self
            .sessions
            .by_key
            .get(key)
            .and_then(|sessions| sessions.kept.as_ref());
        let unlisted = self.feed.unlisted.get(key);
        KeptFacts {
            record: kept
                .map(|kept| &kept.record)
                .or(unlisted.map(|unlisted| &unlisted.record)),
            link: kept
                .map(|kept| &kept.link)
                .or(unlisted.and_then(|unlisted| unlisted.link.as_ref())),
            connection_kept: self.kept_connections.contains(key),
        }
    }

    /// The tabs of this window that belong to a row, which its menu closes together.
    fn open_tabs(&self, key: &str) -> &[String] {
        self.sessions
            .by_key
            .get(key)
            .map_or(&[], |sessions| sessions.tab_ids.as_slice())
    }

    /// What the + of a row does where new terminals are of `kind`. `kept` is what the panel
    /// lists of the host. A host that keeps nothing yet is not listed, and what was found on
    /// it still says what its + offers: `NewOnHost` reads the record under the host's key.
    pub(crate) fn new_on_host_of(
        &self,
        on: &NewOn,
        kept: Option<&KeptListing>,
        kind: NewTerminalKind,
    ) -> NewOnHost {
        let key = on.key();
        let facts = self.kept_facts(&key);
        let record = kept.map(|kept| &kept.record).or(facts.record);
        let link = kept.map(|kept| &kept.link).or(facts.link);
        let live = link.is_some_and(|link| link.state == KeptLinkState::Live);
        new_on_host_found(on.plain_label(), kind, record, live)
    }

    /// The + of a row that something runs on (`NewOnHost.tsx`): one more terminal there, of
    /// the kind new terminals are set to be. Only where they are set to be asked for does
    /// it ask, and only where a server can take a session; `open` is what it does else.
    pub(crate) fn new_on_row(
        &self,
        group: &SharedString,
        id: ElementId,
        on: NewOn,
        kept: Option<&KeptListing>,
        open: SidebarEvent,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let kind = SettingsPrefs::global(cx)
            .map(|prefs| prefs.read(cx).prefs().new_terminals)
            .unwrap_or_default();
        let (label, servers) = match self.new_on_host_of(&on, kept, kind) {
            NewOnHost::Open { label } => (label, None),
            NewOnHost::Ask { label, servers } => (label, Some(servers)),
        };
        let entity = cx.entity().downgrade();
        let button = AnchorBounds::default();
        let at = button.clone();
        row_action(group, id, "Add", label, move |event, _, cx| {
            let (on, servers, open) = (on.clone(), servers.clone(), open.clone());
            // The button folds away when the pointer leaves the row: the menu keeps the spot,
            // under the button's left corner (`setAt({ top: box.bottom, left: box.left })`).
            let position = at
                .get()
                .map_or_else(|| event.position(), |button| button.bottom_left());
            let _ = entity.update(cx, |this, cx| match servers {
                Some(servers) => {
                    this.menu = Some(SidebarMenu::NewOnHost {
                        on,
                        servers,
                        position,
                    });
                    cx.notify();
                }
                None => cx.emit(open),
            });
        })
        .child(bounds_probe(&button))
    }

    /// The rows of a menu as it would open now.
    pub(crate) fn menu_rows(&self, menu: &SidebarMenu, cx: &App) -> Vec<MenuRow> {
        // A distribution is entered by a shell, and its menu is that shell's (`openMenu`).
        if let SidebarMenu::Host { host, position } = menu
            && let Some(entry) = host.wsl_entry()
        {
            return self.menu_rows(
                &SidebarMenu::LocalShell {
                    position: *position,
                    profile: Some(entry.launcher.clone()),
                    wsl: entry.automatic,
                },
                cx,
            );
        }
        let (new_terminals, stay_connected) = SettingsPrefs::global(cx)
            .map(|prefs| {
                let prefs = prefs.read(cx).prefs();
                (prefs.new_terminals, prefs.rex_stay_connected)
            })
            .unwrap_or_default();
        match menu {
            SidebarMenu::Host { host, .. } => {
                if let Some(selected) = self.menu_selection(host) {
                    let listed: Vec<ManagedHost> = self
                        .shown_tree
                        .roots
                        .iter()
                        .flat_map(|root| folder_hosts(&self.shown_tree, *root))
                        .collect();
                    return selected_hosts_menu_rows(host, &selected, &listed);
                }
                let key = host.key();
                // Where the menu's host sits among its siblings, for Move up and Move down.
                let (index, total) = self.host_position(&key);
                let reorder = self.reorder_enabled();
                let browsers = crate::ui::web_hosts::known_web_browsers(cx);
                host_menu_rows(&HostMenuInput {
                    host,
                    profiles: &self.catalog.profiles,
                    can_move_up: reorder && index.is_some_and(|index| index > 0),
                    can_move_down: reorder && index.is_some_and(|index| index + 1 < total),
                    open_tabs: self.open_tabs(&key),
                    kept: self.kept_facts(&key),
                    live_connection: self.environment_marks.live.contains(&key),
                    new_terminals,
                    stay_connected,
                    windows: muxus_core::platform::Platform::current()
                        == muxus_core::platform::Platform::Windows,
                    browsers: browsers.as_ref(),
                })
            }
            SidebarMenu::Folder { key, .. } => {
                let container = self.tree.find_container(key);
                let hosts = container
                    .map(|container| folder_hosts(&self.tree, container))
                    .unwrap_or_default();
                let direct_hosts: Vec<ManagedHost> = container
                    .map(|container| sibling_host_keys(&self.tree, container))
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|key| {
                        self.tree
                            .hosts
                            .iter()
                            .find(|host| &host.key() == key)
                            .cloned()
                    })
                    .collect();
                // Where the menu's folder sits among its siblings, for Move up and Move down.
                let siblings = folder_siblings(&self.tree, key);
                let index = siblings
                    .as_ref()
                    .and_then(|siblings| siblings.keys.iter().position(|sibling| sibling == key));
                let total = siblings.as_ref().map_or(0, |siblings| siblings.keys.len());
                let reorder = self.reorder_enabled();
                let (path, label) = self
                    .tree
                    .folder_by_key(key)
                    .map(|folder| (folder.path.as_str(), folder.label.as_str()))
                    .unwrap_or_default();
                let link = link_for_folder(key, cx).map(|link| FolderLink {
                    id: &link.id,
                    busy: is_reading(&link.id, cx),
                });
                folder_menu_rows(&FolderMenuInput {
                    key,
                    path,
                    label,
                    hosts: &hosts,
                    direct_hosts: &direct_hosts,
                    can_move_up: reorder && index.is_some_and(|index| index > 0),
                    can_move_down: reorder && index.is_some_and(|index| index + 1 < total),
                    reorder_enabled: reorder,
                    link,
                })
            }
            SidebarMenu::Panel { .. } => panel_menu_rows(&PanelMenuInput {
                folder_edits: self.reorder_enabled(),
                all_hosts: &self.all_hosts(),
                reorder_enabled: self.reorder_enabled(),
                on_right: self.on_right,
            }),
            SidebarMenu::Add { .. } => add_menu_rows(self.reorder_enabled()),
            SidebarMenu::NewOnHost { on, servers, .. } => new_on_host_rows(on, servers),
            SidebarMenu::KeptHost { key, .. } => {
                let entry = self.sessions.by_key.get(key);
                let Some(kept) = entry.and_then(|entry| entry.kept.as_ref()) else {
                    return Vec::new();
                };
                kept_host_menu_rows(&KeptHostMenuInput {
                    key,
                    kept,
                    open_tabs: self.open_tabs(key),
                    new_terminals,
                    stay_connected,
                    connection_kept: self.kept_connections.contains(key),
                })
            }
            SidebarMenu::LocalShell { profile, wsl, .. } => {
                // Of the row the menu is for: this computer's row lists what runs here, and
                // the row that stands for a WSL distribution what runs in it. Any other
                // shell's row has nothing beneath it.
                let listing = &self.local_shells.listing;
                let wsl_host = profile
                    .as_ref()
                    .and_then(|profile| listing.host_of_launcher(&profile.id));
                let key = match (profile, wsl_host) {
                    (None, _) => LOCAL_ENVIRONMENT_KEY.to_owned(),
                    (Some(_), Some(host)) => host.key(),
                    (Some(_), None) => String::new(),
                };
                let (open_tabs, kept) = if key.is_empty() {
                    (&[][..], KeptFacts::default())
                } else {
                    (self.open_tabs(&key), self.kept_facts(&key))
                };
                let distribution = profile
                    .as_ref()
                    .and_then(|profile| self.local_shells.distribution_of(profile));
                local_shell_menu_rows(&LocalShellMenuInput {
                    profile: profile.as_ref(),
                    wsl: *wsl,
                    key: &key,
                    open_tabs,
                    kept,
                    distribution,
                    wsl_host,
                    wsl_pending: distribution
                        .is_some_and(|distribution| listing.is_pending(&distribution.name)),
                    stay_connected,
                })
            }
            SidebarMenu::Session { node, .. } => {
                let tab = self.outside_tab.as_ref().and_then(WeakEntity::upgrade);
                let sessions = self.sessions_of_menu(tab.as_ref(), cx);
                session_menu_rows(
                    node,
                    (
                        can_move_session_row(sessions, node, SessionStep::Up),
                        can_move_session_row(sessions, node, SessionStep::Down),
                    ),
                )
            }
        }
    }

    /// The rows a session's menu moves it among: those listed where the menu was asked for.
    /// The hosts tab lists its own, which its search narrows apart from the panel's
    /// (`canMove` and `onMove` of its `SessionRowMenu` are settled against its `sessions`).
    fn sessions_of_menu<'a>(
        &'a self,
        tab: Option<&'a Entity<HostsTab>>,
        cx: &'a App,
    ) -> &'a SidebarSessions {
        match tab {
            Some(tab) => tab.read(cx).sessions(),
            None => &self.sessions,
        }
    }

    /// Every row closes the menu, then does what it says.
    pub(crate) fn run_menu_command(&mut self, command: MenuCommand, cx: &mut Context<Self>) {
        // What the menu was told of where it was asked for goes with it: the next menu of
        // the panel is the panel's to draw again.
        let tab = self.outside_tab.take().and_then(|tab| tab.upgrade());
        self.menu = None;
        self.menu_outside = false;
        self.outside_selection = None;
        match command {
            MenuCommand::Emit(event) => cx.emit(event),
            MenuCommand::Copy(text) => {
                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                cx.emit(SidebarEvent::Copied(text));
            }
            MenuCommand::MoveFolder { key, delta } => self.move_folder(&key, delta, cx),
            MenuCommand::CollapseSubtree(key) => self.collapse_subtree(&key, cx),
            MenuCommand::MoveSession { node, up } => {
                let step = if up {
                    SessionStep::Up
                } else {
                    SessionStep::Down
                };
                let sessions = self.sessions_of_menu(tab.as_ref(), cx);
                if let Some(place) = move_session_row(sessions, &node, step) {
                    cx.emit(SidebarEvent::Action(SidebarAction::PlaceSession {
                        host: place.host_key,
                        session: place.session,
                        target: place.target,
                        edge: place.edge,
                    }));
                }
            }
        }
        cx.notify();
    }

    /// The rows as the elements of a menu.
    fn row_elements(rows: Vec<MenuRow>, theme: &Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        rows.into_iter()
            .map(|row| match row {
                MenuRow::Divider => menu_divider(theme).into_any_element(),
                MenuRow::Item(entry) => Self::item_element(*entry, theme, cx).into_any_element(),
                MenuRow::Submenu {
                    id,
                    label,
                    icon,
                    rows,
                } => Submenu::new(id, label)
                    .icon(icon)
                    .children(Self::row_elements(rows, theme, cx))
                    .into_any_element(),
            })
            .collect()
    }

    fn item_element(entry: MenuEntry, theme: &Theme, cx: &mut Context<Self>) -> MenuItem {
        let mut item =
            MenuItem::new(SharedString::from(entry.id), entry.label).disabled(entry.disabled);
        item = match entry.icon {
            Some(glyph) if entry.mirrored => item.leading(
                icon(glyph, menu::ICON_SIZE, theme.palette.action.active)
                    .with_transformation(Transformation::scale(size(-1., 1.))),
            ),
            Some(glyph) => item.icon(glyph),
            None => item,
        };
        if let Some(detail) = entry.detail {
            item = item.detail(detail);
        }
        if entry.destructive {
            item = item.destructive();
        }
        let command = entry.command;
        item.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            this.run_menu_command(command.clone(), cx)
        }))
    }

    pub(crate) fn render_menu(
        &self,
        menu: SidebarMenu,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let rows = self.menu_rows(&menu, cx);
        let mut paper = menu::paper(theme);
        if self.of_selection(&menu) {
            paper = paper.max_w(px(SELECTION_MENU_MAX_WIDTH));
        }
        let paper = paper.children(Self::row_elements(rows, theme, cx));
        let sidebar = cx.entity().downgrade();
        let dismiss = move |_: &mut Window, cx: &mut App| {
            let _ = sidebar.update(cx, |this, cx| this.close_menu(cx));
        };
        let popup = menu::popup(menu.position(), dismiss, paper);
        match self.menu_fade(&menu) {
            Some(ms) => popup.fade_in(ms).into_any_element(),
            None => popup.into_any_element(),
        }
    }

    /// Whether `menu` is the one of several selected hosts (`SelectedHostsMenu`).
    fn of_selection(&self, menu: &SidebarMenu) -> bool {
        matches!(menu, SidebarMenu::Host { host, .. } if host.is_saved() && self.menu_selection(host).is_some())
    }

    /// `NestedMenu`: the menu of one host has lists off its rows and fades in over 120 ms
    /// (`HostMenu` of `HostContextMenu.tsx`). It is taken off the page as it closes
    /// (`if (!menu) return null`), so nothing of it fades out. The menu of several selected
    /// hosts is a plain `Menu`, like the sidebar's other menus: there at once.
    pub(crate) fn menu_fade(&self, menu: &SidebarMenu) -> Option<u64> {
        (matches!(menu, SidebarMenu::Host { .. }) && !self.of_selection(menu)).then_some(120)
    }
}
