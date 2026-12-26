//! The terminal engine: rio-vt's `Crosswords` (the core of the Rio terminal) and its parser, read
//! and driven the way the emulator needs it. Nothing outside this module names a rio-vt type, so
//! a new release of the engine is ported here and nowhere else.
//!
//! What rio-vt does not do the way xterm.js does is done here on top of it: resizes
//! ([`resize`]), and images kept and handed out as the view paints them ([`images`]).

mod images;
mod resize;

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rio_vt::ansi::CursorShape;
use rio_vt::ansi::graphics::UpdateQueues;
use rio_vt::config::colors::{AnsiColor, ColorRgb};
use rio_vt::crosswords::grid::marks::Marks;
use rio_vt::crosswords::pos::{Column, Cursor, Line, Pos};
use rio_vt::crosswords::square::{ContentTag, Square, Wide};
use rio_vt::crosswords::style::{Style, StyleFlags, UnderlineKind};
use rio_vt::crosswords::{Crosswords, CrosswordsSize, Mode, TermDamage};
use rio_vt::event::{EventListener, RioEvent, WindowId};
use rio_vt::performer::handler::Processor;

use crate::buffer::CellText;
use crate::filter::{ANSI_BLACK_BG_SENTINEL, ANSI_WHITE_FG_SENTINEL};
use crate::style::{CellColor, CellStyle, StyledCell, UnderlineStyle};

pub(crate) use images::ImageData;
pub(crate) use resize::LineMap;

