//! What a window's tabs are made of (port of `client/src/state/tab-state.ts`).
//!
//! The zustand store becomes [`TabsState`]: its fields are the store's state and its methods
//! (in `tabs.rs`) the store's actions, with the same names in snake_case.

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use super::tab_groups::TabGroup;
use super::tab_views::TabView;
use super::workspace_layout::{PaneDirection, PaneNode, PaneTool, Tiling, ViewKind};
use crate::model::{ProfileKind, SessionProfile};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TabStatus {
    Connecting,
    Connected,
    Interrupted,
    Closed,
    /// A tab without a session: the blank chooser (`EmptyTab`) or a view of Muxus (`ViewTab`).
    Idle,
}

/// Multiplexer to attach after a replacement SSH shell is ready
/// (`ReattachMode` in `client/src/connection-recovery.ts`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ReattachMode {
    Tmux,
    Screen,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DisconnectReason {
    Completed,
    Failed,
    Disconnected,
}

/// The host's login sequence while it runs: the current step and what it does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoginSequenceProgress {
    pub step: u32,
    pub steps: u32,
    pub detail: String,
}

/// Which side of a drop target a tab lands on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Edge {
    Before,
    After,
}

/// On a pane that still asks what it should show (`tool: 'new'`): the group it was added to,
/// the tab it was added beside and on which side.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewPane {
    pub group: String,
    pub source: String,
    pub direction: PaneDirection,
}

/// The WSL distribution a local shell runs in, and the home folder there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WslHome {
    pub distribution: String,
    pub home: String,
}

/// Where a file browser is, kept so it is there again after showing another session's files
/// (`SftpPlace` in `client/src/sftp-panel-state.ts`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SftpPlace {
    pub path: String,
    /// Folders open in the tree, by their names within `path`.
    pub expanded: Option<Vec<String>>,
    /// The terminal folder it last went to; absent while it does not follow the terminal.
    pub followed_path: Option<String>,
}

/// A one-based location requested when opening a file (`EditorPosition`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct EditorPosition {
    pub line_number: u32,
    pub column: u32,
}

