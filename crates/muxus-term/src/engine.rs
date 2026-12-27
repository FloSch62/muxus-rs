//! The terminal engine: rio-vt's `Crosswords` (the core of the Rio terminal) and its parser, read
//! and driven the way the emulator needs it. Nothing outside this module names a rio-vt type, so
//! a new release of the engine is ported here and nowhere else.
//!
//! What rio-vt does not do the way xterm.js does is done here on top of it: resizes
//! ([`resize`]), images kept and handed out as the view paints them ([`images`]), and what
//! is done between its parser and its terminal ([`hooks`]): the wrap marks where xterm.js has
//! them, reverse wraparound.

mod hidden;
mod hooks;
mod images;
mod resize;
mod width;

pub(crate) use width::zero_width;

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rio_vt::ansi::CursorShape;
use rio_vt::ansi::graphics::UpdateQueues;
use rio_vt::ansi::mode::{NamedPrivateMode, PrivateMode};
use rio_vt::config::colors::{AnsiColor, ColorRgb};
use rio_vt::crosswords::grid::Dimensions;
use rio_vt::crosswords::grid::Grid;
use rio_vt::crosswords::grid::marks::Marks as CellMarks;
use rio_vt::crosswords::pos::{Column, Cursor, Line, Pos};
use rio_vt::crosswords::square::{ContentTag, Square, Wide};
use rio_vt::crosswords::style::{Style, StyleFlags, UnderlineKind};
use rio_vt::crosswords::{Crosswords, CrosswordsSize, Mode, TermDamage};
use rio_vt::event::{EventListener, RioEvent, WindowId};
use rio_vt::performer::handler::{Handler, Processor};

use crate::buffer::CellText;
use crate::style::{CellColor, CellStyle, StyledCell, UnderlineStyle};

use crate::filter::Picture;

use hooks::{Hooks, Marks};
pub(crate) use images::ImageData;
pub(crate) use resize::LineMap;

/// The kitty graphics placeholder character: its cell shows a piece of an image, not a glyph.
const IMAGE_PLACEHOLDER: char = '\u{10EEEE}';

/// What the engine told its owner since it was last asked.
#[derive(Default)]
struct Outbox {
    /// What goes back to the program, in the order it asked.
    replies: Vec<u8>,
    bell: bool,
    graphics: Vec<UpdateQueues>,
}

/// The engine's event sink. Events arrive while the parser runs; the emulator reads them after.
#[derive(Clone)]
struct Listener(Arc<Mutex<Outbox>>);

impl Listener {
    fn outbox(&self) -> MutexGuard<'_, Outbox> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl EventListener for Listener {
    fn send_event(&self, event: RioEvent, _id: WindowId) {
        match event {
            RioEvent::PtyWrite(_, text) => self.outbox().replies.extend_from_slice(text.as_bytes()),
            RioEvent::Bell(_) => self.outbox().bell = true,
            RioEvent::UpdateGraphics { queues, .. } => self.outbox().graphics.push(queues),
            // The title is read from the terminal. What the engine would ask its owner (a
            // color, the size of the text area, the clipboard) never gets here: the stream
            // filter answers those sequences itself. The rest is Rio's own (its window, its
            // renderer).
            _ => {}
        }
    }
}

/// Bytes of one cell of a row, as the engine keeps rows that are not packed.
pub(crate) const CELL_BYTES: usize = std::mem::size_of::<Square>();

/// Where the cursor is and whether it shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CoreCursor {
    /// Row on the screen.
    pub row: usize,
    pub col: usize,
    pub visible: bool,
}

/// What a resize did to the buffer.
pub(crate) struct Resized {
    /// The buffer line the viewport's top row shows now, by xterm.js's rules.
    pub viewport_top: usize,
    /// Where the lines of the buffer went, when asked for.
    pub lines: Option<LineMap>,
}

/// One terminal of the engine.
pub(crate) struct Core {
    term: Crosswords<Listener>,
    parser: Processor,
    listener: Listener,
    /// Cell size in pixels as the engine counts it, in whole pixels, for image placement and
    /// the engine's own size reports.
    cell: (u32, u32),
    /// The cell size as it is drawn, which need not be whole pixels.
    cell_px: (f32, f32),
    /// The last Sixel or iTerm2 image [`Core::picture_placed`] looked at, by the engine's
    /// count of them.
    pictures_seen: u64,
    /// Image data came in since [`Core::settle`].
    pictures_changed: bool,
    /// Grows whenever cells changed, see [`Core::generation`].
    generation: u64,
    /// The rows of the screen that changed since [`Core::take_changed_rows`], and whether
    /// more than rows of the screen changed.
    changed: Vec<bool>,
    changed_all: bool,
    /// The scrollback's length and what left it when the generation was last looked at.
    history: (usize, u64),
    /// How many lines the scrollback keeps.
    scrollback_limit: usize,
    /// What DECSC had saved on the primary screen when `?47h` or `?1047h` left it, see
    /// [`Core::enter_alt_screen`].
    saved_before_alt: Option<Cursor<Square>>,
    /// The buffer line of the saved cursor, on the primary screen and on the alternate one
    /// (xterm.js's `savedY`), see [`Core::cursor_restored`]. A cursor never saved is on the
    /// first line of the buffer; `None` is one saved or moved while its screen was hidden,
    /// which is on the row the engine keeps it on.
    saved_line: [Option<i64>; 2],
    images: images::Store,
    /// What the hooks between the parser and the terminal keep, see [`hooks`].
    marks: Marks,
}

/// The cell size the engine gets: whole pixels, and never fewer than the cell has, so that it
/// never counts more rows for an image than the image covers.
fn whole_cell(cell: (f32, f32)) -> (u32, u32) {
    (cell.0.max(1.0).ceil() as u32, cell.1.max(1.0).ceil() as u32)
}

fn size(cols: usize, rows: usize, cell: (u32, u32)) -> CrosswordsSize {
    CrosswordsSize::new_with_dimensions(
        cols,
        rows,
        cell.0.saturating_mul(cols as u32),
        cell.1.saturating_mul(rows as u32),
        cell.0,
        cell.1,
    )
}

impl Core {
    pub fn new(cols: usize, rows: usize, scrollback: usize, cell_px: (f32, f32)) -> Self {
        let cell = whole_cell(cell_px);
        let listener = Listener(Arc::new(Mutex::new(Outbox::default())));
        let mut term = Crosswords::new(
            size(cols, rows, cell),
            CursorShape::Block,
            listener.clone(),
            WindowId::from(0),
            0,
            scrollback,
        );
        // Every character keeps its own width (`❤️` is 1 column, `👨‍💻` 4), as `wcwidth` counts
        // and xterm.js with Unicode 11 widths draws, so the cursor stays where the program puts it.
        term.set_grapheme_clustering(false);
        // The emulator bounds image storage itself, oldest first as xterm.js's image addon
        // does; the engine's own limit spares images that are on screen.
        term.graphics.total_limit = usize::MAX / 2;
        let mut core = Self {
            term,
            parser: Processor::default(),
            listener,
            cell,
            cell_px,
            pictures_seen: 0,
            pictures_changed: false,
            generation: 0,
            changed: Vec::new(),
            changed_all: true,
            history: (0, 0),
            scrollback_limit: scrollback,
            saved_before_alt: None,
            saved_line: [Some(0); 2],
            images: images::Store::default(),
            marks: Marks::new(cols, rows, scrollback),
        };
        core.hooks().keep_extra();
        core.settle();
        core
    }

    // ---- writing -------------------------------------------------------------------------

