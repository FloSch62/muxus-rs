//! How the file browser lays a folder out (port of `client/src/sftp-view.ts`): which rows a
//! view shows, which of them are on screen, and where the arrow keys go.

use std::collections::HashSet;
use std::ops::Range;

use muxus_core::api::SftpEntry;
use muxus_ssh::sftp::upload::join_remote_path;

use super::placement::is_folder_entry;
use super::sort::{SftpSort, sorted_sftp_entries};

/// `Details` is one row per entry with its size and time. `Tree` is the same with folders that
/// open in place. The two icon views are grids, the large one with room for a picture of each
/// image.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FileBrowserView {
    #[default]
    Details,
    Tree,
    Icons,
    LargeIcons,
}

impl FileBrowserView {
    pub const ALL: [Self; 4] = [Self::Details, Self::Tree, Self::Icons, Self::LargeIcons];

    /// What the view menu calls it.
    pub fn label(self) -> &'static str {
        match self {
            Self::Details => "Details",
            Self::Tree => "Tree",
            Self::Icons => "Icons",
            Self::LargeIcons => "Large icons",
        }
    }

    /// As the preferences store it.
    pub fn id(self) -> &'static str {
        match self {
            Self::Details => "details",
            Self::Tree => "tree",
            Self::Icons => "icons",
            Self::LargeIcons => "large-icons",
        }
    }

    /// A stored view (`isFileBrowserView`).
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|view| view.id() == value)
    }

    pub fn is_grid(self) -> bool {
        matches!(self, Self::Icons | Self::LargeIcons)
    }

    /// The measures of a grid view.
    pub fn grid(self) -> Option<GridMetrics> {
        match self {
            Self::Icons => Some(GridMetrics {
                min_cell_width: 84.,
                cell_height: 82.,
                icon: 34.,
                name_lines: 2,
            }),
            Self::LargeIcons => Some(GridMetrics {
                min_cell_width: 132.,
                cell_height: 140.,
                icon: 84.,
                name_lines: 2,
            }),
            Self::Details | Self::Tree => None,
        }
    }
}

/// The click that opens a file or folder; with a double-click, a single click selects.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FileOpenGesture {
    #[default]
    Click,
    DoubleClick,
}

impl FileOpenGesture {
    /// As the preferences store it.
    pub fn id(self) -> &'static str {
        match self {
            Self::Click => "click",
            Self::DoubleClick => "double-click",
        }
    }

    /// A stored gesture (`isFileOpenGesture`).
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "click" => Some(Self::Click),
            "double-click" => Some(Self::DoubleClick),
            _ => None,
        }
    }
}

/// One entry as a view shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct FileRow {
    /// The entry's path below the folder on show, with `/` separators: its name, or in the
    /// tree `logs/nginx/access.log`. What the selection is kept by.
    pub key: String,
    pub entry: SftpEntry,
    /// The whole path.
    pub path: String,
    /// Folders opened above it in the tree; 0 everywhere else.
    pub depth: usize,
    /// A folder of the tree showing what it holds.
    pub expanded: bool,
    /// Opened, and still being listed.
    pub loading: bool,
}

/// The folder a path is in.
pub fn row_parent_path(path: &str) -> String {
    match path.rfind('/') {
        Some(index) if index > 0 => path[..index].to_string(),
        _ => "/".into(),
    }
}

/// What an opened folder of the tree holds, by its key; `None` until it is listed.
pub type ChildrenOf<'a> = dyn Fn(&str) -> Option<&'a [SftpEntry]> + 'a;

/// What [`file_rows`] goes by.
#[derive(Clone, Copy)]
pub struct FileRowOptions<'a> {
    pub sort: SftpSort,
    pub show_hidden: bool,
    pub filter: &'a str,
    /// Keys of the folders opened in the tree.
    pub expanded: Option<&'a HashSet<String>>,
    /// What an opened folder holds, by its key; `None` until it is listed.
    pub children: Option<&'a ChildrenOf<'a>>,
}

