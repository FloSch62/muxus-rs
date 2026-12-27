//! What the hosts tab shows, decided apart from how it is drawn
//! (`client/src/components/hosts/HostsViewImpl.tsx` at v0.18.0): which hosts a search and
//! the kind filters leave, the sections they are listed in, the table's rows in their
//! order, what clicks and keys do to the selection, and what Enter in the search opens.
//!
//! Nothing here knows of a window: the view (`view.rs`) keeps the state and asks these.

use std::collections::{BTreeSet, HashSet};

use muxus_core::environments::SessionServer;
use muxus_store::prefs::state::{HostsTabView, NewTerminalKind};

use crate::features::tmux::names::server_name;
use crate::features::tmux::records::{TmuxHostRecord, session_servers_of, startable_servers_of};
use crate::hosts::managed::{ManagedHost, best_managed_host_match};
use crate::hosts::navigation::{CardBounds, neighbour_key, range_of};
use crate::hosts::sections::{HostSection, SectionKind};
use crate::hosts::sidebar_sessions::{
    KeptLinkState, KeptListing, SessionStep, SidebarSessions, UnlistedKept, is_session_row_key,
    local_row_matches,
};
use crate::hosts::table::{
    HOST_KIND_LABELS, HostKind, HostsTableRow, HostsTableSort, format_last_used, hosts_table_row,
    managed_host_kind, sort_hosts_table_rows,
};
use crate::model::SavedHostProfile;
use crate::sidebar::live_counts::LiveCounts;
use crate::sidebar::open_host::shift_enter_activation;
use crate::sidebar::row_clicks::{
    HostActivation, HostClickOutcome, PlusOutcome, SidebarOpenGesture, host_click_outcome,
    plus_outcome,
};
use crate::sidebar::tree_navigation::TreeNavKey;
use crate::sidebar::tree_selection::Selection;
use crate::state::session_actions::is_quick_connect_target;

/// The hosts a search and the kind filters leave (`shows`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HostFilter {
    /// The kind the list is narrowed to; every kind while `None` (`'all'`).
    pub kind: Option<HostKind>,
    /// The hosts the search finds by themselves; `None` while nothing is searched.
    pub matching: Option<HashSet<String>>,
    /// A search also finds a host by what runs on it, which is then all it lists.
    pub found_by_sessions: Option<HashSet<String>>,
}

impl HostFilter {
    pub fn shows(&self, host: &ManagedHost) -> bool {
        if let Some(kind) = self.kind
            && managed_host_kind(host) != kind
        {
            return false;
        }
        let Some(matching) = &self.matching else {
            return true;
        };
        let key = host.key();
        matching.contains(&key)
            || self
                .found_by_sessions
                .as_ref()
                .is_some_and(|found| found.contains(&key))
    }

    /// A search or a kind narrows the list (`filtering`).
    pub fn filtering(&self) -> bool {
        self.matching.is_some() || self.kind.is_some()
    }
}

/// The rows something is listed beneath: what a search finds a host by, beside the host
/// itself (`foundBySessions`).
pub fn found_by_sessions(sessions: &SidebarSessions) -> HashSet<String> {
    sessions
        .by_key
        .iter()
        .filter(|(_, entry)| !entry.rows.is_empty())
        .map(|(key, _)| key.clone())
        .collect()
}

/// How many hosts there are of each kind, in the order the kinds are listed; a kind
/// nothing is of is left out (`kindCounts`).
pub fn kind_counts(hosts: &[ManagedHost]) -> Vec<(HostKind, usize)> {
    HOST_KIND_LABELS
        .iter()
        .filter_map(|(kind, _)| {
            let count = hosts
                .iter()
                .filter(|host| managed_host_kind(host) == *kind)
                .count();
            (count > 0).then_some((*kind, count))
        })
        .collect()
}

/// A kind whose last host is gone must not keep hiding everything.
pub fn settled_kind(kind: Option<HostKind>, counts: &[(HostKind, usize)]) -> Option<HostKind> {
    kind.filter(|kind| counts.iter().any(|(counted, _)| counted == kind))
}

/// The kind a press on a kind's filter leaves: the one that is set shows every kind again.
pub fn pressed_kind(current: Option<HostKind>, pressed: Option<HostKind>) -> Option<HostKind> {
    if current == pressed { None } else { pressed }
}

/// Cards always follow the folders; the table does until a column is picked (`arranged`).
pub fn is_arranged(mode: HostsTabView, sort: HostsTableSort) -> bool {
    mode == HostsTabView::Cards || sort.column.is_none()
}

/// What a drop that says where a host should go depends on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DropGate {
    /// The SSH config and the saved hosts have been read.
    pub config_ready: bool,
    pub saved_ready: bool,
    pub filtering: bool,
    pub arranged: bool,
    /// A change to the hosts is being written.
    pub mutating: bool,
}

/// Only the hosts' own order, whole, can take a drop that says where to go (`droppable`).
pub fn droppable(gate: DropGate) -> bool {
    gate.config_ready && gate.saved_ready && !gate.filtering && gate.arranged && !gate.mutating
}

/// A section with the hosts of it that the filters leave (`shownSections`).
#[derive(Clone, Debug, PartialEq)]
pub struct ShownSection {
    pub section: HostSection,
    pub hosts: Vec<ManagedHost>,
}

pub fn shown_sections(sections: &[HostSection], filter: &HostFilter) -> Vec<ShownSection> {
    sections
        .iter()
        .map(|section| ShownSection {
            hosts: section
                .hosts
                .iter()
                .filter(|host| filter.shows(host))
                .cloned()
                .collect(),
            section: section.clone(),
        })
        .collect()
}

/// Whether a section is drawn (`renderedSections`): one that shows a host, an empty folder
/// while nothing narrows the list, and mid-drag every folder.
pub fn section_rendered(shown: &ShownSection, filtering: bool, dragging_here: bool) -> bool {
    !shown.hosts.is_empty()
        || (shown.section.empty && !filtering)
        // Mid-drag every folder is somewhere to drop, also one that holds only folders.
        || (dragging_here && shown.section.kind == SectionKind::Folder)
}

/// The table's rows while a column sorts them (`sortedRows`); none while the list is
/// arranged by folder.
pub fn sorted_rows(
    hosts: &[ManagedHost],
    profiles: &[SavedHostProfile],
    filter: &HostFilter,
    sort: HostsTableSort,
    arranged: bool,
) -> Vec<HostsTableRow> {
    if arranged {
        return Vec::new();
    }
    sort_hosts_table_rows(
        hosts
            .iter()
            .filter(|host| filter.shows(host))
            .map(|host| hosts_table_row(host, Some(profiles)))
            .collect(),
        sort,
    )
}

/// The keys of the hosts shown, in the order the keys and a range walk them
/// (`orderedKeys`).
pub fn ordered_keys(
    arranged: bool,
    shown: &[ShownSection],
    sorted: &[HostsTableRow],
) -> Vec<String> {
    if arranged {
        shown
            .iter()
            .flat_map(|entry| entry.hosts.iter().map(ManagedHost::key))
            .collect()
    } else {
        sorted.iter().map(|row| row.key.clone()).collect()
    }
}

/// This computer is no kind of saved host, so it shows while every kind does: unless a
/// search finds neither it nor anything that runs on it (`localShown`).
pub fn local_shown(kind: Option<HostKind>, needle: &str, local_rows: usize) -> bool {
    kind.is_none() && (needle.is_empty() || local_row_matches(needle) || local_rows > 0)
}

/// The roving tab stop of the list: the host the keys last went to while it is listed,
/// else the first one (`tabStop`).
pub fn tab_stop<'a>(focused: Option<&str>, ordered: &'a [String]) -> Option<&'a str> {
    focused
        .and_then(|focused| ordered.iter().find(|key| key.as_str() == focused))
        .or(ordered.first())
        .map(String::as_str)
}

