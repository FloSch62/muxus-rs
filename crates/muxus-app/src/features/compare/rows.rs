//! The rows a comparison is drawn in (Monaco's diff editor: `GitDiffView.tsx`, and
//! `CodeEditor.tsx`'s `DiffViewer` for the compare dialog): side by side, or inline with the
//! lines taken out above the lines put in. The changed lines and characters are the ones
//! Monaco computes (`monaco_diff`); the rows the two sides are aligned in are those of its
//! `computeRangeAlignment`, the marks those of its `DiffEditorDecorations`, and the stretches
//! folded away those of its `hideUnchangedRegions` (3 lines of context, at least 5 lines
//! hidden) until clicked.
//!
//! Large texts stay responsive: the diff is computed off the UI thread with Monaco's limit
//! of time, and the view only lays out the rows on screen.

use std::collections::HashSet;
use std::ops::Range;
use std::time::Duration;

use super::monaco_diff::{DiffOptions, LineChange, Span, compute_diff, unchanged_regions};

/// Unchanged lines kept around a change (`contextLineCount`).
const CONTEXT: usize = 3;
/// Fewer unchanged lines than this stay visible (`minimumLineCount`).
const MINIMUM_HIDDEN: usize = 5;
/// After this long the diff settles for a coarser result (`maxComputationTime`).
const MAX_COMPUTATION_TIME: Duration = Duration::from_millis(5000);

/// How far the darker tint of a change goes on a line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Reach {
    /// The changed characters.
    #[default]
    Marks,
    /// The changed characters, the last of them through the rest of the row after the
    /// line: the change goes on in the next line (`shouldFillLineOnLineBreak`).
    Rest,
    /// The whole row: the lines of the change are on one side only.
    Whole,
}

/// One line of one side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// 1-based line number.
    pub number: usize,
    pub text: String,
    /// Byte ranges of `text` that changed. An empty one is a place where the other side
    /// has letters this line lacks; the last one of a line whose change goes on in the
    /// next line (`Reach::Rest`) is where that change starts, and can be empty too.
    pub marks: Vec<Range<usize>>,
    pub reach: Reach,
}

/// A row of the side-by-side view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SideRow {
    /// The same line on both sides (up to whitespace at its ends when that is ignored).
    Same {
        left: usize,
        right: usize,
        text: String,
        /// The right side's text when it differs from the left's.
        right_text: Option<String>,
    },
    /// A changed line; a missing side is filler.
    Changed {
        left: Option<Line>,
        right: Option<Line>,
    },
}

/// A row of the inline view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InlineRow {
    Same {
        left: usize,
        right: usize,
        text: String,
    },
    Removed(Line),
    Added(Line),
}

/// Both views of one diff.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiffModel {
    pub side: Vec<SideRow>,
    pub inline: Vec<InlineRow>,
    /// Unchanged stretches folded away, as row ranges of `side` / `inline`.
    pub side_folds: Vec<Range<usize>>,
    pub inline_folds: Vec<Range<usize>>,
}

/// What the view lays out: a row, or a folded stretch (clicked to unfold).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visible {
    Row(usize),
    Fold { fold: usize, count: usize },
}

/// Where each line of a text starts: a text model of Monaco breaks its text at `\r\n`, at
/// `\r` and at `\n`.
pub fn line_starts(text: &str) -> Vec<usize> {
    let bytes = text.as_bytes();
    let mut starts = vec![0];
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'\r' => {
                if bytes.get(at + 1) == Some(&b'\n') {
                    at += 1;
                }
                starts.push(at + 1);
            }
            b'\n' => starts.push(at + 1),
            _ => {}
        }
        at += 1;
    }
    starts
}

/// The lines of a text without their line breaks. A text has a line even when it is empty.
pub fn text_lines(text: &str) -> Vec<&str> {
    let starts = line_starts(text);
    starts
        .iter()
        .enumerate()
        .map(|(index, &start)| {
            let end = starts.get(index + 1).copied().unwrap_or(text.len());
            text[start..end].trim_end_matches(['\r', '\n'])
        })
        .collect()
}

