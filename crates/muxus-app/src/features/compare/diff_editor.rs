//! Two texts compared in two of the kit's code editors, read-only, as Monaco's diff editor
//! shows them (`GitDiffView.tsx`; `CodeEditor.tsx`'s `DiffViewer`).
//!
//! Each side is an editor of its own, so each has a cursor, a selection, the keys and the
//! scrolling of an editor. An editor holds the lines that are shown: lines folded away are
//! not in it, and a row stands where they would be. The rows that keep the two sides level
//! (the side a line is missing on, the folded stretches, the lines the inline view shows as
//! taken out) are the editors' spacers, which [`super::diff_layout`] works out. What Monaco
//! draws on top of its two editors is drawn here on two layers, one under an editor's text
//! (the tints of changed lines and characters, indent guides, stripes, the box around the
//! cursor's line, the overview ruler) and one over it (the marks beside the line numbers,
//! the bars of folded stretches, which take a click).
//!
//! The two editors scroll as one, down and sideways. Copying takes the lines folded away
//! between the ends of a selection with it, as Monaco's hidden lines are still its text.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::ops::Range;
use std::rc::Rc;
use std::time::Instant;

use muxus_ui::color::alpha;
use muxus_ui::gpui_kit::base::ScrollbarHandle as _;
use muxus_ui::gpui_kit::base::input::{
    Backspace, Copy as CopyText, Cut, DefinitionProvider, Delete, Editor, EditorLineNumberRenderer,
    EditorState, Enter, Escape, FoldRange, HighlightStyleResolver, Input, InputEdit,
    InputEditorStyle, InputEvent, InputHighlighter, InputHighlighterFactory, InputState, Paste,
    Position, Rope, RopeExt as _, Search, SelectAll, Spacer, SpacerProvider, TabSize,
};
use muxus_ui::gpui_kit::{
    AnyElement, App, AppContext, Bounds, ClipboardItem, ContentMask, Context, Corners, CursorStyle,
    DispatchPhase, Edges, Entity, Focusable, HighlightStyle, Hitbox, HitboxBehavior, Hsla,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement, PathBuilder, Pixels, Point, Render, ScrollEvent, ShapedLine,
    SharedString, Size, StatefulInteractiveElement, Styled, Subscription, Task, TextAlign, TextRun,
    TextStyle, WeakEntity, Window, canvas, div, fill, point, px, size,
};
use muxus_ui::syntax::{MonacoColors, MonacoTokens};
use muxus_ui::theme::{ActiveTheme, AppTheme, ThemeId, fonts};
use muxus_ui::widgets::{AnchorBounds, bounds_probe};
use muxus_ui::zoom::{layout_px, unzoom};

use super::diff_layout::{
    Change, Computed, DiffMode, Gap, PaneLine, PanePlan, Reach, Syntax, TAB_SIZE, change_starts,
    drawn_marks, effective_mode, inline_plan, line_starts, monaco_breaks, side_plans,
};
use super::diff_scroll::{DRAG_RESET, Reveal, Thumb, overview_zone, slider};
use super::palette::{
    diagonal_fill, find_switch, hidden_lines, indent_guide, overview_marks, sash_shadow,
    scrollbar_slider, whitespace,
};
use super::rows::{InlineRow, Visible, visible_rows};
use crate::features::management::palette::diff_colors;
use crate::features::sftp::editor::language::{highlighter_language, language_for_path};
use crate::features::sftp::editor::links::{DetectedLink, detect_links, link_at};
use crate::features::sftp::editor::occurrences::{MAX_SEARCHED_BYTES, Occurrences, occurrences};
use crate::features::sftp::editor::overlays::{Lane, Mark, RulerMap, lane_extent, merge_marks};
use crate::util::code_editor::{BracketPools, highlighter_factory};

mod keys;
pub use keys::{FindSwitches, READ_ONLY};

/// The column of the mark of a line taken out or put in, between its number and its text
/// (`lineDecorationsWidth`).
const MARK: f32 = 10.;
/// The stripes of the side a line is missing on come every 8px and are 2px wide.
const STRIPE_EVERY: f32 = 8.;
const STRIPE: f32 = 2.;
/// The shadow the changed text's side casts on the original's (`box-shadow: -6px 0 5px -5px`):
/// how deep it is in each pixel column left of that side, from its edge on, and in each row
/// from the top edge down and the bottom edge up. A blur of 5px is a Gaussian of half that
/// around the shadow's edge, which lies a pixel left of the side and 5px inside its ends.
const SASH_SHADOW: [f32; 8] = [0.579, 0.421, 0.274, 0.159, 0.081, 0.036, 0.014, 0.005];
const SASH_SHADOW_ENDS: [f32; 12] = [
    0.036, 0.081, 0.159, 0.274, 0.421, 0.579, 0.726, 0.841, 0.919, 0.964, 0.986, 0.995,
];
/// `editor.lineHighlightBorder` is 2px wide.
const LINE_BOX_BORDER: f32 = 2.;
/// Monaco's `cursorWidth` of a line cursor.
const CARET: f32 = 2.;
/// GPUI sets a line of text a pixel lower in its row than Chrome does. The editors start a
/// pixel higher for it, and what is drawn here on a row is drawn a pixel under the editor's.
const ROW_SHIFT: f32 = 1.;

/// What the right edge of an editor shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Edge {
    /// Each editor's own overview ruler, this wide (`verticalScrollbarSize`): its cursor
    /// and the word the cursor is on.
    Ruler(f32),
    /// Nothing of its own (`overviewRulerLanes: 0`, `hideCursorInOverviewRuler`); the
    /// scrollbar is this wide.
    Plain(f32),
}

impl Edge {
    fn width(self) -> f32 {
        match self {
            Edge::Ruler(width) | Edge::Plain(width) => width,
        }
    }
}

/// How the editors of a comparison are set up.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DiffLook {
    pub font_size: f32,
    pub line_height: f32,
    /// Above the first line and under the last (`padding`).
    pub padding: f32,
    /// Long lines go on in the next row (`wordWrap`) instead of scrolling sideways.
    pub wrap: bool,
    /// The box around the cursor's line (`renderLineHighlight: 'all'`).
    pub line_box: bool,
    pub edge: Edge,
    /// The glyph margin before the line numbers of the original and of the changed text.
    pub glyphs: (f32, f32),
    /// The column of the line numbers (`lineNumbersMinChars` digits of the font).
    pub numbers: f32,
    /// `bracketPairColorization`.
    pub brackets: BracketPools,
    /// How high the scrollbar under an editor is (`horizontalScrollbarSize`).
    pub hbar: f32,
    /// How wide the overview ruler beside both texts is (`renderOverviewRuler`); none at 0.
    pub overview: f32,
}

impl DiffLook {
    /// The comparison of a changed file: the remote editor's options (`EDITOR_OPTIONS`)
    /// without a glyph margin, which Monaco still gives the original.
    pub const GIT: Self = Self {
        font_size: 13.,
        line_height: 18.,
        padding: 12.,
        wrap: false,
        line_box: true,
        edge: Edge::Ruler(14.),
        glyphs: (18., 0.),
        numbers: 39.,
        brackets: BracketPools::PerKind,
        hbar: 12.,
        overview: 0.,
    };

    /// The compare dialog's (`BASE_OPTIONS` of the management views' editor): long lines go
    /// on in the next row, nothing marks the cursor's line, and one overview ruler stands
    /// beside both texts.
    pub const COMPARE: Self = Self {
        font_size: 12.5,
        line_height: 19.,
        padding: 6.,
        wrap: true,
        line_box: false,
        edge: Edge::Plain(10.),
        glyphs: (19., 0.),
        numbers: 38.,
        brackets: BracketPools::Shared,
        hbar: 10.,
        overview: 30.,
    };
}

impl DiffLook {
    /// The room around an editor's text: Monaco's `padding`, the scrollbar at the right
    /// and, where long lines are scrolled to, four letters past the longest
    /// (`scrollBeyondLastColumn`). Where they go on in the next row, `kept` is the room
    /// that makes them do so at Monaco's letter.
    fn paddings(&self, kept: Option<f32>) -> Edges<Pixels> {
        let right = if self.wrap {
            kept.unwrap_or(self.edge.width())
        } else {
            self.edge.width() + BEYOND_LAST_COLUMN * 0.6 * self.font_size
        };
        Edges {
            top: px(self.padding - ROW_SHIFT),
            right: px(right),
            bottom: px(self.padding + ROW_SHIFT),
            left: px(0.),
        }
    }

    /// The room to keep free at the right of a text `content` wide so that the editor
    /// breaks its lines at Monaco's column: as many letters as fit beside the scrollbar
    /// and the two pixels of a cursor (`EditorLayoutInfoComputer`: `viewportColumn`).
    /// The editor breaks a line ten pixels before that room (`RIGHT_MARGIN` of
    /// `gpui-base`'s `input/base/element.rs`); half a letter keeps rounding out of it.
    fn kept_for(&self, content: f32) -> f32 {
        let letter = 0.6 * self.font_size;
        let columns = self.columns_for(content) as f32;
        (content - (columns + 0.5) * letter - KIT_RIGHT_MARGIN).max(0.)
    }

    /// Monaco's `viewportColumn` for a text `content` wide.
    fn columns_for(&self, content: f32) -> usize {
        let letter = 0.6 * self.font_size;
        ((content - self.edge.width() - 2.) / letter)
            .floor()
            .max(1.) as usize
    }
}

/// How far before its right padding the kit's editor breaks a line.
const KIT_RIGHT_MARGIN: f32 = 10.;
/// The corners of a selection (`roundedSelection`).
const SELECTION_RADIUS: f32 = 3.;
/// How deep the shadow under the top edge of a text scrolled down is, row by row
/// (`.scroll-decoration`: `box-shadow: 0 6px 6px -6px inset`).
const TOP_SHADOW: [f32; 6] = [0.45, 0.32, 0.22, 0.13, 0.07, 0.035];
/// How deep the shadows along the two edges of a folded stretch's bar are, from the edge in
/// (`inset 0 5px 5px -7px`).
const BAR_SHADOW: [f32; 4] = [0.162, 0.076, 0.029, 0.010];
/// Past its last letter a line can be scrolled this many letters further
/// (`scrollBeyondLastColumn`).
const BEYOND_LAST_COLUMN: f32 = 4.;
/// No more blanks of a selection are drawn as dots in one frame.
const MAX_DOTS: usize = 4000;

/// The geometry of an editor as it was just laid out.
#[derive(Clone, Copy)]
struct Laid {
    /// The editor's whole box: what its paddings surround, and they.
    input: Bounds<Pixels>,
    /// Where the text starts, before it is scrolled sideways.
    text_left: Pixels,
    scroll: Point<Pixels>,
    line_height: Pixels,
    /// A row and where its top is.
    anchor: (usize, Pixels),
    /// How many rows there are, those between the lines included.
    rows: usize,
}

impl Laid {
    /// `input` is the box the editor is laid out in, which its layers share.
    fn of(state: &EditorState, input: Bounds<Pixels>) -> Option<Self> {
        let line_height = state.line_height()?;
        let text_left = state.input_bounds().origin.x + state.text_origin_offset()?;
        let map = state.display_map();
        let lines = map.buffer_line_count();
        let visible = state.visible_row_range()?;
        let anchor = visible
            .clone()
            .chain(visible.map(|row| map.display_row_to_buffer_line(row)))
            .filter(|&line| line < lines)
            .find_map(|line| {
                let bounds = state.row_bounds(line)?;
                let rows = map.buffer_line_to_display_row_range(line)?;
                Some((rows.start, bounds.origin.y))
            })?;
        Some(Self {
            input,
            text_left,
            scroll: state.scroll_offset(),
            line_height,
            anchor,
            rows: map.display_row_count(),
        })
    }

    /// The top of a row as the editor lays it out.
    fn editor_top(&self, row: usize) -> Pixels {
        self.anchor.1 + self.line_height * (row as f32 - self.anchor.0 as f32)
    }

    /// The top of a row as Monaco has it.
    fn top(&self, row: usize) -> Pixels {
        self.editor_top(row) + px(ROW_SHIFT)
    }

    /// The row's part right of the gutter.
    fn content(&self, row: usize, rows: usize) -> Bounds<Pixels> {
        Bounds::new(
            point(self.text_left, self.top(row)),
            size(
                (self.input.right() - self.text_left).max(px(0.)),
                self.line_height * rows as f32,
            ),
        )
    }

    /// The whole row, gutter included.
    fn whole(&self, row: usize, rows: usize) -> Bounds<Pixels> {
        Bounds::new(
            point(self.input.left(), self.top(row)),
            size(self.input.size.width, self.line_height * rows as f32),
        )
    }

    fn shows(&self, bounds: &Bounds<Pixels>) -> bool {
        bounds.bottom() > self.input.top() && bounds.top() < self.input.bottom()
    }

    /// The text's area: right of the gutter.
    fn text_area(&self) -> Bounds<Pixels> {
        Bounds::new(
            point(self.text_left, self.input.top()),
            size(
                (self.input.right() - self.text_left).max(px(0.)),
                self.input.size.height,
            ),
        )
    }
}

/// What an editor's helpers read of the comparison: the line numbers and the rows between
/// The find bar of a comparison: the text it looks in and its field.
struct Find {
    side: usize,
    field: Entity<InputState>,
    _events: Subscription,
}

