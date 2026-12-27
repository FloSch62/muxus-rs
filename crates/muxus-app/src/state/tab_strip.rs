//! What a row of tabs shows and how wide its parts are, apart from how they are painted
//! (`components/TabStrip.tsx`, `GroupControls.tsx`, `TabPaneActions.tsx`, `pane-icons.ts`,
//! `useTabViewport.ts`). The window draws the row from these answers.

use indexmap::IndexMap;
use muxus_core::api::{SavedHostProfile, SshHostEntry};
use muxus_core::environments::SessionServer;
use muxus_ui::theme::tab_style::STICKY_GROUP_WIDTH;

use super::pane_actions::{connection_protocol, group_name, member_name};
use super::session_actions::split_copies_session;
use super::tab_groups::{GroupLayout, Placement, StripGroup, TabLabel, kept_session};
use super::tab_state::{TabStatus, TerminalTab};
use super::tab_titles::{tab_title, tab_title_and_folder, tab_title_hint};
use super::workspace_layout::{PaneDirection, PaneTool, ViewKind};
use crate::features::tmux::names::server_name;
use crate::model::SessionProfile;
use crate::sidebar::kind_icon::{environment_tab_icon, host_kind_icon_name};

/// Which row of tabs is drawn (`stripMode`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StripMode {
    /// The one shared strip, the tabs of each host under its name.
    Grouped,
    /// The one shared strip, every tab on its own.
    Flat,
    /// A pane's own row of tabs.
    Independent,
}

/// `stripMode`: `shared` says the window has the one shared strip, `headers` that it
/// shows the tabs of each host under its name.
pub fn strip_mode(shared: bool, headers: bool) -> StripMode {
    match (shared, headers) {
        (true, true) => StripMode::Grouped,
        (true, false) => StripMode::Flat,
        (false, _) => StripMode::Independent,
    }
}

/// How close to an end of the row a tab may be before the row scrolls it further in
/// (`TAB_SCROLL_EDGE`).
pub const TAB_SCROLL_EDGE: f32 = 36.;

/// `@container (max-width: 560px)`: a row this narrow folds the buttons that split and arrange
/// its pane into "More pane actions".
pub const COMPACT_ACTIONS_WIDTH: f32 = 560.;

/// Whether a row `width` px wide folds its pane's buttons away.
pub fn compact_actions(width: f32) -> bool {
    width > 0. && width <= COMPACT_ACTIONS_WIDTH
}

/// `--tab-room`: what the tabs of a row `client_width` px wide have to share, beside its
/// buttons and the two edges a tab is scrolled in from.
pub fn tab_room(client_width: f32, actions_width: f32) -> f32 {
    (client_width - actions_width - 2. * TAB_SCROLL_EDGE).max(0.)
}

/// A tab of a pane's own row in a window `viewport` px wide: `clamp(128px, 15vw, 190px)`.
pub fn independent_tab_width(viewport: f32) -> f32 {
    (viewport * 0.15).clamp(128., 190.)
}

/// What a tab of the flat strip takes when there is room (`flex: 0 1 176px`).
pub const FLAT_TAB_WIDTH: f32 = 176.;
/// What the end of a row keeps free of tabs (`minWidth: 4` of the spacer).
pub const ROW_END: f32 = 4.;

/// The tabs of the flat strip share the row evenly, each keeping room for an icon and a
/// title: `flex: 0 1 176px; min-width: clamp(96px, var(--tab-room), 128px)`, and in a row
/// under 488px `max-width: clamp(76px, var(--tab-room), 160px)`. `available` is the row without
/// its buttons, `margins` what the tabs leave between them, in all.
pub fn flat_tab_width(count: usize, margins: f32, available: f32, client_width: f32) -> f32 {
    if count == 0 {
        return FLAT_TAB_WIDTH;
    }
    let room = (available - 2. * TAB_SCROLL_EDGE).max(0.);
    let min = room.clamp(96., 128.);
    let max = if client_width < STICKY_GROUP_WIDTH {
        room.clamp(76., 160.).max(min)
    } else {
        FLAT_TAB_WIDTH
    };
    let share = (available - ROW_END - margins) / count as f32;
    share.min(FLAT_TAB_WIDTH).clamp(min, max)
}

/// The least a tab under a group's name is wide.
pub const GROUPED_TAB_MIN: f32 = 76.;

/// The most a tab under a group's name is wide: half the room, which leaves the other half
/// to the name that stays in sight (`clamp(76px, var(--tab-room) / 2, 190px)`), or the room
/// itself in a row too narrow for the name to stay (`clamp(76px, var(--tab-room), 160px)`).
pub fn grouped_tab_max(room: f32, client_width: f32) -> f32 {
    if client_width < STICKY_GROUP_WIDTH {
        room.clamp(GROUPED_TAB_MIN, 160.)
    } else {
        (room / 2.).clamp(GROUPED_TAB_MIN, 190.)
    }
}

/// A tab under a group's name is as wide as what it shows (`content`), within its bounds.
pub fn grouped_tab_width(content: f32, room: f32, client_width: f32) -> f32 {
    content.clamp(GROUPED_TAB_MIN, grouped_tab_max(room, client_width))
}

/// Whether a group's name stays in sight while its tabs scroll beneath it: in a row of 488px
/// or more (`@container (min-width: 488px)`), for a group whose tabs are out.
pub fn header_sticks(client_width: f32, expanded: bool) -> bool {
    expanded && client_width >= STICKY_GROUP_WIDTH
}

/// The most the name of a group that stays in sight takes: half the room for a tab, less the
/// gap after the name (`calc(var(--tab-room) / 2 - 4px)`).
pub fn sticky_header_max(room: f32) -> f32 {
    (room / 2. - 4.).max(0.)
}

/// `--group-inset`: where the name of a group stays, right of the arrow to the earlier tabs
/// when there is one.
pub fn group_inset(can_scroll_left: bool) -> f32 {
    if can_scroll_left { 32. } else { 2. }
}

/// A tab's place in its row, before the row is scrolled.
#[derive(Clone, Debug, PartialEq)]
pub struct Slot {
    pub id: String,
    pub left: f32,
    pub width: f32,
}

/// A group's place in its row: the box around its name and its tabs.
#[derive(Clone, Debug, PartialEq)]
pub struct GroupSlot {
    /// The tab the group has in front, which names it in the model.
    pub front: String,
    pub left: f32,
    pub width: f32,
    /// How wide the cell with its name and its buttons is.
    pub header: f32,
    /// Whether the name stays in sight while the tabs scroll.
    pub sticky: bool,
}

