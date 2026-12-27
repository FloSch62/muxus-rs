//! Resizes as xterm.js does them, in the engine's grid.
//!
//! A change of height is the engine's own with a few corrections (see `Core::resize`). A
//! change of width is xterm.js's `Buffer._reflow`, done here on the engine's rows and step
//! by step as xterm.js does it, because what it does is not what any other rewrap does: the
//! line the cursor is on is left to the program (a shell redraws its prompt after a resize,
//! and a prompt that was rewrapped as well would be on screen twice), the cursor's row and the
//! saved one are counted rather than followed, rows below the cursor are given up for the rows
//! a narrower screen needs, and what is a line's end is its last character, not its last
//! colored cell. rio-vt's own rewrap is kept from doing anything: it finds no row that
//! continues in the next and none longer than the new width, and only changes the width.
//!
//! The rows are moved by their headers, which the engine's storage swaps without touching
//! their cells, so a resize costs what its rewrapped lines cost, and the rows of a scrollback
//! that only shift cost next to nothing.

use rio_vt::crosswords::Crosswords;
use rio_vt::crosswords::grid::row::RowFlags;
use rio_vt::crosswords::pos::{Column, Line};
use rio_vt::crosswords::square::{Square, Wide};
use rio_vt::event::EventListener;

use super::{cell_width as width, has_content, pos};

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

/// The row of the grid a line of the buffer is, the buffer counted from the scrollback's
/// first line.
fn line<L: EventListener>(term: &Crosswords<L>, index: usize) -> Line {
    Line(index as i32 - term.history_size() as i32)
}

/// `count` rows more at the bottom of the buffer, the rows of the screen going up into the
/// scrollback for them. The scrollback is given the room first, so nothing leaves its top.
fn push<L: EventListener>(term: &mut Crosswords<L>, count: usize, room: usize) {
    if count == 0 {
        return;
    }
    let rows = term.screen_lines();
    term.grid.update_history(room);
    let screen = Line(0)..Line(rows as i32);
    let mut left = count;
    while left > 0 {
        let step = left.min(rows);
        term.grid.scroll_up(&screen, step);
        left -= step;
    }
}

/// The scrollback gives its last `count` lines back to the top of the screen, and as many
/// rows leave the bottom of the buffer.
fn pull<L: EventListener>(term: &mut Crosswords<L>, count: usize) {
    if count == 0 {
        return;
    }
    let (rows, cols) = (term.screen_lines(), term.columns());
    // A taller screen takes the lines; a shorter one gives up its last rows while the cursor
    // is above them.
    term.grid.resize(false, rows + count, cols);
    term.grid.cursor.pos.row = Line(0);
    term.grid.saved_cursor.pos.row = Line(0);
    term.grid.resize(false, rows, cols);
}

/// `BufferLine.getTrimmedLength`: up to the last cell a character is in, its width counted.
fn trimmed(cells: &[Square]) -> usize {
    cells
        .iter()
        .rposition(|square| has_content(*square))
        .map_or(0, |last| last + width(cells[last]))
}

/// A row of a wrapped line while it is rewrapped.
#[derive(Default, Clone)]
struct Row {
    cells: Vec<Square>,
    /// The characters joined to those of the cells, by column.
    marks: Vec<(usize, Vec<char>)>,
}

impl Row {
    fn blank(cols: usize) -> Self {
        Self {
            cells: vec![Square::default(); cols],
            marks: Vec::new(),
        }
    }

    fn width(&self, col: usize) -> usize {
        self.cells.get(col).map_or(0, |square| width(*square))
    }

    fn clear(&mut self, start: usize, end: usize) {
        let end = end.min(self.cells.len());
        if start < end {
            self.cells[start..end].fill(Square::default());
            self.marks.retain(|(col, _)| !(start..end).contains(col));
        }
    }
}

/// What the rows of a wrapped line had in their headers, for the rows it has afterwards.
#[derive(Clone, Copy)]
struct Hints {
    extras: bool,
    styles: bool,
    flags: RowFlags,
}

/// The rows of one wrapped line.
struct Group {
    rows: Vec<Row>,
    hints: Hints,
}

