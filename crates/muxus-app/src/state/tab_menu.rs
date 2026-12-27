//! The menu of a tab (`components/TabContextMenu.tsx`) and what a tab can do about its
//! place in the window (`tabPlacementItems`, `tabViewActions` and `saveSplitAction` of
//! `components/TabPlacement.tsx`), as data: which rows a tab has, in which order, under which
//! submenu, and whether each can be chosen. The window draws the rows and carries out what
//! they name (`ui/tab_menu.rs`).

use super::pane_actions::{can_end_tab_terminal, disconnects_on_close};
use super::session_actions::split_copies_session;
use super::tab_canvas::{
    can_hide_pane, closable_tab_ids_to_right, is_on_screen, tab_layout, tab_view_of,
};
use super::tab_groups::{groups_in_strip, kept_session, tabs_in_strip};
use super::tab_state::{ReattachMode, TabStatus, TabsState, TerminalTab};
use super::tab_strip::split_label;
use super::tab_titles::tab_title_hint;
use super::tab_views::{TabViewPlace, can_move_to_new_view};
use super::tabs::{can_reopen, is_multi_exec_target, is_remote_session_tab};
use super::workspace_layout::{PaneDirection, PaneNode, PaneTool, ViewSide, panes_in_order};
use crate::features::remote_desktop::{SEND_CTRL_ALT_DEL, SEND_CTRL_ALT_DEL_ICON};
use crate::features::rex::tabs::rex_session_tabs;
use crate::features::tmux::names::server_name;
use crate::model::{ProfileKind, SessionProfile};
use muxus_core::js::{js_trim, utf16_len};

/// What the window knows about a tab that the model of the tabs does not hold.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TabMenuFacts {
    /// A split opens the session in focus again (`splitInheritsSession` of the preferences).
    pub split_inherits_session: bool,
    /// The tab's host is a saved one that can be edited (`editableManagedHostForProfile`).
    pub editable_host: bool,
    /// The tab shows a remote desktop that takes keys now (`desktopHandle`).
    pub desktop: bool,
    /// What is typed elsewhere is mirrored into this tab.
    pub multi_exec: bool,
    /// A text file can be sent into the tab's terminal (`canSendTextFile`).
    pub can_send_text_file: bool,
    /// The tab's terminal takes special keys now (`canSendSpecialKey`).
    pub can_send_special_key: bool,
    /// The workspaces are loaded and none is being saved: a split can be saved as one.
    pub can_save_workspace: bool,
    /// The window can end a terminal on the server that keeps it (`closeKeptTab`).
    pub can_end_terminal: bool,
}

/// What choosing a row does. The window carries it out for the tab the menu was opened on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TabMenuAction {
    /// Connect a closed session again, optionally into tmux or screen.
    Reconnect(Option<ReattachMode>),
    Rename,
    Duplicate,
    SetPinned(bool),
    /// A color flag, or none.
    SetColor(Option<String>),
    /// Out of sight, the tab comes to a side of the pane its tab view has in focus.
    PlaceBeside(PaneDirection),
    /// The tab's session again in a pane on that side.
    Split(PaneDirection),
    /// A pane on that side that asks what to show.
    AddPane(PaneDirection),
    /// The pane the tab is shown in is split, from the menu of what it shows (`splitTabPane`).
    SplitPane(PaneDirection),
    ShowAlone,
    HidePane,
    SaveSplit,
    /// With a strip on every pane: the tab moves to a new pane on that side.
    MoveToNewPane(PaneDirection),
    /// To the row of the tab view with this id.
    MoveToView(String),
    MoveToNewView(ViewSide),
    MoveToNewWindow,
    OpenInNewWindow,
    OpenFileBrowser,
    CancelLoginSequence,
    SendCtrlAltDel,
    EditHost,
    ForceReconnect,
    ToggleMultiExec,
    SendTextFile,
    SetLogging(bool),
    LogToFile,
    StopLoggingToFile,
    SaveOutputAsText,
    /// Close every tab of this window that shows the tab's Rex or tmux session.
    DetachSessionTabs,
    /// Close these tabs, asking first where a session would end.
    CloseTabs(Vec<String>),
    /// End the terminal on its server, for everyone.
    EndTerminal,
}

/// One row that can be chosen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabMenuItem {
    pub action: TabMenuAction,
    pub label: String,
    /// The Material icon in the row's icon column.
    pub icon: &'static str,
    /// The command whose keys the row names, where the tab is the one in focus: the keys
    /// act on that tab.
    pub chord: Option<&'static str>,
    /// A dimmer second line.
    pub detail: Option<String>,
    /// How many tabs the row closes, written after its label.
    pub count: Option<usize>,
    pub disabled: bool,
    /// The row ends something for good: its label and icon are in the error color.
    pub destructive: bool,
    /// The icon alone is in the warning color (a tab that mirrors input).
    pub warning_icon: bool,
    /// The icon is turned by 45 degrees (the pin of a pinned tab).
    pub tilted_icon: bool,
}

impl TabMenuItem {
    fn new(action: TabMenuAction, label: impl Into<String>, icon: &'static str) -> Self {
        Self {
            action,
            label: label.into(),
            icon,
            chord: None,
            detail: None,
            count: None,
            disabled: false,
            destructive: false,
            warning_icon: false,
            tilted_icon: false,
        }
    }

    fn chord(mut self, command: Option<&'static str>) -> Self {
        self.chord = command;
        self
    }

    fn detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }
}

/// The submenus of a tab's menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabSubmenu {
    PaneLayout,
    /// "Tab views & windows", or "New window" where there is no tab view to move to or make.
    Windows,
    SessionActions,
}

impl TabSubmenu {
    pub fn icon(self) -> &'static str {
        match self {
            TabSubmenu::PaneLayout => "ViewQuiltOutlined",
            TabSubmenu::Windows => "TabView",
            TabSubmenu::SessionActions => "Terminal",
        }
    }
}

/// One row of a tab's menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TabMenuRow {
    Item(TabMenuItem),
    Divider,
    /// The row of color flags, with the color the tab has.
    Flags {
        color: Option<String>,
    },
    Submenu {
        menu: TabSubmenu,
        label: &'static str,
        rows: Vec<TabMenuRow>,
    },
    /// "Send special key" with its list, which is the terminal's own.
    SpecialKeys,
}

/// The color flags of a tab, in the order of the menu (`FLAGS`), each with its name.
pub use muxus_ui::theme::TAB_FLAGS as FLAGS;
/// What the last choice of the flag row is called.
pub const REMOVE_FLAG: &str = "Remove tab flag";

/// What the pointer is told on a flag: "Flag tab red".
pub fn flag_hint(name: &str) -> String {
    format!("Flag tab {}", name.to_lowercase())
}

/// What choosing a flag sets: the color, or none for the color the tab already has.
pub fn flag_choice(current: Option<&str>, color: Option<&str>) -> Option<String> {
    color
        .filter(|color| Some(*color) != current)
        .map(str::to_owned)
}

/// The tabs the bulk closes of a tab's menu count among (`row` of `TabContextMenu`): the
/// group under a group name, otherwise the row of tabs the tab stands in.
pub fn menu_row<'a>(state: &'a TabsState, tab: &TerminalTab) -> Vec<&'a TerminalTab> {
    if state.groups.is_none() {
        return state.pane_tabs(&tab.pane_id);
    }
    let (groups, stage) = match tab_view_of(state, &tab.id) {
        Some(view) => (view.groups.as_slice(), Some(&view.stage)),
        None => (
            state.groups.as_deref().unwrap_or_default(),
            state.stage.as_ref(),
        ),
    };
    if state.group_headers {
        let group = groups_in_strip(groups, stage, &state.tabs, &Default::default(), None, None)
            .into_iter()
            .find(|group| group.members.iter().any(|member| member.id == tab.id));
        // Under group names the strip has no row of tabs of its own.
        return group.map(|group| group.members).unwrap_or_default();
    }
    tabs_in_strip(groups, &state.tabs, false)
}

/// What a tab can do about its place on screen (`tabPlacementItems`), with the one shared
/// strip: the rows that stand in the menu itself, the ones of "Pane layout", and the ones
/// about tab views.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TabPlacement {
    pub primary: Vec<TabMenuItem>,
    pub layout: Vec<TabMenuItem>,
    pub views: Vec<TabMenuItem>,
}

fn direction_icon(direction: PaneDirection) -> &'static str {
    if direction == PaneDirection::Right {
        "VerticalSplitOutlined"
    } else {
        "HorizontalSplitOutlined"
    }
}

