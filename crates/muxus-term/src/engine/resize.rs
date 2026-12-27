//! Resizes as xterm.js does them, on top of the engine's own.
//!
//! rio-vt rewraps every line when the width changes, the one the cursor is on included, and
//! moves the cursor with its text. xterm.js leaves that line to the program
//! (`reflowCursorLine` is off): a shell redraws its prompt after a resize, and a prompt that
//! was rewrapped as well is then on screen twice. The engine hands out its grid for writing, so
//! the line is taken out of the rewrap from here: its rows are cut to the new width and their
//! wrap flags taken off before the resize, so the engine finds nothing to join or to wrap, and
//! the flags are set again afterwards.
//!
//! The engine also does not say where a line went in a rewrap, which the emulator's marks
//! (shell-integration commands, failed commands, markers) need. A rewrap keeps the logical
//! lines and their order, so a row is found again by counting them: the same row of the same
//! logical line, counted from the line the cursor is on, which a resize never drops.

use rio_vt::crosswords::Crosswords;
use rio_vt::crosswords::pos::{Column, Line};
use rio_vt::crosswords::square::Wide;
use rio_vt::event::EventListener;

use super::{has_content, pos};

/// Whether a line of the grid ends in a soft wrap.
fn wraps<L: EventListener>(term: &Crosswords<L>, line: i32) -> bool {
    term.grid
        .row(Line(line))
        .last()
        .is_some_and(|square| square.wrapline())
}

/// A taller screen took `lines` lines back from the scrollback: they return to it, and the
/// rows the screen gained are blank ones at its bottom.
pub(super) fn return_to_scrollback<L: EventListener>(
    term: &mut Crosswords<L>,
    lines: usize,
    limit: usize,
) -> Option<bool> {
    if lines == 0 {
        return None;
    }
    // What the scrollback cannot hold leaves its top.
    let history = term.history_size();
    let leaving = (history + lines).saturating_sub(limit) as i32;
    let first = (leaving > 0).then(|| wraps(term, leaving - 1 - history as i32));
    let screen = Line(0)..Line(term.screen_lines() as i32);
    let grid = &mut term.grid;
    grid.scroll_up(&screen, lines);
    grid.cursor.pos.row = Line((grid.cursor.pos.row.0 - lines as i32).max(0));
    grid.saved_cursor.pos.row = Line((grid.saved_cursor.pos.row.0 - lines as i32).max(0));
    first
}

/// The scrollback gives its last `lines` lines back to the top of the screen, and as many rows
/// leave its bottom.
fn take_from_scrollback<L: EventListener>(term: &mut Crosswords<L>, lines: usize) {
    let (rows, cols) = (term.screen_lines(), term.columns());
    // A taller screen takes the lines; a shorter one gives up its last rows while the cursor
    // is above them.
    term.grid.resize(false, rows + lines, cols);
    term.grid.resize(false, rows, cols);
}

/// The rows of the cursor's line that were taken out of a rewrap: how many lie above the
/// cursor's row and how many below it.
pub(super) struct Kept {
    above: i32,
    below: i32,
}

/// Before a width change: cut the rows of the line the cursor is on to `new_cols` and take
/// their wrap flags off, so the rewrap leaves each of them as it is.
pub(super) fn detach_cursor_line<L: EventListener>(
    term: &mut Crosswords<L>,
    new_cols: usize,
) -> Kept {
    let old_cols = term.columns();
    let cursor = term.grid.cursor.pos.row.0;
    let (first, last) = line_around(term, cursor);
    keep_cursor_in(term, new_cols);
    let grid = &mut term.grid;
    for line in first..=last {
        grid[pos(line, old_cols - 1)].set_wrapline(false);
        for col in new_cols..old_cols {
            grid[pos(line, col)] = Default::default();
        }
        // A wide character the cut goes through leaves with its other half.
        if new_cols < old_cols && grid[pos(line, new_cols - 1)].wide() == Wide::Wide {
            grid[pos(line, new_cols - 1)] = Default::default();
        }
    }
    Kept {
        above: cursor - first,
        below: last - cursor,
    }
}

/// Before a width change: the cursor comes into the columns the screen will have, as in
/// xterm.js. The engine would add a row to keep a cursor that is further right in its column.
pub(super) fn keep_cursor_in<L: EventListener>(term: &mut Crosswords<L>, new_cols: usize) {
    let cursor = &mut term.grid.cursor;
    if cursor.pos.col.0 >= new_cols {
        cursor.pos.col = Column(new_cols - 1);
        cursor.should_wrap = false;
    }
}

