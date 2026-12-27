//! How a comparison is laid out, apart from drawing it: the mode its room allows, how far a
//! change reaches on its line, the indent guides and the links of a line, and what each of the
//! two editors of a comparison holds (`diff_editor`): its lines, and the rows that stand
//! between them for what the other side has, for what is folded away, and for the lines taken
//! out that the inline view shows above the lines put in.

use std::ops::Range;

use muxus_ui::gpui_kit::HighlightStyle;
use muxus_ui::gpui_kit::base::input::Rope;
use muxus_ui::gpui_kit::component::highlighter::{LanguageRegistry, SyntaxHighlighter};
use muxus_ui::syntax::MonacoTokens;

use super::rows::{DiffModel, InlineRow, Line, SideRow, Visible, diff_model};
use crate::features::sftp::editor::indentation::guess_indentation;
use crate::util::code_editor::MAX_HIGHLIGHT_BYTES;

/// Narrower than this, the two sides are shown as one (`renderSideBySideInlineBreakpoint`).
pub const INLINE_BREAKPOINT: f32 = 700.;

/// How a comparison is laid out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DiffMode {
    #[default]
    SideBySide,
    Inline,
}

/// The mode the view is drawn in: the two sides are shown as one where room is short
/// (`useInlineViewWhenSpaceIsLimited`).
pub fn effective_mode(mode: DiffMode, width: Option<f32>) -> DiffMode {
    match width {
        Some(width) if width < INLINE_BREAKPOINT => DiffMode::Inline,
        _ => mode,
    }
}

/// How far the darker tint of a change goes on a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    /// The changed characters.
    Marks,
    /// The changed characters and the rest of the row after the line: the change goes on
    /// into lines the other side does not have.
    Rest,
    /// The whole row: the line is on one side only.
    Whole,
    /// The line's letters and no more of its row: the line is on one side only, and the
    /// text ends with it, so no line break is part of the change.
    Text,
}

/// The changed characters of a line as they are drawn: all of it where the line is on one
/// side only, and the last change through the line's end where it goes on into the next.
/// An empty range is a place where the other side has letters this one lacks.
pub fn drawn_marks(marks: &[Range<usize>], reach: Reach, len: usize) -> Vec<Range<usize>> {
    match reach {
        Reach::Whole | Reach::Text => std::iter::once(0..len).collect(),
        Reach::Marks => marks.to_vec(),
        Reach::Rest => {
            let mut marks = marks.to_vec();
            if let Some(last) = marks.iter().rposition(|mark| !mark.is_empty()) {
                marks[last].end = len;
                marks.truncate(last + 1);
            }
            marks
        }
    }
}

/// Whether the last change of a line ends it, give or take a character: an editor joins
/// changes that so little keeps apart, here the line's change and the line break after it.
fn reaches_end(line: &Line) -> bool {
    let last = line.marks.iter().rev().find(|mark| !mark.is_empty());
    last.is_some_and(|mark| {
        line.text
            .get(mark.end..)
            .is_some_and(|rest| rest.chars().count() <= 1)
    })
}

fn paired_reach(line: &Line, runs_on: bool) -> Reach {
    if runs_on && reaches_end(line) {
        Reach::Rest
    } else {
        Reach::Marks
    }
}

/// The reach of the change on the left and on the right of each side-by-side row, as an
/// editor draws it.
pub fn side_reach(rows: &[SideRow]) -> Vec<(Reach, Reach)> {
    let paired = |row: &SideRow| {
        matches!(
            row,
            SideRow::Changed {
                left: Some(_),
                right: Some(_)
            }
        )
    };
    // The rows of the last change, when nothing follows it: there both texts end, and no
    // line break stands after their last lines for a change to go on over.
    let tail = rows
        .iter()
        .rposition(|row| matches!(row, SideRow::Same { .. }))
        .map_or(0, |at| at + 1);
    rows.iter()
        .enumerate()
        .map(|(index, row)| match row {
            SideRow::Changed {
                left: Some(left),
                right: Some(right),
            } => {
                let (more_left, more_right) = match rows.get(index + 1) {
                    Some(SideRow::Changed { left, right }) => (
                        left.is_some() && right.is_none(),
                        left.is_none() && right.is_some(),
                    ),
                    _ => (false, false),
                };
                let ends = index >= tail;
                (
                    paired_reach(left, more_left || (more_right && !ends)),
                    paired_reach(right, more_right || (more_left && !ends)),
                )
            }
            SideRow::Changed { .. } => {
                let last = index + 1 == rows.len() && rows[tail..index].iter().any(paired);
                let reach = if last { Reach::Text } else { Reach::Whole };
                (reach, reach)
            }
            SideRow::Same { .. } => (Reach::Marks, Reach::Marks),
        })
        .collect()
}

