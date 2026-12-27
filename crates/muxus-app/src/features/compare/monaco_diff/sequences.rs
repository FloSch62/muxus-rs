//! The two kinds of sequence Monaco's diff aligns: the lines of a text (`lineSequence.ts`) and
//! the characters of a stretch of lines (`linesSliceCharSequence.ts`).

use super::algorithms::Sequence;
use super::js::{is_whitespace, trim, trim_end, trim_start};
use super::ranges::{OffsetRange, Position, TextRange};

const TAB: u16 = 9;
const LINE_FEED: u16 = 10;
const CARRIAGE_RETURN: u16 = 13;
const SPACE: u16 = 32;

/// The element at an offset as JavaScript reads an array: nothing outside it.
fn at<T>(items: &[T], offset: isize) -> Option<&T> {
    usize::try_from(offset)
        .ok()
        .and_then(|index| items.get(index))
}

/// `LineSequence`: the lines of a text. Two lines are the same element when they agree
/// apart from the whitespace at their ends (a number per such text, `trimmedHash`).
pub(super) struct LineSequence<'a> {
    pub trimmed_hash: Vec<u32>,
    pub lines: &'a [&'a str],
}

impl LineSequence<'_> {
    /// `getText(range).replace(/\s/g, '').length`: how many UTF-16 code units of the lines in
    /// `range` are not whitespace, counted no further than `limit`.
    pub fn non_whitespace_len(&self, range: OffsetRange, limit: usize) -> usize {
        let start = range.start.max(0) as usize;
        let end = (range.end.max(0) as usize).min(self.lines.len());
        let mut count = 0;
        for line in self.lines.get(start..end).unwrap_or_default() {
            for unit in line.encode_utf16() {
                if !is_whitespace(unit) {
                    count += 1;
                    if count >= limit {
                        return count;
                    }
                }
            }
        }
        count
    }
}

/// `getIndentation`: the spaces and tabs a line starts with.
fn indentation(line: Option<&&str>) -> i64 {
    line.map_or(0, |line| {
        line.bytes()
            .take_while(|byte| *byte == b' ' || *byte == b'\t')
            .count() as i64
    })
}

impl Sequence for LineSequence<'_> {
    fn len(&self) -> isize {
        self.trimmed_hash.len() as isize
    }

    fn element(&self, offset: isize) -> Option<u32> {
        at(&self.trimmed_hash, offset).copied()
    }

    fn is_strongly_equal(&self, offset1: isize, offset2: isize) -> bool {
        at(self.lines, offset1) == at(self.lines, offset2)
    }

    /// The less the lines around the gap are indented, the better: 1000 less the two
    /// indentations.
    fn boundary_score(&self, length: isize) -> i64 {
        let before = if length == 0 {
            0
        } else {
            indentation(at(self.lines, length - 1))
        };
        let after = if length == self.lines.len() as isize {
            0
        } else {
            indentation(at(self.lines, length))
        };
        1000 - (before + after)
    }
}

/// `LinesSliceCharSequence`: the UTF-16 code units of a range of a text, a line feed between
/// its lines. Unless whitespace changes count, each line is there without the whitespace at
/// its ends, and the offsets remember how much was cut at each line's start.
pub(super) struct LinesSliceCharSequence {
    start_line: usize,
    elements: Vec<u16>,
    /// The offset of each line's first element.
    first_element_offset_by_line: Vec<isize>,
    /// The column offset each line starts at: only the first line can start inside a line.
    line_start_offsets: Vec<usize>,
    /// How much whitespace was cut from each line's start.
    trimmed_ws_lengths_by_line: Vec<usize>,
}