/// After the width change: the rows kept out of the rewrap are one wrapped line again.
pub(super) fn attach_cursor_line<L: EventListener>(term: &mut Crosswords<L>, kept: Kept) {
    let top = -(term.history_size() as i32);
    let bottom = term.screen_lines() as i32 - 1;
    let cursor = term.grid.cursor.pos.row.0;
    let last_col = term.columns() - 1;
    for line in (cursor - kept.above).max(top)..(cursor + kept.below).min(bottom) {
        term.grid[pos(line, last_col)].set_wrapline(true);
    }
}

/// The first and the last row of the logical line a row is part of.
fn line_around<L: EventListener>(term: &Crosswords<L>, row: i32) -> (i32, i32) {
    let top = -(term.history_size() as i32);
    let bottom = term.screen_lines() as i32 - 1;
    let (mut first, mut last) = (row, row);
    while first > top && wraps(term, first - 1) {
        first -= 1;
    }
    while last < bottom && wraps(term, last) {
        last += 1;
    }
    (first, last)
}

/// How many cells of a row xterm.js counts as written (`BufferLine.getTrimmedLength`): up to
/// the last one that holds a character, both cells of a wide one.
fn written<L: EventListener>(term: &Crosswords<L>, line: i32) -> usize {
    let row = term.grid.row(Line(line));
    row.iter()
        .rposition(|square| has_content(*square))
        .map_or(0, |col| match term.grid[pos(line, col)].wide() {
            Wide::Wide => col + 2,
            _ => col + 1,
        })
}

/// The rows a wrapped line takes on a narrower screen, by xterm.js's count
/// (`reflowSmallerGetNewLineLengths`): a wide character that does not fit at the end of a row
/// goes to the next one whole.
fn rows_narrower<L: EventListener>(
    term: &Crosswords<L>,
    first: i32,
    last: i32,
    new_cols: usize,
) -> i64 {
    let cols = term.columns();
    let wide = |line: i32, col: usize| term.grid[pos(line, col)].wide() == Wide::Wide;
    // What a row holds: all of it, less the cell a wide character left empty at its end.
    let holds = |line: i32| {
        if line == last {
            written(term, line)
        } else if term.grid[pos(line, cols - 1)].wide() == Wide::LeadingSpacer {
            cols - 1
        } else {
            cols
        }
    };
    let needed: usize = (first..=last).map(holds).sum();
    let (mut line, mut col, mut placed, mut rows) = (first, 0, 0, 0);
    while placed < needed {
        rows += 1;
        if needed - placed < new_cols {
            break;
        }
        col += new_cols;
        if col > holds(line) && line < last {
            col -= holds(line);
            line += 1;
        }
        // The row ends on the first half of a wide character, which moves on.
        let cut = col >= 2 && col <= cols && wide(line, col - 2);
        if cut {
            col -= 1;
        }
        placed += if cut { new_cols - 1 } else { new_cols };
    }
    rows
}

/// Whether xterm.js leaves the line the cursor is on out of a rewrap to a narrower screen.
///
/// It means to (`reflowCursorLine` is off), but finds that line by a count it moves on the
/// way: `Buffer._reflowSmaller` goes through the wrapped lines from the last one up, and for
/// every row one of them takes more it moves `ybase` or `y` before those rows are in the
/// buffer. With nothing below the cursor that takes another row, which is how a shell leaves
/// the screen, the count still points at the cursor's line and the line is kept as it is.
/// Once a line below took more rows, the count points further down, and the cursor's line is
/// rewrapped like any other. (The line it then points at is kept instead and loses what the
/// narrower screen cuts off; that is not done here, the text stays.)
pub(super) fn keeps_cursor_line<L: EventListener>(
    term: &Crosswords<L>,
    new_cols: usize,
    scrollback_limit: usize,
) -> bool {
    let history = term.history_size() as i64;
    let rows = term.screen_lines() as i64;
    let longest = scrollback_limit as i64 + rows;
    let (own_first, _) = line_around(term, term.grid.cursor.pos.row.0);
    // xterm.js's `lines.length`, `ybase` and `y`, and the rows waiting to be put in.
    let (mut length, mut ybase, mut y) = (
        history + rows,
        history,
        i64::from(term.grid.cursor.pos.row.0),
    );
    let mut waiting = 0;
    let mut line = rows as i32 - 1;
    while line >= own_first {
        let (first, last) = line_around(term, line);
        line = first - 1;
        if first == last && written(term, first) <= new_cols {
            continue;
        }
        let cursor = ybase + y - history;
        if (i64::from(first)..=i64::from(last)).contains(&cursor) {
            if first == own_first {
                return true;
            }
            continue;
        }
        let more = rows_narrower(term, first, last, new_cols) - i64::from(last - first + 1);
        let trimmed = if ybase == 0 && y != length - 1 {
            y - longest + more
        } else {
            length - longest + more
        };
        waiting += more;
        for _ in 0..more - trimmed.max(0) {
            if ybase == 0 {
                if y < rows - 1 {
                    y += 1;
                    length -= 1;
                } else {
                    ybase += 1;
                }
            } else if ybase < longest.min(length + waiting) - rows {
                ybase += 1;
            }
        }
    }
    false
}

