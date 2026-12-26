//! A changed file's two versions (`client/src/components/GitDiffView.tsx`).
//!
//! Two parts. [`DiffView`] takes two texts and a mode and draws them as a comparison, side
//! by side or inline, on the rows of `features::compare`: it knows nothing of git.
//! [`GitDiffTab`] is what an editor tab named by a `git-diff:` path shows: it reads the two
//! versions from the repository on the host it is on, says why one cannot be shown as text,
//! and puts a [`DiffView`] under the comparison's own heading.

use std::collections::HashSet;
use std::ops::Range;
use std::rc::Rc;

use muxus_core::api::SftpEntryType;
use muxus_core::source_control::{GitFileVersion, SourceControlFileResponse};
use muxus_session::Backend;
use muxus_ui::color::alpha;
use muxus_ui::gpui_kit::base::input::Rope;
use muxus_ui::gpui_kit::component::highlighter::{LanguageRegistry, SyntaxHighlighter};
use muxus_ui::gpui_kit::{
    AnyElement, App, AppContext, Bounds, ContentMask, Context, Div, Entity, EventEmitter,
    HighlightStyle, Hsla, InteractiveElement, IntoElement, ParentElement, PathBuilder, Pixels,
    Render, SharedString, StatefulInteractiveElement, Styled, StyledText, Subscription, Task,
    UniformListScrollHandle, Window, canvas, combine_highlights, div, linear_color_stop,
    linear_gradient, point, px, uniform_list,
};
use muxus_ui::label::label;
use muxus_ui::syntax::{MonacoColors, MonacoTokens};
use muxus_ui::theme::{ActiveTheme, Status, Theme, fonts};
use muxus_ui::widgets::progress::CircularProgress;
use muxus_ui::widgets::toggle_button::{ToggleButtonGroup, toggle_options};
use muxus_ui::widgets::{Alert, AnchorBounds, IconButton, Placement, Tooltip, bounds_probe};

use super::hub::FileGenerations;
use super::model::{
    DiffSide, DiffTab, diff_tab_file, is_diff_tab_path, parse_diff_tab_path, repository_file_path,
};
use super::palette::{diagonal_fill, sash_shadow};
use crate::features::compare::rows::{
    DiffModel, InlineRow, Line, SideRow, Visible, diff_model, visible_rows,
};
use crate::features::management::palette::{DiffColors, diff_colors};
use crate::features::sftp::editor::language::{highlighter_language, language_for_path};
use crate::features::sftp::icons::file_type_icon;
use crate::util::code_editor::MAX_HIGHLIGHT_BYTES;

/// The editor's text: 13px, a line of 18.
const FONT_SIZE: f32 = 13.;
const LINE: f32 = 18.;
/// The box a line's text is set in: two pixels taller than its row and standing two higher,
/// which puts its baseline where an editor's is, a pixel above the middle. What it paints
/// behind changed characters is cut at the row's edges.
const TEXT_BOX: f32 = LINE + 2.;
/// Above the first line and under the last (`padding` of the editor).
const PADDING: f32 = 12.;
/// Narrower than this, the two sides are shown as one (`renderSideBySideInlineBreakpoint`).
pub const INLINE_BREAKPOINT: f32 = 700.;
/// The line numbers of the changed file, and of the inline view's two columns.
const NUMBERS: f32 = 39.;
/// The line numbers of the original, which stand further in.
const ORIGINAL_NUMBERS: f32 = 59.;
/// The column of the mark of a line taken out, and of one put in: the mark, then the room
/// before the text.
const REMOVED_MARK: f32 = 8.;
const ADDED_MARK: f32 = 10.;
/// The stripes of the side a line is missing on come every 8px and are 2px wide.
const STRIPE_EVERY: f32 = 8.;
const STRIPE: f32 = 2.;
/// The shadow the changed file's side casts on the original's.
const SASH_SHADOW: f32 = 6.;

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
}

