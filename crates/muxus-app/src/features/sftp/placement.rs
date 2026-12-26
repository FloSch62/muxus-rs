//! Where the file browser sits and how wide it is: `client/src/file-browser.ts`,
//! `sftp-panel-width.ts` and `sftp-panel-state.ts`.
//!
//! The file browser either opens beside an SSH terminal, one tab at a time, or
//! sits behind a tab in the window sidebar and follows the active session.
//! Every way of opening it goes through here, so each behaves the same
//! wherever the browser is docked. The state these rules read and write
//! (preferences, the sidebar view, each tab's `sftpOpen`) belongs to the app;
//! it reaches them through [`FileBrowserStores`].

use muxus_core::api::{SftpEntry, SftpEntryType};
use muxus_core::js::js_trim;

/// `fileBrowserPosition` preference: beside each tab's terminal (`Pane`) or docked in the
/// window sidebar behind the rail's file tab (`Sidebar`).
pub use muxus_store::prefs::state::FileBrowserPosition;

/// `SidebarView` of `state/ui.ts`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SidebarView {
    #[default]
    Hosts,
    Files,
}

/// `FileBrowserPlacement`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileBrowserPlacement {
    pub position: FileBrowserPosition,
    pub sidebar_collapsed: bool,
    pub focus_mode: bool,
    pub sidebar_view: SidebarView,
}

/// Whether the browser for a tab is on screen. `tab_sftp_open` is the tab's
/// `sftpOpen`, `None` without a tab.
pub fn is_file_browser_shown(
    placement: &FileBrowserPlacement,
    tab_sftp_open: Option<bool>,
) -> bool {
    if placement.position == FileBrowserPosition::Pane {
        return tab_sftp_open == Some(true);
    }
    !placement.sidebar_collapsed
        && !placement.focus_mode
        && placement.sidebar_view == SidebarView::Files
}

/// The app state the placement rules read and change.
pub trait FileBrowserStores {
    fn placement(&self) -> FileBrowserPlacement;
    fn tab_sftp_open(&self, tab_id: &str) -> Option<bool>;
    fn set_tab_sftp_open(&mut self, tab_id: &str, open: bool);
    fn set_position(&mut self, position: FileBrowserPosition);
    fn set_sidebar_collapsed(&mut self, collapsed: bool);
    fn set_sidebar_view(&mut self, view: SidebarView);
}

/// Bring the browser for a tab on screen. The caller activates the tab.
pub fn show_file_browser(stores: &mut impl FileBrowserStores, tab_id: &str) {
    let placement = stores.placement();
    if placement.position == FileBrowserPosition::Pane {
        stores.set_tab_sftp_open(tab_id, true);
        return;
    }
    if placement.sidebar_collapsed {
        stores.set_sidebar_collapsed(false);
    }
    stores.set_sidebar_view(SidebarView::Files);
}

/// Show the browser for a tab, or put it away. Docked, that brings the hosts back.
pub fn toggle_file_browser(stores: &mut impl FileBrowserStores, tab_id: &str) {
    let placement = stores.placement();
    if !is_file_browser_shown(&placement, stores.tab_sftp_open(tab_id)) {
        show_file_browser(stores, tab_id);
    } else if placement.position == FileBrowserPosition::Pane {
        stores.set_tab_sftp_open(tab_id, false);
    } else {
        stores.set_sidebar_view(SidebarView::Hosts);
    }
}

/// Dock the browser elsewhere and keep the tab's browser in view there.
pub fn move_file_browser(
    stores: &mut impl FileBrowserStores,
    position: FileBrowserPosition,
    tab_id: Option<&str>,
) {
    stores.set_position(position);
    if let Some(tab_id) = tab_id {
        show_file_browser(stores, tab_id);
    }
}

/// Whether the browser is on screen where it is one of the sidebar's panels, as from 0.18
/// (`isFileBrowserShown`): while its panel is in front of the open sidebar.
pub fn is_files_panel_shown(
    sidebar_collapsed: bool,
    focus_mode: bool,
    sidebar_view: SidebarView,
    sidebar_panel_open: bool,
) -> bool {
    !sidebar_collapsed && !focus_mode && sidebar_panel_open && sidebar_view == SidebarView::Files
}

