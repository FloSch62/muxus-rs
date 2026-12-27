//! Which lines and which characters a comparison marks, computed as Monaco's diff editor
//! computes them (monaco-editor 0.58.0, as Muxus v0.18.0 ships it), so that the marks are the
//! ones upstream shows: `10s` against `5s` is a change of the whole word, changes sit where a
//! reader expects them, changes that little keeps apart are one, and a change can run over
//! line breaks.
//!
//! [`compute_diff`] is what the editor's view model ends up holding in `diff.mappings`:
//! `DefaultLinesDiffComputer.computeDiff` without moved lines (`computer`, with its
//! alignments in `algorithms`, its sequences in `sequences` and its heuristics in
//! `heuristics`), the short cut `WorkerBasedDocumentDiffProvider.computeDiff` takes for an
//! empty original, and `normalizeDocumentDiff` of `diffEditorViewModel.ts`.
//! [`unchanged_regions`] is `UnchangedRegion.fromDiffs`: the stretches the editor folds away
//! (`hideUnchangedRegions`).
//!
//! Monaco counts columns in UTF-16 code units and compares UTF-16 code units, and so does
//! everything here; only the result is turned into byte offsets. `fixtures` holds what
//! Monaco's own code returns for some thousand pairs of texts (`hack/monaco-diff-golden.mjs`
//! writes it), and the tests hold this port to it.
//!
//! Ported from Monaco Editor 0.58.0, Copyright (c) Microsoft Corporation, MIT License
//! (`esm/vs/editor/common/diff`, `esm/vs/editor/browser/widget/diffEditor`).

mod algorithms;
mod computer;
mod heuristics;
mod js;
mod ranges;
mod sequences;
#[cfg(test)]
mod tests;

use std::ops::Range;
use std::time::Duration;

use algorithms::Timeout;
use computer::Text;
use ranges::{LineMapping, LineRange, RangeMapping, TextRange};

/// How two texts are compared.
#[derive(Clone, Copy, Debug)]
pub struct DiffOptions {
    /// Monaco's `ignoreTrimWhitespace`: lines that differ only in the whitespace at their
    /// ends are not changed lines.
    pub ignore_trim_whitespace: bool,
    /// Monaco's `maxComputationTimeMs`; `None` is its 0: no limit.
    pub max_computation_time: Option<Duration>,
}

/// The changes between two texts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinesDiff {
    pub changes: Vec<LineChange>,
    /// The time ran out: the changes are right but coarser than they could be (Monaco's
    /// `quitEarly`).
    pub hit_timeout: bool,
}

/// Monaco's DetailedLineRangeMapping; lines are counted from 0, ranges end before `end`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineChange {
    pub original: Range<usize>,
    pub modified: Range<usize>,
    /// Monaco's innerChanges, in its order.
    pub inner: Vec<InnerChange>,
}

/// Monaco's RangeMapping: a stretch of the original text and what stands for it in the
/// modified one. Either can be empty, and either can run over line breaks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InnerChange {
    pub original: Span,
    pub modified: Span,
}

/// Monaco's Range, from `start` up to `end`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub start: Place,
    pub end: Place,
}

/// A place in a text: the line from 0 and the byte offset in that line (UTF-8).
///
/// Monaco's columns count UTF-16 code units, so a column can lie between the two halves of
/// a character outside the Basic Multilingual Plane (`😀` against `😁` differ in their
/// second half only). Such a place goes outward to the character's edge: a span's start
/// down to the character's first byte, a span's end up past its last.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Place {
    pub line: usize,
    pub byte: usize,
}

