//! Find in a terminal (`client/src/terminal/find.ts`): a search of our own over the
//! scrollback, from its end. The newest match is the one a person wants, so the search starts
//! there and Enter goes up; the matches are marked and counted, and the current one is selected.
//!
//! [`Find`] holds the state of one terminal's search. It reads and moves the terminal through
//! a [`FindTerminal`]: the emulator with the selection its view keeps. Output is not searched
//! as it arrives: the view calls [`Find::on_output`] and, once the output has rested for
//! [`SETTLE`], [`Find::after_output`].

use std::time::Duration;

use crate::buffer::{CellText, TextBuffer};
use crate::keywords::{KeywordMatcher, find_keyword_matches, keyword_pattern_compiles};
use crate::selection::{BufferPoint, Selection, SelectionMode};
use crate::terminal::Emulator;

/// The newest matches are marked and counted, and no more: a single letter may be on every line.
pub const MAX_FIND_MATCHES: usize = 1000;

/// How long output has to rest before its matches are marked.
pub const SETTLE: Duration = Duration::from_millis(200);

/// The colors of a match and of the current one (`MATCH_COLORS`, `CURRENT_COLORS`).
pub const MATCH_BACKGROUND: &str = "#594b24";
pub const MATCH_OVERVIEW_RULER: &str = "#d7b84b";
pub const CURRENT_MATCH_BACKGROUND: &str = "#b77b23";
pub const CURRENT_MATCH_OVERVIEW_RULER: &str = "#ffb74d";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FindOptions {
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub regex: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FindResult {
    /// Which of the counted matches is the current one, from the top; `None` for none of them.
    pub index: Option<usize>,
    pub count: usize,
}

/// A match: its first cell and the cells it takes. It may go on in the rows below.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FindMatch {
    pub row: usize,
    pub column: usize,
    pub cells: usize,
}

impl FindMatch {
    fn place(&self) -> BufferPoint {
        BufferPoint::new(self.row, self.column)
    }
}

/// The part of a marked match on one row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FindMark {
    pub row: usize,
    pub column: usize,
    pub width: usize,
    /// The current match, drawn over the others.
    pub current: bool,
    /// Shown in the overview ruler: the first match of a row, and the current one.
    pub in_ruler: bool,
}

/// Whether there is something to search for. A pattern may not be finished yet.
pub fn can_search_for(query: &str, regex: bool) -> bool {
    !query.is_empty() && !(regex && !keyword_pattern_compiles(query))
}

/// The terminal Find works on: the emulator and the selection its view keeps.
pub struct FindTerminal<'a> {
    pub emulator: &'a mut Emulator,
    pub selection: &'a mut Option<Selection>,
}

impl FindTerminal<'_> {
    /// What is selected, start inclusive and end exclusive. A click that selected nothing is
    /// no selection.
    fn selection_range(&self) -> Option<(BufferPoint, BufferPoint)> {
        let selection = self.selection.as_ref()?;
        if selection.is_empty(&*self.emulator) {
            return None;
        }
        selection.range(&*self.emulator)
    }

    fn has_selection(&self) -> bool {
        self.selection_range().is_some()
    }

    /// The selection by the lines it is on, so that it is known again after lines were trimmed.
    fn selection_key(&self) -> Option<(u64, usize, u64, usize)> {
        let (start, end) = self.selection_range()?;
        Some((
            self.emulator.absolute_line(start.line),
            start.col,
            self.emulator.absolute_line(end.line),
            end.col,
        ))
    }

    /// Select `cells` cells from `start`, over the rows below where they do not fit in one.
    pub fn select(&mut self, start: BufferPoint, cells: usize) {
        let cols = self.emulator.cols().max(1);
        let end = start.line * cols + start.col + cells;
        let (end_row, end_col) = (end / cols, end % cols);
        // An end on a row boundary stays on the row it ends.
        let end = if end_col == 0 && end_row > start.line {
            BufferPoint::new(end_row - 1, cols)
        } else {
            BufferPoint::new(end_row, end_col)
        };
        let mut selection = Selection::begin(&*self.emulator, SelectionMode::Normal, start)
            .expect("a normal selection begins anywhere");
        selection.extend(&*self.emulator, end);
        *self.selection = Some(selection);
    }

    pub fn clear_selection(&mut self) {
        *self.selection = None;
    }
}

struct Query<'a> {
    text: &'a str,
    options: FindOptions,
}