/// What the list says where it has no host to show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EmptyList {
    /// Nothing is saved yet.
    NoHosts,
    /// The search and the kinds leave nothing; `add` is what was typed, to save as a host.
    NoMatch { add: Option<String> },
}

impl EmptyList {
    pub fn title(&self) -> &'static str {
        match self {
            EmptyList::NoHosts => "No saved hosts yet.",
            EmptyList::NoMatch { .. } => "No hosts match.",
        }
    }

    /// What its button offers, where it has one.
    pub fn action(&self) -> Option<String> {
        match self {
            EmptyList::NoHosts => Some("Add your first host".into()),
            EmptyList::NoMatch { add } => add.as_ref().map(|typed| format!("Add “{typed}”")),
        }
    }
}

/// Which empty state the list shows, if any. `unsaved` counts the hosts with kept sessions
/// that are no saved host, which are listed too.
pub fn empty_list(
    total: usize,
    shown: usize,
    local_shown: bool,
    unsaved: usize,
    query: &str,
) -> Option<EmptyList> {
    if total == 0 {
        return Some(EmptyList::NoHosts);
    }
    (shown == 0 && !local_shown && unsaved == 0).then(|| {
        let typed = query.trim();
        EmptyList::NoMatch {
            add: (!typed.is_empty()).then(|| typed.to_string()),
        }
    })
}

/// What a search is about to open.
#[derive(Clone, Debug, PartialEq)]
pub struct SearchMatch {
    /// The host Enter opens: the best match among the hosts that are listed (`bestMatch`).
    pub best: Option<ManagedHost>,
    /// What was typed may be dialled as an address (`dials`).
    pub dials: bool,
}

/// The host a search is most likely spelling out, of the kind that is listed, and whether
/// the text is an address otherwise. The name of a host that is not listed is no address,
/// nor is a bare word among other kinds than SSH.
pub fn search_match(hosts: &[ManagedHost], kind: Option<HostKind>, query: &str) -> SearchMatch {
    let normalized = query.trim().to_lowercase();
    let saved = best_managed_host_match(hosts, &normalized);
    let best = match kind {
        None => saved.cloned(),
        Some(kind) => {
            let of_kind: Vec<ManagedHost> = hosts
                .iter()
                .filter(|host| managed_host_kind(host) == kind)
                .cloned()
                .collect();
            best_managed_host_match(&of_kind, &normalized).cloned()
        }
    };
    SearchMatch {
        best,
        dials: saved.is_none()
            && (kind.is_none() || kind == Some(HostKind::Ssh) || query.contains('@')),
    }
}

/// What Enter in the search does (`onSearchEnter`).
#[derive(Clone, Debug, PartialEq)]
pub enum SearchEnter {
    /// Open the best match; the search stays while its sessions are listed to choose from.
    Open(ManagedHost),
    /// Connect to what was typed, as `[user@]host[:port]`.
    Dial(String),
    Nothing,
}

pub fn search_enter(found: &SearchMatch, query: &str) -> SearchEnter {
    if let Some(host) = &found.best {
        SearchEnter::Open(host.clone())
    } else if found.dials && is_quick_connect_target(query) {
        SearchEnter::Dial(query.trim().to_string())
    } else {
        SearchEnter::Nothing
    }
}

/// What a click or key on a host comes to, once the selection has taken its part.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Activated {
    /// The selection changed.
    Selected,
    /// Open the host; `repeat` for the second click of a double-click where one click opens.
    Open {
        repeat: bool,
    },
    Nothing,
}

/// The hosts picked for a bulk action and the host a range starts from (`selection`,
/// `anchorRef`). The tab's own: the sidebar keeps another.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostSelection {
    pub keys: Selection,
    pub anchor: Option<String>,
}

impl HostSelection {
    /// The sidebar's click rules (`activate`): Ctrl/Cmd-click toggles, Shift-click selects
    /// a range, and a plain click connects, or selects where hosts open on a double-click.
    pub fn activate(
        &mut self,
        key: &str,
        gesture: HostActivation,
        open_gesture: SidebarOpenGesture,
        ordered: &[String],
    ) -> Activated {
        match host_click_outcome(gesture, open_gesture, !self.keys.is_empty()) {
            HostClickOutcome::Toggle => {
                self.toggle(key);
                Activated::Selected
            }
            HostClickOutcome::Extend => {
                let from = self.anchor.clone().unwrap_or_else(|| key.to_string());
                self.keys = range_of(ordered, &from, key).iter().cloned().collect();
                self.anchor.get_or_insert(from);
                Activated::Selected
            }
            HostClickOutcome::Select => {
                self.anchor = Some(key.to_string());
                self.keys = BTreeSet::from([key.to_string()]);
                Activated::Selected
            }
            HostClickOutcome::Open => {
                if gesture.clicks.unwrap_or(0) > 0 {
                    self.anchor = Some(key.to_string());
                }
                Activated::Open {
                    repeat: open_gesture == SidebarOpenGesture::Click && gesture.repeat,
                }
            }
            HostClickOutcome::Ignore => Activated::Nothing,
        }
    }

    /// Put a host into the selection or take it out; a range then starts from it
    /// (`toggleSelected`).
    pub fn toggle(&mut self, key: &str) {
        if !self.keys.remove(key) {
            self.keys.insert(key.to_string());
        }
        self.anchor = Some(key.to_string());
    }

    /// Let go of every selected host (`clearSelection`).
    pub fn clear(&mut self) {
        self.keys.clear();
        self.anchor = None;
    }

    /// Ctrl/Cmd+A: every host shown.
    pub fn select_all(&mut self, ordered: &[String]) {
        self.keys = ordered.iter().cloned().collect();
    }

    /// Every host shown is selected, and there is one (`allSelected`).
    pub fn all_selected(&self, ordered: &[String]) -> bool {
        !ordered.is_empty() && ordered.iter().all(|key| self.keys.contains(key))
    }

    /// The table header's box: every host shown, or none where all of them already are.
    pub fn toggle_all(&mut self, ordered: &[String]) {
        if ordered.iter().all(|key| self.keys.contains(key)) {
            self.keys.clear();
        } else {
            self.select_all(ordered);
        }
    }

    /// Shift with an arrow: the range from where it started to the host the keys go to.
    pub fn extend_to(&mut self, tab_stop: &str, next: &str, ordered: &[String]) {
        let from = self
            .anchor
            .get_or_insert_with(|| tab_stop.to_string())
            .clone();
        self.keys = range_of(ordered, &from, next).iter().cloned().collect();
    }

    /// A deleted host simply drops out of the selection.
    pub fn retain(&mut self, exists: impl Fn(&str) -> bool) {
        self.keys.retain(|key| exists(key));
    }
}

/// A key pressed in the list, as far as the list reads it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyPress<'a> {
    /// The key as the window names it: `a`, `escape`, `delete`, `up`, `home`, ...
    pub key: &'a str,
    /// Ctrl or Cmd.
    pub command: bool,
    pub alt: bool,
    pub shift: bool,
    /// Pressed on what a host lists beneath it (`[data-running-rows]`), which has keys of
    /// its own, or on a button of the line of what is no saved host (`[data-run-head]`).
    pub in_rows: bool,
    /// Pressed on a button of a saved host's line, which was given the keys by a press: the
    /// list goes on from its host, and Enter and Space are the button's.
    pub on_button: bool,
}

/// What a key pressed in the list does (`onListKeyDown`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListKey {
    /// Ctrl/Cmd+A.
    SelectAll,
    /// Escape, while hosts are selected.
    ClearSelection,
    /// Delete: the selected hosts, or else the one that has the keys.
    Delete(Vec<String>),
    /// An arrow, Home or End: the host the keys go to; with Shift the selection follows.
    Move { to: String, extend: bool },
    /// Enter or Space on the host that has the keys: the click its button makes of them.
    Activate {
        key: String,
        gesture: HostActivation,
    },
    /// Left to whoever else takes it.
    Pass,
}