#[allow(clippy::single_range_in_vec_init)]
fn whole(text: &str) -> Vec<Range<usize>> {
    if text.is_empty() {
        Vec::new()
    } else {
        vec![0..text.len()]
    }
}

/// The stretch of line `line` a span covers, and whether the span goes on in the next line.
fn part(span: &Span, line: usize, len: usize) -> (Range<usize>, bool) {
    let from = if line == span.start.line {
        span.start.byte.min(len)
    } else {
        0
    };
    let goes_on = line < span.end.line;
    let to = if goes_on { len } else { span.end.byte.min(len) };
    (from..to.max(from), goes_on)
}

/// The lines of one side of a change as an editor marks them (`DiffEditorDecorations`):
/// whole where the other side has no lines, else each changed stretch, an empty one as a
/// place, and a stretch that goes on over a line break through the rest of its row.
fn marked(lines: &[&str], range: &Range<usize>, whole_lines: bool, spans: &[Span]) -> Vec<Line> {
    let mut marked: Vec<Line> = range
        .clone()
        .filter_map(|index| {
            let text = *lines.get(index)?;
            Some(Line {
                number: index + 1,
                text: text.to_owned(),
                marks: if whole_lines { whole(text) } else { Vec::new() },
                reach: if whole_lines {
                    Reach::Whole
                } else {
                    Reach::Marks
                },
            })
        })
        .collect();
    if whole_lines {
        return marked;
    }
    for span in spans {
        // No marks for a change that starts outside the lines of the change.
        if !range.contains(&span.start.line) {
            continue;
        }
        for index in span.start.line..=span.end.line {
            let Some(line) = index
                .checked_sub(range.start)
                .and_then(|at| marked.get_mut(at))
            else {
                continue;
            };
            let (mark, goes_on) = part(span, index, line.text.len());
            if goes_on {
                line.reach = Reach::Rest;
                line.marks.push(mark);
            } else if !mark.is_empty() || span.start == span.end {
                line.marks.push(mark);
            }
        }
    }
    marked
}

/// The lines taken out by a change as the inline view marks them above the lines put in
/// (`renderLines` in Monaco's `diffEditorViewZones`): the changed letters, and no more of
/// a row than its letters.
fn taken_out(lines: &[&str], change: &LineChange) -> Vec<Line> {
    change
        .original
        .clone()
        .filter_map(|index| {
            let text = *lines.get(index)?;
            let mut marks = Vec::new();
            for inner in &change.inner {
                let span = &inner.original;
                if span.start == span.end || !(span.start.line..=span.end.line).contains(&index) {
                    continue;
                }
                let (mark, _) = part(span, index, text.len());
                if !mark.is_empty() {
                    marks.push(mark);
                }
            }
            Some(Line {
                number: index + 1,
                text: text.to_owned(),
                marks,
                reach: if change.inner.is_empty() {
                    Reach::Whole
                } else {
                    Reach::Marks
                },
            })
        })
        .collect()
}

/// The lines of the two sides that stand beside each other in a change
/// (`computeRangeAlignment` with `innerHunkAlignment`): the sides are brought level again
/// wherever unchanged text stands before or after a changed stretch.
fn alignments(change: &LineChange, original: &[&str]) -> Vec<(Range<usize>, Range<usize>)> {
    let mut aligned = Vec::new();
    let (mut last_left, mut last_right) = (change.original.start, change.modified.start);
    let mut first = true;
    let mut emit = |left: usize, right: usize, force: bool| {
        if left < last_left || right < last_right {
            return;
        }
        if first {
            first = false;
        } else if !force && (left == last_left || right == last_right) {
            return;
        }
        if left == last_left && right == last_right {
            return;
        }
        aligned.push((last_left..left, last_right..right));
        (last_left, last_right) = (left, right);
    };
    for inner in &change.inner {
        // Unchanged text stands on the line before the changed stretch.
        if inner.original.start.byte > 0 && inner.modified.start.byte > 0 {
            emit(inner.original.start.line, inner.modified.start.line, false);
        }
        // Unchanged text stands on the line after it.
        let after = original
            .get(inner.original.end.line)
            .is_none_or(|line| inner.original.end.byte < line.len());
        if after {
            emit(inner.original.end.line, inner.modified.end.line, false);
        }
    }
    emit(change.original.end, change.modified.end, true);
    aligned
}