impl KeywordMatcher for Query<'_> {
    fn keyword(&self) -> &str {
        self.text
    }
    fn case_sensitive(&self) -> bool {
        self.options.case_sensitive
    }
    fn whole_word(&self) -> bool {
        self.options.whole_word
    }
    fn regex(&self) -> bool {
        self.options.regex
    }
}

struct PrintedLine {
    first_row: usize,
    rows: Vec<String>,
}

/// Where the line that was printed to this row begins. A long one takes several rows.
fn line_start<B: TextBuffer + ?Sized>(buffer: &B, mut row: usize) -> usize {
    while row > 0 && buffer.is_wrapped(row) {
        row -= 1;
    }
    row
}

fn printed_line<B: TextBuffer + ?Sized>(buffer: &B, row: usize) -> PrintedLine {
    let first_row = line_start(buffer, row);
    let mut rows = Vec::new();
    loop {
        // Blank cells at the end are left out; the spaces somebody printed are text.
        rows.push(
            buffer
                .line_string(first_row + rows.len())
                .unwrap_or_default(),
        );
        let next = first_row + rows.len();
        if next >= buffer.length() || !buffer.is_wrapped(next) {
            break;
        }
    }
    PrintedLine { first_row, rows }
}

/// The matches of a line from left to right, with the cells they are in.
fn matches_in<B: TextBuffer + ?Sized>(
    buffer: &B,
    line: &PrintedLine,
    query: &str,
    options: FindOptions,
) -> Vec<FindMatch> {
    let text = line.rows.concat();
    let rules = [Query {
        text: query,
        options,
    }];
    let matches = find_keyword_matches(&text, &rules, usize::MAX);
    if matches.is_empty() {
        return Vec::new();
    }
    let per_row = buffer.cols().max(1);
    let rows = &line.rows;
    let mut index = 0;
    let mut row_start = 0;
    let mut cells: Option<(usize, Vec<CellText>)> = None;
    // Counts the cells from the start of the line. The offsets asked for only go up.
    let mut cell_at = |offset: usize| -> (usize, usize) {
        while index < rows.len() - 1 && offset >= row_start + rows[index].len() {
            row_start += rows[index].len();
            index += 1;
        }
        if cells.as_ref().is_none_or(|(row, _)| *row != index) {
            cells = Some((
                index,
                buffer
                    .line_cells(line.first_row + index)
                    .unwrap_or_default(),
            ));
        }
        let row_cells = &cells.as_ref().expect("the row's cells were read").1;
        let mut column = 0;
        let mut passed = row_start;
        let mut width = 1;
        while column < row_cells.len() {
            let cell = &row_cells[column];
            width = usize::from(cell.width);
            // The second half of a wide character has no text of its own.
            if cell.width > 0 {
                passed += cell.text.len().max(1);
            }
            if passed > offset {
                break;
            }
            column += 1;
        }
        let start = index * per_row + column;
        (start, start + width)
    };
    matches
        .iter()
        .map(|found| {
            let (start, _) = cell_at(found.start);
            let (_, end) = cell_at(found.end - 1);
            FindMatch {
                row: line.first_row + start / per_row,
                column: start % per_row,
                cells: end.saturating_sub(start),
            }
        })
        .collect()
}

/// A marked match, by the line it is on: it stays there while lines above it are trimmed.
#[derive(Debug, Clone, Copy)]
struct Found {
    line: u64,
    column: usize,
    cells: usize,
}

/// The current match: where its line begins, how many cells further it is, and how many it
/// takes. The marker goes along with the line, also when that is wrapped anew.
#[derive(Debug, Clone, Copy)]
struct Current {
    line: u64,
    cells: usize,
    length: usize,
    alternate: bool,
}

/// What Find does in a terminal: it marks the matches, and goes from one to the next and
/// selects it.
#[derive(Debug, Default)]
pub struct Find {
    query: String,
    options: FindOptions,
    open: bool,
    /// The matches that are marked, from the top.
    found: Vec<Found>,
    /// The screen they were found on: a full-screen program has lines of its own.
    found_alternate: bool,
    /// Something was printed since they were marked, so they may be somewhere else by now.
    outdated: bool,
    /// The terminal has a new size, and its view has dropped the selection.
    resized: bool,
    current: Option<Current>,
    /// Where the cursor was when Find was closed.
    closed_at: Option<u64>,
    /// The selection Find made last. While it is still the selection, the selection is the
    /// current match and not a person's.
    own_selection: Option<(u64, usize, u64, usize)>,
    result: FindResult,
}