/// The word an offset of a text stands in or at the end of, by Monaco's default word
/// separators.
fn word_at(text: &str, offset: usize) -> Option<&str> {
    const SEPARATORS: &str = "`~!@#$%^&*()-=+[{]}\\|;:'\",.<>/?";
    let word = |c: char| !c.is_whitespace() && !SEPARATORS.contains(c);
    let offset = offset.min(text.len());
    if !text.is_char_boundary(offset) {
        return None;
    }
    let start = text[..offset]
        .char_indices()
        .rev()
        .take_while(|(_, c)| word(*c))
        .last()
        .map_or(offset, |(at, _)| at);
    let end = offset
        + text[offset..]
            .char_indices()
            .find(|(_, c)| !word(*c))
            .map_or(text.len() - offset, |(at, _)| at);
    (start < end).then(|| &text[start..end])
}

/// How large an editor's text is with its paddings, and how much of it shows.
type ScrollRange = (Size<Pixels>, Size<Pixels>);

/// the lines come from its plan, the colors of a line from the whole text.
struct PaneShared {
    plan: RefCell<Rc<PanePlan>>,
    /// The whole text of the side, and a number that changes with it.
    text: RefCell<(SharedString, u64)>,
    /// This side's editor, and the other side's, whose lines this one's are kept level with.
    own: RefCell<Option<WeakEntity<EditorState>>>,
    other: RefCell<Option<WeakEntity<EditorState>>>,
    /// Lines are wrapped, so a line can take more rows on one side than on the other.
    wrap: bool,
    /// How many lines the whole text has.
    total: Cell<usize>,
    /// The columns before the line numbers and of the numbers themselves, in CSS pixels.
    lane: Cell<f32>,
    /// How large the editor's text is with its paddings, and how much of it shows: what
    /// the editor tells its scrollbar.
    range: Cell<Option<ScrollRange>>,
    /// When the sliders show.
    reveal: RefCell<Reveal>,
    /// How far the editor was scrolled when it was last drawn, and how far it could be.
    drawn_at: Cell<Option<(Point<Pixels>, Option<ScrollRange>)>>,
    /// The slider that is dragged.
    drag: RefCell<Option<Drag>>,
    /// The editor was told to scroll where the other one is: the next place it is drawn
    /// at is not passed back.
    told: Cell<bool>,
    /// The room kept free at the right of the text, in CSS pixels: what makes long lines
    /// go on in the next row at the letter Monaco breaks them at.
    kept: Cell<Option<f32>>,
}

/// A slider being dragged: which one, where the pointer took it and where it stood then.
#[derive(Clone, Copy)]
struct Drag {
    grip: GripKind,
    pointer: Point<Pixels>,
    slider: Thumb,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GripKind {
    Vertical,
    Horizontal,
    /// The overview ruler beside both texts, which scrolls as the vertical bar does.
    Overview,
}

/// The rows that stand between an editor's lines.
struct PaneSpacers(Rc<PaneShared>);

impl SpacerProvider for PaneSpacers {
    fn spacers(&self, lines: Range<usize>, cx: &App) -> Vec<Spacer> {
        let plan = self.0.plan.borrow().clone();
        let editor = |held: &RefCell<Option<WeakEntity<EditorState>>>| {
            held.borrow()
                .as_ref()
                .and_then(WeakEntity::upgrade)
                .filter(|_| self.0.wrap)
        };
        let (own, other) = (editor(&self.0.own), editor(&self.0.other));
        let last = plan.lines.len().saturating_sub(1);
        let mut spacers = Vec::new();
        for index in lines {
            let Some(line) = plan.lines.get(index) else {
                continue;
            };
            if !line.above.is_empty() {
                spacers.push(Spacer::above(index, line.above.len()));
            }
            let mut below = if index == last { plan.below.len() } else { 0 };
            // A line that takes more rows on the other side is followed by as many empty ones.
            if let (Some(own), Some(other), Some(pair)) = (&own, &other, line.pair) {
                below += wrap_rows(other, pair, cx).saturating_sub(wrap_rows(own, index, cx));
            }
            if below > 0 {
                spacers.push(Spacer::below(index, below));
            }
        }
        spacers
    }
}

/// How many rows a line of an editor takes.
fn wrap_rows(editor: &Entity<EditorState>, line: usize, cx: &App) -> usize {
    editor
        .read(cx)
        .display_map()
        .visible_wrap_row_count_for_buffer_line(line)
        .max(1)
}

/// The colors of an editor's lines, read off the whole text of its side: a line keeps the
/// colors it has there whatever is folded away before it.
struct PaneHighlighter {
    shared: Rc<PaneShared>,
    inner: Box<dyn InputHighlighter>,
    /// The text the inner highlighter last read.
    read: Option<u64>,
    /// Where each line of the whole text starts.
    starts: Vec<usize>,
}

impl InputHighlighter for PaneHighlighter {
    fn language(&self) -> SharedString {
        self.inner.language()
    }

    fn update(
        &mut self,
        _: Option<InputEdit>,
        _: &Rope,
        _: bool,
        window: &mut Window,
        cx: &mut Context<EditorState>,
    ) {
        let (text, version) = self.shared.text.borrow().clone();
        if self.read == Some(version) {
            return;
        }
        self.read = Some(version);
        self.starts = line_starts(&text);
        self.inner
            .update(None, &Rope::from(text.as_ref()), false, window, cx);
    }

    fn styles(
        &self,
        range: &Range<usize>,
        resolver: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let plan = self.shared.plan.borrow().clone();
        let mut runs: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
        let mut at = range.start;
        let push = |runs: &mut Vec<(Range<usize>, HighlightStyle)>,
                    run: Range<usize>,
                    style: HighlightStyle| {
            if run.start < run.end {
                runs.push((run, style));
            }
        };
        let first = plan.line_at(range.start);
        for index in first..plan.lines.len() {
            let shown = plan.line_range(index);
            if shown.start >= range.end {
                break;
            }
            let wanted = shown.start.max(range.start)..shown.end.min(range.end);
            if wanted.start > at {
                push(&mut runs, at..wanted.start, HighlightStyle::default());
                at = wanted.start;
            }
            let Some(&line_start) = plan.lines[index]
                .number
                .checked_sub(1)
                .and_then(|line| self.starts.get(line))
            else {
                continue;
            };
            if wanted.start >= wanted.end {
                continue;
            }
            // The same stretch of the whole text.
            let there =
                line_start + (wanted.start - shown.start)..line_start + (wanted.end - shown.start);
            for (run, style) in self.inner.styles(&there, resolver) {
                let start = (run.start.max(there.start) - there.start) + wanted.start;
                let end = (run.end.min(there.end).max(there.start) - there.start) + wanted.start;
                if start > at {
                    push(&mut runs, at..start, HighlightStyle::default());
                }
                let start = start.max(at);
                if end > start {
                    push(&mut runs, start..end, style);
                    at = end;
                }
            }
        }
        if at < range.end {
            push(&mut runs, at..range.end, HighlightStyle::default());
        }
        runs
    }