impl Group {
    fn load<L: EventListener>(term: &Crosswords<L>, start: usize, count: usize) -> Self {
        let mut hints = Hints {
            extras: false,
            styles: false,
            flags: RowFlags::empty(),
        };
        let rows = (start..start + count)
            .map(|index| {
                let source = term.grid.row(line(term, index));
                let header = source.header();
                hints.extras |= header.has_extras();
                hints.styles |= header.has_styles();
                hints.flags |= header.flags();
                let marks = if header.has_marks() {
                    source
                        .marks()
                        .iter()
                        .map(|(col, list)| (col, list.to_vec()))
                        .collect()
                } else {
                    Vec::new()
                };
                Row {
                    cells: source.cells().to_vec(),
                    marks,
                }
            })
            .collect();
        Self { rows, hints }
    }

    /// `getWrappedLineTrimmedLength`: a row that is not the last is full, less the cell a
    /// wide character left empty when it went to the next row.
    fn length(&self, index: usize, cols: usize) -> usize {
        let row = &self.rows[index];
        if index + 1 == self.rows.len() {
            return trimmed(&row.cells);
        }
        let ends_in_null = row
            .cells
            .get(cols - 1)
            .is_some_and(|square| !has_content(*square) && width(*square) == 1);
        if ends_in_null && self.rows[index + 1].width(0) == 2 {
            cols - 1
        } else {
            cols
        }
    }

    /// `BufferLine.copyCellsFrom`.
    fn copy(&mut self, to: (usize, usize), from: (usize, usize), count: usize) {
        if count == 0 {
            return;
        }
        let ((to, to_col), (from, from_col)) = (to, from);
        if to == from {
            self.rows[to]
                .cells
                .copy_within(from_col..from_col + count, to_col);
        } else {
            let cells: Vec<Square> = self.rows[from].cells[from_col..from_col + count].to_vec();
            self.rows[to].cells[to_col..to_col + count].copy_from_slice(&cells);
        }
        if self.rows[to].marks.is_empty() && self.rows[from].marks.is_empty() {
            return;
        }
        let moved: Vec<(usize, Vec<char>)> = self.rows[from]
            .marks
            .iter()
            .filter(|(col, _)| (from_col..from_col + count).contains(col))
            .map(|(col, list)| (col - from_col + to_col, list.clone()))
            .collect();
        let marks = &mut self.rows[to].marks;
        marks.retain(|(col, _)| !(to_col..to_col + count).contains(col));
        marks.extend(moved);
    }
}

/// Write a row of the buffer whole.
fn store<L: EventListener>(term: &mut Crosswords<L>, index: usize, row: &Row, hints: Hints) {
    let line = line(term, index);
    let mut target = term.grid.raw.row_mut(line);
    let had_marks = target.has_marks();
    let (header, cells) = target.header_and_cells();
    let count = cells.len().min(row.cells.len());
    cells[..count].copy_from_slice(&row.cells[..count]);
    cells[count..].fill(Square::default());
    let blank = Square::default();
    let occupied = cells
        .iter()
        .rposition(|square| *square != blank)
        .map_or(0, |last| last + 1);
    header.set_occ(occupied);
    header.set_fill_tail(occupied == cells.len());
    header.or_has_extras(hints.extras);
    header.or_has_styles(hints.styles);
    header.insert_flags(hints.flags);
    header.set_dirty(true);
    if had_marks || !row.marks.is_empty() {
        let marks = target.marks();
        marks.clear();
        for (col, list) in &row.marks {
            for (nth, mark) in list.iter().enumerate() {
                marks.push(*col, *mark, nth == 0);
            }
        }
    }
}

/// A row with nothing in it, as xterm.js adds them.
fn blank<L: EventListener>(term: &mut Crosswords<L>, index: usize) {
    let line = line(term, index);
    term.grid
        .raw
        .row_mut_discard(line)
        .reset(&Square::default());
}

/// Swap two rows of the buffer.
fn swap<L: EventListener>(term: &mut Crosswords<L>, first: usize, second: usize) {
    if first != second {
        let (first, second) = (line(term, first), line(term, second));
        term.grid.raw.swap(first, second);
    }
}

