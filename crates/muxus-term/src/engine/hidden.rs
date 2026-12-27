//! Cells right of the last column, which xterm.js keeps on the alternate screen.
//!
//! xterm.js cuts its lines to a narrower screen only where it rewraps them. The alternate
//! screen is not rewrapped, so a line of it stays as long as it was: what is right of the
//! screen is out of sight and still there. ICH, DECIC, SR and insert mode shift cells out to
//! it, DCH, DECDC and SL bring them back in, ECH, ED and DECALN reach it, and a wider screen
//! shows it again. A line made after the screen got narrower is as long as the screen (every
//! scroll brings in such lines), and at a wider screen every line is cut or filled to it.
//!
//! The engine's rows are as wide as the screen, so the rest of such a line is kept here. A row
//! says which rest is its own by a number it carries wherever a scroll takes it: among the
//! characters joined to its cells, at a column no screen has. A row the engine makes anew
//! carries none.

use std::collections::HashMap;

use rio_vt::crosswords::grid::{Dimensions, Grid};
use rio_vt::crosswords::pos::{Column, Line};
use rio_vt::crosswords::square::{ContentTag, Extras, Square, Wide};
use rio_vt::crosswords::style::Style;

use super::{cell_width, has_content};

/// The column a row's number is kept at.
const TAG: usize = u16::MAX as usize;
/// Numbers are characters of the private planes.
const FIRST: u32 = 0xF_0000;
const NUMBERS: u32 = 0x2_0000;

/// A cell outside the grid: with its style and what else the grid keeps in tables of its
/// own, whose numbers mean nothing once the grid has swept them, and with the characters
/// joined to it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Cell {
    square: Square,
    style: Option<Style>,
    extras: Option<Extras>,
    marks: Vec<char>,
}

impl Cell {
    /// A cell that needs none of the grid's tables: an empty one, with a color or without.
    pub fn plain(square: Square) -> Self {
        Self {
            square,
            style: None,
            extras: None,
            marks: Vec::new(),
        }
    }

    /// A cell of `grid`, with the characters joined to it.
    pub fn take(grid: &Grid<Square>, mut square: Square, marks: &[char]) -> Self {
        // Whether the row continues is the row's to say, not the cell's.
        square.set_wrapline(false);
        // The cell a wide character left empty at the end of its row is an empty cell.
        if square.wide() == Wide::LeadingSpacer {
            square.set_wide(Wide::Narrow);
        }
        let coded = square.content_tag() == ContentTag::Codepoint;
        let styled = coded && square.style_id() != Square::default().style_id();
        Self {
            square,
            style: styled.then(|| grid.style_of(&square)),
            extras: square
                .extras_id()
                .and_then(|id| grid.extras_table.get(id).cloned()),
            marks: if square.has_grapheme() {
                marks.to_vec()
            } else {
                Vec::new()
            },
        }
    }

    /// The cell as `grid` holds it, its style in the grid's own table.
    fn put(&self, grid: &mut Grid<Square>) -> Square {
        let mut square = self.square;
        if let Some(style) = self.style {
            // The pen is how a style gets into the table.
            let cursor = &mut grid.cursor;
            let pen = (cursor.pending_style, cursor.template);
            cursor.pending_style = style;
            cursor.style_dirty = true;
            grid.sync_template_style();
            square.set_style_id(grid.cursor.template.style_id());
            let cursor = &mut grid.cursor;
            (cursor.pending_style, cursor.template) = pen;
            cursor.style_dirty = true;
        }
        if self.square.extras_id().is_some() {
            let id = self.extras.clone().map(|extras| grid.alloc_extras(extras));
            square.set_extras_id(id.filter(|id| *id != 0));
        }
        square
    }

    fn width(&self) -> usize {
        cell_width(self.square)
    }

    fn content(&self) -> bool {
        has_content(self.square)
    }

    fn protected(&self) -> bool {
        self.square.content_tag() == ContentTag::Codepoint && self.square.is_protected()
    }
}

/// A whole line: the row on the screen and what is right of it. Changed as xterm.js changes
/// its `BufferLine`.
#[derive(Debug)]
pub(super) struct Whole {
    pub cells: Vec<Cell>,
}

impl Whole {
    /// `insertCells`: `count` cells of `fill` at `at`, the cells from there on move right
    /// and what moves past the end of the line goes. Half a wide character on either side of
    /// the cut, or at the end of the line, is an empty cell.
    pub fn insert(&mut self, at: usize, count: usize, fill: &Cell) {
        let length = self.cells.len();
        let at = at % length;
        if at > 0 && self.cells[at - 1].width() == 2 {
            self.cells[at - 1] = fill.clone();
        }
        if count < length - at {
            self.cells.truncate(length - count);
            self.cells
                .splice(at..at, std::iter::repeat_n(fill.clone(), count));
        } else {
            self.cells[at..].fill(fill.clone());
        }
        if self.cells[length - 1].width() == 2 {
            self.cells[length - 1] = fill.clone();
        }
    }

