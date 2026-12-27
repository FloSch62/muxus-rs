//! The entries of a folder in one of the four views (port of
//! `client/src/components/files/FileListing.tsx` and `FileViewMenu.tsx`, and of what
//! `useFileListing.ts` keeps for them). Only the lines in view are drawn, so a folder of a
//! hundred thousand files scrolls like one of ten. The listing takes the keyboard: the arrows
//! move through it, typing finds a name, and the tree lists the folders opened in it.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;
use std::time::Instant;

use muxus_ui::gpui_kit::{
    Hsla, Image, ImageFormat, ImageSource, ObjectFit, ScrollStrategy, StyledImage, Transformation,
    UniformListScrollHandle, img, percentage,
};
use muxus_ui::widgets::Tooltip;
use muxus_ui::widgets::progress::WorkingRing;

use super::super::browser_prefs::{file_browser_view, file_open_gesture, set_file_browser_view};
use super::super::icons::{entry_icon_kind, file_type_icon_scaled};
use super::super::selection::{FileClickOutcome, double_click_opens_file, file_click_outcome};
use super::super::thumbnails::{
    ThumbnailJob, Thumbnails, has_thumbnail, scaled_picture, thumbnail_key,
};
use super::super::view::{
    CursorKey, FILE_HEADER_HEIGHT, FILE_ROW_HEIGHT, FileBrowserView, FileOpenGesture,
    FileRowOptions, GRID_PADDING, GridMetrics, expanded_folder_paths, file_rows, grid_columns,
    moved_cursor, type_ahead_index,
};
use super::*;

/// The modification time's column: a date and a time in tabular figures, and the gap before
/// them.
const MODIFIED_WIDTH: f32 = 126.;
const SIZE_WIDTH: f32 = 64.;
const TREE_INDENT: f32 = 16.;
const CHEVRON_SLOT: f32 = 18.;
/// A listing narrower than this has no room for the modification times, such as the browser
/// docked in the sidebar.
const NARROW_LISTING: f32 = 360.;
/// How strongly the folder a drop goes into is tinted (`[data-drop]`).
const DROP_TINT: f32 = 0.16;

/// The line around the folder a drop goes into: `outline: 1px solid`, drawn inside the row
/// (`outlineOffset: -1`) and over what the row holds, so nothing in it moves.
fn drop_outline(color: Hsla, radius: f32) -> impl IntoElement {
    div()
        .absolute()
        .inset_0()
        .rounded(px(radius))
        .border_1()
        .border_color(color)
}

/// A pause this long, and typing starts a new word.
const TYPE_AHEAD_RESET: Duration = Duration::from_millis(700);

/// What the listing keeps between two renders.
pub(super) struct ListingState {
    /// The rows of the view, in the order they are shown.
    pub rows: Vec<FileRow>,
    /// Keys of the folders opened in the tree.
    pub expanded: HashSet<String>,
    /// What an opened folder holds, by its key, once it is listed.
    opened: HashMap<String, Vec<SftpEntry>>,
    /// The opened folders being listed.
    opening: HashMap<String, Task<()>>,
    /// The row the keyboard is on, which a click moves too.
    cursor: Option<String>,
    /// What was typed to find a name, and when its last letter was.
    typed: Option<(String, Instant)>,
    /// The row the first click of a double-click was on.
    first_click: Option<String>,
    scroll: UniformListScrollHandle,
    /// Cells to a line in the icon views, as last drawn.
    columns: usize,
    /// The view and the opening click where no shared preferences are installed.
    view: FileBrowserView,
    open_gesture: FileOpenGesture,
    thumbnails: Thumbnails<ImageSource>,
    /// Where the view menu is open.
    view_menu: Option<Point<Pixels>>,
    /// The key of the folder row a drag is over, which a drop goes into (`dropKey`).
    pub drop_key: Option<String>,
    /// The folders to open in the tree once the folder the browser starts in is listed.
    pub restoring: Option<HashSet<String>>,
}

impl Default for ListingState {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            expanded: HashSet::new(),
            opened: HashMap::new(),
            opening: HashMap::new(),
            cursor: None,
            typed: None,
            first_click: None,
            scroll: UniformListScrollHandle::new(),
            columns: 1,
            view: FileBrowserView::default(),
            open_gesture: FileOpenGesture::default(),
            thumbnails: Thumbnails::default(),
            view_menu: None,
            drop_key: None,
            restoring: None,
        }
    }
}

impl ListingState {
    /// Another folder is shown: the listing starts at its top again, with nothing opened.
    pub fn leave_folder(&mut self) {
        self.rows.clear();
        self.expanded.clear();
        self.relist();
        self.cursor = None;
        self.first_click = None;
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
    }

    /// The pause after which typing starts a new word has passed.
    #[cfg(test)]
    pub fn forget_typed(&mut self) {
        self.typed = None;
    }