    /// Program output, already through the stream filter. [`Core::settle`] follows the last
    /// piece of a write.
    pub fn process(&mut self, bytes: &[u8]) {
        // A synchronized update that never ends is given up after a second, as in xterm.js.
        if self.term.synchronized_output()
            && self.term.sync_update_expired(rio_vt::time::Instant::now())
        {
            self.term.end_sync_update();
        }
        self.hooks().settle();
        self.advance(bytes);
    }

    /// The terminal with the hooks that stand between it and the parser.
    fn hooks(&mut self) -> Hooks<'_> {
        Hooks {
            term: &mut self.term,
            marks: &mut self.marks,
            listener: &self.listener,
        }
    }

    /// Run the parser over `bytes`, through the hooks.
    fn advance(&mut self, bytes: &[u8]) {
        let mut hooks = Hooks {
            term: &mut self.term,
            marks: &mut self.marks,
            listener: &self.listener,
        };
        self.parser.advance(&mut hooks, bytes);
    }

    /// Take in what the engine noted while it worked: which rows changed, and image data.
    pub fn settle(&mut self) {
        if self.changed.len() != self.term.screen_lines() {
            self.changed = vec![false; self.term.screen_lines()];
            self.changed_all = true;
        }
        let mut changed = match self.term.damage() {
            TermDamage::Full => {
                self.changed_all = true;
                true
            }
            TermDamage::Partial(lines) => {
                let mut any = false;
                for line in lines {
                    any = true;
                    match self.changed.get_mut(line.line) {
                        Some(row) => *row = true,
                        None => self.changed_all = true,
                    }
                }
                any
            }
        };
        self.term.reset_damage();
        self.take_pictures();
        if std::mem::take(&mut self.pictures_changed) {
            changed = true;
            self.changed_all = true;
        }
        // The scrollback has no damage of its own: it changed when lines came or went.
        let history = (self.term.history_size(), self.term.lines_evicted());
        if history != self.history {
            // Every line has another place in the buffer now.
            self.changed_all = true;
        }
        if changed || history != self.history {
            self.history = history;
            self.generation += 1;
        }
    }

    /// Image data: what the engine sent its frontend while it worked, and what it holds.
    /// Whether there was any.
    fn take_pictures(&mut self) -> bool {
        let mut graphics = std::mem::take(&mut self.listener.outbox().graphics);
        graphics.extend(self.term.graphics.take_queues());
        let placed = std::mem::take(&mut self.term.graphics.kitty_graphics_dirty);
        if graphics.is_empty() && !placed {
            return false;
        }
        for queues in graphics {
            self.images.update(queues);
        }
        self.images.sync(&mut self.term);
        self.pictures_changed = true;
        true
    }

    /// A string that can carry an image has ended, and the engine has taken it in. An image
    /// painted at the size of its pixels covers `ceil(pixels / cell)` rows and columns, and
    /// xterm.js's image addon counts them with the cell size as it is drawn
    /// (`ImageStorage.addImage`), which on a scaled display is often not whole pixels. The
    /// engine counts in whole pixels and so comes out rows short for a tall image: the text
    /// after the image would be written over its last rows. This moves the cursor on to where
    /// the addon leaves it: the last row the image reaches into, and for iTerm2 and kitty images
    /// the first column after it.
    pub fn picture_placed(&mut self, kind: Picture) {
        let changed = self.take_pictures();
        let newest = self.term.graphics.last_id;
        let new = std::mem::replace(&mut self.pictures_seen, newest) != newest;
        if (self.cell.0 as f32, self.cell.1 as f32) == self.cell_px {
            return;
        }
        let cursor = self.term.grid.cursor.pos;
        let line = self.term.lines_evicted() as i64
            + self.term.history_size() as i64
            + i64::from(cursor.row.0);
        let last_column = self.term.columns() - 1;
        let image = match kind {
            // Drawn from the top-left corner of the screen (DECSDM), an image leaves the cursor
            // alone.
            Picture::Sixel if self.term.mode().contains(Mode::SIXEL_DISPLAY) => None,
            Picture::Sixel | Picture::Iterm if new => self.images.natural(&self.term, newest),
            Picture::Kitty if changed => {
                images::natural_kitty(&self.term, line, cursor.col.0, self.cell_px)
            }
            _ => None,
        };
        let Some(image) = image else {
            return;
        };
        // Only where the engine left the cursor for this image: a program can ask for it to
        // stay where it was.
        let after = (image.col + image.columns).min(last_column);
        let left_at = match kind {
            Picture::Sixel => image.col,
            Picture::Iterm | Picture::Kitty => after,
        };
        if image.rows == 0 || line != image.line + image.rows as i64 - 1 || cursor.col.0 != left_at
        {
            return;
        }
        // A cell size like 58/3 does not divide evenly; a hair over a whole number of rows is
        // that number.
        let cells = |pixels: u32, cell: f32| ((pixels as f32 / cell) - 1e-3).ceil().max(1.0);
        let rows = cells(image.height, self.cell_px.1) as usize;
        let columns = cells(image.width, self.cell_px.0) as usize;
        for _ in image.rows..rows {
            // IND: down a row, scrolling at the bottom as the rows of the image did.
            self.process(b"\x1bD");
        }
        let col = match kind {
            Picture::Sixel => image.col,
            Picture::Iterm | Picture::Kitty => (image.col + columns).min(last_column),
        };
        self.term.grid.cursor.pos.col = Column(col);
        self.term.grid.cursor.should_wrap = false;
    }

    /// The rows of the screen whose cells changed since this was last asked, first row 0;
    /// `None` when more than single rows did (a scroll, a resize, another screen, a picture).
    /// The engine notes them as it writes, and a row the cursor left or came to counts as
    /// changed. Whoever keeps what it built from the rows builds those again and no others.
    pub fn take_changed_rows(&mut self) -> Option<Vec<usize>> {
        let all = std::mem::take(&mut self.changed_all);
        let rows: Vec<usize> = self
            .changed
            .iter_mut()
            .enumerate()
            .filter_map(|(row, changed)| std::mem::take(changed).then_some(row))
            .collect();
        (!all).then_some(rows)
    }

    /// A number that grows whenever the cells of the screen or the scrollback changed, or
    /// the cursor moved.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// What the terminal answers the program with since the last call.
    pub fn take_replies(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.listener.outbox().replies)
    }

    /// Whether the bell rang since the last call.
    pub fn take_bell(&mut self) -> bool {
        std::mem::take(&mut self.listener.outbox().bell)
    }

    // ---- geometry ------------------------------------------------------------------------

    /// Columns and rows of the screen.
    pub fn size(&self) -> (usize, usize) {
        (self.term.columns(), self.term.screen_lines())
    }

    /// The cell size in pixels as it is drawn: where images go and how many cells they cover.
    pub fn set_cell_size(&mut self, width: f32, height: f32) {
        let cell_px = (width.max(1.0), height.max(1.0));
        if cell_px == self.cell_px {
            return;
        }
        self.cell_px = cell_px;
        let cell = whole_cell(cell_px);
        if cell != self.cell {
            self.cell = cell;
            let (cols, rows) = self.size();
            self.term.resize(size(cols, rows, cell));
        }
        // Images are laid out by it.
        self.changed_all = true;
        self.generation += 1;
        self.settle();
    }

    /// Change the size of the screen as xterm.js does (`Buffer.resize`): first the height, lines
    /// leaving for the scrollback or coming back from it, then the width, where the scrollback
    /// and the screen rewrap as one buffer and the line the cursor is on is left to the program.
    /// xterm.js resizes both of its buffers at once, so the primary screen is resized this way
    /// behind a full-screen program too. `viewport_top` is the buffer line the viewport's top
    /// row shows.
    pub fn resize(
        &mut self,
        cols: usize,
        rows: usize,
        viewport_top: usize,
        track_lines: bool,
    ) -> Resized {
        let old = self.size();
        // The cursor may come away from the character printed last: REP and a joining
        // character still go by its width.
        if self.marks.last_width.is_none() {
            self.marks.last_width = Some(self.hooks().printed_width() as u8);
        }
        let past = self.past();
        let resized = if self.is_alt_screen() {
            self.resize_behind(cols, rows, track_lines)
        } else {
            // The engine's extra line is no line of the buffer, and stays out of this.
            self.hooks().drop_extra();
            let resized = self.resize_primary(cols, rows, viewport_top, track_lines);
            self.hooks().keep_extra();
            // The alternate screen's buffer is empty, and only ever gets more room.
            self.marks.alt_max = self.marks.alt_max.max(rows);
            resized
        };
        if (cols, rows) != old {
            self.buffers_resized(past);
        }
        self.marks.careful = true;
        self.term.mark_fully_damaged();
        self.settle();
        Resized {
            viewport_top: resized.viewport_top.min(self.scrollback_len()),
            lines: resized.lines,
        }
    }

    /// The engine's own resize. It may trim lines off the top of the scrollback; the last of
    /// them says whether the line that is the first one now continued it.
    fn resize_grid(&mut self, cols: usize, rows: usize) {
        // The engine brings the rows of a taller screen in above the others and moves those
        // up through its scrollback, and what the scrollback has no room for it counts as
        // lines that left its top. So it is given the room, which it gives back.
        let taller = rows.saturating_sub(self.term.screen_lines());
        let lines = self.limit() + 1 + taller;
        self.term.grid.update_history(lines);
        self.term.resize(size(cols, rows, self.cell));
        self.hooks().drop_extra();
    }

    /// Resize the primary screen, which the engine has in reach and without its extra line.
    fn resize_primary(
        &mut self,
        cols: usize,
        rows: usize,
        viewport_top: usize,
        track_lines: bool,
    ) -> Resized {
        let (old_cols, old_rows) = self.size();
        let at_bottom = viewport_top >= self.scrollback_len();
        let mut top = viewport_top;
        // xterm.js's ring of lines starts at nought again whenever its length changes.
        self.hooks().sync_start();
        if rows != old_rows {
            self.marks.start = 0;
        }
        // Only a rewrap moves lines: a taller or shorter screen keeps their numbers.
        let mut lines = None;
        if rows != old_rows {
            let (history, evicted) = (self.scrollback_len(), self.lines_trimmed());
            // Lines come back from the scrollback only while the cursor is on the last line;
            // otherwise the new rows are blank ones below.
            let keep = rows > old_rows && self.term.grid.cursor.pos.row.0 + 1 < old_rows as i32;
            self.resize_grid(old_cols, rows);
            // Rows that left the bottom took the end of a wrapped line with them.
            if rows < old_rows {
                self.term.grid[pos(rows as i32 - 1, old_cols - 1)].set_wrapline(false);
            }
            if keep {
                let came_back = history - self.scrollback_len();
                let limit = self.scrollback_limit;
                let first = resize::return_to_scrollback(&mut self.term, came_back, limit);
                self.first_line_continues(first);
            }
            // xterm.js's ydisp: one line down for every line that left for the scrollback, one
            // up for every line that came back, and back with what was trimmed off the top.
            let trimmed = (self.lines_trimmed() - evicted) as usize;
            // What is trimmed off the top takes the saved cursor's line up with it.
            if trimmed > 0 {
                let saved = &mut self.saved_line[0];
                *saved = saved.map(|line| (line - trimmed as i64).max(0));
            }
            let now = self.scrollback_len() + trimmed;
            top = if now >= history {
                top + (now - history)
            } else {
                top.saturating_sub(history - now)
            };
            top = top.saturating_sub(trimmed);
        }
        if cols != old_cols {
            let engine =
                self.scrollback_len() as i64 + i64::from(self.term.grid.saved_cursor.pos.row.0);
            let buffer = resize::Buffer {
                first: self.marks.first[0],
                saved: self.saved_line[0].unwrap_or(engine),
                top,
                limit: self.scrollback_limit,
                start: self.marks.start,
            };
            let cell = self.cell;
            let done = resize::columns(&mut self.term, cols, buffer, |term| {
                term.resize(size(cols, rows, cell));
            });
            self.marks.first[0] = done.first;
            self.saved_line[0] = Some(done.saved);
            top = done.top;
            self.pictures_follow(&done.lines);
            lines = track_lines.then_some(done.lines);
        }
        if at_bottom {
            top = self.scrollback_len();
        }
        // What a rewrap pushed off the top did not move the ring on.
        self.marks.start_at = self.lines_trimmed();
        Resized {
            viewport_top: top,
            lines,
        }
    }

    /// The images of the screen in reach go where their lines went in a rewrap. The engine
    /// moves them by its own rewrap, which is kept from doing anything. An image whose line
    /// went away goes with it, as its cells do; one a program placed over the text (kitty)
    /// stays where it was.
    fn pictures_follow(&mut self, lines: &LineMap) {
        let graphics = &mut self.term.graphics;
        for placement in graphics.kitty_placements.values_mut() {
            let line = u64::try_from(placement.dest_row).ok();
            if let Some(line) = line.and_then(|line| lines.follow(line)) {
                placement.dest_row = line as i64;
            }
        }
        let before = graphics.atlas_placements.len();
        graphics.atlas_placements.retain_mut(|placement| {
            let line = u64::try_from(placement.abs_row).ok();
            match line.and_then(|line| lines.follow(line)) {
                Some(line) => {
                    placement.abs_row = line as i64;
                    true
                }
                None => false,
            }
        });
        if graphics.atlas_placements.len() != before {
            graphics.recount_atlas_keys();
            self.term.send_graphics_updates();
        }
    }

    /// Lines left the top of the primary screen's scrollback: `first` is whether the line that
    /// is the first one now continued the last of them.
    fn first_line_continues(&mut self, first: Option<bool>) {
        if let Some(first) = first {
            self.marks.first[0] = first;
        }
    }

    /// Resize while the alternate screen shows. xterm.js resizes the buffer behind it by the
    /// same rules as when it shows, with the cursor where the program left it there; the
    /// engine would rewrap it by its own rules, the cursor's line included. The engine has
    /// the screen that shows in reach only, so the two change places for the resize: the
    /// alternate screen waits outside the engine, where going back in does not clear it.
    fn resize_behind(&mut self, cols: usize, rows: usize, track_lines: bool) -> Resized {
        let (old_cols, old_rows) = self.size();
        self.hooks().drop_extra();
        // The alternate screen is not rewrapped, and its lines keep their wrap marks, which
        // the engine has in the last column: the rows of the screen, and the lines above it
        // where its buffer had room for some (`Marks::alt_max`).
        let above = self.scrollback_len();
        let continues: Vec<bool> = (0..above + old_rows)
            .map(|line| self.continues(line))
            .collect();
        let origin = self.mode(Mode::ORIGIN);
        let stand_in = Grid::new(old_rows, old_cols, 0);
        let mut alternate = std::mem::replace(&mut self.term.grid, stand_in);
        self.term.swap_alt();
        // Its viewport is at the bottom when the program leaves.
        let bottom = self.scrollback_len();
        let resized = self.resize_primary(cols, rows, bottom, track_lines);
        // Going back in, the engine saves the primary screen's cursor over the saved one.
        if self.saved_before_alt.is_none() {
            self.saved_before_alt = Some(self.term.grid.saved_cursor.clone());
        }
        self.term.swap_alt();
        let cursor = alternate.cursor.pos.row.0.max(0) as usize;
        // What is right of the screen (see `hidden`): xterm.js cuts no line of this screen,
        // so what a narrower screen takes off the rows is kept with what was kept before.
        let mut kept = self.marks.hidden.take();
        let mut rests: Vec<Option<Vec<hidden::Cell>>> = Vec::new();
        if kept.is_some() || cols < old_cols {
            for line in 0..above + old_rows {
                let at = Line(line as i32 - above as i32);
                let mut rest = kept.as_mut().and_then(|kept| kept.take(&alternate, at));
                if cols < old_cols {
                    let source = alternate.row(at);
                    let mut cut: Vec<hidden::Cell> = (cols..old_cols)
                        .map(|col| {
                            hidden::Cell::take(
                                &alternate,
                                source.cells()[col],
                                source.marks().get(col),
                            )
                        })
                        .collect();
                    cut.extend(rest.unwrap_or_default());
                    rest = Some(cut);
                }
                rests.push(rest);
            }
        }
        for line in 0..above + old_rows {
            alternate[pos(line as i32 - above as i32, old_cols - 1)].set_wrapline(false);
        }
        // Rows leave the top of a shorter screen while the cursor would be below its last.
        // A taller one takes lines back from above only while the cursor is on the last
        // row, and whatever is above the screen afterwards goes: xterm.js cuts the buffer to
        // the screen at every resize.
        if rows <= old_rows || cursor + 1 < old_rows {
            alternate.update_history(0);
        }
        // A taller screen with lines above it and the cursor above the last row: xterm.js
        // puts in the new rows at the end of a buffer that may be full, where each takes a
        // line off the top instead, and leaves the screen where it was in the buffer. Its
        // screen reaches past the end of its buffer then, by as many rows as lines went that
        // way (see `resize::smaller` for the same after a rewrap). The engine's screen shows
        // the lines xterm.js has for its rows: what was on the screen moves up by that
        // many rows, and the cursor stays in its row as far as there are lines.
        let pushed_out = if rows > old_rows && cursor + 1 < old_rows {
            (above + rows)
                .saturating_sub(self.marks.alt_max.max(rows))
                .min(old_rows)
        } else {
            0
        };
        if pushed_out > 0 {
            alternate.scroll_up(&(Line(0)..Line(old_rows as i32)), pushed_out);
            for row in old_rows - pushed_out..old_rows {
                alternate
                    .raw
                    .row_mut_discard(Line(row as i32))
                    .reset(&Square::default());
            }
        }
        // Room for the rows of a taller screen on their way (see `resize_grid`).
        let room = Dimensions::history_size(&alternate) + rows.saturating_sub(old_rows);
        alternate.update_history(room);
        alternate.resize(false, rows, cols);
        alternate.update_history(0);
        if pushed_out > 0 {
            let last = rows.saturating_sub(pushed_out + 1);
            alternate.cursor.pos.row = Line(cursor.min(last) as i32);
        }
        // How many lines left the top.
        let left = if pushed_out > 0 {
            above + pushed_out
        } else {
            (above + cursor).saturating_sub(alternate.cursor.pos.row.0.max(0) as usize)
        };
        // A wider screen shows what was out of sight as far as it reaches, and every line
        // ends with the screen then. Otherwise the rows that are left carry their rests on.
        let mut keeper = hidden::Hidden::default();
        let mut keeps = false;
        for row in 0..rows {
            let Some(rest) = rests.get_mut(row + left).and_then(Option::take) else {
                continue;
            };
            let at = Line(row as i32);
            if cols > old_cols {
                let shown = rest.len().min(cols - old_cols);
                hidden::write(&mut alternate, at, old_cols, &rest[..shown]);
                // Where xterm.js cuts a line, the left half of a wide character at its new
                // end is an empty cell.
                let end = pos(row as i32, cols - 1);
                if rest.len() > shown && alternate[end].wide() == Wide::Wide {
                    alternate[end] = Square::default();
                    alternate.row_mut(at).marks().clear_range(cols - 1, cols);
                }
            } else {
                keeper.keep(&mut alternate, at, rest);
                keeps = true;
            }
        }
        if keeps {
            self.marks.hidden = Some(Box::new(keeper));
            // Half a wide character may be at the edge of the screen.
            self.marks.orphans = true;
        }
        self.term.grid = alternate;
        self.marks.alt_max = rows;
        // xterm.js counts the saved cursor's line from the top of its buffer, which holds
        // on to the lines above a screen that reaches past its end.
        let gone = (left - pushed_out) as i64;
        self.saved_line[1] = self.saved_line[1].map(|line| (line - gone).max(0));
        let mut hooks = self.hooks();
        for row in 0..rows {
            let was = continues.get(row + left).copied().unwrap_or(false);
            if row == 0 {
                hooks.marks.first[1] = was;
            } else if was {
                hooks.term.grid[pos(row as i32 - 1, cols - 1)].set_wrapline(true);
            }
        }
        hooks.keep_extra();
        if origin != self.mode(Mode::ORIGIN) {
            // Origin mode is the terminal's in xterm.js, and setting it homes the cursor.
            let cursor = (self.term.grid.cursor.pos, self.term.grid.cursor.should_wrap);
            let mode = PrivateMode::Named(NamedPrivateMode::Origin);
            if origin {
                Handler::set_private_mode(&mut self.term, mode);
            } else {
                Handler::unset_private_mode(&mut self.term, mode);
            }
            (self.term.grid.cursor.pos, self.term.grid.cursor.should_wrap) = cursor;
        }
        Resized {
            viewport_top: 0,
            lines: resized.lines,
        }
    }

    /// Lines above the screen.
    pub fn scrollback_len(&self) -> usize {
        self.term.history_size().min(self.limit())
    }

    /// Lines that left the top of the scrollback since the terminal started.
    pub fn lines_trimmed(&self) -> u64 {
        self.term.lines_evicted() + u64::from(self.term.history_size() > self.limit())
    }

    /// Lines of scrollback the screen that shows keeps. The engine is told to keep one more:
    /// a wrapped line is marked on the row that goes on in the next one, so of a line whose
    /// start has left the scrollback only the row that left last knows that the first row of
    /// the buffer continues it. xterm.js has the mark on that first row. The extra line is
    /// no line of the buffer: nothing outside the engine sees it.
    fn limit(&self) -> usize {
        if self.is_alt_screen() {
            // Rows xterm.js's buffer of the alternate screen has room for beyond the screen's.
            self.marks.alt_max.saturating_sub(self.term.screen_lines())
        } else {
            self.scrollback_limit
        }
    }

    /// Whether a buffer line continues the one before it: xterm.js's `isWrapped`.
    pub fn continues(&self, line: usize) -> bool {
        if line > 0 {
            return self.wraps(line - 1);
        }
        let limit = self.limit();
        if self.term.history_size() > limit {
            let last = self.term.columns() - 1;
            self.term.grid[pos(-(limit as i32) - 1, last)].wrapline()
        } else {
            self.marks.first[usize::from(self.is_alt_screen())]
        }
    }

    /// Pack the scrollback's rows, which the engine holds as they were written until it is
    /// told to: at most `blocks` blocks of 256 rows, each done in well under a millisecond.
    /// A packed block takes a fraction of its rows' memory (the engine names 25 to 30 times
    /// less for logs and listings) and is unpacked again by whoever reads one of its rows,
    /// until the next call here. Returns whether more is left to do.
    pub fn compact_scrollback(&mut self, blocks: usize) -> bool {
        self.term.compress_history(Some(blocks))
    }

    /// Change how many lines of scrollback are kept; the oldest go first.
    pub fn set_scrollback_limit(&mut self, lines: usize) {
        if self.marks.last_width.is_none() {
            self.marks.last_width = Some(self.hooks().printed_width() as u8);
        }
        let past = self.past();
        if self.is_alt_screen() {
            self.limit_behind(lines);
        } else {
            self.apply_scrollback_limit(lines);
        }
        let whole = (0, self.term.screen_lines() as i32 - 1);
        if self.marks.region != whole {
            self.hooks().set_region(whole);
        }
        self.buffers_resized(past);
        self.marks.careful = true;
        self.term.mark_fully_damaged();
        self.settle();
    }

    /// xterm.js's `x` where it is past the last column: a wrap is pending.
    fn past(&self) -> Option<usize> {
        let cursor = &self.term.grid.cursor;
        cursor
            .should_wrap
            .then(|| cursor.pos.col.0 + 1 + usize::from(self.marks.beyond))
    }

    /// What xterm.js's `Buffer.resize` does to both buffers besides moving lines: they
    /// scroll as a whole again, the tab stops are set up from the last one on, and the
    /// cursor keeps its column as far as the width has it, as does the saved one
    /// (`x = min(x, cols - 1)`): one that waited past the last column is in a column again
    /// and waits no more. The engine's own region is the whole screen already.
    fn buffers_resized(&mut self, past: Option<usize>) {
        let (cols, rows) = self.size();
        self.marks.region = (0, rows as i32 - 1);
        self.marks.other_region = None;
        self.hooks().tabs_resized();
        if let Some(x) = past {
            let cursor = &mut self.term.grid.cursor;
            cursor.pos.col = Column(x.min(cols - 1));
            cursor.should_wrap = false;
        }
        self.marks.beyond = 0;
        for saved in &mut self.marks.saved_past {
            *saved = saved.map(|x| x.min(cols - 1));
        }
    }

    /// On the primary screen. Lines beyond a smaller limit leave the top, and a larger one
    /// brings none back.
    fn apply_scrollback_limit(&mut self, lines: usize) {
        self.hooks().sync_start();
        self.hooks().drop_extra();
        let before = self.scrollback_len();
        if lines != self.scrollback_limit {
            // xterm.js's ring of lines starts at nought again with its new length.
            self.marks.start = 0;
        }
        self.scrollback_limit = lines;
        self.marks.scrollback = lines;
        self.hooks().keep_extra();
        // The saved cursor's line is counted from the top of the buffer.
        let left = before.saturating_sub(self.scrollback_len()) as i64;
        if left > 0 {
            self.saved_line[0] = self.saved_line[0].map(|line| (line - left).max(0));
        }
        self.marks.start_at = self.lines_trimmed();
        self.marks.careful = true;
    }

    /// The same while the alternate screen shows: xterm.js cuts both of its buffers at once,
    /// the alternate screen's to the screen. The primary screen is brought in reach as for a
    /// resize (see `resize_behind`).
    fn limit_behind(&mut self, lines: usize) {
        let (cols, rows) = self.size();
        self.hooks().drop_extra();
        let above = self.scrollback_len();
        if above > 0 {
            self.marks.first[1] = self.continues(above);
            self.term.grid.update_history(0);
            self.saved_line[1] = self.saved_line[1].map(|line| (line - above as i64).max(0));
        }
        self.marks.alt_max = rows;
        let stand_in = Grid::new(rows, cols, 0);
        let alternate = std::mem::replace(&mut self.term.grid, stand_in);
        self.term.swap_alt();
        self.apply_scrollback_limit(lines);
        // The screen that is out of reach has no extra line.
        self.hooks().drop_extra();
        if self.saved_before_alt.is_none() {
            self.saved_before_alt = Some(self.term.grid.saved_cursor.clone());
        }
        self.term.swap_alt();
        self.term.grid = alternate;
        self.hooks().keep_extra();
    }

    /// xterm.js's `clear()`: the line the cursor is on becomes the first line, and everything
    /// else, the scrollback included, goes. The pen stays as the program left it.
    pub fn clear(&mut self) {
        self.marks.careful = true;
        self.hooks().sync_start();
        // The cursor keeps its column, one past the last included.
        let beyond = self.marks.beyond;
        // xterm.js makes the cursor's line the first of its list and cuts the list after it:
        // its ring of lines stays where it is.
        let start = self.marks.start;
        let rows = self.term.screen_lines();
        let cursor = self.term.grid.cursor.clone();
        let row = cursor.pos.row.0.max(0) as usize;
        if row + 1 < rows {
            // Erase below the line, with the default pen.
            self.term.grid.cursor.pos = pos(row as i32 + 1, 0);
            self.term.grid.cursor.should_wrap = false;
            self.advance(b"\x1b[0m\x1b[J");
        }
        if row > 0 {
            let screen = Line(0)..Line(rows as i32);
            self.term.grid.scroll_up(&screen, row);
        }
        self.advance(b"\x1b[3J");
        self.term.grid.cursor = cursor;
        self.term.grid.cursor.pos.row = Line(0);
        if self.marks.hidden.is_some() {
            // Every row below is a new line, as long as the screen is wide.
            for row in 1..rows {
                hidden::forget(&mut self.term.grid, Line(row as i32));
            }
        }
        self.marks.beyond = beyond;
        self.marks.start = start;
        self.hooks().keep_extra();
        if !self.is_alt_screen() {
            self.marks.start_at = self.lines_trimmed();
        }
        // The pen's style is looked up again: the table it pointed into may have been swept.
        self.term.grid.cursor.style_dirty = true;
        self.term.mark_fully_damaged();
        self.settle();
    }

    // ---- what the engine does differently from xterm.js -----------------------------------

    /// ED 2 as xterm.js does it with `scrollOnEraseInDisplay`: the screen scrolls once for every
    /// row down to the last one that holds text, so those rows go into the scrollback (where
    /// the scroll region starts on the first row of the primary screen) and none is erased
    /// in place. A screen without text stays as it is. The engine's own ED 2 scrolls by
    /// another count.
    pub fn erase_display(&mut self) {
        // A cursor further past the last column than one that waits to wrap comes back to
        // where that one is, as for any ED.
        self.marks.beyond = 0;
        let rows = self.term.screen_lines() as i32;
        // xterm.js measures a row to the end of its last character, and a character without
        // a width that stands alone in the first column ends where the row starts.
        let text = (0..rows).rev().find(|row| {
            // What is right of the screen is text of the row's line too.
            let hidden = self.marks.hidden.as_ref();
            if hidden.is_some_and(|hidden| hidden.has_text(&self.term.grid, *row)) {
                return true;
            }
            let row = self.term.grid.row(Line(*row));
            let cells = row.cells();
            cells
                .iter()
                .rposition(|square| has_content(*square))
                .is_some_and(|last| last > 0 || !lone_mark(cells[0]))
        });
        let Some(last) = text else {
            return;
        };
        // An index on the last row of the scroll region scrolls it.
        let cursor = self.term.grid.cursor.clone();
        self.term.grid.cursor.pos.row = Line(self.marks.region.1);
        self.marks.careful = true;
        self.advance(&b"\x1bD".repeat(last as usize + 1));
        self.term.grid.cursor = cursor;
    }

    /// A character without a width that has no character before it to join.
    pub fn unjoined(&mut self, c: char) {
        self.hooks().unjoined(c);
    }

    /// A run of text is over: what is printed next starts another (see `Marks::run`).
    pub fn end_run(&mut self) {
        self.marks.run = false;
    }

    /// Whether the emulator is to say where the runs of text end: autowrap is off, or comes
    /// back off with a cursor that was saved.
    pub fn minds_runs(&self) -> bool {
        !self.term.mode().contains(Mode::LINE_WRAP)
            || self.marks.saved_wrap != [true; 2]
            || self.marks.last_width.is_some()
    }

    /// No character is the one printed last any more: what a resize kept of it is of no use.
    pub fn forget_printed(&mut self) {
        self.marks.last_width = None;
    }

    /// A run of text with no character in it.
    pub fn touch(&mut self) {
        self.hooks().touch();
    }

    /// VPR.
    pub fn rows_down(&mut self, count: u16) {
        self.hooks().rows_down(usize::from(count));
    }

    /// REP, after a character was printed.
    pub fn repeat(&mut self, count: u16) {
        self.hooks().repeat(usize::from(count));
    }

    /// SL and SR: the rows of the scroll region move left or right by `count` columns.
    pub fn shift_columns(&mut self, count: u16, left: bool) {
        self.hooks().shift_columns(0, usize::from(count), left);
    }

    /// DECSTR.
    pub fn soft_reset(&mut self) {
        self.hooks().soft_reset();
        let screen = usize::from(self.is_alt_screen());
        self.saved_line[screen] = Some(self.scrollback_len() as i64);
    }

    /// The cursor's column as xterm.js counts it: one past the last column while the cursor
    /// waits to wrap, and further after characters without a width were printed there.
    pub fn cursor_x(&self) -> usize {
        let cursor = &self.term.grid.cursor;
        if cursor.should_wrap {
            cursor.pos.col.0 + 1 + usize::from(self.marks.beyond)
        } else {
            cursor.pos.col.0
        }
    }

    /// ED 0, erase from the cursor to the end of the screen. A cursor waiting to wrap is past
    /// the last column in xterm.js, so its line keeps the character there; the engine would
    /// erase it.
    pub fn erase_below(&mut self) {
        let cursor = &self.term.grid.cursor;
        if !cursor.should_wrap {
            return self.process(b"\x1b[J");
        }
        let at = cursor.pos;
        self.marks.careful = true;
        self.marks.beyond = 0;
        if at.row.0 + 1 < self.term.screen_lines() as i32 {
            self.term.grid.cursor.pos = pos(at.row.0 + 1, 0);
            self.term.grid.cursor.should_wrap = false;
            self.hooks().shadow_row_below();
            self.process(b"\x1b[J");
            self.term.grid.cursor.pos = at;
            self.term.grid.cursor.should_wrap = true;
        }
        // The lines below are new ones: the cursor's line does not continue into them.
        let last = self.term.columns() - 1;
        self.term.grid[pos(at.row.0, last)].set_wrapline(false);
    }

    /// ED 1, erase from the start of the screen to the cursor. With the cursor on the second
    /// row the engine leaves the first one as it is.
    pub fn erase_above(&mut self) {
        self.process(b"\x1b[1J");
        let row = self.term.grid.cursor.pos.row.0;
        if row == 1 {
            // The row is still the start of the line it was (see `hidden`).
            let number = hidden::number(&self.term.grid, Line(0));
            self.term.grid.reset_region(..Line(1));
            if let Some(number) = number.filter(|_| self.marks.hidden.is_some()) {
                hidden::carry(&mut self.term.grid, Line(0), number);
            }
            self.term.mark_line_damaged(Line(0));
        }
    }

    /// SU, scroll the region up. The lines that leave the top are gone in xterm.js; the engine
    /// keeps them in the scrollback when the region starts on the first row.
    pub fn scroll_up(&mut self, count: u16) {
        if !self.drop_from_top(usize::from(count)) {
            self.taken_out(|core| core.process(format!("\x1b[{count}S").as_bytes()));
        }
    }

    /// Lines xterm.js takes out of its buffer where the engine scrolls them off the top of
    /// its own: the ring of lines does not turn for them (see `Marks::start`).
    fn taken_out(&mut self, change: impl FnOnce(&mut Self)) {
        self.hooks().sync_start();
        change(self);
        if !self.is_alt_screen() {
            self.marks.start_at = self.lines_trimmed();
        }
    }

    /// DL, delete lines at the cursor: on the first row it is the same scroll.
    pub fn delete_lines(&mut self, count: u16) {
        if self.term.grid.cursor.pos.row.0 != 0 || !self.drop_from_top(usize::from(count)) {
            return self.taken_out(|core| core.process(format!("\x1b[{count}M").as_bytes()));
        }
        // As after any DL: the first column, and no wrap pending.
        self.term.grid.cursor.pos.col = Column(0);
        self.term.grid.cursor.should_wrap = false;
    }

    /// Scroll a region that starts on the first row of a screen with lines above it up by
    /// `count` rows, past those lines. False where the engine's own scroll feeds no scrollback either.
    fn drop_from_top(&mut self, count: usize) -> bool {
        if self.limit() == 0 {
            // The engine's scroll leaves the last of the rows in its extra line, which is
            // where the wrap mark of the row that follows them is.
            return false;
        }
        let (top, bottom) = self.scroll_region();
        if top != 0 {
            return false;
        }
        // The row that becomes the first one brings along whether it continued the last row
        // that leaves, and the row below the region still continues the region's last.
        let rows = self.term.screen_lines();
        let wraps = |core: &Self, row: usize| {
            core.term.grid[pos(row as i32, core.term.columns() - 1)].wrapline()
        };
        let into = count <= bottom && wraps(self, count - 1);
        let below = bottom + 1 < rows && wraps(self, bottom);
        self.marks.careful = true;
        if count <= bottom {
            // The row that becomes the first one changes places with it. The rest is a
            // scroll of the rows below, which has no scrollback to feed.
            self.term.grid.raw.swap(Line(0), Line(count as i32));
        } else {
            self.term.grid.reset_region(..Line(1));
        }
        if bottom > 0 {
            self.term.scroll_up_relative(Line(1), count);
        }
        let last = self.term.columns() - 1;
        if self.term.history_size() > 0 {
            self.term.grid[pos(-1, last)].set_wrapline(into);
        } else {
            self.marks.first[usize::from(self.is_alt_screen())] = into;
        }
        if count <= bottom {
            // Blank rows came in at the bottom: the first of them continues nothing.
            self.term.grid[pos((bottom - count) as i32, last)].set_wrapline(false);
        }
        self.term.grid[pos(bottom as i32, last)].set_wrapline(below);
        self.term.mark_fully_damaged();
        true
    }

    /// SGR 53 and 55: the pen draws a line over what it writes, or stops.
    pub fn set_overline(&mut self, on: bool) {
        self.term
            .grid
            .update_template_style(|style| style.flags.set(OVERLINE, on));
    }

    /// CBT, back by tab stops. xterm.js leaves a cursor that waits to wrap where it is.
    pub fn back_tab(&mut self, count: u16) {
        if !self.term.grid.cursor.should_wrap {
            self.process(format!("\x1b[{count}Z").as_bytes());
        }
    }

    /// `?47h` and `?1047h`: the alternate screen as xterm.js enters it for these, the cursor
    /// coming along and nothing saved. The engine has the one switch, `?1049h`'s, which saves
    /// the cursor over what DECSC saved; that is kept here until the program is back.
    pub fn enter_alt_screen(&mut self) {
        if self.is_alt_screen() {
            return;
        }
        let saved = self.term.grid.saved_cursor.clone();
        self.hooks().sync_start();
        self.hooks().drop_extra();
        self.term.swap_alt();
        self.hooks().region_follows_screen(false);
        self.term.mark_fully_damaged();
        self.saved_before_alt = Some(saved);
    }

    /// `?47l` and `?1047l`: back to the primary screen with the cursor where it was on the
    /// alternate one, pen and character sets included (in xterm.js those are the terminal's,
    /// not a screen's).
    pub fn leave_alt_screen(&mut self) {
        if !self.is_alt_screen() {
            return;
        }
        let cursor = self.term.grid.cursor.clone();
        self.hooks().drop_extra();
        self.term.swap_alt();
        self.hooks().region_follows_screen(true);
        self.term.mark_fully_damaged();
        let grid = &mut self.term.grid;
        grid.cursor.pos = cursor.pos;
        grid.cursor.should_wrap = cursor.should_wrap;
        grid.cursor.charsets = cursor.charsets;
        // The style is looked up in this screen's own table.
        grid.cursor.pending_style = cursor.pending_style;
        grid.cursor.style_dirty = true;
        if let Some(saved) = self.saved_before_alt.take() {
            grid.saved_cursor = saved;
        }
    }

    /// After the engine did `?1049l`: when the program had come in with `?47h` or `?1047h`,
    /// the cursor xterm.js restores is the one DECSC saved before, not the one the engine
    /// saved on the way in.
    pub fn left_alt_screen(&mut self) {
        let Some(mut saved) = self.saved_before_alt.take() else {
            return;
        };
        if self.is_alt_screen() {
            return;
        }
        let (cols, rows) = self.size();
        saved.pos.row = Line(saved.pos.row.0.clamp(0, rows as i32 - 1));
        saved.pos.col = Column(saved.pos.col.0.min(cols - 1));
        saved.style_dirty = true;
        self.term.grid.saved_cursor = saved.clone();
        self.term.grid.cursor = saved;
        self.cursor_restored();
    }

    /// After a full reset: nothing of an alternate screen is left to come back from, and the
    /// saved cursor is the first line of an empty buffer again.
    pub fn after_reset(&mut self) {
        self.saved_before_alt = None;
        self.saved_line = [Some(0); 2];
    }

    /// After the engine saved the cursor (DECSC, SCOSC).
    pub fn cursor_saved(&mut self) {
        let line = self.scrollback_len() as i64 + i64::from(self.term.grid.cursor.pos.row.0);
        self.saved_line[usize::from(self.is_alt_screen())] = Some(line);
    }

    /// After `?1049h`, which saved the cursor of the screen it found: the line of that
    /// screen's buffer the cursor was on, as for DECSC. The program may come back to the
    /// primary screen another way (`?47l`) and scroll it before it restores the cursor.
    pub fn cursor_saved_for_alt(&mut self) {
        if let Some((alternate, line)) = self.marks.saved_line.take() {
            self.saved_line[usize::from(alternate)] = Some(line);
        }
    }

    /// After the engine restored the cursor (DECRC, SCORC, `?1049l`). xterm.js saves the
    /// cursor's line of the buffer, not its row of the screen: lines that went into the
    /// scrollback since bring it back that many rows higher (`savedY - ybase`), down to the
    /// first row. It also puts the cursor inside the line (`_restrictCursor`): a wrap that
    /// was pending when it was saved is not pending now.
    pub fn cursor_restored(&mut self) {
        self.marks.careful = true;
        self.term.grid.cursor.should_wrap = false;
        let screen = usize::from(self.is_alt_screen());
        if let Some(x) = self.marks.saved_past[screen] {
            self.term.grid.cursor.pos.col = Column(x.min(self.term.columns() - 1));
        }
        let history = self.scrollback_len() as i64;
        match self.saved_line[screen] {
            Some(line) => {
                let last = self.term.screen_lines() as i64 - 1;
                self.term.grid.cursor.pos.row = Line((line - history).clamp(0, last) as i32);
            }
            // From here on its line scrolls like any other.
            None => {
                let row = i64::from(self.term.grid.cursor.pos.row.0);
                self.saved_line[screen] = Some(history + row);
            }
        }
    }

    /// The rows the scroll region spans, first and last. The engine keeps them to itself; the
    /// hooks follow every change of them.
    pub fn scroll_region(&self) -> (usize, usize) {
        let (top, bottom) = self.marks.region;
        (top.max(0) as usize, bottom.max(0) as usize)
    }

    /// Whether what is written now is protected from a selective erase (DECSCA).
    pub fn pen_protected(&self) -> bool {
        self.term.grid.cursor.template.is_protected()
    }

    // ---- state ---------------------------------------------------------------------------

    pub fn title(&self) -> &str {
        &self.term.title
    }

    fn mode(&self, mode: Mode) -> bool {
        self.term.mode().contains(mode)
    }

    pub fn is_alt_screen(&self) -> bool {
        self.mode(Mode::ALT_SCREEN)
    }

    pub fn application_keypad(&self) -> bool {
        self.mode(Mode::APP_KEYPAD)
    }

    /// DECOM: the cursor is addressed inside the scroll region.
    pub fn origin_mode(&self) -> bool {
        self.mode(Mode::ORIGIN)
    }

    /// DECAWM: a line that reaches the last column goes on in the next row.
    pub fn line_wrap(&self) -> bool {
        self.mode(Mode::LINE_WRAP)
    }

    /// IRM: characters are inserted, not written over what is there.
    /// Reverse wraparound, `?45`.
    pub fn reverse_wrap(&self) -> bool {
        self.marks.reverse_wrap
    }

    pub fn insert_mode(&self) -> bool {
        self.mode(Mode::INSERT)
    }

    pub fn application_cursor(&self) -> bool {
        self.mode(Mode::APP_CURSOR)
    }

    pub fn bracketed_paste(&self) -> bool {
        self.mode(Mode::BRACKETED_PASTE)
    }

    pub fn focus_reporting(&self) -> bool {
        self.mode(Mode::FOCUS_IN_OUT)
    }

    /// LNM: a line feed also returns the carriage.
    pub fn line_feed_new_line(&self) -> bool {
        self.mode(Mode::LINE_FEED_NEW_LINE)
    }

    /// The kitty keyboard flags the program negotiated.
    pub fn kitty_keyboard_flags(&self) -> u16 {
        u16::from(self.term.keyboard_mode().bits())
    }

    /// A synchronized update (`CSI ? 2026 h`) is open: what is on screen is still being put
    /// together. One that never ends counts as over after a second, as in xterm.js.
    pub fn synchronized_update(&self) -> bool {
        self.term.synchronized_output()
            && !self.term.sync_update_expired(rio_vt::time::Instant::now())
    }

    pub fn cursor(&self) -> CoreCursor {
        let pos = self.term.grid.cursor.pos;
        CoreCursor {
            row: pos.row.0.max(0) as usize,
            col: pos.col.0,
            visible: self.mode(Mode::SHOW_CURSOR),
        }
    }

    // ---- cells ---------------------------------------------------------------------------

    /// The engine's line for a buffer line (the scrollback first, then the screen).
    fn line(&self, line: usize) -> Option<Line> {
        let history = self.scrollback_len();
        (line < history + self.term.screen_lines()).then(|| Line(line as i32 - history as i32))
    }

    /// The cells of a buffer line with their styles, for painting.
    pub fn styled_line(&self, line: usize) -> Option<Vec<StyledCell>> {
        let line = self.line(line)?;
        let grid = &self.term.grid;
        let row = grid.row(line);
        let marks = row.marks();
        // A row is runs of one style: a style is looked up once a run, not once a cell.
        let mut last: Option<((bool, u64), CellStyle)> = None;
        let mut cells = Vec::with_capacity(row.len());
        for (col, square) in row.iter().enumerate() {
            let text = cell_text(marks, col, *square);
            let key = style_key(*square);
            let style = match last {
                Some((previous, style)) if previous == key => style,
                _ => {
                    let style = cell_style(&grid.style_of(square));
                    last = Some((key, style));
                    style
                }
            };
            cells.push(StyledCell {
                text: text.text,
                width: text.width,
                style,
                hyperlink: square
                    .has_hyperlink()
                    .then(|| square.extras_id())
                    .flatten()
                    .map(u32::from),
            });
        }
        Some(cells)
    }

    /// The cells of a buffer line as text.
    pub fn line_cells(&self, line: usize) -> Option<Vec<CellText>> {
        let line = self.line(line)?;
        let row = self.term.grid.row(line);
        let marks = row.marks();
        Some(
            row.iter()
                .enumerate()
                .map(|(col, square)| cell_text(marks, col, *square))
                .collect(),
        )
    }

    /// The text of a buffer line, blank cells as spaces and none after the last cell with
    /// content: what [`Core::line_cells`] gives, read without building the cells.
    pub fn line_string(&self, line: usize) -> Option<String> {
        let line = self.line(line)?;
        let row = self.term.grid.row(line);
        let marks = row.marks();
        let cells = row.cells();
        // xterm.js ends a line after its last cell with content, by that cell's width: a
        // cell without a width that holds a character is not counted in.
        let end = match cells.iter().rposition(|square| has_content(*square)) {
            Some(last) if lone_mark(cells[last]) => last,
            Some(last) => last + 1,
            None => 0,
        };
        let mut text = String::with_capacity(end);
        for (col, square) in cells[..end].iter().enumerate() {
            // The right half of a wide character; one without its left half is an empty cell.
            if square.wide() == Wide::Spacer && col > 0 && cells[col - 1].wide() == Wide::Wide {
                continue;
            }
            if !has_content(*square) {
                text.push(' ');
                continue;
            }
            text.push(square.c());
            if square.has_grapheme() {
                text.extend(marks.get(col));
            }
        }
        Some(text)
    }

    /// Whether a cell of a buffer line is underlined.
    pub fn is_underlined(&self, line: usize, col: usize) -> bool {
        let Some(line) = self.line(line) else {
            return false;
        };
        let grid = &self.term.grid;
        grid.row(line)
            .cells()
            .get(col)
            .is_some_and(|square| grid.style_of(square).flags.underline_kind().is_some())
    }

    /// Whether a buffer line ends in a soft wrap: the next line continues it.
    pub fn wraps(&self, line: usize) -> bool {
        self.line(line).is_some_and(|line| {
            self.term
                .grid
                .row(line)
                .last()
                .is_some_and(|square| square.wrapline())
        })
    }

    /// The URL of an OSC 8 hyperlink, by the id its cells carry.
    pub fn hyperlink_url(&self, id: u32) -> Option<String> {
        let id = u16::try_from(id).ok()?;
        let link = self.term.grid.extras_table.get(id)?.hyperlink.as_ref()?;
        Some(link.uri().to_string())
    }

    // ---- images --------------------------------------------------------------------------

    /// The images on the active screen and its scrollback.
    pub fn images(&self) -> Vec<ImageData> {
        self.images.placements(&self.term, self.cell_px)
    }

    /// Pixels the stored images hold.
    pub fn stored_image_pixels(&self) -> usize {
        self.images.stored_pixels()
    }

    /// Drop the oldest images until the rest hold at most `limit` pixels; the newest stays.
    pub fn enforce_image_limit(&mut self, limit: usize) {
        if self.images.evict(&mut self.term, limit) {
            self.term.mark_fully_damaged();
            self.settle();
        }
    }
}