fn split_command(direction: PaneDirection) -> &'static str {
    if direction == PaneDirection::Right {
        "pane.split.right"
    } else {
        "pane.split.down"
    }
}

/// `saveSplitAction`: listed all the same while it cannot be chosen, so that a menu reads
/// alike wherever it is opened.
pub fn save_split_item(can_save: bool) -> TabMenuItem {
    let mut item = TabMenuItem::new(
        TabMenuAction::SaveSplit,
        "Save split as workspace…",
        "SaveAsOutlined",
    );
    item.disabled = !can_save;
    item
}

/// `tabViewActions`: what a tab can do about the tab view it is in: join the row of the tab
/// view beside it, or take a tab view of its own on a side of its own.
pub fn tab_view_items(state: &TabsState, tab_id: &str) -> Vec<TabMenuItem> {
    let views = &state.tab_views;
    let Some(at) = views
        .iter()
        .position(|view| view.groups.iter().any(|group| group.key == tab_id))
    else {
        return Vec::new();
    };
    let sides = [
        (ViewSide::Left, "left", "TabViewLeft"),
        (ViewSide::Right, "right", "TabViewRight"),
    ];
    let mut items = Vec::new();
    for (side, name, icon) in sides {
        let beside = match side {
            ViewSide::Left => at.checked_sub(1).and_then(|index| views.get(index)),
            ViewSide::Right => views.get(at + 1),
        };
        if let Some(beside) = beside {
            items.push(TabMenuItem::new(
                TabMenuAction::MoveToView(beside.id.clone()),
                format!("Move to the tab view on the {name}"),
                icon,
            ));
        }
    }
    for (side, name, icon) in sides {
        let place = TabViewPlace::Beside { side, beside: None };
        if can_move_to_new_view(views, tab_id, &place) {
            items.push(TabMenuItem::new(
                TabMenuAction::MoveToNewView(side),
                format!("Move to a new tab view on the {name}"),
                icon,
            ));
        }
    }
    items
}

/// `tabPlacementItems`: a background tab comes beside the pane in focus, and a visible one
/// splits where it is. When a split would ask what to open, "Add pane" is that split.
pub fn tab_placement(state: &TabsState, tab: &TerminalTab, facts: &TabMenuFacts) -> TabPlacement {
    let directions = [PaneDirection::Right, PaneDirection::Down];
    let views = tab_view_items(state, &tab.id);
    let mut layout = Vec::new();
    if tab_layout(&state.tab_views, &tab.id).is_some() {
        layout.push(save_split_item(facts.can_save_workspace));
    }
    if !is_on_screen(&state.tab_views, &tab.id) {
        let primary = directions
            .into_iter()
            .map(|direction| {
                TabMenuItem::new(
                    TabMenuAction::PlaceBeside(direction),
                    if direction == PaneDirection::Right {
                        "Place right"
                    } else {
                        "Place below"
                    },
                    direction_icon(direction),
                )
            })
            .collect();
        return TabPlacement {
            primary,
            layout,
            views,
        };
    }
    if can_hide_pane(&state.tab_views, &tab.id) {
        layout.insert(
            0,
            TabMenuItem::new(TabMenuAction::ShowAlone, "Show alone", "CropSquareOutlined"),
        );
        layout.insert(
            1,
            TabMenuItem::new(
                TabMenuAction::HidePane,
                "Hide pane",
                "VisibilityOffOutlined",
            ),
        );
    }
    let copies = split_copies_session(Some(tab), facts.split_inherits_session);
    // The keys split the pane in focus.
    let focused = state.active_id.as_deref() == Some(tab.id.as_str());
    let keys = |direction| focused.then(|| split_command(direction));
    let split: Vec<TabMenuItem> = directions
        .into_iter()
        .map(|direction| {
            TabMenuItem::new(
                TabMenuAction::Split(direction),
                split_label(true, direction),
                direction_icon(direction),
            )
            .chord(keys(direction))
        })
        .collect();
    let add: Vec<TabMenuItem> = if tab.profile.is_some() && tab.tool != Some(PaneTool::New) {
        directions
            .into_iter()
            .map(|direction| {
                TabMenuItem::new(
                    TabMenuAction::AddPane(direction),
                    split_label(false, direction),
                    "Add",
                )
                .chord(if copies { None } else { keys(direction) })
            })
            .collect()
    } else {
        Vec::new()
    };
    if copies {
        TabPlacement {
            primary: split,
            layout: add.into_iter().chain(layout).collect(),
            views,
        }
    } else {
        TabPlacement {
            primary: add,
            layout,
            views,
        }
    }
}

/// `SplitMenuItems`: splitting a terminal from its own menu. "Split" while the session is
/// opened again as it is, "Add pane" while the new pane asks what to show; a pane with a strip
/// of its own is split whatever comes to fill it.
pub fn split_menu_items(state: &TabsState, tab: &TerminalTab, inherits: bool) -> Vec<TabMenuItem> {
    let copies = state.groups.is_none() || split_copies_session(Some(tab), inherits);
    // The keys split the pane in focus.
    let focused = state.active_id.as_deref() == Some(tab.id.as_str());
    [PaneDirection::Right, PaneDirection::Down]
        .into_iter()
        .map(|direction| {
            TabMenuItem::new(
                TabMenuAction::SplitPane(direction),
                split_label(copies, direction),
                direction_icon(direction),
            )
            .chord(focused.then(|| split_command(direction)))
        })
        .collect()
}

fn items(rows: Vec<TabMenuItem>) -> impl Iterator<Item = TabMenuRow> {
    rows.into_iter().map(TabMenuRow::Item)
}