impl GroupSlot {
    /// How far the name is moved to the right to stay in sight (`position: sticky`), in a
    /// row scrolled by `scroll_left` whose names stay `inset` px from its left end. It stops
    /// at the end of its group.
    pub fn header_shift(&self, scroll_left: f32, inset: f32) -> f32 {
        if !self.sticky {
            return 0.;
        }
        let rest = self.left + GROUP_PADDING;
        let room = (self.width - 2. * GROUP_PADDING - self.header).max(0.);
        (scroll_left + inset - rest).clamp(0., room)
    }
}

/// The padding of a group's box, and the gap between its name and each of its tabs.
pub const GROUP_PADDING: f32 = 2.;
/// What a group leaves free after it (`m: 2px 6px 2px 0`).
pub const GROUP_MARGIN: f32 = 6.;
/// What a tab that stands on its own in the shared strip leaves free after it (`mr: 0.5`).
pub const TAB_MARGIN: f32 = 4.;

/// A row of tabs laid out: where each tab and each group is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RowLayout {
    pub tabs: Vec<Slot>,
    pub groups: Vec<GroupSlot>,
    /// How wide the tabs are in all, with what they leave free between and after them.
    pub width: f32,
}

/// What a row holds, in order, as wide as each part asks to be.
#[derive(Clone, Debug, PartialEq)]
pub enum RowItem {
    /// A tab on its own, and what it leaves free after it.
    Tab { id: String, width: f32, margin: f32 },
    /// The tabs of a host under its name.
    Group {
        front: String,
        header: f32,
        sticky: bool,
        tabs: Vec<(String, f32)>,
    },
}

impl RowLayout {
    /// Lay the parts of a row out side by side.
    pub fn of(items: &[RowItem]) -> Self {
        let mut row = RowLayout::default();
        let mut left = 0.;
        for item in items {
            match item {
                RowItem::Tab { id, width, margin } => {
                    row.tabs.push(Slot {
                        id: id.clone(),
                        left,
                        width: *width,
                    });
                    left += width + margin;
                }
                RowItem::Group {
                    front,
                    header,
                    sticky,
                    tabs,
                } => {
                    let start = left;
                    left += GROUP_PADDING + header;
                    for (id, width) in tabs {
                        left += GROUP_PADDING;
                        row.tabs.push(Slot {
                            id: id.clone(),
                            left,
                            width: *width,
                        });
                        left += width;
                    }
                    left += GROUP_PADDING;
                    row.groups.push(GroupSlot {
                        front: front.clone(),
                        left: start,
                        width: left - start,
                        header: *header,
                        sticky: *sticky,
                    });
                    left += GROUP_MARGIN;
                }
            }
        }
        row.width = left;
        row
    }

    pub fn tab(&self, id: &str) -> Option<&Slot> {
        self.tabs.iter().find(|slot| slot.id == id)
    }

    /// The group whose box a tab stands in.
    pub fn group_of(&self, id: &str) -> Option<&GroupSlot> {
        let slot = self.tab(id)?;
        self.groups
            .iter()
            .find(|group| slot.left >= group.left && slot.left < group.left + group.width)
    }

    /// The row as the slides take it (`features::notices::tab_strip::TabSlides`): every tab
    /// with its width, and between them what keeps each at its place.
    pub fn slide_order(&self) -> Vec<(String, f32)> {
        let mut order = Vec::with_capacity(self.tabs.len() * 2);
        let mut at = 0.;
        for (index, slot) in self.tabs.iter().enumerate() {
            if slot.left > at {
                // No tab is called this: a gap never slides.
                order.push((format!("\u{1}{index}"), slot.left - at));
            }
            order.push((slot.id.clone(), slot.width));
            at = slot.left + slot.width;
        }
        order
    }
}

/// The row without its buttons as `revealTab` reads it: the page gives it whole pixels, the
/// row's `clientWidth` less the buttons' `offsetWidth`.
pub fn reveal_room(client_width: f32, actions_width: f32) -> f32 {
    (client_width.round() - actions_width.round()).max(0.)
}

/// How long the accent's line under a row of tabs takes to come and to go
/// (`transition: box-shadow` of the row, `theme.transitions.duration.shortest`).
pub const ROW_LINE_FADE_MS: f32 = 150.;

/// The accent's line under a row of tabs that would open what is dragged over it, on its way
/// in or out: how much of it showed when it set off, how much it is going to show, and how
/// long that takes. A line that turns around before it has arrived goes back from where it
/// is and takes as much less time as it has less way to go, as a page's transition does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RowLineFade {
    from: f32,
    to: f32,
    lasts_ms: f32,
}

impl RowLineFade {
    /// From `shown` of the line (0 none, 1 all of it) toward all of it, or toward none.
    pub fn toward(lit: bool, shown: f32) -> Self {
        let (from, to) = (shown.clamp(0., 1.), if lit { 1. } else { 0. });
        Self {
            from,
            to,
            lasts_ms: ROW_LINE_FADE_MS * (to - from).abs(),
        }
    }

    /// Whether the line is coming.
    pub fn lit(&self) -> bool {
        self.to > 0.
    }

    /// Whether the line has arrived `elapsed_ms` after it set off.
    pub fn over(&self, elapsed_ms: f32) -> bool {
        elapsed_ms >= self.lasts_ms
    }

    /// How much of the line shows `elapsed_ms` after it set off. `ease` is the timing
    /// function of the transition.
    pub fn amount(&self, elapsed_ms: f32, ease: impl Fn(f32) -> f32) -> f32 {
        if self.over(elapsed_ms) {
            return self.to;
        }
        let along = ease((elapsed_ms / self.lasts_ms).clamp(0., 1.));
        self.from + (self.to - self.from) * along
    }
}

/// How high the line under a row is with `amount` of the accent's line showing: from the
/// row's own line (`rest`: 1px inside a pane, none on the canvas) to the accent's 2px
/// (`inset 0 -1px` to `inset 0 -2px`).
pub fn row_line_height(rest: f32, amount: f32) -> f32 {
    rest + (2. - rest) * amount.clamp(0., 1.)
}

/// How wide the offer to take a tab out of its split is. It lies over the buttons at the end
/// of the tab's row, which are `actions_width` wide with the line on their left
/// (`TileDropHint`: `width: 'calc(100% - 4px)'` of the box inside that line, and
/// `minWidth: 94`).
pub fn separate_hint_width(actions_width: f32) -> f32 {
    (actions_width - 1. - 4.).max(94.)
}

