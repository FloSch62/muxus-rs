//! Go to Symbol (Monaco's `gotoSymbolQuickAccess`, Ctrl/Cmd+Shift+O): the outline of the
//! file in front as a list under a quick input, narrowed by what is typed after the "@".

use muxus_ui::gpui_kit::{FontWeight, HighlightStyle, ScrollHandle, StyledText, point};

use super::super::outline::{self, ListedSymbol, Place};
use super::super::palette::WidgetColors;
use super::super::symbol_picks::{self, NO_MATCHING_SYMBOLS, NO_SYMBOLS, SymbolPick};
use super::*;

/// The rows a quick pick shows at most before it scrolls (`max-height: calc(20 * 22px)`).
const SHOWN_ROWS: usize = 20;
const ROW_HEIGHT: f32 = 22.;

/// Go to Symbol, open over the editor.
pub(super) struct GotoSymbol {
    pub(super) path: String,
    input: Entity<InputState>,
    symbols: Rc<Vec<ListedSymbol>>,
    /// The language server had not told the outline when the list opened: its answer
    /// fills the list.
    waiting: bool,
    picks: Vec<SymbolPick>,
    /// The row the keys are on. None until a list had one to start on.
    active: Option<usize>,
    /// Where the editor was scrolled, for Escape.
    scroll_before: Point<Pixels>,
    list: ScrollHandle,
    _events: Subscription,
}

/// Where the keys take the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Next,
    Previous,
    NextPage,
    PreviousPage,
    First,
    Last,
}

/// The row after `step` from `active` among `count`: the arrows go around, the others
/// stop at the ends.
fn stepped(active: Option<usize>, count: usize, step: Step) -> Option<usize> {
    if count == 0 {
        return None;
    }
    let last = count - 1;
    Some(match (step, active) {
        (Step::First, _) | (Step::Next | Step::NextPage, None) => 0,
        (Step::Last, _) | (Step::Previous | Step::PreviousPage, None) => last,
        (Step::Next, Some(at)) => (at + 1) % count,
        (Step::Previous, Some(at)) => (at + last) % count,
        (Step::NextPage, Some(at)) => (at + SHOWN_ROWS - 1).min(last),
        (Step::PreviousPage, Some(at)) => at.saturating_sub(SHOWN_ROWS - 1),
    })
}

/// What is typed, without the "@" that makes the quick input list symbols.
fn typed_symbols(value: &str) -> &str {
    let value = value.strip_prefix('@').unwrap_or(value);
    value.trim()
}

impl RemoteEditorWorkspace {
    /// Whether the file in front has an outline to go by (`hasDocumentSymbolProvider`): a
    /// Nokia SR config has, from its language server.
    fn has_symbols(&self, path: &str) -> bool {
        self.documents
            .get(path)
            .is_some_and(|document| document.sr.is_some())
    }

    /// Go to Symbol (Ctrl/Cmd+Shift+O).
    pub fn open_goto_symbol(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.goto_symbol_show("@".to_string(), false, window, cx);
    }