impl FileRowOptions<'_> {
    /// A flat listing.
    pub fn flat(sort: SftpSort, show_hidden: bool, filter: &str) -> FileRowOptions<'_> {
        FileRowOptions {
            sort,
            show_hidden,
            filter,
            expanded: None,
            children: None,
        }
    }
}

/// The rows of `directory` in `sort` order, without dotfiles unless asked for, and with only
/// the names containing `filter`, ignoring case. A folder in `expanded` is followed by what
/// `children` has listed of it, one level in; a folder that matches nothing stays while
/// something inside it does.
pub fn file_rows(
    directory: &str,
    entries: &[SftpEntry],
    options: FileRowOptions<'_>,
) -> Vec<FileRow> {
    let needle = options.filter.trim().to_lowercase();
    let mut rows = Vec::new();
    build(directory, "", entries, 0, &needle, &options, &mut rows);
    rows
}

fn build(
    parent: &str,
    prefix: &str,
    listed: &[SftpEntry],
    depth: usize,
    needle: &str,
    options: &FileRowOptions<'_>,
    rows: &mut Vec<FileRow>,
) {
    for entry in sorted_sftp_entries(listed, options.sort) {
        if !options.show_hidden && entry.name.starts_with('.') {
            continue;
        }
        let key = if prefix.is_empty() {
            entry.name.clone()
        } else {
            format!("{prefix}/{}", entry.name)
        };
        let path = join_remote_path(parent, &entry.name);
        let open = is_folder_entry(&entry)
            && options
                .expanded
                .is_some_and(|expanded| expanded.contains(&key));
        let inside = match (open, options.children) {
            (true, Some(children)) => children(&key),
            _ => None,
        };
        let mut below = Vec::new();
        if let Some(inside) = inside {
            build(&path, &key, inside, depth + 1, needle, options, &mut below);
        }
        if !needle.is_empty() && below.is_empty() && !entry.name.to_lowercase().contains(needle) {
            continue;
        }
        rows.push(FileRow {
            key,
            entry,
            path,
            depth,
            expanded: open,
            loading: open && inside.is_none(),
        });
        rows.append(&mut below);
    }
}

/// A folder the tree lists: its key, and its whole path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExpandedFolder {
    pub key: String,
    pub path: String,
}

/// Every folder to list for the tree: the opened ones whose parents are all open too.
pub fn expanded_folder_paths(directory: &str, expanded: &HashSet<String>) -> Vec<ExpandedFolder> {
    let mut keys: Vec<&String> = expanded
        .iter()
        .filter(|key| {
            key.char_indices()
                .filter(|(index, c)| *c == '/' && *index > 0)
                .all(|(index, _)| expanded.contains(&key[..index]))
        })
        .collect();
    keys.sort();
    keys.into_iter()
        .map(|key| ExpandedFolder {
            key: key.clone(),
            path: join_remote_path(directory, key),
        })
        .collect()
}

/// Row height of the details and tree views.
pub const FILE_ROW_HEIGHT: f32 = 26.;
/// The column header above them.
pub const FILE_HEADER_HEIGHT: f32 = 28.;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GridMetrics {
    /// The narrowest a cell gets; cells share what is left over.
    pub min_cell_width: f32,
    pub cell_height: f32,
    /// Side of the square the icon or picture is drawn in.
    pub icon: f32,
    /// Lines the name may take.
    pub name_lines: usize,
}

/// Space around the grid.
pub const GRID_PADDING: f32 = 6.;

/// How many cells fit side by side in `width`.
pub fn grid_columns(width: f32, min_cell_width: f32) -> usize {
    (((width - GRID_PADDING * 2.) / min_cell_width).floor() as usize).max(1)
}