    fn fold_ranges(&self, _: &Rope) -> Vec<FoldRange> {
        Vec::new()
    }
}

fn pane_highlighters(shared: Rc<PaneShared>, brackets: BracketPools) -> InputHighlighterFactory {
    let grammars = highlighter_factory(brackets);
    Rc::new(move |language: &str| {
        let inner = grammars(language)?;
        Some(Box::new(PaneHighlighter {
            shared: shared.clone(),
            inner,
            read: None,
            starts: Vec::new(),
        }) as Box<dyn InputHighlighter>)
    })
}

/// Ctrl/Cmd+hover over a web address underlines it, a click opens it (Monaco's link opener,
/// through the editor's go-to-definition gesture).
struct PaneLinks(Rc<RefCell<Vec<DetectedLink>>>);

impl DefinitionProvider for PaneLinks {
    fn definitions(
        &self,
        text: &Rope,
        offset: usize,
        _: &mut Window,
        _: &mut App,
    ) -> Task<anyhow::Result<Vec<lsp_types::LocationLink>>> {
        let links = self.0.borrow();
        let found = link_at(&links, offset).and_then(|link| {
            let target_uri: lsp_types::Uri = link.url.parse().ok()?;
            let range = lsp_types::Range {
                start: text.offset_to_position(link.range.start),
                end: text.offset_to_position(link.range.end),
            };
            Some(lsp_types::LocationLink {
                origin_selection_range: Some(range),
                target_uri,
                target_range: range,
                target_selection_range: range,
            })
        });
        Task::ready(Ok(found.into_iter().collect()))
    }
}

/// The line numbers of an editor: the number each line has in the whole text, in the column
/// Monaco gives them.
struct Numbers {
    shared: Rc<PaneShared>,
    colors: MonacoColors,
    font_size: Pixels,
}

impl Numbers {
    fn shape(&self, text: String, color: Hsla, style: &TextStyle, window: &Window) -> ShapedLine {
        let run = TextRun {
            len: text.len(),
            font: style.font(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        window
            .text_system()
            .shape_line(text.into(), self.font_size, &[run], None)
    }
}

impl EditorLineNumberRenderer for Numbers {
    fn measure_line_numbers(&self, _: usize, _: &TextStyle, _: &Window) -> (Pixels, Pixels) {
        (px(self.shared.lane.get()), px(MARK))
    }

    fn shape_line_number(
        &self,
        number: usize,
        is_active: bool,
        body_style: &TextStyle,
        window: &Window,
        _: &App,
    ) -> ShapedLine {
        let plan = self.shared.plan.borrow();
        let index = number.saturating_sub(1);
        let Some(line) = plan.lines.get(index) else {
            return self.shape(String::new(), self.colors.line_number, body_style, window);
        };
        // The empty line after the last line break is numbered dimly (`renderFinalNewline`).
        // Linux only, and the cursor's line too: the rule for it comes after the one for the
        // cursor's line in Monaco's style sheets.
        let dim = cfg!(target_os = "linux")
            && line.number == self.shared.total.get()
            && plan.line_range(index).is_empty();
        let color = if dim {
            alpha(self.colors.line_number, 0.4 * self.colors.line_number.a)
        } else if is_active {
            self.colors.active_line_number
        } else {
            self.colors.line_number
        };
        self.shape(line.number.to_string(), color, body_style, window)
    }
}

/// One side's editor and what is kept for it.
struct Pane {
    editor: Entity<EditorState>,
    shared: Rc<PaneShared>,
    /// The web addresses in the lines shown.
    links: Rc<RefCell<Vec<DetectedLink>>>,
    /// The word the cursor is on, wherever it occurs, while the editor has the keyboard.
    found: Rc<Occurrences>,
    /// What the occurrences were looked up for.
    looked_up: Option<(Range<usize>, bool)>,
    /// The theme, the grammar and whether the editor had the keyboard when it was styled.
    styled: Option<(ThemeId, SharedString, bool)>,
    _subscriptions: Vec<Subscription>,
}

const ORIGINAL: usize = 0;
const MODIFIED: usize = 1;

/// What the editors were last filled for: the rows, the view, and what was unfolded.
type Filled = (u64, bool, usize, usize, Option<usize>);

/// Two texts compared: read-only, with unchanged stretches folded away.
pub struct DiffEditor {
    texts: (SharedString, SharedString),
    mode: DiffMode,
    look: DiffLook,
    ignore_whitespace: bool,
    /// The tree-sitter grammar the texts are colored with; none for plain text.
    grammar: Option<SharedString>,
    /// The texts are in a language whose blocks end with their indentation.
    off_side: bool,
    /// The original's colors, for the lines the inline view shows as taken out.
    /// Of the original, then of the changed text.
    syntax: [Option<Rc<Syntax>>; 2],
    computed: Option<Rc<Computed>>,
    /// Changes with the rows.
    generation: u64,
    expanded_side: HashSet<usize>,
    expanded_inline: HashSet<usize>,
    bounds: AnchorBounds,
    panes: Option<[Pane; 2]>,
    /// Everything of a side was selected with the key for it: the whole text then, with the
    /// lines folded away before the first line shown and after the last.
    all_selected: [bool; 2],
    /// The find bar, while it is open.
    find: Option<Find>,
    /// The switches of the find of each text.
    switches: [FindSwitches; 2],
    /// Go to Line, while its box is open.
    goto: Option<keys::GotoLine>,
    /// "Cannot edit in read-only editor", while it stands beside a cursor.
    message: Option<keys::Message>,
    /// How many letters fit in a row of the one column, where long lines go on in the
    /// next row: told by the editor once it is laid out.
    columns: Option<usize>,
    filled: Option<Filled>,
    /// Whether the view was last drawn as one column.
    inline: bool,
    /// The keyboard goes to the changed text's editor once there is one.
    wants_focus: bool,
    _computing: Option<Task<()>>,
}

impl DiffEditor {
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
        view.computed = Some(Rc::new(Computed::of(original, modified, true)));
        view
    }

    fn empty(original: SharedString, modified: SharedString, mode: DiffMode) -> Self {
        Self {
            texts: (original, modified),
            mode,
            look: DiffLook::GIT,
            // Monaco's `ignoreTrimWhitespace`, which the Git comparison leaves as it is.
            ignore_whitespace: true,
            grammar: None,
            off_side: false,
            syntax: [None, None],
            computed: None,
            generation: 0,
            expanded_side: HashSet::new(),
            expanded_inline: HashSet::new(),
            bounds: AnchorBounds::default(),
            panes: None,
            all_selected: [false; 2],
            find: None,
            switches: [FindSwitches::default(); 2],
            goto: None,
            message: None,
            columns: None,
            filled: None,
            inline: mode == DiffMode::Inline,
            wants_focus: false,
            _computing: None,
        }
    }

    /// Set the editors up another way than a changed file's comparison is.
    pub fn with_look(mut self, look: DiffLook) -> Self {
        self.look = look;
        self
    }

    /// Color the texts as the editor colors a file at `path`; a path of no known language
    /// leaves them plain.
    pub fn colored_as(mut self, path: &str) -> Self {
        let language = language_for_path(path, &self.texts.1);
        self.off_side = matches!(
            language,
            "yaml" | "python" | "coffeescript" | "pug" | "fsharp"
        );
        self.grammar = Some(highlighter_language(language, path).into());
        self.read_syntax();
        self
    }

    fn read_syntax(&mut self) {
        let read = |text: &str| {
            self.grammar
                .as_deref()
                .and_then(|grammar| Syntax::new(text, grammar))
                .map(Rc::new)
        };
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

    /// Lines that differ only in the white space at their ends count as unchanged
    /// (`ignoreTrimWhitespace`).
    pub fn set_ignore_whitespace(&mut self, ignore: bool, cx: &mut Context<Self>) {
        if self.ignore_whitespace != ignore {
            self.ignore_whitespace = ignore;
            self.compute(cx);
        }
    }

    /// The rows are worked out off the window's thread: two long files take a while.
    fn compute(&mut self, cx: &mut Context<Self>) {
        let (original, modified) = self.texts.clone();
        let ignore = self.ignore_whitespace;
        let work = cx.background_spawn(async move { Computed::of(&original, &modified, ignore) });
        self._computing = Some(cx.spawn(async move |this, cx| {
            let computed = work.await;
            let _ = this.update(cx, |this, cx| {
                this.computed = Some(Rc::new(computed));
                this.generation += 1;
                this.expanded_side.clear();
                this.expanded_inline.clear();
                cx.notify();
            });
        }));
    }

    /// How many rows the comparison has in `mode` with its folds as they are; `None` while
    /// it is worked out.
    pub fn row_count(&self, mode: DiffMode) -> Option<usize> {
        Some(self.visible(mode == DiffMode::Inline)?.len())
    }

    fn visible(&self, inline: bool) -> Option<Vec<Visible>> {
        let model = &self.computed.as_ref()?.model;
        Some(if inline {
            visible_rows(
                model.inline.len(),
                &model.inline_folds,
                &self.expanded_inline,
            )
        } else {
            visible_rows(model.side.len(), &model.side_folds, &self.expanded_side)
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

    /// Unfold one stretch of the view that is shown.
    fn unfold(&mut self, fold: usize, cx: &mut Context<Self>) {
        if self.inline {
            self.expanded_inline.insert(fold);
        } else {
            self.expanded_side.insert(fold);
        }
        cx.notify();
    }

    /// Whether the sliders of one side's editor show now: under the pointer, while one is
    /// dragged, and for a moment after the text moved.
    pub fn sliders_shown(&self, side: usize) -> bool {
        self.panes
            .as_ref()
            .and_then(|panes| panes.get(side))
            .is_some_and(|pane| pane.shared.reveal.borrow().shown())
    }

    /// How large one side's text is with the room around it, and how much of it shows.
    pub fn scroll_range(&self, side: usize) -> Option<(Size<Pixels>, Size<Pixels>)> {
        self.panes.as_ref()?.get(side)?.shared.range.get()
    }

    /// The editors once the comparison was drawn: the original's, which the inline view does
    /// not show, and the changed text's.
    pub fn editors(&self) -> Option<(Entity<EditorState>, Entity<EditorState>)> {
        let panes = self.panes.as_ref()?;
        Some((
            panes[ORIGINAL].editor.clone(),
            panes[MODIFIED].editor.clone(),
        ))
    }

    /// Whether the comparison is drawn as one column: asked for, or for want of room.
    pub fn is_inline(&self) -> bool {
        self.inline
    }

    /// Give the keyboard to the changed text's editor, as Monaco's comparison takes it.
    pub fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.panes {
            Some(panes) => {
                let editor = panes[MODIFIED].editor.clone();
                editor.update(cx, |state, cx| state.focus(window, cx));
            }
            None => self.wants_focus = true,
        }
    }

    /// The side whose editor has the keyboard.
    fn focused(&self, window: &Window, cx: &App) -> Option<usize> {
        let panes = self.panes.as_ref()?;
        (0..2).find(|&side| panes[side].editor.focus_handle(cx).is_focused(window))
    }

    /// The whole text of a side.
    fn text_of(&self, side: usize) -> &SharedString {
        if side == ORIGINAL {
            &self.texts.0
        } else {
            &self.texts.1
        }
    }

    /// What copying takes from a side: its selection with the lines folded away inside it,
    /// or the cursor's line when nothing is selected (`emptySelectionClipboard`).
    pub fn copied(&self, side: usize, cx: &App) -> Option<String> {
        let pane = &self.panes.as_ref()?[side];
        let plan = pane.shared.plan.borrow().clone();
        let text = self.text_of(side);
        let starts = line_starts(text);
        let state = pane.editor.read(cx);
        let selection = state.selected_range();
        if selection.is_empty() {
            let line = plan.lines.get(plan.line_at(state.cursor()))?;
            let start = *starts.get(line.number.checked_sub(1)?)?;
            let end = starts.get(line.number).copied().unwrap_or(text.len());
            let mut copied = text.get(start..end)?.to_owned();
            if !copied.ends_with('\n') {
                copied.push('\n');
            }
            return Some(copied);
        }
        if self.all_selected[side] && selection == (0..plan.text.len()) {
            return Some(text.to_string());
        }
        let range = plan.selection_in_text(&starts, text.len(), &selection);
        text.get(range).map(str::to_owned)
    }

    /// Select all selects the whole text (Monaco selects its model, of which the folded
    /// stretches are a part); the editor then selects all it holds.
    fn on_select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(side) = self.focused(window, cx) {
            self.all_selected[side] = true;
        }
    }

    fn on_copy(&mut self, _: &CopyText, window: &mut Window, cx: &mut Context<Self>) {
        let Some(side) = self.focused(window, cx) else {
            return;
        };
        if let Some(copied) = self.copied(side, cx) {
            cx.write_to_clipboard(ClipboardItem::new_string(copied));
            cx.stop_propagation();
        }
    }

    /// Put the cursor of the changed text on the change after the one it is on, or before
    /// it, going round at the ends (`goToDiff`).
    pub fn go_to_change(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panes) = &self.panes else {
            return;
        };
        let pane = &panes[MODIFIED];
        let plan = pane.shared.plan.borrow().clone();
        let starts = change_starts(&plan);
        let current = plan.line_at(pane.editor.read(cx).cursor());
        let target = if forward {
            starts
                .iter()
                .find(|&&line| line > current)
                .or(starts.first())
        } else {
            starts
                .iter()
                .rev()
                .find(|&&line| line < current)
                .or(starts.last())
        };
        let Some(&line) = target else {
            return;
        };
        pane.editor.clone().update(cx, |state, cx| {
            state.set_cursor_position(
                Position {
                    line: line as u32,
                    character: 0,
                },
                window,
                cx,
            );
            state.focus(window, cx);
        });
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let modifiers = event.keystroke.modifiers;
        let plain = !(modifiers.control || modifiers.alt || modifiers.platform);
        match event.keystroke.key.as_str() {
            "f7" if plain => {
                cx.stop_propagation();
                self.go_to_change(!modifiers.shift, window, cx);
            }
            // The next match and the one before, with the find bar open or closed.
            "f3" if plain => {
                cx.stop_propagation();
                self.find_step(!modifiers.shift, window, cx);
            }
            _ => {
                if self.other_key(&event.keystroke, window, cx) {
                    cx.stop_propagation();
                }
            }
        }
    }

    /// Something was to be put into the text with the keyboard, or taken out of it: the kit's
    /// editor leaves a read-only text as it is, and Monaco says so beside the cursor.
    fn on_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(side) = self.focused(window, cx) {
            self.say_read_only(side, cx);
        }
    }

    // ---- find ---------------------------------------------------------------------------

    /// The text the find bar looks in: the one it was opened for, else the one with the
    /// focus, else the changed one.
    fn find_side(&self, window: &Window, cx: &App) -> usize {
        let open = self.find.as_ref().map(|find| find.side);
        open.or(self.focused(window, cx)).unwrap_or(MODIFIED)
    }

    fn on_search(&mut self, _: &Search, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        self.open_find(window, cx);
    }

    fn on_escape(&mut self, _: &Escape, window: &mut Window, cx: &mut Context<Self>) {
        // Monaco's Escape closes the message before anything else, then the quick input.
        if self.read_only_message().is_some() {
            cx.stop_propagation();
            self.close_message(cx);
        } else if self.goto_line_open().is_some() {
            cx.stop_propagation();
            self.close_goto_line(false, window, cx);
        } else if self.find.is_some() {
            cx.stop_propagation();
            self.close_find(window, cx);
        }
    }

    /// Open the find bar over the text with the focus (Monaco's `actions.find`): its field
    /// starts with what is selected on one line, or with the word the cursor is on.
    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panes) = &self.panes else {
            return;
        };
        let side = self
            .focused(window, cx)
            .unwrap_or_else(|| self.find_side(window, cx));
        let editor = panes[side].editor.clone();
        let seed = {
            let state = editor.read(cx);
            let selected = state.selected_text().to_string();
            if selected.is_empty() {
                let text = state.value();
                word_at(&text, state.cursor()).map(str::to_owned)
            } else {
                (!selected.contains('\n')).then_some(selected)
            }
        };
        if self.find.as_ref().is_some_and(|find| find.side != side) {
            self.close_find(window, cx);
        }
        let field = match &self.find {
            Some(find) => {
                if let Some(seed) = &seed {
                    find.field
                        .update(cx, |field, cx| field.set_value(seed.clone(), window, cx));
                }
                find.field.clone()
            }
            None => {
                let value = seed.unwrap_or_else(|| editor.read(cx).search_session().query.clone());
                let field = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder("Find")
                        .default_value(value)
                });
                let events =
                    cx.subscribe_in(&field, window, |this, _, event: &InputEvent, window, cx| {
                        match event {
                            InputEvent::Change => this.find_typed(cx),
                            InputEvent::PressEnter { shift, .. } => {
                                this.find_step(!shift, window, cx)
                            }
                            InputEvent::Focus | InputEvent::Blur => {}
                        }
                    });
                self.find = Some(Find {
                    side,
                    field: field.clone(),
                    _events: events,
                });
                field
            }
        };
        self.find_typed(cx);
        let focus = field.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        field.update(cx, |field, cx| {
            let end = field.value().len();
            field.set_selected_range(0..end, cx);
        });
        cx.notify();
    }

    /// What the field holds is looked for in the text, and the match the search stands on
    /// is selected, as Monaco selects while one types.
    fn find_typed(&mut self, cx: &mut Context<Self>) {
        let (Some(find), Some(panes)) = (&self.find, &self.panes) else {
            return;
        };
        let query = find.field.read(cx).value().to_string();
        let switches = self.switches[find.side];
        panes[find.side].editor.clone().update(cx, |state, cx| {
            state.set_search_query(query, !switches.match_case, cx);
            state.set_search_whole_word(switches.whole_word, cx);
            let matcher = &state.search_session().matcher;
            let current = matcher
                .current()
                .and_then(|at| matcher.matched_ranges().get(at).cloned());
            if let Some(range) = current {
                state.set_selected_range(range, cx);
            }
        });
        cx.notify();
    }

    /// Go to the next match, or to the one before, around the ends (Monaco's
    /// `nextMatchFindAction` and `previousMatchFindAction`).
    pub fn find_step(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panes) = &self.panes else {
            return;
        };
        let side = self.find_side(window, cx);
        panes[side].editor.clone().update(cx, |state, cx| {
            if state.search_session().query.is_empty() {
                return;
            }
            let found = if forward {
                state.next_search_match(cx)
            } else {
                state.previous_search_match(cx)
            };
            if let Some(range) = found {
                state.set_selected_range(range, cx);
            }
        });
        cx.notify();
    }

    /// Close the find bar: the marks of the matches go, the match stays selected and its
    /// text has the focus again.
    pub fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(find) = self.find.take() else {
            return;
        };
        if let Some(panes) = &self.panes {
            panes[find.side].editor.clone().update(cx, |state, cx| {
                state.close_search(cx);
                state.focus(window, cx);
            });
        }
        cx.notify();
    }

    /// Whether the find bar is open, and over which text.
    pub fn find_open(&self) -> Option<usize> {
        self.find.as_ref().map(|find| find.side)
    }

    /// The find bar: the field, which match of how many the search stands on, and the
    /// buttons that go to the one before and the next and that close it.
    fn find_bar(
        &self,
        find: &Find,
        colors: &MonacoColors,
        dark: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let count = self.panes.as_ref().map_or((0, None), |panes| {
            let matcher = &panes[find.side].editor.read(cx).search_session().matcher;
            (matcher.len(), matcher.current())
        });
        let label = match count {
            (total, Some(at)) if total > 0 => format!("{} of {total}", at + 1),
            _ => "No results".to_owned(),
        };
        let ink = colors.quick_input_foreground;
        // The switches stand in the field, at its right: Match Case and Match Whole Word.
        let (side, switches) = (find.side, self.switches[find.side]);
        let [under_pointer, on_ground, on_edge, on_ink] = find_switch(dark);
        let switch = |id: &'static str, name: &'static str, on: bool, whole_word: bool| {
            let switch = div()
                .id(id)
                .debug_selector(|| id.into())
                .size(px(20.))
                .ml(px(2.))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .rounded(px(3.))
                .border_1()
                .border_color(alpha(on_edge, if on { 1. } else { 0. }))
                .cursor_pointer();
            let switch = if on {
                switch.bg(on_ground)
            } else {
                switch.hover(|style| style.bg(under_pointer))
            };
            switch
                .child(muxus_ui::icon::icon(
                    name,
                    16.,
                    if on { on_ink } else { ink },
                ))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.toggle_find_switch(side, whole_word, cx);
                }))
        };
        let case = switch(
            "diff-find-case",
            "CodiconCaseSensitive",
            switches.match_case,
            false,
        );
        let word = switch(
            "diff-find-word",
            "CodiconWholeWord",
            switches.whole_word,
            true,
        );
        let button = |id: &'static str,
                      name: &'static str,
                      on: fn(&mut Self, &mut Window, &mut Context<Self>)| {
            div()
                .id(id)
                .size(px(22.))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .rounded(px(5.))
                .cursor_pointer()
                .hover(|style| style.bg(alpha(ink, 0.12)))
                .child(muxus_ui::icon::icon(name, 16., ink))
                .on_click(cx.listener(move |this, _, window, cx| on(this, window, cx)))
        };
        div()
            .id("diff-find")
            .absolute()
            .top_0()
            .right(px(28.))
            .h(px(33.))
            .px(px(4.))
            .flex()
            .items_center()
            .gap(px(4.))
            .rounded_b(px(4.))
            .occlude()
            .bg(colors.quick_input_background)
            .shadow(vec![muxus_ui::gpui_kit::BoxShadow {
                color: colors.widget_shadow,
                offset: point(px(0.), px(0.)),
                blur_radius: px(8.),
                spread_radius: px(2.),
                inset: false,
            }])
            .font_family(fonts::UI)
            .text_size(px(13.))
            .text_color(ink)
            .child(
                div()
                    .w(px(200.))
                    .h(px(25.))
                    .px(px(4.))
                    .flex()
                    .items_center()
                    .rounded(px(2.))
                    .border_1()
                    .border_color(colors.quick_input_border)
                    .bg(colors.quick_input_field)
                    .child(div().flex_1().min_w_0().child(Input::new(&find.field)))
                    .child(case)
                    .child(word),
            )
            .child(div().min_w(px(69.)).text_size(px(12.)).child(label))
            .child(button(
                "diff-find-previous",
                "CodiconArrowUp",
                |this, window, cx| this.find_step(false, window, cx),
            ))
            .child(button(
                "diff-find-next",
                "CodiconArrowDown",
                |this, window, cx| this.find_step(true, window, cx),
            ))
            .child(button(
                "diff-find-close",
                "CodiconClose",
                |this, window, cx| this.close_find(window, cx),
            ))
            .into_any_element()
    }

    // ---- the editors --------------------------------------------------------------------

    fn new_pane(&self, side: usize, window: &mut Window, cx: &mut Context<Self>) -> Pane {
        let look = self.look;
        let shared = Rc::new(PaneShared {
            plan: RefCell::new(Rc::new(PanePlan::default())),
            text: RefCell::new((SharedString::default(), 0)),
            own: RefCell::new(None),
            other: RefCell::new(None),
            wrap: look.wrap,
            total: Cell::new(1),
            lane: Cell::new(look.numbers),
            range: Cell::new(None),
            reveal: RefCell::default(),
            drawn_at: Cell::new(None),
            drag: RefCell::new(None),
            told: Cell::new(false),
            kept: Cell::new(None),
        });
        let grammar = self.grammar.clone().unwrap_or_else(|| "text".into());
        let links = Rc::new(RefCell::new(Vec::new()));
        let opener = Rc::new(PaneLinks(links.clone()));
        let editor = cx.new(|cx| {
            let mut state = EditorState::new(window, cx)
                .language(grammar)
                .tab_size(TabSize {
                    tab_size: 2,
                    hard_tabs: false,
                })
                .soft_wrap(look.wrap)
                .folding(false)
                .indent_guides(false)
                .scroll_beyond_last_line(Some(0))
                .default_value("");
            state.set_highlighter_factory(pane_highlighters(shared.clone(), look.brackets), cx);
            state.set_readonly(true, cx);
            state.set_spacer_provider(Some(Rc::new(PaneSpacers(shared.clone()))), cx);
            // Monaco's sliders are drawn here; the editor only says how far it scrolls.
            let told = shared.clone();
            state.set_scrollbar_renderer(Some(Rc::new(move |context, _, _| {
                told.range.set(Some((
                    context.content_size(),
                    context.viewport_bounds().size,
                )));
                div().into_any_element()
            })));
            let lsp = state.lsp_mut();
            lsp.definition_provider = Some(opener);
            // Every address leaves the app: it opens with the desktop.
            lsp.show_document = Some(Rc::new(|params, _, cx| {
                cx.open_url(params.uri.as_str());
                true
            }));
            state
        });
        *shared.own.borrow_mut() = Some(editor.downgrade());
        let moved = cx.observe(&editor, move |this, _, cx| this.editor_moved(side, cx));
        let events = cx.subscribe(&editor, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Focus | InputEvent::Blur) {
                this.keyboard_moved(cx);
            }
            if matches!(event, InputEvent::Blur) {
                this.close_message(cx);
            }
        });
        Pane {
            editor,
            shared,
            links,
            found: Rc::default(),
            looked_up: None,
            styled: None,
            _subscriptions: vec![moved, events],
        }
    }

    /// An editor moved its cursor or scrolled: what is drawn around its text follows.
    fn editor_moved(&mut self, side: usize, cx: &mut Context<Self>) {
        cx.notify();
        let said = self.message.as_ref().filter(|said| said.side == side);
        if let (Some(said), Some(panes)) = (said, &self.panes)
            && panes[side].editor.read(cx).cursor() != said.cursor
        {
            self.close_message(cx);
        }
        if let Some(panes) = self.panes.as_ref().filter(|_| self.all_selected[side]) {
            let state = panes[side].editor.read(cx);
            if state.selected_range() != (0..state.text().len()) {
                self.all_selected[side] = false;
            }
        }
    }

    /// One editor was drawn scrolled to another place: the other one goes there, as far as
    /// it can (Monaco's diff editor sets the scroll position of the other editor).
    fn scrolled_to(&mut self, side: usize, offset: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(panes) = &self.panes else {
            return;
        };
        if self.inline {
            return;
        }
        let other = &panes[1 - side];
        if other.editor.read(cx).scroll_offset() == offset {
            return;
        }
        // Where it arrives is not news to pass back.
        other.shared.told.set(true);
        other
            .editor
            .clone()
            .update(cx, |state, cx| state.set_scroll_offset(offset, cx));
    }

    /// The keyboard went to an editor or left one: the word under the cursor is shown in the
    /// editor that has it, and a selection is drawn dimmer in the other.
    fn keyboard_moved(&mut self, cx: &mut Context<Self>) {
        if let Some(panes) = &mut self.panes {
            for pane in panes {
                pane.looked_up = None;
            }
        }
        cx.notify();
    }

    /// Fill the editors with the rows that are shown, when those changed.
    fn fill(&mut self, inline: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(computed) = self.computed.clone() else {
            return;
        };
        // The lines taken out are broken into rows for the width of the one column.
        let columns = self.columns.filter(|_| inline && self.look.wrap);
        let key = (
            self.generation,
            inline,
            self.expanded_side.len(),
            self.expanded_inline.len(),
            columns,
        );
        if self.filled == Some(key) && self.panes.is_some() {
            return;
        }
        let Some(visible) = self.visible(inline) else {
            return;
        };
        if self.panes.is_none() {
            let panes = [
                self.new_pane(ORIGINAL, window, cx),
                self.new_pane(MODIFIED, window, cx),
            ];
            for side in 0..2 {
                *panes[side].shared.other.borrow_mut() = Some(panes[1 - side].editor.downgrade());
            }
            self.panes = Some(panes);
        }
        let plans = if inline {
            [
                PanePlan::default(),
                inline_plan(&computed, &visible, columns),
            ]
        } else {
            side_plans(&computed, &visible)
        };
        let texts = [self.texts.0.clone(), self.texts.1.clone()];
        let generation = self.generation;
        let look = self.look;
        let unfolded = self
            .filled
            .is_some_and(|(was, view, ..)| was == generation && view == inline);
        let Some(panes) = &mut self.panes else {
            return;
        };
        for (side, plan) in plans.into_iter().enumerate() {
            let pane = &mut panes[side];
            let shared = &pane.shared;
            let starts = line_starts(&texts[side]);
            // Where the selection is in the whole text, to put it back on the same characters.
            let before = shared.plan.borrow().clone();
            let state = pane.editor.read(cx);
            let kept = unfolded.then(|| {
                (
                    before.selection_in_text(&starts, texts[side].len(), &state.selected_range()),
                    state.scroll_offset(),
                )
            });
            let plan = Rc::new(plan);
            *shared.plan.borrow_mut() = plan.clone();
            *shared.text.borrow_mut() = (texts[side].clone(), generation);
            shared.total.set(starts.len());
            shared.lane.set(match (side, inline) {
                (ORIGINAL, _) => look.glyphs.0 + look.numbers,
                (_, false) => look.glyphs.1 + look.numbers,
                (_, true) => look.glyphs.1 + look.numbers * 2.,
            });
            pane.looked_up = None;
            pane.found = Rc::default();
            let found = if plan.text.len() <= MAX_SEARCHED_BYTES {
                detect_links(&plan.text)
            } else {
                Vec::new()
            };
            *pane.links.borrow_mut() = found;
            let text = plan.text.clone();
            pane.editor.update(cx, |state, cx| {
                state.set_value(text, window, cx);
                state.refresh_spacers(cx);
                if let Some((selection, scroll)) = kept {
                    let at = |offset: usize| {
                        let number = starts.partition_point(|&start| start <= offset);
                        plan.line_of(number).map_or(0, |line| {
                            let range = plan.line_range(line);
                            (range.start + offset.saturating_sub(starts[number - 1])).min(range.end)
                        })
                    };
                    state.set_selected_range(at(selection.start)..at(selection.end), cx);
                    state.set_scroll_offset(scroll, cx);
                }
            });
        }
        self.filled = Some(key);
        self.all_selected = [false; 2];
        if std::mem::take(&mut self.wants_focus) {
            self.focus(window, cx);
        }
    }

    /// Monaco's colors for the texts' grammar, and the selection as an editor without the
    /// keyboard draws it: set when the theme, the grammar or the keyboard changed.
    fn style(&mut self, window: &Window, cx: &mut Context<Self>) {
        let app = cx.theme().app;
        let look = self.look;
        let grammar = self.grammar.clone().unwrap_or_else(|| "text".into());
        let focused = self.focused(window, cx);
        let Some(panes) = &mut self.panes else {
            return;
        };
        for (side, pane) in panes.iter_mut().enumerate() {
            let has_keyboard = focused == Some(side);
            let key = (app.id, grammar.clone(), has_keyboard);
            if pane.styled.as_ref() == Some(&key) {
                continue;
            }
            pane.styled = Some(key);
            let colors = MonacoColors::for_theme(app);
            let base = muxus_ui::syntax::code_editor_style_for(app, grammar.clone());
            let style = InputEditorStyle {
                // The selection is drawn here, under the tints of changed lines.
                selection: alpha(colors.selection, 0.),
                editor_active_line: None,
                // The cursor is drawn here: two pixels wide, as high as its line and never
                // blinking, as Monaco's is in a text that cannot be changed.
                caret: alpha(colors.cursor, 0.),
                ..base
            };
            let kept = pane.shared.kept.get();
            pane.editor.update(cx, |state, _| {
                state.set_editor_style(style);
                state.set_editor_paddings(look.paddings(kept));
            });
        }
    }

    /// Find the word the cursor is on wherever it occurs, in the editor that has the keyboard
    /// (`occurrencesHighlight`), and the other places a selection occurs
    /// (`selectionHighlight`). The layer under the text draws them.
    fn look_up(&mut self, window: &Window, cx: &mut Context<Self>) {
        let focused = self.focused(window, cx);
        let Some(panes) = &mut self.panes else {
            return;
        };
        for (side, pane) in panes.iter_mut().enumerate() {
            let has_keyboard = focused == Some(side);
            let state = pane.editor.read(cx);
            let selection = state.selected_range();
            let key = (selection.clone(), has_keyboard);
            if pane.looked_up.as_ref() == Some(&key) {
                continue;
            }
            pane.looked_up = Some(key);
            let found = if has_keyboard && state.text().len() <= MAX_SEARCHED_BYTES {
                occurrences(&state.text().to_string(), selection)
            } else {
                Occurrences::default()
            };
            if found != *pane.found {
                pane.found = Rc::new(found);
            }
        }
    }
}