    /// `deleteCells`: `count` cells go at `at`, the cells after them move left and `fill`
    /// comes in at the end of the line.
    pub fn delete(&mut self, at: usize, count: usize, fill: &Cell) {
        let length = self.cells.len();
        let at = at % length;
        if count < length - at {
            self.cells.drain(at..at + count);
            self.cells.resize(length, fill.clone());
        } else {
            self.cells[at..].fill(fill.clone());
        }
        if at > 0 && self.cells[at - 1].width() == 2 {
            self.cells[at - 1] = fill.clone();
        }
        if self.cells[at].width() == 0 && !self.cells[at].content() {
            self.cells[at] = fill.clone();
        }
    }

    /// `replaceCells`: the cells from `start` up to `end` are `fill`, and so is half a wide
    /// character on either side of them. `selective` leaves protected cells as they are.
    pub fn replace(&mut self, start: usize, end: usize, fill: &Cell, selective: bool) {
        let length = self.cells.len();
        let kept = |cell: &Cell| selective && cell.protected();
        if start > 0
            && start <= length
            && self.cells[start - 1].width() == 2
            && !kept(&self.cells[start - 1])
        {
            self.cells[start - 1] = fill.clone();
        }
        if end > 0 && end < length && self.cells[end - 1].width() == 2 && !kept(&self.cells[end]) {
            self.cells[end] = fill.clone();
        }
        for cell in self.cells.iter_mut().take(end).skip(start) {
            if !(selective && cell.protected()) {
                *cell = fill.clone();
            }
        }
    }

    /// `fill`: every cell of the line is `fill`.
    pub fn fill(&mut self, fill: &Cell, selective: bool) {
        for cell in &mut self.cells {
            if !(selective && cell.protected()) {
                *cell = fill.clone();
            }
        }
    }
}

/// The number a row carries.
pub(super) fn number(grid: &Grid<Square>, line: Line) -> Option<u32> {
    let row = grid.row(line);
    if !row.header().has_marks() {
        return None;
    }
    let tag = row.marks().get(TAG).first()?;
    (*tag as u32).checked_sub(FIRST)
}

/// Have a row carry a number.
pub(super) fn carry(grid: &mut Grid<Square>, line: Line, number: u32) {
    let tag = char::from_u32(FIRST + number % NUMBERS).unwrap_or('\u{F0000}');
    grid.row_mut(line).marks().push(TAG, tag, true);
}

/// Take a row's number away: it is all of its line.
pub(super) fn forget(grid: &mut Grid<Square>, line: Line) {
    if grid.row(line).header().has_marks() {
        grid.row_mut(line).marks().remove(TAG);
    }
}

/// What is right of the screen, of every line that is longer than the screen is wide.
#[derive(Default)]
pub(super) struct Hidden {
    /// By the number the line's row carries.
    rests: HashMap<u32, Vec<Cell>>,
    next: u32,
}

impl Hidden {
    /// The whole line a row of the screen is the start of, and the number it carries: `None`
    /// for a row that is all of its line.
    pub fn whole(&self, grid: &Grid<Square>, row: i32) -> Option<(u32, Whole)> {
        let line = Line(row);
        let number = number(grid, line)?;
        let rest = self.rests.get(&number)?;
        let source = grid.row(line);
        let marks = source.marks();
        let mut cells: Vec<Cell> = source
            .cells()
            .iter()
            .enumerate()
            .map(|(col, square)| Cell::take(grid, *square, marks.get(col)))
            .collect();
        cells.extend(rest.iter().cloned());
        Some((number, Whole { cells }))
    }

    /// Write a whole line: its start to the row, the rest kept.
    pub fn store(&mut self, grid: &mut Grid<Square>, row: i32, number: u32, mut whole: Whole) {
        let cols = grid.columns();
        let rest = whole.cells.split_off(cols.min(whole.cells.len()));
        self.rests.insert(number, rest);
        write(grid, Line(row), 0, &whole.cells);
        carry(grid, Line(row), number);
    }

    /// The rest of the line a row starts, taken out of here.
    pub fn take(&mut self, grid: &Grid<Square>, line: Line) -> Option<Vec<Cell>> {
        self.rests.remove(&number(grid, line)?)
    }

    /// Keep the rest of the line a row starts.
    pub fn keep(&mut self, grid: &mut Grid<Square>, line: Line, rest: Vec<Cell>) {
        let number = self.next;
        self.next = (self.next + 1) % NUMBERS;
        self.rests.insert(number, rest);
        carry(grid, line, number);
    }

    /// Put another rest in the place of a line's.
    pub fn set_rest(&mut self, number: u32, rest: Vec<Cell>) {
        self.rests.insert(number, rest);
    }