    /// The folders opened in the tree are listed again.
    pub fn relist(&mut self) {
        self.opened.clear();
        self.opening.clear();
    }
}

fn view_icon(view: FileBrowserView) -> &'static str {
    match view {
        FileBrowserView::Details => "ViewListOutlined",
        FileBrowserView::Tree => "AccountTreeOutlined",
        FileBrowserView::Icons => "ViewModuleOutlined",
        FileBrowserView::LargeIcons => "GridViewOutlined",
    }
}

impl SftpPanel {
    /// The view of every file browser (`fileBrowserView`).
    pub fn view(&self, cx: &App) -> FileBrowserView {
        SettingsPrefs::global(cx).map_or(self.list.view, |prefs| {
            file_browser_view(prefs.read(cx).prefs())
        })
    }

    /// The view menu: every file browser shows its folder this way from now on.
    pub fn set_view(&mut self, view: FileBrowserView, cx: &mut Context<Self>) {
        self.list.view = view;
        if let Some(prefs) = SettingsPrefs::global(cx) {
            prefs.update(cx, |prefs, cx| {
                prefs.update(cx, |state| set_file_browser_view(state, view))
            });
        }
        self.list.scroll.scroll_to_item(0, ScrollStrategy::Top);
        self.refresh_visible(cx);
    }

    /// The click that opens a file or folder (`fileBrowserOpenGesture`).
    pub fn open_gesture(&self, cx: &App) -> FileOpenGesture {
        SettingsPrefs::global(cx).map_or(self.list.open_gesture, |prefs| {
            file_open_gesture(prefs.read(cx).prefs())
        })
    }

    /// The opening click where no shared preferences are installed.
    pub fn set_open_gesture(&mut self, gesture: FileOpenGesture) {
        self.list.open_gesture = gesture;
    }

    /// The rows of the view, in the order they are shown.
    pub fn rows(&self) -> &[FileRow] {
        &self.list.rows
    }

    /// The keys of the folders opened in the tree.
    pub fn expanded_folders(&self) -> Vec<String> {
        let mut keys: Vec<String> = self.list.expanded.iter().cloned().collect();
        keys.sort();
        keys
    }

    /// The rows of the folder on show, in the view's order: without dotfiles unless asked
    /// for, with only the names the filter leaves, and in the tree with what the opened
    /// folders hold.
    pub(super) fn rebuild_rows(&mut self, cx: &mut Context<Self>) {
        let show_hidden = self.shows_hidden_files(cx);
        let tree = self.view(cx) == FileBrowserView::Tree;
        let directory = self.current_path();
        let rows = {
            let entries = self
                .listing
                .data
                .as_ref()
                .map(|data| data.entries.as_slice())
                .unwrap_or_default();
            let opened = &self.list.opened;
            let children = |key: &str| opened.get(key).map(Vec::as_slice);
            file_rows(
                &directory,
                entries,
                FileRowOptions {
                    sort: self.sort,
                    show_hidden,
                    filter: &self.filter,
                    expanded: tree.then_some(&self.list.expanded),
                    children: if tree { Some(&children) } else { None },
                },
            )
        };
        self.entries = rows.iter().map(|row| row.entry.clone()).collect();
        self.list.rows = rows;
        if tree {
            self.list_opened_folders(cx);
        }
    }

    /// The tree lists every opened folder beside the one on show.
    fn list_opened_folders(&mut self, cx: &mut Context<Self>) {
        if self.listing.data.is_none() {
            return;
        }
        let directory = self.current_path();
        for folder in expanded_folder_paths(&directory, &self.list.expanded) {
            if self.list.opened.contains_key(&folder.key)
                || self.list.opening.contains_key(&folder.key)
            {
                continue;
            }
            let backend = services(cx).backend;
            let conn = self.options.conn_id.clone();
            let (key, path, shown) = (folder.key.clone(), folder.path, directory.clone());
            let task = cx.spawn(async move |this, cx| {
                let listed = backend.sftp_list(&conn, &path).await;
                let _ = this.update(cx, |this, cx| {
                    this.list.opening.remove(&key);
                    if this.current_path() != shown || !this.list.expanded.contains(&key) {
                        return;
                    }
                    match listed {
                        Ok(response) => {
                            this.list.opened.insert(key, response.entries);
                        }
                        Err(error) => {
                            // A folder that cannot be listed closes again and says why.
                            notify(
                                Status::Error,
                                format!("Could not open {key}: {}", error.message),
                                cx,
                            );
                            this.list.expanded.remove(&key);
                        }
                    }
                    this.refresh_visible(cx);
                });
            });
            self.list.opening.insert(folder.key, task);
        }
    }