/// The diff of two texts.
pub fn diff_model(original: &str, modified: &str, ignore_trim_whitespace: bool) -> DiffModel {
    let before = text_lines(original);
    let after = text_lines(modified);
    let options = DiffOptions {
        ignore_trim_whitespace,
        max_computation_time: Some(MAX_COMPUTATION_TIME),
    };
    let diff = compute_diff(&before, &after, &options);
    let mut model = DiffModel::default();
    // The row of each view an unchanged line of the changed text stands in.
    let mut side_row = vec![None; after.len()];
    let mut inline_row = vec![None; after.len()];
    let plain = |number: usize, text: &str| Line {
        number,
        text: text.to_owned(),
        marks: Vec::new(),
        reach: Reach::Marks,
    };
    let (mut left_at, mut right_at) = (0, 0);
    let ends = (before.len(), after.len());
    let stops = diff.changes.iter().map(Some).chain(std::iter::once(None));
    for change in stops {
        let (left_until, right_until) = change.map_or(ends, |change| {
            (
                change.original.start.min(ends.0),
                change.modified.start.min(ends.1),
            )
        });
        // The unchanged lines up to the change, or to the end.
        while left_at < left_until && right_at < right_until {
            let (left, right) = (before[left_at], after[right_at]);
            side_row[right_at] = Some(model.side.len());
            inline_row[right_at] = Some(model.inline.len());
            model.side.push(SideRow::Same {
                left: left_at + 1,
                right: right_at + 1,
                text: left.to_owned(),
                right_text: (left != right).then(|| right.to_owned()),
            });
            model.inline.push(InlineRow::Same {
                left: left_at + 1,
                right: right_at + 1,
                text: right.to_owned(),
            });
            left_at += 1;
            right_at += 1;
        }
        // Monaco's changes do not always add up (see `compute_diff`): a line one text has
        // left over stands alone, in the inline view as a line of the changed text.
        while left_at < left_until {
            model.side.push(SideRow::Changed {
                left: Some(plain(left_at + 1, before[left_at])),
                right: None,
            });
            left_at += 1;
        }
        while right_at < right_until {
            model.side.push(SideRow::Changed {
                left: None,
                right: Some(plain(right_at + 1, after[right_at])),
            });
            model.inline.push(InlineRow::Same {
                left: left_at + 1,
                right: right_at + 1,
                text: after[right_at].to_owned(),
            });
            right_at += 1;
        }
        let Some(change) = change else {
            break;
        };
        let one_sided = change.original.is_empty() || change.modified.is_empty();
        let spans = |original: bool| -> Vec<Span> {
            let side = |inner: &super::monaco_diff::InnerChange| {
                if original {
                    inner.original
                } else {
                    inner.modified
                }
            };
            change.inner.iter().map(side).collect()
        };
        let removed = marked(&before, &change.original, one_sided, &spans(true));
        let added = marked(&after, &change.modified, one_sided, &spans(false));
        let line_of = |lines: &[Line], first: usize, index: usize| {
            index
                .checked_sub(first)
                .and_then(|at| lines.get(at))
                .cloned()
        };
        for (left, right) in alignments(change, &before) {
            for offset in 0..left.len().max(right.len()) {
                let left = (offset < left.len())
                    .then(|| line_of(&removed, change.original.start, left.start + offset))
                    .flatten();
                let right = (offset < right.len())
                    .then(|| line_of(&added, change.modified.start, right.start + offset))
                    .flatten();
                if left.is_some() || right.is_some() {
                    model.side.push(SideRow::Changed { left, right });
                }
            }
        }
        model.inline.extend(
            taken_out(&before, change)
                .into_iter()
                .map(InlineRow::Removed),
        );
        model.inline.extend(added.into_iter().map(InlineRow::Added));
        left_at = left_at.max(change.original.end.min(ends.0));
        right_at = right_at.max(change.modified.end.min(ends.1));
    }
    // With no change at all Monaco would fold every line away, and shows them all instead.
    if !diff.changes.is_empty() {
        let regions = unchanged_regions(
            &diff.changes,
            before.len(),
            after.len(),
            MINIMUM_HIDDEN,
            CONTEXT,
        );
        for region in regions {
            let fold = |rows: &[Option<usize>]| -> Option<Range<usize>> {
                let last = region.count.checked_sub(1)?;
                let start = (*rows.get(region.modified)?)?;
                let end = (*rows.get(region.modified + last)?)?;
                (end == start + last).then_some(start..end + 1)
            };
            model.side_folds.extend(fold(&side_row));
            model.inline_folds.extend(fold(&inline_row));
        }
    }
    model
}

