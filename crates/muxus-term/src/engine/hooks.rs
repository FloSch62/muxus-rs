//! What the engine is told between the parser and the terminal.
//!
//! rio-vt's parser hands every action to a `Handler`; the terminal is one. The handler here
//! stands between the two and passes everything on, and does on the way what xterm.js does
//! differently and the engine has no switch for:
//!
//! - **Wrap marks.** xterm.js keeps "this row continues the one above" on the row itself; the
//!   engine keeps "this row goes on in the next" on the row's last cell. The two say the same
//!   until rows change places or the last cell is written or shifted away, so every action that
//!   does one of these is followed here and the mark put where xterm.js has it: a character
//!   written into the last column leaves it, an explicit line feed onto a continuation row ends
//!   it, inserted and deleted lines and scrolls inside margins take it along with the lower row,
//!   erasing a row from its first column ends it.
//! - **Reverse wraparound** (`?45`): a backspace in the first column of a continuation row goes
//!   back to the end of the row above.
//! - The cursor report of a cursor that waits to wrap, DECALN that leaves margins and origin
//!   mode alone, and each screen's own scroll region.
//!
//! Plain output pays two tests for this, one a print and one a line feed: [`Marks::careful`] is
//! off while no row at or below the cursor is marked and the whole screen scrolls, and then
//! nothing written can meet a mark.

use rio_graphics::GraphicData;
use rio_vt::ansi::mode::{Mode, NamedPrivateMode, PrivateMode};
use rio_vt::ansi::{
    ClearMode, CursorShape, KeyboardModes, KeyboardModesApplyBehavior, LineClearMode,
    ProtectedMode, TabulationClearMode,
};
use rio_vt::config::colors::ColorRgb;
use rio_vt::crosswords::attr::Attr;
use rio_vt::crosswords::pos::{CharsetIndex, Column, Line, StandardCharset};
use rio_vt::crosswords::square::{Hyperlink, Square, Wide};
use rio_vt::crosswords::{Crosswords, Mode as TermMode};
use rio_vt::performer::handler::{Handler, ScpCharPath, ScpUpdateMode};
use rio_vt::performer::parser::Params;

use super::{Listener, has_content, pos};

/// No character below this one is wide.
const WIDE: char = '\u{1100}';

/// What the hooks keep from one write to the next.
pub(super) struct Marks {
    /// A print or a line feed can meet a wrap mark: a row at or below the cursor may be marked,
    /// or less than the whole screen scrolls, or the screen has no scrollback to scroll into.
    /// Set by whatever can bring that about; [`Hooks::settle`] looks again before each write.
    pub careful: bool,
    /// Reverse wraparound, `?45`.
    pub reverse_wrap: bool,
    /// The scroll region as the engine has it, first and last row.
    pub region: (i32, i32),
    /// The scroll region of the screen that is not shown: in xterm.js each has its own.
    pub other_region: Option<(i32, i32)>,
    /// Whether the first line of the buffer continues a line that is gone, on the primary and
    /// on the alternate screen, where no row above it is left to say so.
    pub first: [bool; 2],
    /// Lines of scrollback the primary screen keeps.
    pub scrollback: usize,
    /// Autowrap as DECSC last saved it on each screen: xterm.js saves it with the cursor and
    /// DECRC brings it back, on when nothing was saved.
    pub saved_wrap: [bool; 2],
    /// The last thing the terminal was told was to print, with care: the next print goes on
    /// in the same run of characters. xterm.js looks after the halves of wide characters where
    /// a run starts and where it ends, not in between.
    pub run: bool,
    /// ICH left the right half of a wide character on the screen without its left half:
    /// writing looks out for it until it is gone.
    pub orphans: bool,
}

impl Marks {
    pub fn new(rows: usize, scrollback: usize) -> Self {
        Self {
            careful: scrollback == 0,
            reverse_wrap: false,
            region: (0, rows as i32 - 1),
            other_region: None,
            first: [false; 2],
            scrollback,
            saved_wrap: [true; 2],
            run: false,
            orphans: false,
        }
    }
}

/// What ED erases.
#[derive(Clone, Copy)]
enum Cleared {
    Below,
    Above,
    All,
    Saved,
}

impl From<&ClearMode> for Cleared {
    fn from(mode: &ClearMode) -> Self {
        match mode {
            ClearMode::Below => Self::Below,
            ClearMode::Above => Self::Above,
            ClearMode::Saved => Self::Saved,
            _ => Self::All,
        }
    }
}

/// The rows at the edges of a block of rows that is about to move.
struct Seams {
    /// Whether the row that comes to the top of the block continues the one above.
    into: bool,
    /// Whether the row below the region continues the region's last row.
    below: bool,
}

/// The terminal with its hooks, for one run of the parser.
pub(super) struct Hooks<'a> {
    pub term: &'a mut Crosswords<Listener>,
    pub marks: &'a mut Marks,
    pub listener: &'a Listener,
}