/// The buffer as xterm.js counts it through a change of width.
pub(super) struct Buffer {
    /// Whether the first line continues one that left the scrollback.
    pub first: bool,
    /// The line the saved cursor is on (`savedY`). xterm.js lets it go below nought.
    pub saved: i64,
    /// The line the viewport's top row shows (`ydisp`).
    pub top: usize,
    /// Lines of scrollback kept.
    pub limit: usize,
    /// Where xterm.js's ring of lines starts (`Marks::start`).
    pub start: u64,
}

/// What a change of width made of [`Buffer`], and where the lines went.
pub(super) struct Reflowed {
    pub first: bool,
    pub saved: i64,
    pub top: usize,
    pub lines: LineMap,
}

/// xterm.js's own count of its buffer while it rewraps.
struct Book {
    ybase: usize,
    y: usize,
    ydisp: usize,
    saved: i64,
    /// `lines.length`.
    len: usize,
    rows: usize,
    /// `lines.maxLength`.
    max: usize,
}

/// Change the width of the screen the engine has in reach to `cols`, as xterm.js rewraps
/// its buffer. `engine` is the engine's own resize to that width.
pub(super) fn columns<L: EventListener>(
    term: &mut Crosswords<L>,
    cols: usize,
    buffer: Buffer,
    engine: impl FnOnce(&mut Crosswords<L>),
) -> Reflowed {
    let old_cols = term.columns();
    let rows = term.screen_lines();
    // Rows of a packed scrollback are read and moved here as the others.
    term.grid.raw.decompress_all();
    let history = term.history_size();
    let mut book = Book {
        ybase: history,
        y: term.grid.cursor.pos.row.0.max(0) as usize,
        ydisp: buffer.top,
        saved: buffer.saved,
        len: history + rows,
        rows,
        max: buffer.limit + rows,
    };
    let mut lines = LineMap {
        floor: term.grid.lines_evicted(),
        gone: Vec::new(),
        shifts: Vec::new(),
        trim: 0,
    };
    let mut wrapped = take_wraps(term, buffer.first);
    // The engine moves a cursor that waits to wrap, and one right of the new width, with rows
    // of its own.
    let cursor = &mut term.grid.cursor;
    cursor.should_wrap = false;
    cursor.pos.col = Column(cursor.pos.col.0.min(cols - 1));
    if cols > old_cols {
        engine(term);
        larger(term, old_cols, &mut wrapped, &mut book, &mut lines);
    } else {
        let ring = (buffer.limit, buffer.start);
        smaller(term, cols, ring, &mut wrapped, &mut book, &mut lines);
        cut(term, cols);
        engine(term);
    }
    put_wraps(term, &wrapped);
    book.y = book.y.min(book.len.saturating_sub(book.ybase + 1));
    let grid = &mut term.grid;
    grid.cursor.pos.row = Line(book.y.min(rows - 1) as i32);
    let saved = (book.saved - book.ybase as i64).clamp(0, rows as i64 - 1);
    grid.saved_cursor.pos.row = Line(saved as i32);
    Reflowed {
        first: wrapped.first().copied().unwrap_or(false),
        saved: book.saved,
        top: book.ydisp,
        lines,
    }
}

/// Which rows of the buffer continue the row before (xterm.js's `isWrapped`). The engine has
/// the mark in the last cell of the row before, where its own rewrap must not find it.
fn take_wraps<L: EventListener>(term: &mut Crosswords<L>, first: bool) -> Vec<bool> {
    let history = term.history_size() as i32;
    let total = history as usize + term.screen_lines();
    let cols = term.columns();
    let mut wrapped = Vec::with_capacity(total + 1);
    wrapped.push(first);
    for index in 0..total {
        let line = Line(index as i32 - history);
        // A row with the mark was written to its last cell.
        let wraps = term.grid.header(line).occ() == cols && wraps(term, line.0);
        if wraps {
            term.grid[pos(line.0, cols - 1)].set_wrapline(false);
        }
        wrapped.push(wraps);
    }
    wrapped.truncate(total);
    wrapped
}