/// Whether the last change of a line ends it, give or take a character: an editor joins
/// changes that so little keeps apart, here the line's change and the line break after it.
fn reaches_end(line: &Line) -> bool {
    line.marks.last().is_some_and(|mark| {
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
    rows.iter()
        .enumerate()
        .map(|(index, row)| match row {
            SideRow::Changed {
                left: Some(left),
                right: Some(right),
            } => {
                let runs_on = matches!(
                    rows.get(index + 1),
                    Some(SideRow::Changed { left, right }) if left.is_none() != right.is_none()
                );
                (paired_reach(left, runs_on), paired_reach(right, runs_on))
            }
            SideRow::Changed { .. } => (Reach::Whole, Reach::Whole),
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
        for (start, count) in [(at, removed), (at + removed, added)] {
            for offset in 0..count {
                reach[start + offset] = if offset >= paired {
                    Reach::Whole
                } else {
                    let runs_on = offset + 1 == paired && removed != added;
                    line_of(&rows[start + offset])
                        .map_or(Reach::Marks, |line| paired_reach(&line, runs_on))
                };
            }
        }
        at += removed + added;
    }
    reach
}

/// The rows of a comparison and how far each change reaches on them.
struct Computed {
    model: DiffModel,
    side_reach: Vec<(Reach, Reach)>,
    inline_reach: Vec<Reach>,
}

impl Computed {
    fn of(original: &str, modified: &str) -> Self {
        let model = diff_model(original, modified, false);
        Self {
            side_reach: side_reach(&model.side),
            inline_reach: inline_reach(&model.inline),
            model,
        }
    }
}

/// One side's syntax, read off its whole text; the colors of a line are asked for when it
/// is drawn.
struct Syntax {
    highlighter: SyntaxHighlighter,
    /// Where each line starts in the text.
    starts: Vec<usize>,
}

impl Syntax {
    fn new(text: &str, grammar: &str) -> Option<Self> {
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
    fn line(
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

/// Two texts compared: read-only, with unchanged stretches folded away.
pub struct DiffView {
    texts: (SharedString, SharedString),
    mode: DiffMode,
    /// The tree-sitter grammar the texts are colored with; none for plain text.
    grammar: Option<SharedString>,
    syntax: [Option<Syntax>; 2],
    computed: Option<Rc<Computed>>,
    expanded_side: HashSet<usize>,
    expanded_inline: HashSet<usize>,
    scroll: UniformListScrollHandle,
    bounds: AnchorBounds,
    _computing: Option<Task<()>>,
}

impl DiffView {
    pub fn new(
        original: impl Into<SharedString>,
        modified: impl Into<SharedString>,
        mode: DiffMode,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self::empty(original.into(), modified.into(), mode);
        view.compute(cx);
        view
    }

    /// The comparison of two texts, worked out before it is shown: a scene's, or a test's.
    pub fn computed(original: &str, modified: &str, mode: DiffMode) -> Self {
        let mut view = Self::empty(original.to_owned().into(), modified.to_owned().into(), mode);
        view.computed = Some(Rc::new(Computed::of(original, modified)));
        view
    }

    fn empty(original: SharedString, modified: SharedString, mode: DiffMode) -> Self {
        Self {
            texts: (original, modified),
            mode,
            grammar: None,
            syntax: [None, None],
            computed: None,
            expanded_side: HashSet::new(),
            expanded_inline: HashSet::new(),
            scroll: UniformListScrollHandle::new(),
            bounds: AnchorBounds::default(),
            _computing: None,
        }
    }

    /// Color the texts as the editor colors a file at `path`; a path of no known language
    /// leaves them plain.
    pub fn colored_as(mut self, path: &str) -> Self {
        let grammar = highlighter_language(language_for_path(path, &self.texts.1), path);
        self.grammar = Some(grammar.into());
        self.read_syntax();
        self
    }

    fn read_syntax(&mut self) {
        let grammar = self.grammar.clone();
        let read = |text: &str| grammar.as_deref().and_then(|name| Syntax::new(text, name));
        self.syntax = [read(&self.texts.0), read(&self.texts.1)];
    }

    pub fn mode(&self) -> DiffMode {
        self.mode
    }

    pub fn set_mode(&mut self, mode: DiffMode, cx: &mut Context<Self>) {
        if self.mode != mode {
            self.mode = mode;
            cx.notify();
        }
    }

    /// Other texts to compare; the same ones change nothing, so what was unfolded stays.
    pub fn set_texts(
        &mut self,
        original: impl Into<SharedString>,
        modified: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        let texts = (original.into(), modified.into());
        if texts == self.texts {
            return;
        }
        self.texts = texts;
        self.read_syntax();
        self.compute(cx);
    }

    /// The rows are worked out off the window's thread: two long files take a while.
    fn compute(&mut self, cx: &mut Context<Self>) {
        let (original, modified) = self.texts.clone();
        let work = cx.background_spawn(async move { Computed::of(&original, &modified) });
        self._computing = Some(cx.spawn(async move |this, cx| {
            let computed = work.await;
            let _ = this.update(cx, |this, cx| {
                this.computed = Some(Rc::new(computed));
                this.expanded_side.clear();
                this.expanded_inline.clear();
                cx.notify();
            });
        }));
    }

    /// How many rows the comparison has in `mode` with its folds as they are; `None` while
    /// it is worked out.
    pub fn row_count(&self, mode: DiffMode) -> Option<usize> {
        let model = &self.computed.as_ref()?.model;
        Some(match mode {
            DiffMode::Inline => visible_rows(
                model.inline.len(),
                &model.inline_folds,
                &self.expanded_inline,
            )
            .len(),
            DiffMode::SideBySide => {
                visible_rows(model.side.len(), &model.side_folds, &self.expanded_side).len()
            }
        })
    }

    /// Unfold every stretch of unchanged lines.
    pub fn unfold_all(&mut self, cx: &mut Context<Self>) {
        if let Some(computed) = &self.computed {
            self.expanded_side = (0..computed.model.side_folds.len()).collect();
            self.expanded_inline = (0..computed.model.inline_folds.len()).collect();
            cx.notify();
        }
    }
}

/// What the rows are drawn with.
struct Paint<'a> {
    theme: &'a Theme,
    colors: DiffColors,
    monaco: MonacoColors,
    syntax: [Option<&'a Syntax>; 2],
    tokens: Option<&'a MonacoTokens>,
}

/// Which text a line is of.
const ORIGINAL: usize = 0;
const MODIFIED: usize = 1;

/// A line's text in the box that puts its baseline where an editor's is.
fn raised() -> Div {
    div()
        .relative()
        .top(px(LINE - TEXT_BOX))
        .h(px(TEXT_BOX))
        .flex_none()
        .whitespace_nowrap()
}

/// A line number, right-aligned in a column of `width`; the number of the empty line after
/// the last line break is dimmed.
fn number(value: Option<usize>, width: f32, dim: bool, paint: &Paint) -> impl IntoElement {
    let color = if dim {
        alpha(paint.colors.line_number, 0.5)
    } else {
        paint.colors.line_number
    };
    div()
        .w(px(width))
        .h(px(LINE))
        .flex_none()
        .flex()
        .justify_end()
        .overflow_hidden()
        .text_color(color)
        .child(raised().child(value.map(|n| n.to_string()).unwrap_or_default()))
}

/// The mark of a line taken out (a bar) or put in (a cross), in its column.
fn mark(sign: Option<bool>, width: f32, paint: &Paint) -> impl IntoElement {
    let ink = alpha(paint.monaco.foreground, 0.52);
    let column = div().relative().w(px(width)).h(px(LINE)).flex_none();
    let middle = (LINE / 2.).floor();
    match sign {
        None => column,
        Some(false) => column.child(
            div()
                .absolute()
                .left_0()
                .top(px(middle))
                .w(px(7.))
                .h(px(1.))
                .bg(ink),
        ),
        Some(true) => column
            .child(
                div()
                    .absolute()
                    .left(px(1.))
                    .top(px(middle))
                    .w(px(7.))
                    .h(px(1.))
                    .bg(ink),
            )
            .child(
                div()
                    .absolute()
                    .left(px(4.))
                    .top(px(middle - 3.))
                    .w(px(1.))
                    .h(px(7.))
                    .bg(ink),
            ),
    }
}

impl Paint<'_> {
    /// A line's text in its language's colors, the characters in `marks` tinted.
    fn text(
        &self,
        of: usize,
        line_number: usize,
        text: &str,
        marks: &[Range<usize>],
        tint: Hsla,
    ) -> Div {
        let tokens = match (self.syntax[of], self.tokens) {
            (Some(syntax), Some(tokens)) => syntax.line(line_number, text, tokens),
            _ => Vec::new(),
        };
        let marks = marks.iter().map(|range| {
            (
                range.clone(),
                HighlightStyle {
                    background_color: Some(tint),
                    ..Default::default()
                },
            )
        });
        let highlights: Vec<_> = combine_highlights(tokens, marks).collect();
        raised()
            .child(StyledText::new(SharedString::from(text.to_owned())).with_highlights(highlights))
    }

    /// A changed line from the end of its gutter to the end of its row: the line's tint,
    /// and the darker one as far as the change reaches.
    fn changed(&self, of: usize, line: &Line, reach: Reach, tints: (Hsla, Hsla)) -> Div {
        let (line_tint, text_tint) = tints;
        let cell = text_cell().bg(line_tint);
        match reach {
            Reach::Whole => cell.child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .bg(text_tint)
                    .child(self.text(of, line.number, &line.text, &[], text_tint)),
            ),
            Reach::Rest => {
                // The last change goes on through the end of the line.
                let mut marks = line.marks.clone();
                if let Some(last) = marks.last_mut() {
                    last.end = line.text.len();
                }
                cell.child(self.text(of, line.number, &line.text, &marks, text_tint))
                    .child(div().flex_1().h_full().bg(text_tint))
            }
            Reach::Marks => {
                cell.child(self.text(of, line.number, &line.text, &line.marks, text_tint))
            }
        }
    }

    fn removed_tints(&self) -> (Hsla, Hsla) {
        (self.colors.removed_line, self.colors.removed_text)
    }

    fn added_tints(&self) -> (Hsla, Hsla) {
        (self.colors.inserted_line, self.colors.inserted_text)
    }
}

/// The text of a line, from the end of its gutter to the end of its side.
fn text_cell() -> Div {
    div()
        .flex()
        .flex_1()
        .min_w_0()
        .h(px(LINE))
        .overflow_hidden()
}

/// The side a line is missing on: striped, as an editor fills it.
fn filler(dark: bool) -> AnyElement {
    let ink = diagonal_fill(dark);
    text_cell()
        .child(
            canvas(
                |_, _, _| (),
                move |bounds: Bounds<Pixels>, _, window, _| {
                    let (every, stripe) = (px(STRIPE_EVERY), px(STRIPE));
                    let height = bounds.size.height;
                    let mut builder = PathBuilder::fill();
                    // A stripe leans to the right: it starts under the row as far to the
                    // left as the row is high.
                    let mut x = bounds.left() + every - stripe;
                    while x - height < bounds.right() {
                        builder.move_to(point(x, bounds.top()));
                        builder.line_to(point(x + stripe, bounds.top()));
                        builder.line_to(point(x + stripe - height, bounds.bottom()));
                        builder.line_to(point(x - height, bounds.bottom()));
                        builder.close();
                        x += every;
                    }
                    if let Ok(path) = builder.build() {
                        window.with_content_mask(Some(ContentMask { bounds }), |window| {
                            window.paint_path(path, ink)
                        });
                    }
                },
            )
            .size_full(),
        )
        .into_any_element()
}

fn side_row(row: &SideRow, reach: (Reach, Reach), last: bool, paint: &Paint) -> AnyElement {
    let half = || div().flex().flex_1().min_w_0().h(px(LINE));
    let dark = paint.theme.mode.is_dark();
    let (left, right) = match row {
        SideRow::Same {
            left,
            right,
            text,
            right_text,
        } => {
            let dim = last && text.is_empty();
            let right_text = right_text.as_deref().unwrap_or(text);
            let none = Hsla::transparent_black();
            (
                half()
                    .child(number(Some(*left), ORIGINAL_NUMBERS, dim, paint))
                    .child(mark(None, REMOVED_MARK, paint))
                    .child(text_cell().child(paint.text(ORIGINAL, *left, text, &[], none))),
                half()
                    .child(number(Some(*right), NUMBERS, dim, paint))
                    .child(mark(None, ADDED_MARK, paint))
                    .child(text_cell().child(paint.text(MODIFIED, *right, right_text, &[], none))),
            )
        }
        SideRow::Changed { left, right } => (
            match left {
                Some(line) => half()
                    .child(number(Some(line.number), ORIGINAL_NUMBERS, false, paint))
                    .child(mark(Some(false), REMOVED_MARK, paint))
                    .child(paint.changed(ORIGINAL, line, reach.0, paint.removed_tints())),
                None => half()
                    .child(number(None, ORIGINAL_NUMBERS, false, paint))
                    .child(mark(None, REMOVED_MARK, paint))
                    .child(filler(dark)),
            },
            match right {
                Some(line) => half()
                    .child(number(Some(line.number), NUMBERS, false, paint))
                    .child(mark(Some(true), ADDED_MARK, paint))
                    .child(paint.changed(MODIFIED, line, reach.1, paint.added_tints())),
                None => half()
                    .child(number(None, NUMBERS, false, paint))
                    .child(mark(None, ADDED_MARK, paint))
                    .child(filler(dark)),
            },
        ),
    };
    div()
        .flex()
        .w_full()
        .h(px(LINE))
        .child(left)
        .child(right)
        .into_any_element()
}

fn inline_row(row: &InlineRow, reach: Reach, last: bool, paint: &Paint) -> AnyElement {
    let line = |left: Option<usize>, right: Option<usize>, sign: Option<bool>, dim: bool| {
        div()
            .flex()
            .w_full()
            .h(px(LINE))
            .child(number(left, NUMBERS, dim, paint))
            .child(number(right, NUMBERS, dim, paint))
            .child(mark(sign, ADDED_MARK, paint))
    };
    match row {
        InlineRow::Same { left, right, text } => {
            let none = Hsla::transparent_black();
            line(Some(*left), Some(*right), None, last && text.is_empty())
                .child(text_cell().child(paint.text(MODIFIED, *right, text, &[], none)))
        }
        InlineRow::Removed(removed) => line(Some(removed.number), None, Some(false), false)
            .child(paint.changed(ORIGINAL, removed, reach, paint.removed_tints())),
        InlineRow::Added(added) => line(None, Some(added.number), Some(true), false)
            .child(paint.changed(MODIFIED, added, reach, paint.added_tints())),
    }
    .into_any_element()
}

/// Unchanged lines folded away; a click shows them.
fn fold_row(
    fold: usize,
    count: usize,
    inline: bool,
    theme: &Theme,
    cx: &mut Context<DiffView>,
) -> AnyElement {
    let colors = diff_colors(theme.mode.is_dark());
    div()
        .id(("source-control-diff-fold", fold))
        .w_full()
        .h(px(LINE))
        .flex()
        .items_center()
        .justify_center()
        .bg(colors.hidden_lines)
        .text_color(theme.palette.text.secondary)
        .font_family(fonts::UI)
        .text_size(px(12.))
        .line_height(px(LINE))
        .cursor_pointer()
        .child(format!("{count} hidden lines"))
        .on_click(cx.listener(move |this, _, _, cx| {
            if inline {
                this.expanded_inline.insert(fold);
            } else {
                this.expanded_side.insert(fold);
            }
            cx.notify();
        }))
        .into_any_element()
}

impl Render for DiffView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let dark = theme.mode.is_dark();
        let monaco = MonacoColors::new(dark);
        let frame = div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .min_h_0()
            .bg(theme.components.code_surface)
            .child(bounds_probe(&self.bounds));
        // The width the view was last drawn at decides whether its two sides fit; when it
        // was not drawn yet, or changed, the next frame draws it again.
        let measured = self.bounds.get();
        let (bounds, used) = (
            self.bounds.clone(),
            measured.map(|bounds| bounds.size.width),
        );
        cx.on_next_frame(window, move |_, _, cx| {
            if bounds.get().map(|bounds| bounds.size.width) != used {
                cx.notify();
            }
        });
        let Some(computed) = self.computed.clone() else {
            return frame;
        };
        let width = measured.map(|bounds| muxus_ui::zoom::unzoom(bounds.size.width));
        let inline = effective_mode(self.mode, width) == DiffMode::Inline;
        let model = &computed.model;
        let visible: Rc<Vec<Visible>> = Rc::new(if inline {
            visible_rows(
                model.inline.len(),
                &model.inline_folds,
                &self.expanded_inline,
            )
        } else {
            visible_rows(model.side.len(), &model.side_folds, &self.expanded_side)
        });
        let count = visible.len();
        let tokens = self
            .grammar
            .clone()
            .map(|grammar| MonacoTokens::new(dark, grammar));
        let list = uniform_list(
            "source-control-diff-rows",
            count,
            cx.processor(move |this, range: Range<usize>, _, cx| {
                let model = &computed.model;
                let mut rows = Vec::with_capacity(range.len());
                for row in range.filter_map(|index| visible.get(index).copied()) {
                    let paint = Paint {
                        theme: &theme,
                        colors: diff_colors(dark),
                        monaco,
                        syntax: [this.syntax[0].as_ref(), this.syntax[1].as_ref()],
                        tokens: tokens.as_deref(),
                    };
                    let drawn = match row {
                        Visible::Row(index) if inline => inline_row(
                            &model.inline[index],
                            computed.inline_reach[index],
                            index + 1 == model.inline.len(),
                            &paint,
                        ),
                        Visible::Row(index) => side_row(
                            &model.side[index],
                            computed.side_reach[index],
                            index + 1 == model.side.len(),
                            &paint,
                        ),
                        Visible::Fold { fold, count } => fold_row(fold, count, inline, &theme, cx),
                    };
                    rows.push(drawn);
                }
                rows
            }),
        )
        .track_scroll(&self.scroll)
        .flex_1()
        .font_family(fonts::MONO)
        .text_size(px(FONT_SIZE))
        .line_height(px(TEXT_BOX))
        .text_color(monaco.foreground);
        let base = self.scroll.0.borrow().base_handle.clone();
        // The changed file's side lies over the original's and casts a shadow on its edge.
        let shadow = (!inline).then(|| {
            let ink = sash_shadow(dark);
            div()
                .absolute()
                .inset_0()
                .flex()
                .child(div().flex().flex_1().justify_end().child(
                    div().w(px(SASH_SHADOW)).h_full().bg(linear_gradient(
                        90.,
                        linear_color_stop(alpha(ink, 0.), 0.),
                        linear_color_stop(ink, 1.),
                    )),
                ))
                .child(div().flex_1())
        });
        frame.child(
            div()
                .relative()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .py(px(PADDING))
                .child(list)
                .children(shadow)
                .child(muxus_ui::widgets::scrollbar::vertical(&base, &theme)),
        )
    }
}

// --- the tab -------------------------------------------------------------------------------

/// What a comparison's heading asks of the editor it is a tab of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitDiffEvent {
    /// "Open file": the changed file itself, by its path on the host.
    OpenFile { path: String },
    /// "Close comparison".
    Close,
    /// The layout was picked: an editor keeps it for its other comparisons.
    Inline(bool),
}

/// One side as read.
type SideReading = Result<SourceControlFileResponse, String>;

/// What a comparison's tab shows under its heading.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitDiffState {
    /// A side is still read.
    Reading,
    /// A side could not be read: what the host answered.
    Failed(String),
    /// A side cannot be shown as text: why, for each such side.
    Unreadable(Vec<String>),
    /// The two versions, compared.
    Compared,
}