impl LinesSliceCharSequence {
    pub fn new(lines: &[&str], range: TextRange, consider_whitespace_changes: bool) -> Self {
        let mut slice = Self {
            start_line: range.start_line,
            elements: Vec::new(),
            first_element_offset_by_line: vec![0],
            line_start_offsets: Vec::new(),
            trimmed_ws_lengths_by_line: Vec::new(),
        };
        let mut units: Vec<u16> = Vec::new();
        for line_number in range.start_line..=range.end_line {
            units.clear();
            units.extend(
                lines
                    .get(line_number.wrapping_sub(1))
                    .copied()
                    .unwrap_or_default()
                    .encode_utf16(),
            );
            let mut line = units.as_slice();
            let mut line_start_offset = 0;
            if line_number == range.start_line && range.start_column > 1 {
                line_start_offset = range.start_column - 1;
                line = line.get(line_start_offset..).unwrap_or_default();
            }
            slice.line_start_offsets.push(line_start_offset);
            let mut trimmed_ws_length = 0;
            if !consider_whitespace_changes {
                let trimmed_start = trim_start(line);
                trimmed_ws_length = line.len() - trimmed_start.len();
                line = trim_end(trimmed_start);
            }
            slice.trimmed_ws_lengths_by_line.push(trimmed_ws_length);
            // The last line ends at the range's end column, which may lie in the whitespace
            // that was cut: nothing of the line is left then.
            let line_length = if line_number == range.end_line {
                (range.end_column as isize
                    - 1
                    - line_start_offset as isize
                    - trimmed_ws_length as isize)
                    .min(line.len() as isize)
            } else {
                line.len() as isize
            };
            slice
                .elements
                .extend_from_slice(&line[..line_length.max(0) as usize]);
            if line_number < range.end_line {
                slice.elements.push(LINE_FEED);
                slice
                    .first_element_offset_by_line
                    .push(slice.elements.len() as isize);
            }
        }
        slice
    }

    /// `getText`: the code units of a range, cut to the sequence as `Array.prototype.slice`
    /// cuts.
    pub fn text(&self, range: OffsetRange) -> &[u16] {
        let len = self.elements.len() as isize;
        let start = range.start.clamp(0, len) as usize;
        let end = range.end.clamp(0, len) as usize;
        self.elements.get(start..end).unwrap_or_default()
    }

    /// The index of the line an offset lies in (`findLastIdxMonotonous` over the lines' first
    /// offsets).
    fn line_index(&self, offset: isize) -> usize {
        self.first_element_offset_by_line
            .partition_point(|first| *first <= offset)
            .saturating_sub(1)
    }

    /// `translateOffset`: the position in the text of an offset. At a line's first element,
    /// `left` gives the place before the whitespace that was cut from the line's start, and
    /// otherwise the place after it.
    pub fn translate_offset(&self, offset: isize, left: bool) -> Position {
        let index = self.line_index(offset);
        let line_offset = offset - self.first_element_offset_by_line[index];
        let trimmed = if line_offset == 0 && left {
            0
        } else {
            self.trimmed_ws_lengths_by_line[index] as isize
        };
        let column = 1 + self.line_start_offsets[index] as isize + line_offset + trimmed;
        Position::new(self.start_line + index, column.max(1) as usize)
    }

    /// `translateRange`: the range in the text of a range of offsets, its start after cut
    /// whitespace and its end before it.
    pub fn translate_range(&self, range: OffsetRange) -> TextRange {
        let start = self.translate_offset(range.start, false);
        let end = self.translate_offset(range.end, true);
        if end < start {
            return TextRange::from_positions(end, end);
        }
        TextRange::from_positions(start, end)
    }

    /// `findWordContaining`: the run of letters and digits around an offset, if it is in one.
    pub fn find_word_containing(&self, offset: isize) -> Option<OffsetRange> {
        if !is_word_char(*at(&self.elements, offset)?) {
            return None;
        }
        let mut start = offset;
        while start > 0 && at(&self.elements, start - 1).is_some_and(|unit| is_word_char(*unit)) {
            start -= 1;
        }
        let mut end = offset;
        while at(&self.elements, end).is_some_and(|unit| is_word_char(*unit)) {
            end += 1;
        }
        Some(OffsetRange::new(start, end))
    }