// ---- the layers ---------------------------------------------------------------------------

/// What the layers of a side draw from, for one frame.
#[derive(Clone)]
struct Frame {
    view: WeakEntity<DiffEditor>,
    editor: Entity<EditorState>,
    side: usize,
    look: DiffLook,
    plan: Rc<PanePlan>,
    computed: Rc<Computed>,
    /// Of the original, then of the changed text.
    syntax: [Option<Rc<Syntax>>; 2],
    grammar: Option<SharedString>,
    off_side: bool,
    dark: bool,
    app: &'static AppTheme,
    found: Rc<Occurrences>,
    links: Rc<RefCell<Vec<DetectedLink>>>,
    shared: Rc<PaneShared>,
    /// Whether this editor has the keyboard.
    focused: bool,
    /// The line Go to Line points at.
    goto: Option<usize>,
    /// Where the cursor was when the message of a read-only text was said, and the lines
    /// around it the pointer may move over.
    said: Option<(usize, Rc<Cell<Option<(i32, i32)>>>)>,
}

/// A line in view, or the rows between two lines.
enum Item<'a> {
    Gaps {
        row: usize,
        gaps: &'a [Gap],
    },
    Line {
        index: usize,
        line: &'a PaneLine,
        rows: Range<usize>,
    },
}