/// The rows the buffer's text takes, from its first line to the last one that holds any.
fn text_rows<L: EventListener>(term: &Crosswords<L>) -> i64 {
    let history = term.history_size() as i32;
    (-history..term.screen_lines() as i32)
        .rev()
        .find(|line| {
            term.grid
                .row(Line(*line))
                .iter()
                .any(|square| has_content(*square))
        })
        .map_or(0, |line| i64::from(line + history) + 1)
}

/// Where the screen sat on the buffer before a width change, in xterm.js's terms: `ybase`, `y`
/// and `savedY`, and the rows the text took.
///
/// The engine rewraps the same text into the same rows as xterm.js, but lays the screen over
/// them by rules of its own: it fills blank rows at the bottom of the screen before it moves
/// a line into the scrollback, and keeps the cursor on its text. xterm.js counts the rows the
/// rewrap added or took away (`Buffer._reflowSmaller`, `_reflowLargerAdjustViewport`): with a
/// scrollback they move the screen over the buffer and leave the cursor on its row of the
/// screen; without one they move the cursor, down until the last row and up until the first.
/// The saved cursor moves by the same count.
pub(super) struct Layout {
    scrollback: i64,
    cursor: i64,
    /// The cursor's column, where its line goes through the rewrap and the engine moves the
    /// cursor with the text.
    column: Option<usize>,
    /// The buffer line of the saved cursor.
    saved: i64,
    text: i64,
    /// The lines that had left the top of the scrollback.
    evicted: u64,
}

impl Layout {
    /// `saved` is the buffer line of the saved cursor, where it is not the engine's;
    /// `own_line` says the cursor's line was taken out of the rewrap.
    pub fn capture<L: EventListener>(
        term: &Crosswords<L>,
        saved: Option<i64>,
        own_line: bool,
    ) -> Self {
        let scrollback = term.history_size() as i64;
        let engine = scrollback + i64::from(term.grid.saved_cursor.pos.row.0);
        Self {
            scrollback,
            cursor: i64::from(term.grid.cursor.pos.row.0),
            column: (!own_line).then_some(term.grid.cursor.pos.col.0),
            saved: saved.unwrap_or(engine),
            text: text_rows(term),
            evicted: term.lines_evicted(),
        }
    }