/// The same for the rows of the inline view, where the lines taken out of a change stand
/// above the lines put in.
pub fn inline_reach(rows: &[InlineRow]) -> Vec<Reach> {
    let mut reach = vec![Reach::Marks; rows.len()];
    let line_of = |row: &InlineRow| match row {
        InlineRow::Removed(line) | InlineRow::Added(line) => Some(line.clone()),
        InlineRow::Same { .. } => None,
    };
    let mut at = 0;
    while at < rows.len() {
        let removed = rows[at..]
            .iter()
            .take_while(|row| matches!(row, InlineRow::Removed(_)))
            .count();
        let added = rows[at + removed..]
            .iter()
            .take_while(|row| matches!(row, InlineRow::Added(_)))
            .count();
        if removed + added == 0 {
            at += 1;
            continue;
        }
        let paired = removed.min(added);
        // Nothing follows the last change: there both texts end.
        let ends = at + removed + added == rows.len();
        for (start, count) in [(at, removed), (at + removed, added)] {
            for offset in 0..count {
                reach[start + offset] = if offset >= paired {
                    if ends && paired > 0 && offset + 1 == count {
                        Reach::Text
                    } else {
                        Reach::Whole
                    }
                } else {
                    // The side with fewer lines ends with its last one: no line break
                    // stands after it for the change to go on over.
                    let runs_on =
                        offset + 1 == paired && removed != added && !(ends && count == paired);
                    line_of(&rows[start + offset])
                        .map_or(Reach::Marks, |line| paired_reach(&line, runs_on))
                };
            }
        }
        at += removed + added;
    }
    reach
}

/// The columns a line is indented by, a tab reaching the next stop; `None` for a line of
/// nothing but white space (`computeIndentLevel`).
fn indent_columns(line: &str, tab: usize) -> Option<usize> {
    let mut columns = 0;
    for byte in line.bytes() {
        match byte {
            b' ' => columns += 1,
            b'\t' => columns = columns - columns % tab + tab,
            b'\r' => {}
            _ => return Some(columns),
        }
    }
    None
}

/// The indent guides of a text's lines, as an editor draws them (`getLinesIndentGuides`).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Guides {
    /// The columns of one step of indentation, as the text itself tells
    /// (`detectIndentation`).
    pub size: usize,
    /// For each line, how many guides it has: in any language, and in one whose blocks end
    /// with their indentation (`offSide`), where a blank line after a block has fewer.
    pub counts: Vec<(u8, u8)>,
}

pub fn indent_guides(text: &str) -> Guides {
    let (_, size) = guess_indentation(text, 4, true);
    let size = size.max(1);
    let indents: Vec<Option<usize>> = text
        .split('\n')
        .map(|line| indent_columns(line, size))
        .collect();
    // For each line, the indentation of the nearest line below it that has text.
    let mut below = vec![None; indents.len()];
    let mut next = None;
    for (index, indent) in indents.iter().enumerate().rev() {
        below[index] = next;
        if indent.is_some() {
            next = *indent;
        }
    }
    let cap = |count: usize| count.min(usize::from(u8::MAX)) as u8;
    let mut above = None;
    let counts = indents
        .iter()
        .zip(below)
        .map(|(indent, below)| {
            if let Some(indent) = *indent {
                above = Some(indent);
                let count = cap(indent.div_ceil(size));
                return (count, count);
            }
            // A blank line takes its guides from the lines around it.
            match (above, below) {
                (Some(above), Some(below)) if above < below => {
                    let count = cap(1 + above / size);
                    (count, count)
                }
                (Some(above), Some(below)) if above == below => {
                    let count = cap(below.div_ceil(size));
                    (count, count)
                }
                (Some(_), Some(below)) => (cap(1 + below / size), cap(below.div_ceil(size))),
                _ => (0, 0),
            }
        })
        .collect();
    Guides { size, counts }
}

/// The rows of two texts and what is drawn on them.
pub struct Computed {
    pub model: DiffModel,
    pub side_reach: Vec<(Reach, Reach)>,
    pub inline_reach: Vec<Reach>,
    /// Of the original, then of the changed text.
    pub guides: [Guides; 2],
}

impl Computed {
    pub fn of(original: &str, modified: &str, ignore_trim_whitespace: bool) -> Self {
        let model = diff_model(original, modified, ignore_trim_whitespace);
        Self {
            side_reach: side_reach(&model.side),
            inline_reach: inline_reach(&model.inline),
            guides: [indent_guides(original), indent_guides(modified)],
            model,
        }
    }
}

/// One side's syntax, read off its whole text; the colors of a line are asked for when it
/// is drawn.
pub struct Syntax {
    highlighter: SyntaxHighlighter,
    /// Where each line starts in the text.
    starts: Vec<usize>,
}

impl Syntax {
    pub fn new(text: &str, grammar: &str) -> Option<Self> {
        if text.is_empty() || text.len() > MAX_HIGHLIGHT_BYTES {
            return None;
        }
        LanguageRegistry::singleton().language(grammar)?;
        let mut highlighter = SyntaxHighlighter::new(grammar);
        highlighter.update(None, &Rope::from(text), None);
        let mut starts = vec![0];
        starts.extend(text.match_indices('\n').map(|(at, _)| at + 1));
        Some(Self {
            highlighter,
            starts,
        })
    }