/// What tells the style of a cell apart from its neighbour's: its entry in the style table, or
/// for a cell that is only a background color, that color.
fn style_key(square: Square) -> (bool, u64) {
    match square.content_tag() {
        ContentTag::Codepoint => (true, square.raw() >> 32 & 0xFFFF),
        _ => (false, square.raw() >> 30),
    }
}

/// Whether a program wrote the cell: erased cells and those never written hold no character,
/// a tab leaves its character where it started, and an image placeholder is drawn as its image.
fn has_content(square: Square) -> bool {
    square.content_tag() == ContentTag::Codepoint
        && !matches!(square.c(), '\0' | '\t' | IMAGE_PLACEHOLDER)
        // The cell a wide character covers, and the last cell of a line it did not fit in.
        && !matches!(square.wide(), Wide::Spacer | Wide::LeadingSpacer)
}

/// A character without a width in a cell of its own: one that had no character before it to
/// join when it was printed.
fn lone_mark(square: Square) -> bool {
    square.wide() == Wide::Narrow
        && square.c() >= '\u{300}'
        && !square.has_grapheme()
        && zero_width(square.c())
}

/// What a cell is wide in xterm.js: two for a wide character, none for the cell it covers
/// and for a character without a width that has a cell of its own.
fn cell_width(square: Square) -> usize {
    match square.wide() {
        Wide::Wide => 2,
        Wide::Spacer => 0,
        Wide::Narrow if lone_mark(square) => 0,
        Wide::Narrow | Wide::LeadingSpacer => 1,
    }
}