fn put_wraps<L: EventListener>(term: &mut Crosswords<L>, wrapped: &[bool]) {
    let history = term.history_size() as i32;
    let last = term.columns() - 1;
    for (index, wraps) in wrapped.iter().enumerate().skip(1) {
        if *wraps {
            term.grid[pos(index as i32 - 1 - history, last)].set_wrapline(true);
        }
    }
}

/// `Buffer._reflowLarger`, after the rows were made wider: the rows of a wrapped line take
/// what fits of the rows after them, and rows left empty go.
fn larger<L: EventListener>(
    term: &mut Crosswords<L>,
    old_cols: usize,
    wrapped: &mut Vec<bool>,
    book: &mut Book,
    lines: &mut LineMap,
) {
    let new_cols = term.columns();
    let total = book.len;
    let cursor = book.ybase + book.y;
    // `reflowLargerGetLinesToRemove`.
    let mut remove: Vec<(usize, usize)> = Vec::new();
    let mut y = 0;
    while y + 1 < total {
        if !wrapped[y + 1] {
            y += 1;
            continue;
        }
        let mut end = y + 1;
        while end < total && wrapped[end] {
            end += 1;
        }
        let count = end - y;
        // The line the cursor is on is the program's to redraw.
        if cursor >= y && cursor < end {
            y += count;
            continue;
        }
        let mut group = Group::load(term, y, count);
        let mut to = 0;
        let mut to_col = group.length(0, old_cols);
        let mut from = 1;
        let mut from_col = 0;
        while from < count {
            let length = group.length(from, old_cols);
            let cells = (length.saturating_sub(from_col)).min(new_cols - to_col);
            group.copy((to, to_col), (from, from_col), cells);
            to_col += cells;
            if to_col == new_cols {
                to += 1;
                to_col = 0;
            }
            from_col += cells;
            if from_col >= length {
                from += 1;
                from_col = 0;
            }
            // A wide character does not end a row with its first half.
            if to_col == 0 && to != 0 && to < count && group.rows[to - 1].width(new_cols - 1) == 2 {
                group.copy((to, 0), (to - 1, new_cols - 1), 1);
                to_col = 1;
                group.rows[to - 1].clear(new_cols - 1, new_cols);
            }
        }
        if to < count {
            group.rows[to].clear(to_col, new_cols);
        }
        // Rows at the end that hold nothing go.
        let mut gone = 0;
        for index in (1..count).rev() {
            if index > to || trimmed(&group.rows[index].cells) == 0 {
                gone += 1;
            } else {
                break;
            }
        }
        for (index, row) in group.rows.iter().enumerate().take(count - gone) {
            store(term, y + index, row, group.hints);
        }
        if gone > 0 {
            remove.push((y + count - gone, gone));
        }
        y += count;
    }
    let Some((first, _)) = remove.first().copied() else {
        return;
    };
    // `reflowLargerCreateNewLayout` and `reflowLargerApplyNewLayout`: the rows that stay
    // close up, and those that went are left at the end.
    let mut next = 0;
    let mut removed = 0;
    let mut to = first;
    let mut from = first;
    while from < total {
        if next < remove.len() && remove[next].0 == from {
            let count = remove[next].1;
            lines.gone.push((from, from + count));
            removed += count;
            lines.shifts.push((from + count, -(removed as i64)));
            from += count;
            next += 1;
            continue;
        }
        swap(term, to, from);
        wrapped[to] = wrapped[from];
        to += 1;
        from += 1;
    }
    // `_reflowLargerAdjustViewport`: the screen comes down over the scrollback by the rows
    // that went, and where there is no scrollback left blank rows come in at the bottom.
    book.len = total - removed;
    let mut back = 0;
    for _ in 0..removed {
        if book.ybase == 0 {
            book.y = book.y.saturating_sub(1);
            if book.len < book.rows {
                book.len += 1;
            }
        } else {
            if book.ydisp == book.ybase {
                book.ydisp -= 1;
            }
            book.ybase -= 1;
            back += 1;
        }
    }
    book.saved = (book.saved - removed as i64).max(0);
    pull(term, back);
    wrapped.truncate(total - removed);
    for index in total - removed..book.len {
        blank(term, index);
        wrapped.push(false);
    }
}