impl Hooks<'_> {
    fn rows(&self) -> i32 {
        self.term.screen_lines() as i32
    }

    fn alternate(&self) -> bool {
        self.term.mode().contains(TermMode::ALT_SCREEN)
    }

    /// Whether a row goes on in the next one.
    fn wraps(&self, row: i32) -> bool {
        self.term
            .grid
            .row(Line(row))
            .last()
            .is_some_and(|square| square.wrapline())
    }

    fn set_wraps(&mut self, row: i32, on: bool) {
        let last = self.term.columns() - 1;
        let square = &mut self.term.grid[pos(row, last)];
        if square.wrapline() != on {
            square.set_wrapline(on);
        }
    }

    /// Whether a row of the screen continues the one above: xterm.js's `isWrapped`.
    fn continues(&self, row: i32) -> bool {
        if row > 0 || self.term.history_size() > 0 {
            self.wraps(row - 1)
        } else {
            self.marks.first[usize::from(self.alternate())]
        }
    }

    fn set_continues(&mut self, row: i32, on: bool) {
        if row > 0 || self.term.history_size() > 0 {
            self.set_wraps(row - 1, on);
        } else {
            self.marks.first[usize::from(self.alternate())] = on;
        }
    }

    /// Lines of scrollback the screen that shows keeps.
    fn limit(&self) -> usize {
        if self.alternate() {
            0
        } else {
            self.marks.scrollback
        }
    }

    /// Have the engine keep one line more than the scrollback holds: the row that left the
    /// buffer last, which is where the engine has the wrap mark of the buffer's first row.
    /// So rows that scroll off the first row of the screen always have somewhere to go, and
    /// writing needs no care for them.
    pub fn keep_extra(&mut self) {
        let lines = self.limit() + 1;
        self.term.grid.update_history(lines);
    }

    /// Take the extra line away, before anything that would bring it back into the buffer
    /// or that the engine cannot be watched at: what it knew is kept beside the grid.
    pub fn drop_extra(&mut self) {
        let limit = self.limit();
        if self.term.history_size() > limit {
            let first = self.wraps(-(limit as i32) - 1);
            self.marks.first[usize::from(self.alternate())] = first;
        }
        self.term.grid.update_history(limit);
    }

    /// Look again whether writing needs care, before a write.
    pub fn settle(&mut self) {
        if !self.marks.careful {
            return;
        }
        let rows = self.rows();
        let row = self.term.grid.cursor.pos.row.0;
        if self.marks.orphans {
            let cols = self.term.columns();
            self.marks.orphans = (0..rows).any(|row| (0..cols).any(|col| self.orphan(row, col)));
        }
        self.marks.careful = self.marks.orphans
            || self.marks.region != (0, rows - 1)
            || self.term.mode().contains(TermMode::INSERT)
            || !self.term.mode().contains(TermMode::LINE_WRAP)
            || (row..rows).any(|row| self.wraps(row));
    }

    /// The scroll region is the whole screen again, as after a resize or a reset.
    fn whole_region(&mut self) {
        self.marks.region = (0, self.rows() - 1);
    }

    /// Before `count` rows leave at `row` and the rows below it, down to the region's last,
    /// move up.
    fn before_rows_leave(&self, row: i32, count: usize) -> Seams {
        let (_, bottom) = self.marks.region;
        let count = count.min(self.rows() as usize) as i32;
        Seams {
            // The row that comes to `row` brings along whether it continued the last row
            // that leaves; a blank one continues nothing.
            into: row + count <= bottom && self.wraps(row + count - 1),
            below: self.wraps(bottom),
        }
    }

    /// After those rows left without going into the scrollback.
    fn after_rows_left(&mut self, row: i32, count: usize, seams: Seams) {
        let count = count.min(self.rows() as usize) as i32;
        self.set_continues(row, seams.into);
        self.after_rows_scrolled(row, count, seams.below);
    }

    /// After the rows from `row` to the region's last moved up by `count`: blank rows came in
    /// at the bottom, and none of them continues the row above it; what is below the region
    /// still continues its last row or does not.
    fn after_rows_scrolled(&mut self, row: i32, count: i32, below: bool) {
        let (_, bottom) = self.marks.region;
        let blank = bottom - count + 1;
        if blank > row {
            self.set_wraps(blank - 1, false);
        }
        self.set_wraps(bottom, below && bottom + 1 < self.rows());
    }

    /// Before blank rows come in at `row` and the rows from there to the region's last move
    /// down: whether `row` continues the one above, and the row below the region the region's
    /// last.
    fn before_rows_arrive(&self, row: i32) -> (bool, bool) {
        (self.continues(row), self.wraps(self.marks.region.1))
    }

    fn after_rows_arrived(&mut self, row: i32, count: usize, (was, below): (bool, bool)) {
        let (_, bottom) = self.marks.region;
        let count = count.min(self.rows() as usize) as i32;
        self.set_continues(row, false);
        if row + count <= bottom {
            // The row that was at `row` took its mark along.
            self.set_wraps(row + count - 1, was);
        }
        self.set_wraps(bottom, below && bottom + 1 < self.rows());
    }

    /// An index on the region's last row scrolls the region.
    fn scrolling_index(&mut self, index: impl FnOnce(&mut Crosswords<Listener>)) {
        let (top, bottom) = self.marks.region;
        if self.term.grid.cursor.pos.row.0 != bottom {
            return index(self.term);
        }
        let seams = self.before_rows_leave(top, 1);
        index(self.term);
        // A row that left the first row of the screen is above it still, in the scrollback
        // or as the engine's extra line, and has the mark of the row that follows it.
        self.set_continues(top, seams.into);
        self.after_rows_scrolled(top, 1, seams.below);
    }

    /// Whether a print of at most `cells` cells stays clear of the last column, where the
    /// marks are, and of a wrap.
    #[inline]
    fn clear_of_marks(&self, cells: usize) -> bool {
        self.term.grid.cursor.pos.col.0 + cells < self.term.columns()
            && !self.term.mode().contains(TermMode::INSERT)
    }

    /// Print something that wraps at most once, before its first cell, and put the marks where
    /// xterm.js has them afterwards. `width` is what its first character takes.
    fn print_piece(&mut self, width: usize, print: impl FnOnce(&mut Crosswords<Listener>)) {
        self.print_piece_marked(width, print);
        self.marks.run = true;
    }

    fn print_piece_marked(
        &mut self,
        width: usize,
        print: impl FnOnce(&mut Crosswords<Listener>),
    ) {
        let rows = self.rows();
        let cols = self.term.columns();
        let (top, bottom) = self.marks.region;
        let cursor = &self.term.grid.cursor;
        let (row, col) = (cursor.pos.row.0, cursor.pos.col.0);
        let wraps = self.term.mode().contains(TermMode::LINE_WRAP)
            && (cursor.should_wrap || col + width > cols);
        if !wraps {
            // It stays on its row: what it writes into the last column, or shifts out of it,
            // does not end the wrap.
            let here = self.wraps(row);
            // Without autowrap a character written over the right half of a wide one in the
            // last column leaves the left half, if both are of one run: xterm.js mends halves
            // only where a run starts.
            let last = cols - 1;
            let left = (self.marks.run
                && width == 1
                && col == last
                && last > 0
                && self.term.grid[pos(row, last)].wide() == Wide::Spacer)
                .then(|| self.term.grid[pos(row, last - 1)]);
            let insert = self.term.mode().contains(TermMode::INSERT);
            // xterm.js empties the left half of a wide character before it inserts after
            // it, whether the right half is still there or not.
            let half =
                insert && col > 0 && self.term.grid[pos(row, col - 1)].wide() == Wide::Wide;
            print(self.term);
            match left {
                Some(left) if !insert => self.term.grid[pos(row, last - 1)] = left,
                _ => {}
            }
            if half {
                let blank = self.blank();
                self.term.grid[pos(row, col - 1)] = blank;
                // The right half moved along, and is an empty cell where the cursor is now.
                if col + width < cols {
                    let square = &mut self.term.grid[pos(row, col + width)];
                    if square.wide() == Wide::Spacer && !has_content(*square) {
                        *square = blank;
                    }
                }
            }
            if insert {
                self.mend_edge(row);
            }
            if self.marks.orphans {
                self.mend_at_cursor();
            }
            if here {
                self.set_wraps(row, true);
            }
        } else if row == bottom {
            // The region scrolls, and the new row continues the one that was the last.
            let seams = self.before_rows_leave(top, 1);
            print(self.term);
            self.set_continues(top, seams.into);
            self.set_wraps(bottom, seams.below && bottom + 1 < rows);
            self.set_continues(bottom, true);
        } else if row + 1 >= rows {
            // Below the region on the last row there is nowhere to go: xterm.js writes on
            // from the first column and marks the row as its own continuation.
            print(self.term);
            self.set_wraps(row, false);
            self.set_continues(row, true);
        } else {
            let next = self.wraps(row + 1);
            print(self.term);
            if next {
                self.set_wraps(row + 1, true);
            }
        }
    }

    #[cold]
    fn print_ascii_with_care(&mut self, text: &str) {
        let mut rest = text;
        while !rest.is_empty() {
            let cols = self.term.columns();
            let cursor = &self.term.grid.cursor;
            let mode = self.term.mode();
            // A piece ends with its row, so that it wraps once at most. Where every character
            // shifts the row or stays in the last column, each is a piece.
            let room = if !mode.contains(TermMode::LINE_WRAP) || mode.contains(TermMode::INSERT) {
                1
            } else if cursor.should_wrap {
                cols
            } else {
                cols - cursor.pos.col.0
            };
            let (piece, tail) = rest.split_at(room.clamp(1, rest.len()));
            self.print_piece(1, |term| term.input_ascii_str(piece));
            rest = tail;
        }
    }

    /// Print one character. A wide one that does not fit at the end of its row leaves the
    /// last cell empty there and goes to the next row; the engine marks that cell and takes
    /// the mark off again when it writes over a wide character at the start of that next row,
    /// its own included. The cell a wide character covers holds a space in the engine, which
    /// is what it would show once the character is written over; both are empty cells in
    /// xterm.js, and are made so here.
    fn print_char(&mut self, c: char) {
        if c < WIDE && !self.marks.careful {
            return self.term.input(c);
        }
        let width = rio_vt::codepoint_width::codepoint_width(c as u32).map_or(0, usize::from);
        let cursor = &self.term.grid.cursor;
        let (row, cols) = (cursor.pos.row.0, self.term.columns());
        let left_over = width == 2
            && !cursor.should_wrap
            && cursor.pos.col.0 + 2 > cols
            && self.term.mode().contains(TermMode::LINE_WRAP);
        if left_over && self.term.mode().contains(TermMode::INSERT) {
            // The engine shifts the row for an inserted character before it finds that the
            // character does not fit, and then writes over what is on the next row. So the
            // wrap is prepared here, and the engine finds a cursor that waits for it.
            let mut blank = self.blank();
            blank.set_wide(Wide::LeadingSpacer);
            self.term.grid[pos(row, cols - 1)] = blank;
            self.term.grid.cursor.should_wrap = true;
        }
        if self.marks.careful {
            self.print_piece(width, |term| term.input(c));
        } else {
            self.term.input(c);
        }
        if width != 2 {
            return;
        }
        let cursor = &self.term.grid.cursor;
        let (now, col, waiting) = (cursor.pos.row.0, cursor.pos.col.0, cursor.should_wrap);
        if left_over {
            let stayed = now == row && row + 1 == self.rows() && row > self.marks.region.1;
            let above = if stayed { now } else { now - 1 };
            if above >= -(self.term.history_size() as i32) {
                let square = &mut self.term.grid[pos(above, cols - 1)];
                square.set_c('\0');
                square.set_wide(if stayed { Wide::Narrow } else { Wide::LeadingSpacer });
            }
        }
        let half = if waiting { col } else { col.saturating_sub(1) };
        let square = &mut self.term.grid[pos(now, half)];
        if square.wide() == Wide::Spacer && square.c() == ' ' {
            square.set_c('\0');
        }
    }

    /// After cells were shifted to the right: half a wide character at the end of the row is
    /// no character, and the cell is empty as in xterm.js.
    fn mend_edge(&mut self, row: i32) {
        let last = self.term.columns() - 1;
        let half = match self.term.grid[pos(row, last)].wide() {
            Wide::Wide => true,
            Wide::Spacer => last == 0 || self.term.grid[pos(row, last - 1)].wide() != Wide::Wide,
            _ => false,
        };
        if half {
            let wraps = self.wraps(row);
            let blank = self.blank();
            self.term.grid[pos(row, last)] = blank;
            self.set_wraps(row, wraps);
        }
    }

    /// After a print: a cell of no width under the cursor, which ICH left of a wide
    /// character, is an empty cell again.
    fn mend_at_cursor(&mut self) {
        let cursor = &self.term.grid.cursor;
        let (row, col) = (cursor.pos.row.0, cursor.pos.col.0);
        if cursor.should_wrap || !self.orphan(row, col) {
            return;
        }
        let wraps = self.wraps(row);
        let blank = self.blank();
        self.term.grid[pos(row, col)] = blank;
        self.set_wraps(row, wraps);
    }

    /// Whether a cell is the right half of a wide character that is gone.
    fn orphan(&self, row: i32, col: usize) -> bool {
        let square = self.term.grid[pos(row, col)];
        square.wide() == Wide::Spacer
            && !has_content(square)
            && (col == 0 || self.term.grid[pos(row, col - 1)].wide() != Wide::Wide)
    }

    /// An empty cell in the pen's background, as an erased one.
    fn blank(&mut self) -> Square {
        let background = self.term.grid.template_style().bg;
        self.term.grid.blank_with_bg(background)
    }

    /// Autowrap as it was when the cursor was saved.
    fn restore_wrap(&mut self) {
        let mode = PrivateMode::Named(NamedPrivateMode::LineWrap);
        if self.marks.saved_wrap[usize::from(self.alternate())] {
            self.term.set_private_mode(mode);
        } else {
            self.term.unset_private_mode(mode);
        }
    }

    /// The cursor moved up, or rows moved down: a marked row may be at or below it now.
    #[inline]
    fn take_care(&mut self) {
        self.marks.careful = true;
        self.marks.run = false;
    }

    /// Each screen has its own scroll region in xterm.js, the alternate one the whole screen
    /// whenever it is entered; the engine has one for both. Called after the screens changed
    /// places.
    pub fn region_follows_screen(&mut self, was_alternate: bool) {
        let alternate = self.alternate();
        if alternate == was_alternate {
            return;
        }
        self.take_care();
        let rows = self.rows();
        let whole = (0, rows - 1);
        let region = if alternate {
            self.marks.first[1] = false;
            self.marks.other_region = Some(self.marks.region);
            whole
        } else {
            self.marks.other_region.take().unwrap_or(whole)
        };
        // The screen that was left has no extra line while it is out of reach.
        self.keep_extra();
        if region != self.marks.region {
            self.set_region(region);
        }
    }

    /// Set the engine's scroll region and leave the cursor where it is.
    fn set_region(&mut self, (top, bottom): (i32, i32)) {
        let cursor = (self.term.grid.cursor.pos, self.term.grid.cursor.should_wrap);
        self.term
            .set_scrolling_region(top as usize + 1, Some(bottom as usize + 1));
        self.marks.region = (top, bottom);
        (self.term.grid.cursor.pos, self.term.grid.cursor.should_wrap) = cursor;
    }
}