    /// Open or close a folder of the tree.
    pub fn toggle_folder(&mut self, key: &str, cx: &mut Context<Self>) {
        if self.list.expanded.contains(key) {
            // What it showed closes with it, so opening it again starts tidy.
            let below = format!("{key}/");
            let closes = |open: &String| open == key || open.starts_with(&below);
            self.list.expanded.retain(|open| !closes(open));
            self.list.opened.retain(|open, _| !closes(open));
            self.list.opening.retain(|open, _| !closes(open));
        } else {
            self.list.expanded.insert(key.to_string());
        }
        self.refresh_visible(cx);
    }

    /// A double-click, or Enter: a folder is gone into, a file opens where the editor is.
    fn open_row(&mut self, row: &FileRow, window: &mut Window, cx: &mut Context<Self>) {
        if is_folder_entry(&row.entry) {
            self.navigate(row.path.clone(), window, cx);
        } else if row.entry.kind == SftpEntryType::File {
            self.open_file(row.path.clone(), cx);
        }
    }

    fn select_row(&mut self, key: &str, gesture: SftpSelectGesture) {
        let keys = self.entry_names();
        self.selection = select_sftp_entry(&self.selection, key, gesture, &keys);
    }

    fn on_row_click(
        &mut self,
        row: &FileRow,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The row's click is the listing's: empty space around the rows clears the selection.
        cx.stop_propagation();
        // A click on a row brings the listing's keys along.
        window.focus(&self.listing_focus, cx);
        self.list.cursor = Some(row.key.clone());
        let modifiers = event.modifiers();
        let gesture = sftp_select_gesture(
            modifiers.control,
            modifiers.platform,
            modifiers.shift,
            cfg!(target_os = "macos"),
        );
        let clicks = event.click_count();
        if clicks <= 1 {
            self.list.first_click = Some(row.path.clone());
        }
        let folder = is_folder_entry(&row.entry);
        let on_both = self.list.first_click.as_deref() == Some(row.path.as_str());
        if self.open_gesture(cx) == FileOpenGesture::DoubleClick {
            self.select_row(&row.key, gesture);
            if clicks == 2 {
                self.open_row(row, window, cx);
            }
            cx.notify();
            return;
        }
        // What a plain click opens, where a single click opens: a folder, which the tree
        // unfolds in place, and a file the editor takes.
        let opens = folder || row.entry.kind == SftpEntryType::File;
        let outcome = file_click_outcome(clicks, gesture, opens);
        if outcome != FileClickOutcome::Ignore {
            self.select_row(&row.key, gesture);
        }
        if outcome == FileClickOutcome::Open {
            if !folder {
                // Only looked at, until a double-click or an edit keeps it.
                cx.emit(SftpPanelEvent::PreviewFile(row.path.clone()));
            } else if self.view(cx) == FileBrowserView::Tree {
                self.toggle_folder(&row.key, cx);
            } else {
                self.navigate(row.path.clone(), window, cx);
            }
        }
        if clicks == 2 && double_click_opens_file(folder, on_both) {
            self.open_row(row, window, cx);
        }
        cx.notify();
    }

    fn on_row_menu(&mut self, row: &FileRow, position: Point<Pixels>, cx: &mut Context<Self>) {
        self.selection = sftp_context_selection(&self.selection, &row.key);
        self.list.cursor = Some(row.key.clone());
        self.menu = Some((position, row.clone()));
        cx.notify();
    }

    fn cursor_index(&self) -> Option<usize> {
        let cursor = self.list.cursor.as_ref()?;
        self.list.rows.iter().position(|row| &row.key == cursor)
    }

    /// The keyboard goes to a row, which is selected and scrolled into view.
    fn move_cursor(&mut self, index: usize, extend: bool, cx: &mut Context<Self>) {
        let Some(key) = self.list.rows.get(index).map(|row| row.key.clone()) else {
            return;
        };
        self.list.cursor = Some(key.clone());
        self.select_row(
            &key,
            if extend {
                SftpSelectGesture::Extend
            } else {
                SftpSelectGesture::Only
            },
        );
        self.list
            .scroll
            .scroll_to_item(index / self.list.columns.max(1), ScrollStrategy::Nearest);
        cx.notify();
    }

    /// The lines a page key moves by: what is in view.
    fn visible_lines(&self, view: FileBrowserView) -> usize {
        let pitch = view.grid().map_or(FILE_ROW_HEIGHT, |grid| grid.cell_height);
        let height = self
            .body_bounds
            .get()
            .map_or(0., |bounds| muxus_ui::zoom::unzoom(bounds.size.height));
        (height / pitch).ceil() as usize + 1
    }