impl Find {
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether Find is open on a word: its matches are marked.
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// The current match's number and how many are counted.
    pub fn result(&self) -> FindResult {
        self.result
    }

    /// Whether the selection is the current match, which Find selected.
    pub fn selected(&self, term: &FindTerminal) -> bool {
        self.own_selection.is_some() && self.own_selection == term.selection_key()
    }

    fn found_matches<'a>(
        &'a self,
        emulator: &'a Emulator,
    ) -> impl DoubleEndedIterator<Item = FindMatch> + 'a {
        let shown = self.found_alternate == emulator.is_alt_screen();
        self.found.iter().filter_map(move |found| {
            let row = emulator.buffer_line(found.line).filter(|_| shown)?;
            Some(FindMatch {
                row,
                column: found.column,
                cells: found.cells,
            })
        })
    }

    fn newest_found(&self, emulator: &Emulator) -> Option<FindMatch> {
        self.found_matches(emulator).next_back()
    }

    /// From the newest match to the oldest, or from the one above a place: the first of them.
    fn upwards(&self, emulator: &Emulator, from: Option<BufferPoint>) -> Option<FindMatch> {
        let mut row = from.map_or(emulator.length(), |place| {
            (place.line + 1).min(emulator.length())
        });
        while row > 0 {
            let line = printed_line(emulator, row - 1);
            let found = matches_in(emulator, &line, &self.query, self.options)
                .into_iter()
                .rev()
                .find(|found| from.is_none_or(|from| found.place() < from));
            if found.is_some() {
                return found;
            }
            row = line.first_row;
        }
        None
    }

    /// From the oldest match to the newest, or from the one below a place: the first of them.
    fn downwards(&self, emulator: &Emulator, from: Option<BufferPoint>) -> Option<FindMatch> {
        let mut row = from.map_or(0, |place| place.line);
        while row < emulator.length() {
            let line = printed_line(emulator, row);
            let found = matches_in(emulator, &line, &self.query, self.options)
                .into_iter()
                .find(|found| from.is_none_or(|from| from < found.place()));
            if found.is_some() {
                return found;
            }
            row = line.first_row + line.rows.len();
        }
        None
    }

    /// The match at a place, or one further right in the same line, or the next one up.
    fn nearest(&self, emulator: &Emulator, place: BufferPoint) -> Option<FindMatch> {
        let row = place.line.min(emulator.length().saturating_sub(1));
        let line = printed_line(emulator, row);
        matches_in(emulator, &line, &self.query, self.options)
            .into_iter()
            .find(|found| found.place() >= place)
            .or_else(|| self.upwards(emulator, Some(place)))
            .or_else(|| self.newest_found(emulator))
    }

    fn mark_all(&mut self, emulator: &Emulator) {
        self.outdated = false;
        let mut found = Vec::new();
        let mut row = emulator.length();
        'lines: while row > 0 {
            let line = printed_line(emulator, row - 1);
            for matched in matches_in(emulator, &line, &self.query, self.options)
                .into_iter()
                .rev()
            {
                found.push(Found {
                    line: emulator.absolute_line(matched.row),
                    column: matched.column,
                    cells: matched.cells,
                });
                if found.len() == MAX_FIND_MATCHES {
                    break 'lines;
                }
            }
            row = line.first_row;
        }
        found.reverse();
        self.found = found;
        self.found_alternate = emulator.is_alt_screen();
    }

    fn current_place(&self, emulator: &Emulator) -> Option<BufferPoint> {
        let current = self.current.as_ref()?;
        if current.alternate != emulator.is_alt_screen() {
            return None;
        }
        let line = emulator.marker_line(current.line)?;
        let cols = emulator.cols().max(1);
        Some(BufferPoint::new(
            line + current.cells / cols,
            current.cells % cols,
        ))
    }

    /// Where the search goes on: at what is selected, by Find or by hand, or else at the
    /// current match.
    fn here(&self, term: &FindTerminal) -> Option<BufferPoint> {
        term.selection_range()
            .map(|(start, _)| start)
            .or_else(|| self.current_place(term.emulator))
    }

    fn report(&mut self, emulator: &Emulator) {
        let index = self.current_place(emulator).and_then(|place| {
            self.found_matches(emulator)
                .position(|found| found.place() == place)
        });
        self.result = FindResult {
            index,
            count: self.found.len(),
        };
    }

    fn select(&mut self, term: &mut FindTerminal, matched: Option<FindMatch>) {
        match matched {
            Some(matched) => {
                term.select(matched.place(), matched.cells);
                self.own_selection = term.selection_key();
            }
            None => {
                term.clear_selection();
                self.own_selection = None;
            }
        }
    }

    fn forget_current(&mut self, emulator: &mut Emulator) {
        if let Some(current) = self.current.take() {
            emulator.dispose_marker(current.line);
        }
    }

    fn make_current(&mut self, emulator: &mut Emulator, matched: Option<FindMatch>) {
        self.forget_current(emulator);
        if let Some(matched) = matched {
            let first_row = line_start(emulator, matched.row);
            self.current = Some(Current {
                line: emulator.register_marker(first_row),
                cells: (matched.row - first_row) * emulator.cols() + matched.column,
                length: matched.cells,
                alternate: emulator.is_alt_screen(),
            });
        }
        self.report(emulator);
    }

    fn go_to(&mut self, term: &mut FindTerminal, matched: Option<FindMatch>) {
        self.make_current(term.emulator, matched);
        self.select(term, matched);
        let Some(matched) = matched else {
            return;
        };
        let top = term.emulator.viewport_top();
        let rows = term.emulator.rows();
        if matched.row >= top && matched.row < top + rows {
            return;
        }
        term.emulator
            .scroll_lines(matched.row as isize - top as isize - (rows / 2) as isize);
    }

    /// Something was printed. True while Find is open: the matches are marked again once the
    /// output has rested for [`SETTLE`], with [`Find::after_output`].
    pub fn on_output(&mut self) -> bool {
        if !self.open {
            return false;
        }
        self.outdated = true;
        true
    }

    /// The terminal has another size. As [`Find::on_output`], and the match keeps its place.
    pub fn on_resize(&mut self) -> bool {
        self.resized = self.open;
        self.on_output()
    }

    /// The output has settled: mark what is there now, and stay on the match.
    pub fn after_output(&mut self, term: &mut FindTerminal) {
        if !self.open {
            return;
        }
        let at_bottom = term.emulator.display_offset() == 0;
        // Whoever typed in the terminal has left the match, unless they read further up.
        let place = if self.resized || term.has_selection() || !at_bottom {
            self.current_place(term.emulator)
        } else {
            None
        };
        self.mark_all(term.emulator);
        let matched = match place {
            Some(place) if !self.found.is_empty() => self.nearest(term.emulator, place),
            _ => self.newest_found(term.emulator),
        };
        // A pattern may take more or less than before, once its line went on or was drawn anew.
        let stays = !self.resized
            && matches!((matched, place), (Some(matched), Some(place))
                if matched.place() == place
                    && self.current.is_some_and(|current| current.length == matched.cells));
        self.resized = false;
        if stays {
            self.report(term.emulator);
            return;
        }
        let selected = self.selected(term);
        self.make_current(term.emulator, matched);
        if selected {
            self.select(term, matched);
        }
    }

    /// Search for what the field says now. A word that goes on from the last one is looked for
    /// from the current match on, or from where Find was closed, unless more has been printed
    /// since and nobody reads further up. Any other starts at the newest match.
    pub fn start(&mut self, term: &mut FindTerminal, query: &str, options: FindOptions) {
        let cursor_row = term.emulator.cursor().line;
        let passed = self.closed_at.is_some_and(|marker| {
            term.emulator.display_offset() == 0
                && term.emulator.marker_line(marker) != Some(cursor_row)
        });
        if let Some(marker) = self.closed_at.take() {
            term.emulator.dispose_marker(marker);
        }
        let goes_on = !self.query.is_empty() && query.starts_with(&self.query);
        if !goes_on {
            self.select(term, None);
        }
        if !goes_on || passed {
            self.forget_current(term.emulator);
        }
        self.open = true;
        self.query = query.to_string();
        self.options = options;
        let place = self.here(term);
        self.mark_all(term.emulator);
        let matched = match place {
            Some(place) if !self.found.is_empty() => self.nearest(term.emulator, place),
            _ => self.newest_found(term.emulator),
        };
        self.go_to(term, matched);
    }

    /// Go up to the next match. After the oldest comes the newest.
    pub fn older(&mut self, term: &mut FindTerminal) {
        if !self.open {
            return;
        }
        if self.outdated {
            self.mark_all(term.emulator);
        }
        let matched = self
            .here(term)
            .and_then(|place| self.upwards(term.emulator, Some(place)))
            .or_else(|| self.newest_found(term.emulator));
        self.go_to(term, matched);
    }

    /// Go down to the next match. After the newest comes the oldest.
    pub fn newer(&mut self, term: &mut FindTerminal) {
        if !self.open {
            return;
        }
        if self.outdated {
            self.mark_all(term.emulator);
        }
        let matched = self
            .here(term)
            .and_then(|place| self.downwards(term.emulator, Some(place)))
            .or_else(|| self.downwards(term.emulator, None));
        self.go_to(term, matched);
    }

    /// Take the marks away, but remember the place.
    pub fn clear(&mut self, term: &mut FindTerminal) {
        if !self.open {
            return;
        }
        self.open = false;
        self.resized = false;
        self.outdated = false;
        self.found.clear();
        if self.current.is_some() {
            let cursor_row = term.emulator.cursor().line;
            self.closed_at = Some(term.emulator.register_marker(cursor_row));
        }
        if self.selected(term) {
            self.select(term, None);
        }
        self.report(term.emulator);
    }

    /// What is marked, from the top: every match and, over them, the current one. A match that
    /// does not fit in its row goes on in the next.
    pub fn marks(&self, emulator: &Emulator) -> Vec<FindMark> {
        if !self.open {
            return Vec::new();
        }
        let cols = emulator.cols().max(1);
        let mut marks = Vec::new();
        let mut part = |matched: FindMatch, current: bool, in_ruler: bool| {
            let (mut row, mut column, mut left) = (matched.row, matched.column, matched.cells);
            while left > 0 {
                let width = left.min(cols.saturating_sub(column)).max(1);
                left -= width.min(left);
                marks.push(FindMark {
                    row,
                    column,
                    width,
                    current,
                    in_ruler,
                });
                row += 1;
                column = 0;
            }
        };
        let mut ruler_row = None;
        for found in self.found_matches(emulator) {
            part(found, false, ruler_row != Some(found.row));
            ruler_row = Some(found.row);
        }
        if let (Some(place), Some(current)) = (self.current_place(emulator), self.current) {
            part(
                FindMatch {
                    row: place.line,
                    column: place.col,
                    cells: current.length,
                },
                true,
                true,
            );
        }
        marks
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffer::translate_to_string;
    use crate::palette::terminal_scheme;
    use crate::terminal::EmulatorConfig;

    const PLAIN: FindOptions = FindOptions {
        case_sensitive: false,
        whole_word: false,
        regex: false,
    };
    const PATTERN: FindOptions = FindOptions {
        regex: true,
        ..PLAIN
    };
    const WORDS: FindOptions = FindOptions {
        whole_word: true,
        ..PLAIN
    };

    /// A terminal with Find attached, and the selection its view would keep.
    struct Test {
        emulator: Emulator,
        selection: Option<Selection>,
        find: Find,
    }

    impl Test {
        fn new(cols: u16, rows: u16) -> Self {
            Self {
                emulator: Emulator::new(
                    EmulatorConfig {
                        cols,
                        rows,
                        scrollback: 5000,
                    },
                    &terminal_scheme(None, &[]).theme,
                ),
                selection: None,
                find: Find::new(),
            }
        }

        fn with<T>(&mut self, run: impl FnOnce(&mut Find, &mut FindTerminal) -> T) -> T {
            let mut term = FindTerminal {
                emulator: &mut self.emulator,
                selection: &mut self.selection,
            };
            run(&mut self.find, &mut term)
        }

        /// Print, without waiting for the output to settle.
        fn print(&mut self, data: &str) {
            self.emulator.write(data.as_bytes());
            self.find.on_output();
        }

        /// Print, and let the output settle.
        fn show(&mut self, data: &str) {
            self.print(data);
            self.with(|find, term| find.after_output(term));
        }

        fn start(&mut self, query: &str, options: FindOptions) {
            self.with(|find, term| find.start(term, query, options));
        }

        fn older(&mut self) {
            self.with(|find, term| find.older(term));
        }

        fn newer(&mut self) {
            self.with(|find, term| find.newer(term));
        }

        fn clear(&mut self) {
            self.with(|find, term| find.clear(term));
        }

        fn selected(&mut self) -> bool {
            self.with(|find, term| find.selected(term))
        }

        /// A person selects.
        fn select(&mut self, column: usize, row: usize, cells: usize) {
            self.with(|_, term| term.select(BufferPoint::new(row, column), cells));
        }

        /// Where the selection starts, as (column, row).
        fn selection_start(&self) -> Option<(usize, usize)> {
            let range = self.selection.as_ref()?.range(&self.emulator)?;
            Some((range.0.col, range.0.line))
        }

        /// The text that is selected, with its row.
        fn at(&self) -> Option<String> {
            let selection = self.selection.as_ref()?;
            let (start, _) = selection.range(&self.emulator)?;
            Some(format!(
                "{}: {}",
                start.line,
                selection.text(&self.emulator, "\n")
            ))
        }

        /// "2/5", or "-/1000" for a match that is not among the counted ones.
        fn count(&self) -> String {
            let result = self.find.result();
            match result.index {
                Some(index) => format!("{}/{}", index + 1, result.count),
                None => format!("-/{}", result.count),
            }
        }

        /// What is marked, from the top. The current match is in brackets.
        fn marked(&self) -> Vec<String> {
            let mut marks = self.find.marks(&self.emulator);
            marks.sort_by_key(|mark| (mark.row, mark.column, mark.current));
            marks
                .iter()
                .map(|mark| {
                    let cells = self.emulator.line_cells(mark.row).unwrap_or_default();
                    let mut cells = cells;
                    while cells.len() < self.emulator.cols() {
                        cells.push(CellText::blank());
                    }
                    let text = translate_to_string(
                        &cells,
                        false,
                        mark.column,
                        Some(mark.column + mark.width),
                    );
                    if mark.current {
                        format!("[{text}]")
                    } else {
                        text
                    }
                })
                .collect()
        }
    }

    fn new_find() -> Test {
        Test::new(40, 10)
    }

    #[test]
    fn starts_at_the_newest_match_goes_up_from_there_and_starts_over() {
        let mut test = new_find();
        test.show("error one\r\nfine\r\nan Error, two errors\r\n$ ");
        test.start("error", PLAIN);
        assert_eq!(test.at().as_deref(), Some("2: error"));
        assert_eq!(test.count(), "3/3");
        assert_eq!(test.marked(), ["error", "Error", "error", "[error]"]);
        test.older();
        assert_eq!(test.at().as_deref(), Some("2: Error"));
        test.older();
        assert_eq!(test.at().as_deref(), Some("0: error"));
        assert_eq!(test.count(), "1/3");
        test.older();
        assert_eq!(test.count(), "3/3");
        test.newer();
        assert_eq!(test.count(), "1/3");
        test.newer();
        assert_eq!(test.count(), "2/3");
    }

    #[test]
    fn takes_all_that_a_pattern_matches_also_on_the_way_up() {
        let mut test = new_find();
        test.show("port 12345 open\r\nport 678 and 9012\r\n$ ");
        test.start(r"\d+", PATTERN);
        let mut seen = vec![test.at().unwrap()];
        for _ in 0..3 {
            test.older();
            seen.push(test.at().unwrap());
        }
        assert_eq!(seen, ["1: 9012", "1: 678", "0: 12345", "1: 9012"]);
        test.start(r"\d*", PATTERN);
        assert_eq!(test.count(), "3/3");
    }

    #[test]
    fn finds_a_whole_word_behind_and_before_one_that_only_contains_it() {
        let mut test = new_find();
        test.show("eth10 eth1\r\neth1 eth10\r\n$ ");
        test.start("eth1", WORDS);
        assert_eq!(test.at().as_deref(), Some("1: eth1"));
        assert_eq!(test.count(), "2/2");
        test.older();
        assert_eq!(test.at().as_deref(), Some("0: eth1"));
        assert_eq!(test.selection_start().map(|start| start.0), Some(6));
    }

    #[test]
    fn knows_where_a_match_is_behind_wide_characters_and_in_a_line_of_several_rows() {
        let mut test = Test::new(10, 10);
        test.show("日本語 err 🙂漢 err\r\n123456789日error\r\n$ ");
        test.start("err", PLAIN);
        // The wide character did not fit in the last cell of its row.
        assert_eq!(test.at().as_deref(), Some("3: err"));
        assert_eq!(test.selection_start().map(|start| start.0), Some(2));
        test.older();
        assert_eq!(test.at().as_deref(), Some("1: err"));
        // With the Unicode 11 widths a tab has, the emoji takes two cells (the TypeScript test
        // runs xterm with its Unicode 6 table, where it takes one).
        assert_eq!(test.selection_start().map(|start| start.0), Some(6));
        test.older();
        assert_eq!(test.at().as_deref(), Some("0: err"));
        assert_eq!(test.selection_start().map(|start| start.0), Some(7));

        test.start("9日error", PLAIN);
        assert_eq!(test.at().as_deref(), Some("2: 9日error"));
        assert_eq!(test.marked(), ["9 ", "[9 ]", "日error", "[日error]"]);
    }

    #[test]
    fn marks_and_counts_the_newest_matches_where_there_are_too_many() {
        let mut test = new_find();
        let lines: Vec<String> = (0..MAX_FIND_MATCHES + 200)
            .map(|line| format!("line {line}"))
            .collect();
        test.show(&lines.join("\r\n"));
        test.start("line", PLAIN);
        assert_eq!(
            test.count(),
            format!("{MAX_FIND_MATCHES}/{MAX_FIND_MATCHES}")
        );
        assert_eq!(test.at(), Some(format!("{}: line", MAX_FIND_MATCHES + 199)));
        test.newer();
        assert_eq!(test.at().as_deref(), Some("0: line"));
        assert_eq!(test.count(), format!("-/{MAX_FIND_MATCHES}"));
    }

    #[test]
    fn says_when_there_is_no_match_and_leaves_nothing_marked() {
        let mut test = new_find();
        test.show("error\r\n$ ");
        test.start("err", PLAIN);
        test.start("errand", PLAIN);
        assert_eq!(test.at(), None);
        assert_eq!(test.count(), "-/0");
        test.older();
        test.newer();
        assert!(test.marked().is_empty());
    }

    #[test]
    fn goes_on_from_the_current_match_for_a_longer_word_and_starts_anew_for_another_one() {
        let mut test = new_find();
        test.show("error one\r\nerr two\r\nwarn error\r\n$ ");
        test.start("err", PLAIN);
        test.older();
        assert_eq!(test.at().as_deref(), Some("1: err"));
        test.start("error", PLAIN);
        assert_eq!(test.at().as_deref(), Some("0: error"));
        test.start("erro", PLAIN);
        assert_eq!(test.at().as_deref(), Some("2: erro"));
        // The nearest one is further right in the same line.
        test.start("r", PLAIN);
        test.older();
        test.older();
        test.older();
        assert_eq!(test.selection_start(), Some((2, 2)));
        test.start("rr", PLAIN);
        assert_eq!(test.selection_start(), Some((6, 2)));
    }

    #[test]
    fn goes_on_from_the_match_it_was_closed_on() {
        let mut test = new_find();
        test.show("error 1\r\nerror 2\r\nerror 3\r\n$ ");
        test.start("error", PLAIN);
        test.older();
        test.clear();
        assert_eq!(test.at(), None);
        assert!(test.marked().is_empty());
        assert_eq!(test.count(), "-/0");
        test.start("error", PLAIN);
        assert_eq!(test.at().as_deref(), Some("1: error"));

        // Unless something else is selected by now.
        test.clear();
        test.select(0, 0, 3);
        test.start("error", PLAIN);
        assert_eq!(test.at().as_deref(), Some("0: error"));

        // Or another word is wanted.
        test.clear();
        test.start("err", PLAIN);
        assert_eq!(test.at().as_deref(), Some("2: err"));
    }

    #[test]
    fn starts_at_the_newest_match_once_more_was_printed_unless_one_reads_further_up() {
        let mut test = Test::new(40, 4);
        test.show("error 1\r\nerror 2\r\nerror 3\r\n");
        test.start("error", PLAIN);
        test.older();
        test.clear();
        test.show("error 4\r\nerror 5\r\n");
        test.start("error", PLAIN);
        assert_eq!(test.at().as_deref(), Some("4: error"));

        test.older();
        test.older();
        test.clear();
        test.emulator.scroll_lines(-2);
        test.show("error 6\r\n");
        test.start("error", PLAIN);
        assert_eq!(test.at().as_deref(), Some("2: error"));
    }

    #[test]
    fn marks_what_is_printed_later_and_stays_on_its_match() {
        let mut test = new_find();
        test.show("error 1\r\nerror 2\r\n");
        test.start("error", PLAIN);
        test.older();
        test.show("error 3\r\n");
        assert_eq!(test.at().as_deref(), Some("0: error"));
        assert_eq!(test.count(), "1/3");
        assert_eq!(test.marked(), ["error", "[error]", "error", "error"]);
        // Before the output has settled as well.
        test.print("error 4\r\n");
        test.newer();
        assert_eq!(test.count(), "2/4");

        // The match itself is gone. (Erased from the top: a tab scrolls the screen into the
        // scrollback on ED 2, where the match would still be.)
        test.show("\x1b[H\x1b[Jerror 5");
        assert_eq!(test.at().as_deref(), Some("0: error"));
        assert_eq!(test.count(), "1/1");
        test.show("\x1b[H\x1b[Jfine");
        assert_eq!(test.at(), None);
        assert!(test.marked().is_empty());
    }

    #[test]
    fn takes_in_the_rest_of_a_match_that_is_printed_later() {
        let mut test = new_find();
        test.show("job 7\r\njob 123");
        test.start(r"\d+", PATTERN);
        assert_eq!(test.at().as_deref(), Some("1: 123"));
        assert_eq!(test.count(), "2/2");
        test.show("45");
        assert_eq!(test.at().as_deref(), Some("1: 12345"));
        assert_eq!(test.count(), "2/2");
        assert_eq!(test.marked(), ["7", "12345", "[12345]"]);

        // Drawn anew, it can be shorter. What a person has selected meanwhile stays.
        test.select(0, 0, 3);
        test.show("\r\x1b[Kjob 12");
        assert_eq!(test.at().as_deref(), Some("0: job"));
        assert_eq!(test.count(), "2/2");
        assert_eq!(test.marked(), ["7", "12", "[12]"]);
    }

    #[test]
    fn keeps_what_a_person_selects_and_clears_only_what_it_has_selected_itself() {
        let mut test = new_find();
        test.show("error 1\r\nerror 2\r\n");
        test.start("error", PLAIN);
        assert!(test.selected());

        test.select(2, 0, 12);
        assert!(!test.selected());
        test.show("error 3\r\n");
        assert_eq!(test.selection_start(), Some((2, 0)));
        test.clear();
        assert_eq!(test.selection_start(), Some((2, 0)));

        // Find goes on from there, and the match takes its place.
        test.start("error", PLAIN);
        assert_eq!(test.at().as_deref(), Some("0: error"));
        assert!(test.selected());
    }

    #[test]
    fn follows_the_output_while_somebody_types_in_the_terminal() {
        let mut test = new_find();
        test.show("error 1\r\nerror 2\r\n$ ");
        test.start("error", PLAIN);
        test.older();
        // The view takes the selection away with the first key.
        test.selection = None;
        test.show("make\r\nerror 3\r\n$ ");
        assert_eq!(test.count(), "3/3");
        // Nothing is selected again behind the back of whoever types.
        assert_eq!(test.at(), None);
        test.older();
        assert_eq!(test.at().as_deref(), Some("1: error"));
    }

    #[test]
    fn keeps_its_place_when_the_terminal_gets_another_size() {
        let mut test = Test::new(20, 10);
        test.show("error 1 and 1234567890 error 2\r\nerror 3\r\n$ ");
        test.start("error", PLAIN);
        test.older();
        assert_eq!(test.count(), "2/3");
        // The view drops the selection then.
        test.emulator.resize(40, 8);
        test.selection = None;
        test.find.on_resize();
        test.with(|find, term| find.after_output(term));
        assert_eq!(test.count(), "2/3");
        test.older();
        assert_eq!(test.count(), "1/3");
    }

    #[test]
    fn leaves_the_lines_of_a_full_screen_program_with_it() {
        let mut test = new_find();
        test.show("error 1\r\n$ ");
        test.start("error", PLAIN);
        test.show("\x1b[?1049h\x1b[Herror a\r\nerror b");
        assert_eq!(test.count(), "2/2");
        test.show("\x1b[?1049l");
        assert_eq!(test.count(), "1/1");
        assert_eq!(test.marked(), ["error", "[error]"]);
    }

    #[test]
    fn leaves_out_a_pattern_that_is_not_finished_yet() {
        assert!(!can_search_for("err(", true));
        assert!(can_search_for("err(or|now)", true));
        assert!(can_search_for("err(", false));
        assert!(!can_search_for("", false));
        assert!(!can_search_for("", true));
    }

    #[test]
    fn a_marker_follows_its_line_through_trimming_and_a_new_width() {
        let mut test = Test::new(10, 3);
        test.show("one\r\ntwo two two two\r\nthree\r\n");
        let marker = test.emulator.register_marker(1);
        assert_eq!(test.emulator.marker_line(marker), Some(1));
        test.emulator.resize(20, 3);
        let row = test
            .emulator
            .marker_line(marker)
            .expect("the line is still there");
        assert_eq!(
            test.emulator.line_string(row).as_deref(),
            Some("two two two two")
        );
        test.emulator.dispose_marker(marker);
        assert_eq!(test.emulator.marker_line(marker), None);
    }
}
