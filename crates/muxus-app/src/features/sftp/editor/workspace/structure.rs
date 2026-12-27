//! What the editor knows of a file's structure, drawn over its text: Monaco's sticky scroll
//! (`contrib/stickyScroll`), from the outline a language server gives or from what folds.

use std::hash::{Hash, Hasher};

use muxus_ui::gpui_kit::{BoxShadow, HighlightStyle, StyledText, canvas, point};
use muxus_ui::syntax::MonacoTokens;

use super::super::outline::Symbol;
use super::super::palette::WidgetColors;
use super::super::sticky::{self, StickyElement, StickyState};
use super::*;

/// What sticky scroll shows besides the lines themselves.
#[derive(Default)]
pub(super) struct StickyUi {
    /// The sticky line the pointer is on while Shift is held: the last line of its block
    /// is shown in its place.
    show_end_for: Option<usize>,
}

/// The blocks sticky scroll goes by, and what they were built from.
pub(super) type StickyModel = (u64, Rc<StickyElement>);

/// One line that sticks, as it is drawn.
struct StickyLine {
    /// The line of the text shown in this place, from one.
    line: usize,
    /// The line that opens the block: what a click on the chevron folds.
    block: usize,
    /// The line after the block: where Shift and a click go.
    end: usize,
    top: f32,
    last: bool,
}

/// A line's text with its tabs as spaces, and where each of its bytes went.
fn expand_tabs(line: &str, tab_size: usize) -> (String, Vec<usize>) {
    let tab_size = tab_size.max(1);
    let mut text = String::with_capacity(line.len());
    let mut places = Vec::with_capacity(line.len() + 1);
    let mut column = 0;
    for c in line.chars() {
        for _ in 0..c.len_utf8() {
            places.push(text.len());
        }
        if c == '\t' {
            let width = tab_size - column % tab_size;
            text.extend(std::iter::repeat_n(' ', width));
            column += width;
        } else {
            text.push(c);
            column += 1;
        }
    }
    places.push(text.len());
    (text, places)
}

/// Color runs laid over each other, the later over the earlier, as runs that follow one
/// another without a gap between two of one color.
fn merge_runs(
    len: usize,
    layers: &[Vec<(Range<usize>, HighlightStyle)>],
) -> Vec<(Range<usize>, HighlightStyle)> {
    let mut styles: Vec<HighlightStyle> = Vec::new();
    let mut at: Vec<Option<usize>> = vec![None; len];
    for layer in layers {
        for (range, style) in layer {
            if *style == HighlightStyle::default() {
                continue;
            }
            styles.push(*style);
            for slot in at
                .iter_mut()
                .take(range.end.min(len))
                .skip(range.start.min(len))
            {
                *slot = Some(styles.len() - 1);
            }
        }
    }
    let mut runs: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    for (byte, style) in at.iter().enumerate() {
        let Some(style) = style.map(|index| styles[index]) else {
            continue;
        };
        match runs.last_mut() {
            Some((range, last)) if range.end == byte && *last == style => range.end = byte + 1,
            _ => runs.push((byte..byte + 1, style)),
        }
    }
    runs
}

