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

use super::pos;

/// Whether a line of the grid ends in a soft wrap.
fn wraps<L: EventListener>(term: &Crosswords<L>, line: i32) -> bool {
    term.grid
        .row(Line(line))
        .last()
        .is_some_and(|square| square.wrapline())
}

/// A taller screen took `lines` lines back from the scrollback: they return to it, and the
/// rows the screen gained are blank ones at its bottom.
pub(super) fn return_to_scrollback<L: EventListener>(term: &mut Crosswords<L>, lines: usize) {
    if lines == 0 {
        return;
    }
    let screen = Line(0)..Line(term.screen_lines() as i32);
    let grid = &mut term.grid;
    grid.scroll_up(&screen, lines);
    grid.cursor.pos.row = Line((grid.cursor.pos.row.0 - lines as i32).max(0));
    grid.saved_cursor.pos.row = Line((grid.saved_cursor.pos.row.0 - lines as i32).max(0));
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
    let grid = &mut term.grid;
    if grid.cursor.pos.col.0 >= new_cols {
        grid.cursor.pos.col = Column(new_cols - 1);
        grid.cursor.should_wrap = false;
    }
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

/// Where the cursor DECSC saved is among the logical lines, taken before a width change. The
/// engine keeps it on its screen row; in xterm.js it is a line of the buffer, which a rewrap
/// moves with the lines above it and by the rows its own line gains or loses.
pub(super) struct SavedCursor {
    /// Logical lines from the cursor's line down to the saved one's (negative: up).
    lines: i32,
    /// Its row in its logical line, and the rows of that line.
    row: i32,
    rows: i32,
}

impl SavedCursor {
    pub fn capture<L: EventListener>(term: &Crosswords<L>) -> Self {
        let bottom = term.screen_lines() as i32 - 1;
        let saved = term.grid.saved_cursor.pos.row.0.clamp(0, bottom);
        let (first, last) = line_around(term, saved);
        let (cursor_first, cursor_last) = line_around(term, term.grid.cursor.pos.row.0);
        let mut lines = 0;
        let mut at = cursor_first;
        while at < first {
            at = line_around(term, at).1 + 1;
            lines += 1;
        }
        let mut at = cursor_last;
        while at > last {
            at = line_around(term, at).0 - 1;
            lines -= 1;
        }
        Self {
            lines,
            row: saved - first,
            rows: last - first + 1,
        }
    }

    /// Put the saved cursor on its line again.
    pub fn restore<L: EventListener>(self, term: &mut Crosswords<L>) {
        let top = -(term.history_size() as i32);
        let bottom = term.screen_lines() as i32 - 1;
        let (mut first, mut last) = line_around(term, term.grid.cursor.pos.row.0);
        for _ in 0..self.lines.abs() {
            let next = if self.lines > 0 { last + 1 } else { first - 1 };
            if next < top || next > bottom {
                break;
            }
            (first, last) = line_around(term, next);
        }
        let rows = last - first + 1;
        let row = (self.row + rows - self.rows).clamp(0, rows - 1);
        term.grid.saved_cursor.pos.row = Line((first + row).clamp(0, bottom));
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