/// `sideProblem`: why a side cannot be shown as text.
pub fn side_problem(response: &SourceControlFileResponse, label: &str) -> Option<String> {
    match response {
        SourceControlFileResponse::Binary => Some(format!("{label} is a binary file.")),
        SourceControlFileResponse::TooLarge { bytes } => Some(format!(
            "{label} is {:.1} MiB, larger than can be compared.",
            *bytes as f64 / 1024. / 1024.
        )),
        _ => None,
    }
}

/// `sideText`.
fn side_text(response: &SourceControlFileResponse) -> &str {
    match response {
        SourceControlFileResponse::Ok { text } => text,
        _ => "",
    }
}

/// What the heading says is compared: the two versions by name.
pub fn diff_heading(tab: &DiffTab) -> String {
    let name = |side: &Option<DiffSide>, absent: &str| {
        side.as_ref()
            .map_or(absent.to_owned(), |side| side.label.clone())
    };
    format!(
        "{} ↔ {}",
        name(&tab.request.original, "Not there before"),
        name(&tab.request.modified, "Deleted")
    )
}

/// The changed file "Open file" opens: a comparison with the working tree has one.
pub fn diff_open_file(tab: &DiffTab, windows: bool) -> Option<String> {
    let modified = tab.request.modified.as_ref()?;
    matches!(modified.version, GitFileVersion::Worktree)
        .then(|| repository_file_path(&tab.root, &modified.path, tab.target.is_local() && windows))
}