    /// The colors of line `number` (from 1), as ranges of its text.
    pub fn line(
        &self,
        number: usize,
        text: &str,
        tokens: &MonacoTokens,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let Some(&start) = number
            .checked_sub(1)
            .and_then(|index| self.starts.get(index))
        else {
            return Vec::new();
        };
        self.highlighter
            .styles(&(start..start + text.len()), tokens)
            .into_iter()
            .filter_map(|(run, style)| {
                let run =
                    run.start.saturating_sub(start)..run.end.saturating_sub(start).min(text.len());
                (run.start < run.end
                    && text.is_char_boundary(run.start)
                    && text.is_char_boundary(run.end))
                .then_some((run, style))
            })
            .collect()
    }
}

// --- what each editor holds -----------------------------------------------------------------

/// A row that stands between the lines of an editor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gap {
    /// The other side has a line here: striped, as an editor fills it.
    Filler,
    /// Unchanged lines folded away: which of the view's folds, and how many lines.
    Hidden { fold: usize, count: usize },
    /// A line taken out, which the inline view shows above the lines put in: a row of the
    /// model's inline rows, and which of the rows a long line goes on in.
    Removed { row: usize, part: usize },
}

/// The texts' `tabSize`.
pub const TAB_SIZE: usize = 2;
/// Monaco's `wordWrapBreakBeforeCharacters` and `wordWrapBreakAfterCharacters`.
const BREAK_BEFORE: &str = "([{‘“〈《「『【〔（［｛｢£¥＄￡￥+＋";
const BREAK_AFTER: &str = " \t})]?|/&.,;¢°′″‰℃、。｡､￠，．：；？！％・･ゝゞヽヾーァィゥェォッャュョヮヵヶぁぃぅぇぉっゃゅょゎゕゖㇰㇱㇲㇳㇴㇵㇶㇷㇸㇹㇺㇻㇼㇽㇾㇿ々〻ｧｨｩｪｫｬｭｮｯｰ”〉》」』】〕）］｝｣";
/// The columns a wide character takes (`typicalFullwidthCharacterWidth` over the width of
/// a letter; the browser measures it on whatever font the machine has for such characters).
const WIDE: usize = 2;

/// What a character does to the row it stands in (`WrappingCharacterClassifier`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Breaks {
    Nowhere,
    Before,
    After,
    Ideographic,
}

fn breaks_of(unit: u16) -> Breaks {
    if unit >= 256 && matches!(unit, 0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF) {
        return Breaks::Ideographic;
    }
    let listed = |list: &str| list.encode_utf16().any(|other| other == unit);
    if listed(BREAK_AFTER) {
        Breaks::After
    } else if listed(BREAK_BEFORE) {
        Breaks::Before
    } else {
        Breaks::Nowhere
    }
}

/// Where Monaco breaks a line too long for `columns` letters into rows, as byte offsets
/// (`createLineBreaks` of its `monospaceLineBreaksComputer`, with the rows after the first
/// one level further in than the line: `wrappingIndent: 'indent'`). Nothing for a line that
/// fits. Monaco counts in UTF-16 units, so this does too.
pub fn monaco_breaks(text: &str, columns: usize, tab_size: usize) -> Vec<usize> {
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() <= 1 || columns == 0 || tab_size == 0 {
        return Vec::new();
    }
    let high = |unit: u16| (0xD800..=0xDBFF).contains(&unit);
    let width = |unit: u16, column: usize| {
        if unit == 9 {
            tab_size - column % tab_size
        } else if matches!(unit, 0x2E80..=0xD7AF | 0xF900..=0xFAFF | 0xFF01..=0xFF5E) || unit < 32 {
            WIDE
        } else {
            1
        }
    };
    // How far in the rows after the first stand (`computeWrappedTextIndentLength`): the
    // line's own blanks and one level more, unless nothing would fit beside them.
    let indent = units
        .iter()
        .position(|&unit| unit != 32 && unit != 9)
        .map_or(0, |first| {
            let mut indent = units[..first].iter().fold(0, |indent, &unit| {
                indent
                    + if unit == 9 {
                        tab_size - indent % tab_size
                    } else {
                        1
                    }
            });
            indent += tab_size - indent % tab_size;
            if indent + WIDE > columns { 0 } else { indent }
        });
    let later = columns - indent;
    let mut found: Vec<usize> = Vec::new();
    // The last place the row could be broken at, and how wide the row is up to it.
    let (mut place, mut place_width) = (0, 0);
    let mut limit = columns;
    let mut before = units[0];
    let mut column = width(before, 0);
    let mut at = 1;
    if high(before) {
        // The two halves of a character outside the BMP are never parted.
        column += 1;
        before = units[1];
        at = 2;
    }
    let mut before = breaks_of(before);
    while at < units.len() {
        let start = at;
        let unit = units[at];
        let (kind, wide) = if high(unit) {
            at += 1;
            (Breaks::Nowhere, 2)
        } else {
            (breaks_of(unit), width(unit, column))
        };
        let can_break = unit != 32
            && ((before == Breaks::After && kind != Breaks::After)
                || (before != Breaks::Before && kind == Breaks::Before)
                || (before == Breaks::Ideographic && kind != Breaks::After)
                || (kind == Breaks::Ideographic && before != Breaks::Before));
        if can_break {
            (place, place_width) = (start, column);
        }
        column += wide;
        if column > limit {
            if place == 0 || column - place_width > later {
                // No place to break at: the row ends before this character.
                (place, place_width) = (start, column - wide);
            }
            if place > found.last().copied().unwrap_or(0) {
                found.push(place);
                limit = place_width + later;
                place = 0;
            }
        }
        before = kind;
        at += 1;
    }
    // From UTF-16 units to bytes.
    let mut bytes = Vec::with_capacity(found.len());
    let (mut unit, mut next) = (0, 0);
    for (byte, character) in text.char_indices() {
        if next == found.len() {
            break;
        }
        if unit == found[next] {
            bytes.push(byte);
            next += 1;
        }
        unit += character.len_utf16();
    }
    bytes
}