/// The kitty graphics placeholder character: its cell shows a piece of an image, not a glyph.
const IMAGE_PLACEHOLDER: char = '\u{10EEEE}';
/// COMBINING ENCLOSING KEYCAP, and the selector that makes the keycap an emoji.
const KEYCAP: char = '\u{20E3}';
const EMOJI_SELECTOR: char = '\u{FE0F}';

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
    /// Cell size in pixels, for image placement and the engine's own size reports.
    cell: (u32, u32),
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
    /// The scrollback size asked for while the alternate screen hid the primary one.
    pending_scrollback: Option<usize>,
    /// What DECSC had saved on the primary screen when `?47h` or `?1047h` left it, see
    /// [`Core::enter_alt_screen`].
    saved_before_alt: Option<Cursor<Square>>,
    /// The buffer line of the saved cursor, on the primary screen and on the alternate one
    /// (xterm.js's `savedY`), see [`Core::cursor_restored`]. A cursor never saved is on the
    /// first line of the buffer; `None` is one saved or moved while its screen was hidden,
    /// which is on the row the engine keeps it on.
    saved_line: [Option<i64>; 2],
    images: images::Store,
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
    pub fn new(cols: usize, rows: usize, scrollback: usize, cell: (u32, u32)) -> Self {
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
            generation: 0,
            changed: Vec::new(),
            changed_all: true,
            history: (0, 0),
            scrollback_limit: scrollback,
            pending_scrollback: None,
            saved_before_alt: None,
            saved_line: [Some(0); 2],
            images: images::Store::default(),
        };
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
        self.parser.advance(&mut self.term, bytes);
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
        // Image data: what the engine sent its frontend while it worked, and what it holds.
        let mut graphics = std::mem::take(&mut self.listener.outbox().graphics);
        graphics.extend(self.term.graphics.take_queues());
        let placed = std::mem::take(&mut self.term.graphics.kitty_graphics_dirty);
        if !graphics.is_empty() || placed {
            for queues in graphics {
                self.images.update(queues);
            }
            self.images.sync(&mut self.term);
            changed = true;
            self.changed_all = true;
        }
        if !self.is_alt_screen()
            && let Some(lines) = self.pending_scrollback.take()
        {
            self.term.grid.update_history(lines);
            self.scrollback_limit = lines;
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

    /// The cell size in pixels: where images go and how many cells they cover.
    pub fn set_cell_size(&mut self, width: u32, height: u32) {
        let cell = (width.max(1), height.max(1));
        if cell == self.cell {
            return;
        }
        self.cell = cell;
        let (cols, rows) = self.size();
        self.term.resize(size(cols, rows, cell));
        self.settle();
    }

    /// Change the size of the screen as xterm.js does (`Buffer.resize`): first the height, lines
    /// leaving for the scrollback or coming back from it, then the width, where the scrollback
    /// and the screen rewrap as one buffer and the line the cursor is on is left to the program.
    /// `viewport_top` is the buffer line the viewport's top row shows.
    pub fn resize(
        &mut self,
        cols: usize,
        rows: usize,
        viewport_top: usize,
        track_lines: bool,
    ) -> Resized {
        let (old_cols, old_rows) = self.size();
        let alternate = self.is_alt_screen();
        let at_bottom = viewport_top >= self.scrollback_len();
        let screen = usize::from(alternate);
        let mut top = viewport_top;
        // Only a rewrap moves lines: a taller or shorter screen keeps their numbers.
        let mut before =
            (track_lines && cols != old_cols).then(|| resize::Positions::capture(&self.term));
        let mut lines = None;
        if rows != old_rows {
            let (history, evicted) = (self.scrollback_len(), self.lines_trimmed());
            // Lines come back from the scrollback only while the cursor is on the last line;
            // otherwise the new rows are blank ones below.
            let keep = !alternate
                && rows > old_rows
                && self.term.grid.cursor.pos.row.0 + 1 < old_rows as i32;
            self.term.resize(size(old_cols, rows, self.cell));
            // Rows that left the bottom took the end of a wrapped line with them.
            if rows < old_rows {
                self.term.grid[pos(rows as i32 - 1, old_cols - 1)].set_wrapline(false);
            }
            if keep {
                let came_back = history - self.scrollback_len();
                resize::return_to_scrollback(&mut self.term, came_back);
            }
            // xterm.js's ydisp: one line down for every line that left for the scrollback, one
            // up for every line that came back, and back with what was trimmed off the top.
            let trimmed = (self.lines_trimmed() - evicted) as usize;
            // What is trimmed off the top takes the saved cursor's line up with it.
            self.saved_line[screen] =
                self.saved_line[screen].map(|line| (line - trimmed as i64).max(0));
            let now = self.scrollback_len() + trimmed;
            top = if now >= history {
                top + (now - history)
            } else {
                top.saturating_sub(history - now)
            };
            top = top.saturating_sub(trimmed);
        }
        if cols != old_cols {
            // Only the primary screen has a line to keep: the alternate one never rewraps.
            let kept = (!alternate).then(|| {
                let own = cols > old_cols
                    || resize::keeps_cursor_line(&self.term, cols, self.scrollback_limit);
                // What a narrower screen cuts off the cursor's line is gone before the rows
                // of text are counted.
                let kept = own.then(|| resize::detach_cursor_line(&mut self.term, cols));
                resize::keep_cursor_in(&mut self.term, cols);
                let layout = resize::Layout::capture(&self.term, self.saved_line[0], own);
                (layout, kept)
            });
            let evicted = self.lines_trimmed();
            self.term.resize(size(cols, rows, self.cell));
            if let Some((layout, kept)) = kept {
                if let Some(kept) = kept {
                    resize::attach_cursor_line(&mut self.term, kept);
                }
                // The lines are counted from the cursor's, which is still on its text here.
                lines = before.take().map(|before| before.follow(&self.term));
                self.saved_line[0] = Some(layout.settle(&mut self.term));
            }
            // The index stays through a rewrap; only what was trimmed moves it.
            top = top.saturating_sub((self.lines_trimmed() - evicted) as usize);
        }
        if at_bottom {
            top = self.scrollback_len();
        }
        if alternate {
            // The primary screen's lines moved out of sight; its saved cursor is where the
            // engine put it.
            self.saved_line[0] = None;
        }
        if let Some(before) = before {
            lines = Some(before.follow(&self.term));
        }
        self.term.mark_fully_damaged();
        self.settle();
        Resized {
            viewport_top: top.min(self.scrollback_len()),
            lines,
        }
    }

    /// Lines above the screen.
    pub fn scrollback_len(&self) -> usize {
        self.term.history_size()
    }

    /// Lines that left the top of the scrollback since the terminal started.
    pub fn lines_trimmed(&self) -> u64 {
        self.term.lines_evicted()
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
        if self.is_alt_screen() {
            // The primary screen is out of reach until the program leaves the alternate one.
            self.pending_scrollback = Some(lines);
            return;
        }
        self.term.grid.update_history(lines);
        self.scrollback_limit = lines;
        self.settle();
    }

    /// xterm.js's `clear()`: the line the cursor is on becomes the first line, and everything
    /// else, the scrollback included, goes. The pen stays as the program left it.
    pub fn clear(&mut self) {
        let rows = self.term.screen_lines();
        let cursor = self.term.grid.cursor.clone();
        let row = cursor.pos.row.0.max(0) as usize;
        if row + 1 < rows {
            // Erase below the line, with the default pen.
            self.term.grid.cursor.pos = pos(row as i32 + 1, 0);
            self.term.grid.cursor.should_wrap = false;
            self.parser.advance(&mut self.term, b"\x1b[0m\x1b[J");
        }
        if row > 0 {
            let screen = Line(0)..Line(rows as i32);
            self.term.grid.scroll_up(&screen, row);
        }
        self.parser.advance(&mut self.term, b"\x1b[3J");
        self.term.grid.cursor = cursor;
        self.term.grid.cursor.pos.row = Line(0);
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
        let rows = self.term.screen_lines() as i32;
        let text = (0..rows).rev().find(|row| {
            let row = self.term.grid.row(Line(*row));
            row.iter().any(|square| has_content(*square))
        });
        let Some(last) = text else {
            return;
        };
        // An index on the last row of the scroll region scrolls it. The cursor gets there
        // in origin mode, where it cannot leave the region.
        let cursor = self.term.grid.cursor.clone();
        let origin = self.mode(Mode::ORIGIN);
        let mut sequence = b"\x1b[?6h\x1b[9999B".to_vec();
        for _ in 0..=last {
            sequence.extend_from_slice(b"\x1bD");
        }
        if !origin {
            sequence.extend_from_slice(b"\x1b[?6l");
        }
        self.parser.advance(&mut self.term, &sequence);
        self.term.grid.cursor = cursor;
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
        if at.row.0 + 1 < self.term.screen_lines() as i32 {
            self.term.grid.cursor.pos = pos(at.row.0 + 1, 0);
            self.term.grid.cursor.should_wrap = false;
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
            self.term.grid.reset_region(..Line(1));
            self.term.mark_line_damaged(Line(0));
        } else if row == 0 && self.term.history_size() > 0 {
            // The first row is erased from its start: it no longer continues the line above.
            let last = self.term.columns() - 1;
            self.term.grid[pos(-1, last)].set_wrapline(false);
        }
    }

    /// SU, scroll the region up. The lines that leave the top are gone in xterm.js; the engine
    /// keeps them in the scrollback when the region starts on the first row.
    pub fn scroll_up(&mut self, count: u16) {
        if !self.drop_from_top(usize::from(count)) {
            self.process(format!("\x1b[{count}S").as_bytes());
        }
    }

    /// DL, delete lines at the cursor: on the first row it is the same scroll.
    pub fn delete_lines(&mut self, count: u16) {
        if self.term.grid.cursor.pos.row.0 != 0 || !self.drop_from_top(usize::from(count)) {
            return self.process(format!("\x1b[{count}M").as_bytes());
        }
        // As after any DL: the first column, and no wrap pending.
        self.term.grid.cursor.pos.col = Column(0);
        self.term.grid.cursor.should_wrap = false;
    }

    /// Scroll a region that starts on the first row of the primary screen up by `count` rows,
    /// past the scrollback. False where the engine's own scroll feeds no scrollback either.
    fn drop_from_top(&mut self, count: usize) -> bool {
        if self.is_alt_screen() {
            return false;
        }
        let (top, bottom) = self.scroll_region();
        if top != 0 {
            return false;
        }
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
        self.term.mark_fully_damaged();
        true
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
        self.term.swap_alt();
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
        self.term.swap_alt();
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
        let line = self.term.history_size() as i64 + i64::from(self.term.grid.cursor.pos.row.0);
        self.saved_line[usize::from(self.is_alt_screen())] = Some(line);
    }

    /// After `?1049h`, which saved the primary screen's cursor: nothing scrolls there until
    /// the program is back.
    pub fn cursor_saved_for_alt(&mut self) {
        self.saved_line[0] = None;
    }

    /// After the engine restored the cursor (DECRC, SCORC, `?1049l`). xterm.js saves the
    /// cursor's line of the buffer, not its row of the screen: lines that went into the
    /// scrollback since bring it back that many rows higher (`savedY - ybase`), down to the
    /// first row. It also puts the cursor inside the line (`_restrictCursor`): a wrap that
    /// was pending when it was saved is not pending now.
    pub fn cursor_restored(&mut self) {
        self.term.grid.cursor.should_wrap = false;
        let screen = usize::from(self.is_alt_screen());
        let history = self.term.history_size() as i64;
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

    /// The rows the scroll region spans, first and last. The engine keeps them to itself, so
    /// the cursor is sent to find them: in origin mode it homes to the region's first row, and
    /// moving down stops at its last.
    pub fn scroll_region(&mut self) -> (usize, usize) {
        let cursor = self.term.grid.cursor.clone();
        let origin = self.mode(Mode::ORIGIN);
        self.parser.advance(&mut self.term, b"\x1b[?6h");
        let top = self.term.grid.cursor.pos.row.0.max(0) as usize;
        self.parser.advance(&mut self.term, b"\x1b[9999B");
        let bottom = self.term.grid.cursor.pos.row.0.max(0) as usize;
        if !origin {
            self.parser.advance(&mut self.term, b"\x1b[?6l");
        }
        self.term.grid.cursor = cursor;
        (top, bottom)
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

    #[cfg(test)]
    pub fn application_keypad(&self) -> bool {
        self.mode(Mode::APP_KEYPAD)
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
        let history = self.term.history_size();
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
        let end = cells
            .iter()
            .rposition(|square| has_content(*square))
            .map_or(0, |last| last + 1);
        let mut text = String::with_capacity(end);
        for (col, square) in cells[..end].iter().enumerate() {
            if square.wide() == Wide::Spacer {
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
        self.images.placements(&self.term)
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

fn cell_text(marks: &Marks, col: usize, square: Square) -> CellText {
    let width = match square.wide() {
        Wide::Spacer => 0,
        Wide::Wide => 2,
        Wide::Narrow | Wide::LeadingSpacer => 1,
    };
    if !has_content(square) {
        return CellText::new("", width);
    }
    if square.has_grapheme() {
        let mut text = String::with_capacity(8);
        text.push(square.c());
        let marks = marks.get(col);
        // A keycap (`1️⃣`): the engine drops the emoji selector after a digit, and without it
        // the sequence is no emoji. xterm.js keeps what the program sent.
        if matches!(marks.first(), Some(&KEYCAP)) && matches!(square.c(), '0'..='9' | '#' | '*') {
            text.push(EMOJI_SELECTOR);
        }
        text.extend(marks);
        CellText::new(text, width)
    } else {
        CellText::new(square.c(), width)
    }
}

fn cell_style(style: &Style) -> CellStyle {
    let flags = style.flags;
    CellStyle {
        fg: fg_color(style.fg),
        bg: bg_color(style.bg),
        // Only SGR 58 sets it, so ANSI white is palette 7, never the stand-in for it.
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
        blink: flags.intersects(StyleFlags::SLOW_BLINK | StyleFlags::RAPID_BLINK),
        inverse: flags.contains(StyleFlags::INVERSE),
        invisible: flags.contains(StyleFlags::HIDDEN),
        strikethrough: flags.contains(StyleFlags::STRIKEOUT),
        // The engine keeps no overline.
        overline: false,
    }
}

/// The cell color a stored color stands for.
fn fg_color(color: AnsiColor) -> CellColor {
    match color {
        AnsiColor::Spec(ColorRgb { r, g, b }) if (r, g, b) == ANSI_WHITE_FG_SENTINEL => {
            CellColor::Palette(7)
        }
        other => plain_color(other),
    }
}

fn bg_color(color: AnsiColor) -> CellColor {
    match color {
        AnsiColor::Spec(ColorRgb { r, g, b }) if (r, g, b) == ANSI_BLACK_BG_SENTINEL => {
            CellColor::Palette(0)
        }
        other => plain_color(other),
    }
}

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