/// A changed file's two versions in the session's editor, read from the repository on the
/// host it is on, read-only.
pub struct GitDiffTab {
    tab: DiffTab,
    backend: Backend,
    /// Original, then changed: what was last read of each.
    sides: [Option<SideReading>; 2],
    /// Which reading of the sides the answers under way belong to.
    reading: u64,
    /// The repository's files as they were when the sides were read.
    generation: u64,
    inline: bool,
    /// The comparison draws its own heading; an editor that has one of its own turns it off.
    heading: bool,
    view: Option<Entity<DiffView>>,
    _subscription: Subscription,
}

impl EventEmitter<GitDiffEvent> for GitDiffTab {}

impl GitDiffTab {
    pub fn new(tab: DiffTab, backend: Backend, cx: &mut Context<Self>) -> Self {
        let generation = FileGenerations::of(&tab.target, &tab.root, cx);
        // An action on the repository changes its index and its working tree under the view.
        let subscription = cx.observe_global::<FileGenerations>(|this, cx| {
            let now = FileGenerations::of(&this.tab.target, &this.tab.root, cx);
            if now != this.generation {
                this.generation = now;
                this.refresh(cx);
            }
        });
        let mut this = Self {
            tab,
            backend,
            sides: [None, None],
            reading: 0,
            generation,
            inline: false,
            heading: true,
            view: None,
            _subscription: subscription,
        };
        this.read(true, cx);
        this
    }