/// `bounds_of` says where the card of a host is on screen, for the arrows up and down.
pub fn list_key(
    press: KeyPress<'_>,
    ordered: &[String],
    selection: &HostSelection,
    focused: Option<&str>,
    bounds_of: &dyn Fn(&str) -> Option<CardBounds>,
    mode: HostsTabView,
) -> ListKey {
    if press.command && !press.alt && !press.shift && press.key == "a" {
        return ListKey::SelectAll;
    }
    if press.key == "escape" {
        return if selection.keys.is_empty() {
            ListKey::Pass
        } else {
            ListKey::ClearSelection
        };
    }
    // What a host lists has keys of its own, and is no part of the walk through the hosts.
    if press.in_rows {
        return ListKey::Pass;
    }
    let stop = tab_stop(focused, ordered);
    if press.key == "delete" && !press.command {
        let targets: Vec<String> = if selection.keys.is_empty() {
            stop.map(str::to_string).into_iter().collect()
        } else {
            selection.keys.iter().cloned().collect()
        };
        return if targets.is_empty() {
            ListKey::Pass
        } else {
            ListKey::Delete(targets)
        };
    }
    let Some(stop) = stop else {
        return ListKey::Pass;
    };
    // The click Enter and Space make is the click of what has the keys: the host's own
    // line makes it only of what is pressed on itself (`event.target === event.currentTarget`
    // of `ButtonBase`).
    if !press.on_button
        && let Some(gesture) = key_activation(press)
    {
        return ListKey::Activate {
            key: stop.to_string(),
            gesture,
        };
    }
    if press.command || press.alt {
        return ListKey::Pass;
    }
    let pressed = match press.key {
        "up" => TreeNavKey::ArrowUp,
        "down" => TreeNavKey::ArrowDown,
        "left" => TreeNavKey::ArrowLeft,
        "right" => TreeNavKey::ArrowRight,
        "home" => TreeNavKey::Home,
        "end" => TreeNavKey::End,
        _ => return ListKey::Pass,
    };
    match neighbour_key(pressed, stop, ordered, bounds_of, mode) {
        Some(next) => ListKey::Move {
            to: next.to_string(),
            extend: press.shift,
        },
        None => ListKey::Pass,
    }
}

/// What a key does on the row of a session a server keeps (`onKeyDown` of
/// `SessionRow.tsx`): Alt+Up and Alt+Down move the session one place among the sessions of
/// its host.
pub fn session_row_key(press: KeyPress<'_>) -> Option<SessionStep> {
    if !press.alt {
        return None;
    }
    match press.key {
        "up" => Some(SessionStep::Up),
        "down" => Some(SessionStep::Down),
        _ => None,
    }
}

/// The click a host's button makes of Enter and of Space (`ButtonBase`), which has no
/// pointer and so counts no clicks. The click Enter makes has lost its modifiers, which is
/// why Shift+Enter is told apart (`onShiftEnter`); the one Space makes keeps them.
pub fn key_activation(press: KeyPress<'_>) -> Option<HostActivation> {
    let keyboard = HostActivation {
        clicks: Some(0),
        ..HostActivation::default()
    };
    match press.key {
        "enter" => Some(shift_enter_activation(true, press.shift, true).unwrap_or(keyboard)),
        "space" => Some(HostActivation {
            new_session: press.shift,
            toggle_selection: press.command,
            extend_selection: press.shift,
            ..keyboard
        }),
        _ => None,
    }
}

/// How what a host lists beneath itself folds (`useSessionFolds`). The tab has the room
/// to show it all, so only a session with several terminals folds: it shows them once it
/// is unfolded. A search unfolds everything it finds, and what is folded meanwhile is
/// forgotten with the search.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionFolds {
    /// The hosts folded in the sidebar, kept for every window and every run.
    pub folded_hosts: BTreeSet<String>,
    expanded_sessions: BTreeSet<String>,
    folded_in_search: BTreeSet<String>,
}

impl SessionFolds {
    pub fn is_expanded(&self, searching: bool, key: &str) -> bool {
        if searching {
            return !self.folded_in_search.contains(key);
        }
        if is_session_row_key(key) {
            self.expanded_sessions.contains(key)
        } else {
            !self.folded_hosts.contains(key)
        }
    }

    /// Fold or unfold a row. Returns the host whose fold changed and whether it is folded
    /// now, which every window keeps.
    pub fn set_expanded(
        &mut self,
        searching: bool,
        key: &str,
        expanded: bool,
    ) -> Option<(String, bool)> {
        fn put(set: &mut BTreeSet<String>, key: &str, present: bool) -> bool {
            if present {
                set.insert(key.to_string())
            } else {
                set.remove(key)
            }
        }
        if searching {
            put(&mut self.folded_in_search, key, !expanded);
            None
        } else if is_session_row_key(key) {
            put(&mut self.expanded_sessions, key, expanded);
            None
        } else {
            put(&mut self.folded_hosts, key, !expanded).then(|| (key.to_string(), !expanded))
        }
    }

    /// The search changed: the folds made under one narrowing do not carry over to the next.
    pub fn narrowed(&mut self) {
        self.folded_in_search.clear();
    }
}

/// Where "Move up" and "Move down" of a host's menu put it: the keys of its section in
/// their order after the swap (`onMove`), and none where the host cannot move that way
/// (`canMoveUp`, `canMoveDown`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MenuMoves {
    pub up: Option<Vec<String>>,
    pub down: Option<Vec<String>>,
}

pub fn menu_moves(sections: &[HostSection], host_key: &str, droppable: bool) -> MenuMoves {
    if !droppable {
        return MenuMoves::default();
    }
    let Some((keys, index)) = sections.iter().find_map(|section| {
        let keys: Vec<String> = section.hosts.iter().map(ManagedHost::key).collect();
        let index = keys.iter().position(|key| key == host_key)?;
        Some((keys, index))
    }) else {
        return MenuMoves::default();
    };
    let swapped = |to: usize| {
        let mut keys = keys.clone();
        keys.swap(index, to);
        keys
    };
    MenuMoves {
        up: (index > 0).then(|| swapped(index - 1)),
        down: (index + 1 < keys.len()).then(|| swapped(index + 1)),
    }
}

/// What the + of a line that something runs on does (`NewOnHost`): one more terminal
/// there, of the kind new terminals are set to be. Only where they are set to be asked for
/// does it ask, and only where a server can take a session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NewOnHost {
    /// It opens one, and `label` says of which kind.
    Open { label: String },
    /// It asks: an ordinary one, which ends with its tab, or a session one of `servers`
    /// keeps, which runs on.
    Ask {
        label: String,
        servers: Vec<SessionServer>,
    },
}

/// `plain_label` is what an ordinary tab to the host is called: a session, or a terminal
/// on this computer. `kept` is what the tab lists of the host that keeps sessions, and
/// `unlisted` what was found on a host it lists nothing of: one that keeps nothing yet
/// still has its tabs beneath it, and their + offers a first session.
pub fn new_on_host(
    plain_label: &str,
    kind: NewTerminalKind,
    kept: Option<&KeptListing>,
    unlisted: Option<&UnlistedKept>,
) -> NewOnHost {
    let record = kept
        .map(|kept| &kept.record)
        .or(unlisted.map(|found| &found.record));
    let link = kept
        .map(|kept| &kept.link)
        .or(unlisted.and_then(|found| found.link.as_ref()));
    let live = link.is_some_and(|link| link.state == KeptLinkState::Live);
    new_on_host_found(plain_label, kind, record, live)
}