    /// Cells shifted off the row are the first ones of its line's rest, and as many leave
    /// the line's end. Half a wide character at that end is an empty cell.
    pub fn shift_in(&mut self, number: u32, cells: Vec<Cell>, fill: &Cell) {
        let Some(rest) = self.rests.get_mut(&number) else {
            return;
        };
        let length = rest.len();
        rest.splice(0..0, cells);
        rest.truncate(length);
        if let Some(last) = rest.last_mut()
            && last.width() == 2
        {
            *last = fill.clone();
        }
    }

    /// Whether a character is in the rest of the line a row starts.
    pub fn has_text(&self, grid: &Grid<Square>, row: i32) -> bool {
        number(grid, Line(row))
            .and_then(|number| self.rests.get(&number))
            .is_some_and(|rest| rest.iter().any(Cell::content))
    }
}

/// Write cells to a row from column `from` on, the characters joined to them too.
pub(super) fn write(grid: &mut Grid<Square>, line: Line, from: usize, cells: &[Cell]) {
    let cols = grid.columns();
    let squares: Vec<Square> = cells.iter().map(|cell| cell.put(grid)).collect();
    let plain = Square::default().style_id();
    let styled = squares
        .iter()
        .any(|square| square.content_tag() == ContentTag::Codepoint && square.style_id() != plain);
    let extras = squares.iter().any(|square| square.extras_id().is_some());
    let mut target = grid.row_mut(line);
    let marks = target.marks();
    marks.clear_range(from, (from + cells.len()).min(cols));
    for (index, cell) in cells.iter().enumerate() {
        if from + index < cols {
            for (nth, mark) in cell.marks.iter().enumerate() {
                marks.push(from + index, *mark, nth == 0);
            }
        }
    }
    for (index, square) in squares.into_iter().enumerate() {
        if from + index < cols {
            target[Column(from + index)] = square;
        }
    }
    target.or_has_styles(styled);
    target.or_has_extras(extras);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &str) -> Whole {
        let mut cells = Vec::new();
        for c in text.chars() {
            let mut square = Square::default();
            match c {
                '.' => {}
                '<' => square.set_wide(Wide::Spacer),
                c if c >= '\u{2e80}' => {
                    square.set_c(c);
                    square.set_wide(Wide::Wide);
                }
                c => square.set_c(c),
            }
            cells.push(Cell::plain(square));
        }
        Whole { cells }
    }

    fn text(whole: &Whole) -> String {
        whole
            .cells
            .iter()
            .map(|cell| match (cell.width(), cell.content()) {
                (0, _) => '<',
                (_, false) => '.',
                _ => cell.square.c(),
            })
            .collect()
    }

    fn fill() -> Cell {
        Cell::plain(Square::default())
    }

    #[test]
    fn cells_are_inserted_as_xterm_js_inserts_them() {
        let mut whole = line("abcdef");
        whole.insert(2, 2, &fill());
        assert_eq!(text(&whole), "ab..cd");
        // More than the line has room for: all of it from there on.
        whole.insert(4, 9, &fill());
        assert_eq!(text(&whole), "ab....");
        // Inside a wide character: its left half goes, the right half moves along. And one
        // that is cut at the end of the line goes.
        let mut whole = line("中<ab中<");
        whole.insert(1, 1, &fill());
        assert_eq!(text(&whole), "..<ab.");
    }

    #[test]
    fn cells_are_deleted_as_xterm_js_deletes_them() {
        let mut whole = line("abcdef");
        whole.delete(1, 2, &fill());
        assert_eq!(text(&whole), "adef..");
        whole.delete(2, 9, &fill());
        assert_eq!(text(&whole), "ad....");
        // The right half of a wide character that comes to stand at the cut is an empty
        // cell, and so is a left half before it.
        let mut whole = line("a中<中<b");
        whole.delete(2, 2, &fill());
        assert_eq!(text(&whole), "a..b..");
    }

    #[test]
    fn cells_are_erased_as_xterm_js_erases_them() {
        let mut whole = line("abcdef");
        whole.replace(1, 3, &fill(), false);
        assert_eq!(text(&whole), "a..def");
        // Half a wide character on either side goes with them.
        let mut whole = line("中<ab中<c");
        whole.replace(1, 5, &fill(), false);
        assert_eq!(text(&whole), "......c");
        // Up to past the end of the line.
        let mut whole = line("abc");
        whole.replace(2, 9, &fill(), false);
        assert_eq!(text(&whole), "ab.");
        whole.fill(&fill(), false);
        assert_eq!(text(&whole), "...");
    }

    #[test]
    fn protected_cells_stay_in_a_selective_erase() {
        let mut whole = line("abcd");
        whole.cells[1].square.set_protected(true);
        whole.replace(0, 4, &fill(), true);
        assert_eq!(text(&whole), ".b..");
        whole.fill(&fill(), true);
        assert_eq!(text(&whole), ".b..");
        whole.fill(&fill(), false);
        assert_eq!(text(&whole), "....");
    }
}