/// What happened to a line an editor holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Same,
    Removed,
    Added,
}

/// A line an editor of a comparison holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaneLine {
    /// The line's number in its text, from 1.
    pub number: usize,
    /// In the inline view, the number an unchanged line has in the original.
    pub other: Option<usize>,
    pub change: Change,
    pub reach: Reach,
    /// The changed characters, as byte ranges of the line.
    pub marks: Vec<Range<usize>>,
    /// The line of the other editor that stands on the same row, if it has one there.
    pub pair: Option<usize>,
    /// The rows that stand above the line, from the top.
    pub above: Vec<Gap>,
}

/// What an editor of a comparison holds: the lines that are shown, without those folded
/// away, and the rows between them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PanePlan {
    /// The lines, one after the other.
    pub text: String,
    pub lines: Vec<PaneLine>,
    /// Where each line starts in `text`.
    pub starts: Vec<usize>,
    /// The rows under the last line.
    pub below: Vec<Gap>,
    /// How many letters fit in a row, where long lines go on in the next one: what the
    /// lines taken out were broken into rows for.
    pub columns: Option<usize>,
}

impl PanePlan {
    /// The line an offset of `text` is on.
    pub fn line_at(&self, offset: usize) -> usize {
        self.starts
            .partition_point(|&start| start <= offset)
            .saturating_sub(1)
    }

    /// The bytes of `text` a line takes, without its line break.
    pub fn line_range(&self, line: usize) -> Range<usize> {
        let start = self.starts.get(line).copied().unwrap_or(self.text.len());
        let end = self
            .starts
            .get(line + 1)
            .map_or(self.text.len(), |next| next - 1);
        start..end.max(start)
    }

    /// The line that shows line `number` of the whole text, if it is not folded away.
    pub fn line_of(&self, number: usize) -> Option<usize> {
        let at = self.lines.partition_point(|line| line.number < number);
        (self.lines.get(at)?.number == number).then_some(at)
    }

    /// The stretch of the whole text a selection of the lines shown stands for: what is
    /// folded away between its ends belongs to it, as in an editor that only hides it.
    /// `text_starts` is where each line of the whole text starts, `text_len` its length.
    pub fn selection_in_text(
        &self,
        text_starts: &[usize],
        text_len: usize,
        selection: &Range<usize>,
    ) -> Range<usize> {
        let at = |offset: usize| {
            let line = self.line_at(offset);
            let (Some(shown), Some(start)) = (self.lines.get(line), self.starts.get(line)) else {
                return 0;
            };
            let line_start = shown
                .number
                .checked_sub(1)
                .and_then(|index| text_starts.get(index))
                .copied()
                .unwrap_or(text_len);
            (line_start + offset.saturating_sub(*start)).min(text_len)
        };
        let (start, end) = (at(selection.start), at(selection.end));
        start..end.max(start)
    }
}

#[derive(Default)]
struct PaneBuilder {
    plan: PanePlan,
    pending: Vec<Gap>,
}

impl PaneBuilder {
    fn gap(&mut self, gap: Gap) {
        self.pending.push(gap);
    }

    fn line(&mut self, text: &str, line: PaneLine) {
        if !self.plan.lines.is_empty() {
            self.plan.text.push('\n');
        }
        self.plan.starts.push(self.plan.text.len());
        self.plan.text.push_str(text);
        self.plan.lines.push(PaneLine {
            above: std::mem::take(&mut self.pending),
            ..line
        });
    }

    /// An editor always has a line: one of an empty text takes the first row, changed when
    /// the other side has lines there.
    fn finish(mut self, change: Change) -> PanePlan {
        if self.plan.lines.is_empty() {
            let mut above = std::mem::take(&mut self.pending);
            let filled = above.first() == Some(&Gap::Filler);
            if filled {
                above.remove(0);
            }
            let changed = filled || above.iter().any(|gap| matches!(gap, Gap::Removed { .. }));
            self.plan.starts.push(0);
            self.plan.lines.push(PaneLine {
                number: 1,
                other: None,
                change: if changed { change } else { Change::Same },
                reach: Reach::Marks,
                marks: Vec::new(),
                pair: filled.then_some(0),
                above: Vec::new(),
            });
            if filled {
                self.plan.below = above;
            } else {
                self.plan.lines[0].above = above;
            }
        } else {
            self.plan.below = self.pending;
        }
        self.plan
    }
}