    /// Open the list with `value` in the field. `switched`: the quick input was open for
    /// something else and an "@" was typed into it.
    pub(super) fn goto_symbol_show(
        &mut self,
        value: String,
        switched: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(open) = &self.goto_symbol {
            let focus = open.input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
            return true;
        }
        let Some(path) = self.options.active_path.clone() else {
            return false;
        };
        let Some(document) = self.documents.get(&path) else {
            return false;
        };
        if document.loading
            || document.error.is_some()
            || self.options.terminal_shown
            || !self.has_symbols(&path)
        {
            return false;
        }
        // The quick input is one: what else it was open for ends here.
        self.goto = None;
        self.hover_dismiss(cx);
        let Some(document) = self.documents.get(&path) else {
            return false;
        };
        let scroll_before = document.editor.read(cx).scroll_offset();
        let symbols = Rc::new(
            document
                .outline
                .as_deref()
                .map(|symbols| outline::listed(symbols))
                .unwrap_or_default(),
        );
        let waiting = document.outline.is_none();
        let caret = value.len();
        let input = cx.new(|cx| {
            let mut state = InputState::new(window, cx).default_value(value);
            // Typing goes after the prefix.
            state.set_selected_range(caret..caret, cx);
            state
        });
        let events =
            cx.subscribe_in(
                &input,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => this.goto_symbol_typed(window, cx),
                    InputEvent::PressEnter { .. } => this.goto_symbol_accept(None, window, cx),
                    InputEvent::Blur => this.close_goto_symbol(false, window, cx),
                    InputEvent::Focus => {}
                },
            );
        let focus = input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        self.goto_symbol = Some(GotoSymbol {
            path,
            input,
            symbols,
            waiting,
            picks: Vec::new(),
            active: None,
            scroll_before,
            list: ScrollHandle::new(),
            _events: events,
        });
        self.goto_symbol_list(true, switched, cx);
        cx.notify();
        true
    }

    /// The list for what the field holds. When it opens with nothing typed it starts on
    /// the symbol the cursor is in, and on no row when the cursor is in none; later lists
    /// start on their first row.
    fn goto_symbol_list(&mut self, opening: bool, switched: bool, cx: &mut Context<Self>) {
        let Some(open) = self.goto_symbol.as_mut() else {
            return;
        };
        let Some(document) = self.documents.get(&open.path) else {
            return;
        };
        let value = open.input.read(cx).value().to_string();
        let typed = typed_symbols(&value);
        open.picks = symbol_picks::symbol_picks(&open.symbols, typed);
        let first = (!opening || switched).then_some(0);
        open.active = if opening && typed.is_empty() {
            let state = document.editor.read(cx);
            let cursor = state.text().offset_to_point(state.cursor());
            let cursor = Place {
                line: cursor.row,
                column: cursor.column,
            };
            symbol_picks::enclosing(&open.picks, cursor).or(first)
        } else {
            first
        };
        open.list.scroll_to_item(open.active.unwrap_or(0));
        self.goto_symbol_preview(cx);
        cx.notify();
    }

    /// What is typed changed: another list, or with a ":" in front Go to Line.
    fn goto_symbol_typed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.goto_symbol.as_ref() else {
            return;
        };
        let value = open.input.read(cx).value().to_string();
        if value.starts_with(':') {
            // The view stays where the list left it, as the quick input stays open.
            self.goto_symbol = None;
            self.goto_line_show(value, window, cx);
            return;
        }
        self.goto_symbol_list(false, false, cx);
    }

    /// The language server told the outline of `path`: a list that opened before it did
    /// is filled.
    pub(super) fn goto_symbol_outline(&mut self, path: &str, cx: &mut Context<Self>) {
        let Some(open) = self.goto_symbol.as_mut() else {
            return;
        };
        if open.path != path || !open.waiting {
            return;
        }
        let Some(symbols) = self
            .documents
            .get(path)
            .and_then(|document| document.outline.as_deref())
        else {
            return;
        };
        open.waiting = false;
        open.symbols = Rc::new(outline::listed(symbols));
        self.goto_symbol_list(true, false, cx);
    }

    /// Show the symbol of the row the keys are on: its name's line in the middle of the
    /// view (`revealRangeInCenter`); its lines are banded by the editor's layer.
    fn goto_symbol_preview(&mut self, cx: &mut Context<Self>) {
        let Some(open) = self.goto_symbol.as_ref() else {
            return;
        };
        let Some(pick) = open.active.and_then(|active| open.picks.get(active)) else {
            return;
        };
        let Some(document) = self.documents.get(&open.path) else {
            return;
        };
        let line = pick.target.line;
        document.editor.update(cx, |state, cx| {
            let line_height = state.line_height().unwrap_or(px(18.));
            let viewport = state.input_bounds().size.height;
            let row = state.display_map().buffer_line_to_display_row(line);
            let top = px(EDITOR_PADDING_TOP) + line_height * row as f32;
            let y = ((viewport - line_height) / 2. - top).min(px(0.));
            let x = state.scroll_offset().x;
            state.set_scroll_offset(point(x, y), cx);
        });
    }

    /// The lines of the symbol the list is on, for the editor's layer to band.
    pub(super) fn goto_symbol_lines(&self, path: &str) -> Option<(usize, usize)> {
        let open = self.goto_symbol.as_ref().filter(|open| open.path == path)?;
        let pick = open.picks.get(open.active?)?;
        Some((pick.range.0.line, pick.range.1.line.max(pick.range.0.line)))
    }

    fn goto_symbol_step(&mut self, step: Step, cx: &mut Context<Self>) {
        let Some(open) = self.goto_symbol.as_mut() else {
            return;
        };
        // The line that stands for an empty list is a row as well.
        let count = open.picks.len().max(1);
        open.active = stepped(open.active, count, step);
        if let Some(active) = open.active {
            open.list.scroll_to_item(active);
        }
        self.goto_symbol_preview(cx);
        cx.notify();
    }

    /// Enter, or a click on a row: the cursor goes to the start of the symbol's name, in
    /// the middle of the view. Without a row the keys are on nothing happens.
    fn goto_symbol_accept(
        &mut self,
        row: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.goto_symbol.as_ref() else {
            return;
        };
        let Some(pick) = row.or(open.active).and_then(|row| open.picks.get(row)) else {
            return;
        };
        let (path, target) = (open.path.clone(), pick.target);
        self.goto_symbol = None;
        if let Some(document) = self.documents.get(&path) {
            let editor = document.editor.clone();
            // Columns are bytes of the line; the place asked for counts characters from 1.
            let column = {
                let text = editor.read(cx).text();
                let content = text.slice_line(target.line.min(text.lines_len().saturating_sub(1)));
                let content = content.to_string();
                let mut bytes = target.column.min(content.len());
                while !content.is_char_boundary(bytes) {
                    bytes -= 1;
                }
                content[..bytes].chars().count() + 1
            };
            self.reveal(
                &path,
                EditorPosition {
                    line_number: target.line as u32 + 1,
                    column: column as u32,
                },
                cx,
            );
            editor.update(cx, |state, cx| state.focus(window, cx));
        }
        cx.notify();
    }

    /// Escape and leaving the field put the view back where it was; Escape hands the
    /// keyboard back to the editor.
    pub(super) fn close_goto_symbol(
        &mut self,
        refocus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.goto_symbol.take() else {
            return;
        };
        if let Some(document) = self.documents.get(&open.path) {
            document.editor.update(cx, |state, cx| {
                state.set_scroll_offset(open.scroll_before, cx);
                if refocus {
                    state.focus(window, cx);
                }
            });
        }
        cx.notify();
    }

    /// The keys of the list, heard before the field takes them.
    fn goto_symbol_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let modifiers = event.keystroke.modifiers;
        if modifiers.alt || modifiers.shift {
            return;
        }
        let primary = modifiers.control || modifiers.platform;
        let step = match (primary, event.keystroke.key.as_str()) {
            (false, "down") => Step::Next,
            (false, "up") => Step::Previous,
            (false, "pagedown") => Step::NextPage,
            (false, "pageup") => Step::PreviousPage,
            (true, "home") => Step::First,
            (true, "end") => Step::Last,
            _ => return,
        };
        cx.stop_propagation();
        self.goto_symbol_step(step, cx);
    }

    /// The rows the list shows, for tests: each symbol's name with what holds it, and
    /// whether the keys are on it.
    pub fn goto_symbol_rows(&self) -> Option<Vec<(String, String, bool)>> {
        let open = self.goto_symbol.as_ref()?;
        Some(
            open.picks
                .iter()
                .enumerate()
                .map(|(row, pick)| {
                    (
                        pick.name.clone(),
                        pick.container.clone(),
                        open.active == Some(row),
                    )
                })
                .collect(),
        )
    }

    /// What the quick input over the editor is open for ("line" or "symbol"), and what its
    /// field holds.
    pub fn quick_input_value(&self, cx: &App) -> Option<(&'static str, String)> {
        if let Some(open) = &self.goto_symbol {
            return Some(("symbol", open.input.read(cx).value().to_string()));
        }
        let goto = self.goto.as_ref()?;
        Some(("line", goto.input.read(cx).value().to_string()))
    }

    /// How far down the file in front is scrolled, in pixels.
    pub fn scroll_top(&self, cx: &App) -> f32 {
        self.front_document().map_or(0., |document| {
            -f32::from(document.editor.read(cx).scroll_offset().y)
        })
    }

    pub(super) fn render_goto_symbol(
        &self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let open = self.goto_symbol.as_ref()?;
        let colors = MonacoColors::for_theme(theme.app);
        let widgets = WidgetColors::for_theme(theme.app);
        let dark = theme.app.mode.is_dark();
        let mut list = div()
            .id("goto-symbol-list")
            .max_h(px(SHOWN_ROWS as f32 * ROW_HEIGHT))
            .overflow_y_scroll()
            .track_scroll(&open.list)
            .flex()
            .flex_col();
        if open.picks.is_empty() {
            let typed = open.input.read(cx).value().to_string();
            let message = if typed_symbols(&typed).is_empty() {
                NO_SYMBOLS
            } else {
                NO_MATCHING_SYMBOLS
            };
            let active = open.active.is_some();
            let mut row = div()
                .id("goto-symbol-none")
                .h(px(ROW_HEIGHT))
                .flex_none()
                .px(px(11.))
                .flex()
                .items_center()
                .rounded(px(3.));
            if active {
                row = row.bg(colors.quick_input_focus);
            }
            list = list.child(
                row.child(
                    label(message)
                        .size(13.)
                        .line_height(ROW_HEIGHT)
                        .color(if active {
                            colors.quick_input_focus_ink
                        } else {
                            colors.quick_input_foreground
                        }),
                ),
            );
        }
        for (index, pick) in open.picks.iter().enumerate() {
            let active = open.active == Some(index);
            let ink = if active {
                colors.quick_input_focus_ink
            } else {
                colors.quick_input_foreground
            };
            let highlight = HighlightStyle {
                color: Some(if active {
                    widgets.list_focus_highlight
                } else {
                    widgets.list_highlight
                }),
                font_weight: Some(FontWeight::BOLD),
                ..HighlightStyle::default()
            };
            let highlights = |matches: &[Range<usize>]| -> Vec<(Range<usize>, HighlightStyle)> {
                matches
                    .iter()
                    .map(|range| (range.clone(), highlight))
                    .collect()
            };
            let mut text = div()
                .ml(px(5.))
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .items_center()
                .overflow_hidden()
                .whitespace_nowrap()
                .child(icon(
                    pick.kind.icon(),
                    16.,
                    widgets.symbol_kind(pick.kind.0),
                ))
                .child(
                    div().ml(px(4.)).flex_none().child(
                        StyledText::new(pick.name.clone())
                            .with_highlights(highlights(&pick.name_matches)),
                    ),
                );
            if !pick.container.is_empty() {
                // `.label-description`: smaller and fainter, clear on the row the keys are on.
                let opacity = if active {
                    1.
                } else if dark {
                    0.7
                } else {
                    0.95
                };
                text = text.child(
                    div()
                        .ml(px(6.5))
                        .min_w_0()
                        .text_size(px(11.7))
                        .opacity(opacity)
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(
                            StyledText::new(pick.container.clone())
                                .with_highlights(highlights(&pick.container_matches)),
                        ),
                );
            }
            // `.quick-input-list-entry` inside its row: the line over a group is the entry's.
            let mut entry = div()
                .size_full()
                .px(px(6.))
                .flex()
                .items_center()
                .child(text);
            if let Some(heading) = &pick.heading {
                if index > 0 && !active {
                    entry = entry.border_t_1().border_color(widgets.group_border);
                }
                entry = entry.child(
                    div()
                        .flex_none()
                        .mr(px(4.))
                        .text_color(if active { ink } else { widgets.description })
                        .child(heading.clone()),
                );
            }
            let row = div()
                .id(("goto-symbol-row", index))
                .debug_selector(move || format!("goto-symbol-row-{index}"))
                .h(px(ROW_HEIGHT))
                .flex_none()
                .rounded(px(3.))
                .cursor_pointer()
                .text_color(ink)
                .child(entry);
            let row = if active {
                row.bg(colors.quick_input_focus)
            } else {
                row.hover(|style| style.bg(widgets.list_hover))
            };
            list = list.child(row.on_click(cx.listener(move |this, _, window, cx| {
                this.goto_symbol_accept(Some(index), window, cx);
            })));
        }
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .capture_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                    this.goto_symbol_key(event, cx);
                }))
                .child(quick_input(&colors, &open.input, list.into_any_element()))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_arrows_go_around_and_the_pages_stop_at_the_ends() {
        assert_eq!(stepped(None, 0, Step::Next), None);
        assert_eq!(stepped(None, 3, Step::Next), Some(0));
        assert_eq!(stepped(None, 3, Step::Previous), Some(2));
        assert_eq!(stepped(Some(2), 3, Step::Next), Some(0));
        assert_eq!(stepped(Some(0), 3, Step::Previous), Some(2));
        assert_eq!(stepped(Some(1), 3, Step::Previous), Some(0));
        assert_eq!(stepped(Some(3), 50, Step::NextPage), Some(22));
        assert_eq!(stepped(Some(40), 50, Step::NextPage), Some(49));
        assert_eq!(stepped(Some(22), 50, Step::PreviousPage), Some(3));
        assert_eq!(stepped(Some(5), 50, Step::PreviousPage), Some(0));
        assert_eq!(stepped(Some(7), 50, Step::First), Some(0));
        assert_eq!(stepped(Some(7), 50, Step::Last), Some(49));
    }

    #[test]
    fn the_prefix_and_the_blanks_around_are_not_what_is_typed() {
        assert_eq!(typed_symbols("@"), "");
        assert_eq!(typed_symbols("@ port "), "port");
        assert_eq!(typed_symbols("@:adm"), ":adm");
        assert_eq!(typed_symbols("port"), "port");
    }
}