/// `reflowSmallerGetNewLineLengths`: how long the rows of a wrapped line are at the new
/// width, a wide character that would be cut going to the next row whole.
fn new_lengths(group: &Group, old_cols: usize, new_cols: usize) -> Vec<usize> {
    let count = group.rows.len();
    let needed: usize = (0..count).map(|index| group.length(index, old_cols)).sum();
    let mut lengths = Vec::new();
    let mut from_col = 0;
    let mut from = 0;
    let mut available = 0;
    while available < needed {
        if needed - available < new_cols {
            lengths.push(needed - available);
            break;
        }
        from_col += new_cols;
        let length = group.length(from, old_cols);
        if from_col > length {
            from_col -= length;
            from += 1;
        }
        let wide = from < count && from_col > 0 && group.rows[from].width(from_col - 1) == 2;
        if wide {
            from_col -= 1;
        }
        let length = if wide { new_cols - 1 } else { new_cols };
        lengths.push(length);
        available += length;
    }
    lengths
}

/// The rows a wrapped line gained at a narrower width, and where they go.
struct Insert {
    /// The index the rows are put in at, the rows put in below it counted.
    start: usize,
    rows: Vec<Row>,
    hints: Hints,
}

/// `Buffer._reflowSmaller`, before the rows are made narrower: a line longer than the new
/// width goes on in rows put in after it.
fn smaller<L: EventListener>(
    term: &mut Crosswords<L>,
    new_cols: usize,
    (limit, start): (usize, u64),
    wrapped: &mut Vec<bool>,
    book: &mut Book,
    lines: &mut LineMap,
) {
    let old_cols = term.columns();
    let total = book.len;
    let rows = book.rows as i64;
    let max = book.max as i64;
    let mut inserts: Vec<Insert> = Vec::new();
    let mut inserted = 0;
    // From the last line up. xterm.js gives up rows at the end of the buffer on the way
    // (`lines.pop`), and still reads them when it comes to them.
    let mut y = total as i64 - 1;
    while y >= 0 {
        let last = y as usize;
        let fits = || {
            let row = term.grid.row(line(term, last));
            row.header().occ() <= new_cols || trimmed(row.cells()) <= new_cols
        };
        if !wrapped[last] && fits() {
            y -= 1;
            continue;
        }
        let mut start = last;
        while wrapped[start] && start > 0 {
            start -= 1;
        }
        let count = last - start + 1;
        y = start as i64 - 1;
        // The line the cursor is on is the program's to redraw. The cursor's line is counted
        // with what the lines below it gained, as xterm.js counts it.
        let cursor = book.ybase + book.y;
        if cursor >= start && cursor < start + count {
            continue;
        }
        let mut group = Group::load(term, start, count);
        let last_length = trimmed(&group.rows[count - 1].cells);
        let lengths = new_lengths(&group, old_cols, new_cols);
        if lengths.len() < count {
            // A line that needs fewer rows than it has (one row with nothing in it that
            // continues the row before): xterm.js leaves it as it is, and still counts the
            // saved cursor's line by the rows it "gained", which is one fewer.
            let gained = lengths.len() as i64 - count as i64;
            book.saved = (book.saved + gained).min(book.ybase as i64 + rows - 1);
            continue;
        }
        let add = lengths.len() - count;
        let trimmed_lines = if book.ybase == 0 && book.y + 1 != book.len {
            (book.y as i64 - max + add as i64).max(0)
        } else {
            (book.len as i64 - max + add as i64).max(0)
        };
        group.rows.resize(count + add, Row::blank(old_cols));
        // Copy the cells to where they go, from the end.
        let mut to = lengths.len() - 1;
        let mut to_col = lengths[to];
        let mut placed = true;
        if to_col == 0 {
            if to == 0 {
                placed = false;
            } else {
                to -= 1;
                to_col = lengths[to];
            }
        }
        let mut from = count as i64 - 1;
        let mut from_col = last_length;
        while placed && from >= 0 {
            let cells = from_col.min(to_col);
            group.copy(
                (to, to_col - cells),
                (from as usize, from_col - cells),
                cells,
            );
            to_col -= cells;
            if to_col == 0 {
                if to == 0 {
                    break;
                }
                to -= 1;
                to_col = lengths[to];
            }
            from_col -= cells;
            if from_col == 0 {
                from -= 1;
                from_col = group.length(from.max(0) as usize, old_cols);
            }
        }
        // The cell after a row's end is empty where a wide character went to the next row.
        for (index, length) in lengths.iter().enumerate() {
            if *length < new_cols {
                group.rows[index].clear(*length, *length + 1);
            }
        }
        for (index, row) in group.rows.iter().enumerate().take(count) {
            store(term, start + index, row, group.hints);
        }
        if add > 0 {
            inserts.push(Insert {
                start: start + count + inserted,
                rows: group.rows.split_off(count),
                hints: group.hints,
            });
            inserted += add;
        }
        // The viewport: the screen goes down by the rows the line gained, by rows below the
        // cursor that are given up for them while there is no scrollback yet.
        let mut adjustments = add as i64 - trimmed_lines;
        while adjustments > 0 {
            adjustments -= 1;
            if book.ybase == 0 {
                if (book.y as i64) < rows - 1 {
                    book.y += 1;
                    book.len -= 1;
                } else {
                    book.ybase += 1;
                    book.ydisp += 1;
                }
            } else if (book.ybase as i64) < max.min((book.len + inserted) as i64) - rows {
                if book.ybase == book.ydisp {
                    book.ydisp += 1;
                }
                book.ybase += 1;
            }
        }
        book.saved = (book.saved + add as i64).min(book.ybase as i64 + rows - 1);
    }
    if inserts.is_empty() {
        return;
    }
    // The rows go in, from the end, and what the buffer cannot hold leaves its top.
    let original = book.len;
    let all = original + inserted;
    let kept = all.min(book.max);
    let leaving = all - kept;
    push(
        term,
        all.saturating_sub(total),
        limit + all.saturating_sub(total),
    );
    wrapped.resize(all.max(total), false);
    let mut from = original as i64 - 1;
    let mut next = 0;
    let mut placed = 0;
    // xterm.js's index, which ends at the top of what the buffer holds; the row is that many
    // rows below the ones that leave.
    let mut index = kept as i64 - 1;
    let mut events: Vec<(usize, usize)> = Vec::new();
    while index >= 0 {
        if next < inserts.len() && inserts[next].start as i64 > from + placed as i64 {
            let insert = &inserts[next];
            for row in insert.rows.iter().rev() {
                // Rows the buffer has no place for are still written, to where its ring
                // takes an index below nought.
                let place = if index >= 0 {
                    Some(index as usize)
                } else {
                    stray(start, index, max)
                };
                if let Some(place) = place {
                    let slot = place + leaving;
                    store(term, slot, row, insert.hints);
                    wrapped[slot] = true;
                }
                index -= 1;
            }
            index += 1;
            events.push(((from + 1) as usize, insert.rows.len()));
            placed += insert.rows.len();
            next += 1;
        } else {
            if from < 0 {
                break;
            }
            let slot = index as usize + leaving;
            if next == inserts.len() && slot == from as usize {
                // Every row above is where it was.
                break;
            }
            swap(term, slot, from as usize);
            wrapped[slot] = wrapped[from as usize];
            from -= 1;
        }
        index -= 1;
    }
    // The markers: every line at or below rows that went in moves down by them.
    let mut shift = 0;
    for (at, count) in events.iter().rev() {
        shift += *count as i64;
        lines.shifts.push((*at, shift));
    }
    lines.trim = leaving;
    term.grid.update_history(limit);
    wrapped.truncate(all);
    wrapped.drain(..leaving);
    book.len = kept;
    // The screen is the last rows of the buffer.
    let history = term.history_size();
    if book.ybase < history {
        // Rows below the screen cannot be kept.
        let below = history - book.ybase;
        pull(term, below);
        wrapped.truncate(wrapped.len() - below);
        book.len -= below;
    } else if book.ybase > history {
        // xterm.js's screen reaches past the end of its buffer here: it counts one line too
        // few for a buffer that is full when the cursor is above its last line, and names
        // the fault itself ("the cursor position invariant ... can be violated during
        // reflow"). It keeps the cursor on a line it has, and so does the engine, whose
        // screen shows the lines xterm.js has for its rows and nothing in the rows below
        // them. What does not fit above the screen leaves the top.
        let short = book.ybase - history;
        book.y = book.y.min(book.len.saturating_sub(book.ybase + 1));
        let lost = short - limit.saturating_sub(history).min(short);
        push(term, short, limit);
        let rows = book.rows;
        for row in rows.saturating_sub(short)..rows {
            term.grid
                .raw
                .row_mut_discard(Line(row as i32))
                .reset(&Square::default());
        }
        wrapped.drain(..lost.min(wrapped.len()));
        wrapped.resize(wrapped.len() + short, false);
        book.len = book.len + short - lost;
        book.ybase -= lost;
        book.ydisp = book.ydisp.saturating_sub(lost);
        book.saved -= lost as i64;
        lines.trim += lost;
        term.grid.update_history(limit);
    }
}