/// The rows of a tab's menu, top to bottom (`TabContextMenu`). Empty for a tab that is gone.
pub fn tab_menu(state: &TabsState, tab_id: &str, facts: &TabMenuFacts) -> Vec<TabMenuRow> {
    use TabMenuAction as Do;
    let Some(tab) = state.tab(tab_id) else {
        return Vec::new();
    };
    let profile = tab.profile.as_ref();
    let kind = profile.map(SessionProfile::kind);
    let ssh = kind == Some(ProfileKind::Ssh);
    // The keys a row names act on the tab in focus.
    let focused = state.active_id.as_deref() == Some(tab_id);
    let chord = |command: &'static str| focused.then_some(command);
    let shared = state.groups.is_some();
    let terminal = tab.tool.is_none() && profile.is_some_and(SessionProfile::is_terminal);
    let closed = tab.status == TabStatus::Closed;
    let can_duplicate = profile
        .is_some_and(|profile| tab.tool != Some(PaneTool::New) && (closed || can_reopen(profile)));
    let can_browse = kind == Some(ProfileKind::Local)
        || (ssh
            && matches!(tab.status, TabStatus::Connecting | TabStatus::Connected)
            && tab.sftp_available != Some(false));
    let system_open_ssh = tab.system_open_ssh == Some(true);
    let server = kept_session(profile)
        .filter(|_| tab.tool.is_none())
        .map(|kept| kept.kind);
    let session_tabs: Vec<String> = match server {
        Some(_) => rex_session_tabs(&state.tabs, tab)
            .into_iter()
            .map(|member| member.id.clone())
            .collect(),
        None => Vec::new(),
    };
    let disconnect = disconnects_on_close(tab);
    let row = menu_row(state, tab);
    let others: Vec<String> = row
        .iter()
        .filter(|item| item.id != tab.id && !item.pinned)
        .map(|item| item.id.clone())
        .collect();
    let right = closable_tab_ids_to_right(row.iter().copied(), &tab.id);
    let placement = shared.then(|| tab_placement(state, tab, facts));
    let can_open_window = profile.is_some() && tab.tool.is_none();
    let move_window = TabMenuItem::new(
        Do::MoveToNewWindow,
        "Move to new window",
        "DriveFileMoveOutlined",
    );

    let mut connection: Vec<TabMenuItem> = Vec::new();
    if facts.editable_host {
        connection.push(TabMenuItem::new(Do::EditHost, "Edit host…", "EditOutlined"));
    }
    if closed && ssh {
        for (mode, name) in [
            (ReattachMode::Tmux, "tmux"),
            (ReattachMode::Screen, "screen"),
        ] {
            connection.push(TabMenuItem::new(
                Do::Reconnect(Some(mode)),
                format!("Reconnect + {name}"),
                "Terminal",
            ));
        }
    }
    // Even a closed SSH tab can reuse a shared transport. Force a fresh one.
    if is_remote_session_tab(tab) && (!closed || ssh) {
        connection.push(TabMenuItem::new(
            Do::ForceReconnect,
            "Force reconnect (new connection)",
            "RestartAltOutlined",
        ));
    }
    let logging = terminal && tab.status == TabStatus::Connected && tab.logging_enabled.is_some();

    let mut rows: Vec<TabMenuRow> = Vec::new();
    if closed {
        rows.push(TabMenuRow::Item(TabMenuItem::new(
            Do::Reconnect(None),
            "Reconnect",
            "ReplayOutlined",
        )));
    }
    rows.push(TabMenuRow::Item(TabMenuItem::new(
        Do::Rename,
        "Rename tab…",
        "DriveFileRenameOutline",
    )));
    if can_duplicate {
        rows.push(TabMenuRow::Item(
            TabMenuItem::new(Do::Duplicate, "Duplicate tab", "ContentCopy")
                .chord(chord("tab.duplicate")),
        ));
    }
    let mut pin = TabMenuItem::new(
        Do::SetPinned(!tab.pinned),
        if tab.pinned { "Unpin tab" } else { "Pin tab" },
        "PushPinOutlined",
    );
    pin.tilted_icon = tab.pinned;
    rows.push(TabMenuRow::Item(pin));
    rows.push(TabMenuRow::Flags {
        color: tab.color.clone(),
    });
    rows.push(TabMenuRow::Divider);

    let views = match placement {
        Some(placement) => {
            rows.extend(items(placement.primary));
            if placement.layout.len() > 1 {
                rows.push(TabMenuRow::Submenu {
                    menu: TabSubmenu::PaneLayout,
                    label: "Pane layout",
                    rows: items(placement.layout).collect(),
                });
            } else {
                rows.extend(items(placement.layout));
            }
            placement.views
        }
        None => Vec::new(),
    };
    if !shared && row.len() > 1 {
        for (direction, label) in [
            (PaneDirection::Right, "Move tab to split right"),
            (PaneDirection::Down, "Move tab to split down"),
        ] {
            rows.push(TabMenuRow::Item(TabMenuItem::new(
                Do::MoveToNewPane(direction),
                label,
                direction_icon(direction),
            )));
        }
    }
    if !views.is_empty() || can_open_window {
        let label = if views.is_empty() {
            "New window"
        } else {
            "Tab views & windows"
        };
        let mut inner: Vec<TabMenuRow> = Vec::new();
        if !views.is_empty() {
            inner.extend(items(views));
            inner.push(TabMenuRow::Divider);
        }
        inner.push(TabMenuRow::Item(move_window));
        if can_open_window {
            inner.push(TabMenuRow::Item(
                TabMenuItem::new(
                    Do::OpenInNewWindow,
                    "Open in new window",
                    "OpenInNewOutlined",
                )
                .detail(if server.is_some() {
                    "Keep this tab open here"
                } else {
                    "Start a new session"
                }),
            ));
        }
        rows.push(TabMenuRow::Submenu {
            menu: TabSubmenu::Windows,
            label,
            rows: inner,
        });
    } else {
        rows.push(TabMenuRow::Item(move_window));
    }

    if can_browse || system_open_ssh || terminal || facts.desktop || !connection.is_empty() {
        rows.push(TabMenuRow::Divider);
    }
    if can_browse {
        rows.push(TabMenuRow::Item(TabMenuItem::new(
            Do::OpenFileBrowser,
            "Open file browser",
            "FolderOutlined",
        )));
    } else if system_open_ssh {
        let mut browse =
            TabMenuItem::new(Do::OpenFileBrowser, "Open file browser", "FolderOutlined")
                .detail("Unavailable with system OpenSSH");
        browse.disabled = true;
        rows.push(TabMenuRow::Item(browse));
    }
    if tab.login_sequence.is_some() {
        rows.push(TabMenuRow::Item(
            TabMenuItem::new(
                Do::CancelLoginSequence,
                "Cancel login sequence",
                "LoginOutlined",
            )
            .chord(chord("terminal.cancel-login-sequence")),
        ));
    }
    if facts.desktop {
        rows.push(TabMenuRow::Item(TabMenuItem::new(
            Do::SendCtrlAltDel,
            SEND_CTRL_ALT_DEL,
            SEND_CTRL_ALT_DEL_ICON,
        )));
    }
    if terminal || connection.len() > 1 {
        let divide = !connection.is_empty() && terminal;
        let mut inner: Vec<TabMenuRow> = items(connection).collect();
        if divide {
            inner.push(TabMenuRow::Divider);
        }
        if is_multi_exec_target(tab) {
            let mut mirror = TabMenuItem::new(
                Do::ToggleMultiExec,
                if facts.multi_exec {
                    "Remove from multi-execution"
                } else {
                    "Add to multi-execution"
                },
                "PodcastsOutlined",
            );
            mirror.warning_icon = facts.multi_exec;
            inner.push(TabMenuRow::Item(mirror));
        }
        if terminal && facts.can_send_text_file {
            inner.push(TabMenuRow::Item(
                TabMenuItem::new(Do::SendTextFile, "Send text file…", "UploadFileOutlined")
                    .chord(chord("terminal.send-text-file")),
            ));
        }
        if logging {
            let enabled = tab.logging_enabled == Some(true);
            inner.push(TabMenuRow::Divider);
            inner.push(TabMenuRow::Item(TabMenuItem::new(
                Do::SetLogging(!enabled),
                if enabled {
                    "Stop session logging"
                } else {
                    "Start session logging"
                },
                if enabled {
                    "StopCircleOutlined"
                } else {
                    "PlayCircleOutlineOutlined"
                },
            )));
            inner.push(TabMenuRow::Item(if tab.log_file_path.is_some() {
                TabMenuItem::new(
                    Do::StopLoggingToFile,
                    "Stop logging to file",
                    "StopCircleOutlined",
                )
            } else {
                TabMenuItem::new(Do::LogToFile, "Log session to file…", "EditNoteOutlined")
            }));
        }
        if terminal {
            inner.push(TabMenuRow::Item(
                TabMenuItem::new(
                    Do::SaveOutputAsText,
                    "Save output as text…",
                    "DescriptionOutlined",
                )
                .chord(chord("terminal.save-output")),
            ));
        }
        if let Some(server) = server.filter(|_| session_tabs.len() > 1) {
            inner.push(TabMenuRow::Divider);
            inner.push(TabMenuRow::Item(
                TabMenuItem::new(
                    Do::DetachSessionTabs,
                    format!("Detach all {} tabs in this session", session_tabs.len()),
                    "LinkOff",
                )
                .detail(format!("The {} session keeps running", server_name(server))),
            ));
        }
        rows.push(TabMenuRow::Submenu {
            menu: TabSubmenu::SessionActions,
            label: "Session actions",
            rows: inner,
        });
    } else {
        rows.extend(items(connection));
    }
    if facts.can_send_special_key {
        rows.push(TabMenuRow::SpecialKeys);
    }
    rows.push(TabMenuRow::Divider);

    let close_label = if server.is_some() {
        "Detach tab"
    } else if disconnect {
        "Disconnect and close tab"
    } else {
        "Close tab"
    };
    // With a file in front of the terminal, the keys close the file.
    let closes_tab = tab.active_editor_path.is_none() || tab.terminal_shown == Some(true);
    rows.push(TabMenuRow::Item(
        TabMenuItem::new(
            Do::CloseTabs(vec![tab.id.clone()]),
            close_label,
            if server.is_some() || disconnect {
                "LinkOff"
            } else {
                "Close"
            },
        )
        .chord(chord("tab.close").filter(|_| closes_tab)),
    ));
    for (ids, label, icon) in [
        (others, "Close other tabs", "LayersClearOutlined"),
        (right, "Close tabs to the right", "LastPage"),
    ] {
        if ids.is_empty() {
            continue;
        }
        let mut close = TabMenuItem::new(Do::CloseTabs(Vec::new()), label, icon);
        close.count = Some(ids.len());
        close.action = Do::CloseTabs(ids);
        rows.push(TabMenuRow::Item(close));
    }
    if facts.can_end_terminal && can_end_tab_terminal(tab) {
        let mut end = TabMenuItem::new(Do::EndTerminal, "End terminal…", "StopCircleOutlined");
        end.destructive = true;
        rows.push(TabMenuRow::Item(end));
    }
    rows
}