/// What a group's name that stays in sight covers of its row on the left, as `revealTab`
/// reads it: the name's `offsetWidth` and the 4px after it.
pub fn reveal_inset(header: f32) -> f32 {
    header.round() + 4.
}

/// `revealTab`: where a row has to be scrolled to for a tab (or the name of its group) at
/// `left`, `width` px wide, to show with room to spare, or `None` when it shows already.
/// `available` is the row without its buttons ([`reveal_room`]), `inset` what a group's name
/// that stays in sight covers of it on the left ([`reveal_inset`]).
///
/// The tab is read as the page gives it, in whole pixels (`offsetLeft`, and `offsetWidth`
/// from the pixel its left edge is at to the one its right edge is at), whatever fraction it
/// is laid out at: so the row comes to rest where the client's does, and not a fraction of a
/// pixel beside it.
pub fn reveal_scroll(
    scroll_left: f32,
    available: f32,
    left: f32,
    width: f32,
    inset: f32,
) -> Option<f32> {
    let (left, width) = (left.round(), (left + width).round() - left.round());
    let edge = TAB_SCROLL_EDGE.min(((available - width) / 2.).max(0.));
    let visible_left = scroll_left + edge + inset;
    let visible_right = scroll_left + available - edge;
    let right = left + width;
    if left < visible_left {
        Some((left - edge - inset).max(0.))
    } else if right > visible_right {
        Some(right - available + edge)
    } else {
        None
    }
}

/// What a tab is called in its row: among the tabs of its host under the host's name, with
/// what Muxus calls it beside a name of the person's own in the flat strip, and by its title
/// alone in a pane's own row.
pub fn strip_title(tab: &TerminalTab, mode: StripMode) -> String {
    match mode {
        StripMode::Grouped => member_name(tab, None),
        StripMode::Flat => tab_title_hint(tab),
        StripMode::Independent => tab_title(tab).to_owned(),
    }
}

/// "Tiled with …": the other tabs of the split a tab is shown in.
pub fn tiled_with(
    tab: &TerminalTab,
    label: Option<&TabLabel>,
    tabs: &[TerminalTab],
) -> Option<String> {
    let tile = label?.tile.as_ref()?;
    let partners: Vec<String> = tile
        .members
        .iter()
        .filter(|id| **id != tab.id)
        .filter_map(|id| tabs.iter().find(|other| other.id == *id))
        .map(|other| {
            let name = tab_title_hint(other);
            let host = group_name(other);
            if other.auto_title.is_some() && !name.contains(&host) {
                format!("{name} ({host})")
            } else {
                name
            }
        })
        .collect();
    Some(format!("Tiled with {}", partners.join(", ")))
}

/// What the pointer is told over a tab's title: what it is called with its folder, and the
/// split it is part of.
pub fn tab_hint(tab: &TerminalTab, label: Option<&TabLabel>, tabs: &[TerminalTab]) -> String {
    let mut hint = tab_title_and_folder(tab);
    if let Some(related) = tiled_with(tab, label, tabs) {
        hint.push('\n');
        hint.push_str(&related);
    }
    hint
}

/// What a tab says of itself to someone who cannot see it (`aria-label`).
pub fn tab_description(
    tab: &TerminalTab,
    mode: StripMode,
    label: Option<&TabLabel>,
    tabs: &[TerminalTab],
    unread: bool,
) -> String {
    let mut parts = vec![strip_title(tab, mode)];
    parts.extend(tiled_with(tab, label, tabs));
    if label
        .and_then(|label| label.tile.as_ref())
        .is_some_and(|tile| tile.visible)
    {
        parts.push("visible pane".into());
    }
    if tab.pinned {
        parts.push("pinned".into());
    }
    if unread {
        parts.push("new terminal output".into());
    }
    parts.join(", ")
}

/// `tabStatusLabel`: the state of a tab in words.
pub fn tab_status_label(tab: &TerminalTab) -> String {
    if let Some(view) = tab.view {
        return view.details().to_owned();
    }
    if tab.profile.is_none() {
        return "Choose a session".into();
    }
    let reason = || tab.failure_reason.clone();
    match tab.status {
        TabStatus::Connected => "Connected".into(),
        TabStatus::Connecting => "Connecting".into(),
        TabStatus::Interrupted => reason().unwrap_or_else(|| "Connection interrupted".into()),
        TabStatus::Closed => reason().unwrap_or_else(|| "Disconnected".into()),
        TabStatus::Idle => "Ready".into(),
    }
}

/// What is off with a tab's connection (`troubleDot`). A connected tab, the ordinary case,
/// shows nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// The session is interrupted.
    Warning,
    /// The session is gone.
    Error,
}

pub fn trouble(status: TabStatus) -> Option<Trouble> {
    match status {
        TabStatus::Interrupted => Some(Trouble::Warning),
        TabStatus::Closed => Some(Trouble::Error),
        _ => None,
    }
}

/// An icon of a tab: one of the app's own by its name under `assets/icons`, its host's, or
/// the mark of the server that keeps its session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TabGlyph {
    Icon(&'static str),
    /// The icon the person chose for the host, or else the one of its kind of connection.
    Host {
        chosen: Option<String>,
        kind: &'static str,
    },
    /// The mark of a Rex or tmux session (`EnvironmentLogo`), in its own colors.
    Kept(SessionServer),
}

impl TabGlyph {
    /// The drawing of a mark in its own colors, by its path among the assets.
    pub fn logo_asset(server: SessionServer, dark: bool) -> &'static str {
        match (server, dark) {
            (SessionServer::Rex, false) => "icons/env-rex.svg",
            (SessionServer::Rex, true) => "icons/env-rex-dark.svg",
            (SessionServer::Tmux, false) => "icons/env-tmux.svg",
            (SessionServer::Tmux, true) => "icons/env-tmux-dark.svg",
        }
    }
}

/// `toolIcons`: the tools a host offers beside its terminals, as the sidebar's rail draws them.
pub fn tool_icon(tool: PaneTool) -> &'static str {
    match tool {
        PaneTool::Files => "FolderOutlined",
        PaneTool::Ports => "SwapHorizOutlined",
        PaneTool::Git => "SourceControl",
        PaneTool::Workloads => "ViewInArOutlined",
        PaneTool::Stats => "MonitorHeartOutlined",
        PaneTool::New => "Add",
    }
}

/// `viewTabIcon`: the icon of a tab without a session, one of Muxus's own views or a tab
/// still to be filled.
pub fn view_tab_icon(view: Option<ViewKind>) -> &'static str {
    match view {
        Some(ViewKind::Monitor) => "MonitorHeartOutlined",
        Some(ViewKind::Hosts) => "GridViewOutlined",
        None => "Add",
    }
}