    /// `countLinesIn`: how many line breaks a range runs over.
    pub fn count_lines_in(&self, range: OffsetRange) -> isize {
        self.line_index(range.end) as isize - self.line_index(range.start) as isize
    }

    /// `extendToFullLines`: a range widened to the first element of its first line and to
    /// the first element of the line after its end.
    pub fn extend_to_full_lines(&self, range: OffsetRange) -> OffsetRange {
        let firsts = &self.first_element_offset_by_line;
        let start = firsts
            .partition_point(|first| *first <= range.start)
            .checked_sub(1)
            .map_or(0, |index| firsts[index]);
        let end = firsts
            .get(firsts.partition_point(|first| *first < range.end))
            .copied()
            .unwrap_or(self.elements.len() as isize);
        OffsetRange::new(start, end)
    }

    /// Whether a stretch of the sequence, trimmed as `String.prototype.trim` does, is longer
    /// than `limit` code units or holds a line break.
    pub fn trimmed_is_longer_or_broken(&self, range: OffsetRange, limit: usize) -> bool {
        let text = trim(self.text(range));
        text.len() > limit
            || text
                .iter()
                .any(|unit| *unit == LINE_FEED || *unit == CARRIAGE_RETURN)
    }
}

impl Sequence for LinesSliceCharSequence {
    fn len(&self) -> isize {
        self.elements.len() as isize
    }

    fn element(&self, offset: isize) -> Option<u32> {
        at(&self.elements, offset).map(|unit| u32::from(*unit))
    }

    fn is_strongly_equal(&self, offset1: isize, offset2: isize) -> bool {
        at(&self.elements, offset1) == at(&self.elements, offset2)
    }

    /// High between words, higher at separators and at the text's ends, highest after a line
    /// break; low inside a word:
    ///
    /// ```text
    ///   a   b   c   ,           d   e   f
    /// 11  0   0   12  15  6   13  0   0   11
    /// ```
    fn boundary_score(&self, length: isize) -> i64 {
        let category = |offset: isize| {
            at(&self.elements, offset).map_or(Category::End, |unit| category(*unit))
        };
        let previous = if length > 0 {
            category(length - 1)
        } else {
            Category::End
        };
        let next = category(length);
        if previous == Category::LineBreakCr && next == Category::LineBreakLf {
            // Don't break between \r and \n.
            return 0;
        }
        if previous == Category::LineBreakLf {
            // Prefer the line break before the change.
            return 150;
        }
        let mut score = 0;
        if previous != next {
            score += 10;
            if previous == Category::WordLower && next == Category::WordUpper {
                score += 1;
            }
        }
        score + previous.boundary_score() + next.boundary_score()
    }
}

/// `isWordChar`: an ASCII letter or digit.
fn is_word_char(unit: u16) -> bool {
    u8::try_from(unit).is_ok_and(|byte| byte.is_ascii_alphanumeric())
}

/// `CharBoundaryCategory`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Category {
    WordLower,
    WordUpper,
    WordNumber,
    End,
    Other,
    Separator,
    Space,
    LineBreakCr,
    LineBreakLf,
}

impl Category {
    /// `getCategoryBoundaryScore`.
    fn boundary_score(self) -> i64 {
        match self {
            Self::WordLower | Self::WordUpper | Self::WordNumber => 0,
            Self::End | Self::LineBreakCr | Self::LineBreakLf => 10,
            Self::Other => 2,
            Self::Separator => 30,
            Self::Space => 3,
        }
    }
}

/// `getCategory`. A space is a space or a tab here (`isSpace` of `utils.ts`), not all that
/// `trim` takes for whitespace.
fn category(unit: u16) -> Category {
    match unit {
        LINE_FEED => Category::LineBreakLf,
        CARRIAGE_RETURN => Category::LineBreakCr,
        SPACE | TAB => Category::Space,
        0x61..=0x7a => Category::WordLower,
        0x41..=0x5a => Category::WordUpper,
        0x30..=0x39 => Category::WordNumber,
        0x2c | 0x3b => Category::Separator,
        _ => Category::Other,
    }
}