    pub fn tab(&self) -> &DiffTab {
        &self.tab
    }

    /// The tab's name: the file compared.
    pub fn title(&self) -> &str {
        &self.tab.request.title
    }

    pub fn inline(&self) -> bool {
        self.inline
    }

    pub fn set_inline(&mut self, inline: bool, cx: &mut Context<Self>) {
        if self.inline == inline {
            return;
        }
        self.inline = inline;
        if let Some(view) = &self.view {
            let mode = mode_of(inline);
            view.update(cx, |view, cx| view.set_mode(mode, cx));
        }
        cx.notify();
    }

    /// Draw no heading: the editor has the comparison's name and buttons on its own.
    pub fn without_heading(mut self) -> Self {
        self.heading = false;
        self
    }

    /// Read the sides that change under the view again: the working tree and the index.
    /// What a commit holds never changes, so it is read once. Call it when the tab comes to
    /// the front.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.read(false, cx);
    }

    fn side(&self, index: usize) -> Option<&DiffSide> {
        if index == 0 {
            self.tab.request.original.as_ref()
        } else {
            self.tab.request.modified.as_ref()
        }
    }

    fn read(&mut self, all: bool, cx: &mut Context<Self>) {
        self.reading += 1;
        let reading = self.reading;
        for index in 0..2 {
            let Some(side) = self.side(index).cloned() else {
                // Nothing on that side: a file added, or deleted.
                self.sides[index] = Some(Ok(SourceControlFileResponse::Missing));
                continue;
            };
            let failed = matches!(self.sides[index], Some(Err(_)));
            if !all && !failed && !side.version.changes_under_the_view() {
                continue;
            }
            let backend = self.backend.clone();
            let (target, root) = (self.tab.target.clone(), self.tab.root.clone());
            cx.spawn(async move |this, cx| {
                let result = backend
                    .source_control_file(target, root, side.path, side.version)
                    .await
                    .map_err(|error| error.message);
                let _ = this.update(cx, |this, cx| {
                    if this.reading == reading {
                        this.sides[index] = Some(result);
                        this.sides_changed(cx);
                    }
                });
            })
            .detach();
        }
        self.sides_changed(cx);
    }

    /// Both sides as text, once both were read and can be shown.
    fn texts(&self) -> Option<(&str, &str)> {
        match (&self.sides[0], &self.sides[1]) {
            (Some(Ok(original)), Some(Ok(modified))) if self.problems().is_empty() => {
                Some((side_text(original), side_text(modified)))
            }
            _ => None,
        }
    }

    fn sides_changed(&mut self, cx: &mut Context<Self>) {
        let texts = self
            .texts()
            .map(|(original, modified)| (original.to_owned(), modified.to_owned()));
        match (texts, &self.view) {
            (Some((original, modified)), Some(view)) => {
                view.update(cx, |view, cx| view.set_texts(original, modified, cx));
            }
            (Some((original, modified)), None) => {
                let mode = mode_of(self.inline);
                let file = diff_tab_file(&self.tab).to_owned();
                self.view = Some(
                    cx.new(|cx| DiffView::new(original, modified, mode, cx).colored_as(&file)),
                );
            }
            (None, _) => {}
        }
        cx.notify();
    }

    /// Show these two versions and read nothing: a scene's, or a test's.
    pub fn show(
        &mut self,
        original: SourceControlFileResponse,
        modified: SourceControlFileResponse,
        cx: &mut Context<Self>,
    ) {
        self.reading += 1;
        self.sides = [Some(Ok(original)), Some(Ok(modified))];
        let mode = mode_of(self.inline);
        self.view = self.texts().map(|(original, modified)| {
            let view =
                DiffView::computed(original, modified, mode).colored_as(diff_tab_file(&self.tab));
            cx.new(|_| view)
        });
        cx.notify();
    }

    fn loading(&self) -> bool {
        self.sides.iter().any(Option::is_none)
    }

    fn error(&self) -> Option<&str> {
        self.sides
            .iter()
            .find_map(|side| side.as_ref()?.as_ref().err())
            .map(String::as_str)
    }

    pub fn state(&self) -> GitDiffState {
        if self.loading() {
            return GitDiffState::Reading;
        }
        if let Some(error) = self.error() {
            return GitDiffState::Failed(error.to_owned());
        }
        let problems = self.problems();
        if problems.is_empty() {
            GitDiffState::Compared
        } else {
            GitDiffState::Unreadable(problems)
        }
    }

    /// The two versions compared, once both were read as text.
    pub fn view(&self) -> Option<&Entity<DiffView>> {
        self.view.as_ref()
    }

    /// Why a side cannot be shown as text.
    pub fn problems(&self) -> Vec<String> {
        let labels = [
            self.tab
                .request
                .original
                .as_ref()
                .map_or("The original", |side| side.label.as_str()),
            self.tab
                .request
                .modified
                .as_ref()
                .map_or("The changed file", |side| side.label.as_str()),
        ];
        self.sides
            .iter()
            .zip(labels)
            .filter_map(|(side, label)| side_problem(side.as_ref()?.as_ref().ok()?, label))
            .collect()
    }

    /// The comparison's heading (`RemoteEditorWorkspace.tsx`): the file's icon, the two
    /// versions by name, the layout, and the buttons that open the file and close the tab.
    pub fn render_heading(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let heading = diff_heading(&self.tab);
        let file = diff_tab_file(&self.tab);
        let name = file.rsplit(['/', '\\']).next().unwrap_or(file);
        let anchor = AnchorBounds::default();
        let entity = cx.entity().downgrade();
        let toggle = ToggleButtonGroup::exclusive(
            "source-control-diff-layout",
            toggle_options(&["Side by side", "Inline"]),
            Some(usize::from(self.inline)),
            move |index, _, cx| {
                let _ = entity.update(cx, |this, cx| {
                    this.set_inline(index == 1, cx);
                    cx.emit(GitDiffEvent::Inline(index == 1));
                });
            },
        )
        .inline(0., 8., 12.);
        let mut row = div()
            .flex()
            .flex_none()
            .items_center()
            .min_h(px(38.))
            .px(px(10.))
            .gap(px(4.))
            .border_b_1()
            .border_color(p.divider)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .child(file_type_icon(name, SftpEntryType::File)),
            )
            .child(
                div()
                    .id("source-control-diff-heading")
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .child(
                        label(heading.clone())
                            .family(fonts::MONO)
                            .variant(theme.typography.caption)
                            .color(p.text.secondary),
                    )
                    .child(bounds_probe(&anchor))
                    .tooltip(Tooltip::anchored(heading, anchor, Placement::Bottom)),
            )
            .child(div().flex().flex_none().mr(px(4.)).child(toggle));
        if let Some(path) = diff_open_file(&self.tab, cfg!(windows)) {
            row = row.child(
                IconButton::new("source-control-diff-open-file", "InsertDriveFileOutlined")
                    .tooltip("Open file")
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(GitDiffEvent::OpenFile { path: path.clone() });
                    })),
            );
        }
        row.child(
            IconButton::new("source-control-diff-close", "Close")
                .tooltip("Close comparison")
                .on_click(cx.listener(|_, _, _, cx| cx.emit(GitDiffEvent::Close))),
        )
        .into_any_element()
    }
}