/// `paneIcon`: the icon of a pane inside its group, which is what the pane holds. Which
/// host or session it belongs to is the group's name to say.
pub fn pane_icon(profile: &SessionProfile, tool: Option<PaneTool>) -> &'static str {
    if let Some(tool) = tool {
        return tool_icon(tool);
    }
    if !matches!(profile, SessionProfile::Local(_) | SessionProfile::Ssh(_)) {
        return host_kind_icon_name(profile.kind());
    }
    // A terminal of a Rex or tmux session is a terminal like any other.
    if kept_session(Some(profile)).is_some() {
        return "Terminal";
    }
    environment_tab_icon(profile).unwrap_or("Terminal")
}

/// `TabMark` and `tabIcon`: the icon of a tab, in its row and on the heading of its pane: the
/// mark of a Rex or tmux session, else its host's. Under a group's name (`grouped`) the name
/// says the host, and the tab what its pane holds.
pub fn tab_icon(
    tab: &TerminalTab,
    grouped: bool,
    hosts: &[SshHostEntry],
    profiles: &[SavedHostProfile],
) -> TabGlyph {
    let Some(profile) = &tab.profile else {
        return TabGlyph::Icon(view_tab_icon(tab.view));
    };
    if grouped {
        return TabGlyph::Icon(pane_icon(profile, tab.tool));
    }
    if let Some(tool) = tab.tool {
        return TabGlyph::Icon(tool_icon(tool));
    }
    if let Some(kept) = kept_session(Some(profile)) {
        return TabGlyph::Kept(kept.kind);
    }
    if let Some(icon) = environment_tab_icon(profile) {
        return TabGlyph::Icon(icon);
    }
    if matches!(profile, SessionProfile::Local(_)) {
        return TabGlyph::Icon("Terminal");
    }
    session_host_icon(profile, hosts, profiles)
}

/// The icon of a tab in the list of every tab of a row (`AllTabsMenu`): what it connects to,
/// whatever its pane holds.
pub fn list_icon(
    tab: &TerminalTab,
    hosts: &[SshHostEntry],
    profiles: &[SavedHostProfile],
) -> TabGlyph {
    let Some(profile) = &tab.profile else {
        return TabGlyph::Icon(view_tab_icon(tab.view));
    };
    if let Some(icon) = environment_tab_icon(profile) {
        return TabGlyph::Icon(icon);
    }
    if matches!(profile, SessionProfile::Local(_)) {
        return TabGlyph::Icon("Terminal");
    }
    session_host_icon(profile, hosts, profiles)
}

/// `useSessionHostIcon`: the icon of the host a session was opened from. It is read from the
/// host lists rather than kept on the tab, so giving a host another icon changes its open
/// sessions too.
pub fn session_host_icon(
    profile: &SessionProfile,
    hosts: &[SshHostEntry],
    profiles: &[SavedHostProfile],
) -> TabGlyph {
    let chosen = match (profile.profile_id().filter(|id| !id.is_empty()), profile) {
        (Some(id), _) => profiles
            .iter()
            .find(|saved| saved.id == id)
            .and_then(|saved| saved.metadata.icon.clone()),
        (None, SessionProfile::Ssh(ssh)) if ssh.use_config != Some(false) => hosts
            .iter()
            // The last host that names the alias has the say, as a map filled in order has.
            .filter(|host| host.aliases.contains(&ssh.target))
            .filter_map(|host| host.metadata.as_ref()?.icon.clone())
            .next_back(),
        _ => None,
    };
    TabGlyph::Host {
        chosen: chosen.filter(|icon| !icon.is_empty()),
        kind: host_kind_icon_name(profile.kind()),
    }
}

/// What a group is, at a glance (`GroupMark`): the mark of the Rex or tmux session it shows,
/// this computer for local terminals, else the icon of its host. `None` for a tab without a
/// session, which is no group.
pub fn group_glyph(
    tab: &TerminalTab,
    hosts: &[SshHostEntry],
    profiles: &[SavedHostProfile],
) -> Option<TabGlyph> {
    let profile = tab.profile.as_ref()?;
    if let Some(kept) = kept_session(Some(profile)) {
        return Some(TabGlyph::Kept(kept.kind));
    }
    Some(match profile {
        SessionProfile::Local(_) => TabGlyph::Icon("ComputerOutlined"),
        _ => session_host_icon(profile, hosts, profiles),
    })
}

/// What kind of group this is, after its name: "web-01 · SSH".
pub fn group_kind(tab: &TerminalTab) -> String {
    if let Some(kept) = kept_session(tab.profile.as_ref()) {
        return format!("{} session", server_name(kept.kind));
    }
    match connection_protocol(tab.profile.as_ref()) {
        Some(protocol) => protocol.to_owned(),
        None if matches!(tab.profile, Some(SessionProfile::Local(_))) => "Local terminals".into(),
        None => "SSH".into(),
    }
}

/// A group's name with its kind, as the pointer and a screen reader are told.
pub fn group_hint(tab: &TerminalTab) -> String {
    format!("{} · {}", group_name(tab), group_kind(tab))
}

/// What the tabs of a host can do together about their place on screen (`groupActions`).
/// The first is also the button beside the group's name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupAction {
    PlaceRight,
    PlaceBelow,
    Hide,
    ShowAlone,
}

impl GroupAction {
    pub fn label(self) -> &'static str {
        match self {
            GroupAction::PlaceRight => "Place right",
            GroupAction::PlaceBelow => "Place below",
            GroupAction::Hide => "Hide",
            GroupAction::ShowAlone => "Show alone",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            GroupAction::PlaceRight => "VerticalSplitOutlined",
            GroupAction::PlaceBelow => "HorizontalSplitOutlined",
            GroupAction::Hide => "VisibilityOffOutlined",
            GroupAction::ShowAlone => "CropSquareOutlined",
        }
    }
}

/// `groupActions`: out of sight, a tab of the group comes to a side of the pane in focus; in
/// a split, the group's panes leave the screen or have it to themselves.
pub fn group_actions(placement: Placement) -> &'static [GroupAction] {
    match placement {
        Placement::Background => &[GroupAction::PlaceRight, GroupAction::PlaceBelow],
        Placement::Single => &[],
        Placement::Split => &[GroupAction::Hide, GroupAction::ShowAlone],
    }
}