/// The lines to mount: those in view and `overscan` more either side, so a scroll shows rows
/// before the next render.
pub fn window_range(
    scroll_top: f32,
    viewport_height: f32,
    count: usize,
    pitch: f32,
    overscan: usize,
) -> Range<usize> {
    if count == 0 || pitch <= 0. {
        return 0..0;
    }
    let first = (scroll_top.max(0.) / pitch).floor() as usize;
    let visible = (viewport_height.max(0.) / pitch).ceil() as usize + 1;
    let start = first.saturating_sub(overscan).min(count);
    let end = (first + visible + overscan).min(count).max(start);
    start..end
}

/// A key that moves the cursor through the entries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorKey {
    Down,
    Up,
    PageDown,
    PageUp,
    Home,
    End,
    Right,
    Left,
}

impl CursorKey {
    /// The key of a keystroke, as GPUI names it.
    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "down" => Some(Self::Down),
            "up" => Some(Self::Up),
            "pagedown" => Some(Self::PageDown),
            "pageup" => Some(Self::PageUp),
            "home" => Some(Self::Home),
            "end" => Some(Self::End),
            "right" => Some(Self::Right),
            "left" => Some(Self::Left),
            _ => None,
        }
    }
}

/// Where a key moves the cursor from `index` among `count` entries laid out `columns` to a
/// line, with `page_lines` lines in view. `None` for a key that does not move it. From nowhere
/// the first move lands on the first entry, or on the last for End and the up arrow.
pub fn moved_cursor(
    index: Option<usize>,
    count: usize,
    key: CursorKey,
    columns: usize,
    page_lines: usize,
) -> Option<usize> {
    if count == 0 {
        return None;
    }
    let last = count - 1;
    let grid = columns > 1;
    let (columns, page) = (
        columns as isize,
        columns as isize * page_lines.max(1) as isize,
    );
    let step = match key {
        CursorKey::Home => return Some(0),
        CursorKey::End => return Some(last),
        CursorKey::Down => columns,
        CursorKey::Up => -columns,
        CursorKey::PageDown => page,
        CursorKey::PageUp => -page,
        CursorKey::Right if grid => 1,
        CursorKey::Left if grid => -1,
        CursorKey::Right | CursorKey::Left => return None,
    };
    let Some(index) = index else {
        return Some(if step < 0 { last } else { 0 });
    };
    let next = index as isize + step;
    // In a grid, down from the last full line stays in its column only when a cell is there.
    if grid && matches!(key, CursorKey::Down | CursorKey::Up) {
        return Some(if next < 0 || next > last as isize {
            index
        } else {
            next as usize
        });
    }
    Some(next.clamp(0, last as isize) as usize)
}

/// The first entry after `from` whose name starts with `typed`, ignoring case, wrapping round.
pub fn type_ahead_index<S: AsRef<str>>(names: &[S], typed: &str, from: usize) -> Option<usize> {
    let needle = typed.to_lowercase();
    if needle.is_empty() {
        return None;
    }
    (0..names.len())
        .map(|offset| (from + offset) % names.len())
        .find(|index| names[*index].as_ref().to_lowercase().starts_with(&needle))
}

#[cfg(test)]
mod tests {
    //! Port of tests/unit/client/sftp-view.test.ts.

    use muxus_core::api::SftpEntryType;

    use super::super::sort::DEFAULT_SFTP_SORT;
    use super::*;

    fn entry(name: &str, kind: SftpEntryType) -> SftpEntry {
        SftpEntry {
            name: name.into(),
            kind,
            size: (kind == SftpEntryType::File).then_some(1),
            mtime_ms: None,
            mode: None,
            owner: None,
            group: None,
            target: None,
            download_ticket: None,
        }
    }

    fn dir(name: &str) -> SftpEntry {
        entry(name, SftpEntryType::Dir)
    }

    fn file(name: &str) -> SftpEntry {
        entry(name, SftpEntryType::File)
    }

    fn home() -> Vec<SftpEntry> {
        vec![
            file("notes.txt"),
            dir("logs"),
            file(".profile"),
            dir("conf"),
            file("Build.log"),
        ]
    }