fn mode_of(inline: bool) -> DiffMode {
    if inline {
        DiffMode::Inline
    } else {
        DiffMode::SideBySide
    }
}

impl Render for GitDiffTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let heading = self.heading.then(|| self.render_heading(cx));
        let state = self.state();
        let body = if state == GitDiffState::Reading {
            div()
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .child(CircularProgress::new(
                    "source-control-diff-reading",
                    22.,
                    theme.palette.primary.main,
                ))
                .into_any_element()
        } else if state != GitDiffState::Compared {
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .p(px(16.))
                .children(
                    self.error()
                        .map(|error| Alert::new(Status::Error, error.to_owned())),
                )
                .children(
                    self.problems()
                        .into_iter()
                        .map(|problem| Alert::new(Status::Info, problem)),
                )
                .into_any_element()
        } else {
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .children(self.view.clone())
                .into_any_element()
        };
        div()
            .flex()
            .flex_col()
            .size_full()
            .min_h_0()
            .font_family(fonts::UI)
            .bg(theme.palette.background_paper)
            .children(heading)
            .child(body)
    }
}

/// The one call an editor makes for a tab whose path is a comparison's ([`is_diff_tab_path`]):
/// the view that tab shows, or `None` for any other path. The editor mounts it where the
/// file's text would be, listens for [`GitDiffEvent`], and calls [`GitDiffTab::refresh`] when
/// the tab comes to the front.
pub fn git_diff_tab(path: &str, backend: Backend, cx: &mut App) -> Option<Entity<GitDiffTab>> {
    if !is_diff_tab_path(path) {
        return None;
    }
    let tab = parse_diff_tab_path(path)?;
    Some(cx.new(|cx| GitDiffTab::new(tab, backend, cx)))
}