/// What the button beside a group's name says it does.
pub fn group_action_hint(group: &StripGroup<'_>, name: &str) -> String {
    if group.placement == Placement::Background {
        format!("Place {name} right")
    } else {
        format!("Hide {name}")
    }
}

/// `splitLabel`: a split that opens the session again says so, one that asks what to open is
/// "Add pane".
pub fn split_label(copies: bool, direction: PaneDirection) -> &'static str {
    match (direction, copies) {
        (PaneDirection::Right, true) => "Split right",
        (PaneDirection::Right, false) => "Add pane to the right",
        (_, true) => "Split down",
        (_, false) => "Add pane below",
    }
}

/// The layouts "Pane layout" offers (`LAYOUTS`), each from a number of panes on.
pub const LAYOUTS: [(GroupLayout, &str, usize); 5] = [
    (GroupLayout::Columns, "Columns", 2),
    (GroupLayout::Rows, "Rows", 2),
    (GroupLayout::Grid, "Grid", 4),
    (GroupLayout::Left, "Main left", 3),
    (GroupLayout::Right, "Main right", 3),
];

/// The layouts offered to `count` panes.
pub fn layouts_for(count: usize) -> impl Iterator<Item = (GroupLayout, &'static str)> {
    LAYOUTS
        .into_iter()
        .filter(move |(_, _, from)| count >= *from)
        .map(|(mode, label, _)| (mode, label))
}

/// What the buttons at the end of a row of the shared strip are (`GroupActions`).
#[derive(Clone, Debug, PartialEq)]
pub struct RowActions {
    /// The tab in focus when it is a session: what is split, as the keys split it.
    pub session: Option<String>,
    /// A split opens that session again, rather than ask what to open.
    pub copies: bool,
    /// How many panes the row's tab view shows, when "Pane layout" has something to arrange.
    pub laid_out: Option<usize>,
    /// The pane that fills its tab view for now, and can be put back.
    pub zoomed: Option<String>,
}

/// `GroupActions` for the row whose tab in focus is `front` and whose tab view shows
/// `stage_panes` panes, of which `zoomed` fills it.
pub fn row_actions(
    front: Option<&TerminalTab>,
    stage_panes: usize,
    zoomed: Option<&str>,
    inherits: bool,
) -> RowActions {
    let session = front.filter(|tab| tab.profile.is_some() && tab.tool != Some(PaneTool::New));
    let laid_out = (front.is_some() && stage_panes > 1).then_some(stage_panes);
    RowActions {
        session: session.map(|tab| tab.id.clone()),
        copies: split_copies_session(session, inherits),
        laid_out,
        zoomed: laid_out.and(zoomed).map(str::to_owned),
    }
}

/// A group's label shows its host's color, so a tab under it shows only a color of its own.
pub fn color_in_group<'a>(tab: &'a TerminalTab, group_color: Option<&str>) -> Option<&'a str> {
    tab.color
        .as_deref()
        .filter(|color| Some(*color) != group_color)
}