/// What the question before a split is saved as a workspace says (`saveSplit`).
pub const SAVE_SPLIT_TITLE: &str = "Save split as workspace";
pub const SAVE_SPLIT_NOTE: &str =
    "Only these panes will be saved. Your current workspace will stay open.";
pub const SAVE_SPLIT_LABEL: &str = "Workspace name";
pub const SAVE_SPLIT_CONFIRM: &str = "Save";
/// The longest name a workspace takes, in UTF-16 units as the original counts them.
const WORKSPACE_NAME_LENGTH: usize = 200;

/// The split a tab is tiled in, as the question before it is saved shows it: its layout, and
/// what its panes are called, in their order.
#[derive(Clone, Debug, PartialEq)]
pub struct SplitToSave {
    pub layout: PaneNode,
    pub titles: String,
}

/// `saveSplit`: the split of a tab, or none for a tab that is not tiled with others.
pub fn split_to_save(state: &TabsState, tab_id: &str) -> Option<SplitToSave> {
    let layout = tab_layout(&state.tab_views, tab_id)?.clone();
    let titles: Vec<String> = panes_in_order(&layout)
        .into_iter()
        .filter_map(|pane| state.tab(&pane.id))
        .map(tab_title_hint)
        .collect();
    Some(SplitToSave {
        layout,
        titles: titles.join(" · "),
    })
}

/// What is wrong with the name typed for the workspace (`validate` of `saveSplit`), given
/// the names the workspaces have. None for a name that can be taken, and for none yet.
pub fn split_name_problem<'a>(
    typed: &str,
    taken: impl IntoIterator<Item = &'a str>,
) -> Option<&'static str> {
    let name = js_trim(typed);
    if name.is_empty() {
        return None;
    }
    if utf16_len(name) > WORKSPACE_NAME_LENGTH {
        return Some("Use at most 200 characters.");
    }
    let name = name.to_lowercase();
    taken
        .into_iter()
        .any(|other| other.to_lowercase() == name)
        .then_some("A workspace with this name already exists.")
}