/// The original's editor and the changed text's, side by side: `visible` are the rows of
/// the model's side-by-side view that are not folded away.
pub fn side_plans(computed: &Computed, visible: &[Visible]) -> [PanePlan; 2] {
    let mut left = PaneBuilder::default();
    let mut right = PaneBuilder::default();
    for item in visible {
        let index = match *item {
            Visible::Fold { fold, count } => {
                left.gap(Gap::Hidden { fold, count });
                right.gap(Gap::Hidden { fold, count });
                continue;
            }
            Visible::Row(index) => index,
        };
        let (Some(row), Some(&reach)) = (
            computed.model.side.get(index),
            computed.side_reach.get(index),
        ) else {
            continue;
        };
        let at = (left.plan.lines.len(), right.plan.lines.len());
        let same = |number: usize, pair: usize| PaneLine {
            number,
            other: None,
            change: Change::Same,
            reach: Reach::Marks,
            marks: Vec::new(),
            pair: Some(pair),
            above: Vec::new(),
        };
        let changed = |line: &Line, change: Change, reach: Reach, pair: Option<usize>| PaneLine {
            number: line.number,
            other: None,
            change,
            reach,
            marks: line.marks.clone(),
            pair,
            above: Vec::new(),
        };
        match row {
            SideRow::Same {
                left: left_number,
                right: right_number,
                text,
                right_text,
            } => {
                left.line(text, same(*left_number, at.1));
                right.line(
                    right_text.as_deref().unwrap_or(text),
                    same(*right_number, at.0),
                );
            }
            SideRow::Changed {
                left: removed,
                right: added,
            } => {
                match removed {
                    Some(line) => left.line(
                        &line.text,
                        changed(line, Change::Removed, reach.0, added.as_ref().map(|_| at.1)),
                    ),
                    None => left.gap(Gap::Filler),
                }
                match added {
                    Some(line) => right.line(
                        &line.text,
                        changed(line, Change::Added, reach.1, removed.as_ref().map(|_| at.0)),
                    ),
                    None => right.gap(Gap::Filler),
                }
            }
        }
    }
    let mut plans = [left.finish(Change::Removed), right.finish(Change::Added)];
    // The line an empty text was given stands beside the other side's first line.
    for side in 0..2 {
        if plans[side].lines.len() == 1 && plans[side].lines[0].pair == Some(0) {
            if let Some(first) = plans[1 - side].lines.first_mut()
                && first.pair.is_none()
            {
                first.pair = Some(0);
            }
        }
    }
    plans
}

/// The one editor of the inline view: the changed text, with the lines taken out standing
/// above the lines put in. `visible` are the rows of the model's inline view.
pub fn inline_plan(computed: &Computed, visible: &[Visible], columns: Option<usize>) -> PanePlan {
    let mut pane = PaneBuilder::default();
    for item in visible {
        let index = match *item {
            Visible::Fold { fold, count } => {
                pane.gap(Gap::Hidden { fold, count });
                continue;
            }
            Visible::Row(index) => index,
        };
        match computed.model.inline.get(index) {
            Some(InlineRow::Same { left, right, text }) => pane.line(
                text,
                PaneLine {
                    number: *right,
                    other: Some(*left),
                    change: Change::Same,
                    reach: Reach::Marks,
                    marks: Vec::new(),
                    pair: None,
                    above: Vec::new(),
                },
            ),
            Some(InlineRow::Removed(line)) => {
                // A long line goes on in as many rows as Monaco breaks it into.
                let rows = columns.map_or(1, |columns| {
                    monaco_breaks(&line.text, columns, TAB_SIZE).len() + 1
                });
                for part in 0..rows {
                    pane.gap(Gap::Removed { row: index, part });
                }
            }
            Some(InlineRow::Added(line)) => pane.line(
                &line.text,
                PaneLine {
                    number: line.number,
                    other: None,
                    change: Change::Added,
                    reach: computed
                        .inline_reach
                        .get(index)
                        .copied()
                        .unwrap_or(Reach::Marks),
                    marks: line.marks.clone(),
                    pair: None,
                    above: Vec::new(),
                },
            ),
            None => {}
        }
    }
    let mut plan = pane.finish(Change::Added);
    plan.columns = columns;
    plan
}

/// Where each line of a text starts.
pub fn line_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0];
    starts.extend(text.match_indices('\n').map(|(at, _)| at + 1));
    starts
}