/// Walk the lines that are in view, with the rows above them and under the last one.
fn walk<'a>(state: &EditorState, laid: &Laid, plan: &'a PanePlan, mut each: impl FnMut(Item<'a>)) {
    let map = state.display_map();
    let above = ((laid.anchor.1 - laid.input.top()) / laid.line_height)
        .ceil()
        .max(0.) as usize;
    let first_row = laid
        .anchor
        .0
        .saturating_sub(above + 1)
        .min(laid.rows.saturating_sub(1));
    let first_line = map.display_row_to_buffer_line(first_row);
    let last = plan.lines.len().saturating_sub(1);
    for (index, line) in plan.lines.iter().enumerate().skip(first_line) {
        let Some(rows) = map.buffer_line_to_display_row_range(index) else {
            continue;
        };
        let top_row = rows.start.saturating_sub(line.above.len());
        if laid.editor_top(top_row) > laid.input.bottom() {
            break;
        }
        if !line.above.is_empty() {
            each(Item::Gaps {
                row: top_row,
                gaps: &line.above,
            });
        }
        each(Item::Line {
            index,
            line,
            rows: rows.clone(),
        });
        if index == last && !plan.below.is_empty() {
            each(Item::Gaps {
                row: laid.rows.saturating_sub(plan.below.len()),
                gaps: &plan.below,
            });
        }
    }
}

/// Where a character of an editor's text stands, as the editor lays its row out.
fn position(state: &EditorState, offset: usize) -> Option<Point<Pixels>> {
    state
        .range_to_bounds(&(offset..offset))
        .map(|bounds| bounds.origin)
}

/// The rectangles a stretch of an editor's text takes, row by row, on Monaco's rows.
fn text_rects(state: &EditorState, laid: &Laid, range: &Range<usize>) -> Vec<Bounds<Pixels>> {
    let (Some(from), Some(to)) = (position(state, range.start), position(state, range.end)) else {
        return Vec::new();
    };
    let shift = px(ROW_SHIFT);
    let height = laid.line_height;
    let rect = |x: Pixels, y: Pixels, right: Pixels| {
        Bounds::new(point(x, y + shift), size((right - x).max(px(0.)), height))
    };
    if to.y <= from.y {
        return vec![rect(from.x, from.y, to.x)];
    }
    // The stretch goes on in the rows a long line is wrapped into.
    let left = laid.text_left + laid.scroll.x;
    let right = laid.input.right();
    let mut rects = vec![rect(from.x, from.y, right)];
    let mut y = from.y + height;
    while y < to.y - height * 0.5 {
        rects.push(rect(left, y, right));
        y += height;
    }
    rects.push(rect(left, to.y, to.x));
    rects
}

/// Where Chrome draws the line under a web address (`text-underline-position: under`), from
/// the top of its row: along the lower edge of the font's box, which stands in the middle of
/// the row. JetBrains Mono rises 1.02 of its size over the baseline and falls 0.3 under it.
fn underline_top(look: &DiffLook) -> f32 {
    let (ascent, descent) = (
        (look.font_size * 1.02).round(),
        (look.font_size * 0.3).round(),
    );
    ((look.line_height - ascent - descent) / 2.).floor() + ascent + descent - 1.
}

/// The lines an editor shows now, and one more at each end.
fn lines_in_view(state: &EditorState, laid: &Laid) -> Range<usize> {
    let map = state.display_map();
    let above = ((laid.editor_top(laid.anchor.0) - laid.input.top()) / laid.line_height)
        .ceil()
        .max(0.) as usize
        + 1;
    let first = laid.anchor.0.saturating_sub(above);
    let rows = (laid.input.size.height / laid.line_height).ceil().max(0.) as usize + 2;
    let last = (first + above + rows).min(laid.rows.saturating_sub(1));
    let lines = map.buffer_line_count();
    map.display_row_to_buffer_line(first).min(lines)
        ..(map.display_row_to_buffer_line(last) + 1).min(lines)
}

/// The selections as Monaco draws them: a row for each row of text, as wide as its letters
/// and a letter wider where the line's end is selected too, the corners that stand out
/// rounded (`selections.ts`; a corner that stands in is left square). With them the
/// blanks they hold, which are drawn as dots (`renderWhitespace: 'selection'`).
#[allow(clippy::type_complexity)]
fn selection_rows(
    state: &EditorState,
    laid: &Laid,
    plan: &PanePlan,
    char_width: Pixels,
) -> (
    Vec<(Bounds<Pixels>, Corners<Pixels>)>,
    Vec<(Point<Pixels>, bool)>,
) {
    let (mut shapes, mut blanks) = (Vec::new(), Vec::new());
    let in_view = lines_in_view(state, laid);
    for (range, _) in state.selections() {
        if range.is_empty() || plan.lines.is_empty() {
            continue;
        }
        let first = plan.line_at(range.start).max(in_view.start);
        let last = plan.line_at(range.end).min(in_view.end.saturating_sub(1));
        let mut rows: Vec<Bounds<Pixels>> = Vec::new();
        for line in first..=last {
            let shown = plan.line_range(line);
            let part = range.start.max(shown.start)..range.end.min(shown.end);
            if part.start > part.end {
                continue;
            }
            let mut rects = text_rects(state, laid, &part);
            if range.end > shown.end
                && let Some(rect) = rects.last_mut()
            {
                rect.size.width += char_width;
            }
            rows.extend(rects);
            for (at, byte) in plan.text.as_bytes()[part.clone()].iter().enumerate() {
                if !matches!(byte, b' ' | b'\t') || blanks.len() >= MAX_DOTS {
                    continue;
                }
                if let Some(place) = position(state, part.start + at) {
                    blanks.push((place, *byte == b'\t'));
                }
            }
        }
        for (at, row) in rows.iter().enumerate() {
            let before = at.checked_sub(1).map(|at| rows[at]);
            let after = rows.get(at + 1);
            let round = |out: bool| px(if out { SELECTION_RADIUS } else { 0. });
            shapes.push((
                *row,
                Corners {
                    top_left: round(before.is_none_or(|before| row.left() < before.left())),
                    top_right: round(before.is_none_or(|before| row.right() > before.right())),
                    bottom_right: round(after.is_none_or(|after| row.right() > after.right())),
                    bottom_left: round(after.is_none_or(|after| row.left() < after.left())),
                },
            ));
        }
    }
    (shapes, blanks)
}

/// The side a line is missing on: striped, as an editor fills it. The stripes lean to the
/// right and go on through the rows of one stretch.
fn paint_stripes(bounds: Bounds<Pixels>, origin_x: Pixels, ink: Hsla, window: &mut Window) {
    let (every, stripe) = (px(STRIPE_EVERY), px(STRIPE));
    let height = bounds.size.height;
    if every <= px(0.) || height <= px(0.) {
        return;
    }
    let mut builder = PathBuilder::fill();
    // Half a pixel on, each row of pixels holds whole pixels of a stripe.
    let phase = ((bounds.left() - origin_x) / every).floor();
    let mut x = origin_x + every * phase + every - stripe + px(0.5);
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
}

fn frame_rect(window: &mut Window, rect: Bounds<Pixels>, color: Hsla, sides: [bool; 4]) {
    let width = px(LINE_BOX_BORDER);
    let [top, right, bottom, left] = sides;
    let (origin, extent) = (rect.origin, rect.size);
    if top {
        window.paint_quad(fill(Bounds::new(origin, size(extent.width, width)), color));
    }
    if bottom {
        window.paint_quad(fill(
            Bounds::new(
                point(origin.x, origin.y + extent.height - width),
                size(extent.width, width),
            ),
            color,
        ));
    }
    if left {
        window.paint_quad(fill(Bounds::new(origin, size(width, extent.height)), color));
    }
    if right {
        window.paint_quad(fill(
            Bounds::new(
                point(origin.x + extent.width - width, origin.y),
                size(width, extent.height),
            ),
            color,
        ));
    }
}

/// A line's text with its tabs as the blanks an editor shows them as, and where each byte
/// of the line is in it.
fn expand_tabs(text: &str, tab: usize) -> (String, Vec<usize>) {
    let mut shown = String::with_capacity(text.len());
    let mut at = Vec::with_capacity(text.len() + 1);
    let mut column = 0;
    for c in text.chars() {
        for _ in 0..c.len_utf8() {
            at.push(shown.len());
        }
        match c {
            '\t' => {
                let blanks = tab - column % tab;
                shown.extend(std::iter::repeat_n(' ', blanks));
                column += blanks;
            }
            '\r' => {}
            c => {
                shown.push(c);
                column += 1;
            }
        }
    }
    at.push(shown.len());
    (shown, at)
}