/// What the docked browser knows about the active tab.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BrowserTabFacts {
    /// The profile's kind (`ssh`, `local`, …); `None` for an empty tab.
    pub profile_kind: Option<String>,
    /// The session's own connection.
    pub conn_id: Option<String>,
    /// `connecting`, `connected`, `interrupted`, `closed`, `idle`.
    pub status: String,
    pub sftp_available: Option<bool>,
    /// The session runs the computer's `ssh` program.
    pub system_open_ssh: bool,
}

/// The connection whose files the browser shows for a tab: the session's own SSH connection,
/// or this computer for a local session. `None` for a tab without files, which
/// [`file_browser_unavailable_reason`] explains.
pub fn file_browser_connection(tab: Option<&BrowserTabFacts>) -> Option<String> {
    let tab = tab?;
    match tab.profile_kind.as_deref()? {
        "local" => Some(muxus_ssh::sftp::LOCAL_FILES_CONNECTION.to_string()),
        _ => tab
            .conn_id
            .clone()
            .filter(|conn_id| !conn_id.is_empty() && tab.sftp_available != Some(false)),
    }
}

/// Why the sidebar's browser has no files to show for the active tab.
pub fn file_browser_unavailable_reason(tab: Option<&BrowserTabFacts>) -> &'static str {
    let Some(kind) = tab.and_then(|tab| tab.profile_kind.as_deref()) else {
        return "Open an SSH or local session to browse its files.";
    };
    let tab = tab.expect("a tab with a profile");
    if kind != "ssh" {
        return "Only SSH and local sessions have a file browser.";
    }
    if tab.sftp_available == Some(false) {
        return if tab.system_open_ssh {
            "The file browser is not available for this system OpenSSH session."
        } else {
            "SFTP is turned off for this host."
        };
    }
    if tab.status == "connecting" {
        return "Waiting for the session to connect…";
    }
    "The session is not connected."
}

pub const DEFAULT_SFTP_PANEL_WIDTH: f32 = 380.;
pub const MIN_SFTP_PANEL_WIDTH: f32 = 280.;
pub const MIN_SFTP_WORKSPACE_WIDTH: f32 = 240.;

/// Keep the browser useful without letting it take more than 70% of its pane
/// or squeeze the terminal/editor below its practical minimum.
pub fn max_sftp_panel_width(container_width: f32) -> f32 {
    MIN_SFTP_PANEL_WIDTH.max(
        (container_width * 0.7)
            .min(container_width - MIN_SFTP_WORKSPACE_WIDTH)
            .floor(),
    )
}

/// `clampSftpPanelWidth`: rounded (half up, as `Math.round`) and clamped.
pub fn clamp_sftp_panel_width(width: f32, container_width: f32) -> f32 {
    MIN_SFTP_PANEL_WIDTH.max(max_sftp_panel_width(container_width).min((width + 0.5).floor()))
}

/// Choose the terminal directory only while the attached browser is following it.
pub fn initial_sftp_path(
    initial_path: &str,
    terminal_path: Option<&str>,
    follow_terminal_folder: bool,
) -> String {
    match terminal_path {
        Some(path) if follow_terminal_folder && !path.is_empty() => path.to_string(),
        _ => initial_path.to_string(),
    }
}

/// Where a file browser is, kept so it is there again after showing another session's files.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SftpPlace {
    pub path: String,
    /// Folders open in the tree, by their names within `path`.
    pub expanded: Vec<String>,
    /// The terminal folder it last went to; absent while it does not follow the terminal.
    pub followed_path: Option<String>,
}

impl SftpPlace {
    pub fn at(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            ..Self::default()
        }
    }
}