    /// Lay the screen over the rewrapped buffer as xterm.js would have. Returns the buffer
    /// line of the saved cursor.
    pub fn settle<L: EventListener>(
        self,
        term: &mut Crosswords<L>,
        limit: usize,
    ) -> (i64, Option<bool>) {
        let rows = term.screen_lines() as i64;
        // What the rewrap trimmed off the top counts as rows the text took, too.
        let trimmed = (term.lines_evicted() - self.evicted) as i64;
        let grown = text_rows(term) + trimmed - self.text;
        let (scrollback, cursor) = if grown >= 0 {
            if self.scrollback > 0 {
                (self.scrollback + grown, self.cursor)
            } else {
                let down = grown.min(rows - 1 - self.cursor);
                (grown - down, self.cursor + down)
            }
        } else {
            let back = (-grown).min(self.scrollback);
            (self.scrollback - back, (self.cursor + grown + back).max(0))
        };
        // The scrollback as it would be with nothing trimmed.
        let history = term.history_size() as i64 + trimmed;
        let mut first = None;
        if scrollback > history {
            // Rows the engine filled at the bottom of the screen are blank ones again. What
            // the scrollback cannot hold leaves its top.
            let lines = (scrollback - history).min(rows - 1) as usize;
            first = return_to_scrollback(term, lines, limit);
        } else if scrollback < history {
            // Lines the engine left in the scrollback come back, as far as blank rows at
            // the bottom of the screen make room for them.
            let text = text_rows(term) - term.history_size() as i64;
            let used = text.max(i64::from(term.grid.cursor.pos.row.0) + 1);
            let lines = (history - scrollback).min(rows - used);
            if lines > 0 {
                take_from_scrollback(term, lines as usize);
            }
        }
        let history = term.history_size() as i64;
        // xterm.js does not count what was trimmed against the saved cursor's line.
        let saved = if grown >= 0 {
            (self.saved + grown).min(history + rows - 1)
        } else {
            (self.saved + grown).max(0)
        };
        let last = term.columns() - 1;
        let grid = &mut term.grid;
        // The cursor stays in its column as well, whatever became of the text under it.
        if let Some(column) = self.column {
            grid.cursor.pos.col = Column(column.min(last));
            grid.cursor.should_wrap = false;
        }
        grid.cursor.pos.row = Line(cursor.clamp(0, rows - 1) as i32);
        grid.saved_cursor.pos.row = Line((saved - history).clamp(0, rows - 1) as i32);
        (saved, first)
    }
}

/// The logical lines of the buffer: where each starts (a buffer line) and how many rows it
/// has, and which of them the cursor is on.
fn logical_lines<L: EventListener>(term: &Crosswords<L>) -> (Vec<(usize, u32)>, usize) {
    let history = term.history_size();
    let total = history + term.screen_lines();
    let cursor = history + term.grid.cursor.pos.row.0.max(0) as usize;
    let mut lines: Vec<(usize, u32)> = Vec::new();
    let mut on_cursor = 0;
    let mut continues = false;
    for index in 0..total {
        match lines.last_mut() {
            Some(line) if continues => line.1 += 1,
            _ => lines.push((index, 1)),
        }
        if index == cursor {
            on_cursor = lines.len() - 1;
        }
        continues = wraps(term, index as i32 - history as i32);
    }
    (lines, on_cursor)
}

/// Where every row of the buffer sits among its logical lines, taken before a resize.
pub(super) struct Positions {
    /// The absolute number of the buffer's first line.
    floor: u64,
    /// For every buffer line: its logical line, counted from the cursor's, and its row in it.
    rows: Vec<(i64, u32)>,
}

impl Positions {
    pub fn capture<L: EventListener>(term: &Crosswords<L>) -> Self {
        let (lines, on_cursor) = logical_lines(term);
        let mut rows = Vec::with_capacity(term.history_size() + term.screen_lines());
        for (ordinal, (_, len)) in lines.iter().enumerate() {
            for row in 0..*len {
                rows.push((ordinal as i64 - on_cursor as i64, row));
            }
        }
        Self {
            floor: term.lines_evicted(),
            rows,
        }
    }

    /// Where the rows are now.
    pub fn follow<L: EventListener>(self, term: &Crosswords<L>) -> LineMap {
        let (lines, on_cursor) = logical_lines(term);
        let first = term.lines_evicted();
        let lines = self
            .rows
            .iter()
            .map(|(ordinal, row)| {
                let index = usize::try_from(on_cursor as i64 + ordinal).ok()?;
                let (start, len) = *lines.get(index)?;
                // A row its line no longer has went away with the rewrap.
                (*row < len).then(|| first + start as u64 + u64::from(*row))
            })
            .collect();
        LineMap {
            floor: self.floor,
            lines,
        }
    }
}

/// Where the lines of the buffer went in a resize, by absolute line.
pub(crate) struct LineMap {
    floor: u64,
    lines: Vec<Option<u64>>,
}

impl LineMap {
    /// The absolute line a line is on now; `None` when it went away (a row emptied by joining
    /// a wrapped line, a line trimmed off the top or dropped from the bottom). A line that had
    /// left the buffer before the resize keeps its number.
    pub fn follow(&self, absolute: u64) -> Option<u64> {
        match absolute.checked_sub(self.floor) {
            Some(index) => self.lines.get(index as usize).copied().flatten(),
            None => Some(absolute),
        }
    }
}