/// The numbers the tabs of a window have, for the keys that go to them.
pub fn tab_number(labels: &IndexMap<String, TabLabel>, id: &str) -> Option<usize> {
    labels.get(id).map(|label| label.number)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{local_profile, ssh_profile};

    fn tab(id: &str, profile: Option<SessionProfile>) -> TerminalTab {
        TerminalTab::fresh(id, "pane", id, profile)
    }

    #[test]
    fn the_row_is_grouped_flat_or_a_panes_own() {
        assert_eq!(strip_mode(true, true), StripMode::Grouped);
        assert_eq!(strip_mode(true, false), StripMode::Flat);
        assert_eq!(strip_mode(false, true), StripMode::Independent);
        assert_eq!(strip_mode(false, false), StripMode::Independent);
    }

    #[test]
    fn a_narrow_row_folds_its_panes_buttons_away() {
        assert!(!compact_actions(0.));
        assert!(compact_actions(560.));
        assert!(!compact_actions(561.));
    }

    #[test]
    fn the_room_is_the_row_without_its_buttons_and_two_edges() {
        // The row of the overview: 1081px, with the buttons of the shared strip.
        assert_eq!(tab_room(1081., 149.5), 859.5);
        assert_eq!(tab_room(200., 149.5), 0.);
    }

    #[test]
    fn tabs_of_a_panes_own_row_narrow_with_the_window_between_their_bounds() {
        assert_eq!(independent_tab_width(1420.), 190.);
        assert_eq!(independent_tab_width(1000.), 150.);
        assert_eq!(independent_tab_width(600.), 128.);
    }

    #[test]
    fn flat_tabs_share_the_row_evenly() {
        // Room for all: each takes its 176px.
        assert_eq!(flat_tab_width(4, 16., 931.5, 1081.), 176.);
        // Seven do not fit at that: they share what there is.
        let shared = flat_tab_width(7, 28., 931.5, 1081.);
        assert!((shared - (931.5 - 4. - 28.) / 7.).abs() < 0.001);
        assert!(shared < 176. && shared > 128.);
        // Twelve would be narrower than a tab may get: the row scrolls.
        assert_eq!(flat_tab_width(12, 48., 931.5, 1081.), 128.);
    }

    #[test]
    fn flat_tabs_keep_room_for_an_icon_in_a_narrow_row() {
        // 300px, 118px of buttons: 110px of room is the least a tab takes.
        assert_eq!(flat_tab_width(3, 12., 182., 300.), 110.);
        // Hardly any room: 96px.
        assert_eq!(flat_tab_width(3, 12., 120., 240.), 96.);
        // One tab in a narrow row is no wider than 160px, or than its room.
        assert_eq!(flat_tab_width(1, 4., 300., 420.), 160.);
        assert_eq!(flat_tab_width(1, 4., 212., 330.), 140.);
    }

    #[test]
    fn a_tab_under_a_groups_name_is_as_wide_as_what_it_shows() {
        assert_eq!(grouped_tab_width(122.4, 904., 1081.), 122.4);
        assert_eq!(grouped_tab_width(40., 904., 1081.), 76.);
        assert_eq!(grouped_tab_width(400., 904., 1081.), 190.);
        // Half the room is for the name that stays in sight.
        assert_eq!(grouped_tab_width(400., 300., 600.), 150.);
        // A row too narrow for the name to stay gives its tabs the room.
        assert_eq!(grouped_tab_width(400., 130., 400.), 130.);
        assert_eq!(grouped_tab_width(400., 300., 480.), 160.);
    }

    #[test]
    fn lays_tabs_and_groups_out_side_by_side() {
        let row = RowLayout::of(&[
            RowItem::Group {
                front: "a".into(),
                header: 134.,
                sticky: true,
                tabs: vec![],
            },
            RowItem::Group {
                front: "c".into(),
                header: 105.,
                sticky: true,
                tabs: vec![("b".into(), 122.), ("c".into(), 145.)],
            },
            RowItem::Tab {
                id: "new".into(),
                width: 90.,
                margin: TAB_MARGIN,
            },
        ]);
        assert_eq!(row.groups[0].left, 0.);
        assert_eq!(row.groups[0].width, 138.);
        // 6px after a group.
        assert_eq!(row.groups[1].left, 144.);
        // 2px of padding, the name, and 2px before each tab.
        assert_eq!(
            row.tab("b").map(|slot| slot.left),
            Some(144. + 2. + 105. + 2.)
        );
        assert_eq!(row.tab("c").map(|slot| slot.left), Some(253. + 122. + 2.));
        assert_eq!(row.groups[1].width, 2. + 105. + 2. + 122. + 2. + 145. + 2.);
        assert_eq!(row.tab("new").map(|slot| slot.left), Some(144. + 380. + 6.));
        assert_eq!(row.width, 530. + 90. + 4.);
        assert_eq!(
            row.group_of("c").map(|group| group.front.as_str()),
            Some("c")
        );
        assert_eq!(row.group_of("new"), None);
    }

    #[test]
    fn hands_the_slides_every_tab_at_its_place() {
        let row = RowLayout::of(&[
            RowItem::Tab {
                id: "a".into(),
                width: 176.,
                margin: 4.,
            },
            RowItem::Tab {
                id: "b".into(),
                width: 176.,
                margin: 0.,
            },
            RowItem::Tab {
                id: "c".into(),
                width: 176.,
                margin: 6.,
            },
        ]);
        let order = row.slide_order();
        let ids: Vec<&str> = order.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, vec!["a", "\u{1}1", "b", "c"]);
        let mut left = 0.;
        for (id, width) in &order {
            if let Some(slot) = row.tab(id) {
                assert_eq!(slot.left, left);
            }
            left += width;
        }
    }

    #[test]
    fn a_groups_name_stays_in_sight_until_its_group_ends() {
        let row = RowLayout::of(&[RowItem::Group {
            front: "a".into(),
            header: 100.,
            sticky: true,
            tabs: vec![("a".into(), 190.), ("b".into(), 190.)],
        }]);
        let group = &row.groups[0];
        assert_eq!(group.header_shift(0., 2.), 0.);
        assert_eq!(group.header_shift(150., 32.), 180.);
        // No further than the end of its group.
        assert_eq!(group.header_shift(900., 32.), group.width - 4. - 100.);
        let loose = GroupSlot {
            sticky: false,
            ..group.clone()
        };
        assert_eq!(loose.header_shift(150., 32.), 0.);
    }

    #[test]
    fn scrolls_a_tab_into_view_with_room_to_spare() {
        // In view already.
        assert_eq!(reveal_scroll(0., 900., 100., 176., 0.), None);
        // Past the right end: its right edge comes 36px in.
        assert_eq!(
            reveal_scroll(0., 900., 1000., 176., 0.),
            Some(1176. - 900. + 36.)
        );
        // Before the left end, and no further than the start of the row.
        assert_eq!(reveal_scroll(600., 900., 400., 176., 0.), Some(364.));
        assert_eq!(reveal_scroll(600., 900., 10., 176., 0.), Some(0.));
        // A row hardly wider than the tab leaves what it can on both sides.
        assert_eq!(
            reveal_scroll(0., 200., 300., 176., 0.),
            Some(476. - 200. + 12.)
        );
        // The name of its group covers the left end.
        assert_eq!(
            reveal_scroll(600., 900., 700., 176., 120.),
            Some(700. - 36. - 120.)
        );
    }

    /// `revealTab` in the client, measured in a row 661 wide whose buttons take 149.56: a tab
    /// of 128 at 396 brings a row at its start to 49; under the name of its group, which is
    /// 116.34 wide and stays in sight, a tab of 120.36 at 463.8 brings the row from 329 to
    /// 308; and in a row of 421 a tab of 120 at 353 brings it to 238. Read in fractions the
    /// first two come to 48.56 and 307.46.
    /// `transition: box-shadow 150ms` of a row of tabs: the accent's line comes and goes in
    /// 150 ms, and one that turns around on its way goes back from where it is, in as much
    /// less time as it has less way to go.
    #[test]
    fn the_line_under_a_row_comes_and_goes_in_150_ms() {
        let linear = |x: f32| x;
        let coming = RowLineFade::toward(true, 0.);
        assert!(coming.lit());
        assert_eq!(coming.amount(0., linear), 0.);
        assert!((coming.amount(75., linear) - 0.5).abs() < 1e-6);
        assert!(!coming.over(149.));
        assert!(coming.over(150.));
        assert_eq!(coming.amount(400., linear), 1.);
        // The timing function shapes the way, not its ends.
        let slow_start = |x: f32| x * x;
        assert!((coming.amount(75., slow_start) - 0.25).abs() < 1e-6);
        assert_eq!(coming.amount(150., slow_start), 1.);

        // Turned around a third of the way in: back from a third, in a third of the time.
        let going = RowLineFade::toward(false, 1. / 3.);
        assert!(!going.lit());
        assert!((going.amount(0., linear) - 1. / 3.).abs() < 1e-6);
        assert!((going.amount(25., linear) - 1. / 6.).abs() < 1e-6);
        assert!(!going.over(49.));
        assert!(going.over(50.1));
        assert_eq!(going.amount(60., linear), 0.);
        // Nothing to do takes no time.
        assert!(RowLineFade::toward(false, 0.).over(0.));

        // The line grows out of the row's own: 1px inside a pane, none on the canvas.
        assert_eq!(row_line_height(1., 0.), 1.);
        assert_eq!(row_line_height(1., 0.5), 1.5);
        assert_eq!(row_line_height(1., 1.), 2.);
        assert_eq!(row_line_height(0., 0.), 0.);
        assert_eq!(row_line_height(0., 0.5), 1.);
        assert_eq!(row_line_height(0., 1.), 2.);
    }

    /// Measured in the client: buttons of 176.56 in all carry an offer of 171.56, 2 from
    /// their right end. Here it was a pixel wider, over the line on the buttons' left.
    #[test]
    fn the_offer_to_leave_a_split_stays_inside_the_line_of_the_buttons() {
        assert!((separate_hint_width(176.56) - 171.56).abs() < 0.001);
        // A row with few buttons still has room for the word.
        assert_eq!(separate_hint_width(60.), 94.);
        assert_eq!(separate_hint_width(99.), 94.);
        assert_eq!(separate_hint_width(100.), 95.);
    }

    #[test]
    fn a_tab_is_brought_into_view_by_whole_pixels() {
        assert_eq!(reveal_room(661., 149.56), 511.);
        assert_eq!(reveal_inset(116.34), 120.);
        assert_eq!(
            reveal_scroll(0., reveal_room(661., 149.56), 396., 128., 0.),
            Some(49.)
        );
        assert_eq!(
            reveal_scroll(
                329.,
                reveal_room(661., 149.56),
                463.8,
                120.36,
                reveal_inset(116.34)
            ),
            Some(308.)
        );
        assert_eq!(
            reveal_scroll(0., reveal_room(421., 149.56), 353., 120., 0.),
            Some(238.)
        );
        // The same tab from the row's start: its right edge comes 36px in.
        assert_eq!(
            reveal_scroll(0., reveal_room(661., 149.56), 463.8, 120.36, 0.),
            Some(109.)
        );
        // A width is counted from the pixel its left edge is at to that of its right edge.
        assert_eq!(
            reveal_scroll(0., 500., 600.3, 120.4, 0.),
            Some(721. - 500. + 36.)
        );
    }

    #[test]
    fn names_a_tab_by_its_row() {
        let mut renamed = tab("a", Some(ssh_profile("web-01")));
        renamed.title = "Logs".into();
        renamed.auto_title = Some("web-01".into());
        assert_eq!(strip_title(&renamed, StripMode::Independent), "Logs");
        assert_eq!(strip_title(&renamed, StripMode::Flat), "Logs");
        assert_eq!(strip_title(&renamed, StripMode::Grouped), "Logs");
        // A title the far end sets stands beside the address in the flat strip, where no
        // group's name says the host.
        let mut named = tab("b", Some(ssh_profile("web-01")));
        named.title = "web-01".into();
        named.program_title = Some("vim".into());
        assert_eq!(strip_title(&named, StripMode::Independent), "vim");
        assert_eq!(strip_title(&named, StripMode::Flat), "vim · web-01");
        let plain = tab("web-01", Some(ssh_profile("web-01")));
        assert_eq!(strip_title(&plain, StripMode::Grouped), "Terminal");
    }

    #[test]
    fn says_what_a_tab_is_doing() {
        let mut session = tab("a", Some(ssh_profile("web-01")));
        assert_eq!(tab_status_label(&session), "Connecting");
        session.status = TabStatus::Idle;
        assert_eq!(tab_status_label(&session), "Ready");
        session.status = TabStatus::Connected;
        assert_eq!(tab_status_label(&session), "Connected");
        session.status = TabStatus::Interrupted;
        assert_eq!(tab_status_label(&session), "Connection interrupted");
        assert_eq!(trouble(session.status), Some(Trouble::Warning));
        session.status = TabStatus::Closed;
        session.failure_reason = Some("Connection refused".into());
        assert_eq!(tab_status_label(&session), "Connection refused");
        assert_eq!(trouble(session.status), Some(Trouble::Error));
        assert_eq!(trouble(TabStatus::Connected), None);
        assert_eq!(tab_status_label(&tab("b", None)), "Choose a session");
        let mut monitor = tab("c", None);
        monitor.view = Some(ViewKind::Monitor);
        assert_eq!(
            tab_status_label(&monitor),
            "Statistics of every connected host"
        );
    }

    #[test]
    fn a_tab_shows_its_hosts_icon_and_under_a_name_what_its_pane_holds() {
        let host = tab("a", Some(ssh_profile("web-01")));
        assert_eq!(
            tab_icon(&host, false, &[], &[]),
            TabGlyph::Host {
                chosen: None,
                kind: "DnsOutlined"
            }
        );
        assert_eq!(tab_icon(&host, true, &[], &[]), TabGlyph::Icon("Terminal"));
        let mut files = host.clone();
        files.tool = Some(PaneTool::Files);
        assert_eq!(
            tab_icon(&files, false, &[], &[]),
            TabGlyph::Icon("FolderOutlined")
        );
        assert_eq!(
            tab_icon(&files, true, &[], &[]),
            TabGlyph::Icon("FolderOutlined")
        );
        let shell = tab("b", Some(local_profile()));
        assert_eq!(
            tab_icon(&shell, false, &[], &[]),
            TabGlyph::Icon("Terminal")
        );
        assert_eq!(
            tab_icon(&tab("c", None), false, &[], &[]),
            TabGlyph::Icon("Add")
        );
        let mut hosts_view = tab("d", None);
        hosts_view.view = Some(ViewKind::Hosts);
        assert_eq!(
            tab_icon(&hosts_view, true, &[], &[]),
            TabGlyph::Icon("GridViewOutlined")
        );
    }

    #[test]
    fn a_host_shows_the_icon_chosen_for_it() {
        let catalog = crate::model::demo::demo_catalog();
        let listed = catalog
            .ssh
            .hosts
            .iter()
            .find(|host| {
                host.metadata
                    .as_ref()
                    .is_some_and(|data| data.icon.is_some())
            })
            .expect("a host of the demo with an icon");
        let icon = listed.metadata.as_ref().and_then(|data| data.icon.clone());
        let profile = ssh_profile(listed.alias.clone());
        assert_eq!(
            session_host_icon(&profile, &catalog.ssh.hosts, &catalog.profiles),
            TabGlyph::Host {
                chosen: icon,
                kind: "DnsOutlined"
            }
        );
        // An address that only looks like the alias is not that host.
        let SessionProfile::Ssh(mut direct) = profile else {
            unreachable!("an SSH profile");
        };
        direct.use_config = Some(false);
        assert_eq!(
            session_host_icon(
                &SessionProfile::Ssh(direct),
                &catalog.ssh.hosts,
                &catalog.profiles
            ),
            TabGlyph::Host {
                chosen: None,
                kind: "DnsOutlined"
            }
        );
    }

    #[test]
    fn the_list_of_all_tabs_shows_what_each_connects_to() {
        let mut files = tab("a", Some(ssh_profile("web-01")));
        files.tool = Some(PaneTool::Files);
        // In its row the tab shows the tool its pane holds; in the list, its host.
        assert_eq!(
            tab_icon(&files, false, &[], &[]),
            TabGlyph::Icon(tool_icon(PaneTool::Files))
        );
        assert_eq!(
            list_icon(&files, &[], &[]),
            session_host_icon(&ssh_profile("web-01"), &[], &[])
        );
        assert_eq!(
            list_icon(&tab("b", Some(local_profile())), &[], &[]),
            TabGlyph::Icon("Terminal")
        );
        assert_eq!(
            list_icon(&tab("c", None), &[], &[]),
            TabGlyph::Icon(view_tab_icon(None))
        );
    }

    #[test]
    fn a_session_a_server_keeps_shows_that_servers_mark() {
        let kept: SessionProfile = serde_json::from_value(serde_json::json!({
            "kind": "ssh", "target": "web-01",
            "environment": {"kind": "tmux", "session": "$1"},
        }))
        .expect("a profile");
        let terminal = tab("a", Some(kept));
        assert_eq!(
            tab_icon(&terminal, false, &[], &[]),
            TabGlyph::Kept(SessionServer::Tmux)
        );
        // Under the session's name it is a terminal like any other.
        assert_eq!(
            tab_icon(&terminal, true, &[], &[]),
            TabGlyph::Icon("Terminal")
        );
        assert_eq!(
            group_glyph(&terminal, &[], &[]),
            Some(TabGlyph::Kept(SessionServer::Tmux))
        );
        assert_eq!(group_kind(&terminal), "tmux session");
        assert_eq!(
            TabGlyph::logo_asset(SessionServer::Rex, true),
            "icons/env-rex-dark.svg"
        );
        assert_eq!(group_glyph(&tab("b", None), &[], &[]), None);
    }

    #[test]
    fn names_the_kind_of_a_group() {
        assert_eq!(
            group_hint(&tab("a", Some(ssh_profile("web-01")))),
            "a · SSH"
        );
        assert_eq!(
            group_hint(&tab("b", Some(local_profile()))),
            "This computer · Local terminals"
        );
        let telnet: SessionProfile =
            serde_json::from_value(serde_json::json!({"kind": "telnet", "host": "sw", "port": 23}))
                .expect("a profile");
        assert_eq!(group_kind(&tab("c", Some(telnet))), "Telnet");
    }

    #[test]
    fn a_group_out_of_sight_comes_beside_the_pane_in_focus_and_one_in_a_split_leaves_it() {
        assert_eq!(
            group_actions(Placement::Background),
            [GroupAction::PlaceRight, GroupAction::PlaceBelow]
        );
        assert_eq!(
            group_actions(Placement::Split),
            [GroupAction::Hide, GroupAction::ShowAlone]
        );
        assert!(group_actions(Placement::Single).is_empty());
        assert_eq!(GroupAction::Hide.label(), "Hide");
        assert_eq!(GroupAction::ShowAlone.icon(), "CropSquareOutlined");
    }

    #[test]
    fn a_split_says_whether_it_opens_the_session_again() {
        assert_eq!(split_label(true, PaneDirection::Right), "Split right");
        assert_eq!(
            split_label(false, PaneDirection::Right),
            "Add pane to the right"
        );
        assert_eq!(split_label(true, PaneDirection::Down), "Split down");
        assert_eq!(split_label(false, PaneDirection::Down), "Add pane below");
    }

    #[test]
    fn offers_the_layouts_the_panes_are_enough_for() {
        let labels = |count| {
            layouts_for(count)
                .map(|(_, label)| label)
                .collect::<Vec<_>>()
        };
        assert_eq!(labels(2), vec!["Columns", "Rows"]);
        assert_eq!(
            labels(3),
            vec!["Columns", "Rows", "Main left", "Main right"]
        );
        assert_eq!(labels(4).len(), 5);
    }

    #[test]
    fn the_buttons_of_a_row_follow_the_tab_in_focus() {
        let session = tab("a", Some(ssh_profile("web-01")));
        let actions = row_actions(Some(&session), 1, None, true);
        assert_eq!(actions.session.as_deref(), Some("a"));
        assert!(actions.copies);
        assert_eq!(actions.laid_out, None);
        // An empty tab has nothing to split; two panes have a layout.
        let empty = tab("b", None);
        let actions = row_actions(Some(&empty), 2, Some("pane"), true);
        assert_eq!(actions.session, None);
        assert_eq!(actions.laid_out, Some(2));
        assert_eq!(actions.zoomed.as_deref(), Some("pane"));
        // A pane still asking what to show is no session to split.
        let mut asking = session.clone();
        asking.tool = Some(PaneTool::New);
        assert_eq!(
            row_actions(Some(&asking), 1, Some("pane"), true).session,
            None
        );
        assert_eq!(
            row_actions(Some(&asking), 1, Some("pane"), true).zoomed,
            None
        );
        assert_eq!(row_actions(None, 3, None, true).laid_out, None);
    }

    #[test]
    fn a_tab_under_its_hosts_name_shows_only_a_color_of_its_own() {
        let mut blue = tab("a", Some(ssh_profile("web-01")));
        blue.color = Some("#3b82f6".into());
        assert_eq!(color_in_group(&blue, Some("#3b82f6")), None);
        assert_eq!(color_in_group(&blue, Some("#ef4444")), Some("#3b82f6"));
        assert_eq!(color_in_group(&blue, None), Some("#3b82f6"));
    }

    #[test]
    fn tells_what_a_tab_is_tiled_with() {
        use crate::state::tab_canvas::tabs_in_order_of;
        use crate::state::tab_groups::tab_labels;
        use crate::state::tab_state::{IdGen, TabsState};
        let mut state = TabsState::new(IdGen::sequential());
        state.set_grouped(true);
        let first = state.open(ssh_profile("web-01"), "web-01");
        let second = state.open(ssh_profile("web-02"), "web-02");
        state.show_beside(&second, PaneDirection::Right, Some(&first), None);
        let ordered = tabs_in_order_of(
            &state.root,
            &state.tabs,
            state.groups.as_deref(),
            state.group_headers,
        );
        let marks = tab_labels(&ordered, &state.layouts, state.stage.as_ref());
        let web = state.tab(&first).expect("the tab");
        assert_eq!(
            tiled_with(web, marks.get(&first), &state.tabs).as_deref(),
            Some("Tiled with web-02")
        );
        assert_eq!(
            tab_description(web, StripMode::Flat, marks.get(&first), &state.tabs, true),
            "web-01, Tiled with web-02, visible pane, new terminal output"
        );
        assert_eq!(
            tab_hint(web, marks.get(&first), &state.tabs),
            "web-01\nTiled with web-02"
        );
        assert_eq!(tab_number(&marks, &second), Some(2));
    }
}