/// Where a file browser opens: where it was left, unless it follows a terminal that is in
/// another folder by now (`startingSftpPlace`).
pub fn starting_sftp_place(
    initial_path: &str,
    terminal_path: Option<&str>,
    follow_terminal_folder: bool,
    left: Option<&SftpPlace>,
) -> SftpPlace {
    let followed = terminal_path.filter(|path| follow_terminal_folder && !path.is_empty());
    if let Some(left) = left
        && (followed.is_none() || followed == left.followed_path.as_deref())
    {
        return left.clone();
    }
    match followed {
        Some(path) => SftpPlace {
            path: path.to_string(),
            expanded: Vec::new(),
            followed_path: Some(path.to_string()),
        },
        None => SftpPlace::at(initial_path),
    }
}

/// A folder, or a symbolic link that leads to one: what a double-click opens as a folder.
pub fn is_folder_entry(entry: &SftpEntry) -> bool {
    entry.kind == SftpEntryType::Dir
        || (entry.kind == SftpEntryType::Link && entry.target == Some(SftpEntryType::Dir))
}

/// A file, or a symbolic link that leads to one.
pub fn is_file_entry(entry: &SftpEntry) -> bool {
    entry.kind == SftpEntryType::File
        || (entry.kind == SftpEntryType::Link && entry.target == Some(SftpEntryType::File))
}

/// What a listing is called, for whoever cannot see which side it is on.
pub fn files_list_label(local: bool) -> &'static str {
    if local { "Local files" } else { "Remote files" }
}

/// The rows on show: dotfiles only when asked for, and names containing `filter`, ignoring
/// case (`visibleSftpEntries`).
pub fn visible_sftp_entries(
    entries: &[SftpEntry],
    show_hidden: bool,
    filter: &str,
) -> Vec<SftpEntry> {
    let needle = js_trim(filter).to_lowercase();
    entries
        .iter()
        .filter(|entry| {
            (show_hidden || !entry.name.starts_with('.'))
                && entry.name.to_lowercase().contains(&needle)
        })
        .cloned()
        .collect()
}

/// What the listing says once no row is on show, so a filter or hidden files never pass for
/// an empty folder; any name still matching is then hidden (`emptySftpListingLabel`).
pub fn empty_sftp_listing_label(entries: &[SftpEntry], filter: &str) -> &'static str {
    if entries.is_empty() {
        return "Empty directory";
    }
    if visible_sftp_entries(entries, true, filter).is_empty() {
        return "No files match";
    }
    if js_trim(filter).is_empty() {
        "Only hidden files"
    } else {
        "Only hidden files match"
    }
}

/// A panel narrower than this hides the modification times and puts the filter on a row of
/// its own (`@container (max-width: 359px)`), as the browser docked in the sidebar is.
pub const NARROW_PANEL_WIDTH: f32 = 360.;