impl Handler for Hooks<'_> {
    // ---- text ----------------------------------------------------------------------------

    #[inline]
    fn input(&mut self, c: char) {
        self.print_char(c);
    }

    #[inline]
    fn input_str(&mut self, text: &str) {
        if text.is_ascii() {
            return self.input_ascii_str(text);
        }
        text.chars().for_each(|c| self.input(c));
    }

    #[inline]
    fn input_ascii_str(&mut self, text: &str) {
        if self.marks.careful && !self.clear_of_marks(text.len()) {
            return self.print_ascii_with_care(text);
        }
        self.term.input_ascii_str(text);
    }

    #[inline]
    fn input_codepoints(&mut self, codepoints: &[u32]) {
        // No character takes more than two cells. Wide ones go one by one unless all of
        // them fit on the row with room to spare.
        let wide = codepoints.iter().any(|codepoint| *codepoint >= WIDE as u32);
        if !self.clear_of_marks(codepoints.len() * 2) && (wide || self.marks.careful) {
            for &codepoint in codepoints {
                self.print_char(char::from_u32(codepoint).unwrap_or('\u{FFFD}'));
            }
            return;
        }
        let from = self.term.grid.cursor.pos.col.0;
        self.term.input_codepoints(codepoints);
        if wide {
            let row = self.term.grid.cursor.pos.row.0;
            for col in from..self.term.grid.cursor.pos.col.0 {
                let square = &mut self.term.grid[pos(row, col)];
                if square.wide() == Wide::Spacer && square.c() == ' ' {
                    square.set_c('\0');
                }
            }
        }
    }

    // ---- the cursor ----------------------------------------------------------------------

    #[inline]
    fn goto(&mut self, line: Line, col: Column) {
        self.take_care();
        self.term.goto(line, col);
    }

    #[inline]
    fn goto_line(&mut self, line: Line) {
        self.take_care();
        self.term.goto_line(line);
    }

    #[inline]
    fn move_up(&mut self, rows: usize) {
        self.take_care();
        self.term.move_up(rows);
    }

    #[inline]
    fn move_up_and_cr(&mut self, rows: usize) {
        self.take_care();
        self.term.move_up_and_cr(rows);
    }

    fn save_cursor_position(&mut self) {
        self.marks.saved_wrap[usize::from(self.alternate())] =
            self.term.mode().contains(TermMode::LINE_WRAP);
        self.term.save_cursor_position();
    }

    fn restore_cursor_position(&mut self) {
        self.take_care();
        self.term.restore_cursor_position();
        self.restore_wrap();
    }

    /// Backspace, which with reverse wraparound goes back over a wrap: from the first column of
    /// a row that continues the one above to that row's last character, inside the scroll
    /// region only. The wrap is undone by it. A cursor that waits to wrap stands after the last
    /// column there and comes onto it.
    fn backspace(&mut self) {
        if !self.marks.reverse_wrap {
            return self.term.backspace();
        }
        let cursor = &mut self.term.grid.cursor;
        if cursor.should_wrap {
            cursor.should_wrap = false;
            return;
        }
        if cursor.pos.col.0 > 0 {
            return self.term.backspace();
        }
        let row = cursor.pos.row.0;
        let (top, bottom) = self.marks.region;
        if row > top && row <= bottom && self.continues(row) {
            self.set_continues(row, false);
            self.take_care();
            let last = self.term.columns() - 1;
            // A wide character that did not fit left the last cell empty: one further back.
            let square = self.term.grid[pos(row - 1, last)];
            let empty = !has_content(square) && square.wide() != Wide::Spacer;
            let col = if empty { last.saturating_sub(1) } else { last };
            self.term.goto(Line(row - 1), Column(col));
            // `goto` counts from the region's first row in origin mode.
            self.term.grid.cursor.pos = pos(row - 1, col);
        }
    }

    /// CPR. A cursor that waits to wrap is past the last column in xterm.js and says so.
    fn device_status(&mut self, status: usize) {
        let cursor = &self.term.grid.cursor;
        let waiting = cursor.should_wrap;
        let (row, col) = (cursor.pos.row.0 + 1, cursor.pos.col.0 + 1);
        self.term.device_status(status);
        if status == 6 && waiting {
            let mut outbox = self.listener.outbox();
            let told = format!("\x1b[{row};{col}R");
            if outbox.replies.ends_with(told.as_bytes()) {
                let keep = outbox.replies.len() - told.len();
                outbox.replies.truncate(keep);
                outbox
                    .replies
                    .extend_from_slice(format!("\x1b[{row};{}R", col + 1).as_bytes());
            }
        }
    }

    // ---- rows that move ------------------------------------------------------------------

    /// LF, VT, FF. One that moves the cursor down a row ends the wrap into that row: the
    /// program began a line there itself.
    #[inline]
    fn linefeed(&mut self) {
        if !self.marks.careful {
            return self.term.linefeed();
        }
        let row = self.term.grid.cursor.pos.row.0;
        self.scrolling_index(|term| term.linefeed());
        if self.term.grid.cursor.pos.row.0 == row + 1 {
            self.set_wraps(row, false);
        }
    }

    #[inline]
    fn index(&mut self) {
        if !self.marks.careful {
            return self.term.index();
        }
        self.scrolling_index(|term| term.index());
    }

    fn reverse_index(&mut self) {
        self.take_care();
        let (top, _) = self.marks.region;
        if self.term.grid.cursor.pos.row.0 != top {
            return self.term.reverse_index();
        }
        let seams = self.before_rows_arrive(top);
        self.term.reverse_index();
        self.after_rows_arrived(top, 1, seams);
    }

    fn scroll_up(&mut self, rows: usize) {
        let (top, _) = self.marks.region;
        let seams = self.before_rows_leave(top, rows);
        self.term.scroll_up(rows);
        // A row that left the first row of the screen is above it still, in the scrollback
        // or as the engine's extra line, and has the mark of the row that follows it.
        self.set_continues(top, seams.into);
        self.after_rows_scrolled(top, rows.min(self.rows() as usize) as i32, seams.below);
    }

    fn scroll_down(&mut self, rows: usize) {
        self.take_care();
        let (top, _) = self.marks.region;
        let seams = self.before_rows_arrive(top);
        self.term.scroll_down(rows);
        self.after_rows_arrived(top, rows, seams);
    }

    fn insert_blank_lines(&mut self, rows: usize) {
        self.take_care();
        let row = self.term.grid.cursor.pos.row.0;
        let (top, bottom) = self.marks.region;
        if row < top || row > bottom {
            return self.term.insert_blank_lines(rows);
        }
        let seams = self.before_rows_arrive(row);
        self.term.insert_blank_lines(rows);
        self.after_rows_arrived(row, rows, seams);
    }

    fn delete_lines(&mut self, rows: usize) {
        self.take_care();
        let row = self.term.grid.cursor.pos.row.0;
        let (top, bottom) = self.marks.region;
        if row < top || row > bottom {
            return self.term.delete_lines(rows);
        }
        let seams = self.before_rows_leave(row, rows);
        self.term.delete_lines(rows);
        self.after_rows_left(row, rows, seams);
    }

    // ---- cells that move or go -----------------------------------------------------------

    /// ICH. The cells shifted out of the row take no wrap mark with them, and the right half
    /// of a wide character the cursor was on moves along as an empty cell without a width.
    fn insert_blank(&mut self, count: usize) {
        let cursor = &self.term.grid.cursor;
        let (row, col) = (cursor.pos.row.0, cursor.pos.col.0);
        let here = self.wraps(row);
        let half = self.term.grid[pos(row, col)].wide() == Wide::Spacer;
        self.term.insert_blank(count);
        let cols = self.term.columns();
        if half && col + count < cols {
            let square = &mut self.term.grid[pos(row, col + count)];
            if !has_content(*square) {
                square.set_wide(Wide::Spacer);
                square.set_c('\0');
                self.marks.orphans = true;
                self.marks.careful = true;
            }
        }
        self.mend_edge(row);
        self.set_wraps(row, here);
    }

    /// ECH. A cursor that waits to wrap comes back onto the last column for it, and what is
    /// erased there does not end the wrap.
    fn erase_chars(&mut self, count: Column) {
        self.term.grid.cursor.should_wrap = false;
        let row = self.term.grid.cursor.pos.row.0;
        let here = self.wraps(row);
        self.term.erase_chars(count);
        self.set_wraps(row, here);
    }

    /// DCH. The row's last cell is a new one and marks what the old one did.
    fn delete_chars(&mut self, count: usize) {
        let row = self.term.grid.cursor.pos.row.0;
        let here = self.wraps(row);
        self.term.delete_chars(count);
        if here {
            let cols = self.term.columns();
            for col in 0..cols - 1 {
                let square = &mut self.term.grid[pos(row, col)];
                if square.wrapline() {
                    square.set_wrapline(false);
                }
            }
        }
        self.set_wraps(row, here);
    }

    /// DECIC and DECDC: in xterm.js no row of the region continues the one above afterwards.
    fn insert_columns(&mut self, count: usize) {
        self.term.insert_columns(count);
        self.columns_moved();
    }

    fn delete_columns(&mut self, count: usize) {
        self.term.delete_columns(count);
        self.columns_moved();
    }

    /// EL. Erasing a row from its first column ends the wrap into it. A cursor that waits to
    /// wrap is past the last column, with nothing to its right to erase.
    fn clear_line(&mut self, mode: LineClearMode) {
        self.erase_in_line(mode, |term, mode| term.clear_line(mode));
    }

    fn selective_clear_line(&mut self, mode: LineClearMode) {
        self.erase_in_line(mode, |term, mode| term.selective_clear_line(mode));
    }

    fn clear_screen(&mut self, mode: ClearMode) {
        let cleared = Cleared::from(&mode);
        let before = self.before_clear(cleared);
        self.term.clear_screen(mode);
        self.after_clear(cleared, before);
    }

    fn selective_clear_screen(&mut self, mode: ClearMode) {
        let cleared = Cleared::from(&mode);
        let before = self.before_clear(cleared);
        self.term.selective_clear_screen(mode);
        self.after_clear(cleared, before);
    }

    /// DECALN as xterm.js does it: the screen full of `E`, no row continuing another, and the
    /// cursor home, with the scroll region and origin mode left as they are (the engine
    /// resets both, as xterm does).
    fn decaln(&mut self) {
        let rows = self.rows();
        let region = self.marks.region;
        let origin = self.term.mode().contains(TermMode::ORIGIN);
        self.term.decaln();
        self.marks.region = (0, rows - 1);
        if region != self.marks.region {
            self.set_region(region);
        }
        if origin {
            self.term
                .set_private_mode(PrivateMode::Named(NamedPrivateMode::Origin));
        }
        self.term.grid.cursor.pos = pos(if origin { region.0 } else { 0 }, 0);
        self.term.grid.cursor.should_wrap = false;
        for row in 0..rows {
            self.set_continues(row, false);
        }
        self.set_wraps(rows - 1, false);
        self.take_care();
    }

    // ---- modes ---------------------------------------------------------------------------

    fn set_private_mode(&mut self, mode: PrivateMode) {
        if mode == PrivateMode::Unknown(45) {
            self.marks.reverse_wrap = true;
            return;
        }
        self.take_care();
        let alternate = self.alternate();
        if mode == PrivateMode::Named(NamedPrivateMode::SwapScreenAndSetRestoreCursor) {
            // `?1049h` saves the cursor, and autowrap with it.
            self.marks.saved_wrap[usize::from(alternate)] =
                self.term.mode().contains(TermMode::LINE_WRAP);
            if !alternate {
                self.drop_extra();
            }
        }
        self.term.set_private_mode(mode);
        self.region_follows_screen(alternate);
    }

    fn unset_private_mode(&mut self, mode: PrivateMode) {
        if mode == PrivateMode::Unknown(45) {
            self.marks.reverse_wrap = false;
            return;
        }
        self.take_care();
        let alternate = self.alternate();
        let swaps = PrivateMode::Named(NamedPrivateMode::SwapScreenAndSetRestoreCursor);
        if mode == swaps && alternate {
            self.drop_extra();
        }
        self.term.unset_private_mode(mode);
        self.region_follows_screen(alternate);
        if mode == PrivateMode::Named(NamedPrivateMode::SwapScreenAndSetRestoreCursor) {
            // `?1049l` restores the cursor in xterm.js whichever screen it finds, and autowrap
            // with it; the engine only on the way back from the alternate screen.
            if !alternate {
                self.term.restore_cursor_position();
            }
            self.restore_wrap();
        }
    }

    /// DECSTBM, kept here as the engine keeps it to itself.
    fn set_scrolling_region(&mut self, top: usize, bottom: Option<usize>) {
        self.take_care();
        let rows = self.term.screen_lines();
        let last = bottom.unwrap_or(rows);
        if top < last {
            let rows = rows as i32;
            self.marks.region = ((top as i32 - 1).min(rows), (last as i32).min(rows) - 1);
        }
        self.term.set_scrolling_region(top, bottom);
    }

    fn reset_state(&mut self) {
        self.term.reset_state();
        self.whole_region();
        self.marks.other_region = None;
        self.marks.reverse_wrap = false;
        self.marks.first = [false; 2];
        self.marks.saved_wrap = [true; 2];
        self.take_care();
        // The engine is on the primary screen again, whichever it was on.
        self.keep_extra();
    }

    // ---- everything else goes on as it came ------------------------------------------------
    //
    // Left to the trait's own empty bodies: the mouse pointer's shape, which the engine only
    // passes on to a window it does not have here, and Rio's glyph protocol, which xterm.js
    // does not know.

    #[inline]
    fn back_index(&mut self) {
        self.marks.run = false;
        self.term.back_index()
    }
    #[inline]
    fn forward_index(&mut self) {
        self.marks.run = false;
        self.term.forward_index()
    }
    #[inline]
    fn set_title(&mut self, a: Option<String>) {
        self.marks.run = false;
        self.term.set_title(a)
    }
    #[inline]
    fn set_current_directory(&mut self, a: Option<std::path::PathBuf>) {
        self.marks.run = false;
        self.term.set_current_directory(a)
    }
    #[inline]
    fn set_semantic_mark(&mut self, a: rio_vt::crosswords::semantic::SemanticMark) {
        self.marks.run = false;
        self.term.set_semantic_mark(a)
    }
    #[inline]
    fn set_cursor_style(&mut self, a: Option<CursorShape>, b: bool) {
        self.marks.run = false;
        self.term.set_cursor_style(a, b)
    }
    #[inline]
    fn set_cursor_shape(&mut self, a: CursorShape) {
        self.marks.run = false;
        self.term.set_cursor_shape(a)
    }
    #[inline]
    fn goto_col(&mut self, a: Column) {
        self.marks.run = false;
        self.term.goto_col(a);
        // CHA and HPA set the row too in xterm.js, to the one the cursor is on, and origin
        // mode counts that from the first row of the scroll region: the cursor goes down
        // by as many rows as are above the region, as far as the region's last.
        let (top, bottom) = self.marks.region;
        if top > 0 && self.term.mode().contains(TermMode::ORIGIN) {
            let row = self.term.grid.cursor.pos.row.0;
            self.term.grid.cursor.pos.row = Line((row + top).clamp(top, bottom));
        }
    }
    #[inline]
    fn move_down(&mut self, a: usize) {
        self.marks.run = false;
        self.term.move_down(a)
    }
    #[inline]
    fn identify_terminal(&mut self, a: Option<char>) {
        self.marks.run = false;
        self.term.identify_terminal(a)
    }
    #[inline]
    fn move_forward(&mut self, a: Column) {
        self.marks.run = false;
        self.term.move_forward(a)
    }
    #[inline]
    fn move_backward(&mut self, a: Column) {
        self.marks.run = false;
        self.term.move_backward(a)
    }
    #[inline]
    fn move_down_and_cr(&mut self, a: usize) {
        self.marks.run = false;
        self.term.move_down_and_cr(a)
    }
    #[inline]
    fn put_tab(&mut self, a: u16) {
        self.marks.run = false;
        // A cursor that waits to wrap is past the last column, with no tab stop ahead: it
        // goes on waiting. The engine would wrap it for the tab.
        if !self.term.grid.cursor.should_wrap {
            self.term.put_tab(a)
        }
    }
    #[inline]
    fn carriage_return(&mut self) {
        self.marks.run = false;
        self.term.carriage_return()
    }
    #[inline]
    fn bell(&mut self) {
        self.marks.run = false;
        self.term.bell()
    }
    #[inline]
    fn desktop_notification(&mut self, a: String, b: String) {
        self.marks.run = false;
        self.term.desktop_notification(a, b)
    }
    #[inline]
    fn substitute(&mut self) {
        self.marks.run = false;
        self.term.substitute()
    }
    #[inline]
    fn set_horizontal_tabstop(&mut self) {
        self.marks.run = false;
        self.term.set_horizontal_tabstop()
    }
    #[inline]
    fn move_backward_tabs(&mut self, a: u16) {
        self.marks.run = false;
        self.term.move_backward_tabs(a)
    }
    #[inline]
    fn move_forward_tabs(&mut self, a: u16) {
        self.marks.run = false;
        if !self.term.grid.cursor.should_wrap {
            self.term.move_forward_tabs(a)
        }
    }
    #[inline]
    fn set_protected_mode(&mut self, a: ProtectedMode) {
        self.marks.run = false;
        self.term.set_protected_mode(a)
    }
    #[inline]
    fn set_tabs(&mut self, a: u16) {
        self.marks.run = false;
        self.term.set_tabs(a)
    }
    #[inline]
    fn clear_tabs(&mut self, a: TabulationClearMode) {
        self.marks.run = false;
        self.term.clear_tabs(a)
    }
    #[inline]
    fn terminal_attribute(&mut self, a: Attr) {
        self.marks.run = false;
        self.term.terminal_attribute(a)
    }
    #[inline]
    fn set_mode(&mut self, a: Mode) {
        self.marks.run = false;
        self.term.set_mode(a)
    }
    #[inline]
    fn unset_mode(&mut self, a: Mode) {
        self.marks.run = false;
        self.term.unset_mode(a)
    }
    #[inline]
    fn report_mode(&mut self, a: Mode) {
        self.marks.run = false;
        self.term.report_mode(a)
    }
    #[inline]
    fn report_private_mode(&mut self, a: PrivateMode) {
        self.marks.run = false;
        self.term.report_private_mode(a)
    }
    #[inline]
    fn report_version(&mut self) {
        self.marks.run = false;
        self.term.report_version()
    }
    #[inline]
    fn left_right_margin_mode(&self) -> bool {
        self.term.left_right_margin_mode()
    }
    #[inline]
    fn set_left_and_right_margins(&mut self, a: usize, b: Option<usize>) {
        self.marks.run = false;
        self.term.set_left_and_right_margins(a, b)
    }
    #[inline]
    fn set_keypad_application_mode(&mut self) {
        self.marks.run = false;
        self.term.set_keypad_application_mode()
    }
    #[inline]
    fn unset_keypad_application_mode(&mut self) {
        self.marks.run = false;
        self.term.unset_keypad_application_mode()
    }
    #[inline]
    fn set_active_charset(&mut self, a: CharsetIndex) {
        self.marks.run = false;
        self.term.set_active_charset(a)
    }
    #[inline]
    fn configure_charset(&mut self, a: CharsetIndex, b: StandardCharset) {
        self.marks.run = false;
        self.term.configure_charset(a, b)
    }
    #[inline]
    fn set_color(&mut self, a: usize, b: ColorRgb) {
        self.marks.run = false;
        self.term.set_color(a, b)
    }
    #[inline]
    fn dynamic_color_sequence(&mut self, a: String, b: usize, c: &str) {
        self.marks.run = false;
        self.term.dynamic_color_sequence(a, b, c)
    }
    #[inline]
    fn reset_color(&mut self, a: usize) {
        self.marks.run = false;
        self.term.reset_color(a)
    }
    #[inline]
    fn clipboard_store(&mut self, a: u8, b: &[u8]) {
        self.marks.run = false;
        self.term.clipboard_store(a, b)
    }
    #[inline]
    fn clipboard_load(&mut self, a: u8, b: &str) {
        self.marks.run = false;
        self.term.clipboard_load(a, b)
    }
    #[inline]
    fn push_title(&mut self) {
        self.marks.run = false;
        self.term.push_title()
    }
    #[inline]
    fn pop_title(&mut self) {
        self.marks.run = false;
        self.term.pop_title()
    }
    #[inline]
    fn text_area_size_pixels(&mut self) {
        self.marks.run = false;
        self.term.text_area_size_pixels()
    }
    #[inline]
    fn cells_size_pixels(&mut self) {
        self.marks.run = false;
        self.term.cells_size_pixels()
    }
    #[inline]
    fn text_area_size_chars(&mut self) {
        self.marks.run = false;
        self.term.text_area_size_chars()
    }
    #[inline]
    fn graphics_attribute(&mut self, a: u16, b: u16) {
        self.marks.run = false;
        self.term.graphics_attribute(a, b)
    }
    #[inline]
    fn sixel_graphic_start(&mut self, a: &Params) {
        self.marks.run = false;
        self.term.sixel_graphic_start(a)
    }
    #[inline]
    fn is_sixel_graphic_active(&self) -> bool {
        self.term.is_sixel_graphic_active()
    }
    #[inline]
    fn sixel_graphic_put(&mut self, a: u8) -> Result<(), rio_vt::ansi::sixel::Error> {
        self.marks.run = false;
        self.term.sixel_graphic_put(a)
    }
    #[inline]
    fn sixel_graphic_reset(&mut self) {
        self.marks.run = false;
        self.term.sixel_graphic_reset()
    }
    #[inline]
    fn sixel_graphic_finish(&mut self) {
        self.marks.run = false;
        self.term.sixel_graphic_finish()
    }
    #[inline]
    fn insert_graphic(&mut self, a: GraphicData, b: Option<Vec<ColorRgb>>, c: Option<u8>) {
        self.marks.run = false;
        self.term.insert_graphic(a, b, c)
    }
    #[inline]
    fn store_graphic(&mut self, a: GraphicData) {
        self.marks.run = false;
        self.term.store_graphic(a)
    }
    #[inline]
    fn kitty_transmit_and_display(&mut self, a: GraphicData, b: rio_vt::ansi::kitty_graphics_protocol::PlacementRequest) {
        self.marks.run = false;
        self.term.kitty_transmit_and_display(a, b)
    }
    #[inline]
    fn place_graphic(&mut self, a: rio_vt::ansi::kitty_graphics_protocol::PlacementRequest) -> bool {
        self.marks.run = false;
        self.term.place_graphic(a)
    }
    #[inline]
    fn delete_graphics(&mut self, a: rio_vt::ansi::kitty_graphics_protocol::DeleteRequest) {
        self.marks.run = false;
        self.term.delete_graphics(a)
    }
    #[inline]
    fn set_hyperlink(&mut self, a: Option<Hyperlink>) {
        self.marks.run = false;
        self.term.set_hyperlink(a)
    }
    #[inline]
    fn set_progress_report(&mut self, a: rio_vt::event::ProgressReport) {
        self.marks.run = false;
        self.term.set_progress_report(a)
    }
    #[inline]
    fn set_program_status(&mut self, a: rio_vt::event::ProgramStatus) {
        self.marks.run = false;
        self.term.set_program_status(a)
    }
    #[inline]
    fn report_program_status_support(&mut self, a: &str) {
        self.marks.run = false;
        self.term.report_program_status_support(a)
    }
    #[inline]
    fn prompt_start(&mut self) {
        self.marks.run = false;
        self.term.prompt_start()
    }
    #[inline]
    fn command_start(&mut self) {
        self.marks.run = false;
        self.term.command_start()
    }
    #[inline]
    fn command_end(&mut self, a: Option<i32>) {
        self.marks.run = false;
        self.term.command_end(a)
    }
    #[inline]
    fn report_keyboard_mode(&mut self) {
        self.marks.run = false;
        self.term.report_keyboard_mode()
    }
    #[inline]
    fn push_keyboard_mode(&mut self, a: KeyboardModes) {
        self.marks.run = false;
        self.term.push_keyboard_mode(a)
    }
    #[inline]
    fn pop_keyboard_modes(&mut self, a: u16) {
        self.marks.run = false;
        self.term.pop_keyboard_modes(a)
    }
    #[inline]
    fn set_keyboard_mode(&mut self, a: KeyboardModes, b: KeyboardModesApplyBehavior) {
        self.marks.run = false;
        self.term.set_keyboard_mode(a, b)
    }
    #[inline]
    fn xtgettcap_response(&mut self, a: String) {
        self.marks.run = false;
        self.term.xtgettcap_response(a)
    }
    #[inline]
    fn set_modify_other_keys(&mut self, a: u8) {
        self.marks.run = false;
        self.term.set_modify_other_keys(a)
    }
    #[inline]
    fn kitty_graphics_response(&mut self, a: String) {
        self.marks.run = false;
        self.term.kitty_graphics_response(a)
    }
    #[inline]
    fn kitty_chunking_state_mut(&mut self) -> Option<&mut rio_vt::ansi::kitty_graphics_protocol::KittyGraphicsState> {
        self.marks.run = false;
        self.term.kitty_chunking_state_mut()
    }
    #[inline]
    fn apc_max_bytes(&self) -> usize {
        self.term.apc_max_bytes()
    }
    #[inline]
    fn apc(&mut self, a: &[u8], b: bool) {
        self.marks.run = false;
        self.term.apc(a, b)
    }
    #[inline]
    fn set_scp(&mut self, a: ScpCharPath, b: ScpUpdateMode) {
        self.marks.run = false;
        self.term.set_scp(a, b)
    }
}