#[cfg(test)]
mod tests {
    use muxus_core::source_control::{
        GitChangeArea, GitChangeKind, GitFileChange, SourceControlTarget,
    };

    use super::*;
    use crate::features::source_control::model::{commit_diff, diff_tab_path, working_diff};

    const BEFORE: &str = "services:\n  edge:\n    image: ghcr.io/acme/edge:2.8.1\n    healthcheck:\n      interval: 10s\n";
    const AFTER: &str = "services:\n  edge:\n    image: ghcr.io/acme/edge:2.14.1\n    healthcheck:\n      interval: 5s\n      retries: 3\n";

    fn tab(change: &GitFileChange) -> DiffTab {
        DiffTab {
            target: SourceControlTarget::Local,
            root: "/srv/edge".into(),
            request: working_diff(change),
        }
    }

    fn change(area: GitChangeArea, kind: GitChangeKind) -> GitFileChange {
        GitFileChange::new("conf/docker-compose.yml", area, kind)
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
        let computed = Computed::of(BEFORE, AFTER);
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
        let computed = Computed::of("a = 10s\nb\n", "a = 5s\nb\n");
        assert_eq!(computed.side_reach[0], (Reach::Marks, Reach::Marks));
        // The change is far from the end of its line.
        let computed = Computed::of("port: 80 # the edge\n", "port: 8080 # the edge\nmore\n");
        assert_eq!(computed.side_reach[0], (Reach::Marks, Reach::Marks));
        assert_eq!(computed.side_reach[1], (Reach::Whole, Reach::Whole));
        // Lines only taken out, and lines only put in.
        let computed = Computed::of("a\nb\nc\n", "a\nc\n");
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

    #[test]
    fn says_why_a_side_cannot_be_compared() {
        assert_eq!(
            side_problem(&SourceControlFileResponse::Binary, "logo.png · Index"),
            Some("logo.png · Index is a binary file.".to_owned())
        );
        assert_eq!(
            side_problem(
                &SourceControlFileResponse::TooLarge {
                    bytes: 9 * 1024 * 1024 + 512 * 1024
                },
                "The changed file"
            ),
            Some("The changed file is 9.5 MiB, larger than can be compared.".to_owned())
        );
        assert_eq!(side_problem(&SourceControlFileResponse::Missing, "x"), None);
        assert_eq!(
            side_problem(&SourceControlFileResponse::Ok { text: "a".into() }, "x"),
            None
        );
    }

    #[test]
    fn the_heading_names_both_versions() {
        let modified = tab(&change(GitChangeArea::Unstaged, GitChangeKind::Modified));
        assert_eq!(
            diff_heading(&modified),
            "conf/docker-compose.yml · Index ↔ conf/docker-compose.yml · Working tree"
        );
        let added = tab(&change(GitChangeArea::Untracked, GitChangeKind::Untracked));
        assert_eq!(
            diff_heading(&added),
            "Not there before ↔ conf/docker-compose.yml · Working tree"
        );
        let deleted = tab(&change(GitChangeArea::Staged, GitChangeKind::Deleted));
        assert_eq!(
            diff_heading(&deleted),
            "conf/docker-compose.yml · HEAD ↔ Deleted"
        );
    }

    #[test]
    fn only_a_comparison_with_the_working_tree_opens_its_file() {
        let modified = tab(&change(GitChangeArea::Unstaged, GitChangeKind::Modified));
        assert_eq!(
            diff_open_file(&modified, false),
            Some("/srv/edge/conf/docker-compose.yml".to_owned())
        );
        // What is staged, what a commit holds and what was deleted are not files to open.
        let staged = tab(&change(GitChangeArea::Staged, GitChangeKind::Modified));
        assert_eq!(diff_open_file(&staged, false), None);
        let deleted = tab(&change(GitChangeArea::Unstaged, GitChangeKind::Deleted));
        assert_eq!(diff_open_file(&deleted, false), None);
        let committed = DiffTab {
            request: commit_diff(
                &change(GitChangeArea::Staged, GitChangeKind::Modified),
                &"a".repeat(40),
                Some(&"b".repeat(40)),
            ),
            ..modified
        };
        assert_eq!(diff_open_file(&committed, false), None);
    }

    #[gpui::test]
    fn compares_two_texts_off_the_windows_thread(cx: &mut gpui::TestAppContext) {
        let view = cx.new(|cx| DiffView::new(BEFORE, AFTER, DiffMode::SideBySide, cx));
        // Nothing to lay out until the rows are worked out.
        view.read_with(cx, |view, _| {
            assert_eq!(view.row_count(DiffMode::Inline), None)
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.row_count(DiffMode::SideBySide), Some(7));
            assert_eq!(view.row_count(DiffMode::Inline), Some(9));
            assert_eq!(view.mode(), DiffMode::SideBySide);
        });
        view.update(cx, |view, cx| {
            view.set_mode(DiffMode::Inline, cx);
            // The same texts again leave what is shown as it is.
            view.set_texts(BEFORE, AFTER, cx);
            assert_eq!(view.row_count(DiffMode::Inline), Some(9));
            view.set_texts(AFTER, AFTER, cx);
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.mode(), DiffMode::Inline);
            assert_eq!(view.row_count(DiffMode::Inline), Some(7));
        });
    }

    #[gpui::test]
    fn folds_what_did_not_change_until_it_is_asked_for(cx: &mut gpui::TestAppContext) {
        let before: String = (1..=40).map(|n| format!("line {n}\n")).collect();
        let after = before.replace("line 20\n", "line twenty\n");
        let view = cx.new(|_| DiffView::computed(&before, &after, DiffMode::SideBySide));
        view.update(cx, |view, cx| {
            // Three lines stay around the change; the stretches before and after are one
            // row each.
            assert_eq!(
                view.row_count(DiffMode::SideBySide),
                Some(1 + 3 + 1 + 3 + 1)
            );
            view.unfold_all(cx);
            assert_eq!(view.row_count(DiffMode::SideBySide), Some(41));
            assert_eq!(view.row_count(DiffMode::Inline), Some(42));
        });
    }

    #[test]
    fn only_a_comparisons_path_names_a_tab() {
        let path = diff_tab_path(&tab(&change(
            GitChangeArea::Unstaged,
            GitChangeKind::Modified,
        )));
        assert!(is_diff_tab_path(&path));
        assert_eq!(
            parse_diff_tab_path(&path),
            Some(tab(&change(
                GitChangeArea::Unstaged,
                GitChangeKind::Modified
            )))
        );
        assert!(!is_diff_tab_path("/srv/edge/conf/docker-compose.yml"));
    }
}