/// The rows to lay out: every row, with each folded stretch not in
/// `expanded` replaced by one fold row.
pub fn visible_rows(
    total: usize,
    folds: &[Range<usize>],
    expanded: &HashSet<usize>,
) -> Vec<Visible> {
    let mut visible = Vec::with_capacity(total);
    let mut row = 0;
    for (index, fold) in folds.iter().enumerate() {
        if expanded.contains(&index) {
            continue;
        }
        visible.extend((row..fold.start).map(Visible::Row));
        visible.push(Visible::Fold {
            fold: index,
            count: fold.len(),
        });
        row = fold.end;
    }
    visible.extend((row..total).map(Visible::Row));
    visible
}

#[cfg(test)]
#[allow(clippy::single_range_in_vec_init)]
mod tests {
    use super::*;

    fn numbered(count: usize) -> Vec<String> {
        (1..=count).map(|n| format!("line {n}")).collect()
    }

    fn same(row: &SideRow) -> bool {
        matches!(row, SideRow::Same { .. })
    }

    #[test]
    fn pairs_changed_lines_and_marks_the_characters_that_differ() {
        let model = diff_model("a\nshutdown\nc", "a\nno shutdown\nc", false);
        assert_eq!(model.side.len(), 3);
        let SideRow::Changed {
            left: Some(left),
            right: Some(right),
        } = &model.side[1]
        else {
            panic!("a changed row: {:?}", model.side[1]);
        };
        assert_eq!((left.number, right.number), (2, 2));
        // Where the letters were put in, the other side is marked at the place alone.
        assert_eq!(left.marks, vec![0..0usize]);
        assert_eq!(right.marks, vec![0..3usize]);
        assert_eq!((left.reach, right.reach), (Reach::Marks, Reach::Marks));
        // Inline: the removed line above the added one, with no place marked in it.
        let InlineRow::Removed(removed) = &model.inline[1] else {
            panic!("a removed row: {:?}", model.inline[1]);
        };
        assert!(removed.marks.is_empty());
        assert_eq!(model.inline[2], InlineRow::Added(right.clone()));
        assert_eq!(model.inline.len(), 4);
    }

    #[test]
    fn ignores_whitespace_at_line_ends_when_asked() {
        let model = diff_model("  a\nb", "a  \nb", true);
        assert!(model.side.iter().all(same));
        assert_eq!(
            model.side[0],
            SideRow::Same {
                left: 1,
                right: 1,
                text: "  a".into(),
                right_text: Some("a  ".into())
            }
        );
        assert!(!same(&diff_model("  a\nb", "a  \nb", false).side[0]));
    }