impl Hooks<'_> {
    /// EL and DECSEL. Erasing a row from its first column ends the wrap into it; the wrap out
    /// of it stays whatever is erased. A cursor that waits to wrap is past the last column,
    /// with nothing to its right to erase.
    fn erase_in_line(
        &mut self,
        mode: LineClearMode,
        erase: impl FnOnce(&mut Crosswords<Listener>, LineClearMode),
    ) {
        let cursor = &self.term.grid.cursor;
        let (row, col, waiting) = (cursor.pos.row.0, cursor.pos.col.0, cursor.should_wrap);
        let ends = match mode {
            LineClearMode::Right if waiting => return,
            LineClearMode::Right => col == 0,
            LineClearMode::Left => false,
            LineClearMode::All => true,
        };
        let here = self.wraps(row);
        erase(self.term, mode);
        self.set_wraps(row, here);
        if ends {
            self.set_continues(row, false);
        }
    }

    fn columns_moved(&mut self) {
        let row = self.term.grid.cursor.pos.row.0;
        let (top, bottom) = self.marks.region;
        if row < top || row > bottom {
            return;
        }
        for row in top..=bottom {
            self.set_continues(row, false);
        }
    }

    /// Before ED: whether the first row of the screen continues the scrollback's last line,
    /// which ED 3 takes away, and where the cursor is.
    fn before_clear(&self, mode: Cleared) -> (bool, i32, usize, bool) {
        let cursor = &self.term.grid.cursor;
        let (row, col) = (cursor.pos.row.0, cursor.pos.col.0);
        let flag = match mode {
            Cleared::Saved => self.continues(0),
            _ => self.wraps(row),
        };
        (flag, row, col, cursor.should_wrap)
    }

    /// After ED. Rows erased whole continue nothing, and neither does the cursor's row where
    /// it is erased from its first column.
    fn after_clear(
        &mut self,
        mode: Cleared,
        (flag, row, col, waiting): (bool, i32, usize, bool),
    ) {
        let rows = self.rows();
        match mode {
            Cleared::Below => {
                for below in row + 1..rows {
                    self.set_continues(below, false);
                }
                self.set_wraps(rows - 1, false);
                if col == 0 && !waiting {
                    self.set_continues(row, false);
                }
            }
            Cleared::Above => {
                for above in 0..=row {
                    self.set_continues(above, false);
                }
                // The row below goes on continuing this one. Where the erasing reaches the
                // last column xterm.js means to end that, and ends the wrap into the line
                // that many lines from the top of the buffer instead, scrollback included.
                self.set_wraps(row, flag);
                if col + 1 >= self.term.columns() {
                    let line = row + 1 - self.term.history_size() as i32;
                    if line < self.rows() {
                        self.set_continues(line, false);
                    }
                }
            }
            Cleared::Saved => {
                if self.term.history_size() == 0 {
                    self.marks.first[usize::from(self.alternate())] = flag;
                }
            }
            Cleared::All => {}
        }
    }
}
