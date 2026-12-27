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
use rio_vt::ansi::mode::{Mode, NamedMode, NamedPrivateMode, PrivateMode};
use rio_vt::ansi::{
    ClearMode, CursorShape, KeyboardModes, KeyboardModesApplyBehavior, LineClearMode,
    ProtectedMode, TabulationClearMode,
};
use rio_vt::config::colors::ColorRgb;
use rio_vt::crosswords::attr::Attr;
use rio_vt::crosswords::pos::{CharsetIndex, Column, Line, StandardCharset};
use rio_vt::crosswords::square::{CellFlags, ContentTag, Hyperlink, Square, Wide};
use rio_vt::crosswords::{Crosswords, Mode as TermMode};
use rio_vt::performer::handler::{Handler, ScpCharPath, ScpUpdateMode};
use rio_vt::performer::parser::Params;

use super::charsets::{Set, Sets};
use super::hidden::{self, Cell, Hidden, Whole};
use super::images::{Pictures, Rows, text_marks};
use super::width::{self, widths};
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
    /// A run of characters is under way: one was printed and nothing else was done since.
    /// xterm.js looks after the halves of wide characters where a run starts and where it
    /// ends, not in between. That shows only where the cursor does not move on with what is
    /// printed, in the last column without autowrap, and only there is this looked at: the
    /// emulator says where the runs end while autowrap may be off (`Core::end_run`).
    pub run: bool,
    /// The character printed last was a wide one that had no room without autowrap and was
    /// left out: REP and a joining character still go by its width.
    pub dropped: bool,
    /// The character sets, which are kept here and not in the engine (see `charsets`), and
    /// what DECSC saved of them on each screen.
    pub sets: Sets,
    pub saved_sets: [Sets; 2],
    /// The set text goes through, where that is not ASCII. Writing takes care while it is.
    pub mapped: Option<Set>,
    /// SO and SI change nothing about how text is printed: G0 and G1 are both ASCII.
    pub shifts_plain: bool,
    /// The tab stops of each screen. xterm.js keeps them for each of its two buffers, where
    /// the engine has one row of stops for both. A stop can be one column past the row's
    /// end, set while the cursor waited to wrap there, and the stops past the end of a row
    /// that got narrower are kept for when it is wider again.
    pub tabs: [Vec<bool>; 2],
    /// `?1049h` saved the cursor: on the alternate screen or the primary one, and on which
    /// line of that screen's buffer. The emulator takes it from here.
    pub saved_line: Option<(bool, i64)>,
    /// Whether the cursor was saved on each screen. Until it is, DECRC leaves the character
    /// sets as they are in xterm.js, where the engine makes them the first ones again.
    pub saved: [bool; 2],
    /// A character without a width was printed while the cursor waited to wrap: it took the
    /// cursor one column further past the end of the row (1), where it says it is.
    pub beyond: u16,
    /// Where the cursor of each screen was saved past the last column: xterm.js's `savedX`,
    /// which a wider screen has a column for. The engine keeps the last column and that a
    /// wrap was pending.
    pub saved_past: [Option<usize>; 2],
    /// DECSTR reset the keyboard protocol of the screen that shows; the other screen's is
    /// reset when it comes back.
    pub keyboard_reset: bool,
    /// ICH left the right half of a wide character on the screen without its left half:
    /// writing looks out for it until it is gone.
    pub orphans: bool,
    /// How wide the character printed last was, kept through a resize: REP and a joining
    /// character go by it in xterm.js (`precedingJoinState`), where the engine looks at the
    /// cell before the cursor, which a resize may have made another one. Gone with the next
    /// character that is printed.
    pub last_width: Option<u8>,
    /// xterm.js's `CircularList._startIndex` of the primary screen's buffer: where in its
    /// ring the first line is. Every line that leaves the top moves it on, and a new height
    /// or scrollback starts it at nought. A rewrap that puts in more rows than the buffer
    /// holds writes the surplus to places counted from it (`resize::smaller`).
    pub start: u64,
    /// The lines that had left the top when `start` was last brought up to date.
    pub start_at: u64,
    /// How many lines xterm.js's buffer of the alternate screen may hold
    /// (`lines.maxLength`): the most rows the screen had since that buffer was last cleared,
    /// since a shorter screen takes nothing from it while the buffer is empty. Rows it holds
    /// beyond the screen's are a scrollback of the alternate screen.
    pub alt_max: usize,
    /// What is right of the alternate screen's rows since it got narrower (see `hidden`).
    pub hidden: Option<Box<Hidden>>,
}

impl Marks {
    pub fn new(cols: usize, rows: usize, scrollback: usize) -> Self {
        Self {
            careful: scrollback == 0,
            reverse_wrap: false,
            region: (0, rows as i32 - 1),
            other_region: None,
            first: [false; 2],
            scrollback,
            saved_wrap: [true; 2],
            run: false,
            dropped: false,
            sets: Sets::default(),
            saved_sets: [Sets::default(); 2],
            mapped: None,
            shifts_plain: true,
            saved: [false; 2],
            saved_line: None,
            tabs: [default_tabs(cols), default_tabs(cols)],
            beyond: 0,
            saved_past: [None; 2],
            keyboard_reset: false,
            orphans: false,
            last_width: None,
            start: 0,
            start_at: 0,
            alt_max: rows,
            hidden: None,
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
    /// The pictures, which follow the rows they are on (see `images`).
    pub pictures: &'a mut Pictures,
}

/// The terminal for a write of plain text (see `Core::process_plain`): what [`Hooks`] does with
/// text and the controls of one byte while nothing is in the way of them, without asking each
/// time whether something is. That is most of what a terminal is sent in bulk.
pub(super) struct Plain<'a> {
    pub term: &'a mut Crosswords<Listener>,
    pub marks: &'a mut Marks,
}

impl Handler for Plain<'_> {
    #[inline]
    fn input_ascii_str(&mut self, text: &str) {
        self.term.input_ascii_str(text);
    }
    #[inline]
    fn carriage_return(&mut self) {
        self.term.carriage_return()
    }
    #[inline]
    fn linefeed(&mut self) {
        self.term.linefeed()
    }
    fn backspace(&mut self) {
        self.term.backspace()
    }
    fn put_tab(&mut self, count: u16) {
        // As [`Hooks::put_tab`].
        if !self.term.grid.cursor.should_wrap {
            self.term.put_tab(count)
        }
    }
    fn bell(&mut self) {
        self.term.bell()
    }
    fn substitute(&mut self) {
        self.term.substitute()
    }
    fn set_active_charset(&mut self, index: CharsetIndex) {
        // Both are ASCII while text goes this way (see `Marks::shifts_plain`).
        self.marks.sets.shift(index as usize);
    }
}

impl Marks {
    /// A set was designated or shifted in: what text goes through from now on.
    pub fn charsets_changed(&mut self) {
        self.mapped = self.sets.active();
        self.shifts_plain = self.sets.plain();
        if self.mapped.is_some() {
            self.careful = true;
        }
    }
}

