//! `DefaultLinesDiffComputer` (`defaultLinesDiffComputer.ts`) without moved lines: the lines
//! of two texts are aligned, each stretch of changed lines is aligned again by its
//! characters, and the changed characters are gathered into changes of whole lines
//! (`lineRangeMappingFromRangeMappings` of `rangeMapping.ts`).
//!
//! Lines and columns are Monaco's here: counted from 1, columns in UTF-16 code units.

use std::collections::HashMap;

use muxus_core::js::js_trim;

use super::algorithms::{Alignment, Sequence, Timeout, dynamic_programming, myers};
use super::heuristics::{
    extend_diffs_to_entire_word_if_appropriate, optimize_sequence_diffs, remove_short_matches,
    remove_very_short_matching_lines_between_diffs,
    remove_very_short_matching_text_between_long_diffs,
};
use super::js::ln;
use super::ranges::{
    LineMapping, LineRange, OffsetRange, Position, RangeMapping, SequenceDiff, TextRange,
};
use super::sequences::{LineSequence, LinesSliceCharSequence};

/// Monaco's `Number.MAX_SAFE_INTEGER` as a column: past the end of any line.
const END_OF_LINE: usize = usize::MAX;

/// The lines of a text with their lengths in UTF-16 code units, which is what Monaco's
/// columns and the alignment's scores count.
pub(super) struct Text<'a> {
    pub lines: &'a [&'a str],
    pub lengths: Vec<usize>,
}

impl<'a> Text<'a> {
    pub fn new(lines: &'a [&'a str]) -> Self {
        Self {
            lines,
            lengths: lines
                .iter()
                .map(|line| {
                    if line.is_ascii() {
                        line.len()
                    } else {
                        line.encode_utf16().count()
                    }
                })
                .collect(),
        }
    }

    /// The length of a line by its number; 0 for a line the text does not have.
    pub fn line_length(&self, line_number: usize) -> usize {
        line_number
            .checked_sub(1)
            .and_then(|index| self.lengths.get(index))
            .copied()
            .unwrap_or(0)
    }

    fn line_count(&self) -> usize {
        self.lines.len()
    }
}

/// `DefaultLinesDiffComputer.computeDiff`: the changes and whether the time ran out. Both
/// texts have at least one line, as a text in Monaco has.
pub(super) fn compute_diff(
    original: &Text,
    modified: &Text,
    ignore_trim_whitespace: bool,
    timeout: &Timeout,
) -> (Vec<LineMapping>, bool) {
    let original_lines = original.lines;
    let modified_lines = modified.lines;
    if original_lines.len() <= 1 && original_lines == modified_lines {
        return (Vec::new(), false);
    }
    if (original_lines.len() == 1 && original_lines[0].is_empty())
        || (modified_lines.len() == 1 && modified_lines[0].is_empty())
    {
        // One text is empty: all of the other is the change.
        let range_mapping = RangeMapping {
            original: TextRange::new(
                1,
                1,
                original.line_count(),
                original.line_length(original.line_count()) + 1,
            ),
            modified: TextRange::new(
                1,
                1,
                modified.line_count(),
                modified.line_length(modified.line_count()) + 1,
            ),
        };
        return (
            vec![LineMapping {
                original: LineRange::new(1, original.line_count() + 1),
                modified: LineRange::new(1, modified.line_count() + 1),
                inner: vec![range_mapping],
            }],
            false,
        );
    }

    let consider_whitespace_changes = !ignore_trim_whitespace;
    // A number for each line as it is without the whitespace at its ends, the same number
    // for the same text, in the order the texts come up (`perfectHashes`).
    let mut perfect_hashes: HashMap<&str, u32> = HashMap::new();
    let sequence1 = LineSequence {
        trimmed_hash: trimmed_hashes(original_lines, &mut perfect_hashes),
        lines: original_lines,
    };
    let sequence2 = LineSequence {
        trimmed_hash: trimmed_hashes(modified_lines, &mut perfect_hashes),
        lines: modified_lines,
    };

    let line_alignment_result = if sequence1.len() + sequence2.len() < 1700 {
        // Use the improved algorithm for small files: lines that are the same to the last
        // character score by their length, an empty one next to nothing, and lines that
        // differ in the whitespace at their ends a little less than 1.
        let equality_score = |offset1: usize, offset2: usize| {
            if original_lines[offset1] == modified_lines[offset2] {
                if modified.lengths[offset2] == 0 {
                    0.1
                } else {
                    1.0 + ln(1.0 + modified.lengths[offset2] as f64)
                }
            } else {
                0.99
            }
        };
        dynamic_programming(&sequence1, &sequence2, timeout, Some(&equality_score))
    } else {
        myers(&sequence1, &sequence2, timeout)
    };
    let mut hit_timeout = line_alignment_result.hit_timeout;
    let line_alignments =
        optimize_sequence_diffs(&sequence1, &sequence2, line_alignment_result.diffs);
    let line_alignments =
        remove_very_short_matching_lines_between_diffs(&sequence1, line_alignments);

    let computer = Refiner {
        original,
        modified,
        timeout,
        consider_whitespace_changes,
    };
    let mut alignments: Vec<RangeMapping> = Vec::new();
    // `scanForWhitespaceChanges`: lines the alignment took for equal may differ in the
    // whitespace at their ends; where that counts, those are diffed by their characters.
    let scan_for_whitespace_changes =
        |equal_lines_count: isize,
         seq1_last_start: isize,
         seq2_last_start: isize,
         alignments: &mut Vec<RangeMapping>,
         hit_timeout: &mut bool| {
            if !consider_whitespace_changes {
                return;
            }
            for i in 0..equal_lines_count {
                let seq1_offset = seq1_last_start + i;
                let seq2_offset = seq2_last_start + i;
                let same = usize::try_from(seq1_offset)
                    .ok()
                    .and_then(|index| original_lines.get(index))
                    == usize::try_from(seq2_offset)
                        .ok()
                        .and_then(|index| modified_lines.get(index));
                if !same {
                    // This is because of whitespace changes, diff these lines.
                    let (mappings, timed_out) = computer.refine_diff(SequenceDiff::new(
                        OffsetRange::new(seq1_offset, seq1_offset + 1),
                        OffsetRange::new(seq2_offset, seq2_offset + 1),
                    ));
                    alignments.extend(mappings);
                    *hit_timeout |= timed_out;
                }
            }
        };

    let mut seq1_last_start = 0;
    let mut seq2_last_start = 0;
    for diff in line_alignments {
        let equal_lines_count = diff.seq1.start - seq1_last_start;
        scan_for_whitespace_changes(
            equal_lines_count,
            seq1_last_start,
            seq2_last_start,
            &mut alignments,
            &mut hit_timeout,
        );
        seq1_last_start = diff.seq1.end;
        seq2_last_start = diff.seq2.end;
        let (mappings, timed_out) = computer.refine_diff(diff);
        hit_timeout |= timed_out;
        alignments.extend(mappings);
    }
    scan_for_whitespace_changes(
        original_lines.len() as isize - seq1_last_start,
        seq1_last_start,
        seq2_last_start,
        &mut alignments,
        &mut hit_timeout,
    );

    let changes = line_range_mapping_from_range_mappings(&alignments, original, modified);
    (changes, hit_timeout)
}