/// The layer sticky scroll is drawn in. What sticks is worked out once the editor is laid
/// out: the editor moves its view then (to the cursor, or where it was told to scroll), and
/// the lines that stick go by where the view is.
pub(super) fn sticky_layer(
    workspace: Entity<RemoteEditorWorkspace>,
    frame: EditorFrame,
    app: &'static muxus_ui::theme::AppTheme,
) -> impl IntoElement {
    canvas(
        move |bounds, window, cx| {
            let mut widget =
                workspace.update(cx, |this, cx| this.render_sticky(frame, app, window, cx))?;
            widget.prepaint_as_root(bounds.origin, bounds.size.into(), window, cx);
            Some(widget)
        },
        |_, widget, window, cx| {
            if let Some(mut widget) = widget {
                widget.paint(window, cx);
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

impl RemoteEditorWorkspace {
    /// The blocks of `document`: its outline's when it has one, else what folds in it
    /// (Monaco asks the outline first, then the folding ranges).
    fn sticky_model(&self, document: &Document, cx: &App) -> Rc<StickyElement> {
        let state = document.editor.read(cx);
        let outline = document
            .outline
            .as_ref()
            .filter(|outline| !outline.is_empty());
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        match outline {
            Some(outline) => (Rc::as_ptr(outline) as usize).hash(&mut hasher),
            None => {
                for fold in state.fold_candidates() {
                    (fold.start_line, fold.end_line).hash(&mut hasher);
                }
            }
        }
        let key = hasher.finish();
        if let Some((built_for, model)) = document.sticky_model.borrow().as_ref()
            && *built_for == key
        {
            return model.clone();
        }
        let model = Rc::new(match outline {
            Some(outline) => sticky::model_from_outline(outline),
            None => {
                // The editor hides the lines between a fold's two ends.
                let folds: Vec<(usize, usize)> = state
                    .fold_candidates()
                    .iter()
                    .filter(|fold| fold.end_line > fold.start_line + 1)
                    .map(|fold| (fold.start_line, fold.end_line - 1))
                    .collect();
                sticky::model_from_folds(&folds)
            }
        });
        *document.sticky_model.borrow_mut() = Some((key, model.clone()));
        model
    }

    /// The lines that stick now, with the height of a line.
    fn sticky_state(&self, document: &Document, cx: &App) -> Option<(StickyState, f32)> {
        let state = document.editor.read(cx);
        let line_height = f32::from(state.line_height()?);
        let height = f32::from(document.text_box.get().size.height);
        let max = sticky::max_lines(height, line_height);
        if max == 0 {
            return None;
        }
        let scroll_top = -f32::from(state.scroll_offset().y);
        let map = state.display_map();
        let rows = map.display_row_count();
        if rows == 0 {
            return None;
        }
        let row_at = |y: f32| {
            (((y - EDITOR_PADDING_TOP) / line_height).floor().max(0.) as usize).min(rows - 1)
        };
        let visible = (
            map.display_row_to_buffer_line(row_at(scroll_top)) + 1,
            map.display_row_to_buffer_line(row_at(scroll_top + height)) + 1,
        );
        let model = self.sticky_model(document, cx);
        let mut found = sticky::candidates(&model, visible, line_height, state.text().lines_len());
        // A line a fold hides does not stick.
        found.retain(|candidate| !map.is_buffer_line_hidden(candidate.start - 1));
        // A line inside a fold is where the line that folds it is, as in Monaco's view.
        let rows_of = |line: usize| {
            (0..line)
                .rev()
                .find_map(|line| map.buffer_line_to_display_row_range(line))
                .unwrap_or(0..1)
        };
        let top_of = |line: usize| {
            EDITOR_PADDING_TOP + rows_of(line).start as f32 * line_height - scroll_top
        };
        let bottom_of =
            |line: usize| EDITOR_PADDING_TOP + rows_of(line).end as f32 * line_height - scroll_top;
        let sticking = sticky::sticky_state(&found, max, top_of, bottom_of);
        (!sticking.lines.is_empty()).then_some((sticking, line_height))
    }

    /// The lines of the file in front that stick to the top of its editor, from one.
    pub fn sticky_lines(&self, cx: &App) -> Vec<usize> {
        self.front_document()
            .and_then(|document| self.sticky_state(document, cx))
            .map(|(state, _)| state.lines)
            .unwrap_or_default()
    }

    /// The outline of the file in front as its language server gave it: each symbol's name
    /// with how deep it is.
    pub fn outline(&self) -> Vec<(usize, String)> {
        fn walk(symbols: &[Symbol], depth: usize, rows: &mut Vec<(usize, String)>) {
            for symbol in symbols {
                rows.push((depth, symbol.name.clone()));
                walk(&symbol.children, depth + 1, rows);
            }
        }
        let mut rows = Vec::new();
        if let Some(outline) = self
            .front_document()
            .and_then(|document| document.outline.as_ref())
        {
            walk(outline, 0, &mut rows);
        }
        rows
    }

    /// A click on a sticky line (`_revealPosition`): the cursor goes to the line, which is
    /// shown below as many lines as can stick (Monaco keeps that many around the cursor
    /// while sticky scroll is on). With Shift it goes to the end of the line's block, into
    /// the middle of the view when that is out of sight.
    pub fn sticky_reveal(
        &mut self,
        line: usize,
        column: usize,
        to_end: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(document) = self.front_document() else {
            return;
        };
        let editor = document.editor.clone();
        let height = f32::from(document.text_box.get().size.height);
        self.hover_dismiss(cx);
        self.sticky_ui.show_end_for = None;
        editor.update(cx, |state, cx| {
            let line_height = f32::from(state.line_height().unwrap_or(px(18.)));
            let scroll = state.scroll_offset();
            let scroll_top = -f32::from(scroll.y);
            let row = state.display_map().buffer_line_to_display_row(line - 1);
            let top = EDITOR_PADDING_TOP + row as f32 * line_height;
            let target = if to_end {
                // `revealLineInCenterIfOutsideViewport`.
                let inside = top >= scroll_top && top + line_height <= scroll_top + height;
                (!inside).then(|| top - (height - line_height) / 2.)
            } else {
                // `revealPosition`: the line, with the lines that may stick above it and one
                // fewer below, scrolled into view by the shortest way.
                let context = (height / line_height / 2.).min(sticky::MAX_LINE_COUNT as f32);
                let start = top - context * line_height;
                let end = top + line_height + (context - 1.).max(0.) * line_height + line_height;
                if start < scroll_top {
                    Some(start)
                } else if end > scroll_top + height {
                    Some(end - height)
                } else {
                    None
                }
            };
            state.set_cursor_position(Position::new((line - 1) as u32, column as u32), window, cx);
            if let Some(target) = target {
                state.set_scroll_offset(point(scroll.x, px(-target.max(0.))), cx);
            }
            state.focus(window, cx);
        });
        cx.notify();
    }

    /// A click on a sticky line's chevron (`_toggleFoldingRegionForLine`): its block folds
    /// or unfolds, and the view is put so that the line stands where it stuck.
    fn sticky_toggle_fold(&mut self, line: usize, index: usize, cx: &mut Context<Self>) {
        let Some(document) = self.front_document() else {
            return;
        };
        let editor = document.editor.clone();
        editor.update(cx, |state, cx| {
            let folded = state.display_map().is_folded_at(line - 1);
            state.set_folded(line - 1, !folded, cx);
            let line_height = f32::from(state.line_height().unwrap_or(px(18.)));
            let row = state.display_map().buffer_line_to_display_row(line - 1);
            let top = EDITOR_PADDING_TOP + row as f32 * line_height;
            let target = (top - line_height * index as f32 + 1.).max(0.);
            let x = state.scroll_offset().x;
            state.set_scroll_offset(point(x, px(-target)), cx);
        });
        cx.notify();
    }

    /// Shift over a sticky line shows the last line of its block in its place.
    fn sticky_show_end(&mut self, index: Option<usize>, cx: &mut Context<Self>) {
        if self.sticky_ui.show_end_for != index {
            self.sticky_ui.show_end_for = index;
            cx.notify();
        }
    }

    /// Sticky scroll of the file in front: the lines that open the blocks around the top
    /// of the view, over the text.
    fn render_sticky(
        &self,
        frame: EditorFrame,
        app: &'static muxus_ui::theme::AppTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let path = self.options.active_path.as_ref()?;
        let document = self.documents.get(path)?;
        let (sticking, line_height) = self.sticky_state(document, cx)?;
        let state = document.editor.read(cx);
        let text = state.text();
        let line_count = text.lines_len();
        let scroll_x = f32::from(state.scroll_offset().x);
        let map = state.display_map();
        let colors = MonacoColors::for_theme(app);
        let widgets = WidgetColors::for_theme(app);
        let left = content_left(&frame, line_count, window);
        let glyph = char_width(&frame, window);
        let editor = document.text_box.get().size;
        let width = (f32::from(editor.width) - RULER_WIDTH).max(0.);
        let text_width = (width - document.minimap_room.get() - left).max(0.);
        let grammar = document.features.probe().0.borrow().grammar().to_string();
        let tokens = MonacoTokens::for_theme(
            app,
            if is_sr_language(&grammar) {
                muxus_ui::syntax::MONARCH_GENERAL_TEXT.to_string()
            } else {
                grammar
            },
        );
        let probe = document.features.probe().0;

        let count = sticking.lines.len();
        let lines: Vec<StickyLine> = sticking
            .lines
            .iter()
            .zip(&sticking.end_lines)
            .enumerate()
            .map(|(index, (&start, &end))| {
                let last = index + 1 == count;
                let shown = if self.sticky_ui.show_end_for == Some(index) && end <= line_count {
                    end
                } else {
                    start
                };
                StickyLine {
                    line: shown,
                    block: start,
                    end,
                    top: index as f32 * line_height
                        + if last { sticking.last_line_offset } else { 0. },
                    last,
                }
            })
            .collect();

        let mut numbers = div()
            .id("sticky-scroll-numbers")
            .group("sticky-scroll-numbers")
            .absolute()
            .top_0()
            .left_0()
            .w(px(left))
            .h_full()
            .bg(widgets.sticky_background);
        let mut contents = div()
            .absolute()
            .top_0()
            .left(px(left))
            .w(px(text_width))
            .h_full()
            .overflow_hidden();
        // The last line first: it slides under the ones above it when its block ends.
        for (index, line) in lines.iter().enumerate().rev() {
            let row = line.line - 1;
            let content = text.slice_line(row).to_string();
            let content = content.trim_end_matches(['\n', '\r']);
            let (shown, places) = expand_tabs(content, document.tab_size);
            let start = text.line_start_offset(row);
            let moved = |runs: Vec<(Range<usize>, HighlightStyle)>, base: usize| {
                runs.into_iter()
                    .filter_map(|(range, style)| {
                        let from = *places.get(range.start.checked_sub(base)?)?;
                        let to = *places.get((range.end - base).min(content.len()))?;
                        (to > from).then_some((from..to, style))
                    })
                    .collect::<Vec<_>>()
            };
            let grammar_runs = probe
                .borrow()
                .styles(
                    &(start..start + content.len()),
                    tokens.as_ref() as &dyn muxus_ui::gpui_kit::base::input::HighlightStyleResolver,
                )
                .unwrap_or_default();
            let server_runs = document
                .sr
                .as_ref()
                .map(|sr| sr.line_colors(text, row))
                .unwrap_or_default();
            let runs = merge_runs(
                shown.len(),
                &[moved(grammar_runs.clone(), start), moved(server_runs, 0)],
            );
            // Where each piece of one color starts, for the column a click goes to.
            let pieces: Vec<usize> = grammar_runs
                .iter()
                .map(|(range, _)| range.start.saturating_sub(start))
                .collect();
            let folds = map.is_fold_candidate(line.block - 1);
            let folded = folds && map.is_folded_at(line.block - 1);
            let top = line.top + if line.last && folded { 1. } else { 0. };
            let (block, end, shown_line) = (line.block, line.end, line.line);

            let mut number = div()
                .absolute()
                .top(px(top))
                .left_0()
                .w_full()
                .h(px(line_height))
                .bg(widgets.sticky_background)
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .w(px(left - 24.))
                        .h_full()
                        .flex()
                        .justify_end()
                        .text_color(colors.line_number)
                        .child(shown_line.to_string()),
                );
            if folds {
                let chevron = div()
                    .id(("sticky-scroll-fold", index))
                    .debug_selector(move || format!("sticky-scroll-fold-{index}"))
                    .absolute()
                    .top(px((line_height - 14.) / 2.))
                    .left(px(left - 16.))
                    .size(px(14.))
                    .cursor_pointer()
                    .child(icon(
                        if folded {
                            "ChevronRight"
                        } else {
                            "KeyboardArrowDown"
                        },
                        14.,
                        colors.line_number,
                    ))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.sticky_toggle_fold(block, index, cx);
                    }));
                number = number.child(if folded {
                    chevron
                } else {
                    chevron
                        .invisible()
                        .group_hover("sticky-scroll-numbers", |style| style.visible())
                });
            }
            numbers = numbers.child(number);

            let origin = Rc::new(Cell::new(Bounds::<Pixels>::default()));
            contents = contents.child(
                div()
                    .id(("sticky-scroll-line", index))
                    .debug_selector(move || format!("sticky-scroll-line-{index}"))
                    .absolute()
                    .top(px(top))
                    .left_0()
                    .w_full()
                    .h(px(line_height))
                    .bg(widgets.sticky_background)
                    .hover(|style| style.bg(widgets.sticky_hover))
                    .cursor_pointer()
                    .child(box_probe(origin.clone()))
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .left(px(scroll_x))
                            .h_full()
                            .whitespace_nowrap()
                            .text_color(colors.foreground)
                            .child(StyledText::new(shown).with_highlights(runs)),
                    )
                    .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                        this.sticky_show_end(event.modifiers.shift.then_some(index), cx);
                    }))
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        let modifiers = event.modifiers();
                        if modifiers.control || modifiers.alt || modifiers.platform {
                            return;
                        }
                        if modifiers.shift {
                            this.sticky_reveal(end, 0, true, window, cx);
                            return;
                        }
                        // The piece of text the click is on starts the selection; past the
                        // text it is the line's start.
                        let x = f32::from(event.position().x - origin.get().origin.x) - scroll_x;
                        let cell = (x / glyph).floor().max(0.) as usize;
                        let byte = places.iter().position(|place| *place >= cell);
                        let column = byte
                            .filter(|byte| *byte + 1 < places.len())
                            .and_then(|byte| pieces.iter().rev().find(|piece| **piece <= byte))
                            .copied()
                            .unwrap_or(0);
                        this.sticky_reveal(shown_line, column, false, window, cx);
                    })),
            );
        }
        Some(
            div()
                .id("sticky-scroll")
                .relative()
                .w(px(width))
                .h(px(sticking.height(line_height)))
                .overflow_hidden()
                .font_family(fonts::MONO)
                .text_size(frame.font_size)
                .line_height(px(line_height))
                .block_mouse_except_scroll()
                .bg(widgets.sticky_background)
                .shadow(vec![BoxShadow {
                    color: widgets.sticky_shadow,
                    offset: point(px(0.), px(4.)),
                    blur_radius: px(2.),
                    spread_radius: px(-2.),
                    inset: false,
                }])
                .on_hover(cx.listener(|this, over: &bool, _, cx| {
                    if !*over {
                        this.sticky_show_end(None, cx);
                    }
                }))
                .on_modifiers_changed(cx.listener(|this, event: &ModifiersChangedEvent, _, cx| {
                    if !event.modifiers.shift {
                        this.sticky_show_end(None, cx);
                    }
                }))
                .child(contents)
                .child(numbers)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabs_reach_the_next_stop_and_bytes_keep_their_place() {
        let (text, places) = expand_tabs("\ta\tü b", 4);
        assert_eq!(text, "    a   ü b");
        // The tab, a, the tab, both bytes of ü, the space, b, and the end.
        assert_eq!(places, [0, 4, 5, 8, 8, 10, 11, 12]);
    }

    #[test]
    fn a_later_color_goes_over_an_earlier_one() {
        let color = |hue: f32| HighlightStyle {
            color: Some(muxus_ui::gpui_kit::hsla(hue, 1., 0.5, 1.)),
            ..HighlightStyle::default()
        };
        let merged = merge_runs(
            10,
            &[
                vec![
                    (0..4, color(0.1)),
                    (4..6, HighlightStyle::default()),
                    (6..10, color(0.2)),
                ],
                vec![(2..7, color(0.3))],
            ],
        );
        assert_eq!(
            merged,
            [(0..2, color(0.1)), (2..7, color(0.3)), (7..10, color(0.2))]
        );
    }
}