    fn options<'a>() -> FileRowOptions<'a> {
        FileRowOptions::flat(DEFAULT_SFTP_SORT, false, "")
    }

    fn keys(rows: &[FileRow]) -> Vec<&str> {
        rows.iter().map(|row| row.key.as_str()).collect()
    }

    fn set(keys: &[&str]) -> HashSet<String> {
        keys.iter().map(|key| key.to_string()).collect()
    }

    #[test]
    fn lists_a_folder_sorted_without_dotfiles_unless_they_are_asked_for() {
        assert_eq!(
            keys(&file_rows("/home/me", &home(), options())),
            ["conf", "logs", "Build.log", "notes.txt"]
        );
        let shown = file_rows(
            "/home/me",
            &home(),
            FileRowOptions {
                show_hidden: true,
                ..options()
            },
        );
        assert!(keys(&shown).contains(&".profile"));
    }

    #[test]
    fn gives_every_row_its_whole_path_and_the_folder_it_is_in() {
        let rows = file_rows("/home/me", &home(), options());
        let conf = &rows[0];
        assert_eq!(
            (conf.key.as_str(), conf.path.as_str(), conf.depth),
            ("conf", "/home/me/conf", 0)
        );
        assert_eq!(row_parent_path(&conf.path), "/home/me");
        assert_eq!(row_parent_path("/etc"), "/");
    }

    #[test]
    fn keeps_the_names_containing_the_filter_whatever_their_case() {
        let rows = file_rows(
            "/home/me",
            &home(),
            FileRowOptions {
                filter: " LOG ",
                ..options()
            },
        );
        assert_eq!(keys(&rows), ["logs", "Build.log"]);
    }

    #[test]
    fn follows_an_opened_folder_with_what_it_holds_one_level_in() {
        let logs = [file("error.log"), dir("nginx")];
        let nginx = [file("access.log")];
        let children = |key: &str| match key {
            "logs" => Some(&logs[..]),
            "logs/nginx" => Some(&nginx[..]),
            _ => None,
        };
        let expanded = set(&["logs", "logs/nginx"]);
        let rows = file_rows(
            "/home/me",
            &home(),
            FileRowOptions {
                expanded: Some(&expanded),
                children: Some(&children),
                ..options()
            },
        );
        let shape: Vec<(&str, usize)> = rows
            .iter()
            .map(|row| (row.key.as_str(), row.depth))
            .collect();
        assert_eq!(
            shape,
            [
                ("conf", 0),
                ("logs", 0),
                ("logs/nginx", 1),
                ("logs/nginx/access.log", 2),
                ("logs/error.log", 1),
                ("Build.log", 0),
                ("notes.txt", 0),
            ]
        );
        assert_eq!(rows[3].path, "/home/me/logs/nginx/access.log");
        assert!(rows[1].expanded);
        assert!(!rows[1].loading);
    }

    #[test]
    fn marks_an_opened_folder_as_loading_until_it_is_listed() {
        let children = |_: &str| None;
        let expanded = set(&["conf"]);
        let rows = file_rows(
            "/home/me",
            &home(),
            FileRowOptions {
                expanded: Some(&expanded),
                children: Some(&children),
                ..options()
            },
        );
        assert_eq!(rows[0].key, "conf");
        assert!(rows[0].expanded && rows[0].loading);
    }

    #[test]
    fn never_opens_a_file_even_one_named_as_opened() {
        let nothing: [SftpEntry; 0] = [];
        let children = |_: &str| Some(&nothing[..]);
        let expanded = set(&["notes.txt"]);
        let rows = file_rows(
            "/home/me",
            &home(),
            FileRowOptions {
                expanded: Some(&expanded),
                children: Some(&children),
                ..options()
            },
        );
        let notes = rows.iter().find(|row| row.key == "notes.txt").unwrap();
        assert!(!notes.expanded);
    }

