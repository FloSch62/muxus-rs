//! Suggestions and snippets of the file in front, run as Monaco runs them: when a list is
//! asked for and when it goes (`suggestModel.ts`), what the keys do and how an item is
//! put in (`suggestController.ts`), the list itself (`suggestWidget.ts` and its CSS), and
//! the stops of a snippet the keys walk (`snippetController2.ts`, `snippetSession.ts`).
//!
//! The code editor has a completion menu's state but draws none, so the list is this
//! workspace's: the editor tells what a key typed and what changed, and takes the edits.

use std::collections::HashSet;

use lsp_types::{CompletionItem, CompletionTextEdit, TextEdit};
use muxus_ui::gpui_kit::base::TextView;
use muxus_ui::gpui_kit::base::input::{
    Backspace, Enter, Escape, IndentInline, InputEditsEvent, MoveDown, MovePageDown, MovePageUp,
    MoveUp, OutdentInline, Redo, Rope, Undo,
};
use muxus_ui::gpui_kit::{
    Anchor, BoxShadow, ContentMask, Div, FontWeight, HighlightStyle, ScrollHandle, Stateful,
    StyleRefinement, StyledText, anchored, canvas, deferred, fill, outline, point, size,
};

use super::super::palette::WidgetColors;
use super::super::snippet::{self, Indent, OneSnippet, Session, Snippet, Variables};
use super::super::suggest::{
    self, CompletionModel, LineContext, SR_BRACKETS, SuggestItem, Tone, WordDistance, Words,
};
use super::*;
use crate::features::sr_language::providers::{
    TRIGGER_CHARACTERS, Token, opens_suggestions, suggest_items, token_at,
};

/// How long after a key the list is asked for (`quickSuggestionsDelay`).
const QUICK_DELAY: Duration = Duration::from_millis(10);
/// How long a list asked for by hand may take before "Loading..." shows.
const LOADING_DELAY: Duration = Duration::from_millis(50);
/// The rows of a list before it scrolls, and its width.
const SHOWN_ROWS: usize = 12;
const WIDTH: f32 = 430.;
/// The room kept between the list and the window's edges.
const VERTICAL_ROOM: f32 = 22.;
/// How wide what a row has to tell is shown beside the list.
const DETAILS_WIDTH: f32 = 330.;
const HORIZONTAL_ROOM: f32 = 14.;

pub(super) const LOADING: &str = "Loading...";
pub(super) const NO_SUGGESTIONS: &str = "No suggestions.";

/// What the list shows (the widget's states).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SuggestView {
    #[default]
    Hidden,
    Loading,
    Empty,
    Open,
    /// The list as it was before what is typed left nothing of it.
    Frozen,
}

/// How a list was asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Trigger {
    /// By typing; else by hand.
    auto: bool,
    /// By Tab at the end of a word: nothing shows, the best suggestion is put in.
    shy: bool,
}

/// The line when the list was asked for.
#[derive(Clone, Debug)]
struct Asked {
    line: LineContext,
    /// How much of the line stood after the cursor.
    suffix: usize,
}

/// One change of the text.
#[derive(Clone, Debug)]
struct Edit {
    start: usize,
    old_end: usize,
    inserted: String,
}

#[derive(Default)]
pub(super) struct Suggesting {
    path: Option<String>,
    trigger: Option<Trigger>,
    asked: Option<Asked>,
    model: Option<CompletionModel>,
    distance: WordDistance,
    view: SuggestView,
    focused: usize,
    /// "Show More": what the row the keys are on has to tell, beside the list.
    details: bool,
    /// Where that was drawn last, for its height.
    details_box: Rc<Cell<Bounds<Pixels>>>,
    list: ScrollHandle,
    request: u64,
    ask: Option<Task<()>>,
    quick: Option<Task<()>>,
    loading: Option<Task<()>>,
    /// The selection as it was last looked at.
    selection: Option<Range<usize>>,
    /// The changes since then, and what made them: Backspace, or Undo and Redo.
    edits: Vec<Edit>,
    deleting: bool,
    history: bool,
    /// The files a look is due for.
    due: HashSet<String>,
    /// Where Tab asked for the best suggestion, until it is there or a tab is typed.
    tab: Option<usize>,
    /// The next Tab is the editor's own.
    passing: bool,
    /// The list a suggestion was put in from, while Tab can put in another of it.
    alternatives: Option<Alternatives>,
}

/// `SuggestAlternatives`: the rows of the list a suggestion came from, and the text as it
/// was before and is since.
struct Alternatives {
    path: String,
    model: CompletionModel,
    suffix: Option<usize>,
    index: usize,
    before: Rope,
    selections: Vec<(Range<usize>, bool)>,
    after: Rope,
    cursor: usize,
}

/// A snippet whose stops the keys walk.
pub(super) struct SnippetMode {
    session: Session,
    /// The text before the snippet, which undoing comes back to.
    before: Rope,
    /// The lengths of the text after this workspace's own edits that the stops already
    /// know of.
    own: Vec<usize>,
    /// How often the keys stepped, and the step whose choice was last offered.
    steps: u32,
    offered: Option<u32>,
}

/// The line of `offset` without its break, its number, where it starts and the column.
fn line_at(text: &Rope, offset: usize) -> (usize, String, usize, usize) {
    let offset = offset.min(text.len());
    let at = text.offset_to_point(offset);
    let mut line = text.slice_line(at.row).to_string();
    line.truncate(line.trim_end_matches(['\n', '\r']).len());
    let column = at.column.min(line.len());
    (at.row, line, offset - column, column)
}

fn asked_at(text: &Rope, offset: usize) -> Asked {
    let (row, line, _, column) = line_at(text, offset);
    Asked {
        suffix: line.len() - column,
        line: LineContext::new(&line, row, column, Words::Sr),
    }
}

/// Replace ranges of the text in one step of its history: the editor's batch edit, which
/// it offers for the edits of a completion.
fn replace_ranges(
    editor: &Entity<EditorState>,
    edits: &[(Range<usize>, String)],
    window: &mut Window,
    cx: &mut App,
) {
    let Some(((main, text), others)) = edits.split_first() else {
        return;
    };
    editor.update(cx, |state, cx| {
        let rope = state.text().clone();
        let edit = |range: &Range<usize>, new_text: &str| TextEdit {
            range: lsp_types::Range {
                start: rope.offset_to_position(range.start),
                end: rope.offset_to_position(range.end),
            },
            new_text: new_text.to_string(),
        };
        let item = CompletionItem {
            label: text.clone(),
            text_edit: Some(CompletionTextEdit::Edit(edit(main, text))),
            additional_text_edits: (!others.is_empty()).then(|| {
                others
                    .iter()
                    .map(|(range, text)| edit(range, text))
                    .collect()
            }),
            ..CompletionItem::default()
        };
        state.insert_completion(&item, main.clone(), window, cx);
    });
}

/// The time a snippet's variables tell.
fn clock() -> snippet::Clock {
    use chrono::{Datelike as _, Timelike as _};
    let now = chrono::Local::now();
    snippet::Clock {
        year: now.year(),
        month: now.month(),
        day: now.day(),
        hour: now.hour(),
        minute: now.minute(),
        second: now.second(),
        millisecond: now.timestamp_subsec_millis(),
        weekday: now.weekday().num_days_from_sunday(),
        unix_milliseconds: now.timestamp_millis(),
        offset_minutes: now.offset().local_minus_utc() / 60,
    }
}

impl RemoteEditorWorkspace {
    // --- what the editor tells ----------------------------------------------------------------