/// `getOrCreateHash` for each line: the number of its text without the whitespace at its ends,
/// a new one for a text not seen yet.
fn trimmed_hashes<'a>(lines: &[&'a str], perfect_hashes: &mut HashMap<&'a str, u32>) -> Vec<u32> {
    lines
        .iter()
        .map(|line| {
            let next = perfect_hashes.len() as u32;
            *perfect_hashes.entry(js_trim(line)).or_insert(next)
        })
        .collect()
}

/// What `refineDiff` needs of the computation it is part of.
struct Refiner<'a> {
    original: &'a Text<'a>,
    modified: &'a Text<'a>,
    timeout: &'a Timeout,
    consider_whitespace_changes: bool,
}

impl Refiner<'_> {
    /// `refineDiff`: the changed characters of a stretch of changed lines, and whether the
    /// time ran out over them.
    fn refine_diff(&self, diff: SequenceDiff) -> (Vec<RangeMapping>, bool) {
        let range_mapping =
            to_range_mapping2(to_line_range_mapping(diff), self.original, self.modified);
        let slice1 = LinesSliceCharSequence::new(
            self.original.lines,
            range_mapping.original,
            self.consider_whitespace_changes,
        );
        let slice2 = LinesSliceCharSequence::new(
            self.modified.lines,
            range_mapping.modified,
            self.consider_whitespace_changes,
        );
        let Alignment { diffs, hit_timeout } = if slice1.len() + slice2.len() < 500 {
            dynamic_programming(&slice1, &slice2, self.timeout, None)
        } else {
            myers(&slice1, &slice2, self.timeout)
        };
        let diffs = optimize_sequence_diffs(&slice1, &slice2, diffs);
        let diffs = extend_diffs_to_entire_word_if_appropriate(&slice1, &slice2, diffs);
        let diffs = remove_short_matches(diffs);
        let diffs = remove_very_short_matching_text_between_long_diffs(&slice1, &slice2, diffs);
        let result = diffs
            .into_iter()
            .map(|diff| RangeMapping {
                original: slice1.translate_range(diff.seq1),
                modified: slice2.translate_range(diff.seq2),
            })
            .collect();
        (result, hit_timeout)
    }
}

/// `toLineRangeMapping`: offsets of lines as line numbers.
fn to_line_range_mapping(diff: SequenceDiff) -> (LineRange, LineRange) {
    let lines = |range: OffsetRange| {
        LineRange::new(
            range.start.max(0) as usize + 1,
            range.end.max(0) as usize + 1,
        )
    };
    (lines(diff.seq1), lines(diff.seq2))
}