    #[test]
    fn opens_a_link_that_leads_to_a_folder() {
        let inside = [file("index.html")];
        let children = |_: &str| Some(&inside[..]);
        let expanded = set(&["current"]);
        let link = SftpEntry {
            target: Some(SftpEntryType::Dir),
            ..entry("current", SftpEntryType::Link)
        };
        let rows = file_rows(
            "/srv",
            &[link],
            FileRowOptions {
                expanded: Some(&expanded),
                children: Some(&children),
                ..options()
            },
        );
        assert_eq!(keys(&rows), ["current", "current/index.html"]);
    }

    #[test]
    fn keeps_a_folder_that_matches_nothing_while_something_inside_it_matches() {
        let inside = [file("access.log"), file("error.log")];
        let children = |_: &str| Some(&inside[..]);
        let expanded = set(&["logs"]);
        let rows = file_rows(
            "/home/me",
            &home(),
            FileRowOptions {
                filter: "access",
                expanded: Some(&expanded),
                children: Some(&children),
                ..options()
            },
        );
        assert_eq!(keys(&rows), ["logs", "logs/access.log"]);
    }

    #[test]
    fn the_folders_the_tree_lists_are_the_opened_ones_whose_parents_are_all_open() {
        let expanded = set(&["logs", "logs/nginx", "conf/ssl", "a/b/c", "a", "a/b"]);
        let listed: Vec<(String, String)> = expanded_folder_paths("/srv", &expanded)
            .into_iter()
            .map(|folder| (folder.key, folder.path))
            .collect();
        let expected = [
            ("a", "/srv/a"),
            ("a/b", "/srv/a/b"),
            ("a/b/c", "/srv/a/b/c"),
            ("logs", "/srv/logs"),
            ("logs/nginx", "/srv/logs/nginx"),
        ]
        .map(|(key, path)| (key.to_string(), path.to_string()));
        assert_eq!(listed, expected);
    }

    #[test]
    fn the_lines_kept_mounted_are_those_in_view_and_a_few_either_side() {
        assert_eq!(window_range(0., 260., 1000, 26., 5), 0..16);
        assert_eq!(window_range(2600., 260., 1000, 26., 5), 95..116);
    }

    #[test]
    fn the_lines_kept_mounted_stop_at_the_last_line() {
        assert_eq!(window_range(26_000., 260., 1000, 26., 5), 995..1000);
        assert_eq!(window_range(999_999., 260., 10, 26., 5), 10..10);
    }

    #[test]
    fn no_lines_for_an_empty_folder_or_before_the_listing_has_a_size() {
        assert_eq!(window_range(0., 260., 0, 26., 5), 0..0);
        assert_eq!(window_range(0., 0., 100, 26., 0), 0..1);
        assert_eq!(window_range(0., 260., 100, 0., 5), 0..0);
    }

    #[test]
    fn the_grid_fits_as_many_cells_as_the_width_has_room_for_and_always_one() {
        assert_eq!(grid_columns(300., 84.), 3);
        assert_eq!(grid_columns(1380., 132.), 10);
        assert_eq!(grid_columns(40., 84.), 1);
    }

    #[test]
    fn goes_a_row_at_a_time_in_a_list() {
        assert_eq!(moved_cursor(Some(3), 10, CursorKey::Down, 1, 5), Some(4));
        assert_eq!(moved_cursor(Some(3), 10, CursorKey::Up, 1, 5), Some(2));
        assert_eq!(moved_cursor(Some(9), 10, CursorKey::Down, 1, 5), Some(9));
        assert_eq!(moved_cursor(Some(0), 10, CursorKey::Up, 1, 5), Some(0));
    }