/// A panel narrower than this has no room for the drag hint between the toolbar buttons and
/// the filter (`@container (max-width: 479px)`), as at the default width.
pub const COMPACT_PANEL_WIDTH: f32 = 480.;

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    #[derive(Default)]
    struct Stores {
        position: FileBrowserPosition,
        sidebar_collapsed: bool,
        focus_mode: bool,
        sidebar_view: SidebarView,
        tabs: HashMap<String, bool>,
    }

    impl FileBrowserStores for Stores {
        fn placement(&self) -> FileBrowserPlacement {
            FileBrowserPlacement {
                position: self.position,
                sidebar_collapsed: self.sidebar_collapsed,
                focus_mode: self.focus_mode,
                sidebar_view: self.sidebar_view,
            }
        }
        fn tab_sftp_open(&self, tab_id: &str) -> Option<bool> {
            self.tabs.get(tab_id).copied()
        }
        fn set_tab_sftp_open(&mut self, tab_id: &str, open: bool) {
            if let Some(tab) = self.tabs.get_mut(tab_id) {
                *tab = open;
            }
        }
        fn set_position(&mut self, position: FileBrowserPosition) {
            self.position = position;
        }
        fn set_sidebar_collapsed(&mut self, collapsed: bool) {
            self.sidebar_collapsed = collapsed;
        }
        fn set_sidebar_view(&mut self, view: SidebarView) {
            self.sidebar_view = view;
        }
    }

    fn with_ssh_tab(stores: &mut Stores) -> String {
        stores.tabs.insert("tab-1".into(), false);
        "tab-1".into()
    }

    const DOCKED: FileBrowserPlacement = FileBrowserPlacement {
        position: FileBrowserPosition::Sidebar,
        sidebar_collapsed: false,
        focus_mode: false,
        sidebar_view: SidebarView::Files,
    };

    #[test]
    fn follows_the_tab_beside_the_terminal() {
        let placement = FileBrowserPlacement {
            position: FileBrowserPosition::Pane,
            ..DOCKED
        };
        assert!(is_file_browser_shown(&placement, Some(true)));
        assert!(!is_file_browser_shown(&placement, Some(false)));
        assert!(!is_file_browser_shown(&placement, None));
    }

    #[test]
    fn follows_the_sidebar_tab_when_docked_there_whatever_the_tab_says() {
        assert!(is_file_browser_shown(&DOCKED, Some(false)));
        let hosts = FileBrowserPlacement {
            sidebar_view: SidebarView::Hosts,
            ..DOCKED
        };
        assert!(!is_file_browser_shown(&hosts, Some(true)));
    }

    #[test]
    fn is_hidden_with_the_sidebar() {
        let collapsed = FileBrowserPlacement {
            sidebar_collapsed: true,
            ..DOCKED
        };
        assert!(!is_file_browser_shown(&collapsed, None));
        let focus = FileBrowserPlacement {
            focus_mode: true,
            ..DOCKED
        };
        assert!(!is_file_browser_shown(&focus, None));
    }

    #[test]
    fn opens_beside_the_terminal_of_that_tab() {
        let mut stores = Stores::default();
        let id = with_ssh_tab(&mut stores);
        show_file_browser(&mut stores, &id);
        assert_eq!(stores.tab_sftp_open(&id), Some(true));
        assert_eq!(stores.sidebar_view, SidebarView::Hosts);
    }

    #[test]
    fn brings_the_sidebar_and_its_file_browser_tab_forward_when_docked_there() {
        let mut stores = Stores {
            position: FileBrowserPosition::Sidebar,
            sidebar_collapsed: true,
            ..Stores::default()
        };
        let id = with_ssh_tab(&mut stores);
        show_file_browser(&mut stores, &id);
        assert!(!stores.sidebar_collapsed);
        assert_eq!(stores.sidebar_view, SidebarView::Files);
        assert_eq!(stores.tab_sftp_open(&id), Some(false));
    }

    #[test]
    fn closes_the_browser_beside_the_terminal() {
        let mut stores = Stores::default();
        let id = with_ssh_tab(&mut stores);
        toggle_file_browser(&mut stores, &id);
        assert_eq!(stores.tab_sftp_open(&id), Some(true));
        toggle_file_browser(&mut stores, &id);
        assert_eq!(stores.tab_sftp_open(&id), Some(false));
    }

    #[test]
    fn switches_the_docked_sidebar_back_to_the_hosts_and_keeps_it_open() {
        let mut stores = Stores {
            position: FileBrowserPosition::Sidebar,
            ..Stores::default()
        };
        let id = with_ssh_tab(&mut stores);
        toggle_file_browser(&mut stores, &id);
        assert_eq!(stores.sidebar_view, SidebarView::Files);
        toggle_file_browser(&mut stores, &id);
        assert_eq!(stores.sidebar_view, SidebarView::Hosts);
        assert!(!stores.sidebar_collapsed);
    }

    #[test]
    fn opens_the_docked_browser_when_the_sidebar_is_hidden_on_its_file_tab() {
        let mut stores = Stores {
            position: FileBrowserPosition::Sidebar,
            sidebar_collapsed: true,
            sidebar_view: SidebarView::Files,
            ..Stores::default()
        };
        let id = with_ssh_tab(&mut stores);
        toggle_file_browser(&mut stores, &id);
        assert!(!stores.sidebar_collapsed);
        assert_eq!(stores.sidebar_view, SidebarView::Files);
    }

    #[test]
    fn docks_it_in_the_sidebar_with_the_file_browser_tab_in_front() {
        let mut stores = Stores::default();
        let id = with_ssh_tab(&mut stores);
        stores.set_tab_sftp_open(&id, true);
        move_file_browser(&mut stores, FileBrowserPosition::Sidebar, Some(&id));
        assert_eq!(stores.position, FileBrowserPosition::Sidebar);
        assert_eq!(stores.sidebar_view, SidebarView::Files);
    }

    #[test]
    fn opens_it_beside_the_terminal_of_the_tab_it_was_showing() {
        let mut stores = Stores {
            position: FileBrowserPosition::Sidebar,
            sidebar_view: SidebarView::Files,
            ..Stores::default()
        };
        let id = with_ssh_tab(&mut stores);
        move_file_browser(&mut stores, FileBrowserPosition::Pane, Some(&id));
        assert_eq!(stores.position, FileBrowserPosition::Pane);
        assert_eq!(stores.tab_sftp_open(&id), Some(true));
    }

    #[test]
    fn moving_without_a_session_only_changes_where_it_docks() {
        let mut stores = Stores {
            position: FileBrowserPosition::Sidebar,
            ..Stores::default()
        };
        move_file_browser(&mut stores, FileBrowserPosition::Pane, None);
        assert_eq!(stores.position, FileBrowserPosition::Pane);
        assert!(stores.tabs.is_empty());
    }

    #[test]
    fn says_why_for_each_kind_of_tab() {
        let facts = |kind: Option<&str>, status: &str, sftp: Option<bool>| BrowserTabFacts {
            system_open_ssh: false,
            profile_kind: kind.map(Into::into),
            conn_id: None,
            status: status.into(),
            sftp_available: sftp,
        };
        assert_eq!(
            file_browser_unavailable_reason(None),
            "Open an SSH or local session to browse its files."
        );
        assert_eq!(
            file_browser_unavailable_reason(Some(&facts(None, "idle", None))),
            "Open an SSH or local session to browse its files."
        );
        assert_eq!(
            file_browser_unavailable_reason(Some(&facts(Some("telnet"), "connected", None))),
            "Only SSH and local sessions have a file browser."
        );
        assert_eq!(
            file_browser_unavailable_reason(Some(&facts(Some("ssh"), "connected", Some(false)))),
            "SFTP is turned off for this host."
        );
        let system = BrowserTabFacts {
            system_open_ssh: true,
            ..facts(Some("ssh"), "connected", Some(false))
        };
        assert!(file_browser_unavailable_reason(Some(&system)).contains("system OpenSSH"));
        assert_eq!(
            file_browser_unavailable_reason(Some(&facts(Some("ssh"), "connecting", None))),
            "Waiting for the session to connect…"
        );
        assert_eq!(
            file_browser_unavailable_reason(Some(&facts(Some("ssh"), "closed", None))),
            "The session is not connected."
        );
    }

    fn tab(kind: Option<&str>, conn_id: Option<&str>, sftp: Option<bool>) -> BrowserTabFacts {
        BrowserTabFacts {
            profile_kind: kind.map(Into::into),
            conn_id: conn_id.map(Into::into),
            status: "connected".into(),
            sftp_available: sftp,
            system_open_ssh: false,
        }
    }

    #[test]
    fn shows_this_computers_files_for_a_local_session_whether_or_not_its_shell_still_runs() {
        let local = tab(Some("local"), None, None);
        assert_eq!(
            file_browser_connection(Some(&local)).as_deref(),
            Some("local")
        );
    }

    #[test]
    fn shows_the_hosts_files_for_an_ssh_session_with_a_connection() {
        let connection =
            |conn_id, sftp| file_browser_connection(Some(&tab(Some("ssh"), conn_id, sftp)));
        assert_eq!(
            connection(Some("k3J9xLm2Qa"), None).as_deref(),
            Some("k3J9xLm2Qa")
        );
        assert_eq!(connection(None, None), None);
        assert_eq!(connection(Some("k3J9xLm2Qa"), Some(false)), None);
    }

    #[test]
    fn shows_nobodys_files_for_a_tab_without_a_session_or_of_another_kind() {
        assert_eq!(file_browser_connection(None), None);
        assert_eq!(file_browser_connection(Some(&tab(None, None, None))), None);
        assert_eq!(
            file_browser_connection(Some(&tab(Some("telnet"), None, None))),
            None
        );
    }

    #[test]
    fn the_files_panel_is_on_screen_while_it_is_in_front_of_the_open_sidebar() {
        assert!(is_files_panel_shown(false, false, SidebarView::Files, true));
        assert!(!is_files_panel_shown(
            false,
            false,
            SidebarView::Hosts,
            true
        ));
        // Hidden with the sidebar.
        assert!(!is_files_panel_shown(true, false, SidebarView::Files, true));
        assert!(!is_files_panel_shown(false, true, SidebarView::Files, true));
        // Hidden while the panel is closed and only the rail shows.
        assert!(!is_files_panel_shown(
            false,
            false,
            SidebarView::Files,
            false
        ));
    }

    #[test]
    fn keeps_enough_room_for_both_the_browser_and_workspace() {
        assert_eq!(max_sftp_panel_width(1_200.), 840.);
        assert_eq!(max_sftp_panel_width(700.), 460.);
        assert_eq!(max_sftp_panel_width(400.), MIN_SFTP_PANEL_WIDTH);
    }

    #[test]
    fn rounds_and_clamps_dragged_widths() {
        assert_eq!(clamp_sftp_panel_width(100., 1_200.), MIN_SFTP_PANEL_WIDTH);
        assert_eq!(clamp_sftp_panel_width(441.6, 1_200.), 442.);
        assert_eq!(clamp_sftp_panel_width(1_000., 1_200.), 840.);
    }

    #[test]
    fn starts_at_the_terminal_directory_only_while_following_is_enabled() {
        assert_eq!(
            initial_sftp_path(".", Some("/srv/project"), true),
            "/srv/project"
        );
        assert_eq!(initial_sftp_path(".", Some("/srv/project"), false), ".");
    }

    #[test]
    fn falls_back_to_the_requested_initial_path_before_a_terminal_directory_is_reported() {
        assert_eq!(initial_sftp_path("/uploads", None, true), "/uploads");
    }

    #[test]
    fn opens_where_it_was_left_unless_the_terminal_it_follows_has_moved() {
        let place = |path: &str, followed: Option<&str>| SftpPlace {
            path: path.into(),
            expanded: Vec::new(),
            followed_path: followed.map(str::to_string),
        };
        assert_eq!(
            starting_sftp_place(".", Some("/srv/project"), true, None),
            place("/srv/project", Some("/srv/project"))
        );
        assert_eq!(
            starting_sftp_place(".", Some("/srv/project"), false, None),
            place(".", None)
        );
        // Before a terminal directory is reported.
        assert_eq!(
            starting_sftp_place("/uploads", None, true, None),
            place("/uploads", None)
        );

        // While it does not follow the terminal.
        let left = SftpPlace {
            expanded: vec!["/var/log/nginx".into()],
            ..place("/var/log", None)
        };
        assert_eq!(
            starting_sftp_place(".", Some("/srv/project"), false, Some(&left)),
            left
        );
        assert_eq!(starting_sftp_place(".", None, false, Some(&left)), left);

        // While the terminal it follows has not moved.
        let left = place("/var/log", Some("/srv/project"));
        assert_eq!(
            starting_sftp_place(".", Some("/srv/project"), true, Some(&left)),
            left
        );
        // A session that is back from a lost connection has not reported its folder yet.
        assert_eq!(starting_sftp_place(".", None, true, Some(&left)), left);
        // It has moved meanwhile.
        assert_eq!(
            starting_sftp_place(".", Some("/etc"), true, Some(&left)),
            place("/etc", Some("/etc"))
        );
    }

    #[test]
    fn an_entry_opens_as_a_folder_or_a_file_and_a_link_as_what_it_leads_to() {
        use SftpEntryType::{Dir, File, Link, Other};
        let of = |kind, target| SftpEntry {
            target,
            ..entry("x", kind)
        };
        assert!(is_folder_entry(&of(Dir, None)));
        assert!(is_folder_entry(&of(Link, Some(Dir))));
        assert!(!is_folder_entry(&of(Link, Some(File))));
        assert!(!is_folder_entry(&of(Link, None)));
        assert!(!is_folder_entry(&of(File, None)));

        assert!(is_file_entry(&of(File, None)));
        assert!(is_file_entry(&of(Link, Some(File))));
        assert!(!is_file_entry(&of(Link, Some(Dir))));
        assert!(!is_file_entry(&of(Link, None)));
        assert!(!is_file_entry(&of(Other, None)));
    }

    #[test]
    fn names_the_listing_by_whose_files_it_shows() {
        assert_eq!(files_list_label(true), "Local files");
        assert_eq!(files_list_label(false), "Remote files");
    }

    fn entry(name: &str, kind: muxus_core::api::SftpEntryType) -> SftpEntry {
        SftpEntry {
            name: name.into(),
            kind,
            size: None,
            mtime_ms: None,
            mode: None,
            owner: None,
            group: None,
            target: None,
            download_ticket: None,
        }
    }

    fn listing() -> Vec<SftpEntry> {
        use muxus_core::api::SftpEntryType::{Dir, File};
        vec![
            entry(".ssh", Dir),
            entry("logs", Dir),
            entry(".bashrc", File),
            entry("Report.TXT", File),
            entry("notes.txt", File),
        ]
    }

    fn names(entries: &[SftpEntry]) -> Vec<&str> {
        entries.iter().map(|entry| entry.name.as_str()).collect()
    }

    #[test]
    fn lists_every_entry_dotfiles_included_by_default() {
        assert_eq!(visible_sftp_entries(&listing(), true, ""), listing());
    }

    #[test]
    fn leaves_out_names_starting_with_a_dot_while_hidden_files_are_hidden() {
        assert_eq!(
            names(&visible_sftp_entries(&listing(), false, "")),
            ["logs", "Report.TXT", "notes.txt"]
        );
    }

    #[test]
    fn keeps_names_containing_the_filter_ignoring_case_in_listing_order() {
        assert_eq!(
            names(&visible_sftp_entries(&listing(), true, "TXT")),
            ["Report.TXT", "notes.txt"]
        );
        assert_eq!(
            names(&visible_sftp_entries(&listing(), true, " rep ")),
            ["Report.TXT"]
        );
    }

    #[test]
    fn filters_only_the_entries_on_show() {
        assert!(visible_sftp_entries(&listing(), false, "bash").is_empty());
        assert_eq!(
            names(&visible_sftp_entries(&listing(), true, "bash")),
            [".bashrc"]
        );
    }

    #[test]
    fn tells_an_empty_folder_from_a_filter_that_matches_nothing() {
        assert_eq!(empty_sftp_listing_label(&[], ""), "Empty directory");
        assert_eq!(empty_sftp_listing_label(&[], "log"), "Empty directory");
        assert_eq!(
            empty_sftp_listing_label(&listing(), "zzz"),
            "No files match"
        );
    }

    #[test]
    fn says_when_only_hidden_files_are_left_or_only_hidden_files_match() {
        use muxus_core::api::SftpEntryType::{Dir, File};
        assert_eq!(
            empty_sftp_listing_label(&[entry(".ssh", Dir), entry(".bashrc", File)], " "),
            "Only hidden files"
        );
        assert_eq!(
            empty_sftp_listing_label(&listing(), "BASH"),
            "Only hidden files match"
        );
    }
}