/// Where xterm.js's ring of lines (`CircularList`) writes a line whose index is below nought:
/// the place `(start + index) % length`, as JavaScript counts it. Where that is no place of
/// the ring nothing is written. A wrapped line at the top of a full buffer that gains more
/// rows than the buffer has left for them has its first rows written this way, over the last
/// lines of the buffer when the ring does not start at its first place.
fn stray(start: u64, index: i64, length: i64) -> Option<usize> {
    let at = start as i64 + index;
    let place = if at >= 0 {
        at % length
    } else if at % length == 0 {
        0
    } else {
        return None;
    };
    Some((place - start as i64 % length).rem_euclid(length) as usize)
}

/// Before the engine makes the rows narrower: what is right of the new width goes, as
/// `BufferLine.resize` cuts it, and half a wide character with it.
fn cut<L: EventListener>(term: &mut Crosswords<L>, cols: usize) {
    let history = term.history_size() as i32;
    let rows = term.screen_lines() as i32;
    for index in -history..rows {
        let line = Line(index);
        if term.grid.header(line).occ() <= cols {
            continue;
        }
        let mut row = term.grid.raw.row_mut(line);
        let had_marks = row.has_marks();
        let (header, cells) = row.header_and_cells();
        cells[cols..].fill(Square::default());
        if cells[cols - 1].wide() == Wide::Wide {
            cells[cols - 1] = Square::default();
        }
        header.set_occ(cols);
        header.set_fill_tail(false);
        header.set_dirty(true);
        if had_marks {
            row.marks().truncate(cols);
        }
    }
}