/// One tab: a session (`SessionTab`), the blank session chooser (`EmptyTab`: no profile and no
/// view) or a view of Muxus itself (`ViewTab`: no profile, `view` set). The last two have the
/// status [`TabStatus::Idle`].
#[derive(Clone, Debug, PartialEq)]
pub struct TerminalTab {
    /// What the pane shows in place of a terminal.
    pub tool: Option<PaneTool>,
    pub id: String,
    pub pane_id: String,
    pub title: String,
    /// The name Muxus gives the tab, while `title` is one the person gave it.
    pub auto_title: Option<String>,
    /// What the far end calls a session that was opened by its address.
    pub program_title: Option<String>,
    pub profile: Option<SessionProfile>,
    /// A tab that shows a view of Muxus itself instead of a session.
    pub view: Option<ViewKind>,
    pub status: TabStatus,
    /// Whether this tab should establish its session when the terminal view mounts.
    pub connect_on_mount: bool,
    /// Live SSH connection id from `ready`; absent for local, Telnet, and serial tabs.
    pub conn_id: Option<String>,
    /// Stable server-side identity for renderer reattachment, including during setup.
    pub terminal_id: Option<String>,
    /// Cross-window transfer awaiting acknowledgement from the source window.
    pub transfer_id: Option<String>,
    /// SFTP file panel docked beside this tab's terminal. Not part of the v0.18 model, where a
    /// file browser is a pane of its own (`tool: files`); the docked panel still reads it.
    pub sftp_open: bool,
    /// Server-advertised capability for the current SSH transport.
    pub sftp_available: Option<bool>,
    /// The session runs the computer's `ssh` program: no features of the built-in client.
    pub system_open_ssh: Option<bool>,
    /// Most recent working directory reported by a live local or remote shell. In WSL, as
    /// Windows names it.
    pub terminal_cwd: Option<String>,
    /// The WSL distribution a local shell runs in, and the home folder there.
    pub wsl: Option<WslHome>,
    /// Explicit opt-out from following the terminal in the attached SFTP panel.
    pub sftp_follow_terminal: Option<bool>,
    /// Where the file browser was left in this session's files.
    pub sftp_place: Option<SftpPlace>,
    /// Monotonic UI signal consumed by the mounted terminal search bar.
    pub search_request: u32,
    /// User-set color flag marking the tab.
    pub color: Option<String>,
    /// Pinned tabs stay grouped at the start of their pane.
    pub pinned: bool,
    /// On a pane that still asks what it should show: where it was added.
    pub new_pane: Option<NewPane>,
    /// Files open in the editor workspace attached to this session.
    pub editor_paths: Vec<String>,
    pub active_editor_path: Option<String>,
    pub editor_position: Option<EditorPosition>,
    /// The open file that is only being looked at: the next one opened by a single click takes
    /// its tab.
    pub preview_editor_path: Option<String>,
    /// The terminal is in front of its open files, which stay loaded behind it.
    pub terminal_shown: Option<bool>,
    /// Durable server-side history state for this live tab.
    pub logging_enabled: Option<bool>,
    pub session_log_id: Option<String>,
    pub logging_warning: Option<String>,
    pub logging_paused: bool,
    pub capture_input: bool,
    /// Plain-text log file the live session is written to.
    pub log_file_path: Option<String>,
    /// Monotonic signal used to reconnect one or many mounted terminal views.
    pub reconnect_request: u32,
    /// Optional multiplexer to attach after the replacement SSH shell is ready.
    pub reconnect_mode: Option<ReattachMode>,
    /// Replacement-group token: the next SSH connection must not multiplex onto
    /// an established transport, but connects sharing the token (one force
    /// reconnect gesture) share one replacement connection. Kept across failed
    /// retries; cleared when a connection succeeds.
    pub fresh_transport: Option<String>,
    /// Most recent connection/end reason, shown without requiring terminal scrollback.
    pub failure_reason: Option<String>,
    pub disconnect_reason: Option<DisconnectReason>,
    /// Tab came from a persisted workspace layout, so stored scrollback may exist.
    pub restored: bool,
    /// The reconnect under way was started by the tab itself after a drop, not by a person.
    pub reconnect_unattended: bool,
    /// The host's login sequence while it runs: the current step and what it does.
    pub login_sequence: Option<LoginSequenceProgress>,
    /// The last stopped paste of the session this tab noted; it moves with the tab to another
    /// window.
    pub paste_stop_noted: Option<u64>,
}

impl TerminalTab {
    /// A tab in its freshly opened state: a session dialing, or a tab without one.
    pub fn fresh(
        id: impl Into<String>,
        pane_id: impl Into<String>,
        title: impl Into<String>,
        profile: Option<SessionProfile>,
    ) -> Self {
        let blank = profile.is_none();
        TerminalTab {
            tool: None,
            id: id.into(),
            pane_id: pane_id.into(),
            title: title.into(),
            auto_title: None,
            program_title: None,
            profile,
            view: None,
            status: if blank {
                TabStatus::Idle
            } else {
                TabStatus::Connecting
            },
            connect_on_mount: !blank,
            conn_id: None,
            terminal_id: None,
            transfer_id: None,
            sftp_open: false,
            sftp_available: None,
            system_open_ssh: None,
            terminal_cwd: None,
            wsl: None,
            sftp_follow_terminal: None,
            sftp_place: None,
            search_request: 0,
            color: None,
            pinned: false,
            new_pane: None,
            editor_paths: Vec::new(),
            active_editor_path: None,
            editor_position: None,
            preview_editor_path: None,
            terminal_shown: None,
            logging_enabled: None,
            session_log_id: None,
            logging_warning: None,
            logging_paused: false,
            capture_input: false,
            log_file_path: None,
            reconnect_request: 0,
            reconnect_mode: None,
            fresh_transport: None,
            failure_reason: None,
            disconnect_reason: None,
            restored: false,
            reconnect_unattended: false,
            login_sequence: None,
            paste_stop_noted: None,
        }
    }

    /// A tab still waiting for the user to choose a session (`isEmptyTab`).
    pub fn is_empty(&self) -> bool {
        self.profile.is_none() && self.view.is_none()
    }