    #[test]
    fn folds_long_unchanged_stretches_around_changes() {
        let before = numbered(40);
        let mut after = before.clone();
        after[19] = "changed".into();
        let model = diff_model(&before.join("\n"), &after.join("\n"), false);
        // Rows 0..16 fold (3 lines kept above the change), and 23..40 after it.
        assert_eq!(model.side_folds, [0..16, 23..40]);
        // Inline has the removed and the added line: one row more.
        assert_eq!(model.inline_folds, [0..16, 24..41]);
        let visible = visible_rows(model.side.len(), &model.side_folds, &HashSet::new());
        assert_eq!(visible[0], Visible::Fold { fold: 0, count: 16 });
        assert_eq!(visible[1], Visible::Row(16));
        assert_eq!(visible.len(), 1 + 7 + 1);
        let expanded: HashSet<usize> = [0].into();
        assert_eq!(
            visible_rows(model.side.len(), &model.side_folds, &expanded).len(),
            16 + 7 + 1
        );
    }

    #[test]
    fn keeps_short_stretches_and_identical_texts_unfolded() {
        let text = numbered(30).join("\n");
        assert!(diff_model(&text, &text, false).side_folds.is_empty());
        let model = diff_model("a\nb\nc\nd", "a\nb\nx\nd", false);
        assert!(model.side_folds.is_empty());
    }

    #[test]
    fn handles_empty_sides() {
        // An empty text is one empty line: it stands beside the first line put in.
        let model = diff_model("", "a\nb", false);
        assert_eq!(model.side.len(), 2);
        let SideRow::Changed {
            left: Some(left),
            right: Some(right),
        } = &model.side[0]
        else {
            panic!("a changed row: {:?}", model.side[0]);
        };
        assert_eq!((left.text.as_str(), right.text.as_str()), ("", "a"));
        assert_eq!((&left.marks, left.reach), (&vec![0..0], Reach::Marks));
        assert_eq!((&right.marks, right.reach), (&vec![0..1], Reach::Rest));
        assert!(matches!(
            &model.side[1],
            SideRow::Changed { left: None, right: Some(line) } if line.marks == [0..1]
        ));
        let same = diff_model("", "", false);
        assert_eq!((same.side.len(), same.inline.len()), (1, 1));
        assert!(same.side_folds.is_empty());
    }

    #[test]
    fn a_text_breaks_into_lines_as_in_monaco() {
        assert_eq!(text_lines(""), [""]);
        assert_eq!(text_lines("a\r\nb\rc\n"), ["a", "b", "c", ""]);
        assert_eq!(line_starts("a\r\nb\rc\n"), [0, 3, 5, 7]);
        // Line breaks of another kind are no change.
        let model = diff_model("a\r\nb\r\n", "a\nb\n", false);
        assert!(model.side.iter().all(same));
    }

    #[test]
    fn the_sides_are_level_again_where_unchanged_text_follows_a_change() {
        // A line put in between two changed lines: the changed lines stand beside each
        // other, as Monaco aligns the inside of a change.
        let model = diff_model("one = 1\ntwo = 2\n", "one = 10\nnew\ntwo = 20\n", false);
        let rows: Vec<(Option<usize>, Option<usize>)> = model
            .side
            .iter()
            .map(|row| match row {
                SideRow::Same { left, right, .. } => (Some(*left), Some(*right)),
                SideRow::Changed { left, right } => (
                    left.as_ref().map(|line| line.number),
                    right.as_ref().map(|line| line.number),
                ),
            })
            .collect();
        assert_eq!(
            rows,
            [
                (Some(1), Some(1)),
                (None, Some(2)),
                (Some(2), Some(3)),
                (Some(3), Some(4))
            ]
        );
    }
}