    /// The file in front, when its text has the keyboard.
    fn suggest_target(&self, window: &Window, cx: &App) -> Option<String> {
        let path = self.options.active_path.as_ref()?;
        let document = self.documents.get(path)?;
        document
            .editor
            .focus_handle(cx)
            .is_focused(window)
            .then(|| path.clone())
    }

    /// The text of `path` changed: a snippet's stops move with it, and the list looks at
    /// it once the editor is done.
    pub(super) fn suggest_edited(
        &mut self,
        path: &str,
        event: &InputEditsEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let seen: Vec<Edit> = event
            .edits()
            .iter()
            .map(|(edit, after)| Edit {
                start: edit.start_byte,
                old_end: edit.old_end_byte,
                inserted: after.slice(edit.start_byte..edit.new_end_byte).to_string(),
            })
            .collect();
        let length = event.edits().last().map(|(_, after)| after.len());
        if let Some(mode) = self
            .documents
            .get_mut(path)
            .and_then(|document| document.snippet.as_mut())
        {
            if length.is_some() && mode.own.first().copied() == length {
                mode.own.remove(0);
            } else {
                mode.own.clear();
                for edit in &seen {
                    mode.session
                        .apply_edit(edit.start, edit.old_end, edit.inserted.len());
                }
            }
        }
        if self.options.active_path.as_deref() == Some(path) {
            self.suggesting.edits.extend(seen);
        }
        self.suggest_look(path, window, cx);
    }

    /// Look at `path` once what the editor is doing is done.
    pub(super) fn suggest_look(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.suggesting.due.insert(path.to_string()) {
            return;
        }
        let path = path.to_string();
        cx.defer_in(window, move |this, window, cx| {
            this.suggesting.due.remove(&path);
            this.suggest_sync(&path, window, cx);
        });
    }

    /// The editor of `path` lost the keyboard.
    pub(super) fn suggest_blurred(&mut self, path: &str, cx: &mut Context<Self>) {
        if self.suggesting.path.as_deref() == Some(path) {
            self.suggest_cancel(false, cx);
        }
    }

    /// What changed since the last look, as Monaco's suggest model reads its editor's
    /// events: typing and Backspace keep or open a list, a cursor key narrows it, anything
    /// else closes it. Then the snippet's turn.
    fn suggest_sync(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let edits = std::mem::take(&mut self.suggesting.edits);
        let deleting = std::mem::take(&mut self.suggesting.deleting);
        let history = std::mem::take(&mut self.suggesting.history);
        let Some(document) = self.documents.get(path) else {
            return;
        };
        let typed = document.sr.as_ref().and_then(|sr| sr.take_typed());
        let in_front = self.options.active_path.as_deref() == Some(path);
        let (text, selection, cursor, focused) = {
            let state = document.editor.read(cx);
            (
                state.text().clone(),
                state.selected_range(),
                state.cursor(),
                document.editor.focus_handle(cx).is_focused(window),
            )
        };
        // The other rows of a suggestion are at hand while the cursor stays where it left it.
        if self
            .suggesting
            .alternatives
            .as_ref()
            .is_some_and(|kept| kept.path == path && kept.cursor != cursor)
        {
            self.suggesting.alternatives = None;
        }
        if in_front && document.sr.is_some() {
            let previous = self.suggesting.selection.replace(selection.clone());
            let active = self.suggesting.trigger.is_some();
            if edits.is_empty() {
                if previous.as_ref() != Some(&selection) {
                    if !selection.is_empty() {
                        self.suggest_cancel(false, cx);
                    } else if active {
                        self.suggest_new_context(path, window, cx);
                    }
                }
            } else {
                let (_, line, _, column) = line_at(&text, cursor);
                if !selection.is_empty() || !(typed.is_some() || deleting) {
                    self.suggest_cancel(false, cx);
                } else if let Some(typed) = &typed {
                    // A trigger character asks, unless the word it ends asks already.
                    let character = typed.chars().last().filter(|_| !typed.contains('\n'));
                    let by_word = suggest::should_auto_trigger(&line, column, Words::Sr);
                    if !by_word && character.is_some_and(|c| TRIGGER_CHARACTERS.contains(&c)) {
                        let again = self.suggesting.model.is_some();
                        let trigger = Trigger {
                            auto: true,
                            shy: false,
                        };
                        self.suggest_trigger(path, trigger, again, window, cx);
                    } else if active {
                        self.suggest_new_context(path, window, cx);
                    } else if previous
                        .is_none_or(|previous| previous.contains(&cursor) || previous.end <= cursor)
                    {
                        self.suggest_quick(path, window, cx);
                    }
                } else if active {
                    self.suggest_new_context(path, window, cx);
                }
                // Enter in a block asks by hand, for the keyword that goes there.
                if let [edit] = edits.as_slice()
                    && edit.old_end == edit.start
                    && opens_suggestions(&edit.inserted)
                    && !history
                    && focused
                {
                    let trigger = Trigger {
                        auto: false,
                        shy: false,
                    };
                    self.suggest_trigger(path, trigger, false, window, cx);
                }
            }
        }
        self.snippet_update(path, cx);
        if in_front {
            self.snippet_choice(path, window, cx);
        }
    }

    // --- the list's life ----------------------------------------------------------------------