/// The runs a line is shaped with: its colors over the color of plain text.
fn text_runs(
    len: usize,
    colors: &[(Range<usize>, HighlightStyle)],
    style: &TextStyle,
    plain: Hsla,
) -> Vec<TextRun> {
    let run = |len: usize, color: Hsla| TextRun {
        len,
        font: style.font(),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let mut runs = Vec::new();
    let mut at = 0;
    for (range, highlight) in colors {
        let (start, end) = (range.start.max(at).min(len), range.end.min(len));
        if end <= start {
            continue;
        }
        if start > at {
            runs.push(run(start - at, plain));
        }
        runs.push(run(end - start, highlight.color.unwrap_or(plain)));
        at = end;
    }
    if at < len {
        runs.push(run(len - at, plain));
    }
    runs
}

fn shape(text: String, color: Hsla, window: &Window) -> ShapedLine {
    let style = window.text_style();
    let size = style.font_size.to_pixels(window.rem_size());
    let runs = text_runs(text.len(), &[], &style, color);
    window
        .text_system()
        .shape_line(text.into(), size, &runs, None)
}

/// What the layer under the text draws, read off the editor before anything is painted.
#[derive(Default)]
struct Under {
    /// The rows of the selections, with the corners that are rounded.
    selection: Vec<(Bounds<Pixels>, Corners<Pixels>)>,
    /// The blanks inside the selections: where each stands, and whether it is a tab.
    blanks: Vec<(Point<Pixels>, bool)>,
    quads: Vec<(Bounds<Pixels>, Hsla)>,
    fillers: Vec<Bounds<Pixels>>,
    /// A row, and the row of the inline view whose line was taken out.
    /// The rows of lines taken out: the row, the line, and which of the line's rows.
    removed: Vec<(usize, usize, usize)>,
    /// The rows of the cursor's line, and whether nothing is selected.
    cursor: Option<(Range<usize>, bool)>,
    marks: Vec<Mark>,
}

fn read_under(frame: &Frame, state: &EditorState, laid: &Laid) -> Under {
    let mut under = Under::default();
    let tints = diff_colors(frame.dark);
    let guides = &frame.computed.guides[frame.side];
    let guide_ink = indent_guide(frame.dark);
    let step = frame.look.font_size * 0.6;
    let text_x = laid.text_left + laid.scroll.x;
    let plan = &frame.plan;
    walk(state, laid, plan, |item| match item {
        Item::Gaps { row, gaps } => {
            let mut at = 0;
            while at < gaps.len() {
                match gaps[at] {
                    Gap::Filler => {
                        let run = gaps[at..]
                            .iter()
                            .take_while(|gap| **gap == Gap::Filler)
                            .count();
                        under.fillers.push(laid.content(row + at, run));
                        at += run;
                    }
                    Gap::Removed {
                        row: taken_out,
                        part,
                    } => {
                        under.removed.push((row + at, taken_out, part));
                        at += 1;
                    }
                    Gap::Hidden { .. } => at += 1,
                }
            }
        }
        Item::Line { index, line, rows } => {
            let count = line
                .number
                .checked_sub(1)
                .and_then(|at| guides.counts.get(at))
                .map_or(
                    0,
                    |&(plain, off_side)| {
                        if frame.off_side { off_side } else { plain }
                    },
                );
            let top = laid.top(rows.start);
            let height = laid.line_height * rows.len() as f32;
            for level in 0..usize::from(count) {
                let x = text_x + px(((level * guides.size) as f32 * step).round());
                under
                    .quads
                    .push((Bounds::new(point(x, top), size(px(1.), height)), guide_ink));
            }
            let (line_tint, text_tint) = match line.change {
                Change::Same => return,
                Change::Removed => (tints.removed_line, tints.removed_text),
                Change::Added => (tints.inserted_line, tints.inserted_text),
            };
            let content = laid.content(rows.start, rows.len());
            under.quads.push((content, line_tint));
            let shown = plan.line_range(index);
            if line.reach == Reach::Whole {
                under.quads.push((content, text_tint));
                return;
            }
            let marks = drawn_marks(&line.marks, line.reach, shown.len());
            // The last change of the line goes on in the next one: it is drawn through the
            // rest of the row, from where it starts, were that the line's end.
            let rest = line.reach == Reach::Rest && !marks.is_empty();
            for (at, mark) in marks.iter().enumerate() {
                if mark.is_empty() && !(rest && at + 1 == marks.len()) {
                    // Letters only the other side has: a bar three pixels wide where they
                    // are missing, a pixel further left where they were taken out
                    // (`diff-range-empty`).
                    let place = position(state, shown.start + mark.start.min(shown.len()));
                    if let Some(place) = place {
                        let shift = if line.change == Change::Removed {
                            1.
                        } else {
                            0.
                        };
                        under.quads.push((
                            Bounds::new(
                                point(place.x - px(shift), place.y + px(ROW_SHIFT)),
                                size(px(3.), laid.line_height),
                            ),
                            text_tint,
                        ));
                    }
                    continue;
                }
                let range = shown.start + mark.start.min(shown.len())
                    ..shown.start + mark.end.min(shown.len());
                for rect in text_rects(state, laid, &range) {
                    under.quads.push((rect, text_tint));
                }
            }
            if rest && let Some(end) = position(state, shown.end) {
                under.quads.push((
                    Bounds::new(
                        point(end.x, end.y + px(ROW_SHIFT)),
                        size((laid.input.right() - end.x).max(px(0.)), laid.line_height),
                    ),
                    text_tint,
                ));
            }
        }
    });
    let colors = MonacoColors::for_theme(frame.app);
    for (ranges, color) in [
        (&frame.found.words, colors.word_highlight),
        (&frame.found.selections, colors.selection_highlight),
    ] {
        for range in ranges {
            for rect in text_rects(state, laid, range) {
                under.quads.push((rect, color));
            }
        }
    }
    let char_width = px(0.6 * frame.look.font_size);
    (under.selection, under.blanks) = selection_rows(state, laid, plan, char_width);
    // The web addresses: a line under the letters, each stretch in the color of its text.
    let line_top = px(underline_top(&frame.look));
    let tokens = frame
        .grammar
        .clone()
        .map(|grammar| MonacoTokens::for_theme(frame.app, grammar));
    for link in frame.links.borrow().iter() {
        if position(state, link.range.start).is_none() {
            continue;
        }
        let index = plan.line_at(link.range.start);
        let Some(line) = plan.lines.get(index) else {
            continue;
        };
        let shown = plan.line_range(index);
        let mut stretches = Vec::new();
        let mut at = link.range.start;
        if let (Some(syntax), Some(tokens)) = (&frame.syntax[frame.side], &tokens) {
            for (run, style) in syntax.line(line.number, &plan.text[shown.clone()], tokens) {
                let run =
                    (shown.start + run.start).max(at)..(shown.start + run.end).min(link.range.end);
                if run.start >= run.end {
                    continue;
                }
                if run.start > at {
                    stretches.push((at..run.start, colors.foreground));
                }
                at = run.end;
                stretches.push((run, style.color.unwrap_or(colors.foreground)));
            }
        }
        if at < link.range.end {
            stretches.push((at..link.range.end, colors.foreground));
        }
        for (range, color) in stretches {
            for rect in text_rects(state, laid, &range) {
                under.quads.push((
                    Bounds::new(
                        point(rect.left(), rect.top() + line_top),
                        size(rect.size.width, px(1.)),
                    ),
                    color,
                ));
            }
        }
    }
    let map = state.display_map();
    let rows_of = |offset: usize| map.buffer_line_to_display_row_range(plan.line_at(offset));
    under.cursor = rows_of(state.cursor()).map(|rows| (rows, state.selected_range().is_empty()));
    let ink = colors.overview_ruler_occurrence;
    under.marks = frame
        .found
        .words
        .iter()
        .chain(&frame.found.selections)
        .filter_map(|range| {
            let row = rows_of(range.start)?.start;
            Some(Mark {
                lane: Lane::Center,
                lines: (row, row),
                color: ink,
            })
        })
        .collect();
    under
}

/// The layer under an editor's text: indent guides, the tints of changed lines and
/// characters, the stripes of the rows the other side has lines on, the lines the inline
/// view shows as taken out, the box around the cursor's line and the overview ruler.
fn under_layer(frame: Frame) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, (), window, cx| {
            let state = frame.editor.read(cx);
            let Some(laid) = Laid::of(state, bounds) else {
                return;
            };
            let under = read_under(&frame, state, &laid);
            // The line Go to Line points at, across the text (Monaco's `rangeHighlight`).
            let pointed = frame
                .goto
                .and_then(|line| state.display_map().buffer_line_to_display_row_range(line));
            if let Some(rows) = pointed {
                let ink = MonacoColors::for_theme(frame.app).range_highlight;
                window.paint_quad(fill(laid.content(rows.start, rows.len()), ink));
            }
            if frame.look.wrap {
                // The room at the right follows the width the text has now.
                let content = unzoom(bounds.right() - laid.text_left);
                let kept = frame.look.kept_for(content);
                if frame.shared.kept.replace(Some(kept)) != Some(kept) {
                    let (editor, look) = (frame.editor.clone(), frame.look);
                    let columns = (frame.side == MODIFIED).then(|| look.columns_for(content));
                    let view = frame.view.clone();
                    window.defer(cx, move |_, cx| {
                        editor.update(cx, |state, cx| {
                            state.set_editor_paddings(look.paddings(Some(kept)));
                            cx.notify();
                        });
                        if let Some(columns) = columns {
                            let _ = view.update(cx, |view, cx| {
                                if view.columns != Some(columns) {
                                    view.columns = Some(columns);
                                    cx.notify();
                                }
                            });
                        }
                    });
                }
            }
            let colors = MonacoColors::for_theme(frame.app);
            let text_x = laid.text_left + laid.scroll.x;
            let area = laid.text_area();
            // Monaco's order: the box around the cursor's line, the selection, the indent
            // guides and what marks the text, the blanks of the selection.
            let selection = if frame.focused {
                colors.selection
            } else {
                colors.inactive_selection
            };
            let blank = shape("\u{b7}".into(), whitespace(frame.dark), window);
            let tab = shape("\u{2192}".into(), whitespace(frame.dark), window);
            window.with_content_mask(Some(ContentMask { bounds: area }), |window| {
                if frame.look.line_box
                    && let Some((rows, true)) = &under.cursor
                {
                    frame_rect(
                        window,
                        laid.content(rows.start, rows.len().max(1)),
                        colors.line_highlight_border,
                        [true; 4],
                    );
                }
                for (bounds, corners) in &under.selection {
                    window.paint_quad(fill(*bounds, selection).corner_radii(*corners));
                }
                for (bounds, color) in &under.quads {
                    if laid.shows(bounds) {
                        window.paint_quad(fill(*bounds, *color));
                    }
                }
                let stripes = diagonal_fill(frame.dark);
                for bounds in &under.fillers {
                    paint_stripes(*bounds, text_x, stripes, window);
                }
                for &(row, taken_out, part) in &under.removed {
                    paint_removed(&frame, &laid, row, (taken_out, part), window, cx);
                }
                for &(place, is_tab) in &under.blanks {
                    let sign = if is_tab { &tab } else { &blank };
                    let _ = sign.paint(place, laid.line_height, TextAlign::Left, None, window, cx);
                }
            });
            if let Edge::Ruler(width) = frame.look.edge {
                paint_ruler(&frame, &laid, &under, width, window);
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// A line the inline view shows as taken out: its tint, its changed characters and its text
/// in the original's colors, on a row above the lines put in.
fn paint_removed(
    frame: &Frame,
    laid: &Laid,
    row: usize,
    (taken_out, part): (usize, usize),
    window: &mut Window,
    cx: &mut App,
) {
    let Some(InlineRow::Removed(line)) = frame.computed.model.inline.get(taken_out) else {
        return;
    };
    let content = laid.content(row, 1);
    if !laid.shows(&content) {
        return;
    }
    let tints = diff_colors(frame.dark);
    window.paint_quad(fill(content, tints.removed_line));
    let colors = MonacoColors::for_theme(frame.app);
    let (shown, at) = expand_tabs(&line.text, TAB_SIZE);
    let tokens = frame
        .grammar
        .clone()
        .map(|grammar| MonacoTokens::for_theme(frame.app, grammar));
    let highlights: Vec<(Range<usize>, HighlightStyle)> = match (&frame.syntax[ORIGINAL], &tokens) {
        (Some(syntax), Some(tokens)) => syntax
            .line(line.number, &line.text, tokens)
            .into_iter()
            .map(|(range, style)| (at[range.start]..at[range.end], style))
            .collect(),
        _ => Vec::new(),
    };
    let style = window.text_style();
    let font_size = style.font_size.to_pixels(window.rem_size());
    let runs = text_runs(shown.len(), &highlights, &style, colors.foreground);
    let shaped = window
        .text_system()
        .shape_line(shown.into(), font_size, &runs, None);
    let text_x = laid.text_left + laid.scroll.x;
    let reach = line.reach;
    // A line taken out is drawn as text of its own, so only its letters are marked: the
    // mark does not go on to the edge as it does in an editor.
    let marks = drawn_marks(&line.marks, reach, line.text.len());
    // The stretch of the line that stands in this row: a long line goes on in the rows
    // Monaco breaks it into, each from the left edge of the text.
    let breaks = frame
        .plan
        .columns
        .map(|columns| monaco_breaks(&line.text, columns, TAB_SIZE))
        .unwrap_or_default();
    let from = part.checked_sub(1).and_then(|at| breaks.get(at)).copied();
    let stretch = from.unwrap_or(0)..breaks.get(part).copied().unwrap_or(line.text.len());
    let x = |byte: usize| shaped.x_for_index(at[byte.min(line.text.len())]);
    let shift = text_x - x(stretch.start);
    for mark in &marks {
        let (from, to) = (mark.start.max(stretch.start), mark.end.min(stretch.end));
        if from >= to {
            continue;
        }
        window.paint_quad(fill(
            Bounds::new(
                point(shift + x(from), content.top()),
                size(x(to) - x(from), content.size.height),
            ),
            tints.removed_text,
        ));
    }
    let shown = Bounds::new(
        point(text_x, content.top()),
        size(x(stretch.end) - x(stretch.start), content.size.height),
    );
    let mask = ContentMask {
        bounds: shown.intersect(&window.content_mask().bounds),
    };
    window.with_content_mask(Some(mask), |window| {
        let _ = shaped.paint(
            point(shift, laid.editor_top(row)),
            laid.line_height,
            TextAlign::Left,
            None,
            window,
            cx,
        );
    });
}

/// An editor's overview ruler: its border, the word the cursor is on, and the cursor.
fn paint_ruler(frame: &Frame, laid: &Laid, under: &Under, width: f32, window: &mut Window) {
    let colors = MonacoColors::for_theme(frame.app);
    let scale = window.scale_factor();
    let width = f32::from(px(width));
    let input = laid.input;
    let map = RulerMap {
        height: f32::from(input.size.height),
        line_height: f32::from(laid.line_height),
        padding_top: f32::from(px(frame.look.padding)),
        padding_bottom: f32::from(px(frame.look.padding)),
        line_count: laid.rows,
    };
    let ruler_x = input.right() - layout_px(width);
    let border = layout_px(1. / scale);
    // Monaco strokes a one-pixel line along the canvas edge: half of it shows.
    let mut border_color = colors.overview_ruler_border;
    border_color.a *= 0.5;
    window.paint_quad(fill(
        Bounds::new(point(ruler_x, input.top()), size(border, input.size.height)),
        border_color,
    ));
    window.paint_quad(fill(
        Bounds::new(point(ruler_x, input.top()), size(layout_px(width), border)),
        border_color,
    ));
    let lane = |lane: Lane, (from, to): (f32, f32)| {
        let (x, lane_width) = lane_extent(lane, width, scale);
        Bounds::new(
            point(ruler_x + layout_px(x), input.top() + layout_px(from)),
            size(layout_px(lane_width), layout_px(to - from)),
        )
    };
    for (mark_lane, extent, color) in merge_marks(&under.marks, &map) {
        window.paint_quad(fill(lane(mark_lane, extent), color));
    }
    if let Some((rows, _)) = &under.cursor {
        window.paint_quad(fill(
            lane(Lane::Full, map.cursor_extent(rows.start)),
            colors.overview_ruler_cursor,
        ));
    }
}

/// What the layer over an editor draws.
#[derive(Default)]
struct Over {
    /// The row of a changed line, and whether the line was put in.
    signs: Vec<(usize, bool)>,
    /// The row of a line and the number it has in the original (the inline view).
    numbers: Vec<(usize, usize)>,
    cursor: Option<(Range<usize>, bool)>,
}

/// The bars of the folded stretches in view: the fold, how many lines it hides, the row it
/// is on, and what takes the pointer there.
type Bars = Vec<(usize, usize, Bounds<Pixels>, Hitbox)>;

/// What the layer over an editor takes the pointer with: the editor's own box, which only
/// says whether the pointer is over it, the bars of folded stretches and the sliders.
struct Held {
    pane: Hitbox,
    bars: Bars,
    grips: Vec<Grip>,
}

/// A slider that scrolls an editor when it is pressed or dragged.
#[derive(Clone)]
struct Grip {
    kind: GripKind,
    /// What the slider moves on.
    bar: Bounds<Pixels>,
    slider: Thumb,
    hitbox: Hitbox,
    editor: Entity<EditorState>,
    shared: Rc<PaneShared>,
}

impl Grip {
    fn rect(&self) -> Bounds<Pixels> {
        let (at, long) = (px(self.slider.position), px(self.slider.size));
        if self.kind == GripKind::Horizontal {
            Bounds::new(
                point(self.bar.left() + at, self.bar.top()),
                size(long, self.bar.size.height),
            )
        } else {
            Bounds::new(
                point(self.bar.left(), self.bar.top() + at),
                size(self.bar.size.width, long),
            )
        }
    }

    /// At rest, under the pointer, or dragged: the place of its color.
    fn state(&self, window: &Window) -> usize {
        let dragged = self
            .shared
            .drag
            .borrow()
            .is_some_and(|drag| drag.grip == self.kind);
        if dragged {
            2
        } else if self.hitbox.is_hovered(window) && self.rect().contains(&window.mouse_position()) {
            1
        } else {
            0
        }
    }

    /// A place along the bar, and across it.
    fn along(&self, place: Point<Pixels>) -> (Pixels, Pixels) {
        if self.kind == GripKind::Horizontal {
            (place.x, place.y)
        } else {
            (place.y, place.x)
        }
    }

    fn scroll_to(&self, scrolled: f32, cx: &mut App) {
        let horizontal = self.kind == GripKind::Horizontal;
        self.editor.update(cx, |state, cx| {
            let mut offset = state.scroll_offset();
            if horizontal {
                offset.x = -px(scrolled);
            } else {
                offset.y = -px(scrolled);
            }
            state.set_scroll_offset(offset, cx);
        });
    }

    /// A press on the slider takes it; one beside it brings its middle there first. It
    /// follows the pointer until the button is let go, wherever the pointer is then.
    fn listen(self, window: &mut Window) {
        let grip = self.clone();
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble
                || event.button != MouseButton::Left
                || !grip.hitbox.is_hovered(window)
            {
                return;
            }
            cx.stop_propagation();
            let mut slider = grip.slider;
            if !grip.rect().contains(&event.position) {
                let offset = grip.along(event.position).0 - grip.along(grip.bar.origin).0;
                let scrolled = slider.scrolled_for_middle(unzoom(offset));
                grip.scroll_to(scrolled, cx);
                slider = slider.moved_to(scrolled);
            }
            *grip.shared.drag.borrow_mut() = Some(Drag {
                grip: grip.kind,
                pointer: event.position,
                slider,
            });
            grip.shared
                .reveal
                .borrow_mut()
                .dragging(true, Instant::now());
            window.refresh();
        });
        let grip = self.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
            if phase != DispatchPhase::Capture {
                return;
            }
            let Some(drag) = *grip.shared.drag.borrow() else {
                return;
            };
            if drag.grip != grip.kind {
                return;
            }
            let (to, from) = (grip.along(event.position), grip.along(drag.pointer));
            // Windows lets a slider go back when the pointer strays far off its bar.
            let strayed = cfg!(target_os = "windows") && unzoom((to.1 - from.1).abs()) > DRAG_RESET;
            let delta = if strayed { 0. } else { unzoom(to.0 - from.0) };
            grip.scroll_to(drag.slider.scrolled_for_drag(delta), cx);
        });
        let grip = self;
        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, _| {
            if phase != DispatchPhase::Capture || event.button != MouseButton::Left {
                return;
            }
            let mut drag = grip.shared.drag.borrow_mut();
            if drag.is_some_and(|drag| drag.grip == grip.kind) {
                *drag = None;
                grip.shared
                    .reveal
                    .borrow_mut()
                    .dragging(false, Instant::now());
                window.refresh();
            }
        });
    }
}