/// The same from what was found on the host, listed or not, and whether it is read as it is
/// now. A host that keeps nothing yet is listed nowhere, and its + still offers a first
/// session of what was found on it (`NewOnHost` reads the record under the host's key).
pub fn new_on_host_found(
    plain_label: &str,
    kind: NewTerminalKind,
    record: Option<&TmuxHostRecord>,
    live: bool,
) -> NewOnHost {
    let startable = startable_servers_of(record, live);
    match plus_outcome(kind, &session_servers_of(record), &startable) {
        PlusOutcome::Ask if record.is_some() => {
            let names: Vec<&str> = startable
                .iter()
                .map(|server| server_name(*server))
                .collect();
            NewOnHost::Ask {
                label: format!("{plain_label} or {} session", names.join(" or ")),
                servers: startable,
            }
        }
        PlusOutcome::Normal | PlusOutcome::Ask => NewOnHost::Open {
            label: plain_label.to_string(),
        },
        PlusOutcome::Server(server) => NewOnHost::Open {
            label: format!("New {} session", server_name(server)),
        },
    }
}

/// What the × at the end of a host's line says. `kept` names what keeps its sessions,
/// where something does.
pub fn close_tabs_label(open_tabs: usize, kept: Option<&str>) -> String {
    let tabs = if open_tabs == 1 {
        "its tab".to_string()
    } else {
        format!("its {open_tabs} tabs")
    };
    match kept {
        Some(kept) => format!("Close {tabs}. {kept} sessions keep running."),
        None => format!("Close {tabs}"),
    }
}

/// What the last column says of a host: that it is open, or when it was used
/// (`lastUsedLabel`).
pub fn last_used_label(row: &HostsTableRow, live: Option<LiveCounts>, now: i64) -> String {
    if live.is_some_and(|live| live.connected + live.connecting > 0) {
        "Open".to_string()
    } else {
        format_last_used(row.last_used, now)
    }
}

/// The dot on a host's icon: tabs are open to it, or one is on its way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveDot {
    Connected,
    Connecting,
}