/// Where the lines of the buffer went in a resize, by absolute line: xterm.js's markers
/// follow the rows that are put in and taken out and what leaves the top
/// (`Buffer.addMarker`).
pub(crate) struct LineMap {
    /// The absolute number of the buffer's first line before the resize.
    floor: u64,
    /// Lines that were taken out, by their place in the buffer: from, and up to.
    gone: Vec<(usize, usize)>,
    /// From which line on the lines moved, and by how many rows, in rising order.
    shifts: Vec<(usize, i64)>,
    /// How many lines left the top of the buffer.
    trim: usize,
}

impl LineMap {
    /// The absolute line a line is on now; `None` when it went away (a row emptied by joining
    /// a wrapped line, a line that left the top). A line that had left the buffer before the
    /// resize keeps its number.
    pub fn follow(&self, absolute: u64) -> Option<u64> {
        let Some(index) = absolute.checked_sub(self.floor) else {
            return Some(absolute);
        };
        let index = index as usize;
        let taken = self.gone.partition_point(|(_, end)| *end <= index);
        if self
            .gone
            .get(taken)
            .is_some_and(|(start, _)| *start <= index)
        {
            return None;
        }
        let moved = self.shifts.partition_point(|(from, _)| *from <= index);
        let shift = moved.checked_sub(1).map_or(0, |last| self.shifts[last].1);
        let line = index as i64 + shift;
        (line >= self.trim as i64).then(|| self.floor + line as u64)
    }
}