/// What is said once the split is saved.
pub fn split_saved_message(name: &str) -> String {
    format!("Saved workspace “{name}”.")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::state::tab_groups::SplitRequest;
    use crate::state::tab_state::{IdGen, LoginSequenceProgress, SessionSetEntry, TabPatch};

    /// A window with the one shared strip.
    fn shared() -> TabsState {
        let mut state = TabsState::new(IdGen::sequential());
        state.set_grouped(true);
        state
    }

    /// A window with a strip on every pane.
    fn strips() -> TabsState {
        TabsState::with_pane("pane-test", IdGen::sequential())
    }

    fn profile(value: serde_json::Value) -> SessionProfile {
        serde_json::from_value(value).expect("a session profile")
    }

    fn ssh(target: &str) -> SessionProfile {
        crate::model::ssh_profile(target)
    }

    fn patch(state: &mut TabsState, id: &str, patch: TabPatch) {
        state.update(id, patch);
    }

    fn set_status(state: &mut TabsState, id: &str, status: TabStatus) {
        patch(
            state,
            id,
            TabPatch {
                status: Some(status),
                ..TabPatch::default()
            },
        );
    }

    /// A tab with its session connected, in focus.
    fn open(state: &mut TabsState, profile: SessionProfile, title: &str) -> String {
        let id = state.open(profile, title);
        set_status(state, &id, TabStatus::Connected);
        id
    }

    /// A connected pane, beside the tab `beside` names where it names one.
    fn pane(
        state: &mut TabsState,
        profile: SessionProfile,
        tool: Option<PaneTool>,
        beside: Option<(&str, PaneDirection)>,
    ) -> String {
        let entry = SessionSetEntry {
            profile,
            title: "pane".to_owned(),
            color: None,
        };
        let split = beside.map(|(source, direction)| SplitRequest {
            source: source.to_owned(),
            direction,
        });
        let id = state.open_pane(entry, tool, split, None);
        set_status(state, &id, TabStatus::Connected);
        id
    }

    /// What the window knows of a terminal that takes keys.
    fn terminal() -> TabMenuFacts {
        TabMenuFacts {
            split_inherits_session: true,
            can_send_text_file: true,
            can_send_special_key: true,
            can_save_workspace: true,
            can_end_terminal: true,
            ..TabMenuFacts::default()
        }
    }

    /// What the window knows of a tab that is no terminal.
    fn plain() -> TabMenuFacts {
        TabMenuFacts {
            split_inherits_session: true,
            can_save_workspace: true,
            ..TabMenuFacts::default()
        }
    }

    /// The menu as it reads, top to bottom, the rows of a submenu indented under it.
    fn outline(rows: &[TabMenuRow]) -> Vec<String> {
        let mut lines = Vec::new();
        for row in rows {
            match row {
                TabMenuRow::Item(item) => lines.push(match item.count {
                    Some(count) => format!("{} {count}", item.label),
                    None => item.label.clone(),
                }),
                TabMenuRow::Divider => lines.push("---".to_owned()),
                TabMenuRow::Flags { .. } => lines.push("(flags)".to_owned()),
                TabMenuRow::SpecialKeys => lines.push("Send special key >".to_owned()),
                TabMenuRow::Submenu { label, rows, .. } => {
                    lines.push(format!("{label} >"));
                    lines.extend(outline(rows).into_iter().map(|line| format!("  {line}")));
                }
            }
        }
        lines
    }

    /// The row with this label, in the menu or in one of its submenus.
    fn item<'a>(rows: &'a [TabMenuRow], label: &str) -> &'a TabMenuItem {
        fn find<'a>(rows: &'a [TabMenuRow], label: &str) -> Option<&'a TabMenuItem> {
            rows.iter().find_map(|row| match row {
                TabMenuRow::Item(item) if item.label == label => Some(item),
                TabMenuRow::Submenu { rows, .. } => find(rows, label),
                _ => None,
            })
        }
        find(rows, label).unwrap_or_else(|| panic!("no row “{label}” in {:?}", outline(rows)))
    }

    fn has(rows: &[TabMenuRow], label: &str) -> bool {
        outline(rows).iter().any(|line| line.trim() == label)
    }

    fn submenu(rows: &[TabMenuRow], which: TabSubmenu) -> Option<&[TabMenuRow]> {
        rows.iter().find_map(|row| match row {
            TabMenuRow::Submenu { menu, rows, .. } if *menu == which => Some(rows.as_slice()),
            _ => None,
        })
    }

    fn rex(session: &str, block: &str) -> SessionProfile {
        profile(json!({
            "kind": "ssh", "target": "build",
            "environment": { "kind": "rex", "session": session, "block": block },
        }))
    }

    #[test]
    fn a_connected_ssh_tab_alone_has_the_menu_the_documentation_shows() {
        let mut state = shared();
        let id = open(&mut state, ssh("web-01"), "web-01");
        let rows = tab_menu(&state, &id, &terminal());
        assert_eq!(
            outline(&rows),
            [
                "Rename tab…",
                "Duplicate tab",
                "Pin tab",
                "(flags)",
                "---",
                "Split right",
                "Split down",
                "Pane layout >",
                "  Add pane to the right",
                "  Add pane below",
                "New window >",
                "  Move to new window",
                "  Open in new window",
                "---",
                "Open file browser",
                "Session actions >",
                "  Force reconnect (new connection)",
                "  ---",
                "  Add to multi-execution",
                "  Send text file…",
                "  Save output as text…",
                "Send special key >",
                "---",
                "Close tab",
            ]
        );
        // The tab in focus names the keys that act on it.
        assert_eq!(item(&rows, "Duplicate tab").chord, Some("tab.duplicate"));
        assert_eq!(item(&rows, "Split right").chord, Some("pane.split.right"));
        assert_eq!(item(&rows, "Split down").chord, Some("pane.split.down"));
        assert_eq!(item(&rows, "Add pane below").chord, None);
        assert_eq!(
            item(&rows, "Send text file…").chord,
            Some("terminal.send-text-file")
        );
        assert_eq!(
            item(&rows, "Save output as text…").chord,
            Some("terminal.save-output")
        );
        assert_eq!(item(&rows, "Close tab").chord, Some("tab.close"));
        assert_eq!(item(&rows, "Close tab").icon, "Close");
        assert_eq!(
            item(&rows, "Open in new window").detail.as_deref(),
            Some("Start a new session")
        );
        assert_eq!(
            item(&rows, "Pin tab").action,
            TabMenuAction::SetPinned(true)
        );
        assert!(!item(&rows, "Pin tab").tilted_icon);
        assert_eq!(
            item(&rows, "Close tab").action,
            TabMenuAction::CloseTabs(vec![id.clone()])
        );
    }

    #[test]
    fn a_saved_host_can_be_edited_from_the_session_actions() {
        let mut state = shared();
        let id = open(&mut state, ssh("web-01"), "web-01");
        let facts = TabMenuFacts {
            editable_host: true,
            multi_exec: true,
            ..terminal()
        };
        let rows = tab_menu(&state, &id, &facts);
        let session = submenu(&rows, TabSubmenu::SessionActions).expect("the session actions");
        assert_eq!(
            outline(session),
            [
                "Edit host…",
                "Force reconnect (new connection)",
                "---",
                "Remove from multi-execution",
                "Send text file…",
                "Save output as text…",
            ]
        );
        assert!(item(&rows, "Remove from multi-execution").warning_icon);
    }

    #[test]
    fn a_tab_behind_another_comes_beside_the_one_in_focus_and_names_no_keys() {
        let mut state = shared();
        let first = open(&mut state, ssh("a"), "a");
        let second = open(&mut state, ssh("b"), "b");
        let third = open(&mut state, ssh("c"), "c");
        assert_eq!(state.active_id.as_deref(), Some(third.as_str()));
        let rows = tab_menu(&state, &second, &terminal());
        assert_eq!(
            outline(&rows),
            [
                "Rename tab…",
                "Duplicate tab",
                "Pin tab",
                "(flags)",
                "---",
                "Place right",
                "Place below",
                "Tab views & windows >",
                "  Move to a new tab view on the left",
                "  Move to a new tab view on the right",
                "  ---",
                "  Move to new window",
                "  Open in new window",
                "---",
                "Open file browser",
                "Session actions >",
                "  Force reconnect (new connection)",
                "  ---",
                "  Add to multi-execution",
                "  Send text file…",
                "  Save output as text…",
                "Send special key >",
                "---",
                "Close tab",
                "Close other tabs 2",
                "Close tabs to the right 1",
            ]
        );
        for label in ["Duplicate tab", "Send text file…", "Close tab"] {
            assert_eq!(item(&rows, label).chord, None, "{label}");
        }
        assert_eq!(
            item(&rows, "Place right").action,
            TabMenuAction::PlaceBeside(PaneDirection::Right)
        );
        assert_eq!(
            item(&rows, "Close other tabs").action,
            TabMenuAction::CloseTabs(vec![first.clone(), third.clone()])
        );
        assert_eq!(
            item(&rows, "Close tabs to the right").action,
            TabMenuAction::CloseTabs(vec![third])
        );
    }

    #[test]
    fn a_local_shell_browses_its_files_and_has_no_connection_to_force() {
        let mut state = shared();
        let id = open(&mut state, crate::model::local_profile(), "Local");
        let rows = tab_menu(&state, &id, &terminal());
        assert!(has(&rows, "Open file browser"));
        assert_eq!(
            outline(submenu(&rows, TabSubmenu::SessionActions).expect("the session actions")),
            [
                "Add to multi-execution",
                "Send text file…",
                "Save output as text…"
            ]
        );
        assert_eq!(item(&rows, "Close tab").icon, "Close");
    }

    #[test]
    fn a_closed_ssh_tab_reconnects_first_and_offers_tmux_and_screen() {
        let mut state = shared();
        let id = open(&mut state, ssh("web-01"), "web-01");
        set_status(&mut state, &id, TabStatus::Closed);
        let facts = TabMenuFacts {
            can_send_special_key: false,
            can_send_text_file: false,
            ..terminal()
        };
        let rows = tab_menu(&state, &id, &facts);
        assert_eq!(
            outline(&rows),
            [
                "Reconnect",
                "Rename tab…",
                "Duplicate tab",
                "Pin tab",
                "(flags)",
                "---",
                "Split right",
                "Split down",
                "Pane layout >",
                "  Add pane to the right",
                "  Add pane below",
                "New window >",
                "  Move to new window",
                "  Open in new window",
                "---",
                "Session actions >",
                "  Reconnect + tmux",
                "  Reconnect + screen",
                "  Force reconnect (new connection)",
                "  ---",
                "  Save output as text…",
                "---",
                "Close tab",
            ]
        );
        assert_eq!(
            item(&rows, "Reconnect").action,
            TabMenuAction::Reconnect(None)
        );
        assert_eq!(
            item(&rows, "Reconnect + screen").action,
            TabMenuAction::Reconnect(Some(ReattachMode::Screen))
        );
    }

    #[test]
    fn a_console_disconnects_as_its_tab_closes_and_a_serial_line_opens_only_once() {
        let mut state = shared();
        let telnet = open(
            &mut state,
            profile(json!({"kind": "telnet", "host": "router", "port": 23})),
            "router",
        );
        let rows = tab_menu(&state, &telnet, &terminal());
        assert!(!has(&rows, "Open file browser"));
        assert!(has(&rows, "Duplicate tab"));
        let close = item(&rows, "Disconnect and close tab");
        assert_eq!(close.icon, "LinkOff");
        assert_eq!(close.chord, Some("tab.close"));

        let serial = open(
            &mut state,
            profile(json!({
                "kind": "serial", "path": "/dev/ttyUSB0", "baudRate": 115_200, "dataBits": 8,
                "stopBits": 1, "parity": "none", "flowControl": "none",
            })),
            "Console",
        );
        // A serial line is held by the tab that has it: no copy, and no split of the session.
        let rows = tab_menu(&state, &serial, &terminal());
        assert!(!has(&rows, "Duplicate tab"));
        assert!(!has(&rows, "Split right"));
        assert!(has(&rows, "Add pane to the right"));
        assert_eq!(
            item(&rows, "Add pane to the right").chord,
            Some("pane.split.right")
        );
        // Closed, it can be opened again in a tab of its own.
        set_status(&mut state, &serial, TabStatus::Closed);
        assert!(has(
            &tab_menu(&state, &serial, &terminal()),
            "Duplicate tab"
        ));
    }

    #[test]
    fn a_remote_desktop_sends_ctrl_alt_del_while_it_takes_keys() {
        let mut state = shared();
        let id = open(
            &mut state,
            profile(json!({"kind": "rdp", "host": "server", "port": 3389})),
            "server",
        );
        let facts = TabMenuFacts {
            desktop: true,
            ..plain()
        };
        let rows = tab_menu(&state, &id, &facts);
        assert_eq!(
            outline(&rows),
            [
                "Rename tab…",
                "Duplicate tab",
                "Pin tab",
                "(flags)",
                "---",
                "Split right",
                "Split down",
                "Pane layout >",
                "  Add pane to the right",
                "  Add pane below",
                "New window >",
                "  Move to new window",
                "  Open in new window",
                "---",
                "Send Ctrl+Alt+Del",
                "Force reconnect (new connection)",
                "---",
                "Disconnect and close tab",
            ]
        );
        assert_eq!(item(&rows, "Send Ctrl+Alt+Del").icon, "KeyboardOutlined");

        // With a saved host there are two things to do about the connection: they fold.
        let saved = TabMenuFacts {
            editable_host: true,
            ..facts
        };
        let rows = tab_menu(&state, &id, &saved);
        assert_eq!(
            outline(submenu(&rows, TabSubmenu::SessionActions).expect("the session actions")),
            ["Edit host…", "Force reconnect (new connection)"]
        );
        let at = |label: &str| outline(&rows).iter().position(|line| line == label);
        assert!(at("Send Ctrl+Alt+Del") < at("Session actions >"));

        // Closed, it takes no keys, and nothing is left under the windows but closing.
        set_status(&mut state, &id, TabStatus::Closed);
        let rows = tab_menu(&state, &id, &plain());
        assert_eq!(
            outline(&rows)[11..],
            [
                "New window >",
                "  Move to new window",
                "  Open in new window",
                "---",
                "Close tab"
            ]
        );
        assert_eq!(outline(&rows)[0], "Reconnect");
    }

    #[test]
    fn a_management_session_has_its_connection_and_nothing_of_a_terminal() {
        let mut state = shared();
        let id = open(
            &mut state,
            profile(json!({"kind": "netconf", "host": "router", "port": 830})),
            "router",
        );
        let rows = tab_menu(&state, &id, &plain());
        assert_eq!(
            outline(&rows)[13..],
            [
                "---",
                "Force reconnect (new connection)",
                "---",
                "Disconnect and close tab"
            ]
        );
        assert!(submenu(&rows, TabSubmenu::SessionActions).is_none());
    }

    #[test]
    fn a_web_page_closes_like_a_browser_tab() {
        let mut state = shared();
        let id = open(
            &mut state,
            profile(json!({"kind": "web", "url": "https://grafana.internal/"})),
            "Grafana",
        );
        let rows = tab_menu(&state, &id, &plain());
        assert_eq!(
            outline(&rows),
            [
                "Rename tab…",
                "Duplicate tab",
                "Pin tab",
                "(flags)",
                "---",
                "Split right",
                "Split down",
                "Pane layout >",
                "  Add pane to the right",
                "  Add pane below",
                "New window >",
                "  Move to new window",
                "  Open in new window",
                "---",
                "Force reconnect (new connection)",
                "---",
                "Close tab",
            ]
        );
        assert_eq!(item(&rows, "Close tab").icon, "Close");
    }

    #[test]
    fn a_tool_pane_in_a_split_has_the_rows_of_its_pane_and_no_window_of_its_own() {
        let mut state = shared();
        let shell = pane(&mut state, ssh("a"), None, None);
        let files = pane(
            &mut state,
            ssh("a"),
            Some(PaneTool::Files),
            Some((&shell, PaneDirection::Down)),
        );
        let rows = tab_menu(&state, &files, &plain());
        assert_eq!(
            outline(&rows),
            [
                "Rename tab…",
                "Duplicate tab",
                "Pin tab",
                "(flags)",
                "---",
                "Add pane to the right",
                "Add pane below",
                "Pane layout >",
                "  Show alone",
                "  Hide pane",
                "  Save split as workspace…",
                "Tab views & windows >",
                "  Move to a new tab view on the left",
                "  Move to a new tab view on the right",
                "  ---",
                "  Move to new window",
                "---",
                "Open file browser",
                "Force reconnect (new connection)",
                "---",
                "Close tab",
                "Close other tabs 1",
            ]
        );
        assert_eq!(
            item(&rows, "Add pane below").action,
            TabMenuAction::AddPane(PaneDirection::Down)
        );
        assert_eq!(item(&rows, "Add pane below").icon, "Add");
        assert!(!item(&rows, "Save split as workspace…").disabled);

        // The terminal beside it splits its session, and adds a pane under "Pane layout".
        let rows = tab_menu(&state, &shell, &terminal());
        assert_eq!(
            outline(submenu(&rows, TabSubmenu::PaneLayout).expect("the pane layout")),
            [
                "Add pane to the right",
                "Add pane below",
                "Show alone",
                "Hide pane",
                "Save split as workspace…",
            ]
        );
        assert_eq!(item(&rows, "Close tabs to the right").count, Some(1));
    }

    #[test]
    fn a_split_is_saved_only_while_the_workspaces_take_one() {
        let mut state = shared();
        let a = pane(&mut state, ssh("a"), None, None);
        pane(&mut state, ssh("b"), None, Some((&a, PaneDirection::Right)));
        let busy = TabMenuFacts {
            can_save_workspace: false,
            ..terminal()
        };
        let rows = tab_menu(&state, &a, &busy);
        assert!(item(&rows, "Save split as workspace…").disabled);
        assert_eq!(
            item(&rows, "Save split as workspace…").icon,
            "SaveAsOutlined"
        );
        assert_eq!(save_split_item(true).action, TabMenuAction::SaveSplit);
    }

    #[test]
    fn a_pane_that_asks_what_to_show_can_be_neither_copied_nor_split() {
        let mut state = shared();
        let shell = pane(&mut state, ssh("a"), None, None);
        let asking = pane(
            &mut state,
            ssh("a"),
            Some(PaneTool::New),
            Some((&shell, PaneDirection::Right)),
        );
        let rows = tab_menu(&state, &asking, &plain());
        assert!(!has(&rows, "Duplicate tab"));
        assert!(!has(&rows, "Split right"));
        assert!(!has(&rows, "Add pane to the right"));
        assert!(!has(&rows, "Open in new window"));
        assert_eq!(
            outline(submenu(&rows, TabSubmenu::PaneLayout).expect("the pane layout")),
            ["Show alone", "Hide pane", "Save split as workspace…"]
        );
    }

    #[test]
    fn the_views_of_muxus_and_a_new_tab_have_only_their_place_and_their_end() {
        let mut state = shared();
        let hosts = state.open_hosts();
        let alone = [
            "Rename tab…",
            "Pin tab",
            "(flags)",
            "---",
            "Move to new window",
            "---",
            "Close tab",
        ];
        assert_eq!(outline(&tab_menu(&state, &hosts, &plain())), alone);

        let mut state = shared();
        let monitor = state.open_monitor();
        assert_eq!(outline(&tab_menu(&state, &monitor, &plain())), alone);

        let mut state = shared();
        let blank = state.open_empty();
        assert_eq!(outline(&tab_menu(&state, &blank, &plain())), alone);
        assert_eq!(
            item(&tab_menu(&state, &blank, &plain()), "Close tab").chord,
            Some("tab.close")
        );
    }

    #[test]
    fn a_pinned_tab_unpins_and_stays_when_the_others_close() {
        let mut state = shared();
        let a = open(&mut state, ssh("a"), "a");
        let b = open(&mut state, ssh("b"), "b");
        let c = open(&mut state, ssh("c"), "c");
        assert!(state.set_pinned(&c, true));
        // The pinned tab stands first in the row.
        let rows = tab_menu(&state, &c, &terminal());
        let pin = item(&rows, "Unpin tab");
        assert!(pin.tilted_icon);
        assert_eq!(pin.icon, "PushPinOutlined");
        assert_eq!(pin.action, TabMenuAction::SetPinned(false));
        assert_eq!(
            item(&rows, "Close other tabs").action,
            TabMenuAction::CloseTabs(vec![a.clone(), b.clone()])
        );
        assert_eq!(item(&rows, "Close tabs to the right").count, Some(2));
        // For the others it does not count.
        let rows = tab_menu(&state, &a, &terminal());
        assert_eq!(
            item(&rows, "Close other tabs").action,
            TabMenuAction::CloseTabs(vec![b.clone()])
        );
        let rows = tab_menu(&state, &b, &terminal());
        assert!(!has(&rows, "Close tabs to the right"));
    }

    #[test]
    fn a_tab_in_a_second_tab_view_moves_to_the_view_beside_it() {
        let mut state = shared();
        let a = open(&mut state, ssh("a"), "a");
        let b = open(&mut state, ssh("b"), "b");
        assert!(state.move_tab_to_new_view(&b, &TabViewPlace::Edge(ViewSide::Right)));
        let left = state.tab_views[0].id.clone();
        let right = state.tab_views[1].id.clone();

        let rows = tab_menu(&state, &b, &terminal());
        let windows = rows
            .iter()
            .find_map(|row| match row {
                TabMenuRow::Submenu {
                    menu: TabSubmenu::Windows,
                    label,
                    rows,
                } => Some((*label, outline(rows))),
                _ => None,
            })
            .expect("the tab views and windows");
        assert_eq!(windows.0, "Tab views & windows");
        assert_eq!(
            windows.1,
            [
                "Move to the tab view on the left",
                "---",
                "Move to new window",
                "Open in new window",
            ]
        );
        let to_left = item(&rows, "Move to the tab view on the left");
        assert_eq!(to_left.action, TabMenuAction::MoveToView(left));
        assert_eq!(to_left.icon, "TabViewLeft");
        // Each tab view has a row of its own: alone in it, there is nothing else to close.
        assert!(!has(&rows, "Close other tabs"));

        let rows = tab_menu(&state, &a, &terminal());
        let to_right = item(&rows, "Move to the tab view on the right");
        assert_eq!(to_right.action, TabMenuAction::MoveToView(right));
        assert_eq!(to_right.icon, "TabViewRight");
        assert!(!has(&rows, "Move to a new tab view on the right"));

        // With company in its view a tab can also take a view of its own.
        let c = open(&mut state, ssh("c"), "c");
        let rows = tab_menu(&state, &c, &terminal());
        let labels = outline(submenu(&rows, TabSubmenu::Windows).expect("the windows"));
        assert!(labels.contains(&"Move to a new tab view on the left".to_owned()));
        assert_eq!(
            item(&rows, "Move to a new tab view on the right").action,
            TabMenuAction::MoveToNewView(ViewSide::Right)
        );
    }

    #[test]
    fn with_a_strip_on_every_pane_a_tab_moves_to_a_split_of_its_own() {
        let mut state = strips();
        let a = open(&mut state, ssh("a"), "a");
        let b = open(&mut state, ssh("b"), "b");
        let c = open(&mut state, ssh("c"), "c");
        let rows = tab_menu(&state, &b, &terminal());
        assert_eq!(
            outline(&rows),
            [
                "Rename tab…",
                "Duplicate tab",
                "Pin tab",
                "(flags)",
                "---",
                "Move tab to split right",
                "Move tab to split down",
                "New window >",
                "  Move to new window",
                "  Open in new window",
                "---",
                "Open file browser",
                "Session actions >",
                "  Force reconnect (new connection)",
                "  ---",
                "  Add to multi-execution",
                "  Send text file…",
                "  Save output as text…",
                "Send special key >",
                "---",
                "Close tab",
                "Close other tabs 2",
                "Close tabs to the right 1",
            ]
        );
        assert_eq!(
            item(&rows, "Move tab to split down").action,
            TabMenuAction::MoveToNewPane(PaneDirection::Down)
        );
        assert_eq!(
            item(&rows, "Move tab to split right").icon,
            "VerticalSplitOutlined"
        );
        assert_eq!(
            item(&rows, "Close other tabs").action,
            TabMenuAction::CloseTabs(vec![a, c.clone()])
        );

        // The tabs of another pane are not this tab's row, and alone it has no split to make.
        assert!(state.move_tab_to_new_pane(&c, PaneDirection::Right));
        let rows = tab_menu(&state, &c, &terminal());
        assert!(!has(&rows, "Move tab to split right"));
        assert!(!has(&rows, "Close other tabs"));
        let rows = tab_menu(&state, &b, &terminal());
        assert_eq!(item(&rows, "Close other tabs").count, Some(1));
        assert!(!has(&rows, "Close tabs to the right"));
    }

    #[test]
    fn under_group_names_the_closes_count_the_group_of_the_tab() {
        let mut state = shared();
        let first = open(&mut state, ssh("a"), "a");
        let second = open(&mut state, ssh("a"), "a");
        let other = open(&mut state, ssh("b"), "b");
        let rows = tab_menu(&state, &first, &terminal());
        assert_eq!(
            item(&rows, "Close other tabs").action,
            TabMenuAction::CloseTabs(vec![second.clone(), other.clone()])
        );
        state.toggle_group_headers();
        let rows = tab_menu(&state, &first, &terminal());
        assert_eq!(
            item(&rows, "Close other tabs").action,
            TabMenuAction::CloseTabs(vec![second.clone()])
        );
        assert_eq!(
            item(&rows, "Close tabs to the right").action,
            TabMenuAction::CloseTabs(vec![second])
        );
        let rows = tab_menu(&state, &other, &terminal());
        assert!(!has(&rows, "Close other tabs"));
    }

    #[test]
    fn a_terminal_a_server_keeps_detaches_and_can_be_ended() {
        let mut state = shared();
        let one = open(&mut state, rex("s1", "b1"), "build");
        let two = open(&mut state, rex("s1", "b2"), "build");
        for id in [&one, &two] {
            patch(
                &mut state,
                id,
                TabPatch {
                    conn_id: Some(Some("conn".to_owned())),
                    ..TabPatch::default()
                },
            );
        }
        let rows = tab_menu(&state, &two, &terminal());
        let close = item(&rows, "Detach tab");
        assert_eq!(close.icon, "LinkOff");
        assert_eq!(close.chord, Some("tab.close"));
        let end = item(&rows, "End terminal…");
        assert!(end.destructive);
        assert_eq!(end.action, TabMenuAction::EndTerminal);
        assert_eq!(
            outline(&rows).last().map(String::as_str),
            Some("End terminal…")
        );
        let all = item(&rows, "Detach all 2 tabs in this session");
        assert_eq!(all.action, TabMenuAction::DetachSessionTabs);
        assert_eq!(all.detail.as_deref(), Some("The Rex session keeps running"));
        assert_eq!(
            item(&rows, "Open in new window").detail.as_deref(),
            Some("Keep this tab open here")
        );
        let session = outline(submenu(&rows, TabSubmenu::SessionActions).expect("the actions"));
        assert_eq!(
            session[session.len() - 3..],
            [
                "Save output as text…",
                "---",
                "Detach all 2 tabs in this session"
            ]
        );

        // A tmux session is named as one, and a session with one tab has nothing to detach at once.
        let mut state = shared();
        let work = open(
            &mut state,
            profile(json!({
                "kind": "local",
                "environment": { "kind": "tmux", "block": "a", "session": "b" },
            })),
            "work",
        );
        let rows = tab_menu(&state, &work, &terminal());
        assert!(has(&rows, "Detach tab"));
        assert!(has(&rows, "End terminal…"));
        assert!(
            !outline(&rows)
                .iter()
                .any(|line| line.contains("Detach all"))
        );
        open(
            &mut state,
            profile(json!({
                "kind": "local",
                "environment": { "kind": "tmux", "block": "c", "session": "b" },
            })),
            "work",
        );
        let rows = tab_menu(&state, &work, &terminal());
        assert_eq!(
            item(&rows, "Detach all 2 tabs in this session")
                .detail
                .as_deref(),
            Some("The tmux session keeps running")
        );
    }

    #[test]
    fn a_login_sequence_can_be_cancelled_and_logging_started_stopped_and_written_to_a_file() {
        let mut state = shared();
        let id = open(&mut state, ssh("web-01"), "web-01");
        patch(
            &mut state,
            &id,
            TabPatch {
                login_sequence: Some(Some(LoginSequenceProgress {
                    step: 1,
                    steps: 3,
                    detail: String::new(),
                })),
                logging_enabled: Some(Some(false)),
                ..TabPatch::default()
            },
        );
        let rows = tab_menu(&state, &id, &terminal());
        let lines = outline(&rows);
        let at = |label: &str| lines.iter().position(|line| line == label);
        assert!(at("Open file browser") < at("Cancel login sequence"));
        assert!(at("Cancel login sequence") < at("Session actions >"));
        let cancel = item(&rows, "Cancel login sequence");
        assert_eq!(cancel.chord, Some("terminal.cancel-login-sequence"));
        assert_eq!(cancel.icon, "LoginOutlined");
        assert_eq!(
            outline(submenu(&rows, TabSubmenu::SessionActions).expect("the session actions")),
            [
                "Force reconnect (new connection)",
                "---",
                "Add to multi-execution",
                "Send text file…",
                "---",
                "Start session logging",
                "Log session to file…",
                "Save output as text…",
            ]
        );
        assert_eq!(
            item(&rows, "Start session logging").action,
            TabMenuAction::SetLogging(true)
        );

        patch(
            &mut state,
            &id,
            TabPatch {
                logging_enabled: Some(Some(true)),
                log_file_path: Some(Some("/tmp/session.log".to_owned())),
                ..TabPatch::default()
            },
        );
        let rows = tab_menu(&state, &id, &terminal());
        assert_eq!(
            item(&rows, "Stop session logging").action,
            TabMenuAction::SetLogging(false)
        );
        assert_eq!(
            item(&rows, "Stop logging to file").action,
            TabMenuAction::StopLoggingToFile
        );
        // Nothing is logged of a session that is not connected.
        set_status(&mut state, &id, TabStatus::Interrupted);
        assert!(!has(
            &tab_menu(&state, &id, &terminal()),
            "Stop session logging"
        ));
    }

    #[test]
    fn the_file_browser_says_why_it_is_not_there_with_system_openssh() {
        let mut state = shared();
        let id = open(&mut state, ssh("web-01"), "web-01");
        patch(
            &mut state,
            &id,
            TabPatch {
                sftp_available: Some(Some(false)),
                ..TabPatch::default()
            },
        );
        assert!(!has(
            &tab_menu(&state, &id, &terminal()),
            "Open file browser"
        ));
        patch(
            &mut state,
            &id,
            TabPatch {
                system_open_ssh: Some(Some(true)),
                ..TabPatch::default()
            },
        );
        let rows = tab_menu(&state, &id, &terminal());
        let browse = item(&rows, "Open file browser");
        assert!(browse.disabled);
        assert_eq!(
            browse.detail.as_deref(),
            Some("Unavailable with system OpenSSH")
        );
    }

    #[test]
    fn with_a_file_in_front_of_the_terminal_the_keys_close_the_file() {
        let mut state = shared();
        let id = open(&mut state, ssh("web-01"), "web-01");
        let tab = state
            .tabs
            .iter_mut()
            .find(|tab| tab.id == id)
            .expect("the tab");
        tab.active_editor_path = Some("/etc/hosts".to_owned());
        assert_eq!(
            item(&tab_menu(&state, &id, &terminal()), "Close tab").chord,
            None
        );
        let tab = state
            .tabs
            .iter_mut()
            .find(|tab| tab.id == id)
            .expect("the tab");
        tab.terminal_shown = Some(true);
        assert_eq!(
            item(&tab_menu(&state, &id, &terminal()), "Close tab").chord,
            Some("tab.close")
        );
    }

    #[test]
    fn a_flag_is_taken_off_by_choosing_it_again() {
        assert_eq!(FLAGS.len(), 8);
        assert_eq!(flag_hint("Red"), "Flag tab red");
        assert_eq!(
            flag_choice(None, Some("#ef5350")),
            Some("#ef5350".to_owned())
        );
        assert_eq!(
            flag_choice(Some("#42a5f5"), Some("#ef5350")),
            Some("#ef5350".to_owned())
        );
        assert_eq!(flag_choice(Some("#ef5350"), Some("#ef5350")), None);
        assert_eq!(flag_choice(Some("#ef5350"), None), None);

        let mut state = shared();
        let id = open(&mut state, ssh("web-01"), "web-01");
        patch(
            &mut state,
            &id,
            TabPatch {
                color: Some(Some("#66bb6a".to_owned())),
                ..TabPatch::default()
            },
        );
        assert!(
            tab_menu(&state, &id, &terminal()).contains(&TabMenuRow::Flags {
                color: Some("#66bb6a".to_owned())
            })
        );
    }

    #[test]
    fn a_split_saved_as_a_workspace_names_its_panes_and_takes_a_name_that_is_free() {
        let mut state = shared();
        let a = pane(&mut state, ssh("a"), None, None);
        let b = pane(&mut state, ssh("b"), None, Some((&a, PaneDirection::Right)));
        let alone = open(&mut state, ssh("c"), "c");
        let split = split_to_save(&state, &b).expect("the split");
        assert_eq!(split.titles, "pane · pane");
        assert_eq!(panes_in_order(&split.layout).len(), 2);
        assert_eq!(split_to_save(&state, &a), Some(split));
        assert_eq!(split_to_save(&state, &alone), None);

        let taken = ["Workspace 1", "Lab"];
        assert_eq!(split_name_problem("Workspace 2", taken), None);
        assert_eq!(split_name_problem("  ", taken), None);
        assert_eq!(
            split_name_problem(" lab ", taken),
            Some("A workspace with this name already exists.")
        );
        assert_eq!(split_name_problem(&"n".repeat(200), taken), None);
        assert_eq!(
            split_name_problem(&"n".repeat(201), taken),
            Some("Use at most 200 characters.")
        );
        assert_eq!(split_saved_message("Lab"), "Saved workspace “Lab”.");
    }

    #[test]
    fn a_terminal_is_ended_from_the_menu_only_where_the_window_can_end_one() {
        let mut state = shared();
        let id = open(&mut state, rex("s1", "b1"), "build");
        patch(
            &mut state,
            &id,
            TabPatch {
                conn_id: Some(Some("conn".to_owned())),
                ..TabPatch::default()
            },
        );
        assert!(has(&tab_menu(&state, &id, &terminal()), "End terminal…"));
        let cannot = TabMenuFacts {
            can_end_terminal: false,
            ..terminal()
        };
        assert!(!has(&tab_menu(&state, &id, &cannot), "End terminal…"));
    }

    #[test]
    fn a_tab_that_is_gone_has_no_menu() {
        assert!(tab_menu(&shared(), "nothing", &terminal()).is_empty());
    }
    /// `SplitMenuItems`: the terminal's own menu splits its pane, and names the keys only
    /// for the terminal in focus.
    #[test]
    fn the_menu_of_a_terminal_splits_its_pane_or_adds_one() {
        let labels = |items: &[TabMenuItem]| -> Vec<String> {
            items.iter().map(|item| item.label.clone()).collect()
        };
        let mut state = shared();
        let web = open(&mut state, ssh("web-01"), "web-01");
        let tab = state.tab(&web).unwrap();
        let rows = split_menu_items(&state, tab, true);
        assert_eq!(labels(&rows), ["Split right", "Split down"]);
        assert_eq!(rows[0].icon, "VerticalSplitOutlined");
        assert_eq!(rows[1].icon, "HorizontalSplitOutlined");
        assert_eq!(rows[0].chord, Some("pane.split.right"));
        assert_eq!(rows[1].chord, Some("pane.split.down"));
        assert_eq!(
            rows[1].action,
            TabMenuAction::SplitPane(PaneDirection::Down)
        );
        // Without the session opened again, the new pane asks what to show.
        let rows = split_menu_items(&state, tab, false);
        assert_eq!(labels(&rows), ["Add pane to the right", "Add pane below"]);
        // A terminal that is not in focus has no keys of its own.
        let db = open(&mut state, ssh("db-01"), "db-01");
        let rows = split_menu_items(&state, state.tab(&web).unwrap(), true);
        assert_eq!(rows[0].chord, None);
        assert_eq!(
            split_menu_items(&state, state.tab(&db).unwrap(), true)[0].chord,
            Some("pane.split.right")
        );

        // A pane with a strip of its own is split whatever comes to fill it.
        let mut state = strips();
        let web = open(&mut state, ssh("web-01"), "web-01");
        let rows = split_menu_items(&state, state.tab(&web).unwrap(), false);
        assert_eq!(labels(&rows), ["Split right", "Split down"]);
    }

    /// The submenu is called "New window" exactly where the tab has no tab view to move to
    /// or to make (`views.length ? 'Tab views & windows' : 'New window'`): alone in the
    /// window's only tab view, whatever its session is, or in a window with a strip on
    /// every pane, which has no tab views. One more tab in its row is enough for the tab to
    /// take a view of its own, and so is a tab view beside its own to move to.
    #[test]
    fn the_windows_submenu_is_named_after_tab_views_only_where_the_tab_has_one_to_go_to() {
        let called = |state: &TabsState, id: &str| -> &'static str {
            tab_menu(state, id, &terminal())
                .iter()
                .find_map(|row| match row {
                    TabMenuRow::Submenu {
                        menu: TabSubmenu::Windows,
                        label,
                        ..
                    } => Some(*label),
                    _ => None,
                })
                .expect("the submenu of windows")
        };
        let tmux = || {
            profile(json!({
                "kind": "local",
                "environment": { "kind": "tmux", "session": "$0", "block": "%0", "name": "work" },
            }))
        };

        // A terminal that tmux keeps, the only tab of its window.
        let mut state = shared();
        let work = open(&mut state, tmux(), "work");
        assert_eq!(tab_view_items(&state, &work), []);
        assert_eq!(called(&state, &work), "New window");
        let rows = tab_menu(&state, &work, &terminal());
        assert_eq!(
            outline(submenu(&rows, TabSubmenu::Windows).unwrap()),
            ["Move to new window", "Open in new window"]
        );

        // A second tab in the row: each can take a tab view of its own.
        let other = open(&mut state, ssh("web-01"), "web-01");
        for id in [&work, &other] {
            assert_eq!(called(&state, id), "Tab views & windows");
        }
        assert_eq!(
            outline(submenu(&tab_menu(&state, &work, &terminal()), TabSubmenu::Windows).unwrap()),
            [
                "Move to a new tab view on the left",
                "Move to a new tab view on the right",
                "---",
                "Move to new window",
                "Open in new window",
            ]
        );

        // Each alone in a tab view of its own: there is the other view to move to.
        assert!(state.move_tab_to_new_view(&other, &TabViewPlace::Edge(ViewSide::Right)));
        for id in [&work, &other] {
            assert_eq!(called(&state, id), "Tab views & windows");
        }

        // Alone again once the other is closed.
        state.close(&other);
        assert_eq!(called(&state, &work), "New window");

        // A strip on every pane has no tab views at all.
        let mut state = strips();
        let one = open(&mut state, ssh("web-01"), "web-01");
        open(&mut state, ssh("db-01"), "db-01");
        assert_eq!(called(&state, &one), "New window");
    }
}