    /// Shared patch for dialing a replacement session into an existing tab. An
    /// unfulfilled fresh-transport request survives retries (the ready handler
    /// clears it on success), so a failed forced dial never falls back silently
    /// onto the very transport it was meant to replace (`reconnectPatch`).
    pub(super) fn apply_reconnect(
        &mut self,
        reattach: Option<ReattachMode>,
        fresh_transport: Option<String>,
        unattended: bool,
    ) {
        let ssh = self
            .profile
            .as_ref()
            .is_some_and(|profile| profile.kind() == ProfileKind::Ssh);
        self.status = TabStatus::Connecting;
        self.reconnect_unattended = unattended;
        self.connect_on_mount = true;
        self.conn_id = None;
        self.terminal_id = None;
        self.transfer_id = None;
        self.reconnect_request += 1;
        self.reconnect_mode = if ssh { reattach } else { None };
        self.fresh_transport = fresh_transport.or(self.fresh_transport.take());
        self.failure_reason = None;
        self.disconnect_reason = None;
    }

    /// What every tab starts from (`tabDefaults`).
    pub(super) fn reset_tab(&mut self) {
        self.search_request = 0;
        self.editor_paths = Vec::new();
        self.logging_paused = false;
        self.capture_input = false;
        self.reconnect_request = 0;
    }

    /// Reset the per-session fields when a new session takes over the tab (`sessionDefaults`).
    pub(super) fn reset_session(&mut self) {
        self.reset_tab();
        self.sftp_open = false;
        self.sftp_available = None;
        self.system_open_ssh = None;
        self.terminal_cwd = None;
        self.active_editor_path = None;
        self.editor_position = None;
        self.preview_editor_path = None;
        self.terminal_shown = None;
        self.logging_enabled = None;
        self.session_log_id = None;
        self.logging_warning = None;
        self.log_file_path = None;
    }
}

/// `TabUpdate`: fields a session may report without changing tab identity, layout or editor
/// state. `None` leaves a field alone; `Some(None)` clears an optional one.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TabPatch {
    pub title: Option<String>,
    pub auto_title: Option<Option<String>>,
    pub program_title: Option<Option<String>>,
    pub status: Option<TabStatus>,
    pub conn_id: Option<Option<String>>,
    pub terminal_id: Option<Option<String>>,
    pub transfer_id: Option<Option<String>>,
    /// The docked file panel of the pre-0.18 window (see [`TerminalTab::sftp_open`]).
    pub sftp_open: Option<bool>,
    pub sftp_available: Option<Option<bool>>,
    pub system_open_ssh: Option<Option<bool>>,
    pub terminal_cwd: Option<Option<String>>,
    pub wsl: Option<Option<WslHome>>,
    pub sftp_follow_terminal: Option<Option<bool>>,
    pub sftp_place: Option<Option<SftpPlace>>,
    pub color: Option<Option<String>>,
    pub logging_enabled: Option<Option<bool>>,
    pub session_log_id: Option<Option<String>>,
    pub logging_warning: Option<Option<String>>,
    pub logging_paused: Option<bool>,
    pub capture_input: Option<bool>,
    pub log_file_path: Option<Option<String>>,
    pub failure_reason: Option<Option<String>>,
    pub disconnect_reason: Option<Option<DisconnectReason>>,
    pub fresh_transport: Option<Option<String>>,
    pub login_sequence: Option<Option<LoginSequenceProgress>>,
    pub paste_stop_noted: Option<Option<u64>>,
}

impl TabPatch {
    /// Apply the patch; whether anything changed. A tab without a session has none of the
    /// session's fields, so those are dropped rather than applied to it.
    pub(super) fn apply(self, tab: &mut TerminalTab) -> bool {
        let session = tab.profile.is_some();
        let mut changed = false;
        macro_rules! set {
            ($field:ident) => {
                if let Some(value) = self.$field
                    && tab.$field != value
                {
                    tab.$field = value;
                    changed = true;
                }
            };
        }
        macro_rules! set_session {
            ($field:ident) => {
                if session {
                    set!($field);
                }
            };
        }
        set!(title);
        set!(auto_title);
        set!(program_title);
        set_session!(status);
        set_session!(conn_id);
        set!(terminal_id);
        set!(transfer_id);
        set_session!(sftp_open);
        set_session!(sftp_available);
        set_session!(system_open_ssh);
        set_session!(terminal_cwd);
        set_session!(wsl);
        set_session!(sftp_follow_terminal);
        set_session!(sftp_place);
        set!(color);
        set!(logging_enabled);
        set!(session_log_id);
        set!(logging_warning);
        set!(logging_paused);
        set!(capture_input);
        set!(log_file_path);
        set!(failure_reason);
        set!(disconnect_reason);
        set!(fresh_transport);
        set!(login_sequence);
        set!(paste_stop_noted);
        changed
    }
}

