//! The file browser's place and size: `client/src/file-browser.ts`,
//! `sftp-panel-width.ts` and `sftp-panel-state.ts`.
//!
//! The file browser is one of the sidebar's panels and shows the files of whichever
//! SSH session is active. Every way of opening it goes through here, so each behaves
//! the same. Only the SFTP window still sizes the browser itself, beside its editor.

use muxus_core::api::SftpEntry;
use muxus_core::js::js_trim;

pub use crate::features::sidebar_rail::views::{SidebarView, SidebarViews};

/// `FileBrowserPlacement`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileBrowserPlacement {
    pub sidebar_collapsed: bool,
    pub focus_mode: bool,
    pub sidebar_view: SidebarView,
    pub sidebar_panel_open: bool,
}

/// Whether the browser is on screen.
pub fn is_file_browser_shown(placement: &FileBrowserPlacement) -> bool {
    !placement.sidebar_collapsed
        && !placement.focus_mode
        && placement.sidebar_panel_open
        && placement.sidebar_view == SidebarView::Files
}

/// Bring the browser on screen: showing a view also brings back a hidden sidebar and a
/// closed panel. It follows the active tab, so the caller activates the one whose files
/// it wants.
pub fn show_file_browser(views: &mut SidebarViews, sidebar_collapsed: &mut bool) {
    views.set_view(sidebar_collapsed, SidebarView::Files);
}

/// Show the browser, or put it away and bring the hosts back.
pub fn toggle_file_browser(
    views: &mut SidebarViews,
    sidebar_collapsed: &mut bool,
    focus_mode: bool,
) {
    let placement = FileBrowserPlacement {
        sidebar_collapsed: *sidebar_collapsed,
        focus_mode,
        sidebar_view: views.view,
        sidebar_panel_open: views.panel_open,
    };
    if is_file_browser_shown(&placement) {
        views.set_view(sidebar_collapsed, SidebarView::Hosts);
    } else {
        show_file_browser(views, sidebar_collapsed);
    }
}

/// What the sidebar's browser knows about the active tab.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BrowserTabFacts {
    /// The profile's kind (`ssh`, `local`, …); `None` for an empty tab.
    pub profile_kind: Option<String>,
    /// `connecting`, `connected`, `interrupted`, `closed`, `idle`.
    pub status: String,
    pub sftp_available: Option<bool>,
    /// The session runs the computer's `ssh` program.
    pub system_open_ssh: bool,
}

/// Why the sidebar's browser has no files to show for the active tab.
pub fn file_browser_unavailable_reason(tab: Option<&BrowserTabFacts>) -> &'static str {
    let Some(kind) = tab.and_then(|tab| tab.profile_kind.as_deref()) else {
        return "Open an SSH session to browse its files.";
    };
    let tab = tab.expect("a tab with a profile");
    if kind != "ssh" {
        return "Only SSH sessions have a file browser.";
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
    use super::*;

    const SHOWN: FileBrowserPlacement = FileBrowserPlacement {
        sidebar_collapsed: false,
        focus_mode: false,
        sidebar_view: SidebarView::Files,
        sidebar_panel_open: true,
    };

    #[test]
    fn is_shown_while_its_panel_is_in_front_of_the_open_sidebar() {
        assert!(is_file_browser_shown(&SHOWN));
        assert!(!is_file_browser_shown(&FileBrowserPlacement {
            sidebar_view: SidebarView::Hosts,
            ..SHOWN
        }));
    }

    #[test]
    fn is_hidden_with_the_sidebar() {
        assert!(!is_file_browser_shown(&FileBrowserPlacement {
            sidebar_collapsed: true,
            ..SHOWN
        }));
        assert!(!is_file_browser_shown(&FileBrowserPlacement {
            focus_mode: true,
            ..SHOWN
        }));
    }

    #[test]
    fn is_hidden_while_the_panel_is_closed_and_only_the_rail_shows() {
        assert!(!is_file_browser_shown(&FileBrowserPlacement {
            sidebar_panel_open: false,
            ..SHOWN
        }));
    }

    #[test]
    fn opening_brings_its_panel_to_the_front() {
        let mut views = SidebarViews::default();
        let mut collapsed = false;
        show_file_browser(&mut views, &mut collapsed);
        assert_eq!((views.view, views.panel_open), (SidebarView::Files, true));
    }

    #[test]
    fn opening_brings_a_hidden_sidebar_and_a_closed_panel_back_for_it() {
        let mut views = SidebarViews {
            panel_open: false,
            ..SidebarViews::default()
        };
        let mut collapsed = true;
        show_file_browser(&mut views, &mut collapsed);
        assert!(!collapsed);
        assert_eq!((views.view, views.panel_open), (SidebarView::Files, true));
    }

    #[test]
    fn toggling_switches_back_to_the_hosts_and_keeps_the_sidebar_open() {
        let mut views = SidebarViews::default();
        let mut collapsed = false;
        toggle_file_browser(&mut views, &mut collapsed, false);
        assert_eq!(views.view, SidebarView::Files);
        toggle_file_browser(&mut views, &mut collapsed, false);
        assert_eq!((views.view, views.panel_open), (SidebarView::Hosts, true));
        assert!(!collapsed);
    }

    #[test]
    fn toggling_opens_the_browser_when_the_sidebar_is_hidden_on_its_panel() {
        let mut views = SidebarViews {
            view: SidebarView::Files,
            ..SidebarViews::default()
        };
        let mut collapsed = true;
        toggle_file_browser(&mut views, &mut collapsed, false);
        assert!(!collapsed);
        assert_eq!(views.view, SidebarView::Files);
    }

    #[test]
    fn toggling_opens_the_browser_when_only_the_rail_is_showing() {
        let mut views = SidebarViews {
            view: SidebarView::Files,
            panel_open: false,
            ..SidebarViews::default()
        };
        let mut collapsed = false;
        toggle_file_browser(&mut views, &mut collapsed, false);
        assert_eq!((views.view, views.panel_open), (SidebarView::Files, true));
    }

    #[test]
    fn says_why_for_each_kind_of_tab() {
        let facts = |kind: Option<&str>, status: &str, sftp: Option<bool>| BrowserTabFacts {
            system_open_ssh: false,
            profile_kind: kind.map(Into::into),
            status: status.into(),
            sftp_available: sftp,
        };
        assert_eq!(
            file_browser_unavailable_reason(None),
            "Open an SSH session to browse its files."
        );
        assert_eq!(
            file_browser_unavailable_reason(Some(&facts(None, "idle", None))),
            "Open an SSH session to browse its files."
        );
        assert_eq!(
            file_browser_unavailable_reason(Some(&facts(Some("local"), "connected", None))),
            "Only SSH sessions have a file browser."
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

    fn entry(name: &str, kind: muxus_core::api::SftpEntryType) -> SftpEntry {
        SftpEntry {
            name: name.into(),
            kind,
            size: None,
            mtime_ms: None,
            mode: None,
            owner: None,
            group: None,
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