/// The changes from `original` to `modified`, as Monaco's diff editor has them in
/// `diff.mappings`. Each text is given as its lines, split as Monaco's text model splits
/// (at `\r\n`, `\r` and `\n`); a text is at least one line, and no lines at all are taken for
/// one empty line.
///
/// Every place Monaco reports lies in a line the text has. A change of lines at the end of a
/// text ends at the text's line count, and so can a line range of a change; an inner change
/// never does.
///
/// Monaco's result does not always add up, and this is Monaco's result. Where both texts end
/// in an empty line, lines are put in or taken out before it and the line next to them
/// differs in its whitespace only (`"foo\n  \n"` against `"foo\n"`, with
/// `ignore_trim_whitespace` off), the line ranges of the last change leave one line more in
/// one text than in the other: Monaco's own check of its result fails
/// (`lineRangeMappingFromRangeMappings`) and its editor shows the result all the same. The
/// inner changes are right even then. Whoever pairs the unchanged lines of the two texts
/// must not count on as many being left in both after the last change.
pub fn compute_diff(original: &[&str], modified: &[&str], options: &DiffOptions) -> LinesDiff {
    let (changes, hit_timeout) = monaco_diff(original, modified, options);
    let original = Text::new(at_least_one_line(original));
    let modified = Text::new(at_least_one_line(modified));
    let mut original_places = Places::new(&original);
    let mut modified_places = Places::new(&modified);
    let changes = changes
        .into_iter()
        .map(|change| LineChange {
            original: change.original.start - 1..change.original.end - 1,
            modified: change.modified.start - 1..change.modified.end - 1,
            inner: change
                .inner
                .into_iter()
                .map(|inner| InnerChange {
                    original: original_places.span(inner.original),
                    modified: modified_places.span(inner.modified),
                })
                .collect(),
        })
        .collect();
    LinesDiff {
        changes,
        hit_timeout,
    }
}

/// A text in Monaco has a line even when it is empty.
fn at_least_one_line<'a>(lines: &'a [&'a str]) -> &'a [&'a str] {
    if lines.is_empty() { &[""] } else { lines }
}

/// [`compute_diff`] in Monaco's own terms: lines and columns counted from 1, columns in
/// UTF-16 code units.
fn monaco_diff(
    original: &[&str],
    modified: &[&str],
    options: &DiffOptions,
) -> (Vec<LineMapping>, bool) {
    let original = Text::new(at_least_one_line(original));
    let modified = Text::new(at_least_one_line(modified));

    // `WorkerBasedDocumentDiffProvider.computeDiff`: "This significantly speeds up the case
    // when the original file is empty".
    if original.lines.len() == 1 && original.lines[0].is_empty() {
        if modified.lines.len() == 1 && modified.lines[0].is_empty() {
            return (Vec::new(), false);
        }
        let last = modified.lines.len();
        return (
            vec![LineMapping {
                original: LineRange::new(1, 2),
                modified: LineRange::new(1, last + 1),
                // The two texts' `getFullModelRange()`.
                inner: vec![RangeMapping {
                    original: TextRange::new(1, 1, 1, 1),
                    modified: TextRange::new(1, 1, last, modified.line_length(last) + 1),
                }],
            }],
            false,
        );
    }

    let timeout = Timeout::new(options.max_computation_time);
    let (mut changes, hit_timeout) = computer::compute_diff(
        &original,
        &modified,
        options.ignore_trim_whitespace,
        &timeout,
    );

    // `normalizeDocumentDiff` of the view model.
    for change in &mut changes {
        for inner in &mut change.inner {
            normalize_range_mapping(inner, &original, &modified);
        }
    }
    (changes, hit_timeout)
}

/// `normalizeRangeMapping`: a change of whole lines that ends at the end of a line in both
/// texts, with a line after it in both, ends at the start of that next line instead: the
/// line break belongs to the change.
fn normalize_range_mapping(mapping: &mut RangeMapping, original: &Text, modified: &Text) {
    let (original_range, modified_range) = (&mut mapping.original, &mut mapping.modified);
    if original_range.start_column == 1
        && modified_range.start_column == 1
        && (original_range.end_column != 1 || modified_range.end_column != 1)
        && original_range.end_column == original.line_length(original_range.end_line) + 1
        && modified_range.end_column == modified.line_length(modified_range.end_line) + 1
        && original_range.end_line < original.lines.len()
        && modified_range.end_line < modified.lines.len()
    {
        *original_range = TextRange::new(
            original_range.start_line,
            original_range.start_column,
            original_range.end_line + 1,
            1,
        );
        *modified_range = TextRange::new(
            modified_range.start_line,
            modified_range.start_column,
            modified_range.end_line + 1,
            1,
        );
    }
}

/// Turns Monaco's positions in one text into [`Place`]s. The positions of a diff come in
/// rising order, so a line that is not ASCII is walked once and not once for each position.
struct Places<'a> {
    text: &'a Text<'a>,
    /// A place already found: its line, its offset in UTF-16 code units and in bytes.
    reached: (usize, usize, usize),
}