/// A tab stop every eight columns, as a screen starts out.
fn default_tabs(cols: usize) -> Vec<bool> {
    (0..cols).map(|col| col % 8 == 0).collect()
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
        // Only where the mark changes: a row that is reached for to be written counts as
        // written up to there, and one written up to its last cell keeps its full width in
        // the scrollback.
        if self.wraps(row) == on {
            return;
        }
        let last = self.term.columns() - 1;
        self.term.grid[pos(row, last)].set_wrapline(on);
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
            self.marks.alt_max.saturating_sub(self.term.screen_lines())
        } else {
            self.marks.scrollback
        }
    }

    /// Bring `Marks::start` up to date with the lines that left the top of the primary
    /// screen's buffer since. xterm.js counts round its ring where a line is pushed onto a
    /// full buffer, and straight on where one is put in above the last row (a scroll region
    /// that ends before it), so this is called before the region changes.
    pub fn sync_start(&mut self) {
        if self.alternate() {
            return;
        }
        let limit = self.marks.scrollback;
        let now = self.term.lines_evicted() + u64::from(self.term.history_size() > limit);
        let left = now.saturating_sub(self.marks.start_at);
        self.marks.start_at = now;
        if left == 0 {
            return;
        }
        let rows = self.term.screen_lines();
        self.marks.start += left;
        if self.marks.region.1 + 1 == rows as i32 {
            self.marks.start %= (limit + rows) as u64;
        }
    }

    /// The whole line a row of the screen starts, where more of it is kept than the screen
    /// shows (see `hidden`), and the number the row carries.
    fn whole(&self, row: i32) -> Option<(u32, Whole)> {
        self.marks.hidden.as_ref()?.whole(&self.term.grid, row)
    }

    /// Write a whole line back. Whether the row goes on in the next one is not the cells' to
    /// say.
    fn store_whole(&mut self, row: i32, number: u32, whole: Whole) {
        let wraps = self.wraps(row);
        if let Some(hidden) = &mut self.marks.hidden {
            hidden.store(&mut self.term.grid, row, number, whole);
        }
        self.set_wraps(row, wraps);
        // Half a wide character may be at the edge of the screen now.
        self.marks.orphans = true;
        self.marks.careful = true;
        self.term.mark_line_damaged(Line(row));
    }

    /// An empty cell as an erase leaves it, for a whole line.
    fn fill(&mut self) -> Cell {
        Cell::plain(self.blank())
    }

    /// What an erase does right of the screen: it is done to the whole line, of which only
    /// what is out of sight is kept. The row itself is the engine's to erase.
    fn shadow(&mut self, row: i32, change: impl FnOnce(&mut Whole, &Cell)) {
        let Some((number, mut whole)) = self.whole(row) else {
            return;
        };
        let fill = self.fill();
        change(&mut whole, &fill);
        let cols = self.term.columns();
        if let Some(hidden) = &mut self.marks.hidden {
            hidden.set_rest(number, whole.cells.split_off(cols));
        }
    }

    /// The numbers the rows of the screen carry, before something that erases rows where they
    /// are: the engine may make such a row anew, and xterm.js's line is still the same one.
    fn numbers(&self) -> Vec<Option<u32>> {
        if self.marks.hidden.is_none() {
            return Vec::new();
        }
        (0..self.rows())
            .map(|row| hidden::number(&self.term.grid, Line(row)))
            .collect()
    }

    fn carry_again(&mut self, numbers: &[Option<u32>]) {
        for (row, number) in numbers.iter().enumerate() {
            let line = Line(row as i32);
            if let Some(number) = number
                && hidden::number(&self.term.grid, line).is_none()
            {
                hidden::carry(&mut self.term.grid, line, *number);
            }
        }
    }

    /// Before a character is printed in insert mode: the cells it shifts off the row it comes
    /// to, where that row's line goes on right of the screen, and the number of the row.
    fn before_shift(&self, width: usize) -> Option<(u32, Vec<Cell>)> {
        let cols = self.term.columns();
        let cursor = &self.term.grid.cursor;
        let (row, x) = (
            cursor.pos.row.0,
            cursor.pos.col.0 + usize::from(cursor.should_wrap),
        );
        let landing = if x + width <= cols {
            row
        } else if !self.term.mode().contains(TermMode::LINE_WRAP) {
            if width == 2 {
                return None;
            }
            row
        } else if row == self.marks.region.1 {
            // A new row.
            return None;
        } else {
            (row + 1).min(self.rows() - 1)
        };
        let grid = &self.term.grid;
        let number = hidden::number(grid, Line(landing))?;
        let source = grid.row(Line(landing));
        let cells = (cols - width..cols)
            .map(|col| Cell::take(grid, source.cells()[col], source.marks().get(col)))
            .collect();
        Some((number, cells))
    }

    /// After that character was printed: the cells it shifted out are the first ones right
    /// of the screen, and what they shifted past the end of the line is gone.
    fn after_shift(&mut self, number: u32, cells: Vec<Cell>) {
        let fill = self.fill();
        if let Some(hidden) = &mut self.marks.hidden {
            hidden.shift_in(number, cells, &fill);
        }
    }

    /// ED 0 with a cursor that waits to wrap is done as one from the first column of the row
    /// below, which is no row that xterm.js erases in part: it is erased to the end of its
    /// line.
    pub fn shadow_row_below(&mut self) {
        if self.marks.hidden.is_some() {
            let row = self.term.grid.cursor.pos.row.0;
            self.shadow(row, |whole, fill| whole.fill(fill, false));
        }
    }

    /// What ED does right of the screen: the rows it erases whole are erased to the end of
    /// their lines, and the cursor's row as EL erases it.
    fn shadow_display(&mut self, cleared: Cleared, selective: bool) {
        let (rows, cols) = (self.rows(), self.term.columns());
        let cursor = &self.term.grid.cursor;
        let (row, x) = (
            cursor.pos.row.0,
            cursor.pos.col.0 + usize::from(cursor.should_wrap),
        );
        let whole_rows = match cleared {
            Cleared::Below => row + 1..rows,
            Cleared::Above => 0..row,
            Cleared::All => 0..rows,
            Cleared::Saved => 0..0,
        };
        for row in whole_rows {
            self.shadow(row, |whole, fill| whole.fill(fill, selective));
        }
        match cleared {
            Cleared::Below => {
                self.shadow(row, |whole, fill| whole.replace(x, cols, fill, selective))
            }
            Cleared::Above => {
                self.shadow(row, |whole, fill| whole.replace(0, x + 1, fill, selective))
            }
            Cleared::All | Cleared::Saved => {}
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
            self.marks.orphans = (0..rows)
                .any(|row| (0..cols).any(|col| self.orphan(row, col) || self.widow(row, col)));
        }
        if !self.term.grid.cursor.should_wrap {
            self.marks.beyond = 0;
        }
        self.marks.careful = self.marks.orphans
            || self.marks.last_width.is_some()
            || self.marks.beyond > 0
            || self.marks.mapped.is_some()
            || self.marks.region != (0, rows - 1)
            || self.term.mode().contains(TermMode::INSERT)
            || !self.term.mode().contains(TermMode::LINE_WRAP)
            || (row..rows).any(|row| self.wraps(row));
        if !self.marks.careful {
            self.marks.dropped = false;
        }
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
    /// `cells` is how many cells all of it takes.
    fn print_piece(
        &mut self,
        width: usize,
        cells: usize,
        print: impl FnOnce(&mut Crosswords<Listener>),
    ) {
        self.marks.beyond = 0;
        self.marks.dropped = false;
        self.marks.last_width = None;
        if self.marks.orphans {
            self.mend_before(width, cells);
        }
        self.marks.run = true;
        let shifted = if self.marks.hidden.is_some() && self.term.mode().contains(TermMode::INSERT)
        {
            self.before_shift(width)
        } else {
            None
        };
        self.print_piece_marked(width, print);
        if let Some((number, cells)) = shifted {
            self.after_shift(number, cells);
        }
    }

    /// Before a print while half a wide character may be about (see [`Marks::orphans`]).
    /// xterm.js takes a wide character away whose left half is right before the cursor when
    /// a run of characters starts; the engine does that for one whose right half it writes
    /// over, and not for one whose right half is gone already. In a run under way the cell
    /// before the cursor is what the run wrote, except in the last column without autowrap.
    /// And where the engine writes over a half that is alone, it would take the cell beside
    /// it for the other half and empty that.
    #[cold]
    fn mend_before(&mut self, width: usize, cells: usize) {
        let cols = self.term.columns();
        let mode = self.term.mode();
        let wrapping = mode.contains(TermMode::LINE_WRAP);
        let cursor = &self.term.grid.cursor;
        let (row, col, waiting) = (cursor.pos.row.0, cursor.pos.col.0, cursor.should_wrap);
        let x = col + usize::from(waiting);
        if x > 0 && (wrapping || !self.marks.run) && self.widow(row, x - 1) {
            let wraps = self.wraps(row);
            let blank = self.blank();
            self.term.grid[pos(row, x - 1)] = blank;
            self.set_wraps(row, wraps);
        }
        if mode.contains(TermMode::INSERT) {
            // What is at the cursor moves along and is not written over.
            return;
        }
        let (_, bottom) = self.marks.region;
        let wraps = wrapping && (waiting || col + width > cols);
        let (row, col) = if !wraps {
            (row, col.min(cols.saturating_sub(width)))
        } else if row == bottom {
            // A new row.
            return;
        } else if row + 1 >= self.rows() {
            (row, 0)
        } else {
            (row + 1, 0)
        };
        for col in col..(col + cells).min(cols) {
            if self.orphan(row, col) || self.widow(row, col) {
                self.term.grid[pos(row, col)].set_wide(Wide::Narrow);
            }
        }
    }

    fn print_piece_marked(&mut self, width: usize, print: impl FnOnce(&mut Crosswords<Listener>)) {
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
            // last column leaves the left half where the cursor waited to wrap: xterm.js mends
            // the wide character the cursor is on, and it was past the row's end.
            let last = cols - 1;
            let left = (cursor.should_wrap
                && width == 1
                && col == last
                && last > 0
                && self.term.grid[pos(row, last)].wide() == Wide::Spacer)
                .then(|| self.term.grid[pos(row, last - 1)]);
            let insert = self.term.mode().contains(TermMode::INSERT);
            // xterm.js empties the left half of a wide character before it inserts after
            // it, whether the right half is still there or not.
            let half = insert && col > 0 && self.term.grid[pos(row, col - 1)].wide() == Wide::Wide;
            print(self.term);
            match left {
                Some(left) if !insert => {
                    self.term.grid[pos(row, last - 1)] = left;
                    // Half a wide character, with another character where its right half was.
                    self.marks.orphans = true;
                }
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
            if self.term.mode().contains(TermMode::INSERT) {
                self.mend_edge(row);
            }
            self.set_wraps(row, false);
            self.set_continues(row, true);
        } else {
            let next = self.wraps(row + 1);
            print(self.term);
            if self.term.mode().contains(TermMode::INSERT) {
                // The row it wrapped to is the one it shifted.
                self.mend_edge(row + 1);
            }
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
            self.print_piece(1, piece.len(), |term| term.input_ascii_str(piece));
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
        if c < width::FIRST && !self.marks.careful {
            return self.term.input(c);
        }
        let (engine, width) = widths(c);
        if width == 0 {
            // One that comes this far has a character before it to join: a lone one is taken
            // out of what the engine is given, and comes as `unjoined`.
            return self.attach(c);
        }
        if width == engine {
            self.print_sized(c, width);
        } else {
            self.print_as(c, width);
        }
    }

    /// Print a character that takes one cell or two. `false` when it was left out.
    fn print_sized(&mut self, c: char, width: usize) -> bool {
        let wrapping = self.term.mode().contains(TermMode::LINE_WRAP);
        let cursor = &self.term.grid.cursor;
        if width == 2
            && !wrapping
            && (cursor.should_wrap || cursor.pos.col.0 + 2 > self.term.columns())
        {
            return self.leave_out();
        }
        let cursor = &self.term.grid.cursor;
        let (row, cols) = (cursor.pos.row.0, self.term.columns());
        let left_over =
            width == 2 && !cursor.should_wrap && cursor.pos.col.0 + 2 > cols && wrapping;
        if left_over && self.term.mode().contains(TermMode::INSERT) {
            // The engine shifts the row for an inserted character before it finds that the
            // character does not fit, and then writes over what is on the next row. So the
            // wrap is prepared here, and the engine finds a cursor that waits for it.
            let wraps = self.wraps(row);
            let mut blank = self.blank();
            blank.set_wide(Wide::LeadingSpacer);
            self.term.grid[pos(row, cols - 1)] = blank;
            self.set_wraps(row, wraps);
            self.term.grid.cursor.should_wrap = true;
        }
        if left_over && cols >= 2 && self.term.grid[pos(row, cols - 2)].wide() == Wide::Wide {
            // A run of characters starts here (in one under way the cell before the cursor
            // is no wide character's left half), and xterm.js takes the wide character away
            // that is right before the cursor.
            let blank = self.blank();
            self.term.grid[pos(row, cols - 2)] = blank;
        }
        if self.marks.careful {
            self.print_piece(width, width, |term| term.input(c));
        } else {
            self.term.input(c);
        }
        if width != 2 {
            return true;
        }
        let cursor = &self.term.grid.cursor;
        let (now, col, waiting) = (cursor.pos.row.0, cursor.pos.col.0, cursor.should_wrap);
        if left_over {
            let stayed = now == row && row + 1 == self.rows() && row > self.marks.region.1;
            let above = if stayed { now } else { now - 1 };
            if above >= -(self.term.history_size() as i32) {
                let square = &mut self.term.grid[pos(above, cols - 1)];
                square.set_c('\0');
                square.set_wide(if stayed {
                    Wide::Narrow
                } else {
                    Wide::LeadingSpacer
                });
            }
        }
        let half = if waiting { col } else { col.saturating_sub(1) };
        let square = &mut self.term.grid[pos(now, half)];
        if square.wide() == Wide::Spacer && square.c() == ' ' {
            square.set_c('\0');
        }
        true
    }

    /// Without autowrap a wide character that has no room at the end of the row is not
    /// printed: xterm.js puts the cursor on the last column for it, where it no longer waits
    /// to wrap. It is a print all the same: where it starts a run of characters, a wide
    /// character whose left half is right before the cursor goes, and the right half of one
    /// under the cursor is an empty cell when the run ends, which is done here at once: what
    /// the run goes on to write there is written over it.
    #[cold]
    fn leave_out(&mut self) -> bool {
        let last = self.term.columns() - 1;
        let starts = !self.marks.run;
        let cursor = &mut self.term.grid.cursor;
        let row = cursor.pos.row.0;
        let waited = std::mem::take(&mut cursor.should_wrap);
        cursor.pos.col = Column(last);
        let wraps = self.wraps(row);
        let blank = self.blank();
        let before = if waited {
            Some(last)
        } else {
            last.checked_sub(1)
        };
        if let Some(before) = before
            && starts
            && self.term.grid[pos(row, before)].wide() == Wide::Wide
        {
            self.term.grid[pos(row, before)] = blank;
        }
        let under = self.term.grid[pos(row, last)];
        if under.wide() == Wide::Spacer && !has_content(under) {
            self.term.grid[pos(row, last)] = blank;
            // Its left half may be there still.
            self.marks.orphans = true;
        }
        self.set_wraps(row, wraps);
        self.term.mark_line_damaged(Line(row));
        self.marks.dropped = true;
        self.marks.beyond = 0;
        self.marks.run = true;
        false
    }

    /// Print a character to which xterm.js gives another width than the engine: as one of
    /// that width, which it then takes the place of in its cell.
    #[cold]
    fn print_as(&mut self, c: char, width: usize) {
        let stand_in = if width == 2 { WIDE } else { 'x' };
        if !self.print_sized(stand_in, width) {
            return;
        }
        let cursor = &self.term.grid.cursor;
        let (row, end) = (
            cursor.pos.row.0,
            cursor.pos.col.0 + usize::from(cursor.should_wrap),
        );
        if let Some(col) = end.checked_sub(width) {
            self.term.grid[pos(row, col)].set_c(c);
        }
    }

    /// Join a character without a width to the one before the cursor, as the engine does it
    /// for most. It leaves variation selectors out unless an emoji is before them; xterm.js
    /// with its Unicode 11 tables keeps them in the cell whatever it holds, and so they and
    /// the characters only xterm.js has no width for are joined here.
    fn attach(&mut self, c: char) {
        /// As many as the engine lets one cell hold.
        const MOST: usize = 64;
        if let Some(width) = self.marks.last_width {
            return self.attach_displaced(c, usize::from(width));
        }
        self.marks.run = true;
        let dropped = self.marks.dropped;
        let cursor = &self.term.grid.cursor;
        let row = cursor.pos.row;
        let mut col = cursor.pos.col.0;
        if !cursor.should_wrap {
            col = col.saturating_sub(1);
        }
        let mut line = self.term.grid.row_mut(row);
        let before = line[Column(col)];
        if before.wide() == Wide::Spacer || (dropped && super::lone_mark(before)) {
            col = col.saturating_sub(1);
        }
        let cell = line[Column(col)];
        if cell.content_tag() != ContentTag::Codepoint {
            return;
        }
        if dropped {
            // After a wide character that was left out (see `leave_out`) xterm.js joins to
            // the cell before the cursor all the same, whatever it holds, and makes that cell
            // as wide as the character that is not there: two columns, with no right half.
            if has_content(cell) {
                let fresh = !cell.has_grapheme();
                let marks = line.marks();
                if fresh || marks.get(col).len() < MOST {
                    marks.push(col, c, fresh);
                    line[Column(col)].insert_cell_flag(CellFlags::GRAPHEME);
                }
            } else {
                line[Column(col)].set_c(c);
            }
            line[Column(col)].set_wide(Wide::Wide);
            self.marks.orphans = true;
            self.marks.careful = true;
            self.term.damage_line(row.0.max(0) as usize);
            return;
        }
        let fresh = !cell.has_grapheme();
        let marks = line.marks();
        if !fresh && marks.get(col).len() >= MOST {
            return;
        }
        marks.push(col, c, fresh);
        line[Column(col)].insert_cell_flag(CellFlags::GRAPHEME);
        self.term.damage_line(row.0.max(0) as usize);
    }

    /// Print a character without a width that has none before it to join: xterm.js gives it
    /// a cell of its own, which shows nothing and is read as that character, and moves the
    /// cursor on by one. Nothing is shifted for it in insert mode. Past the last column there
    /// is no cell to write, and the cursor still goes one further; from there the next one
    /// wraps like any character.
    pub fn unjoined(&mut self, c: char) {
        if self.term.grid.cursor.should_wrap && self.marks.beyond == 0 {
            self.marks.beyond = 1;
            self.marks.careful = true;
            if self.marks.hidden.is_some() {
                // A line that goes on right of the screen has a cell there.
                self.term.grid.sync_template_style();
                let template = self.term.grid.cursor.template;
                let mut own = Square::default();
                own.set_style_id(template.style_id());
                own.set_cell_flags(template.cell_flags());
                own.set_c(c);
                let own = Cell::take(&self.term.grid, own, &[]);
                let (row, cols) = (self.term.grid.cursor.pos.row.0, self.term.columns());
                self.shadow(row, |whole, _| {
                    if let Some(first) = whole.cells.get_mut(cols) {
                        *first = own;
                    }
                });
            }
            return;
        }
        let insert = Mode::Named(NamedMode::Insert);
        let inserting = self.term.mode().contains(TermMode::INSERT);
        if inserting {
            self.term.unset_mode(insert);
        }
        self.print_piece(1, 1, |term| term.input('x'));
        if inserting {
            self.term.set_mode(insert);
        }
        let cursor = &self.term.grid.cursor;
        let (row, end) = (
            cursor.pos.row.0,
            cursor.pos.col.0 + usize::from(cursor.should_wrap),
        );
        if let Some(col) = end.checked_sub(1) {
            self.term.grid[pos(row, col)].set_c(c);
        }
    }

    /// How wide the character printed last was: what a resize kept of it, or else what the
    /// cell before the cursor says.
    pub fn printed_width(&self) -> usize {
        if let Some(width) = self.marks.last_width {
            return usize::from(width);
        }
        let cursor = &self.term.grid.cursor;
        let end = cursor.pos.col.0 + usize::from(cursor.should_wrap);
        let line = self.term.grid.row(cursor.pos.row);
        let half = |col: usize| line.cells().get(col).map(|square| square.wide());
        if self.marks.dropped
            || (end >= 2
                && half(end - 1) == Some(Wide::Spacer)
                && half(end - 2) == Some(Wide::Wide))
        {
            2
        } else {
            1
        }
    }

    /// Join a character without a width after a resize, which may have taken the cursor away
    /// from the character printed last. xterm.js joins to the cell before the cursor all the
    /// same (`InputHandler.print`), whatever that is now: where a run of characters starts,
    /// a wide character whose left half is right before the cursor goes first; a cell with
    /// nothing in it takes the character as its own; the cell is as wide afterwards as the
    /// character printed last; and the right half of a wide character under the cursor is an
    /// empty cell when the run ends.
    #[cold]
    fn attach_displaced(&mut self, c: char, width: usize) {
        /// As many as the engine lets one cell hold.
        const MOST: usize = 64;
        let cols = self.term.columns();
        let cursor = &self.term.grid.cursor;
        let (row, x) = (
            cursor.pos.row.0,
            cursor.pos.col.0 + usize::from(cursor.should_wrap),
        );
        let starts = !std::mem::replace(&mut self.marks.run, true);
        let wraps = self.wraps(row);
        let blank = self.blank();
        if starts && x > 0 && self.term.grid[pos(row, x - 1)].wide() == Wide::Wide {
            self.term.grid[pos(row, x - 1)] = blank;
        }
        let target = x.checked_sub(1).and_then(|before| {
            let back = if super::cell_width(self.term.grid[pos(row, before)]) == 0 {
                2
            } else {
                1
            };
            x.checked_sub(back)
        });
        if let Some(col) = target {
            let cell = self.term.grid[pos(row, col)];
            if has_content(cell) {
                let fresh = !cell.has_grapheme();
                let mut line = self.term.grid.row_mut(Line(row));
                let marks = line.marks();
                if fresh || marks.get(col).len() < MOST {
                    marks.push(col, c, fresh);
                }
            } else {
                // A cell that holds a color and no character has no room for one: it is
                // written anew with a pen of that color.
                let style = self.term.grid.style_of(&cell);
                let cursor = &mut self.term.grid.cursor;
                let pen = (cursor.pending_style, cursor.style_dirty, cursor.template);
                cursor.pending_style = style;
                cursor.style_dirty = true;
                self.term.grid.sync_template_style();
                let mut own = Square::default();
                own.set_style_id(self.term.grid.cursor.template.style_id());
                own.set_c(c);
                let cursor = &mut self.term.grid.cursor;
                (cursor.pending_style, cursor.style_dirty, cursor.template) = pen;
                let mut line = self.term.grid.row_mut(Line(row));
                line.marks().remove(col);
                line[Column(col)] = own;
                line.or_has_styles(true);
            }
            // The mark says that the cell is none a character without a width has to itself:
            // those have no width, and this one has.
            let square = &mut self.term.grid[pos(row, col)];
            square.insert_cell_flag(CellFlags::GRAPHEME);
            square.set_wide(if width == 2 { Wide::Wide } else { Wide::Narrow });
        }
        if x < cols {
            let under = self.term.grid[pos(row, x)];
            if under.wide() == Wide::Spacer && !has_content(under) {
                self.term.grid[pos(row, x)] = blank;
            }
        }
        self.set_wraps(row, wraps);
        // Half a wide character may be left where the cell's width changed.
        self.marks.orphans = true;
        self.marks.careful = true;
        self.term.mark_line_damaged(Line(row));
    }

    /// REP: print again what is in the cell before the cursor, `count` times, as xterm.js
    /// does: the cell is the one as many columns back as the character printed last is wide.
    pub fn repeat(&mut self, count: usize) {
        // All of it is one run of characters, which starts here.
        self.marks.run = false;
        let cursor = &self.term.grid.cursor;
        let (row, col) = (cursor.pos.row, cursor.pos.col.0);
        let end = col + usize::from(cursor.should_wrap);
        let width = self.printed_width();
        let line = self.term.grid.row(row);
        let Some(square) = end
            .checked_sub(width)
            .and_then(|col| line.cells().get(col).map(|square| (col, *square)))
        else {
            return;
        };
        let (col, square) = square;
        if !has_content(square) {
            return;
        }
        let mut text = String::from(square.c());
        if square.has_grapheme() {
            text.extend(text_marks(line.marks().get(col)));
        }
        if text.is_ascii() {
            // Long runs of one character, in pieces the engine prints at once.
            let piece = text.repeat(count.min(1024));
            let mut left = count;
            while left > 0 {
                let now = left.min(1024);
                self.input_ascii_str(&piece[..now]);
                left -= now;
            }
        } else {
            for _ in 0..count {
                // Through the character set again, as xterm.js prints them again.
                text.chars().for_each(|c| self.input(c));
            }
        }
    }

    /// After cells were shifted to the right: the left half of a wide character at the end of
    /// the row is no character, and the cell is empty as in xterm.js. A right half that
    /// came there alone stays what it is, a cell without a width.
    fn mend_edge(&mut self, row: i32) {
        let last = self.term.columns() - 1;
        if self.term.grid[pos(row, last)].wide() == Wide::Wide {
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

    /// Whether a cell is the left half of a wide character with no right half after it: it
    /// still counts for two columns in xterm.js.
    fn widow(&self, row: i32, col: usize) -> bool {
        self.term.grid[pos(row, col)].wide() == Wide::Wide
            && (col + 1 >= self.term.columns()
                || self.term.grid[pos(row, col + 1)].wide() != Wide::Spacer)
    }

    /// A run of text with no character in it, which is one of soft hyphens only: xterm.js
    /// prints none of them and still does what it does where a run starts and where it ends.
    /// A wide character whose left half is right before the cursor goes, and the right half
    /// of one under the cursor is an empty cell.
    pub fn touch(&mut self) {
        let cols = self.term.columns();
        let cursor = &self.term.grid.cursor;
        let (row, x) = (
            cursor.pos.row.0,
            cursor.pos.col.0 + usize::from(cursor.should_wrap),
        );
        let wraps = self.wraps(row);
        let blank = self.blank();
        if x > 0 && self.term.grid[pos(row, x - 1)].wide() == Wide::Wide {
            self.term.grid[pos(row, x - 1)] = blank;
        }
        if x < cols {
            let under = self.term.grid[pos(row, x)];
            if under.wide() == Wide::Spacer && !has_content(under) {
                self.term.grid[pos(row, x)] = blank;
            }
        }
        self.set_wraps(row, wraps);
        self.term.mark_line_damaged(Line(row));
    }

    /// VPR, which the engine stops at the last row of the scroll region as it does CUD:
    /// xterm.js moves the cursor down by rows of the screen whatever the region is, and in
    /// origin mode takes the row it comes to as counted from the region's first.
    pub fn rows_down(&mut self, count: usize) {
        let mut row = self.term.grid.cursor.pos.row.0;
        if self.term.mode().contains(TermMode::ORIGIN) {
            let (top, bottom) = self.marks.region;
            row = row.clamp(top, bottom);
        }
        let count = count.min(usize::from(u16::MAX)) as i32;
        Handler::goto_line(self, Line(row.max(0) + count));
    }

    /// Give the engine the tab stops of the screen that shows.
    fn apply_tabs(&mut self) {
        let cols = self.term.columns();
        let screen = usize::from(self.alternate());
        let cursor = (self.term.grid.cursor.pos, self.term.grid.cursor.should_wrap);
        self.term.clear_tabs(TabulationClearMode::All);
        for col in 0..cols.min(self.marks.tabs[screen].len()) {
            if self.marks.tabs[screen][col] {
                self.term.grid.cursor.pos.col = Column(col);
                self.term.set_horizontal_tabstop();
            }
        }
        (self.term.grid.cursor.pos, self.term.grid.cursor.should_wrap) = cursor;
    }

    /// After a resize, as xterm.js sets its tab stops up again: on both screens a stop
    /// every eight columns from the last one there is to the end of the row, which brings
    /// stops back that a program cleared. The last one is the one at the new width, or else
    /// the nearest before it, or else the first column.
    pub fn tabs_resized(&mut self) {
        let cols = self.term.columns();
        for tabs in &mut self.marks.tabs {
            let stop = |col: usize| tabs.get(col).copied().unwrap_or(false);
            let mut col = if stop(cols) {
                cols
            } else {
                (0..cols).rev().find(|col| stop(*col)).unwrap_or(0)
            };
            if tabs.len() < cols {
                tabs.resize(cols, false);
            }
            while col < cols {
                tabs[col] = true;
                col += 8;
            }
        }
        self.apply_tabs();
    }

    /// The column xterm.js has the cursor in: one past the last while it waits to wrap.
    fn x(&self) -> usize {
        let cursor = &self.term.grid.cursor;
        cursor.pos.col.0 + usize::from(cursor.should_wrap)
    }

    /// After a move of the cursor that says where to go from where it is, or to which
    /// column: xterm.js sets the row with it, to the one the cursor comes to, and origin
    /// mode counts that from the first row of the scroll region as it does for CUP. So the
    /// cursor goes down by as many rows as are above the region, as far as the region's
    /// last.
    #[inline]
    fn origin_shift(&mut self) {
        let (top, bottom) = self.marks.region;
        if top > 0 && self.term.mode().contains(TermMode::ORIGIN) {
            let row = self.term.grid.cursor.pos.row.0;
            self.term.grid.cursor.pos.row = Line((row + top).clamp(top, bottom));
        }
    }

    /// What DECRC brings back that the engine does not keep with the cursor: the character
    /// sets and autowrap.
    fn restore_saved(&mut self) {
        let saved = self.marks.saved_sets[usize::from(self.alternate())];
        self.marks.sets.restore(&saved);
        self.marks.charsets_changed();
        self.restore_wrap();
    }

    /// `ESC ( A` and the like, for the sets and places the engine has no call for.
    pub fn designate_charset(&mut self, slot: u8, set: u8) {
        if let Some(set) = Set::named(set) {
            self.marks.sets.designate(usize::from(slot), set);
            self.marks.charsets_changed();
        }
    }

    /// LS2 and its kin.
    pub fn shift_charset(&mut self, level: u8) {
        self.marks.sets.shift(usize::from(level));
        self.marks.charsets_changed();
    }

    /// `ESC % @` and `ESC % G`: G0 is shifted in and is ASCII.
    pub fn default_charset(&mut self) {
        self.marks.sets.shift(0);
        self.marks.sets.designate(0, Set::Us);
        self.marks.charsets_changed();
    }

    /// xterm.js's `x` where the cursor waits past the last column.
    fn past(&self) -> Option<usize> {
        let cursor = &self.term.grid.cursor;
        cursor
            .should_wrap
            .then(|| cursor.pos.col.0 + 1 + usize::from(self.marks.beyond))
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
    }

    /// Each screen has its own scroll region in xterm.js, the alternate one the whole screen
    /// whenever it is entered; the engine has one for both. Called after the screens changed
    /// places.
    pub fn region_follows_screen(&mut self, was_alternate: bool) {
        let alternate = self.alternate();
        if alternate == was_alternate {
            return;
        }
        if std::mem::take(&mut self.marks.keyboard_reset) {
            self.reset_keyboard();
        }
        self.take_care();
        // The alternate screen's lines are new ones when it is entered, and gone when left.
        self.marks.hidden = None;
        let rows = self.rows();
        let whole = (0, rows - 1);
        let region = if alternate {
            self.marks.first[1] = false;
            self.marks.other_region = Some(self.marks.region);
            // Nothing is above a screen that starts out anew.
            self.term.grid.update_history(0);
            whole
        } else {
            // The alternate screen starts out anew whenever it is left.
            self.marks.tabs[1] = default_tabs(self.term.columns());
            self.marks.alt_max = self.term.screen_lines();
            // Nothing left the primary screen's buffer meanwhile.
            let limit = self.marks.scrollback;
            self.marks.start_at =
                self.term.lines_evicted() + u64::from(self.term.history_size() > limit);
            self.marks.other_region.take().unwrap_or(whole)
        };
        self.apply_tabs();
        // The screen that was left has no extra line while it is out of reach.
        self.keep_extra();
        if region != self.marks.region {
            self.set_region(region);
        }
        self.screens_changed();
    }

    /// Set the engine's scroll region and leave the cursor where it is.
    pub fn set_region(&mut self, (top, bottom): (i32, i32)) {
        let cursor = (self.term.grid.cursor.pos, self.term.grid.cursor.should_wrap);
        self.term
            .set_scrolling_region(top as usize + 1, Some(bottom as usize + 1));
        self.marks.region = (top, bottom);
        (self.term.grid.cursor.pos, self.term.grid.cursor.should_wrap) = cursor;
    }
}

impl Hooks<'_> {
    /// [`Handler::input_ascii_str`] where something may be in the way of the text.
    #[inline(never)]
    fn input_ascii_str_with_care(&mut self, text: &str) {
        if let Some(set) = self.marks.mapped {
            // One by one: a set stands in for a few characters, in the few places that have
            // text go through one.
            return text.chars().for_each(|c| self.print_char(set.map(c)));
        }
        // Half a wide character anywhere on the row is in the way too.
        if self.marks.orphans || self.marks.last_width.is_some() || !self.clear_of_marks(text.len())
        {
            return self.print_ascii_with_care(text);
        }
        // The character printed last is one of these now.
        self.marks.dropped = false;
        self.term.input_ascii_str(text);
    }

    /// [`Handler::linefeed`] where the rows have marks to keep.
    #[inline(never)]
    fn linefeed_with_care(&mut self) {
        let row = self.term.grid.cursor.pos.row.0;
        // A cursor one further than past the last column (see `Marks::beyond`) comes back by
        // one as any that waits to wrap does, and so still waits.
        let beyond =
            std::mem::take(&mut self.marks.beyond) > 0 && self.term.grid.cursor.should_wrap;
        self.scrolling_index(|term| term.linefeed());
        if beyond {
            self.term.grid.cursor.should_wrap = true;
        }
        if self.term.grid.cursor.pos.row.0 == row + 1 {
            self.set_wraps(row, false);
        }
    }
}

impl Handler for Hooks<'_> {
    // ---- text ----------------------------------------------------------------------------

    #[inline]
    fn input(&mut self, c: char) {
        let c = match self.marks.mapped {
            Some(set) => set.map(c),
            None => c,
        };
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
        // Kept apart, so that text with nothing in its way goes straight to the engine.
        if self.marks.careful {
            return self.input_ascii_str_with_care(text);
        }
        self.term.input_ascii_str(text);
    }

    #[inline]
    fn input_codepoints(&mut self, codepoints: &[u32]) {
        if self.marks.mapped.is_some() {
            for &codepoint in codepoints {
                self.input(char::from_u32(codepoint).unwrap_or('\u{FFFD}'));
            }
            return;
        }
        // No character takes more than two cells. Wide ones go one by one unless all of
        // them fit on the row with room to spare.
        let wide = codepoints.iter().any(|codepoint| *codepoint >= WIDE as u32);
        let unusual = codepoints
            .iter()
            .any(|codepoint| width::unusual(*codepoint));
        let clear = !self.marks.orphans
            && self.marks.last_width.is_none()
            && self.clear_of_marks(codepoints.len() * 2);
        if unusual || (!clear && (wide || self.marks.careful)) {
            for &codepoint in codepoints {
                self.print_char(char::from_u32(codepoint).unwrap_or('\u{FFFD}'));
            }
            return;
        }
        if self.marks.careful {
            self.marks.dropped = false;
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
        self.origin_shift();
    }

    #[inline]
    fn move_up_and_cr(&mut self, rows: usize) {
        self.take_care();
        self.term.move_up_and_cr(rows);
        self.origin_shift();
    }

    fn save_cursor_position(&mut self) {
        let screen = usize::from(self.alternate());
        self.marks.saved_wrap[screen] = self.term.mode().contains(TermMode::LINE_WRAP);
        self.marks.saved_sets[screen] = self.marks.sets;
        self.marks.saved[screen] = true;
        self.marks.saved_past[screen] = self.past();
        self.term.save_cursor_position();
    }

    fn restore_cursor_position(&mut self) {
        self.take_care();
        self.term.restore_cursor_position();
        self.restore_saved();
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

    /// CPR. A cursor that waits to wrap is past the last column in xterm.js and says so, and
    /// further past it after characters without a width.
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
                let col = col + 1 + usize::from(self.marks.beyond);
                outbox
                    .replies
                    .extend_from_slice(format!("\x1b[{row};{col}R").as_bytes());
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
        self.linefeed_with_care();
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
        // A cursor that waits to wrap comes back onto the last column for it, also where the
        // region scrolls instead (the engine leaves it waiting there).
        self.term.grid.cursor.should_wrap = false;
        let (top, _) = self.marks.region;
        if self.term.grid.cursor.pos.row.0 != top {
            return self.term.reverse_index();
        }
        let seams = self.before_rows_arrive(top);
        self.term.reverse_index();
        self.after_rows_arrived(top, 1, seams);
    }

    fn scroll_up(&mut self, rows: usize) {
        let (top, bottom) = self.marks.region;
        let seams = self.before_rows_leave(top, rows);
        let pictures = self.rows_move();
        self.term.scroll_up(rows);
        let gone = Rows::Deleted {
            at: top,
            count: rows,
            last: bottom,
        };
        self.rows_moved(pictures, gone);
        // A row that left the first row of the screen is above it still, in the scrollback
        // or as the engine's extra line, and has the mark of the row that follows it.
        self.set_continues(top, seams.into);
        self.after_rows_scrolled(top, rows.min(self.rows() as usize) as i32, seams.below);
    }

    fn scroll_down(&mut self, rows: usize) {
        self.take_care();
        let (top, bottom) = self.marks.region;
        let seams = self.before_rows_arrive(top);
        let pictures = self.rows_move();
        self.term.scroll_down(rows);
        let came = Rows::Inserted {
            at: top,
            count: rows,
            last: bottom,
        };
        self.rows_moved(pictures, came);
        self.after_rows_arrived(top, rows, seams);
    }

    /// IL. A cursor that waits to wrap comes back onto the last column for it in xterm.js,
    /// also outside the scroll region, where nothing else happens.
    fn insert_blank_lines(&mut self, rows: usize) {
        self.take_care();
        self.term.grid.cursor.should_wrap = false;
        let row = self.term.grid.cursor.pos.row.0;
        let (top, bottom) = self.marks.region;
        if row < top || row > bottom {
            return self.term.insert_blank_lines(rows);
        }
        let seams = self.before_rows_arrive(row);
        let pictures = self.rows_move();
        self.term.insert_blank_lines(rows);
        let came = Rows::Inserted {
            at: row,
            count: rows,
            last: bottom,
        };
        self.rows_moved(pictures, came);
        self.after_rows_arrived(row, rows, seams);
    }

    /// DL, as IL.
    fn delete_lines(&mut self, rows: usize) {
        self.take_care();
        self.term.grid.cursor.should_wrap = false;
        let row = self.term.grid.cursor.pos.row.0;
        let (top, bottom) = self.marks.region;
        if row < top || row > bottom {
            return self.term.delete_lines(rows);
        }
        let seams = self.before_rows_leave(row, rows);
        let pictures = self.rows_move();
        self.term.delete_lines(rows);
        let gone = Rows::Deleted {
            at: row,
            count: rows,
            last: bottom,
        };
        self.rows_moved(pictures, gone);
        self.after_rows_left(row, rows, seams);
    }

    // ---- cells that move or go -----------------------------------------------------------

    /// ICH. The cells shifted out of the row take no wrap mark with them, and the right half
    /// of a wide character the cursor was on moves along as an empty cell without a width.
    fn insert_blank(&mut self, count: usize) {
        let cursor = &self.term.grid.cursor;
        let (row, col) = (cursor.pos.row.0, cursor.pos.col.0);
        if let Some((number, mut whole)) = self.whole(row) {
            // A line that goes on right of the screen takes the cells there.
            self.term.grid.cursor.should_wrap = false;
            self.marks.beyond = 0;
            let fill = self.fill();
            whole.insert(col, count, &fill);
            return self.store_whole(row, number, whole);
        }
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
        let (row, col) = (
            self.term.grid.cursor.pos.row.0,
            self.term.grid.cursor.pos.col.0,
        );
        if self.marks.hidden.is_some() {
            self.shadow(row, |whole, fill| {
                whole.replace(col, col + count.0, fill, false)
            });
        }
        let here = self.wraps(row);
        self.term.erase_chars(count);
        self.set_wraps(row, here);
    }

    /// DCH. The row's last cell is a new one and marks what the old one did.
    fn delete_chars(&mut self, count: usize) {
        let row = self.term.grid.cursor.pos.row.0;
        if let Some((number, mut whole)) = self.whole(row) {
            // What is right of the screen comes into it.
            self.term.grid.cursor.should_wrap = false;
            self.marks.beyond = 0;
            let fill = self.fill();
            whole.delete(self.term.grid.cursor.pos.col.0, count, &fill);
            return self.store_whole(row, number, whole);
        }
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

    /// DECIC and DECDC, at the cursor's column on every row of the scroll region.
    fn insert_columns(&mut self, count: usize) {
        self.shift_columns(self.shift_column(), count, false);
    }

    fn delete_columns(&mut self, count: usize) {
        self.shift_columns(self.shift_column(), count, true);
    }

    /// EL. Erasing a row from its first column ends the wrap into it. A cursor that waits to
    /// wrap is past the last column, with nothing to its right to erase.
    fn clear_line(&mut self, mode: LineClearMode) {
        self.erase_in_line(mode, false, |term, mode| term.clear_line(mode));
    }

    fn selective_clear_line(&mut self, mode: LineClearMode) {
        self.erase_in_line(mode, true, |term, mode| term.selective_clear_line(mode));
    }

    fn clear_screen(&mut self, mode: ClearMode) {
        self.erase_in_display(mode, false, |term, mode| term.clear_screen(mode));
    }

    fn selective_clear_screen(&mut self, mode: ClearMode) {
        self.erase_in_display(mode, true, |term, mode| term.selective_clear_screen(mode));
    }

    /// DECALN as xterm.js does it: the cursor home, and from its row down every row full of
    /// `E` and continuing nothing. In origin mode home is the first row of the scroll
    /// region, and the rows above it stay as they are while the buffer has room left. The `E`s are written with the pen,
    /// its colours and attributes, and protected where it protects; the scroll region and
    /// origin mode are left alone (the engine resets both, as xterm does, and writes plain
    /// `E`s on every row).
    fn decaln(&mut self) {
        let rows = self.rows();
        let cols = self.term.columns();
        let first = if self.term.mode().contains(TermMode::ORIGIN) {
            self.marks.region.0
        } else {
            0
        };
        self.term.grid.sync_template_style();
        let template = self.term.grid.cursor.template;
        let mut cell = Square::default();
        cell.set_style_id(template.style_id());
        cell.set_cell_flags(template.cell_flags());
        cell.set_c('E');
        let whole_cell = Cell::take(&self.term.grid, cell, &[]);
        // xterm.js fills as many lines as the screen has rows, from that row on, and looks
        // the ones past the last row up in its ring of lines: in a buffer with no room left
        // those are its first lines again, the oldest of the scrollback.
        let limit = self.limit();
        let above = self.term.history_size().min(limit);
        let again = (first as usize).saturating_sub(limit - above) as i32;
        if again > 0 && above > 0 {
            self.term.grid.raw.decompress_all();
        }
        let top = -(above as i32);
        // The line after those keeps what it is, a continuation or none: the engine has that
        // mark in the last cell of the row before it.
        let after = (again > 0 && top + again != first).then(|| self.wraps(top + again - 1));
        for row in (first..rows).chain(top..top + again) {
            for col in 0..cols {
                self.term.grid[pos(row, col)] = cell;
            }
            // The engine is told of the pen's style in these cells.
            self.term.grid.row_mut(Line(row)).or_has_styles(true);
            if row > -(self.term.history_size() as i32) {
                self.set_wraps(row - 1, false);
            } else {
                self.marks.first[usize::from(self.alternate())] = false;
            }
            if self.marks.hidden.is_some() {
                self.shadow(row, |whole, _| whole.fill(&whole_cell, false));
            }
        }
        if let Some(on) = after {
            self.set_wraps(top + again - 1, on);
        }
        self.term.grid.cursor.pos = pos(first, 0);
        self.term.grid.cursor.should_wrap = false;
        self.term.mark_fully_damaged();
        self.take_care();
    }

    // ---- modes ---------------------------------------------------------------------------

    fn set_private_mode(&mut self, mode: PrivateMode) {
        if mode == PrivateMode::Unknown(45) {
            self.marks.reverse_wrap = true;
            return;
        }
        if mode == PrivateMode::Named(NamedPrivateMode::ColumnMode) {
            // DECCOLM, which xterm.js has only for a host that lets programs size the
            // window, and Muxus does not.
            return;
        }
        if mode == PrivateMode::Unknown(2) {
            // DECANM, of which xterm.js has this much: the four sets are ASCII.
            for slot in 0..4 {
                self.marks.sets.designate(slot, Set::Us);
            }
            self.marks.charsets_changed();
            return;
        }
        self.take_care();
        self.sync_start();
        let alternate = self.alternate();
        if mode == PrivateMode::Named(NamedPrivateMode::SwapScreenAndSetRestoreCursor) {
            // `?1049h` saves the cursor, and with it autowrap and which character set is
            // shifted in.
            let screen = usize::from(alternate);
            self.marks.saved_wrap[screen] = self.term.mode().contains(TermMode::LINE_WRAP);
            self.marks.saved_sets[screen] = self.marks.sets;
            self.marks.saved[screen] = true;
            self.marks.saved_past[screen] = self.past();
            let row = i64::from(self.term.grid.cursor.pos.row.0);
            let history = self.term.history_size().min(self.limit()) as i64;
            if alternate {
                // The engine saves the cursor only when it changes screens.
                self.term.save_cursor_position();
                self.marks.saved_line = Some((true, history + row));
            } else {
                self.marks.saved_line = Some((false, history + row));
                self.pictures_hide();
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
        if mode == PrivateMode::Named(NamedPrivateMode::ColumnMode) {
            return;
        }
        self.take_care();
        let alternate = self.alternate();
        let swaps = PrivateMode::Named(NamedPrivateMode::SwapScreenAndSetRestoreCursor);
        if mode == swaps && alternate {
            self.drop_extra();
        }
        // The cursor comes back as the primary screen saved it.
        self.term.unset_private_mode(mode);
        self.region_follows_screen(alternate);
        if mode == swaps {
            // `?1049l` restores the cursor in xterm.js whichever screen it finds, and autowrap
            // with it; the engine only on the way back from the alternate screen.
            if !alternate {
                self.term.restore_cursor_position();
            }
            self.restore_saved();
        }
    }

    /// DECSTBM, kept here as the engine keeps it to itself.
    fn set_scrolling_region(&mut self, top: usize, bottom: Option<usize>) {
        // xterm.js takes a last row past the screen for the screen's last, and then does
        // nothing unless the region has two rows.
        let rows = self.term.screen_lines();
        let last = bottom
            .filter(|last| (1..=rows).contains(last))
            .unwrap_or(rows);
        if top >= last {
            return;
        }
        self.take_care();
        self.region_changes();
        self.sync_start();
        self.marks.region = (top as i32 - 1, last as i32 - 1);
        self.term.set_scrolling_region(top, Some(last));
    }

    fn reset_state(&mut self) {
        self.term.reset_state();
        self.whole_region();
        // xterm.js makes its buffers anew.
        self.marks.start = 0;
        self.marks.start_at = self.term.lines_evicted();
        self.marks.alt_max = self.term.screen_lines();
        self.marks.last_width = None;
        self.marks.hidden = None;
        self.marks.other_region = None;
        self.marks.reverse_wrap = false;
        self.marks.first = [false; 2];
        self.marks.saved_wrap = [true; 2];
        self.marks.sets = Sets::default();
        self.marks.saved_sets = [Sets::default(); 2];
        self.marks.charsets_changed();
        self.marks.saved = [false; 2];
        self.marks.saved_past = [None; 2];
        self.marks.saved_line = None;
        let cols = self.term.columns();
        self.marks.tabs = [default_tabs(cols), default_tabs(cols)];
        self.apply_tabs();
        self.marks.run = false;
        self.marks.keyboard_reset = false;
        self.marks.dropped = false;
        self.marks.beyond = 0;
        self.take_care();
        // The engine is on the primary screen again, whichever it was on.
        self.keep_extra();
        self.reset_pictures();
    }

    // ---- everything else goes on as it came ------------------------------------------------
    //
    // Left to the trait's own empty bodies: the mouse pointer's shape, which the engine only
    // passes on to a window it does not have here, and Rio's glyph protocol, which xterm.js
    // does not know.

    #[inline]
    fn back_index(&mut self) {
        self.term.back_index()
    }
    #[inline]
    fn forward_index(&mut self) {
        self.term.forward_index()
    }
    #[inline]
    fn set_title(&mut self, a: Option<String>) {
        self.term.set_title(a)
    }
    #[inline]
    fn set_current_directory(&mut self, a: Option<std::path::PathBuf>) {
        self.term.set_current_directory(a)
    }
    #[inline]
    fn set_semantic_mark(&mut self, a: rio_vt::crosswords::semantic::SemanticMark) {
        self.term.set_semantic_mark(a)
    }
    #[inline]
    fn set_cursor_style(&mut self, a: Option<CursorShape>, b: bool) {
        self.term.set_cursor_style(a, b)
    }
    #[inline]
    fn set_cursor_shape(&mut self, a: CursorShape) {
        self.term.set_cursor_shape(a)
    }
    #[inline]
    fn goto_col(&mut self, a: Column) {
        self.term.goto_col(a);
        self.origin_shift();
    }
    #[inline]
    fn move_down(&mut self, a: usize) {
        self.term.move_down(a);
        self.origin_shift();
    }
    #[inline]
    fn identify_terminal(&mut self, a: Option<char>) {
        self.term.identify_terminal(a)
    }
    #[inline]
    fn move_forward(&mut self, a: Column) {
        self.term.move_forward(a);
        self.origin_shift();
    }
    #[inline]
    fn move_backward(&mut self, a: Column) {
        self.term.move_backward(a);
        self.origin_shift();
    }
    #[inline]
    fn move_down_and_cr(&mut self, a: usize) {
        self.term.move_down_and_cr(a);
        self.origin_shift();
    }
    #[inline]
    fn put_tab(&mut self, a: u16) {
        // A cursor that waits to wrap is past the last column, with no tab stop ahead: it
        // goes on waiting. The engine would wrap it for the tab.
        if !self.term.grid.cursor.should_wrap {
            self.term.put_tab(a)
        }
    }
    #[inline]
    fn carriage_return(&mut self) {
        self.term.carriage_return()
    }
    #[inline]
    fn bell(&mut self) {
        self.term.bell()
    }
    #[inline]
    fn desktop_notification(&mut self, a: String, b: String) {
        self.term.desktop_notification(a, b)
    }
    #[inline]
    fn substitute(&mut self) {
        self.term.substitute()
    }
    /// HTS. A cursor that waits to wrap is one past the last column, and the stop is set
    /// there, where no tab finds it; the engine would set it on the last column.
    fn set_horizontal_tabstop(&mut self) {
        let x = self.x();
        let tabs =
            &mut self.marks.tabs[usize::from(self.term.mode().contains(TermMode::ALT_SCREEN))];
        if tabs.len() <= x {
            tabs.resize(x + 1, false);
        }
        tabs[x] = true;
        if !self.term.grid.cursor.should_wrap {
            self.term.set_horizontal_tabstop()
        }
    }
    #[inline]
    fn move_backward_tabs(&mut self, a: u16) {
        self.term.move_backward_tabs(a)
    }
    #[inline]
    fn move_forward_tabs(&mut self, a: u16) {
        if !self.term.grid.cursor.should_wrap {
            self.term.move_forward_tabs(a)
        }
    }
    #[inline]
    fn set_protected_mode(&mut self, a: ProtectedMode) {
        self.term.set_protected_mode(a)
    }
    /// DECST8C, which xterm.js does not have.
    fn set_tabs(&mut self, _interval: u16) {}
    /// TBC, as HTS: the stop under a cursor that waits to wrap is the one past the last
    /// column.
    fn clear_tabs(&mut self, mode: TabulationClearMode) {
        let x = self.x();
        let waiting = self.term.grid.cursor.should_wrap;
        let tabs =
            &mut self.marks.tabs[usize::from(self.term.mode().contains(TermMode::ALT_SCREEN))];
        match mode {
            TabulationClearMode::Current => {
                if let Some(stop) = tabs.get_mut(x) {
                    *stop = false;
                }
                if !waiting {
                    self.term.clear_tabs(mode);
                }
            }
            TabulationClearMode::All => {
                tabs.clear();
                self.term.clear_tabs(mode);
            }
        }
    }
    /// SGR. xterm.js keeps the protection of DECSCA with the pen's colours, and SGR 0 takes
    /// it away with them.
    #[inline]
    fn terminal_attribute(&mut self, a: Attr) {
        if matches!(a, Attr::Reset) {
            self.term.grid.cursor.template.set_protected(false);
        }
        self.term.terminal_attribute(a)
    }
    #[inline]
    fn set_mode(&mut self, a: Mode) {
        if a == Mode::Named(NamedMode::Insert) {
            // What is printed shifts the row from here on.
            self.take_care();
        }
        self.term.set_mode(a)
    }
    #[inline]
    fn unset_mode(&mut self, a: Mode) {
        self.term.unset_mode(a)
    }
    #[inline]
    fn report_mode(&mut self, a: Mode) {
        self.term.report_mode(a)
    }
    #[inline]
    fn report_private_mode(&mut self, a: PrivateMode) {
        self.term.report_private_mode(a)
    }
    #[inline]
    fn report_version(&mut self) {
        self.term.report_version()
    }
    #[inline]
    fn left_right_margin_mode(&self) -> bool {
        self.term.left_right_margin_mode()
    }
    #[inline]
    fn set_left_and_right_margins(&mut self, a: usize, b: Option<usize>) {
        self.term.set_left_and_right_margins(a, b)
    }
    #[inline]
    fn set_keypad_application_mode(&mut self) {
        self.term.set_keypad_application_mode()
    }
    #[inline]
    fn unset_keypad_application_mode(&mut self) {
        self.term.unset_keypad_application_mode()
    }
    #[inline]
    fn set_active_charset(&mut self, a: CharsetIndex) {
        self.marks.sets.shift(a as usize);
        self.marks.charsets_changed();
    }
    #[inline]
    fn configure_charset(&mut self, a: CharsetIndex, b: StandardCharset) {
        let set = match b {
            StandardCharset::Ascii => Set::Us,
            StandardCharset::SpecialCharacterAndLineDrawing => Set::Special,
        };
        self.marks.sets.designate(a as usize, set);
        self.marks.charsets_changed();
    }
    #[inline]
    fn set_color(&mut self, a: usize, b: ColorRgb) {
        self.term.set_color(a, b)
    }
    #[inline]
    fn dynamic_color_sequence(&mut self, a: String, b: usize, c: &str) {
        self.term.dynamic_color_sequence(a, b, c)
    }
    #[inline]
    fn reset_color(&mut self, a: usize) {
        self.term.reset_color(a)
    }
    #[inline]
    fn clipboard_store(&mut self, a: u8, b: &[u8]) {
        self.term.clipboard_store(a, b)
    }
    #[inline]
    fn clipboard_load(&mut self, a: u8, b: &str) {
        self.term.clipboard_load(a, b)
    }
    #[inline]
    fn push_title(&mut self) {
        self.term.push_title()
    }
    #[inline]
    fn pop_title(&mut self) {
        self.term.pop_title()
    }
    #[inline]
    fn text_area_size_pixels(&mut self) {
        self.term.text_area_size_pixels()
    }
    #[inline]
    fn cells_size_pixels(&mut self) {
        self.term.cells_size_pixels()
    }
    #[inline]
    fn text_area_size_chars(&mut self) {
        self.term.text_area_size_chars()
    }
    #[inline]
    fn graphics_attribute(&mut self, a: u16, b: u16) {
        self.term.graphics_attribute(a, b)
    }
    #[inline]
    fn sixel_graphic_start(&mut self, a: &Params) {
        self.term.sixel_graphic_start(a)
    }
    #[inline]
    fn is_sixel_graphic_active(&self) -> bool {
        self.term.is_sixel_graphic_active()
    }
    #[inline]
    fn sixel_graphic_put(&mut self, a: u8) -> Result<(), rio_vt::ansi::sixel::Error> {
        self.term.sixel_graphic_put(a)
    }
    #[inline]
    fn sixel_graphic_reset(&mut self) {
        self.term.sixel_graphic_reset()
    }
    #[inline]
    fn sixel_graphic_finish(&mut self) {
        self.term.sixel_graphic_finish()
    }
    #[inline]
    fn insert_graphic(&mut self, a: GraphicData, b: Option<Vec<ColorRgb>>, c: Option<u8>) {
        self.term.insert_graphic(a, b, c)
    }
    #[inline]
    fn store_graphic(&mut self, a: GraphicData) {
        self.term.store_graphic(a)
    }
    #[inline]
    fn kitty_transmit_and_display(
        &mut self,
        a: GraphicData,
        b: rio_vt::ansi::kitty_graphics_protocol::PlacementRequest,
    ) {
        self.term.kitty_transmit_and_display(a, b)
    }
    #[inline]
    fn place_graphic(
        &mut self,
        a: rio_vt::ansi::kitty_graphics_protocol::PlacementRequest,
    ) -> bool {
        self.term.place_graphic(a)
    }
    #[inline]
    fn delete_graphics(&mut self, a: rio_vt::ansi::kitty_graphics_protocol::DeleteRequest) {
        self.term.delete_graphics(a)
    }
    #[inline]
    fn set_hyperlink(&mut self, a: Option<Hyperlink>) {
        self.term.set_hyperlink(a)
    }
    #[inline]
    fn set_progress_report(&mut self, a: rio_vt::event::ProgressReport) {
        self.term.set_progress_report(a)
    }
    #[inline]
    fn set_program_status(&mut self, a: rio_vt::event::ProgramStatus) {
        self.term.set_program_status(a)
    }
    #[inline]
    fn report_program_status_support(&mut self, a: &str) {
        self.term.report_program_status_support(a)
    }
    #[inline]
    fn prompt_start(&mut self) {
        self.term.prompt_start()
    }
    #[inline]
    fn command_start(&mut self) {
        self.term.command_start()
    }
    #[inline]
    fn command_end(&mut self, a: Option<i32>) {
        self.term.command_end(a)
    }
    #[inline]
    fn report_keyboard_mode(&mut self) {
        self.term.report_keyboard_mode()
    }
    #[inline]
    fn push_keyboard_mode(&mut self, a: KeyboardModes) {
        self.term.push_keyboard_mode(a)
    }
    #[inline]
    fn pop_keyboard_modes(&mut self, a: u16) {
        self.term.pop_keyboard_modes(a)
    }
    #[inline]
    fn set_keyboard_mode(&mut self, a: KeyboardModes, b: KeyboardModesApplyBehavior) {
        self.term.set_keyboard_mode(a, b)
    }
    #[inline]
    fn xtgettcap_response(&mut self, a: String) {
        self.term.xtgettcap_response(a)
    }
    #[inline]
    fn set_modify_other_keys(&mut self, a: u8) {
        self.term.set_modify_other_keys(a)
    }
    #[inline]
    fn kitty_graphics_response(&mut self, a: String) {
        self.term.kitty_graphics_response(a)
    }
    #[inline]
    fn kitty_chunking_state_mut(
        &mut self,
    ) -> Option<&mut rio_vt::ansi::kitty_graphics_protocol::KittyGraphicsState> {
        self.term.kitty_chunking_state_mut()
    }
    #[inline]
    fn apc_max_bytes(&self) -> usize {
        self.term.apc_max_bytes()
    }
    #[inline]
    fn apc(&mut self, a: &[u8], b: bool) {
        self.term.apc(a, b)
    }
    #[inline]
    fn set_scp(&mut self, a: ScpCharPath, b: ScpUpdateMode) {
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
        selective: bool,
        erase: impl FnOnce(&mut Crosswords<Listener>, LineClearMode),
    ) {
        self.marks.beyond = 0;
        let cursor = &self.term.grid.cursor;
        let (row, col, waiting) = (cursor.pos.row.0, cursor.pos.col.0, cursor.should_wrap);
        let ends = match mode {
            LineClearMode::Right if waiting => return,
            LineClearMode::Right => col == 0,
            LineClearMode::Left => false,
            LineClearMode::All => true,
        };
        let numbers = self.numbers();
        if self.marks.hidden.is_some() {
            let cols = self.term.columns();
            let (start, end) = match mode {
                LineClearMode::Right => (col, cols),
                LineClearMode::Left => (0, col + usize::from(waiting) + 1),
                LineClearMode::All => (0, cols),
            };
            self.shadow(row, |whole, fill| {
                whole.replace(start, end, fill, selective)
            });
        }
        let here = self.wraps(row);
        erase(self.term, mode);
        self.carry_again(&numbers);
        self.set_wraps(row, here);
        if ends {
            self.set_continues(row, false);
        }
    }

    /// The column the cursor is on where cells are shifted: one that waits to wrap is past the
    /// last column, and xterm.js counts on from the first where the line ends there.
    fn shift_column(&self) -> usize {
        let cursor = &self.term.grid.cursor;
        if cursor.should_wrap {
            cursor.pos.col.0 + 1 + usize::from(self.marks.beyond)
        } else {
            cursor.pos.col.0
        }
    }

    /// SL and SR (from the first column), DECIC and DECDC (from the cursor's): cells deleted
    /// or inserted at one column on every row of the scroll region. The engine does this
    /// between left and right margins only, and has no SL or SR. As in xterm.js nothing
    /// happens while the cursor is outside the region, no row of the region continues the one
    /// above afterwards, and the cursor stays as it is.
    pub fn shift_columns(&mut self, at: usize, count: usize, delete: bool) {
        let row = self.term.grid.cursor.pos.row.0;
        let (top, bottom) = self.marks.region;
        if row < top || row > bottom {
            return;
        }
        let cols = self.term.columns();
        let blank = self.blank();
        for row in top..=bottom {
            if let Some((number, mut whole)) = self.whole(row) {
                // A line that goes on right of the screen is shifted as a whole.
                let fill = self.fill();
                let at = at % whole.cells.len();
                if delete {
                    whole.delete(at, count, &fill);
                } else {
                    whole.insert(at, count, &fill);
                }
                self.store_whole(row, number, whole);
                self.set_continues(row, false);
                continue;
            }
            let at = at % cols;
            let here = self.wraps(row);
            let wide = |hooks: &Self, col: usize| hooks.term.grid[pos(row, col)].wide();
            if delete {
                self.term
                    .grid
                    .row_mut(Line(row))
                    .delete_cells(at, cols, count, blank);
                // Half a wide character on either side of what went is no character.
                if at > 0 && wide(self, at - 1) == Wide::Wide {
                    self.term.grid[pos(row, at - 1)] = blank;
                }
                if self.orphan(row, at) {
                    self.term.grid[pos(row, at)] = blank;
                }
            } else {
                // The left half of a wide character stays behind as an empty cell, and its
                // right half moves along without it.
                let split = at > 0 && wide(self, at - 1) == Wide::Wide;
                if split {
                    self.term.grid[pos(row, at - 1)] = blank;
                }
                self.term
                    .grid
                    .row_mut(Line(row))
                    .insert_cells(at, cols, count, blank);
                if split && at + count < cols {
                    self.term.grid[pos(row, at + count)].set_c('\0');
                    self.marks.orphans = true;
                    self.marks.careful = true;
                }
                if wide(self, cols - 1) == Wide::Wide {
                    self.term.grid[pos(row, cols - 1)] = blank;
                }
            }
            for col in 0..cols - 1 {
                let square = &mut self.term.grid[pos(row, col)];
                if square.wrapline() {
                    square.set_wrapline(false);
                }
                // The empty cell a wide character left at the end of the row is an empty
                // cell like any other once it is elsewhere.
                if square.wide() == Wide::LeadingSpacer {
                    square.set_wide(Wide::Narrow);
                }
            }
            self.set_wraps(row, here);
            self.set_continues(row, false);
            self.term.mark_line_damaged(Line(row));
        }
    }

    /// DECSTR as xterm.js resets: the cursor shows, the scroll region is the screen, the pen
    /// and the character sets are the first ones, insert mode, origin mode, application keys
    /// and keypad, bracketed paste, focus reports, synchronized output, reverse wraparound and
    /// the keyboard protocol are off, autowrap is on, and the saved cursor is the first cell
    /// with the first pen. The cursor stays where it is, waiting to wrap or not, and autowrap
    /// and origin mode as DECSC saved them last stay for DECRC.
    pub fn soft_reset(&mut self) {
        let cursor = (self.term.grid.cursor.pos, self.term.grid.cursor.should_wrap);
        self.term
            .set_private_mode(PrivateMode::Named(NamedPrivateMode::ShowCursor));
        self.term
            .set_private_mode(PrivateMode::Named(NamedPrivateMode::LineWrap));
        for mode in [
            NamedPrivateMode::CursorKeys,
            NamedPrivateMode::Origin,
            NamedPrivateMode::BracketedPaste,
            NamedPrivateMode::ReportFocusInOut,
            NamedPrivateMode::SyncUpdate,
        ] {
            self.term.unset_private_mode(PrivateMode::Named(mode));
        }
        self.term.unset_mode(Mode::Named(NamedMode::Insert));
        self.term.unset_keypad_application_mode();
        self.term.terminal_attribute(Attr::Reset);
        self.term.grid.cursor.template.set_protected(false);
        self.marks.sets = Sets::default();
        self.marks.charsets_changed();
        self.reset_keyboard();
        self.marks.keyboard_reset = true;
        self.marks.reverse_wrap = false;
        let whole = (0, self.rows() - 1);
        if self.marks.region != whole {
            self.set_region(whole);
        }
        // The saved cursor is at home with the pen as it starts out; the character sets that
        // were saved, and which of them was shifted in, are the ones DECRC brings back still.
        let mut saved = self.term.grid.cursor.clone();
        saved.pos = pos(0, 0);
        saved.should_wrap = false;
        self.term.grid.saved_cursor = saved;
        self.marks.saved_past[usize::from(self.alternate())] = None;
        (self.term.grid.cursor.pos, self.term.grid.cursor.should_wrap) = cursor;
        self.take_care();
        self.reset_pictures();
    }

    /// The keyboard protocol of the screen that shows, as it starts out.
    pub fn reset_keyboard(&mut self) {
        self.term.pop_keyboard_modes(u16::MAX);
    }

    /// ED and DECSED. A cursor that waits to wrap is past the last column, and erasing from
    /// it to the end of the screen starts with the row below; the engine would erase the
    /// character in the last column.
    fn erase_in_display(
        &mut self,
        mode: ClearMode,
        selective: bool,
        erase: fn(&mut Crosswords<Listener>, ClearMode),
    ) {
        self.display_erased(&mode);
        self.marks.beyond = 0;
        let cursor = &self.term.grid.cursor;
        if matches!(mode, ClearMode::Below) && cursor.should_wrap {
            let (at, rows) = (cursor.pos, self.rows());
            if at.row.0 + 1 < rows {
                self.term.grid.cursor.pos = pos(at.row.0 + 1, 0);
                self.term.grid.cursor.should_wrap = false;
                self.shadow_row_below();
                self.erase_in_display(ClearMode::Below, selective, erase);
                self.term.grid.cursor.pos = at;
                self.term.grid.cursor.should_wrap = true;
            }
            return;
        }
        let cleared = Cleared::from(&mode);
        let before = self.before_clear(cleared);
        let numbers = self.numbers();
        if self.marks.hidden.is_some() {
            self.shadow_display(cleared, selective);
        }
        // ED 3 takes the scrollback's lines off the top of xterm.js's ring.
        let scrollback = matches!(cleared, Cleared::Saved) && !self.alternate();
        let above = self.term.history_size().min(self.limit());
        if scrollback {
            self.sync_start();
        }
        erase(self.term, mode);
        if scrollback {
            self.marks.start += above as u64;
            let limit = self.marks.scrollback;
            self.marks.start_at =
                self.term.lines_evicted() + u64::from(self.term.history_size() > limit);
        }
        self.carry_again(&numbers);
        self.after_clear(cleared, before);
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
    fn after_clear(&mut self, mode: Cleared, (flag, row, col, waiting): (bool, i32, usize, bool)) {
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
                    // The engine's extra line is none of the buffer's.
                    let history = self.term.history_size().min(self.limit());
                    let line = row + 1 - history as i32;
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