/// The scrollbars an editor needs now (`ScrollableElement`): the one at its right edge, as
/// high as the editor, and the one under its text, which leaves the first its corner.
fn scrollbars(frame: &Frame, laid: &Laid) -> Vec<(GripKind, Bounds<Pixels>, Thumb)> {
    let Some((content, viewport)) = frame.shared.range.get() else {
        return Vec::new();
    };
    let look = frame.look;
    let (edge, input) = (look.edge.width(), laid.input);
    let mut bars = Vec::new();
    let visible = unzoom(input.size.height);
    let further = unzoom(content.height - viewport.height).max(0.);
    let down = slider(visible, 0., visible + further, unzoom(-laid.scroll.y));
    if down.needed {
        bars.push((
            GripKind::Vertical,
            Bounds::new(
                point(input.right() - px(edge), input.top()),
                size(px(edge), input.size.height),
            ),
            down,
        ));
    }
    if !look.wrap {
        let visible = unzoom(input.right() - laid.text_left);
        let further = unzoom(content.width - viewport.width).max(0.);
        let sideways = slider(visible, edge, visible + further, unzoom(-laid.scroll.x));
        if sideways.needed {
            bars.push((
                GripKind::Horizontal,
                Bounds::new(
                    point(laid.text_left, input.bottom() - px(look.hbar)),
                    size(px((visible - edge).max(0.)), px(look.hbar)),
                ),
                sideways,
            ));
        }
    }
    bars
}

/// The layer over an editor: the marks of lines taken out and put in, the original's numbers
/// in the inline view, the bars of folded stretches, and the gutter's part of the box around
/// the cursor's line (the gutter is painted over whatever lies under it).
fn over_layer(frame: Frame) -> impl IntoElement {
    let prepaint = frame.clone();
    canvas(
        move |bounds, window, cx| {
            let pane = window.insert_hitbox(bounds, HitboxBehavior::Normal);
            let state = prepaint.editor.read(cx);
            let Some(laid) = Laid::of(state, bounds) else {
                return Held {
                    pane,
                    bars: Bars::new(),
                    grips: Vec::new(),
                };
            };
            let mut bars = Vec::new();
            walk(state, &laid, &prepaint.plan, |item| {
                if let Item::Gaps { row, gaps } = item {
                    for (at, gap) in gaps.iter().enumerate() {
                        if let Gap::Hidden { fold, count } = *gap {
                            bars.push((fold, count, laid.whole(row + at, 1)));
                        }
                    }
                }
            });
            let bars = bars
                .into_iter()
                .filter(|(_, _, bounds)| laid.shows(bounds))
                .map(|(fold, count, bounds)| {
                    let hitbox = window
                        .insert_hitbox(bounds.intersect(&laid.input), HitboxBehavior::BlockMouse);
                    (fold, count, bounds, hitbox)
                })
                .collect();
            // The sliders take the pointer only while they show.
            let shown = prepaint.shared.reveal.borrow().shown();
            let grips = scrollbars(&prepaint, &laid)
                .into_iter()
                .map(|(kind, bar, slider)| Grip {
                    kind,
                    bar,
                    slider,
                    hitbox: window.insert_hitbox(
                        if shown { bar } else { Bounds::default() },
                        HitboxBehavior::BlockMouse,
                    ),
                    editor: prepaint.editor.clone(),
                    shared: prepaint.shared.clone(),
                })
                .collect();
            Held { pane, bars, grips }
        },
        move |bounds, held, window, cx| paint_over(&frame, bounds, held, window, cx),
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

fn paint_over(
    frame: &Frame,
    bounds: Bounds<Pixels>,
    held: Held,
    window: &mut Window,
    cx: &mut App,
) {
    let Held { pane, bars, grips } = held;
    // The sliders come when the pointer does.
    let shared = frame.shared.clone();
    window.on_mouse_event(move |_: &MouseMoveEvent, phase, window, _| {
        if phase == DispatchPhase::Bubble
            && shared
                .reveal
                .borrow_mut()
                .pointer(pane.is_hovered(window), Instant::now())
        {
            window.refresh();
        }
    });
    let state = frame.editor.read(cx);
    let Some(laid) = Laid::of(state, bounds) else {
        return;
    };
    // The message of a read-only text goes when the pointer leaves the lines around it: three
    // before the cursor's, and three after the one the pointer first moved on.
    if let Some((cursor, reach)) = frame.said.clone()
        && let Some(at) = position(state, cursor)
    {
        let (view, area, line_height) = (frame.view.clone(), laid.text_area(), laid.line_height);
        let row = at.y + px(ROW_SHIFT);
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
            if phase != DispatchPhase::Bubble || !area.contains(&event.position) {
                return;
            }
            let line = ((event.position.y - row) / line_height).floor() as i32;
            match reach.get() {
                None => reach.set(Some(((-3).min(line + 3), (-3).max(line + 3)))),
                Some((first, end)) if line < first || line >= end => {
                    let _ = view.update(cx, |this, cx| this.close_message(cx));
                }
                Some(_) => {}
            }
        });
    }
    let mut over = Over::default();
    let model = &frame.computed.model;
    walk(state, &laid, &frame.plan, |item| match item {
        Item::Gaps { row, gaps } => {
            for (at, gap) in gaps.iter().enumerate() {
                if let Gap::Removed {
                    row: taken_out,
                    part,
                } = *gap
                    && let Some(InlineRow::Removed(line)) = model.inline.get(taken_out)
                {
                    // Each row a long line goes on in has the mark; the first its number.
                    over.signs.push((row + at, false));
                    if part == 0 {
                        over.numbers.push((row + at, line.number));
                    }
                }
            }
        }
        Item::Line { line, rows, .. } => {
            // Each row a long line is wrapped into has the mark.
            for row in rows.clone() {
                match line.change {
                    Change::Same => {}
                    Change::Removed => over.signs.push((row, false)),
                    Change::Added => over.signs.push((row, true)),
                }
            }
            if let Some(other) = line.other {
                over.numbers.push((rows.start, other));
            }
        }
    });
    let map = state.display_map();
    over.cursor = map
        .buffer_line_to_display_row_range(frame.plan.line_at(state.cursor()))
        .map(|rows| (rows, state.selected_range().is_empty()));
    let colors = MonacoColors::for_theme(frame.app);
    let mut carets = Vec::new();
    if frame.focused {
        let content_left = laid.text_left + laid.scroll.x;
        for (selection, reversed) in state.selections() {
            let offset = if reversed {
                selection.start
            } else {
                selection.end
            };
            if let Some(at) = position(state, offset) {
                // Monaco moves a cursor of two pixels one to the left, between the letters,
                // except at the start of a line.
                let nudge = if at.x - content_left >= px(1.) {
                    px(1.)
                } else {
                    px(0.)
                };
                carets.push(Bounds::new(
                    point(at.x - nudge, at.y + px(ROW_SHIFT)),
                    size(px(CARET), laid.line_height),
                ));
            }
        }
    }
    let look = frame.look;
    let glyphs = if frame.side == ORIGINAL {
        look.glyphs.0
    } else {
        look.glyphs.1
    };
    let gutter = laid.text_left - laid.input.left();
    let middle = (look.line_height / 2.).floor();
    window.with_content_mask(Some(ContentMask { bounds: laid.input }), |window| {
        // The mark of a line taken out (a bar) or put in (a cross), in its column.
        let ink = alpha(colors.foreground, 0.52);
        let sign_x = laid.text_left - px(MARK);
        for &(row, added) in &over.signs {
            let top = laid.top(row);
            window.paint_quad(fill(
                Bounds::new(
                    point(sign_x + px(2.), top + px(middle)),
                    size(px(7.), px(1.)),
                ),
                ink,
            ));
            if added {
                window.paint_quad(fill(
                    Bounds::new(
                        point(sign_x + px(5.), top + px(middle - 3.)),
                        size(px(1.), px(7.)),
                    ),
                    ink,
                ));
            }
        }
        // The original's numbers stand in a column of their own before the changed text's.
        let numbers_right = laid.input.left() + px(glyphs + look.numbers);
        for &(row, number) in &over.numbers {
            let shaped = shape(number.to_string(), colors.line_number, window);
            let _ = shaped.paint(
                point(numbers_right - shaped.width, laid.editor_top(row)),
                laid.line_height,
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }
        if look.line_box
            && let Some((rows, selection_empty)) = &over.cursor
        {
            let mut margin = laid.whole(rows.start, rows.len().max(1));
            margin.size.width = gutter;
            // Without the text's part of the box, the gutter's closes on the right.
            frame_rect(
                window,
                margin,
                colors.line_highlight_border,
                [true, !selection_empty, true, true],
            );
        }
        window.with_content_mask(
            Some(ContentMask {
                bounds: laid.text_area(),
            }),
            |window| {
                for caret in &carets {
                    window.paint_quad(fill(*caret, colors.cursor));
                }
            },
        );
        for (_, count, bounds, hitbox) in &bars {
            paint_bar(frame, &laid, *count, *bounds, hitbox, window, cx);
        }
        // A text scrolled down lies under a shadow along the top edge.
        if laid.scroll.y < px(0.) {
            let ink = sash_shadow(frame.dark);
            for (row, depth) in TOP_SHADOW.iter().enumerate() {
                window.paint_quad(fill(
                    Bounds::new(
                        point(laid.input.left(), laid.input.top() + px(1.) * row as f32),
                        size(laid.input.size.width, px(1.)),
                    ),
                    alpha(ink, ink.a * depth),
                ));
            }
        }
        let now = Instant::now();
        let (opacity, moving) = {
            let mut reveal = frame.shared.reveal.borrow_mut();
            // The sliders show while the text moves, and when it grows or shrinks: at
            // first too, as Monaco's do when an editor is laid out.
            let drawn = (laid.scroll, frame.shared.range.get());
            let before = frame.shared.drawn_at.replace(Some(drawn));
            if before != Some(drawn) {
                reveal.scrolled(now);
            }
            // The other editor scrolls with this one.
            let told = frame.shared.told.replace(false);
            if !told && before.is_some_and(|(was, _)| was != laid.scroll) {
                let (view, side, offset) = (frame.view.clone(), frame.side, laid.scroll);
                window.defer(cx, move |_, cx| {
                    let _ = view.update(cx, |view, cx| view.scrolled_to(side, offset, cx));
                });
            }
            reveal.step(now)
        };
        if moving {
            window.request_animation_frame();
        }
        let tones = scrollbar_slider(frame.dark);
        for grip in &grips {
            let tone = tones[grip.state(window)];
            window.paint_quad(fill(grip.rect(), alpha(tone, tone.a * opacity)));
        }
    });
    for grip in grips {
        grip.listen(window);
    }
    for (fold, _, _, hitbox) in bars {
        let view = frame.view.clone();
        let icon = Bounds::new(
            hitbox.bounds.origin,
            size(gutter, hitbox.bounds.size.height),
        );
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble
                || event.button != MouseButton::Left
                || !hitbox.is_hovered(window)
            {
                return;
            }
            cx.stop_propagation();
            // A click on the arrows shows the lines, as two clicks on the rest of the bar do.
            if icon.contains(&event.position) || event.click_count >= 2 {
                let _ = view.update(cx, |view, cx| view.unfold(fold, cx));
            }
        });
    }
}