    #[test]
    fn goes_a_page_at_a_time_and_to_either_end() {
        assert_eq!(
            moved_cursor(Some(1), 100, CursorKey::PageDown, 1, 20),
            Some(21)
        );
        assert_eq!(
            moved_cursor(Some(95), 100, CursorKey::PageDown, 1, 20),
            Some(99)
        );
        assert_eq!(
            moved_cursor(Some(5), 100, CursorKey::PageUp, 1, 20),
            Some(0)
        );
        assert_eq!(moved_cursor(Some(50), 100, CursorKey::Home, 1, 20), Some(0));
        assert_eq!(moved_cursor(Some(50), 100, CursorKey::End, 1, 20), Some(99));
    }

    #[test]
    fn leaves_left_and_right_to_the_tree_in_a_list() {
        assert_eq!(moved_cursor(Some(3), 10, CursorKey::Right, 1, 5), None);
        assert_eq!(moved_cursor(Some(3), 10, CursorKey::Left, 1, 5), None);
    }

    #[test]
    fn moves_by_cell_and_by_line_in_a_grid() {
        assert_eq!(moved_cursor(Some(5), 10, CursorKey::Right, 4, 3), Some(6));
        assert_eq!(moved_cursor(Some(5), 10, CursorKey::Left, 4, 3), Some(4));
        assert_eq!(moved_cursor(Some(5), 10, CursorKey::Down, 4, 3), Some(9));
        assert_eq!(moved_cursor(Some(5), 10, CursorKey::Up, 4, 3), Some(1));
    }

    #[test]
    fn stays_put_in_a_grid_when_no_cell_is_above_or_below() {
        // Ten cells, four to a line: the last line holds two.
        assert_eq!(moved_cursor(Some(7), 10, CursorKey::Down, 4, 3), Some(7));
        assert_eq!(moved_cursor(Some(2), 10, CursorKey::Up, 4, 3), Some(2));
    }

    #[test]
    fn starts_at_the_first_entry_or_at_the_last_when_going_up() {
        assert_eq!(moved_cursor(None, 10, CursorKey::Down, 1, 5), Some(0));
        assert_eq!(moved_cursor(None, 10, CursorKey::Up, 1, 5), Some(9));
        assert_eq!(moved_cursor(None, 10, CursorKey::Right, 4, 5), Some(0));
    }

    #[test]
    fn ignores_other_keys_and_an_empty_folder() {
        assert_eq!(CursorKey::from_key("a"), None);
        assert_eq!(CursorKey::from_key("down"), Some(CursorKey::Down));
        assert_eq!(moved_cursor(None, 0, CursorKey::Down, 1, 5), None);
    }

    const NAMES: [&str; 5] = ["conf", "logs", "Build.log", "backup.tar", "notes.txt"];

    #[test]
    fn finds_the_next_entry_starting_with_what_was_typed_ignoring_case() {
        assert_eq!(type_ahead_index(&NAMES, "b", 0), Some(2));
        assert_eq!(type_ahead_index(&NAMES, "B", 3), Some(3));
        assert_eq!(type_ahead_index(&NAMES, "ba", 0), Some(3));
    }

    #[test]
    fn typing_wraps_round_to_the_top() {
        assert_eq!(type_ahead_index(&NAMES, "c", 3), Some(0));
    }

    #[test]
    fn finds_nothing_for_a_name_that_is_not_there() {
        assert_eq!(type_ahead_index(&NAMES, "zz", 0), None);
        assert_eq!(type_ahead_index(&NAMES, "", 0), None);
        assert_eq!(type_ahead_index::<&str>(&[], "a", 0), None);
    }

    #[test]
    fn a_stored_view_is_one_of_the_four() {
        assert_eq!(FileBrowserView::parse("tree"), Some(FileBrowserView::Tree));
        assert_eq!(
            FileBrowserView::parse("large-icons"),
            Some(FileBrowserView::LargeIcons)
        );
        assert_eq!(FileBrowserView::parse("list"), None);
        assert_eq!(FileBrowserView::parse(""), None);
        assert_eq!(
            FileOpenGesture::parse("double-click"),
            Some(FileOpenGesture::DoubleClick)
        );
        assert_eq!(FileOpenGesture::parse("tap"), None);
    }
}