impl<'a> Places<'a> {
    fn new(text: &'a Text<'a>) -> Self {
        Self {
            text,
            reached: (0, 0, 0),
        }
    }

    fn span(&mut self, range: TextRange) -> Span {
        Span {
            start: self.place(range.start_line, range.start_column, false),
            end: self.place(range.end_line, range.end_column, true),
        }
    }

    /// The place of a line number and a column. A column inside a character goes down to
    /// the character's start, or up to its end for the end of a span.
    fn place(&mut self, line_number: usize, column: usize, end: bool) -> Place {
        let line = line_number.saturating_sub(1);
        let units = column.saturating_sub(1);
        let Some(text) = self.text.lines.get(line) else {
            return Place { line, byte: 0 };
        };
        if self.text.lengths[line] == text.len() {
            // All ASCII: a code unit is a byte.
            return Place {
                line,
                byte: units.min(text.len()),
            };
        }
        let (mut seen, mut byte) = match self.reached {
            (reached_line, seen, byte) if reached_line == line && seen <= units => (seen, byte),
            _ => (0, 0),
        };
        for character in text[byte..].chars() {
            if seen >= units {
                break;
            }
            let width = character.len_utf16();
            if seen + width > units {
                self.reached = (line, seen, byte);
                return Place {
                    line,
                    byte: if end {
                        byte + character.len_utf8()
                    } else {
                        byte
                    },
                };
            }
            seen += width;
            byte += character.len_utf8();
        }
        self.reached = (line, seen, byte);
        Place { line, byte }
    }
}

/// Monaco's UnchangedRegion.fromDiffs: (first original line, first modified line, line count), lines from 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnchangedRegion {
    pub original: usize,
    pub modified: usize,
    pub count: usize,
}

/// The stretches of unchanged lines the editor folds away (`hideUnchangedRegions`): what lies
/// between the changes, less `context_line_count` lines next to each change, where at least
/// `minimum_line_count` lines are left. Upstream sets a minimum of 5 and a context of 3;
/// Monaco's own defaults are 3 and 3.
pub fn unchanged_regions(
    changes: &[LineChange],
    original_lines: usize,
    modified_lines: usize,
    minimum_line_count: usize,
    context_line_count: usize,
) -> Vec<UnchangedRegion> {
    // `LineRangeMapping.inverse`: the lines between the changes, before the first and after
    // the last, where the modified text has any.
    let mut unchanged: Vec<(Range<usize>, Range<usize>)> = Vec::with_capacity(changes.len() + 1);
    let mut last_original_end = 0;
    let mut last_modified_end = 0;
    for change in changes {
        unchanged.push((
            last_original_end..change.original.start,
            last_modified_end..change.modified.start,
        ));
        last_original_end = change.original.end;
        last_modified_end = change.modified.end;
    }
    unchanged.push((
        last_original_end..original_lines,
        last_modified_end..modified_lines,
    ));

    let mut result = Vec::new();
    for (original, modified) in unchanged {
        if modified.is_empty() {
            continue;
        }
        let mut original_start = original.start;
        let mut modified_start = modified.start;
        let mut length = original.len();
        let at_start = original_start == 0 && modified_start == 0;
        let at_end =
            original_start + length == original_lines && modified_start + length == modified_lines;
        if (at_start || at_end) && length >= context_line_count + minimum_line_count {
            // At an end of the texts there is a change on one side only.
            if at_start && !at_end {
                length -= context_line_count;
            }
            if at_end && !at_start {
                original_start += context_line_count;
                modified_start += context_line_count;
                length -= context_line_count;
            }
        } else if length >= context_line_count * 2 + minimum_line_count {
            original_start += context_line_count;
            modified_start += context_line_count;
            length -= context_line_count * 2;
        } else {
            continue;
        }
        result.push(UnchangedRegion {
            original: original_start,
            modified: modified_start,
            count: length,
        });
    }
    result
}