fn cell_text(marks: &CellMarks, col: usize, square: Square) -> CellText {
    let width = cell_width(square) as u8;
    if !has_content(square) {
        return CellText::new("", width);
    }
    if square.has_grapheme() {
        let mut text = String::with_capacity(8);
        text.push(square.c());
        text.extend(marks.get(col));
        CellText::new(text, width)
    } else {
        CellText::new(square.c(), width)
    }
}

/// SGR 53, an overline. The engine has no flag for it; it is kept in a bit of a style's flags
/// the engine does not use. Styles are stored, compared and reset whole, so the bit goes
/// where the style goes: onto the cells written with it, through DECSC and DECRC, and away
/// with SGR 0.
const OVERLINE: StyleFlags = StyleFlags::from_bits_retain(1 << 15);

fn cell_style(style: &Style) -> CellStyle {
    let flags = style.flags;
    CellStyle {
        fg: plain_color(style.fg),
        bg: plain_color(style.bg),
        underline_color: style.underline_color.map(plain_color),
        underline: match flags.underline_kind() {
            None => UnderlineStyle::None,
            Some(UnderlineKind::Single) => UnderlineStyle::Single,
            Some(UnderlineKind::Double) => UnderlineStyle::Double,
            Some(UnderlineKind::Curly) => UnderlineStyle::Curly,
            Some(UnderlineKind::Dotted) => UnderlineStyle::Dotted,
            Some(UnderlineKind::Dashed) => UnderlineStyle::Dashed,
        },
        bold: flags.contains(StyleFlags::BOLD),
        dim: flags.contains(StyleFlags::DIM),
        italic: flags.contains(StyleFlags::ITALIC),
        // SGR 5; xterm.js has no SGR 6, the engine's second kind of blinking.
        blink: flags.contains(StyleFlags::SLOW_BLINK),
        inverse: flags.contains(StyleFlags::INVERSE),
        invisible: flags.contains(StyleFlags::HIDDEN),
        strikethrough: flags.contains(StyleFlags::STRIKEOUT),
        overline: flags.contains(OVERLINE),
    }
}

/// The cell color a stored color stands for.
fn plain_color(color: AnsiColor) -> CellColor {
    match color {
        AnsiColor::Named(named) => match named as usize {
            index @ 0..=15 => CellColor::Palette(index as u8),
            // The foreground, the background and their dim and bright forms.
            _ => CellColor::Default,
        },
        AnsiColor::Indexed(index) => CellColor::Palette(index),
        AnsiColor::Spec(ColorRgb { r, g, b }) => CellColor::Rgb(r, g, b),
    }
}

/// A position in the engine's grid.
fn pos(line: i32, col: usize) -> Pos {
    Pos::new(Line(line), Column(col))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A release of the engine that takes the bit for a flag of its own shows here.
    #[test]
    fn the_overline_bit_is_none_of_the_engines_flags() {
        assert!(!OVERLINE.is_empty());
        assert!((StyleFlags::all() & OVERLINE).is_empty());
    }
}