/// How a reconnect was asked for (`ReconnectOptions`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReconnectOptions {
    pub reattach: Option<ReattachMode>,
    /// The tab redials by itself after a drop; nobody asked for it just now.
    pub unattended: bool,
}

impl From<Option<ReattachMode>> for ReconnectOptions {
    fn from(reattach: Option<ReattachMode>) -> Self {
        ReconnectOptions {
            reattach,
            unattended: false,
        }
    }
}

/// One session of a launched set.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionSetEntry {
    pub profile: SessionProfile,
    pub title: String,
    pub color: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SessionSetLayout {
    Tabs,
    Columns,
    Rows,
    Grid,
}

/// The open tabs all in one pane, or one pane each, stacked or side by side.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TabArrangement {
    Tabs,
    Columns,
    Rows,
}

impl TabArrangement {
    /// The tiling the window keeps for the arrangement: none for tabs in one pane.
    pub fn tiling(self) -> Option<Tiling> {
        match self {
            TabArrangement::Tabs => None,
            TabArrangement::Columns => Some(Tiling::Columns),
            TabArrangement::Rows => Some(Tiling::Rows),
        }
    }
}

impl From<Tiling> for TabArrangement {
    fn from(tiling: Tiling) -> Self {
        match tiling {
            Tiling::Columns => TabArrangement::Columns,
            Tiling::Rows => TabArrangement::Rows,
        }
    }
}

/// Generates tab, pane, split, layout and tab view ids: `<prefix>-<stamp>-<n>`, where the
/// stamp is the creation time in base 36, as the TypeScript does. Tests use
/// [`IdGen::sequential`] for predictable ids. Ids are handed out through a shared reference,
/// so that the functions that work a window out need no exclusive hold on it.
#[derive(Debug)]
pub struct IdGen {
    stamp: Option<String>,
    next: AtomicU64,
}

impl IdGen {
    /// Ids stamped with the current time, unique across windows and restarts.
    pub fn timestamped() -> Self {
        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_millis())
            .unwrap_or_default();
        IdGen {
            stamp: Some(to_base36(millis)),
            next: AtomicU64::new(1),
        }
    }

    /// `<prefix>-1`, `<prefix>-2`, …
    pub fn sequential() -> Self {
        IdGen {
            stamp: None,
            next: AtomicU64::new(1),
        }
    }

    pub fn next(&self, prefix: &str) -> String {
        let n = self.next.fetch_add(1, Ordering::Relaxed);
        match &self.stamp {
            Some(stamp) => format!("{prefix}-{stamp}-{n}"),
            None => format!("{prefix}-{n}"),
        }
    }
}

impl Clone for IdGen {
    fn clone(&self) -> Self {
        IdGen {
            stamp: self.stamp.clone(),
            next: AtomicU64::new(self.next.load(Ordering::Relaxed)),
        }
    }
}

impl PartialEq for IdGen {
    fn eq(&self, other: &Self) -> bool {
        self.stamp == other.stamp
            && self.next.load(Ordering::Relaxed) == other.next.load(Ordering::Relaxed)
    }
}

impl Eq for IdGen {}

impl Default for IdGen {
    fn default() -> Self {
        IdGen::timestamped()
    }
}