pub fn live_dot(live: Option<LiveCounts>) -> Option<LiveDot> {
    let live = live?;
    if live.connected > 0 {
        Some(LiveDot::Connected)
    } else if live.connecting > 0 {
        Some(LiveDot::Connecting)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::hosts::managed::group_managed_hosts;
    use crate::hosts::sections::host_sections;
    use crate::hosts::sidebar_sessions::fixtures::{rows_of, tab};
    use crate::hosts::table::HostsTableColumn;
    use crate::hosts::test_support::{ROOT, ssh_host, ssh_host_with};
    use crate::hosts::tree::{BuildOptions, FileGroups, UNFILED_KEY, build_host_tree};
    use crate::model::SshHostEntry;
    use crate::sidebar::open_host::SHIFT_ENTER;

    fn telnet_host(name: &str, group: Option<&str>) -> SavedHostProfile {
        let entry = json!({
            "id": name,
            "kind": "telnet",
            "name": name,
            "profile": { "kind": "telnet", "host": format!("{name}.example.test"), "port": 23 },
            "metadata": { "profileId": name, "connectCount": 0, "group": group },
            "createdAt": "2026-01-01T00:00:00Z",
            "updatedAt": "2026-01-01T00:00:00Z",
        });
        serde_json::from_value(entry).expect("a saved host")
    }

    fn ssh_hosts() -> Vec<SshHostEntry> {
        vec![
            ssh_host_with("web-01", Some("Production/Web"), Some(0)),
            ssh_host_with("web-02", Some("Production/Web"), Some(1)),
            ssh_host_with("web-03", Some("Production/Web"), Some(2)),
            ssh_host("bastion", Some("Production")),
            ssh_host("loose", None),
        ]
    }

    fn profiles() -> Vec<SavedHostProfile> {
        vec![telnet_host("console", Some("Lab"))]
    }

    fn sections_with(known_folders: &[&str]) -> Vec<HostSection> {
        let known: Vec<String> = known_folders.iter().map(|path| path.to_string()).collect();
        host_sections(&build_host_tree(
            &group_managed_hosts(&ssh_hosts(), &profiles(), &[ROOT.into()], Some(ROOT), ""),
            &BuildOptions {
                known_folders: &known,
                folder_order: None,
                file_groups: FileGroups::Merged,
            },
        ))
    }

    fn all_hosts() -> Vec<ManagedHost> {
        sections_with(&[])
            .into_iter()
            .flat_map(|section| section.hosts)
            .collect()
    }

    fn keys(keys: &[&str]) -> Vec<String> {
        keys.iter().map(|key| key.to_string()).collect()
    }

    fn set(keys: &[&str]) -> HashSet<String> {
        keys.iter().map(|key| key.to_string()).collect()
    }

    fn names(shown: &[ShownSection]) -> Vec<(String, Vec<String>)> {
        shown
            .iter()
            .map(|entry| {
                (
                    entry.section.key.clone(),
                    entry
                        .hosts
                        .iter()
                        .map(|host| host.display_name().to_string())
                        .collect(),
                )
            })
            .collect()
    }

    fn click(clicks: u32) -> HostActivation {
        HostActivation {
            repeat: clicks > 1,
            clicks: Some(clicks),
            ..Default::default()
        }
    }

    // What a search and the kind filters leave.

    #[test]
    fn shows_every_host_while_nothing_narrows_the_list() {
        let filter = HostFilter::default();
        assert!(!filter.filtering());
        assert!(all_hosts().iter().all(|host| filter.shows(host)));
    }

    #[test]
    fn a_kind_leaves_only_its_hosts() {
        let filter = HostFilter {
            kind: Some(HostKind::Telnet),
            ..Default::default()
        };
        assert!(filter.filtering());
        let left: Vec<String> = all_hosts()
            .iter()
            .filter(|host| filter.shows(host))
            .map(ManagedHost::key)
            .collect();
        assert_eq!(left, ["profile:console"]);
    }

    #[test]
    fn a_search_leaves_the_hosts_it_finds_and_those_found_by_what_runs_on_them() {
        let filter = HostFilter {
            kind: None,
            matching: Some(set(&["ssh:web-01"])),
            found_by_sessions: Some(set(&["ssh:bastion"])),
        };
        let left: Vec<String> = all_hosts()
            .iter()
            .filter(|host| filter.shows(host))
            .map(ManagedHost::key)
            .collect();
        assert_eq!(left, ["ssh:bastion", "ssh:web-01"]);
        // The kind still applies to what a search finds.
        let other_kind = HostFilter {
            kind: Some(HostKind::Telnet),
            ..filter
        };
        assert!(all_hosts().iter().all(|host| !other_kind.shows(host)));
    }

    #[test]
    fn finds_hosts_by_the_rows_listed_beneath_them() {
        let mut sessions = SidebarSessions::default();
        sessions.by_key.insert(
            "ssh:web-01".into(),
            rows_of("ssh:web-01", None, &[tab("t1", "ssh:web-01")]),
        );
        sessions
            .by_key
            .insert("ssh:web-02".into(), rows_of("ssh:web-02", None, &[]));
        assert_eq!(found_by_sessions(&sessions), set(&["ssh:web-01"]));
    }

    #[test]
    fn counts_the_kinds_in_the_order_they_are_listed_and_leaves_out_the_absent() {
        assert_eq!(
            kind_counts(&all_hosts()),
            [(HostKind::Ssh, 5), (HostKind::Telnet, 1)]
        );
        assert_eq!(kind_counts(&[]), []);
    }

    #[test]
    fn a_kind_whose_last_host_is_gone_stops_hiding_everything() {
        let counts = [(HostKind::Ssh, 5)];
        assert_eq!(
            settled_kind(Some(HostKind::Ssh), &counts),
            Some(HostKind::Ssh)
        );
        assert_eq!(settled_kind(Some(HostKind::Telnet), &counts), None);
        assert_eq!(settled_kind(None, &counts), None);
    }

    #[test]
    fn pressing_the_kind_that_is_set_shows_every_kind_again() {
        assert_eq!(pressed_kind(None, Some(HostKind::Ssh)), Some(HostKind::Ssh));
        assert_eq!(pressed_kind(Some(HostKind::Ssh), Some(HostKind::Ssh)), None);
        assert_eq!(
            pressed_kind(Some(HostKind::Ssh), Some(HostKind::Rdp)),
            Some(HostKind::Rdp)
        );
        assert_eq!(pressed_kind(Some(HostKind::Ssh), None), None);
    }

    // The sections shown.

    #[test]
    fn lists_each_section_with_the_hosts_the_filters_leave() {
        let sections = sections_with(&["Staging"]);
        let all = shown_sections(&sections, &HostFilter::default());
        assert_eq!(
            names(&all),
            [
                ("folder:lab".to_string(), vec!["console".to_string()]),
                ("folder:production".to_string(), vec!["bastion".to_string()]),
                (
                    "folder:production/web".to_string(),
                    vec![
                        "web-01".to_string(),
                        "web-02".to_string(),
                        "web-03".to_string()
                    ]
                ),
                ("folder:staging".to_string(), vec![]),
                (UNFILED_KEY.to_string(), vec!["loose".to_string()]),
            ]
        );
        let telnet = shown_sections(
            &sections,
            &HostFilter {
                kind: Some(HostKind::Telnet),
                ..Default::default()
            },
        );
        let listed: Vec<usize> = telnet.iter().map(|entry| entry.hosts.len()).collect();
        assert_eq!(listed, [1, 0, 0, 0, 0]);
    }

    #[test]
    fn draws_a_section_that_shows_a_host_an_empty_folder_and_mid_drag_every_folder() {
        let sections = sections_with(&["Staging"]);
        let filter = HostFilter {
            kind: Some(HostKind::Telnet),
            ..Default::default()
        };
        let shown = shown_sections(&sections, &filter);
        let drawn = |filtering: bool, dragging: bool| -> Vec<String> {
            shown
                .iter()
                .filter(|entry| section_rendered(entry, filtering, dragging))
                .map(|entry| entry.section.label.clone())
                .collect()
        };
        // Narrowed: only what shows a host.
        assert_eq!(drawn(true, false), ["Lab"]);
        // Not narrowed, the folder nothing is filed in keeps its place.
        assert_eq!(drawn(false, false), ["Lab", "Staging"]);
        // Mid-drag every folder is somewhere to drop; the hosts in no folder are no folder.
        assert_eq!(
            drawn(false, true),
            ["Lab", "Production", "Production / Web", "Staging"]
        );
    }

    #[test]
    fn walks_the_hosts_in_the_order_of_the_sections_or_of_the_sorted_table() {
        let sections = sections_with(&[]);
        let filter = HostFilter::default();
        let shown = shown_sections(&sections, &filter);
        assert_eq!(
            ordered_keys(true, &shown, &[]),
            [
                "profile:console",
                "ssh:bastion",
                "ssh:web-01",
                "ssh:web-02",
                "ssh:web-03",
                "ssh:loose"
            ]
        );
        let sort = HostsTableSort {
            column: Some(HostsTableColumn::Name),
            descending: true,
        };
        let sorted = sorted_rows(&all_hosts(), &profiles(), &filter, sort, false);
        assert_eq!(
            ordered_keys(false, &shown, &sorted),
            [
                "ssh:web-03",
                "ssh:web-02",
                "ssh:web-01",
                "ssh:loose",
                "profile:console",
                "ssh:bastion"
            ]
        );
    }

    // The columns and their sort.

    #[test]
    fn cards_follow_the_folders_and_the_table_does_until_a_column_is_picked() {
        let by_name = HostsTableSort {
            column: Some(HostsTableColumn::Name),
            descending: false,
        };
        let by_folder = HostsTableSort::default();
        assert!(is_arranged(HostsTabView::Cards, by_name));
        assert!(is_arranged(HostsTabView::Table, by_folder));
        assert!(!is_arranged(HostsTabView::Table, by_name));
    }

    #[test]
    fn sorts_only_the_rows_the_filters_leave_and_none_while_arranged() {
        let sort = HostsTableSort {
            column: Some(HostsTableColumn::Kind),
            descending: false,
        };
        let filter = HostFilter {
            matching: Some(set(&["ssh:web-02", "profile:console", "ssh:loose"])),
            ..Default::default()
        };
        let rows = sorted_rows(&all_hosts(), &profiles(), &filter, sort, false);
        let listed: Vec<(&str, HostKind)> = rows
            .iter()
            .map(|row| (row.name.as_str(), row.kind))
            .collect();
        assert_eq!(
            listed,
            [
                // Ties fall back to the name.
                ("loose", HostKind::Ssh),
                ("web-02", HostKind::Ssh),
                ("console", HostKind::Telnet)
            ]
        );
        assert!(sorted_rows(&all_hosts(), &profiles(), &filter, sort, true).is_empty());
    }

    #[test]
    fn takes_a_drop_only_in_the_hosts_own_whole_order() {
        let ready = DropGate {
            config_ready: true,
            saved_ready: true,
            filtering: false,
            arranged: true,
            mutating: false,
        };
        assert!(droppable(ready));
        for gate in [
            DropGate {
                config_ready: false,
                ..ready
            },
            DropGate {
                saved_ready: false,
                ..ready
            },
            DropGate {
                filtering: true,
                ..ready
            },
            DropGate {
                arranged: false,
                ..ready
            },
            DropGate {
                mutating: true,
                ..ready
            },
        ] {
            assert!(!droppable(gate), "{gate:?}");
        }
    }

    // This computer and the empty states.

    #[test]
    fn shows_this_computer_while_every_kind_does_and_a_search_finds_it() {
        assert!(local_shown(None, "", 0));
        assert!(!local_shown(Some(HostKind::Ssh), "", 3));
        assert!(local_shown(None, "local", 0));
        assert!(!local_shown(None, "web", 0));
        // Found by what runs on it.
        assert!(local_shown(None, "web", 1));
    }

    #[test]
    fn says_that_nothing_is_saved_or_that_nothing_matches() {
        assert_eq!(empty_list(0, 0, true, 0, ""), Some(EmptyList::NoHosts));
        assert_eq!(empty_list(4, 2, false, 0, "web"), None);
        // This computer or a host that is not saved still shows.
        assert_eq!(empty_list(4, 0, true, 0, "local"), None);
        assert_eq!(empty_list(4, 0, false, 1, "edge"), None);
        let typed = empty_list(4, 0, false, 0, "  edge-9 ").expect("nothing matches");
        assert_eq!(typed.title(), "No hosts match.");
        assert_eq!(typed.action().as_deref(), Some("Add “edge-9”"));
        // A kind alone leaves nothing to add.
        let kind = empty_list(4, 0, false, 0, " ").expect("nothing matches");
        assert_eq!(kind.action(), None);
        assert_eq!(EmptyList::NoHosts.title(), "No saved hosts yet.");
        assert_eq!(
            EmptyList::NoHosts.action().as_deref(),
            Some("Add your first host")
        );
    }

    // The search and Enter.

    #[test]
    fn enter_opens_the_best_match_among_the_kind_that_is_listed() {
        let hosts = all_hosts();
        let found = search_match(&hosts, None, " Web-02 ");
        assert_eq!(
            found.best.as_ref().map(ManagedHost::key).as_deref(),
            Some("ssh:web-02")
        );
        assert!(!found.dials);
        assert_eq!(
            search_enter(&found, " Web-02 "),
            SearchEnter::Open(found.best.clone().expect("a match"))
        );
        // Among the Telnet hosts it is none of them, and the name of a host is no address.
        let telnet = search_match(&hosts, Some(HostKind::Telnet), "web-02");
        assert_eq!(telnet.best, None);
        assert!(!telnet.dials);
        assert_eq!(search_enter(&telnet, "web-02"), SearchEnter::Nothing);
    }

    #[test]
    fn enter_dials_what_no_host_is_called() {
        let hosts = all_hosts();
        let found = search_match(&hosts, None, " admin@edge-9:2222 ");
        assert_eq!(found.best, None);
        assert!(found.dials);
        assert_eq!(
            search_enter(&found, " admin@edge-9:2222 "),
            SearchEnter::Dial("admin@edge-9:2222".into())
        );
        // A bare word is an address among SSH hosts, not among other kinds.
        assert!(search_match(&hosts, Some(HostKind::Ssh), "edge-9").dials);
        assert!(!search_match(&hosts, Some(HostKind::Telnet), "edge-9").dials);
        assert!(search_match(&hosts, Some(HostKind::Telnet), "admin@edge-9").dials);
        // Words that are no address connect nothing.
        let words = search_match(&hosts, None, "no such host");
        assert_eq!(search_enter(&words, "no such host"), SearchEnter::Nothing);
    }

    // Clicks and the selection.

    #[test]
    fn a_plain_click_opens_and_remembers_where_a_range_starts() {
        let ordered = keys(&["a", "b", "c", "d"]);
        let mut selection = HostSelection::default();
        assert_eq!(
            selection.activate("b", click(1), SidebarOpenGesture::Click, &ordered),
            Activated::Open { repeat: false }
        );
        assert_eq!(selection.anchor.as_deref(), Some("b"));
        assert!(selection.keys.is_empty());
        // The second click of a double-click repeats where one click opens.
        assert_eq!(
            selection.activate("b", click(2), SidebarOpenGesture::Click, &ordered),
            Activated::Open { repeat: true }
        );
        // Shift-click selects the range from the last host clicked.
        let shift = HostActivation {
            extend_selection: true,
            ..click(1)
        };
        assert_eq!(
            selection.activate("d", shift, SidebarOpenGesture::Click, &ordered),
            Activated::Selected
        );
        assert_eq!(selection.keys, BTreeSet::from_iter(keys(&["b", "c", "d"])));
        assert_eq!(selection.anchor.as_deref(), Some("b"));
    }

    #[test]
    fn ctrl_click_toggles_and_a_range_without_a_start_is_the_host_itself() {
        let ordered = keys(&["a", "b", "c"]);
        let mut selection = HostSelection::default();
        let ctrl = HostActivation {
            toggle_selection: true,
            ..click(1)
        };
        selection.activate("c", ctrl, SidebarOpenGesture::Click, &ordered);
        selection.activate("a", ctrl, SidebarOpenGesture::Click, &ordered);
        assert_eq!(selection.keys, BTreeSet::from_iter(keys(&["a", "c"])));
        selection.activate("a", ctrl, SidebarOpenGesture::Click, &ordered);
        assert_eq!(selection.keys, BTreeSet::from_iter(keys(&["c"])));
        assert_eq!(selection.anchor.as_deref(), Some("a"));

        let mut fresh = HostSelection::default();
        let shift = HostActivation {
            extend_selection: true,
            ..click(1)
        };
        fresh.activate("b", shift, SidebarOpenGesture::Click, &ordered);
        assert_eq!(fresh.keys, BTreeSet::from_iter(keys(&["b"])));
        assert_eq!(fresh.anchor.as_deref(), Some("b"));
    }

    #[test]
    fn where_hosts_open_on_a_double_click_the_first_click_selects() {
        let ordered = keys(&["a", "b"]);
        let mut selection = HostSelection::default();
        assert_eq!(
            selection.activate("a", click(1), SidebarOpenGesture::DoubleClick, &ordered),
            Activated::Selected
        );
        assert_eq!(selection.keys, BTreeSet::from_iter(keys(&["a"])));
        // The second click opens, and is no repeat of an opening.
        assert_eq!(
            selection.activate("a", click(2), SidebarOpenGesture::DoubleClick, &ordered),
            Activated::Open { repeat: false }
        );
        assert_eq!(
            selection.activate("a", click(3), SidebarOpenGesture::DoubleClick, &ordered),
            Activated::Nothing
        );
        // From the keyboard a host opens under either setting, and no range starts there.
        let mut keyboard = HostSelection::default();
        assert_eq!(
            keyboard.activate("b", click(0), SidebarOpenGesture::DoubleClick, &ordered),
            Activated::Open { repeat: false }
        );
        assert_eq!(keyboard.anchor, None);
    }

    #[test]
    fn the_header_box_selects_every_host_shown_or_none() {
        let ordered = keys(&["a", "b", "c"]);
        let mut selection = HostSelection::default();
        assert!(!selection.all_selected(&ordered));
        selection.toggle("b");
        selection.toggle_all(&ordered);
        assert!(selection.all_selected(&ordered));
        selection.toggle_all(&ordered);
        assert!(selection.keys.is_empty());
        // Nothing shown is not everything selected.
        assert!(!HostSelection::default().all_selected(&[]));
    }

    #[test]
    fn a_deleted_host_drops_out_of_the_selection() {
        let mut selection = HostSelection::default();
        selection.select_all(&keys(&["a", "b", "c"]));
        selection.retain(|key| key != "b");
        assert_eq!(selection.keys, BTreeSet::from_iter(keys(&["a", "c"])));
        selection.clear();
        assert_eq!(selection, HostSelection::default());
    }

    // The keys.

    /// Three cards to a row, 100 wide and 60 apart.
    fn grid(ordered: &[String]) -> impl Fn(&str) -> Option<CardBounds> + '_ {
        |key| {
            let index = ordered.iter().position(|candidate| candidate == key)?;
            Some(CardBounds {
                top: (index / 3) as f32 * 60.,
                left: (index % 3) as f32 * 108.,
                width: 100.,
            })
        }
    }

    fn press(key: &str) -> KeyPress<'_> {
        KeyPress {
            key,
            ..Default::default()
        }
    }

    #[test]
    fn the_arrows_walk_the_cards_as_they_wrap() {
        let ordered = keys(&["a", "b", "c", "d", "e"]);
        let bounds = grid(&ordered);
        let selection = HostSelection::default();
        let to = |key: &str, focused: Option<&str>| {
            list_key(
                press(key),
                &ordered,
                &selection,
                focused,
                &bounds,
                HostsTabView::Cards,
            )
        };
        let moved = |key: &str| ListKey::Move {
            to: key.into(),
            extend: false,
        };
        // Without a host that has the keys, the first one is the tab stop.
        assert_eq!(to("right", None), moved("b"));
        assert_eq!(to("down", Some("b")), moved("e"));
        assert_eq!(to("up", Some("e")), moved("b"));
        assert_eq!(to("left", Some("d")), moved("c"));
        assert_eq!(to("end", Some("a")), moved("e"));
        assert_eq!(to("home", Some("e")), moved("a"));
        // A host that is listed no more gives the keys back to the first.
        assert_eq!(to("right", Some("gone")), moved("b"));
        assert_eq!(to("x", Some("a")), ListKey::Pass);
    }

    #[test]
    fn a_table_is_a_column_and_leaves_left_and_right_alone() {
        let ordered = keys(&["a", "b", "c"]);
        let selection = HostSelection::default();
        let to = |key: &str| {
            list_key(
                press(key),
                &ordered,
                &selection,
                Some("b"),
                &|_| None,
                HostsTabView::Table,
            )
        };
        assert_eq!(
            to("down"),
            ListKey::Move {
                to: "c".into(),
                extend: false
            }
        );
        assert_eq!(
            to("up"),
            ListKey::Move {
                to: "a".into(),
                extend: false
            }
        );
        assert_eq!(to("left"), ListKey::Pass);
        assert_eq!(to("right"), ListKey::Pass);
    }

    #[test]
    fn shift_with_an_arrow_drags_the_selection_along() {
        let ordered = keys(&["a", "b", "c", "d"]);
        let mut selection = HostSelection::default();
        let outcome = list_key(
            KeyPress {
                key: "down",
                shift: true,
                ..Default::default()
            },
            &ordered,
            &selection,
            Some("b"),
            &|_| None,
            HostsTabView::Table,
        );
        assert_eq!(
            outcome,
            ListKey::Move {
                to: "c".into(),
                extend: true
            }
        );
        selection.extend_to("b", "c", &ordered);
        selection.extend_to("c", "d", &ordered);
        assert_eq!(selection.keys, BTreeSet::from_iter(keys(&["b", "c", "d"])));
        // Back past where it started.
        selection.extend_to("d", "a", &ordered);
        assert_eq!(selection.keys, BTreeSet::from_iter(keys(&["a", "b"])));
        assert_eq!(selection.anchor.as_deref(), Some("b"));
    }

    #[test]
    fn the_keys_of_the_selection_and_of_deleting() {
        let ordered = keys(&["a", "b", "c"]);
        let none = HostSelection::default();
        let mut some = HostSelection::default();
        some.toggle("c");
        some.toggle("a");
        let key = |press: KeyPress<'_>, selection: &HostSelection, focused: Option<&str>| {
            list_key(
                press,
                &ordered,
                selection,
                focused,
                &|_| None,
                HostsTabView::Table,
            )
        };
        let command = |key: &'static str| KeyPress {
            key,
            command: true,
            ..Default::default()
        };
        assert_eq!(key(command("a"), &none, None), ListKey::SelectAll);
        // With Shift or Alt it is another shortcut.
        let shifted = KeyPress {
            shift: true,
            ..command("a")
        };
        assert_eq!(key(shifted, &none, None), ListKey::Pass);
        // Escape lets go of a selection, and is left alone without one.
        assert_eq!(key(press("escape"), &some, None), ListKey::ClearSelection);
        assert_eq!(key(press("escape"), &none, None), ListKey::Pass);
        // Delete takes the selection, or else the host that has the keys.
        assert_eq!(
            key(press("delete"), &some, Some("b")),
            ListKey::Delete(keys(&["a", "c"]))
        );
        assert_eq!(
            key(press("delete"), &none, Some("b")),
            ListKey::Delete(keys(&["b"]))
        );
        assert_eq!(key(command("delete"), &none, Some("b")), ListKey::Pass);
        // With Ctrl or Alt the arrows belong to someone else.
        assert_eq!(key(command("down"), &none, Some("b")), ListKey::Pass);
        let alt = KeyPress {
            key: "down",
            alt: true,
            ..Default::default()
        };
        assert_eq!(key(alt, &none, Some("b")), ListKey::Pass);
        // Nothing listed: nothing to walk or delete.
        assert_eq!(
            list_key(
                press("down"),
                &[],
                &none,
                None,
                &|_| None,
                HostsTabView::Table
            ),
            ListKey::Pass
        );
        assert_eq!(
            list_key(
                press("delete"),
                &[],
                &none,
                None,
                &|_| None,
                HostsTabView::Table
            ),
            ListKey::Pass
        );
    }

    /// `onListKeyDown` leaves what is pressed on the rows beneath a host alone, but for the
    /// selection; the row of a session has Alt+Up and Alt+Down of its own.
    #[test]
    fn the_rows_beneath_a_host_have_keys_of_their_own() {
        let ordered = keys(&["a", "b", "c"]);
        let mut some = HostSelection::default();
        some.toggle("c");
        let on_row = |key: &'static str| KeyPress {
            key,
            in_rows: true,
            ..Default::default()
        };
        let key = |press: KeyPress<'_>| {
            list_key(
                press,
                &ordered,
                &some,
                Some("b"),
                &|_| None,
                HostsTabView::Table,
            )
        };
        for pressed in ["down", "up", "home", "delete", "enter", "space"] {
            assert_eq!(key(on_row(pressed)), ListKey::Pass, "{pressed}");
        }
        let all = KeyPress {
            command: true,
            ..on_row("a")
        };
        assert_eq!(key(all), ListKey::SelectAll);
        assert_eq!(key(on_row("escape")), ListKey::ClearSelection);

        let alt = |key: &'static str| KeyPress {
            alt: true,
            ..on_row(key)
        };
        assert_eq!(session_row_key(alt("up")), Some(SessionStep::Up));
        assert_eq!(session_row_key(alt("down")), Some(SessionStep::Down));
        assert_eq!(session_row_key(alt("left")), None);
        assert_eq!(session_row_key(on_row("down")), None);
    }

    /// Checked in the client with the keys on the menu button of a host's card: the arrows,
    /// Home and End went on from that card, Delete asked for that host, Ctrl+A and Escape
    /// were the selection's, and Enter and Space opened the button's menu again.
    #[test]
    fn a_button_of_a_hosts_line_keeps_enter_and_space_and_leaves_the_rest_to_the_list() {
        let ordered = keys(&["a", "b", "c"]);
        let none = HostSelection::default();
        let on_button = |key: &'static str| KeyPress {
            key,
            on_button: true,
            ..Default::default()
        };
        let key = |press: KeyPress<'_>, selection: &HostSelection| {
            list_key(
                press,
                &ordered,
                selection,
                Some("b"),
                &|_| None,
                HostsTabView::Table,
            )
        };
        for pressed in ["enter", "space"] {
            assert_eq!(key(on_button(pressed), &none), ListKey::Pass, "{pressed}");
            // On the line itself they are the host's.
            assert!(matches!(
                key(press(pressed), &none),
                ListKey::Activate { key, .. } if key == "b"
            ));
        }
        let shifted = KeyPress {
            shift: true,
            ..on_button("enter")
        };
        assert_eq!(key(shifted, &none), ListKey::Pass);
        let moved = |to: &str| ListKey::Move {
            to: to.into(),
            extend: false,
        };
        assert_eq!(key(on_button("down"), &none), moved("c"));
        assert_eq!(key(on_button("home"), &none), moved("a"));
        assert_eq!(
            key(on_button("delete"), &none),
            ListKey::Delete(vec!["b".into()])
        );
        let all = KeyPress {
            command: true,
            ..on_button("a")
        };
        assert_eq!(key(all, &none), ListKey::SelectAll);
        let mut some = HostSelection::default();
        some.toggle("c");
        assert_eq!(key(on_button("escape"), &some), ListKey::ClearSelection);
    }

    #[test]
    fn the_plus_opens_what_new_terminals_are_set_to_be_and_asks_only_where_it_is_set_to() {
        use crate::hosts::sidebar_sessions::KeptLink;
        use crate::hosts::sidebar_sessions::fixtures::{build, listing, session};
        let open = |label: &str| NewOnHost::Open {
            label: label.into(),
        };
        // Only Rex was found on the host, and its server runs.
        let rex = listing(&build(), &[session("main")]);
        // Nothing keeps sessions there: one kind, and nothing to ask.
        assert_eq!(
            new_on_host("New session", NewTerminalKind::Ask, None, None),
            open("New session")
        );
        assert_eq!(
            new_on_host("New session", NewTerminalKind::Ask, Some(&rex), None),
            NewOnHost::Ask {
                label: "New session or Rex session".into(),
                servers: vec![SessionServer::Rex],
            }
        );
        assert_eq!(
            new_on_host("New terminal", NewTerminalKind::Rex, Some(&rex), None),
            open("New Rex session")
        );
        assert_eq!(
            new_on_host("New session", NewTerminalKind::Normal, Some(&rex), None),
            open("New session")
        );
        // Set to tmux where only Rex was found: an ordinary one.
        assert_eq!(
            new_on_host("New session", NewTerminalKind::Tmux, Some(&rex), None),
            open("New session")
        );
        // A Rex server that is known not to run takes no session: nothing to ask.
        let mut stopped = rex.clone();
        stopped.record.running = false;
        assert_eq!(
            new_on_host("New session", NewTerminalKind::Ask, Some(&stopped), None),
            open("New session")
        );
        // A host that keeps nothing yet is listed nowhere: what was found on it is offered.
        let mut found = rex.record.clone();
        found.sessions.clear();
        assert_eq!(
            new_on_host_found("New terminal", NewTerminalKind::Ask, Some(&found), true),
            NewOnHost::Ask {
                label: "New terminal or Rex session".into(),
                servers: vec![SessionServer::Rex],
            }
        );
        // The tab lists nothing of such a host, and is told what was found on it. Read as it
        // is now, tmux takes a first session and a Rex server that does not run takes none.
        let mut first = UnlistedKept {
            record: found.clone(),
            link: Some(KeptLink::of(KeptLinkState::Live)),
        };
        first.record.servers = Some(vec![SessionServer::Rex, SessionServer::Tmux]);
        first.record.running = false;
        assert_eq!(
            new_on_host("New session", NewTerminalKind::Ask, None, Some(&first)),
            NewOnHost::Ask {
                label: "New session or tmux session".into(),
                servers: vec![SessionServer::Tmux],
            }
        );
        assert_eq!(
            new_on_host("New session", NewTerminalKind::Tmux, None, Some(&first)),
            open("New tmux session")
        );
        // Nothing was tried yet: its Rex server may run.
        first.link = None;
        assert_eq!(
            new_on_host("New session", NewTerminalKind::Ask, None, Some(&first)),
            NewOnHost::Ask {
                label: "New session or Rex or tmux session".into(),
                servers: vec![SessionServer::Rex, SessionServer::Tmux],
            }
        );
        // What the tab lists of a host is what counts where it lists something.
        assert_eq!(
            new_on_host(
                "New session",
                NewTerminalKind::Ask,
                Some(&rex),
                Some(&first)
            ),
            NewOnHost::Ask {
                label: "New session or Rex session".into(),
                servers: vec![SessionServer::Rex],
            }
        );
        let mut both = rex.clone();
        both.record.servers = Some(vec![SessionServer::Rex, SessionServer::Tmux]);
        assert_eq!(
            new_on_host("New terminal", NewTerminalKind::Ask, Some(&both), None),
            NewOnHost::Ask {
                label: "New terminal or Rex or tmux session".into(),
                servers: vec![SessionServer::Rex, SessionServer::Tmux],
            }
        );
    }

    #[test]
    fn enter_and_space_click_the_host_that_has_the_keys() {
        let ordered = keys(&["a", "b"]);
        let none = HostSelection::default();
        let key = |press: KeyPress<'_>, focused: Option<&str>| {
            list_key(
                press,
                &ordered,
                &none,
                focused,
                &|_| None,
                HostsTabView::Cards,
            )
        };
        let keyboard = HostActivation {
            clicks: Some(0),
            ..Default::default()
        };
        assert_eq!(
            key(press("enter"), Some("b")),
            ListKey::Activate {
                key: "b".into(),
                gesture: keyboard
            }
        );
        // No host took the keys yet: the first one has them.
        assert_eq!(
            key(press("space"), None),
            ListKey::Activate {
                key: "a".into(),
                gesture: keyboard
            }
        );
        // Shift+Enter is another session, or a longer selection where there is one.
        let shift = |key: &'static str| KeyPress {
            key,
            shift: true,
            ..Default::default()
        };
        assert_eq!(key_activation(shift("enter")), Some(SHIFT_ENTER));
        // The click Enter makes has lost Ctrl; the one Space makes still has it.
        let command = |key: &'static str| KeyPress {
            key,
            command: true,
            ..Default::default()
        };
        assert_eq!(key_activation(command("enter")), Some(keyboard));
        assert_eq!(
            key_activation(command("space")),
            Some(HostActivation {
                toggle_selection: true,
                ..keyboard
            })
        );
        assert_eq!(
            key_activation(shift("space")),
            Some(HostActivation {
                new_session: true,
                extend_selection: true,
                ..keyboard
            })
        );
        assert_eq!(key_activation(press("a")), None);
        // Nothing listed: nothing to click.
        assert_eq!(
            list_key(
                press("enter"),
                &[],
                &none,
                None,
                &|_| None,
                HostsTabView::Cards
            ),
            ListKey::Pass
        );
    }

    #[test]
    fn the_tab_stop_is_the_host_the_keys_went_to_while_it_is_listed() {
        let ordered = keys(&["a", "b"]);
        assert_eq!(tab_stop(Some("b"), &ordered), Some("b"));
        assert_eq!(tab_stop(Some("gone"), &ordered), Some("a"));
        assert_eq!(tab_stop(None, &ordered), Some("a"));
        assert_eq!(tab_stop(Some("a"), &[]), None);
    }

    // What a card lists beneath a host.

    #[test]
    fn only_a_session_with_several_terminals_folds_and_a_search_unfolds_all() {
        let mut folds = SessionFolds::default();
        let session = "rex:ssh:web-01:main";
        assert!(is_session_row_key(session));
        // A session shows its terminals once it is unfolded.
        assert!(!folds.is_expanded(false, session));
        assert_eq!(folds.set_expanded(false, session, true), None);
        assert!(folds.is_expanded(false, session));
        // A search unfolds everything it finds; what is folded meanwhile goes with it.
        let other = "rex:ssh:web-01:logs";
        assert!(folds.is_expanded(true, other));
        assert_eq!(folds.set_expanded(true, other, false), None);
        assert!(!folds.is_expanded(true, other));
        folds.narrowed();
        assert!(folds.is_expanded(true, other));
        assert!(!folds.is_expanded(false, other));
        // A host's own fold is kept for every window.
        assert!(folds.is_expanded(false, "ssh:web-01"));
        assert_eq!(
            folds.set_expanded(false, "ssh:web-01", false),
            Some(("ssh:web-01".to_string(), true))
        );
        assert!(!folds.is_expanded(false, "ssh:web-01"));
        assert_eq!(folds.set_expanded(false, "ssh:web-01", false), None);
    }

    #[test]
    fn says_what_closing_the_tabs_of_a_host_leaves_running() {
        assert_eq!(close_tabs_label(1, None), "Close its tab");
        assert_eq!(close_tabs_label(3, None), "Close its 3 tabs");
        assert_eq!(
            close_tabs_label(2, Some("Rex and tmux")),
            "Close its 2 tabs. Rex and tmux sessions keep running."
        );
    }

    #[test]
    fn the_last_column_says_open_for_a_host_tabs_are_open_to() {
        let host = ManagedHost::ssh(ssh_host("web-01", None));
        let row = hosts_table_row(&host, None);
        let live = |connected, connecting| {
            Some(LiveCounts {
                connected,
                connecting,
            })
        };
        assert_eq!(last_used_label(&row, live(1, 0), 0), "Open");
        assert_eq!(last_used_label(&row, live(0, 1), 0), "Open");
        assert_eq!(
            last_used_label(&row, live(0, 0), 0),
            format_last_used(None, 0)
        );
        assert_eq!(last_used_label(&row, None, 0), format_last_used(None, 0));
        assert_eq!(live_dot(live(2, 1)), Some(LiveDot::Connected));
        assert_eq!(live_dot(live(0, 1)), Some(LiveDot::Connecting));
        assert_eq!(live_dot(live(0, 0)), None);
        assert_eq!(live_dot(None), None);
    }

    // The menu's moves.

    #[test]
    fn a_host_moves_up_or_down_among_the_hosts_of_its_section() {
        let sections = sections_with(&[]);
        assert_eq!(
            menu_moves(&sections, "ssh:web-02", true),
            MenuMoves {
                up: Some(keys(&["ssh:web-02", "ssh:web-01", "ssh:web-03"])),
                down: Some(keys(&["ssh:web-01", "ssh:web-03", "ssh:web-02"])),
            }
        );
        let first = menu_moves(&sections, "ssh:web-01", true);
        assert_eq!(first.up, None);
        assert!(first.down.is_some());
        let last = menu_moves(&sections, "ssh:web-03", true);
        assert!(last.up.is_some());
        assert_eq!(last.down, None);
        // Alone in its folder, unknown, or while the order on screen is not the hosts' own.
        assert_eq!(
            menu_moves(&sections, "ssh:bastion", true),
            MenuMoves::default()
        );
        assert_eq!(
            menu_moves(&sections, "ssh:gone", true),
            MenuMoves::default()
        );
        assert_eq!(
            menu_moves(&sections, "ssh:web-02", false),
            MenuMoves::default()
        );
    }
}