    /// `_doTriggerQuickSuggest`: after typing moved the cursor right, ask once the keys
    /// rest for a moment and the cursor is at a word that is no comment.
    fn suggest_quick(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.suggest_cancel(false, cx);
        let path = path.to_string();
        self.suggesting.quick = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(QUICK_DELAY).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.suggesting.trigger.is_some()
                    || this.suggest_target(window, cx).as_deref() != Some(path.as_str())
                {
                    return;
                }
                let Some(document) = this.documents.get(&path) else {
                    return;
                };
                let state = document.editor.read(cx);
                let (_, line, _, column) = line_at(state.text(), state.cursor());
                if !suggest::should_auto_trigger(&line, column, Words::Sr)
                    || token_at(&line, column.saturating_sub(1).max(1)) == Token::Comment
                {
                    return;
                }
                let trigger = Trigger {
                    auto: true,
                    shy: false,
                };
                this.suggest_trigger(&path, trigger, false, window, cx);
            });
        }));
    }

    /// `SuggestModel.trigger`: ask what goes at the cursor. The line is kept as it is now;
    /// a list on screen stays until the answer when it is asked `again`.
    fn suggest_trigger(
        &mut self,
        path: &str,
        trigger: Trigger,
        again: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(document) = self.documents.get(path) else {
            return;
        };
        let Some(sr) = document.sr.clone() else {
            return;
        };
        let (text, cursor) = {
            let state = document.editor.read(cx);
            (state.text().clone(), state.cursor())
        };
        // The options of a snippet's choice stand in for everything else.
        let choice = document
            .snippet
            .as_ref()
            .and_then(|mode| mode.session.active_choice())
            .filter(|(_, options)| !options.is_empty());
        let tab = self.suggesting.tab.take();
        self.suggest_cancel(again, cx);
        let suggesting = &mut self.suggesting;
        suggesting.tab = tab.filter(|_| trigger.shy);
        suggesting.path = Some(path.to_string());
        suggesting.trigger = Some(trigger);
        suggesting.asked = Some(asked_at(&text, cursor));
        suggesting.request += 1;
        let request = suggesting.request;
        if suggesting.view == SuggestView::Hidden && !trigger.auto && !trigger.shy {
            suggesting.loading = Some(cx.spawn_in(window, async move |this, cx| {
                cx.background_executor().timer(LOADING_DELAY).await;
                let _ = this.update(cx, |this, cx| {
                    let suggesting = &mut this.suggesting;
                    if suggesting.request == request && suggesting.view == SuggestView::Hidden {
                        suggesting.view = SuggestView::Loading;
                        cx.notify();
                    }
                });
            }));
        }
        if let Some((range, options)) = choice {
            let word = text.slice(range.clone()).to_string();
            let among = options.contains(&word);
            let items = options
                .iter()
                .enumerate()
                .map(|(index, option)| SuggestItem {
                    label: option.clone(),
                    kind: suggest::kind::VALUE,
                    insert_text: option.clone(),
                    sort_text: Some("a".repeat(index + 1)),
                    // The option that stands there keeps all of them listed.
                    filter_text: among.then(|| format!("{word}_{option}")),
                    range: range.start.min(cursor)..range.end.max(cursor),
                    next_stop: true,
                    ..SuggestItem::default()
                })
                .collect();
            self.suggest_answered(path, items, cursor, WordDistance::default(), window, cx);
            return;
        }
        let whole = text.to_string();
        let code = |at: usize| {
            let start = whole[..at].rfind('\n').map_or(0, |found| found + 1);
            token_at(&whole[start..], at - start + 1) == Token::Code
        };
        let distance = WordDistance::new(&whole, cursor, Words::Sr, SR_BRACKETS, &code);
        let ask = sr.completion(&text, cursor, cx);
        let path = path.to_string();
        self.suggesting.ask = Some(cx.spawn_in(window, async move |this, cx| {
            let answer = ask.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.suggesting.request != request || this.suggesting.trigger.is_none() {
                    return;
                }
                let items = suggest_items(answer, &text, cursor);
                this.suggest_answered(&path, items, cursor, distance, window, cx);
            });
        }));
    }

    /// The answer to what was asked at `position`.
    fn suggest_answered(
        &mut self,
        path: &str,
        items: Vec<SuggestItem>,
        position: usize,
        distance: WordDistance,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.suggesting.model = Some(CompletionModel::new(items, position));
        self.suggesting.distance = distance;
        self.suggest_new_context(path, window, cx);
    }

    /// `_onNewContext`: the line is another than the one the list was asked for.
    fn suggest_new_context(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(trigger), Some(asked)) = (self.suggesting.trigger, self.suggesting.asked.clone())
        else {
            return;
        };
        let Some(document) = self.documents.get(path) else {
            return;
        };
        let (text, cursor) = {
            let state = document.editor.read(cx);
            (state.text().clone(), state.cursor())
        };
        let (row, line, _, column) = line_at(&text, cursor);
        let now = LineContext::new(&line, row, column, Words::Sr);
        let again = Trigger {
            auto: trigger.auto,
            shy: false,
        };
        if now.line != asked.line.line
            || now.leading_whitespace() != asked.line.leading_whitespace()
        {
            self.suggest_cancel(false, cx);
            return;
        }
        if now.column < asked.line.column {
            // The cursor went left: asked again while it is still at a word.
            if now.word.is_empty() {
                self.suggest_cancel(false, cx);
            } else {
                self.suggest_trigger(path, again, true, window, cx);
            }
            return;
        }
        let suggesting = &mut self.suggesting;
        let Some(model) = suggesting.model.as_mut() else {
            return;
        };
        let by_word = suggest::should_auto_trigger(&line, column, Words::Sr);
        if !now.word.is_empty() && now.word_start > asked.line.word_start {
            // A new word while the list shows.
            if by_word {
                self.suggest_trigger(path, again, true, window, cx);
            }
            return;
        }
        let anchor = model.position();
        let distance = &suggesting.distance;
        let before = model.cursor();
        let narrow = |model: &mut CompletionModel, cursor: usize| {
            model.filter(
                cursor,
                &|from| text.slice(from.min(cursor)..cursor).to_string(),
                &|item| distance.distance(cursor, anchor, item),
            );
        };
        narrow(model, cursor);
        let mut frozen = false;
        if model.entries().is_empty() {
            if by_word && asked.line.word_end < now.word_start {
                self.suggest_trigger(path, again, true, window, cx);
                return;
            }
            if trigger.auto {
                self.suggest_cancel(false, cx);
                return;
            }
            // Asked for by hand: the list stays as it was.
            narrow(model, before.unwrap_or(anchor));
            frozen = !model.entries().is_empty();
            if frozen && now.word.is_empty() {
                self.suggest_cancel(false, cx);
                return;
            }
        }
        self.suggest_show(path, frozen, window, cx);
    }

    /// The model has a list for the line as it is (`onDidSuggest`): the widget shows it
    /// with its first row under the keys, or Tab's best suggestion is put in.
    fn suggest_show(
        &mut self,
        path: &str,
        frozen: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let suggesting = &mut self.suggesting;
        let (Some(trigger), Some(model)) = (suggesting.trigger, suggesting.model.as_ref()) else {
            return;
        };
        let count = model.entries().len();
        if trigger.shy {
            let best = model.item(0).cloned();
            let at = suggesting.tab.take();
            let makes = best
                .as_ref()
                .is_some_and(|item| self.suggest_makes_edit(path, item, cx));
            if makes {
                self.suggest_put_in(0, true, window, cx);
            } else {
                self.suggest_cancel(false, cx);
                self.suggest_tab_typed(path, at, window, cx);
            }
            return;
        }
        suggesting.loading = None;
        cx.notify();
        if frozen && !matches!(suggesting.view, SuggestView::Empty | SuggestView::Hidden) {
            suggesting.view = SuggestView::Frozen;
            return;
        }
        if count == 0 {
            suggesting.view = if trigger.auto {
                SuggestView::Hidden
            } else {
                SuggestView::Empty
            };
            return;
        }
        suggesting.view = if frozen {
            SuggestView::Frozen
        } else {
            SuggestView::Open
        };
        suggesting.focused = 0;
        suggesting.list.scroll_to_item(0);
    }

    /// `SuggestModel.cancel`: nothing is asked for any more; the list goes unless it is
    /// being asked for `again`.
    pub(super) fn suggest_cancel(&mut self, again: bool, cx: &mut Context<Self>) {
        let suggesting = &mut self.suggesting;
        suggesting.quick = None;
        suggesting.ask = None;
        suggesting.trigger = None;
        suggesting.model = None;
        suggesting.asked = None;
        if !again {
            suggesting.loading = None;
            if suggesting.view != SuggestView::Hidden {
                suggesting.view = SuggestView::Hidden;
                cx.notify();
            }
        }
    }

    /// `makesTextEdit`: putting the item in changes the text. Only a list that came by
    /// typing can hold one that does not: what it would put in stands there already.
    fn suggest_makes_edit(&self, path: &str, item: &SuggestItem, cx: &App) -> bool {
        let Some(document) = self.documents.get(path) else {
            return false;
        };
        let state = document.editor.read(cx);
        let cursor = state.cursor();
        let typed = state
            .text()
            .slice(item.range.start.min(cursor)..cursor)
            .to_string();
        suggest::makes_text_edit(item, &typed)
    }

    // --- the keys -----------------------------------------------------------------------------

    /// The keys of the list and of a snippet's stops, taken before the editor's own.
    pub(super) fn suggest_keys(root: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
        root.capture_action(cx.listener(|this, _: &MoveDown, window, cx| {
            this.suggest_move_key(1, false, window, cx);
        }))
        .capture_action(cx.listener(|this, _: &MoveUp, window, cx| {
            this.suggest_move_key(-1, false, window, cx);
        }))
        .capture_action(cx.listener(|this, _: &MovePageDown, window, cx| {
            this.suggest_move_key(1, true, window, cx);
        }))
        .capture_action(cx.listener(|this, _: &MovePageUp, window, cx| {
            this.suggest_move_key(-1, true, window, cx);
        }))
        .capture_action(cx.listener(|this, action: &Enter, window, cx| {
            this.suggest_enter_key(action, window, cx);
        }))
        .capture_action(cx.listener(|this, _: &IndentInline, window, cx| {
            this.suggest_tab_key(false, window, cx);
        }))
        .capture_action(cx.listener(|this, _: &OutdentInline, window, cx| {
            this.suggest_tab_key(true, window, cx);
        }))
        .capture_action(cx.listener(|this, _: &Escape, window, cx| {
            this.suggest_escape_key(window, cx);
        }))
        .capture_action(cx.listener(|this, _: &Backspace, window, cx| {
            this.suggesting.deleting = this.suggest_target(window, cx).is_some();
        }))
        .capture_action(cx.listener(|this, _: &Undo, _, _| this.suggesting.history = true))
        .capture_action(cx.listener(|this, _: &Redo, _, _| this.suggesting.history = true))
    }

    /// The row under the keys of a list that shows rows of `path`.
    fn suggest_listed(&self, path: &str) -> Option<usize> {
        let suggesting = &self.suggesting;
        let listed = matches!(suggesting.view, SuggestView::Open | SuggestView::Frozen)
            && suggesting.path.as_deref() == Some(path);
        let count = suggesting.model.as_ref()?.entries().len();
        (listed && suggesting.focused < count).then_some(suggesting.focused)
    }

    /// Up, Down and the page keys walk a list of several rows, round its ends.
    fn suggest_move_key(
        &mut self,
        direction: isize,
        page: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = self.suggest_target(window, cx) else {
            return;
        };
        let Some(focused) = self.suggest_listed(&path) else {
            return;
        };
        let line_height = self
            .documents
            .get(&path)
            .and_then(|document| document.editor.read(cx).line_height())
            .map_or(18., f32::from);
        let suggesting = &mut self.suggesting;
        let count = suggesting.model.as_ref().map_or(0, |m| m.entries().len());
        if count < 2 {
            return;
        }
        suggesting.focused = if page {
            let rows = (f32::from(suggesting.list.bounds().size.height) / line_height) as isize;
            (focused as isize + direction * (rows - 1).max(1)).clamp(0, count as isize - 1) as usize
        } else {
            (focused as isize + direction).rem_euclid(count as isize) as usize
        };
        suggesting.list.scroll_to_item(suggesting.focused);
        cx.stop_propagation();
        cx.notify();
    }

    /// Enter puts the row in when that changes the text; with Shift whenever a row is
    /// under the keys.
    fn suggest_enter_key(&mut self, action: &Enter, window: &mut Window, cx: &mut Context<Self>) {
        if action.secondary {
            return;
        }
        let Some(path) = self.suggest_target(window, cx) else {
            return;
        };
        let Some(focused) = self.suggest_listed(&path) else {
            return;
        };
        if !action.shift && !self.suggest_enter_accepts(&path, focused, cx) {
            return;
        }
        cx.stop_propagation();
        self.suggest_put_in(focused, !action.shift, window, cx);
    }

    fn suggest_enter_accepts(&self, path: &str, row: usize, cx: &App) -> bool {
        let suggesting = &self.suggesting;
        let auto = suggesting.trigger.is_some_and(|trigger| trigger.auto);
        let item = suggesting.model.as_ref().and_then(|model| model.item(row));
        item.is_some_and(|item| !auto || self.suggest_makes_edit(path, item, cx))
    }

    /// Tab puts the row under the keys in, else goes to the snippet's next stop, else puts
    /// the next row in the place of the one that just went in, else at the end of a word
    /// asks for the best suggestion (`tabCompletion`). Shift+Tab goes to the stop before,
    /// or puts the row in, or the row before the one that just went in.
    fn suggest_tab_key(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.suggesting.passing) {
            return;
        }
        let Some(path) = self.suggest_target(window, cx) else {
            return;
        };
        let listed = self.suggest_listed(&path);
        let Some(document) = self.documents.get(&path) else {
            return;
        };
        let stops = document.snippet.as_ref().map(|mode| {
            (
                !mode.session.is_at_first(),
                !mode.session.is_at_last(),
                mode.session.active_choice().is_some(),
            )
        });
        if back {
            if let Some((true, _, choice)) = stops
                && (choice || listed.is_none())
            {
                cx.stop_propagation();
                self.snippet_step(&path, Some(false), window, cx);
            } else if let Some(row) = listed {
                cx.stop_propagation();
                self.suggest_accept(row, window, cx);
            } else if stops.is_none() && self.suggest_alternative(&path, false, window, cx) {
                cx.stop_propagation();
            }
            return;
        }
        if let Some(row) = listed {
            cx.stop_propagation();
            self.suggest_put_in(row, true, window, cx);
        } else if let Some((_, true, _)) = stops {
            cx.stop_propagation();
            self.snippet_step(&path, Some(true), window, cx);
        } else if stops.is_none() && self.suggest_alternative(&path, true, window, cx) {
            cx.stop_propagation();
        } else if let Some(document) = self.documents.get(&path)
            && stops.is_none()
            && document.sr.is_some()
            && self.options.source.available()
        {
            let state = document.editor.read(cx);
            let (selection, cursor) = (state.selected_range(), state.cursor());
            let (_, line, _, column) = line_at(state.text(), cursor);
            let at_end = selection.is_empty()
                && Words::Sr
                    .at(&line, column)
                    .is_some_and(|word| word.end == column);
            if at_end {
                cx.stop_propagation();
                self.suggesting.tab = Some(cursor);
                let trigger = Trigger {
                    auto: false,
                    shy: true,
                };
                self.suggest_trigger(&path, trigger, false, window, cx);
            }
        }
    }

    /// No suggestion came for Tab: a tab is typed, if the cursor is where it was.
    fn suggest_tab_typed(
        &mut self,
        path: &str,
        at: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cursor = self
            .documents
            .get(path)
            .map(|document| document.editor.read(cx).cursor());
        if at.is_some() && cursor == at && self.suggest_target(window, cx).is_some() {
            self.suggesting.passing = true;
            window.dispatch_action(Box::new(IndentInline), cx);
        }
    }

    /// Escape closes the list; without one it leaves the snippet.
    fn suggest_escape_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.suggest_target(window, cx) else {
            return;
        };
        if self.suggesting.view != SuggestView::Hidden {
            cx.stop_propagation();
            self.suggest_cancel(false, cx);
        } else if let Some(document) = self.documents.get_mut(&path)
            && document.snippet.take().is_some()
        {
            cx.stop_propagation();
            // Back to the one cursor.
            document.editor.update(cx, |state, cx| {
                let primary = state.selections().swap_remove(0);
                state.set_selections(vec![primary], cx);
            });
            cx.notify();
        }
    }

    /// Ctrl+Space: ask for the list, or with one on screen show more of its row.
    pub(super) fn suggest_by_hand(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(path) = self.suggest_target(window, cx) else {
            return false;
        };
        if self.suggest_listed(&path).is_some() {
            self.suggesting.details = !self.suggesting.details;
            cx.notify();
            return true;
        }
        if self.documents.get(&path).is_none_or(|doc| doc.sr.is_none()) {
            return false;
        }
        let trigger = Trigger {
            auto: false,
            shy: false,
        };
        self.suggest_trigger(&path, trigger, false, window, cx);
        true
    }

    // --- putting in ---------------------------------------------------------------------------

    /// `_insertSuggestion`: the row's text goes in as a snippet over what was typed of it
    /// (and what its edit names after the cursor), and the list goes.
    pub(super) fn suggest_accept(
        &mut self,
        row: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.suggest_put_in(row, false, window, cx);
    }

    /// The same, and with `keep` the other rows stay at hand: Tab then puts the next one
    /// in its place, Shift+Tab the one before (`SuggestAlternatives`), until the cursor
    /// goes elsewhere.
    fn suggest_put_in(
        &mut self,
        row: usize,
        keep: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let suggesting = &mut self.suggesting;
        let (Some(path), Some(model)) = (suggesting.path.clone(), suggesting.model.take()) else {
            return;
        };
        let suffix = suggesting.asked.as_ref().map(|asked| asked.suffix);
        self.suggest_cancel(false, cx);
        let (Some(item), Some(document)) = (model.item(row).cloned(), self.documents.get(&path))
        else {
            return;
        };
        if !self.options.source.available() {
            return;
        }
        let editor = document.editor.clone();
        let (before, selections) = {
            let state = editor.read(cx);
            (state.text().clone(), state.selections())
        };
        self.suggest_insert(&path, &item, model.position(), suffix, window, cx);
        self.suggesting.alternatives = (keep && model.entries().len() > 1).then(|| {
            let state = editor.read(cx);
            Alternatives {
                path,
                model,
                suffix,
                index: row,
                before,
                selections,
                after: state.text().clone(),
                cursor: state.cursor(),
            }
        });
    }

    /// Write a suggestion at the cursor of a list that was asked for at `anchor`, with
    /// `suffix` bytes of the line after it.
    fn suggest_insert(
        &mut self,
        path: &str,
        item: &SuggestItem,
        anchor: usize,
        suffix: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(document) = self.documents.get(path) else {
            return;
        };
        let (cursor, after_now) = {
            let state = document.editor.read(cx);
            let cursor = state.cursor();
            let (_, line, _, column) = line_at(state.text(), cursor);
            (cursor, line.len() - column)
        };
        // What came to stand after the cursor since the list was asked for goes too.
        let grown = suffix.map_or(0, |suffix| after_now.saturating_sub(suffix));
        let before = cursor.saturating_sub(item.range.start);
        let after = item.range.end.saturating_sub(anchor) + grown;
        let template = if item.snippet {
            item.insert_text.clone()
        } else {
            snippet::escape(&item.insert_text)
        };
        let fit = !item.keep_whitespace;
        self.snippet_insert(path, &template, (before, after), fit, window, cx);
        if item.next_stop {
            self.snippet_step(path, Some(true), window, cx);
        }
    }

    /// Tab and Shift+Tab after a suggestion went in: the text is as it was before, and
    /// the next row of that list, or the one before, goes in instead. False when no
    /// other row is at hand.
    fn suggest_alternative(
        &mut self,
        path: &str,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(mut kept) = self.suggesting.alternatives.take() else {
            return false;
        };
        let Some(document) = self.documents.get(path).filter(|_| kept.path == path) else {
            return false;
        };
        let editor = document.editor.clone();
        let untouched = {
            let state = editor.read(cx);
            state.cursor() == kept.cursor && *state.text() == kept.after
        };
        let count = kept.model.entries().len();
        if !untouched || count < 2 || !self.options.source.available() {
            return false;
        }
        let index = (kept.index + count + if forward { 1 } else { count - 1 }) % count;
        let Some(item) = kept.model.item(index).cloned() else {
            return false;
        };
        // A suggestion changes the lines its cursors are on, and no other.
        let first = kept.selections.iter().map(|(range, _)| range.start).min();
        let last = kept.selections.iter().map(|(range, _)| range.end).max();
        let (Some(first), Some(last)) = (first, last) else {
            return false;
        };
        let start = line_at(&kept.before, first).2;
        let end = {
            let (_, line, start, _) = line_at(&kept.before, last);
            start + line.len()
        };
        let tail = kept.before.len() - end;
        let was = kept.before.slice(start..end).to_string();
        replace_ranges(
            &editor,
            &[(start..kept.after.len() - tail, was)],
            window,
            cx,
        );
        editor.update(cx, |state, cx| {
            state.set_selections(kept.selections.clone(), cx)
        });
        self.suggest_insert(path, &item, kept.model.position(), kept.suffix, window, cx);
        // Its stops know the text as it is now: the step back is not theirs to follow.
        if let Some(mode) = self
            .documents
            .get_mut(path)
            .and_then(|document| document.snippet.as_mut())
        {
            mode.own.insert(0, kept.before.len());
        }
        let state = editor.read(cx);
        kept.index = index;
        kept.after = state.text().clone();
        kept.cursor = state.cursor();
        self.suggesting.alternatives = Some(kept);
        true
    }

    /// `SnippetController2.insert`: write a snippet at every cursor, over `before` and
    /// `after` bytes around it, and go to its first stop. Inside a snippet it becomes
    /// part of that one.
    pub(super) fn snippet_insert(
        &mut self,
        path: &str,
        template: &str,
        (before, after): (usize, usize),
        adjust: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(document) = self.documents.get_mut(path) else {
            return;
        };
        let editor = document.editor.clone();
        let indent = Indent {
            size: document.tab_size.max(1),
            insert_spaces: !document.hard_tabs,
        };
        let (text, selections) = {
            let state = editor.read(cx);
            (state.text().clone(), state.selections())
        };
        let merging = document.snippet.is_some();
        let slice = |range: &Range<usize>| text.slice(range.clone()).to_string();
        let position = |(range, reversed): &(Range<usize>, bool)| {
            if *reversed { range.start } else { range.end }
        };
        // The line of an offset: where it starts and ends, and its text.
        let line_of = |offset: usize| {
            let (_, line, start, _) = line_at(&text, offset);
            (start, start + line.len(), line)
        };
        let first_ink = |offset: usize| {
            let line = line_of(offset).2;
            line.len() - line.trim_start().len()
        };
        // Around a cursor, on its line. The other cursors take as much as the first only
        // where the same text stands.
        let reach_before = |selection: &(Range<usize>, bool)| {
            if before == 0 {
                return selection.0.clone();
            }
            let at = position(selection);
            at.saturating_sub(before).max(line_of(at).0)..at
        };
        let reach_after = |selection: &(Range<usize>, bool)| {
            if after == 0 {
                return selection.0.clone();
            }
            let at = position(selection);
            at..(at + after).min(line_of(at).1)
        };
        let first_before = slice(&reach_before(&selections[0]));
        let first_after = slice(&reach_after(&selections[0]));
        let primary_ink = first_ink(position(&selections[0]));
        let clipboard = cx.read_from_clipboard().and_then(|item| item.text());
        let mut order: Vec<usize> = (0..selections.len()).collect();
        order.sort_by_key(|index| selections[*index].0.start);
        let mut written: Vec<Option<(Range<usize>, Snippet, String)>> =
            vec![None; selections.len()];
        for index in &order {
            let selection = &selections[*index];
            let mut reach = (reach_before(selection), reach_after(selection));
            if slice(&reach.0) != first_before {
                reach.0 = selection.0.clone();
            }
            if slice(&reach.1) != first_after {
                reach.1 = selection.0.clone();
            }
            let range = reach.0.start..reach.1.end.max(reach.0.start);
            let mut parsed = Snippet::parse(template, true, merging);
            let (line_start, _, line) = line_of(range.start);
            let leading =
                snippet::leading_whitespace(&line[..range.start - line_start]).to_string();
            let fit = adjust || (*index > 0 && primary_ink != first_ink(position(selection)));
            parsed.adjust_whitespace(&leading, indent, fit);
            let (row, current_line, _, column) = line_at(&text, selection.0.start);
            parsed.resolve_variables(&Variables {
                selected: Some(slice(&selection.0)),
                selected_multiline: slice(&selection.0).contains('\n'),
                line_leading: snippet::leading_whitespace(&current_line[..column]).to_string(),
                current_word: Words::Sr
                    .at(&current_line, column)
                    .map(|word| current_line[word].to_string()),
                current_line,
                line: row,
                cursor: *index,
                path: path.to_string(),
                clipboard: clipboard.clone(),
                line_comment: Some("#".to_string()),
                block_comment: None,
                now: Some(clock()),
                random: Some(f64::from(clock().millisecond) / 1000.),
            });
            written[*index] = Some((range, parsed, leading));
        }
        let written: Vec<(Range<usize>, Snippet, String)> = written.into_iter().flatten().collect();
        // Where each snippet stands once all are written.
        let mut starts = vec![0usize; written.len()];
        let mut shift = 0isize;
        for index in &order {
            let (range, parsed, _) = &written[*index];
            starts[*index] = (range.start as isize + shift) as usize;
            shift += parsed.text().len() as isize - range.len() as isize;
        }
        let length = (text.len() as isize + shift) as usize;
        let edits: Vec<(Range<usize>, String)> = written
            .iter()
            .map(|(range, parsed, _)| (range.clone(), parsed.text()))
            .collect();
        let snippets: Vec<OneSnippet> = written
            .iter()
            .zip(&starts)
            .map(|((_, parsed, leading), start)| OneSnippet::new(parsed, *start, leading.clone()))
            .collect();
        let ends: Vec<Range<usize>> = edits
            .iter()
            .zip(&starts)
            .map(|((_, written), start)| start + written.len()..start + written.len())
            .collect();
        replace_ranges(&editor, &edits, window, cx);
        let Some(document) = self.documents.get_mut(path) else {
            return;
        };
        let selections = if let Some(mode) = document.snippet.as_mut() {
            // The stops of the snippet around move with the edits, the last one first.
            for index in order.iter().rev() {
                let (range, written) = &edits[*index];
                mode.session
                    .apply_edit(range.start, range.end, written.len());
            }
            mode.own.push(length);
            let trivial = snippets[0].is_trivial();
            if !trivial {
                mode.session.merge(snippets);
            }
            if mode.session.has_placeholder() && !trivial {
                mode.steps += 1;
                mode.session.step(None)
            } else {
                ends
            }
        } else {
            let mut mode = SnippetMode {
                session: Session::new(snippets),
                before: text.clone(),
                own: vec![length],
                steps: 0,
                offered: None,
            };
            let selections = if mode.session.has_placeholder() {
                mode.session.step(Some(true))
            } else {
                ends
            };
            document.snippet = Some(mode);
            selections
        };
        editor.update(cx, |state, cx| {
            let selections = selections.into_iter().map(|range| (range, false)).collect();
            state.set_selections(selections, cx);
        });
        self.snippet_update(path, cx);
        self.suggest_look(path, window, cx);
    }

    /// Tab and Shift+Tab in a snippet: what the stops being left turn their text into is
    /// written, and the next stops are selected.
    pub(super) fn snippet_step(
        &mut self,
        path: &str,
        forward: Option<bool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(document) = self.documents.get_mut(path) else {
            return;
        };
        let editor = document.editor.clone();
        let indent = Indent {
            size: document.tab_size.max(1),
            insert_spaces: !document.hard_tabs,
        };
        let Some(mode) = document.snippet.as_mut() else {
            return;
        };
        let text = editor.read(cx).text().clone();
        let mut edits: Vec<(Range<usize>, String)> = Vec::new();
        for one in mode.session.snippets() {
            for (range, transform) in one.transforms() {
                let value = text.slice(range.clone()).to_string();
                let turned = transform
                    .resolve(&value)
                    .replace("\r\n", "\n")
                    .replace('\r', "\n");
                let mut lines = turned.split('\n');
                let mut written = lines.next().unwrap_or("").to_string();
                for line in lines {
                    written.push('\n');
                    written.push_str(&indent.normalize(&format!("{}{line}", one.leading())));
                }
                edits.push((range, written));
            }
        }
        if !edits.is_empty() {
            edits.sort_by_key(|(range, _)| range.start);
            let mut length = text.len() as isize;
            for (range, written) in edits.iter().rev() {
                mode.session
                    .apply_edit(range.start, range.end, written.len());
                length += written.len() as isize - range.len() as isize;
            }
            mode.own.push(length as usize);
            replace_ranges(&editor, &edits, window, cx);
        }
        mode.steps += 1;
        let selections = mode.session.step(forward);
        editor.update(cx, |state, cx| {
            let selections = selections.into_iter().map(|range| (range, false)).collect();
            state.set_selections(selections, cx);
        });
        self.snippet_update(path, cx);
        self.suggest_look(path, window, cx);
    }

    /// `_updateState`: a snippet is left when undoing came back to the text before it,
    /// when it has no stop, at its last stop, and when a cursor is outside its stops.
    fn snippet_update(&mut self, path: &str, cx: &mut Context<Self>) {
        let Some(document) = self.documents.get_mut(path) else {
            return;
        };
        let Some(mode) = document.snippet.as_ref() else {
            return;
        };
        let state = document.editor.read(cx);
        let text = state.text();
        let selections: Vec<Range<usize>> = state
            .selections()
            .into_iter()
            .map(|(range, _)| range)
            .collect();
        let undone = text.len() == mode.before.len() && *text == mode.before;
        if undone
            || !mode.session.has_placeholder()
            || mode.session.is_at_last()
            || !mode.session.within_placeholders(&selections)
        {
            document.snippet = None;
        }
        cx.notify();
    }

    /// `_handleChoice`: a stop with a choice became the one the keys are on: its options
    /// are offered.
    fn snippet_choice(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mode) = self
            .documents
            .get_mut(path)
            .and_then(|document| document.snippet.as_mut())
        else {
            return;
        };
        if mode.session.active_choice().is_none() {
            mode.offered = None;
            return;
        }
        if mode.offered == Some(mode.steps) {
            return;
        }
        mode.offered = Some(mode.steps);
        let trigger = Trigger {
            auto: false,
            shy: false,
        };
        self.suggest_trigger(path, trigger, false, window, cx);
    }

    // --- what tests and scenes ask ------------------------------------------------------------

    /// What the list shows.
    pub fn suggest_view(&self) -> SuggestView {
        self.suggesting.view
    }

    /// The labels of the list's rows, and the row the keys are on.
    pub fn suggest_rows(&self) -> Option<(Vec<String>, usize)> {
        let suggesting = &self.suggesting;
        if !matches!(suggesting.view, SuggestView::Open | SuggestView::Frozen) {
            return None;
        }
        let model = suggesting.model.as_ref()?;
        let labels = (0..model.entries().len())
            .filter_map(|row| model.item(row).map(|item| item.label.clone()))
            .collect();
        Some((labels, suggesting.focused))
    }

    /// What stands beside the list while it shows more of the row the keys are on: what
    /// the row tells in short, and at length.
    pub fn suggest_told(&self) -> Option<(Option<String>, Option<String>)> {
        let suggesting = &self.suggesting;
        let path = suggesting.path.as_deref()?;
        let item = suggesting
            .model
            .as_ref()?
            .item(self.suggest_listed(path)?)?;
        let more = item.documentation.is_some()
            || item
                .detail
                .as_ref()
                .is_some_and(|detail| *detail != item.label);
        (suggesting.details && more).then(|| (item.detail.clone(), item.documentation.clone()))
    }

    /// The stops of the snippet the file in front is in: where each is, and whether it
    /// is the last one.
    pub fn snippet_stops(&self) -> Vec<(Range<usize>, bool)> {
        self.options
            .active_path
            .as_ref()
            .and_then(|path| self.documents.get(path))
            .and_then(|document| document.snippet.as_ref())
            .map(|mode| {
                mode.session
                    .snippets()
                    .iter()
                    .flat_map(OneSnippet::painted)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Write a snippet at the cursors of the file in front, fitted to their lines, and go
    /// to its first stop (Monaco's "Insert Snippet").
    pub fn insert_snippet(&mut self, template: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = self.options.active_path.clone() {
            self.snippet_insert(&path, template, (0, 0), true, window, cx);
        }
    }

    /// Give the text of the file in front the keyboard, with the cursor at `offset`.
    pub fn place_cursor(&mut self, offset: usize, window: &mut Window, cx: &mut Context<Self>) {
        let document = self
            .options
            .active_path
            .as_ref()
            .and_then(|path| self.documents.get(path));
        if let Some(document) = document {
            document.editor.update(cx, |state, cx| {
                state.focus(window, cx);
                state.set_selections(vec![(offset..offset, false)], cx);
            });
        }
    }

    /// Put the cursor of the file in front at `offset` and ask for the list by hand.
    pub fn suggest_at(&mut self, offset: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.place_cursor(offset, window, cx);
        let Some(path) = self.options.active_path.clone() else {
            return;
        };
        let trigger = Trigger {
            auto: false,
            shy: false,
        };
        self.suggest_trigger(&path, trigger, false, window, cx);
    }

    // --- on screen ----------------------------------------------------------------------------

    /// The stops of a snippet behind the text: each a box in the stop's color, the last
    /// one a frame (`snippet-placeholder`, `finish-snippet-placeholder`).
    pub(super) fn snippet_layer(
        &self,
        document: &Document,
        frame: EditorFrame,
        line_count: usize,
        app: &'static muxus_ui::theme::AppTheme,
    ) -> Option<AnyElement> {
        let mode = document.snippet.as_ref()?;
        let stops: Vec<(Range<usize>, bool)> = mode
            .session
            .snippets()
            .iter()
            .flat_map(OneSnippet::painted)
            .collect();
        let editor = document.editor.clone();
        let right = document.minimap_room.get() + RULER_WIDTH;
        let colors = WidgetColors::for_theme(app);
        Some(
            canvas(
                |_, _, _| {},
                move |bounds, (), window, cx| {
                    let left = content_left(&frame, line_count, window);
                    let state = editor.read(cx);
                    let text = state.text();
                    let room = Bounds::from_corners(
                        point(bounds.origin.x + px(left), bounds.origin.y),
                        point(
                            bounds.origin.x + bounds.size.width - px(right),
                            bounds.bottom(),
                        ),
                    );
                    let mut boxes = Vec::new();
                    for (range, last) in &stops {
                        // Line by line: a stop may run over several.
                        let mut start = range.start.min(text.len());
                        let end = range.end.min(text.len());
                        loop {
                            let (_, line, line_start, _) = line_at(text, start);
                            let stop = end.min(line_start + line.len());
                            let from = state.range_to_bounds(&(start..start));
                            let to = state.range_to_bounds(&(stop..stop));
                            if let (Some(from), Some(to)) = (from, to) {
                                let width = (to.origin.x - from.origin.x).max(px(2.));
                                boxes.push((
                                    Bounds::new(from.origin, size(width, from.size.height)),
                                    *last,
                                ));
                            }
                            if stop >= end {
                                break;
                            }
                            start = stop + 1;
                        }
                    }
                    window.with_content_mask(Some(ContentMask { bounds: room }), |window| {
                        for (place, last) in boxes {
                            if last {
                                window.paint_quad(outline(
                                    place,
                                    colors.snippet_final_stop,
                                    muxus_ui::gpui_kit::BorderStyle::Solid,
                                ));
                            } else {
                                window.paint_quad(fill(place, colors.snippet_stop));
                            }
                        }
                    });
                },
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .into_any_element(),
        )
    }

    /// The list at the cursor of the file in front: under its line where the rows fit or
    /// there is more room than above, else over it.
    pub(super) fn render_suggest(
        &self,
        app: &'static muxus_ui::theme::AppTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let suggesting = &self.suggesting;
        if suggesting.view == SuggestView::Hidden {
            return None;
        }
        let path = self.options.active_path.as_ref()?;
        if suggesting.path.as_ref() != Some(path) {
            return None;
        }
        let document = self.documents.get(path)?;
        let state = document.editor.read(cx);
        let cursor = state.cursor();
        let caret = state.range_to_bounds(&(cursor..cursor))?;
        let row_height = state.line_height().map_or(18., f32::from);
        let colors = WidgetColors::for_theme(app);
        let viewport = window.viewport_size();
        let (window_width, window_height) = (f32::from(viewport.width), f32::from(viewport.height));
        let (caret_top, caret_left) = (f32::from(caret.origin.y), f32::from(caret.origin.x));
        let caret_bottom = caret_top + row_height;
        let frozen = suggesting.view == SuggestView::Frozen;
        let message = match suggesting.view {
            SuggestView::Loading => Some(LOADING),
            SuggestView::Empty => Some(NO_SUGGESTIONS),
            _ => None,
        };
        let (width, height, above, body, told) = if let Some(message) = message {
            let body = div()
                .size_full()
                .pl(px(22.))
                .flex()
                .items_center()
                .child(message)
                .into_any_element();
            (WIDTH / 2., row_height, false, body, None)
        } else {
            let model = suggesting.model.as_ref()?;
            let count = model.entries().len();
            let status = row_height;
            let full = status + count as f32 * row_height + 2.;
            let below_room = (window_height - caret_bottom - VERTICAL_ROOM).min(full);
            let above_room = (caret_top - VERTICAL_ROOM).min(full);
            let most = (above_room.max(below_room) + 2.).min(full);
            let wanted = (status + SHOWN_ROWS as f32 * row_height)
                .max(row_height + status)
                .min(most);
            let above = wanted > below_room && above_room > below_room;
            let height = wanted.min(if above { above_room } else { below_room });
            let width = WIDTH.min(window_width - 2. - 2. * HORIZONTAL_ROOM);
            let mut list = div()
                .id("suggest-list")
                .flex_none()
                .h(px(height - status))
                .overflow_y_scroll()
                .track_scroll(&suggesting.list)
                .flex()
                .flex_col();
            for row in 0..count {
                let Some(item) = model.item(row) else {
                    continue;
                };
                let focused = row == suggesting.focused;
                let ink = if focused {
                    colors.suggest_selected_foreground
                } else {
                    colors.suggest_foreground
                };
                let highlight = HighlightStyle {
                    color: Some(if focused {
                        colors.suggest_focus_highlight
                    } else {
                        colors.suggest_highlight
                    }),
                    font_weight: (!frozen).then_some(FontWeight::BOLD),
                    ..HighlightStyle::default()
                };
                let matches: Vec<_> = model
                    .matches(row)
                    .into_iter()
                    .map(|range| (range, highlight))
                    .collect();
                let glyph = if focused {
                    ink
                } else {
                    match suggest::tone(item.kind) {
                        Tone::Plain => colors.symbol,
                        Tone::Class => colors.symbol_class,
                        Tone::Field => colors.symbol_field,
                        Tone::Method => colors.symbol_method,
                    }
                };
                let mut main = div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .pl(px(2.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .overflow_hidden()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .overflow_hidden()
                            .child(div().flex_none().mr(px(4.)).child(icon(
                                suggest::icon(item.kind),
                                16.,
                                glyph,
                            )))
                            .child(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .child(
                                        StyledText::new(item.label.clone())
                                            .with_highlights(matches),
                                    ),
                            ),
                    );
                // What the row has to tell stands on it while the keys are on it.
                if let Some(detail) = item
                    .detail
                    .as_ref()
                    .filter(|_| focused && !suggesting.details)
                {
                    let mut told = div()
                        .min_w_0()
                        .max_w(relative(0.7))
                        .ml(px(0.85 * 13. * 1.1))
                        .text_size(px(0.85 * 13.))
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child(detail.replace(['\r', '\n'], ""));
                    told.style().flex_shrink = Some(4.);
                    main = main.child(told);
                }
                let mut line = div()
                    .id(("suggest-row", row))
                    .debug_selector(move || format!("suggest-row-{row}"))
                    .flex_none()
                    .h(px(row_height))
                    .pr(px(10.))
                    .flex()
                    .cursor_pointer()
                    .text_color(ink)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                            this.suggest_accept(row, window, cx);
                        }),
                    )
                    .child(main);
                if focused {
                    line = line.bg(colors.suggest_selected_background);
                }
                list = list.child(line);
            }
            let focused = model.item(suggesting.focused);
            let makes = suggesting.trigger.is_none_or(|trigger| !trigger.auto)
                || focused.is_some_and(|item| self.suggest_makes_edit(path, item, cx));
            let more = focused.is_some_and(|item| {
                item.documentation.is_some()
                    || item
                        .detail
                        .as_ref()
                        .is_some_and(|detail| *detail != item.label)
            });
            let mut bar = div()
                .flex_none()
                .w_full()
                .h(px(row_height))
                .px(px(4.))
                .border_t_1()
                .border_color(colors.suggest_border)
                .flex()
                .items_center()
                .justify_between()
                .overflow_hidden()
                .font_family(fonts::UI)
                .text_size(px(11.))
                .text_color(colors.suggest_status)
                .child(div().px(px(3.)).child(if makes {
                    "Insert (\u{23ce})"
                } else {
                    "Insert (Tab)"
                }));
            if more {
                bar = bar.child(
                    div()
                        .id("suggest-more")
                        .px(px(3.))
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                window.prevent_default();
                                cx.stop_propagation();
                                this.suggesting.details = !this.suggesting.details;
                                cx.notify();
                            }),
                        )
                        .child(if suggesting.details {
                            "Show Less (Ctrl+Space)"
                        } else {
                            "Show More (Ctrl+Space)"
                        }),
                );
            }
            let body = div()
                .size_full()
                .flex()
                .flex_col()
                .child(list)
                .child(bar)
                .into_any_element();
            let told = focused
                .filter(|_| suggesting.details && more)
                .map(|item| (item.detail.clone(), item.documentation.clone()));
            (width, height, above, body, told)
        };
        let left = caret_left
            .min(window_width - (width + 2. + HORIZONTAL_ROOM))
            .max(0.);
        let top = if above {
            caret_top - (height + 2.)
        } else {
            caret_bottom
        };
        let widget = div()
            .id("suggest-widget")
            .debug_selector(|| "suggest-widget".to_string())
            .occlude()
            .w(px(width + 2.))
            .h(px(height + 2.))
            .border_1()
            .border_color(colors.suggest_border)
            .bg(colors.suggest_background)
            .shadow(vec![BoxShadow {
                color: MonacoColors::for_theme(app).widget_shadow,
                offset: point(px(0.), px(2.)),
                blur_radius: px(8.),
                spread_radius: px(0.),
                inset: false,
            }])
            .font_family(fonts::MONO)
            .text_size(px(13.))
            .line_height(px(row_height))
            .text_color(colors.suggest_foreground)
            .child(body);
        let list = deferred(
            anchored()
                .position(point(px(left), px(top)))
                .snap_to_window()
                .child(widget),
        )
        .with_priority(1);
        // What the row has to tell, beside the list: right of it where that fits, else
        // left of it, else under or over it (`SuggestDetailsOverlay`).
        let details = told.map(|(detail, documentation)| {
            let (right, bottom) = (left + width + 2., top + height + 2.);
            let measured = f32::from(suggesting.details_box.get().size.height);
            let east = window_width - (right + 1. + HORIZONTAL_ROOM) - DETAILS_WIDTH;
            let west = left - 1. - HORIZONTAL_ROOM - DETAILS_WIDTH;
            let vertical = if above {
                top - VERTICAL_ROOM - measured
            } else {
                window_height - bottom - VERTICAL_ROOM - measured
            };
            let beside = east >= 0. || west >= 0. || east.max(west) >= vertical;
            let (x, pane_width) = if !beside {
                (left, width - 2.)
            } else if east >= 0. || east >= west {
                (right - 1., DETAILS_WIDTH)
            } else {
                (
                    (left - DETAILS_WIDTH - 1.).max(HORIZONTAL_ROOM),
                    DETAILS_WIDTH,
                )
            };
            // Level with the top of a list under the line; with the bottom of one over
            // it once it is the taller of the two.
            let (corner, y, room) = if !beside && above {
                (Anchor::BottomLeft, top + 1., top - VERTICAL_ROOM)
            } else if !beside {
                (
                    Anchor::TopLeft,
                    bottom - 1.,
                    window_height - bottom - VERTICAL_ROOM,
                )
            } else if above && measured > height + 2. {
                (Anchor::BottomLeft, bottom, bottom - 2. - VERTICAL_ROOM)
            } else {
                (
                    Anchor::TopLeft,
                    top,
                    window_height - top - 2. - VERTICAL_ROOM,
                )
            };
            let both = detail.is_some() && documentation.is_some();
            let code = StyleRefinement::default()
                .font_family(fonts::MONO)
                .bg(colors.code_background)
                .rounded(px(3.))
                .px(px(13. * 0.4));
            let pane = div()
                .id("suggest-details")
                .debug_selector(|| "suggest-details".to_string())
                .occlude()
                .relative()
                .w(px(pane_width + 2.))
                .min_h(px(2. * row_height + 2.))
                .max_h(px(room.max(2. * row_height) + 2.))
                .overflow_y_scroll()
                .border_1()
                .border_color(colors.suggest_border)
                .bg(colors.suggest_background)
                .text_color(colors.suggest_foreground)
                .text_size(px(13.))
                .line_height(px(row_height))
                .child(box_probe(suggesting.details_box.clone()))
                .children(detail.map(|detail| {
                    // Capped as Monaco caps it.
                    let detail = match detail.char_indices().nth(100_000) {
                        Some((cut, _)) => format!("{}…", &detail[..cut]),
                        None => detail,
                    };
                    div()
                        .mr(px(24.))
                        .pt(px(4.))
                        .pb(px(if both { 12. } else { 4. }))
                        .pl(px(5.))
                        .opacity(0.7)
                        .font_family(fonts::MONO)
                        .child(detail)
                }))
                .children(documentation.map(|told| {
                    div().px(px(5.)).py(px(4.)).font_family(fonts::UI).child(
                        TextView::markdown("suggest-details-docs", told)
                            .inline_code_style(code)
                            .selectable(false),
                    )
                }))
                .child(
                    div()
                        .id("suggest-details-close")
                        .absolute()
                        .top(px(6.))
                        .right(px(2.))
                        .size(px(row_height))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                window.prevent_default();
                                cx.stop_propagation();
                                this.suggesting.details = false;
                                cx.notify();
                            }),
                        )
                        .child(icon("CodiconClose", 14., colors.suggest_foreground)),
                );
            deferred(
                anchored()
                    .anchor(corner)
                    .position(point(px(x), px(y)))
                    .snap_to_window()
                    .child(pane),
            )
            .with_priority(2)
        });
        Some(div().child(list).children(details).into_any_element())
    }
}