/// The lines (as the editors number them, from 0) where a change starts, in a plan: the
/// first line of each run of changed lines, and a line that has rows of the other side or
/// lines taken out above it.
pub fn change_starts(plan: &PanePlan) -> Vec<usize> {
    let mut starts = Vec::new();
    let mut inside = false;
    for (index, line) in plan.lines.iter().enumerate() {
        let gap = line
            .above
            .iter()
            .any(|gap| matches!(gap, Gap::Filler | Gap::Removed { .. }));
        let changed = line.change != Change::Same;
        let hidden = line
            .above
            .iter()
            .any(|gap| matches!(gap, Gap::Hidden { .. }));
        if hidden {
            inside = false;
        }
        if (changed || gap) && !inside {
            starts.push(index);
        }
        inside = changed;
    }
    starts
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::features::compare::rows::visible_rows;

    const BEFORE: &str = "services:\n  edge:\n    image: ghcr.io/acme/edge:2.8.1\n    healthcheck:\n      interval: 10s\n";
    const AFTER: &str = "services:\n  edge:\n    image: ghcr.io/acme/edge:2.14.1\n    healthcheck:\n      interval: 5s\n      retries: 3\n";

    #[test]
    fn a_line_has_a_guide_for_each_step_it_is_indented_by() {
        let text =
            "services:\n  edge:\n    ports:\n      - \"80:8080\"\n\n    restart: no\n\nvolumes:\n";
        let guides = indent_guides(text);
        assert_eq!(guides.size, 2);
        assert_eq!(
            guides.counts,
            [
                (0, 0),
                (1, 1),
                (2, 2),
                (3, 3),
                // A blank line after a deeper block: as deep as the line below it, and one
                // deeper where the language has brackets to close.
                (3, 2),
                (2, 2),
                (1, 0),
                (0, 0),
                // Nothing follows the last line break.
                (0, 0),
            ]
        );
        // Tabs reach the next stop.
        assert_eq!(indent_columns("\t  x", 4), Some(6));
        assert_eq!(indent_columns("  \tx", 4), Some(4));
        assert_eq!(indent_columns("   \r", 4), None);
        assert_eq!(indent_guides("").counts, [(0, 0)]);
    }

    #[test]
    fn two_sides_need_room() {
        let side = DiffMode::SideBySide;
        assert_eq!(effective_mode(side, None), side);
        assert_eq!(effective_mode(side, Some(700.)), side);
        assert_eq!(effective_mode(side, Some(699.5)), DiffMode::Inline);
        assert_eq!(
            effective_mode(DiffMode::Inline, Some(1400.)),
            DiffMode::Inline
        );
    }

    #[test]
    fn a_change_that_goes_on_into_new_lines_is_drawn_to_the_end_of_its_row() {
        let computed = Computed::of(BEFORE, AFTER, false);
        // Side by side: two lines the same, the image, the health check, the interval with
        // the line added under it, and the empty line after the last line break.
        assert_eq!(computed.model.side.len(), 7);
        assert_eq!(
            computed.side_reach,
            vec![
                (Reach::Marks, Reach::Marks),
                (Reach::Marks, Reach::Marks),
                // "2.8.1" became "2.14.1": the characters only.
                (Reach::Marks, Reach::Marks),
                (Reach::Marks, Reach::Marks),
                // "10s" became "5s" and a line more: both to the end of the row.
                (Reach::Rest, Reach::Rest),
                (Reach::Whole, Reach::Whole),
                (Reach::Marks, Reach::Marks),
            ]
        );
        // Inline: each change's lines taken out stand above its lines put in.
        assert_eq!(
            computed.inline_reach,
            vec![
                Reach::Marks,
                Reach::Marks,
                Reach::Marks,
                Reach::Marks,
                Reach::Marks,
                Reach::Rest,
                Reach::Rest,
                Reach::Whole,
                Reach::Marks,
            ]
        );
    }

    #[test]
    fn a_change_inside_a_line_stays_inside_it() {
        // As many lines before as after: nothing runs on.
        let computed = Computed::of("a = 10s\nb\n", "a = 5s\nb\n", false);
        assert_eq!(computed.side_reach[0], (Reach::Marks, Reach::Marks));
        // The change is far from the end of its line.
        let computed = Computed::of(
            "port: 80 # the edge\n",
            "port: 8080 # the edge\nmore\n",
            false,
        );
        assert_eq!(computed.side_reach[0], (Reach::Marks, Reach::Marks));
        assert_eq!(computed.side_reach[1], (Reach::Whole, Reach::Whole));
        // Lines only taken out, and lines only put in.
        let computed = Computed::of("a\nb\nc\n", "a\nc\n", false);
        assert_eq!(computed.side_reach[1], (Reach::Whole, Reach::Whole));
        assert_eq!(computed.inline_reach[1], Reach::Whole);
    }

    #[test]
    fn colors_a_line_as_its_language_reads_it() {
        let syntax = Syntax::new(AFTER, "yaml").expect("the yaml grammar is bundled");
        let tokens = MonacoTokens::new(false, "yaml");
        let key = syntax.line(1, "services:", &tokens);
        assert!(
            key.iter()
                .any(|(range, style)| range.start == 0 && range.end >= 8 && style.color.is_some()),
            "{key:?}"
        );
        // A line's colors are ranges of that line, whatever stands before it.
        let image = "    image: ghcr.io/acme/edge:2.14.1";
        let runs = syntax.line(3, image, &tokens);
        assert!(runs.iter().all(|(range, _)| range.end <= image.len()));
        assert!(
            runs.iter()
                .any(|(range, style)| image[range.clone()].contains("image")
                    && style.color.is_some()),
            "{runs:?}"
        );
        // A line the text does not have, and a text of no known language.
        assert!(syntax.line(99, "x", &tokens).is_empty());
        assert!(Syntax::new(AFTER, "no-such-grammar").is_none());
        assert!(Syntax::new("", "yaml").is_none());
    }

    fn plans(before: &str, after: &str) -> ([PanePlan; 2], PanePlan) {
        let computed = Computed::of(before, after, false);
        let none = HashSet::new();
        let model = &computed.model;
        let side = visible_rows(model.side.len(), &model.side_folds, &none);
        let inline = visible_rows(model.inline.len(), &model.inline_folds, &none);
        (
            side_plans(&computed, &side),
            inline_plan(&computed, &inline, None),
        )
    }

    #[test]
    fn each_editor_holds_its_lines_and_rows_for_what_the_other_has() {
        let ([left, right], inline) = plans(BEFORE, AFTER);
        assert_eq!(left.text, BEFORE);
        assert_eq!(right.text, AFTER);
        assert_eq!((left.lines.len(), right.lines.len()), (6, 7));
        // The line added under the interval has a striped row beside it, above the empty
        // line after the original's last line break.
        assert_eq!(left.lines[5].above, [Gap::Filler]);
        assert!(right.lines.iter().all(|line| line.above.is_empty()));
        assert!(left.below.is_empty() && right.below.is_empty());
        assert_eq!(left.lines[5].pair, Some(6));
        assert_eq!(right.lines[5].pair, None);
        assert_eq!(right.lines[6].pair, Some(5));
        assert_eq!(
            (left.lines[2].change, right.lines[2].change),
            (Change::Removed, Change::Added)
        );
        assert_eq!(
            (right.lines[5].change, right.lines[5].reach),
            (Change::Added, Reach::Whole)
        );
        assert_eq!(right.lines[5].number, 6);
        assert_eq!(left.line_range(1), 10..17);
        assert_eq!(left.line_at(12), 1);
        // One column: each change's lines taken out stand above its lines put in.
        assert_eq!(inline.text, AFTER);
        assert_eq!(inline.lines[2].above, [Gap::Removed { row: 2, part: 0 }]);
        assert_eq!(inline.lines[4].above, [Gap::Removed { row: 5, part: 0 }]);
        assert_eq!(inline.lines[0].other, Some(1));
        assert_eq!(
            (inline.lines[6].number, inline.lines[6].other),
            (7, Some(6))
        );
        assert_eq!(inline.lines[2].other, None);
    }

    #[test]
    fn folded_lines_are_left_out_and_copied_all_the_same() {
        let before: String = (1..=40).map(|n| format!("line {n}\n")).collect();
        let after = before
            .replace("line 5\n", "line five\n")
            .replace("line 35\n", "line thirty-five\n");
        let ([left, right], _) = plans(&before, &after);
        // Three lines stay around each change; what lies between them is one row.
        let numbers: Vec<usize> = right.lines.iter().map(|line| line.number).collect();
        let shown: Vec<usize> = (1..=8).chain(32..=41).collect();
        assert_eq!(numbers, shown);
        let hidden = Gap::Hidden { fold: 0, count: 23 };
        assert_eq!(right.lines[8].above, [hidden]);
        assert_eq!(left.lines[8].above, [hidden]);
        assert_eq!(right.line_of(32), Some(8));
        assert_eq!(right.line_of(20), None);
        // A selection from line 8 to line 32 takes the lines between them with it.
        let starts = line_starts(&after);
        let selection = right.line_range(7).start..right.line_range(8).end;
        let copied = right.selection_in_text(&starts, after.len(), &selection);
        let text = &after[copied];
        assert!(text.starts_with("line 8\nline 9\n") && text.ends_with("line 31\nline 32"));
        assert_eq!(text.lines().count(), 25);
        // The whole of what is shown is the whole text.
        let all = right.selection_in_text(&starts, after.len(), &(0..right.text.len()));
        assert_eq!(all, 0..after.len());
        // Part of a line stays that part.
        let part = right.line_range(8).start + 5..right.line_range(8).start + 7;
        assert_eq!(
            &after[right.selection_in_text(&starts, after.len(), &part)],
            "32"
        );
    }

    #[test]
    fn an_empty_text_still_has_a_line() {
        let ([left, right], _) = plans("", "a\nb");
        assert_eq!(left.text, "");
        assert_eq!(left.lines.len(), 1);
        assert_eq!(
            (
                left.lines[0].number,
                left.lines[0].change,
                left.lines[0].pair
            ),
            (1, Change::Removed, Some(0))
        );
        assert_eq!(left.below, [Gap::Filler]);
        assert_eq!(right.lines[0].pair, Some(0));
        assert_eq!(right.lines[1].pair, None);
        // A text all of whose lines were taken out shows them above its one empty line.
        let (_, inline) = plans("a\nb", "");
        assert_eq!(inline.lines.len(), 1);
        assert_eq!(inline.lines[0].change, Change::Added);
        assert_eq!(
            inline.lines[0].above,
            [
                Gap::Removed { row: 0, part: 0 },
                Gap::Removed { row: 1, part: 0 }
            ]
        );
        let ([left, right], inline) = plans("", "");
        for plan in [left, right, inline] {
            assert_eq!(plan.lines.len(), 1);
            assert_eq!(plan.lines[0].change, Change::Same);
            assert!(plan.lines[0].above.is_empty() && plan.below.is_empty());
        }
    }

    #[test]
    fn a_change_starts_on_its_first_line() {
        let ([left, right], inline) = plans(BEFORE, AFTER);
        // The image, and the interval with the line added under it.
        assert_eq!(change_starts(&right), [2, 4]);
        assert_eq!(change_starts(&left), [2, 4]);
        assert_eq!(change_starts(&inline), [2, 4]);
        let ([left, _], _) = plans("a\nb\nc", "a\nc");
        // A line the other side does not have, between two unchanged ones.
        assert_eq!(change_starts(&left), [1]);
        let ([_, right], _) = plans("a\nb\nc", "a\nc");
        assert_eq!(change_starts(&right), [1]);
    }

    #[test]
    fn a_change_that_ends_both_texts_stops_where_they_end() {
        // No line break stands after the last lines: the side with fewer lines is marked at
        // its letters, and the last line only the other side has is marked as far as its
        // letters go.
        let computed = Computed::of("a\nx: 10s", "a\nx: 5s\nr: 3", false);
        assert_eq!(
            computed.side_reach[1..],
            [(Reach::Marks, Reach::Rest), (Reach::Text, Reach::Text)]
        );
        assert_eq!(
            computed.inline_reach[1..],
            [Reach::Marks, Reach::Rest, Reach::Text]
        );
        // With a line after them the change goes on over the line breaks.
        let computed = Computed::of("a\nx: 10s\n", "a\nx: 5s\nr: 3\n", false);
        assert_eq!(
            computed.side_reach[1..3],
            [(Reach::Rest, Reach::Rest), (Reach::Whole, Reach::Whole)]
        );
        assert_eq!(
            computed.inline_reach[1..4],
            [Reach::Rest, Reach::Rest, Reach::Whole]
        );
        // Lines only one side has at the end of both texts are marked as wide as their rows.
        let computed = Computed::of("a", "a\nb\nc", false);
        assert_eq!(
            computed.side_reach[1..],
            [(Reach::Whole, Reach::Whole), (Reach::Whole, Reach::Whole)]
        );
    }

    #[test]
    fn marks_are_drawn_through_the_line_where_the_change_goes_on() {
        let marks = [2..4, 6..6];
        assert_eq!(drawn_marks(&marks, Reach::Marks, 9), marks);
        assert_eq!(drawn_marks(&marks, Reach::Rest, 9), [2..9]);
        assert_eq!(drawn_marks(&marks, Reach::Whole, 9), [0..9]);
        assert_eq!(drawn_marks(&marks, Reach::Text, 9), [0..9]);
        // A place alone is not a change that could go on.
        assert_eq!(drawn_marks(&[3..3], Reach::Rest, 9), [3..3]);
    }

    #[test]
    fn long_lines_are_broken_where_monaco_breaks_them() {
        // Written by hack/monaco-line-breaks-golden.mjs from Monaco's own code.
        let cases: Vec<serde_json::Value> =
            serde_json::from_str(include_str!("fixtures/line_breaks.json")).unwrap();
        assert!(cases.len() > 500);
        for case in &cases {
            let text = case["text"].as_str().unwrap();
            let columns = case["columns"].as_u64().unwrap() as usize;
            let tab = case["tab"].as_u64().unwrap() as usize;
            // The fixture counts in UTF-16 units, as Monaco does.
            let units: Vec<usize> = monaco_breaks(text, columns, tab)
                .into_iter()
                .map(|byte| text[..byte].encode_utf16().count())
                .collect();
            let expected: Vec<usize> = case["breaks"]
                .as_array()
                .unwrap()
                .iter()
                .map(|unit| unit.as_u64().unwrap() as usize)
                .collect();
            assert_eq!(
                units, expected,
                "{text:?} at {columns} columns, tabs of {tab}"
            );
        }
    }

    #[test]
    fn a_long_line_taken_out_takes_the_rows_it_is_broken_into() {
        let long = format!("x: {}", "word ".repeat(30));
        let computed = Computed::of(&format!("a\n{long}\nb"), "a\nb", false);
        let none = HashSet::new();
        let rows = visible_rows(
            computed.model.inline.len(),
            &computed.model.inline_folds,
            &none,
        );
        let plan = inline_plan(&computed, &rows, None);
        assert_eq!(plan.lines[1].above, [Gap::Removed { row: 1, part: 0 }]);
        let plan = inline_plan(&computed, &rows, Some(40));
        assert_eq!(plan.columns, Some(40));
        let parts = monaco_breaks(&long, 40, TAB_SIZE).len() + 1;
        assert!(parts > 2);
        assert_eq!(
            plan.lines[1].above,
            (0..parts)
                .map(|part| Gap::Removed { row: 1, part })
                .collect::<Vec<_>>()
        );
    }
}