pub(super) fn to_base36(mut value: u128) -> String {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if value == 0 {
        return "0".into();
    }
    let mut out = Vec::new();
    while value > 0 {
        out.push(DIGITS[(value % 36) as usize]);
        value /= 36;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

/// The tabs and pane canvas of one window (`TabsState`).
#[derive(Clone, Debug, PartialEq)]
pub struct TabsState {
    /// `None` keeps the independent per-pane tab strips. Otherwise every tab has a pane of its
    /// own, listed here in the order of the one shared strip.
    pub groups: Option<Vec<TabGroup>>,
    /// Group headers change visual and keyboard order, leaving the underlying flat order intact.
    pub group_headers: bool,
    /// All multi-pane layouts, including the ones behind the selected tab. Each is a split.
    pub layouts: Vec<PaneNode>,
    /// The panes on screen, as a tree of the slots of their tabs.
    pub stage: Option<PaneNode>,
    /// The tab views of the window, left to right: one for its tabs, or several side by side
    /// once the row of tabs was split. The one shared strip is made of them. `groups`,
    /// `layouts` and `stage` above are those of the tab view in focus, as are the tab and the
    /// pane in focus, and the canvas shows what every tab view has on screen: all of that
    /// follows from the tab views, and only they are changed. None in a window without tabs,
    /// and none with independent strips.
    pub tab_views: Vec<TabView>,
    /// The tab view in focus.
    pub view_id: String,
    /// Every tab. With independent strips, grouped by pane in strip order.
    pub tabs: Vec<TerminalTab>,
    /// Terminal tabs with output that arrived while they were not visible.
    pub unread_output_ids: HashSet<String>,
    pub root: PaneNode,
    pub active_pane_id: String,
    pub active_id: Option<String>,
    /// Pane temporarily filling the canvas; siblings stay mounted underneath.
    pub zoomed_pane_id: Option<String>,
    /// Tabs kept tiled as they open and close; `None` while new tabs join the focused pane.
    pub tiling: Option<Tiling>,
    /// How many layouts were restored. A tab that was open before starts anew with each, under
    /// the id it had.
    pub restore_count: u32,
    /// The tabs that were in front, the one in front now first (`recentTabIds`).
    pub recent_ids: Vec<String>,
    pub ids: IdGen,
}

impl Default for TabsState {
    fn default() -> Self {
        TabsState::new(IdGen::timestamped())
    }
}

/// A change to the window, as an action hands it to the store (`Partial<TabsState>`). `None`
/// leaves a field as it is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Patch {
    pub groups: Option<Option<Vec<TabGroup>>>,
    pub group_headers: Option<bool>,
    pub layouts: Option<Vec<PaneNode>>,
    pub stage: Option<Option<PaneNode>>,
    pub tab_views: Option<Vec<TabView>>,
    pub view_id: Option<String>,
    pub tabs: Option<Vec<TerminalTab>>,
    pub unread_output_ids: Option<HashSet<String>>,
    pub root: Option<PaneNode>,
    pub active_pane_id: Option<String>,
    pub active_id: Option<Option<String>>,
    pub zoomed_pane_id: Option<Option<String>>,
    pub tiling: Option<Option<Tiling>>,
    pub restore_count: Option<u32>,
}

impl Patch {
    /// This change on top of another (`{...under, ...self}`).
    pub(super) fn over(self, under: Patch) -> Patch {
        Patch {
            groups: self.groups.or(under.groups),
            group_headers: self.group_headers.or(under.group_headers),
            layouts: self.layouts.or(under.layouts),
            stage: self.stage.or(under.stage),
            tab_views: self.tab_views.or(under.tab_views),
            view_id: self.view_id.or(under.view_id),
            tabs: self.tabs.or(under.tabs),
            unread_output_ids: self.unread_output_ids.or(under.unread_output_ids),
            root: self.root.or(under.root),
            active_pane_id: self.active_pane_id.or(under.active_pane_id),
            active_id: self.active_id.or(under.active_id),
            zoomed_pane_id: self.zoomed_pane_id.or(under.zoomed_pane_id),
            tiling: self.tiling.or(under.tiling),
            restore_count: self.restore_count.or(under.restore_count),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamped_ids_are_unique_and_prefixed() {
        let ids = IdGen::timestamped();
        let first = ids.next("tab");
        let second = ids.next("tab");
        assert!(first.starts_with("tab-") && first.ends_with("-1"));
        assert_ne!(first, second);
        assert_eq!(to_base36(0), "0");
        assert_eq!(to_base36(35), "z");
        assert_eq!(to_base36(36), "10");
    }
}