/// `LineRangeMapping.toRangeMapping2`: the characters of two ranges of lines. Up to the
/// start of the line after them where both texts have that line; else, where both ranges
/// have lines, up to the end of their last lines; else (lines put in or taken out at the
/// end of a text) from the end of the line before to the end of the last line, so that the
/// line break before the lines is part of the change and not the one after them, which is
/// not there.
fn to_range_mapping2(
    (original_range, modified_range): (LineRange, LineRange),
    original: &Text,
    modified: &Text,
) -> RangeMapping {
    let is_valid_line_number =
        |line_number: usize, text: &Text| line_number >= 1 && line_number <= text.line_count();
    if is_valid_line_number(original_range.end, original)
        && is_valid_line_number(modified_range.end, modified)
    {
        return RangeMapping {
            original: TextRange::new(original_range.start, 1, original_range.end, 1),
            modified: TextRange::new(modified_range.start, 1, modified_range.end, 1),
        };
    }
    if !original_range.is_empty() && !modified_range.is_empty() {
        let range = |range: LineRange, text: &Text| {
            TextRange::from_positions(
                Position::new(range.start, 1),
                normalize_position(Position::new(range.end - 1, END_OF_LINE), text),
            )
        };
        return RangeMapping {
            original: range(original_range, original),
            modified: range(modified_range, modified),
        };
    }
    // Monaco throws unless both ranges start after line 1 here: "one range is empty and one
    // range touches the last line and one range starts at line 1. I don't think this can
    // happen." A line before the first is taken for the first one's start below.
    let range = |range: LineRange, text: &Text| {
        TextRange::from_positions(
            normalize_position(
                Position::new(range.start.saturating_sub(1), END_OF_LINE),
                text,
            ),
            normalize_position(
                Position::new(range.end.saturating_sub(1), END_OF_LINE),
                text,
            ),
        )
    };
    RangeMapping {
        original: range(original_range, original),
        modified: range(modified_range, modified),
    }
}

/// `normalizePosition`: a position brought into the text.
fn normalize_position(position: Position, text: &Text) -> Position {
    if position.line < 1 {
        return Position::new(1, 1);
    }
    if position.line > text.line_count() {
        return Position::new(text.line_count(), text.line_length(text.line_count()) + 1);
    }
    let length = text.line_length(position.line);
    if position.column > length + 1 {
        return Position::new(position.line, length + 1);
    }
    position
}

/// `lineRangeMappingFromRangeMappings`: the changed characters gathered by the lines they
/// change. Changes whose lines overlap or touch in either text are one change of lines.
fn line_range_mapping_from_range_mappings(
    alignments: &[RangeMapping],
    original: &Text,
    modified: &Text,
) -> Vec<LineMapping> {
    let mut changes: Vec<LineMapping> = Vec::new();
    // `groupAdjacentBy`: a group grows while each mapping touches the one before it. The
    // lines of a group are those of its first and its last mapping joined.
    let mut first: Option<(LineRange, LineRange)> = None;
    let mut last: Option<(LineRange, LineRange)> = None;
    for alignment in alignments {
        let lines = get_line_range_mapping(alignment, original, modified);
        match (first, last, changes.last_mut()) {
            (Some(first), Some(previous), Some(change))
                if previous.0.intersects_or_touches(lines.0)
                    || previous.1.intersects_or_touches(lines.1) =>
            {
                change.original = first.0.join(lines.0);
                change.modified = first.1.join(lines.1);
                change.inner.push(*alignment);
            }
            _ => {
                first = Some(lines);
                changes.push(LineMapping {
                    original: lines.0,
                    modified: lines.1,
                    inner: vec![*alignment],
                });
            }
        }
        last = Some(lines);
    }
    changes
}

/// `getLineRangeMapping`: the lines a change of characters changes. A change that ends at
/// the start of a line in both texts leaves that line alone, and one that starts at the end
/// of a line in both texts leaves that line alone.
fn get_line_range_mapping(
    range_mapping: &RangeMapping,
    original: &Text,
    modified: &Text,
) -> (LineRange, LineRange) {
    let original_range = range_mapping.original;
    let modified_range = range_mapping.modified;
    let mut line_start_delta = 0;
    let mut line_end_delta = 0;

    // original: ]xxx \n <- this line is not modified
    // modified: ]xx  \n
    if modified_range.end_column == 1
        && original_range.end_column == 1
        && original_range.start_line + line_start_delta <= original_range.end_line
        && modified_range.start_line + line_start_delta <= modified_range.end_line
    {
        // We can only do this if the range is not empty yet.
        line_end_delta = 1;
    }

    // original: xxx[ \n <- this line is not modified
    // modified: xxx[ \n
    if modified_range.start_column > modified.line_length(modified_range.start_line)
        && original_range.start_column > original.line_length(original_range.start_line)
        && original_range.start_line + line_end_delta <= original_range.end_line
        && modified_range.start_line + line_end_delta <= modified_range.end_line
    {
        // We can only do this if the range is not empty yet.
        line_start_delta = 1;
    }

    // `line_end_delta` is what Monaco's `lineEndDelta` takes off: its -1 is a 1 here.
    (
        LineRange::new(
            original_range.start_line + line_start_delta,
            original_range.end_line + 1 - line_end_delta,
        ),
        LineRange::new(
            modified_range.start_line + line_start_delta,
            modified_range.end_line + 1 - line_end_delta,
        ),
    )
}