/// The bar of a folded stretch: arrows in the gutter, which show the lines, and how many
/// lines there are.
fn paint_bar(
    frame: &Frame,
    laid: &Laid,
    count: usize,
    bounds: Bounds<Pixels>,
    hitbox: &Hitbox,
    window: &mut Window,
    cx: &mut App,
) {
    let (ink, shadow) = hidden_lines(frame.dark);
    window.paint_quad(fill(bounds, MonacoColors::for_theme(frame.app).background));
    for (row, depth) in BAR_SHADOW.iter().enumerate() {
        let line = |top: Pixels| {
            fill(
                Bounds::new(point(bounds.left(), top), size(bounds.size.width, px(1.))),
                alpha(shadow, shadow.a * depth),
            )
        };
        let offset = px(1.) * row as f32;
        window.paint_quad(line(bounds.top() + offset));
        window.paint_quad(line(bounds.bottom() - offset - px(1.)));
    }
    let colors = (ink, ink);
    let gutter = laid.text_left - laid.input.left();
    let icon = Bounds::new(bounds.origin, size(gutter, bounds.size.height));
    let over_icon = hitbox.is_hovered(window) && icon.contains(&window.mouse_position());
    if over_icon {
        window.set_cursor_style(CursorStyle::PointingHand, hitbox);
    }
    let ink = if over_icon {
        MonacoColors::for_theme(frame.app).active_link
    } else {
        colors.1
    };
    // Two arrowheads, one up and one down (the `unfold` codicon).
    let center = point(
        bounds.left() + gutter / 2.,
        bounds.top() + bounds.size.height / 2.,
    );
    for direction in [-1., 1.] {
        let mut builder = PathBuilder::stroke(px(1.));
        let tip = center.y + px(5.5 * direction);
        let base = center.y + px(2.5 * direction);
        builder.move_to(point(center.x - px(3.), base));
        builder.line_to(point(center.x, tip));
        builder.line_to(point(center.x + px(3.), base));
        if let Ok(path) = builder.build() {
            window.paint_path(path, ink);
        }
    }
    let label = format!("{count} hidden lines");
    // Monaco writes its own widgets in the desktop's font.
    let run = TextRun {
        len: label.len(),
        font: muxus_ui::gpui_kit::font(fonts::system_ui()),
        color: colors.1,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let shaped = window
        .text_system()
        .shape_line(label.into(), px(13.), &[run], None);
    let _ = shaped.paint(
        point(laid.text_left, bounds.top()),
        bounds.size.height,
        TextAlign::Left,
        None,
        window,
        cx,
    );
}

/// The rows that are marked on the overview ruler: an editor's changed lines, or the lines
/// the inline view shows as taken out, as stretches of rows.
fn marked_rows(frame: &Frame, taken_out: bool, cx: &App) -> Vec<Range<usize>> {
    let map = frame.editor.read(cx).display_map();
    let mut found: Vec<Range<usize>> = Vec::new();
    let mut mark = |rows: Range<usize>| match found.last_mut() {
        Some(last) if last.end == rows.start => last.end = rows.end,
        _ => found.push(rows),
    };
    for (index, line) in frame.plan.lines.iter().enumerate() {
        let Some(rows) = map.buffer_line_to_display_row_range(index) else {
            continue;
        };
        if taken_out {
            let first = rows.start.saturating_sub(line.above.len());
            for (at, gap) in line.above.iter().enumerate() {
                if matches!(gap, Gap::Removed { .. }) {
                    mark(first + at..first + at + 1);
                }
            }
        } else if line.change != Change::Same {
            mark(rows);
        }
    }
    found
}

/// The overview ruler beside both texts (`OverviewRulerFeature`): the lines taken out are
/// marked in its left half, the lines put in in its right one, and over them lies a slider
/// as high as the share of the changed text that shows. It scrolls as a scrollbar does.
fn overview_layer(original: Option<Frame>, modified: Frame) -> impl IntoElement {
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::BlockMouse),
        move |bounds, hitbox, window, cx| {
            let look = modified.look;
            let scale = window.scale_factor();
            let height = unzoom(bounds.size.height);
            let half = bounds.size.width / 2.;
            let (taken_out, put_in) = overview_marks(modified.dark);
            // How high a side's text is with its paddings: never less than the ruler.
            let outer = |frame: &Frame, cx: &App| {
                let rows = frame.editor.read(cx).display_map().display_row_count();
                (2. * look.padding + rows as f32 * look.line_height).max(height)
            };
            let sides = [
                match &original {
                    Some(original) => (marked_rows(original, false, cx), outer(original, cx)),
                    None => (marked_rows(&modified, true, cx), outer(&modified, cx)),
                },
                (marked_rows(&modified, false, cx), outer(&modified, cx)),
            ];
            for (side, (rows, outer)) in sides.iter().enumerate() {
                for rows in rows {
                    let (from, to) = overview_zone(
                        look.padding + rows.start as f32 * look.line_height,
                        rows.len() as f32 * look.line_height,
                        height,
                        *outer,
                        scale,
                    );
                    window.paint_quad(fill(
                        Bounds::new(
                            point(
                                bounds.left() + half * side as f32,
                                bounds.top() + layout_px(from),
                            ),
                            size(half, layout_px(to - from)),
                        ),
                        if side == ORIGINAL { taken_out } else { put_in },
                    ));
                }
            }
            let state = modified.editor.read(cx);
            let scrolled = unzoom(-state.scroll_offset().y);
            let line = state.line_height().unwrap_or(px(look.line_height));
            let grip = Grip {
                kind: GripKind::Overview,
                bar: bounds,
                slider: slider(height, 0., sides[MODIFIED].1, scrolled),
                hitbox: hitbox.clone(),
                editor: modified.editor.clone(),
                shared: modified.shared.clone(),
            };
            let tone = scrollbar_slider(modified.dark)[grip.state(window)];
            window.paint_quad(fill(grip.rect(), tone));
            grip.listen(window);
            // The wheel scrolls the texts from here too.
            let editor = modified.editor.clone();
            window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble || !hitbox.is_hovered(window) {
                    return;
                }
                cx.stop_propagation();
                let delta = event.delta.pixel_delta(line);
                editor.update(cx, |state, cx| {
                    let mut offset = state.scroll_offset();
                    offset.y += delta.y;
                    state.set_scroll_offset(offset, cx);
                });
            });
        },
    )
    .size_full()
}

impl Render for DiffEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let dark = theme.mode.is_dark();
        let colors = MonacoColors::for_theme(theme.app);
        let frame = div()
            .relative()
            .flex()
            .size_full()
            .min_h_0()
            .bg(colors.background)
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
        let width = measured.map(|bounds| unzoom(bounds.size.width));
        let inline = effective_mode(self.mode, width) == DiffMode::Inline;
        self.inline = inline;
        // The message of a read-only text goes when the text loses the keyboard.
        let keyed = self.focused(window, cx);
        if self
            .read_only_message()
            .is_some_and(|side| keyed != Some(side))
        {
            self.close_message(cx);
        }
        self.fill(inline, window, cx);
        self.style(window, cx);
        self.look_up(window, cx);
        let Some(panes) = &self.panes else {
            return frame;
        };
        let look = self.look;
        let view = cx.entity().downgrade();
        let focused = self.focused(window, cx);
        let layer_of = |side: usize| {
            let pane = &panes[side];
            Frame {
                view: view.clone(),
                editor: pane.editor.clone(),
                side,
                look,
                plan: pane.shared.plan.borrow().clone(),
                computed: computed.clone(),
                syntax: self.syntax.clone(),
                grammar: self.grammar.clone(),
                off_side: self.off_side,
                dark,
                app: theme.app,
                found: pane.found.clone(),
                links: pane.links.clone(),
                shared: pane.shared.clone(),
                focused: focused == Some(side),
                goto: self.goto_line_shown(side),
                said: self
                    .message
                    .as_ref()
                    .filter(|said| said.side == side)
                    .map(|said| (said.cursor, said.reach.clone())),
            }
        };
        let find_side = self.find.as_ref().map(|find| find.side);
        let find_bar = Cell::new(
            self.find
                .as_ref()
                .map(|find| self.find_bar(find, &colors, dark, cx)),
        );
        let pane = |side: usize| {
            let pane = &panes[side];
            let layer = layer_of(side);
            let numbers = Numbers {
                shared: pane.shared.clone(),
                colors,
                font_size: px(look.font_size),
            };
            let bar = (find_side == Some(side)).then(|| find_bar.take()).flatten();
            div()
                .relative()
                .flex_1()
                .min_w_0()
                .h_full()
                .overflow_hidden()
                .font_family(fonts::MONO)
                .text_size(px(look.font_size))
                .line_height(px(look.line_height))
                .text_color(colors.foreground)
                .child(under_layer(layer.clone()))
                .child(Editor::new(&pane.editor).with_line_number_renderer(numbers))
                .child(over_layer(layer))
                .children(bar)
                .children(self.goto_line_box(side, &colors))
                .children(self.message_box(side, &colors, cx))
        };
        let frame = frame
            .on_key_down(cx.listener(Self::on_key_down))
            .capture_action(cx.listener(Self::on_copy))
            .capture_action(cx.listener(Self::on_select_all))
            .capture_action(cx.listener(Self::on_search))
            .capture_action(cx.listener(Self::on_escape))
            .capture_action(cx.listener(|this, _: &Enter, window, cx| this.on_edit(window, cx)))
            .capture_action(cx.listener(|this, _: &Backspace, window, cx| this.on_edit(window, cx)))
            .capture_action(cx.listener(|this, _: &Delete, window, cx| this.on_edit(window, cx)))
            .capture_action(cx.listener(|this, _: &Cut, window, cx| this.on_edit(window, cx)))
            .capture_action(cx.listener(|this, _: &Paste, window, cx| this.on_edit(window, cx)));
        // One overview ruler stands beside both texts.
        let overview = |original: Option<Frame>| {
            (look.overview > 0.).then(|| {
                div()
                    .flex_none()
                    .h_full()
                    .w(px(look.overview))
                    .debug_selector(|| "diff-overview".into())
                    .child(overview_layer(original, layer_of(MODIFIED)))
            })
        };
        if inline {
            return frame.child(pane(MODIFIED)).children(overview(None));
        }
        // The changed text's side lies over the original's and casts a shadow on its edge.
        let ink = sash_shadow(dark);
        let shadow = canvas(
            |_, _, _| {},
            move |bounds: Bounds<Pixels>, (), window, _| {
                let ends = SASH_SHADOW_ENDS.len();
                let end = px(1.) * ends as f32;
                for (column, depth) in SASH_SHADOW.iter().enumerate() {
                    let x = bounds.right() - px(1.) * (column + 1) as f32;
                    let mut paint = |top: Pixels, height: Pixels, depth: f32| {
                        window.paint_quad(fill(
                            Bounds::new(point(x, top), size(px(1.), height)),
                            alpha(ink, depth),
                        ));
                    };
                    paint(
                        bounds.top() + end,
                        (bounds.size.height - end * 2.).max(px(0.)),
                        *depth,
                    );
                    for (row, share) in SASH_SHADOW_ENDS.iter().enumerate() {
                        let offset = px(1.) * row as f32;
                        paint(bounds.top() + offset, px(1.), depth * share);
                        paint(bounds.bottom() - offset - px(1.), px(1.), depth * share);
                    }
                }
            },
        )
        .absolute()
        .top_0()
        .right_0()
        .h_full()
        .w(px(SASH_SHADOW.len() as f32));
        frame
            .child(pane(ORIGINAL).child(shadow))
            .child(pane(MODIFIED))
            .children(overview(Some(layer_of(ORIGINAL))))
    }
}