    /// The keys the listing moves by: the arrows, the page keys, Enter, in the tree the
    /// arrows that open and close, and a printable key, which finds the next name starting
    /// with what was typed. False for a key it has no use for.
    fn on_cursor_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let keystroke = &event.keystroke;
        let key = keystroke.key.as_str();
        let view = self.view(cx);
        let cursor = self.cursor_index();
        let count = self.list.rows.len();
        let columns = if view.is_grid() {
            self.list.columns.max(1)
        } else {
            1
        };
        if let Some(moved) = CursorKey::from_key(key).and_then(|key| {
            moved_cursor(
                cursor,
                count,
                key,
                columns,
                self.visible_lines(view).saturating_sub(1),
            )
        }) {
            self.move_cursor(moved, keystroke.modifiers.shift, cx);
            return true;
        }
        let current = cursor.and_then(|index| Some((index, self.list.rows.get(index)?.clone())));
        if key == "enter"
            && let Some((_, row)) = &current
        {
            self.open_row(row, window, cx);
            return true;
        }
        if view == FileBrowserView::Tree
            && (key == "right" || key == "left")
            && let Some((index, row)) = &current
        {
            let folder = is_folder_entry(&row.entry);
            if key == "right" {
                if folder && !row.expanded {
                    self.toggle_folder(&row.key, cx);
                } else if folder
                    && self
                        .list
                        .rows
                        .get(index + 1)
                        .is_some_and(|next| next.depth == row.depth + 1)
                {
                    self.move_cursor(index + 1, false, cx);
                }
            } else if folder && row.expanded {
                self.toggle_folder(&row.key, cx);
            } else if let Some(parent) = (0..*index)
                .rev()
                .find(|above| self.list.rows[*above].depth < row.depth)
            {
                // Out to the folder it is in.
                self.move_cursor(parent, false, cx);
            }
            return true;
        }
        // What the key types; a key named by its one letter types that letter.
        let Some(letter) = keystroke
            .key_char
            .as_deref()
            .or(Some(key))
            .filter(|typed| typed.chars().count() == 1 && *typed != " ")
        else {
            return false;
        };
        let now = Instant::now();
        let word = match &self.list.typed {
            Some((word, at)) if now.duration_since(*at) <= TYPE_AHEAD_RESET => {
                Some(format!("{word}{letter}"))
            }
            _ => None,
        };
        let fresh = word.is_none();
        let word = word.unwrap_or_else(|| letter.to_string());
        self.list.typed = Some((word.clone(), now));
        let names: Vec<&str> = self
            .list
            .rows
            .iter()
            .map(|row| row.entry.name.as_str())
            .collect();
        // A new word starts after the cursor, so the same letter again walks on.
        let from = match cursor {
            Some(index) if fresh => index + 1,
            Some(index) => index,
            None => 0,
        };
        if let Some(found) = type_ahead_index(&names, &word, from) {
            self.move_cursor(found, false, cx);
        }
        true
    }

    /// The listing's keys. What moves through it comes first; then Ctrl/Cmd+A selects
    /// everything, Esc clears, Delete (Cmd+Backspace on macOS) deletes the selection,
    /// Backspace goes to the folder above and F2 renames.
    pub(super) fn on_listing_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        if !(modifiers.control || modifiers.platform || modifiers.alt)
            && self.on_cursor_key(event, window, cx)
        {
            cx.stop_propagation();
            cx.notify();
            return;
        }
        let is_mac = cfg!(target_os = "macos");
        let command = if is_mac {
            modifiers.platform
        } else {
            modifiers.control
        };
        let key = keystroke.key.as_str();
        let selected = self.selected_rows();
        if command && !modifiers.shift && !modifiers.alt && key == "a" {
            self.selection = select_all_sftp_entries(&self.entry_names());
        } else if key == "escape" && !self.selection.is_empty() {
            // Taken: the same key shrinks a browser that fills the window, one step later.
            self.selection = SftpSelection::default();
        } else if (key == "delete" || (is_mac && modifiers.platform && key == "backspace"))
            && !selected.is_empty()
        {
            self.remove(selected, window, cx);
        } else if key == "backspace" && !command && !modifiers.alt && self.current_path() != "/" {
            let above = row_parent_path(&self.current_path());
            self.navigate(above, window, cx);
        } else if key == "f2" && selected.len() == 1 {
            let row = selected.into_iter().next().expect("one row");
            self.rename(row, window, cx);
        } else {
            return;
        }
        cx.stop_propagation();
        cx.notify();
    }

    // --- thumbnails -------------------------------------------------------------------------

    /// Fetch the next pictures the cells on screen wait for, a few at a time.
    fn fetch_thumbnails(&mut self, cx: &mut Context<Self>) {
        while let Some(job) = self.list.thumbnails.next_job() {
            let backend = services(cx).backend;
            cx.spawn(async move |this, cx| {
                let ThumbnailJob {
                    key,
                    conn_id,
                    path,
                    vector,
                    ..
                } = job;
                // Fetched like any download.
                let bytes = match backend.sftp_download(&conn_id, &path).await {
                    Ok(stream) => stream.read_all().await.ok(),
                    Err(_) => None,
                };
                // Decoded off the window's thread; a drawing is shown as it is.
                let picture = match bytes {
                    Some(bytes) if vector => Some(ImageSource::Image(Arc::new(Image::from_bytes(
                        ImageFormat::Svg,
                        bytes,
                    )))),
                    Some(bytes) => cx
                        .background_executor()
                        .spawn(async move { scaled_picture(&bytes) })
                        .await
                        .map(ImageSource::Render),
                    None => None,
                };
                let _ = this.update(cx, |this, cx| {
                    this.list.thumbnails.done(&key, picture);
                    this.fetch_thumbnails(cx);
                    cx.notify();
                });
            })
            .detach();
        }
    }

    // --- rendering --------------------------------------------------------------------------

    /// The button of the view menu, beside the filter.
    pub(super) fn render_view_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let view = self.view(cx);
        self.bar_button("sftp-view", view_icon(view), false, cx)
            .tooltip(format!("View: {}", view.label()))
            .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                this.list.view_menu = Some(event.position());
                cx.notify();
            }))
    }

    /// The view of every file browser, and the order of this pane, behind one button.
    pub(super) fn render_view_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let position = self.list.view_menu?;
        let theme = *cx.theme();
        let p = theme.palette;
        let entity = cx.entity().downgrade();
        let view = self.view(cx);
        let sort = self.sort;
        let mut items: Vec<AnyElement> = vec![
            menu::menu_subheader(&theme, "View")
                .h(px(28.))
                .into_any_element(),
        ];
        for option in FileBrowserView::ALL {
            let mut item = MenuItem::new(
                ElementId::Name(format!("sftp-view-{}", option.id()).into()),
                option.label(),
            )
            .icon(view_icon(option))
            .selected(option == view)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.list.view_menu = None;
                this.set_view(option, cx);
            }));
            if option == view {
                item = item.trailing(div().ml(px(16.)).child(icon(
                    "CheckRounded",
                    16.,
                    p.primary.main,
                )));
            }
            items.push(item.into_any_element());
        }
        items.push(menu::menu_divider(&theme).into_any_element());
        items.push(
            menu::menu_subheader(&theme, "Sort by")
                .h(px(28.))
                .into_any_element(),
        );
        for (key, id, text) in [
            (SftpSortKey::Name, "sftp-sort-by-name", "Name"),
            (SftpSortKey::Size, "sftp-sort-by-size", "Size"),
            (SftpSortKey::Modified, "sftp-sort-by-modified", "Modified"),
        ] {
            let arrow = (sort.key == key).then(|| {
                icon(
                    if sort.descending {
                        "ArrowDownwardRounded"
                    } else {
                        "ArrowUpwardRounded"
                    },
                    muxus_ui::icon::SMALL,
                    p.primary.main,
                )
            });
            items.push(
                MenuItem::new(id, text)
                    // The arrow's place stays where no arrow is, so the labels line up.
                    .leading(
                        div()
                            .size(px(muxus_ui::icon::SMALL))
                            .flex_none()
                            .children(arrow),
                    )
                    // The sorted column reverses, as its header does.
                    .on_click(cx.listener(move |this, _, _, cx| this.sort_by(key, cx)))
                    .into_any_element(),
            );
        }
        Some(
            menu::popup(
                position,
                move |_, cx| {
                    let _ = entity.update(cx, |this, cx| {
                        this.list.view_menu = None;
                        cx.notify();
                    });
                },
                menu::paper(&theme).children(items),
            )
            .into_any_element(),
        )
    }

    /// The rows or cells of the folder on show, under the column header of the two lists.
    pub(super) fn render_listing(
        &mut self,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = theme.palette;
        let view = self.view(cx);
        let tree = view == FileBrowserView::Tree;
        let width = self
            .body_bounds
            .get()
            .map(|bounds| muxus_ui::zoom::unzoom(bounds.size.width))
            .unwrap_or(self.options.width - 1.);
        let narrow = width < NARROW_LISTING;
        let focused = self.listing_focus.is_focused(window);
        let count = self.list.rows.len();
        let mut listing = div().flex().flex_col().size_full();
        if !view.is_grid() {
            listing = listing.child(self.render_column_header(theme, tree, narrow, cx));
        }
        if count == 0 {
            if self.listing.fetching || self.listing.data.is_none() {
                return listing.into_any_element();
            }
            let caption = theme.typography.caption;
            return listing
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(4.))
                        .py(px(24.))
                        .px(px(16.))
                        .child(icon("FolderOffOutlined", 26., p.text.disabled))
                        .child(
                            label(self.empty_label())
                                .size(caption.size)
                                .line_height(caption.line_height)
                                .color(p.text.secondary)
                                .no_truncate(),
                        ),
                )
                .into_any_element();
        }
        let theme = *theme;
        // The cells drawn from here on are the ones on screen.
        self.list.thumbnails.begin_pass();
        let lines = match view.grid() {
            Some(grid) => {
                let columns = grid_columns(width, grid.min_cell_width);
                self.list.columns = columns;
                uniform_list(
                    "sftp-cells",
                    count.div_ceil(columns),
                    cx.processor(move |this, range: Range<usize>, _window, cx| {
                        let lines = range
                            .map(|line| this.render_cells(line, columns, grid, &theme, focused, cx))
                            .collect::<Vec<_>>();
                        this.fetch_thumbnails(cx);
                        lines
                    }),
                )
                .py(px(GRID_PADDING))
            }
            None => {
                self.list.columns = 1;
                uniform_list(
                    "sftp-rows",
                    count,
                    cx.processor(move |this, range: Range<usize>, _window, cx| {
                        range
                            .map(|index| this.render_row(index, &theme, tree, narrow, focused, cx))
                            .collect::<Vec<_>>()
                    }),
                )
                .py(px(2.))
            }
        };
        listing
            .child(lines.track_scroll(&self.list.scroll).w_full().flex_1())
            .into_any_element()
    }

    /// The names of the columns; a click sorts by one, a second click reverses it.
    fn render_column_header(
        &self,
        theme: &Theme,
        tree: bool,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = theme.palette;
        let sort = self.sort;
        // On hover, an unsorted column's faint arrow shows where a click starts.
        let mut sort_label = |id: &'static str, key: SftpSortKey, text: &'static str| {
            let direction = |sort: SftpSort| {
                if sort.descending {
                    SortDirection::Desc
                } else {
                    SortDirection::Asc
                }
            };
            TableSortLabel::new(id, text, (sort.key == key).then(|| direction(sort)))
                .focus_handle(&self.stops.stop(id, true, cx))
                .idle(direction(next_sftp_sort(sort, key)))
                .arrow(13., 2.)
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.sort_by(key, cx)
                }))
        };
        let mut header = div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(FILE_HEADER_HEIGHT))
            // Level with the rows' own insets.
            .pl(px(10. + if tree { CHEVRON_SLOT } else { 0. }))
            .pr(px(10.))
            .border_b_1()
            .border_color(p.divider)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .child(sort_label("sftp-sort-name", SftpSortKey::Name, "Name")),
            )
            .child(
                // The arrow stands before the label, so the label ends where the sizes do.
                div()
                    .w(px(SIZE_WIDTH))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_end()
                    .child(sort_label("sftp-sort-size", SftpSortKey::Size, "Size").reversed()),
            );
        if !narrow {
            header = header.child(
                div()
                    .w(px(MODIFIED_WIDTH))
                    .flex_none()
                    .pl(px(12.))
                    .flex()
                    .items_center()
                    .child(sort_label(
                        "sftp-sort-modified",
                        SftpSortKey::Modified,
                        "Modified",
                    )),
            );
        }
        header
    }

    /// The entry's icon `scale` times its size in a list; a link shows what it leads to,
    /// marked as a link.
    fn entry_icon(entry: &SftpEntry, side: f32, theme: &Theme) -> AnyElement {
        let kind = entry_icon_kind(entry);
        let mut art = div()
            .relative()
            .flex_none()
            .size(px(side))
            .flex()
            .items_center()
            .justify_center()
            .child(file_type_icon_scaled(&entry.name, kind, side / 20.));
        if entry.kind == SftpEntryType::Link && kind != SftpEntryType::Link {
            let grid = side > 20.;
            art = art.child(
                div()
                    .absolute()
                    .right(px(if grid { -side * 0.14 } else { -3. }))
                    .bottom(px(if grid { -side * 0.1 } else { -2. }))
                    .child(icon(
                        "LinkRounded",
                        if grid { (side * 0.5).max(10.) } else { 10. },
                        theme.palette.text.secondary,
                    )),
            );
        }
        art.into_any_element()
    }

    /// What every row and cell does: its clicks, its menu, and the drag out of the window.
    fn entry_events(
        &self,
        element: muxus_ui::gpui_kit::Stateful<muxus_ui::gpui_kit::Div>,
        row: &FileRow,
        cx: &mut Context<Self>,
    ) -> muxus_ui::gpui_kit::Stateful<muxus_ui::gpui_kit::Div> {
        let (clicked, asked) = (row.clone(), row.clone());
        let selector = format!("sftp-row-{}", row.key);
        let element = element
            .debug_selector(move || selector)
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                this.on_row_click(&clicked, event, window, cx)
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    this.on_row_menu(&asked, event.position, cx)
                }),
            );
        // A folder takes what is dropped on it: entries of the other side, and files of
        // this computer dragged in from the desktop.
        let element = if is_folder_entry(&row.entry) {
            let (into, files_into) = (row.path.clone(), row.path.clone());
            let (rows_key, files_key) = (row.key.clone(), row.key.clone());
            let me = cx.entity_id();
            element
                .can_drop(self.takes_drop(cx))
                .on_drag_move(cx.listener(
                    move |this, event: &DragMoveEvent<DraggedRows>, _, cx| {
                        // A pane does not take its own entries back.
                        if event.bounds.contains(&event.event.position)
                            && event.drag(cx).source.entity_id() != me
                        {
                            this.drag_over_folder(&rows_key);
                        }
                    },
                ))
                .on_drag_move(cx.listener(
                    move |this, event: &DragMoveEvent<ExternalPaths>, _, _| {
                        if event.bounds.contains(&event.event.position) {
                            this.drag_over_folder(&files_key);
                        }
                    },
                ))
                .on_drop(cx.listener(move |this, dragged: &DraggedRows, window, cx| {
                    this.on_drop_rows(dragged, Some(into.clone()), window, cx)
                }))
                .on_drop(cx.listener(move |this, paths: &ExternalPaths, window, cx| {
                    this.on_drop_paths(paths, Some(files_into.clone()), window, cx)
                }))
        } else {
            element
        };
        // Out of the window, a single file downloads where it is dropped: it is fetched (by
        // its drag ticket) as soon as the drag starts and handed to the desktop as a file
        // once the pointer leaves the window, still downloading or not: it takes its name
        // when it is complete, so a drop that comes first finds nothing rather than half a
        // file.
        let out = row
            .entry
            .download_ticket
            .clone()
            .filter(|_| row.entry.kind == SftpEntryType::File)
            .map(|ticket| DraggedFile {
                conn_id: self.options.conn_id.clone(),
                ticket,
                name: row.entry.name.clone(),
                local: Rc::default(),
            });
        // With another side to drop on, files and folders are dragged there to copy.
        let copies =
            self.peer.is_some() && (is_file_entry(&row.entry) || is_folder_entry(&row.entry));
        if out.is_none() && !copies {
            return element;
        }
        element
            .on_drag(
                DraggedRows {
                    source: cx.entity().downgrade(),
                    row: row.clone(),
                    out,
                },
                |dragged, _, _, cx| {
                    let carried = dragged
                        .source
                        .update(cx, |this, cx| this.begin_row_drag(&dragged.row, cx))
                        .unwrap_or(1);
                    if carried <= 1
                        && let Some(out) = &dragged.out
                    {
                        out.fetch(cx);
                    }
                    let name = dragged.row.entry.name.clone();
                    cx.new(|_| DragPreview { name })
                },
            )
            .external_drag_payload(|dragged: &DraggedRows, _, _| {
                let file = dragged.out.as_ref()?.local.borrow().clone()?;
                Some(ExternalDragPayload::Files(FileDragPaths::new([(
                    file, false,
                )])))
            })
    }

    /// One row of the two lists: the name with its icon, the size and the time; in the tree
    /// under the folders it is in, with the arrow that opens a folder in place.
    fn render_row(
        &mut self,
        index: usize,
        theme: &Theme,
        tree: bool,
        narrow: bool,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = theme.palette;
        let Some(row) = self.list.rows.get(index).cloned() else {
            return div().into_any_element();
        };
        let entry = &row.entry;
        let selected = self.selection.contains(&row.key);
        let cursor = focused && self.list.cursor.as_deref() == Some(row.key.as_str());
        let folder = is_folder_entry(entry);
        let cell_text = |text: String| {
            label(text)
                .size(12.)
                .line_height(18.)
                .color(p.text.secondary)
                .no_truncate()
        };
        let mut line = div()
            .id(ElementId::Name(format!("sftp-row-{}", row.key).into()))
            .size_full()
            .flex()
            .items_center()
            .pl(px(6. + row.depth as f32 * TREE_INDENT))
            .pr(px(6.))
            .rounded(px(6.))
            .cursor(CursorStyle::Arrow);
        let drop_target = self.list.drop_key.as_deref() == Some(row.key.as_str());
        line = if drop_target {
            line.bg(alpha(p.primary.main, DROP_TINT))
        } else if selected {
            line.bg(p.action.selected)
        } else {
            line.hover(move |style| style.bg(p.action.hover))
        };
        if cursor {
            // The keyboard's place, shown only while the listing has the keyboard.
            line = line.border(px(1.5)).border_color(p.primary.main);
        }
        if drop_target {
            line = line.relative().child(drop_outline(p.primary.main, 6.));
        }
        if tree {
            let mut chevron = div()
                .id(ElementId::Name(format!("sftp-chevron-{}", row.key).into()))
                .w(px(CHEVRON_SLOT))
                .h(px(FILE_ROW_HEIGHT))
                .flex_none()
                .flex()
                .items_center()
                .justify_center();
            if folder {
                let key = row.key.clone();
                chevron = chevron
                    .cursor(CursorStyle::PointingHand)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.toggle_folder(&key, cx);
                    }))
                    .child(if row.loading {
                        WorkingRing::new(10., p.text.secondary).into_any_element()
                    } else {
                        let arrow = icon("ChevronRightRounded", 16., p.text.secondary);
                        if row.expanded {
                            arrow
                                .with_transformation(Transformation::rotate(percentage(0.25)))
                                .into_any_element()
                        } else {
                            arrow.into_any_element()
                        }
                    });
            }
            line = line.child(chevron);
        }
        line = line
            .child(Self::entry_icon(entry, 20., theme))
            .child(
                div().ml(px(6.)).flex_1().min_w_0().flex().child(
                    label(entry.name.clone())
                        .size(13.)
                        .weight(450.)
                        .tracking(-0.1)
                        .line_height(19.5)
                        .color(p.sidebar_ink)
                        .grow(),
                ),
            )
            .child(
                div()
                    .w(px(SIZE_WIDTH))
                    .flex_none()
                    .flex()
                    .justify_end()
                    .child(cell_text(if entry.kind == SftpEntryType::File {
                        format_size(entry.size)
                    } else {
                        String::new()
                    })),
            );
        if !narrow {
            line = line.child(
                div()
                    .w(px(MODIFIED_WIDTH))
                    .flex_none()
                    .pl(px(12.))
                    .child(cell_text(format_mtime(entry.mtime_ms))),
            );
        }
        let line = self.entry_events(line, &row, cx);
        div()
            .h(px(FILE_ROW_HEIGHT))
            .w_full()
            .px(px(4.))
            .child(line)
            .into_any_element()
    }

    /// One line of an icon view: the cells share its width.
    fn render_cells(
        &mut self,
        line: usize,
        columns: usize,
        grid: GridMetrics,
        theme: &Theme,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = theme.palette;
        let first = line * columns;
        let mut cells = div()
            .h(px(grid.cell_height))
            .w_full()
            .flex()
            .px(px(GRID_PADDING - 2.));
        for index in first..first + columns {
            let Some(row) = self.list.rows.get(index).cloned() else {
                // The last line's cells are as wide as every other's.
                cells = cells.child(div().flex_1().min_w_0());
                continue;
            };
            let entry = &row.entry;
            let selected = self.selection.contains(&row.key);
            let cursor = focused && self.list.cursor.as_deref() == Some(row.key.as_str());
            let picture = has_thumbnail(entry)
                .then(|| {
                    let conn = self.options.conn_id.clone();
                    let key = thumbnail_key(&conn, &row.path, entry);
                    self.list.thumbnails.picture(&key, &conn, &row.path)
                })
                .flatten();
            let mut cell = div()
                .id(ElementId::Name(format!("sftp-cell-{}", row.key).into()))
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(5.))
                .pt(px(7.))
                .px(px(4.))
                .rounded(px(8.))
                .cursor(CursorStyle::Arrow)
                .tooltip(Tooltip::text(if entry.kind == SftpEntryType::File {
                    format!("{} · {}", entry.name, format_size(entry.size))
                } else {
                    entry.name.clone()
                }));
            let drop_target = self.list.drop_key.as_deref() == Some(row.key.as_str());
            cell = if drop_target {
                cell.bg(alpha(p.primary.main, DROP_TINT))
            } else if selected {
                cell.bg(p.action.selected)
            } else {
                cell.hover(move |style| style.bg(p.action.hover))
            };
            if cursor {
                cell = cell.border(px(1.5)).border_color(p.primary.main);
            }
            if drop_target {
                cell = cell.relative().child(drop_outline(p.primary.main, 8.));
            }
            cell = cell
                .child(match picture {
                    Some(picture) => img(picture)
                        .size(px(grid.icon))
                        .flex_none()
                        .object_fit(ObjectFit::Contain)
                        .rounded(px(4.))
                        .into_any_element(),
                    None => Self::entry_icon(entry, grid.icon, theme),
                })
                .child(
                    div()
                        .w_full()
                        .max_h(px(15. * grid.name_lines as f32))
                        .overflow_hidden()
                        .child(
                            muxus_ui::label::paragraph(entry.name.clone())
                                .size(12.)
                                .weight(450.)
                                .line_height(15.)
                                .color(p.sidebar_ink)
                                .center(),
                        ),
                );
            let cell = self.entry_events(cell, &row, cx);
            cells = cells.child(div().flex_1().min_w_0().h_full().p(px(2.)).child(cell));
        }
        cells.into_any_element()
    }
}
