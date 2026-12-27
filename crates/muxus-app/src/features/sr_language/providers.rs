//! The editor's side of srpls (`client/src/editor/sr-language/providers.ts`): a file in SR OS
//! or SR Linux mode is mirrored to the language server, and its completions, descriptions,
//! highlighting and problems come back through here.
//!
//! srpls counts a position's `character` in UTF-8 bytes of its line, which is how the editor
//! counts a column too.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use lsp_types::{
    CompletionContext, CompletionResponse, Hover, HoverContents, MarkupContent, MarkupKind,
};
use muxus_core::sr_language::{SrDiagnostic, SrLanguageCall, SrLanguageId, SrPosition};
use muxus_ui::gpui_kit::base::input::{
    CompletionProvider, EditorState, HighlightStyleResolver, HoverProvider, Point, Rope, RopeExt,
    TextDecoration, TextDecorationCollection,
};
use muxus_ui::gpui_kit::{App, Entity, HighlightStyle, Task, Window};
use muxus_ui::syntax::MonacoTokens;
use serde_json::Value;

use super::connection::SrLanguageStore;
use crate::features::sftp::editor::markers::{Marker, Severity};
use crate::features::sftp::editor::outline::{Place, Symbol};
use crate::features::sftp::editor::suggest::{self, SuggestItem, Words};

/// The token types srpls 0.1.8 declares, used until a running server names its own.
pub const DEFAULT_TOKEN_TYPES: [&str; 7] = [
    "keyword", "type", "property", "string", "number", "string", "comment",
];
/// How long after a change the highlighting is asked for again.
pub const TOKENS_DELAY: Duration = Duration::from_millis(300);

/// Where the language server counts `offset`.
pub fn server_position(text: &Rope, offset: usize) -> SrPosition {
    let point = text.offset_to_point(offset.min(text.len()));
    SrPosition {
        line: point.row as u32,
        character: point.column as u32,
    }
}

/// The byte offset of a position the language server named: within its line, and never
/// inside a character.
pub fn offset_at(text: &Rope, position: SrPosition) -> usize {
    let row = position.line as usize;
    if row >= text.lines_len() {
        return text.len();
    }
    let line = text.slice_line(row).to_string();
    let line = line.trim_end_matches(['\n', '\r']);
    let mut column = (position.character as usize).min(line.len());
    while !line.is_char_boundary(column) {
        column -= 1;
    }
    text.point_to_offset(Point::new(row, column))
}

/// The problems srpls found, as the editor keeps them: an error, a warning, a hint, and
/// anything else an info.
pub fn markers(diagnostics: &[SrDiagnostic], text: &Rope) -> Vec<Marker> {
    diagnostics
        .iter()
        .map(|diagnostic| {
            let start = offset_at(text, diagnostic.range.start);
            let end = offset_at(text, diagnostic.range.end).max(start);
            Marker {
                range: start..end,
                message: diagnostic.message.clone().into(),
                severity: match diagnostic.severity {
                    Some(1) => Severity::Error,
                    Some(2) => Severity::Warning,
                    Some(4) => Severity::Hint,
                    _ => Severity::Info,
                },
                source: Some("srpls"),
                code: None,
            }
        })
        .collect()
}

/// The characters that ask for suggestions when they are typed (the provider's
/// `triggerCharacters`).
pub const TRIGGER_CHARACTERS: [char; 3] = [' ', '/', '"'];

/// The suggestions of an answer, as Monaco is handed them (`provideCompletionItems` of
/// `editor/sr-language/providers.ts`): each replaces what its edit names, or the word
/// before the cursor; its text is the edit's, else its insert text, else its label, and a
/// snippet when srpls says so. One whose edit is not on the cursor's line is left out, as
/// Monaco takes it for invalid.
pub fn suggest_items(answer: Option<Value>, text: &Rope, offset: usize) -> Vec<SuggestItem> {
    let items = match answer {
        Some(Value::Array(items)) => items,
        Some(Value::Object(mut list)) => match list.remove("items") {
            Some(Value::Array(items)) => items,
            _ => Vec::new(),
        },
        _ => Vec::new(),
    };
    let cursor = text.offset_to_point(offset.min(text.len()));
    let line_start = offset - cursor.column;
    let line = text.slice_line(cursor.row).to_string();
    let line = line.trim_end_matches(['\n', '\r']);
    let word = Words::Sr.until(line, cursor.column);
    let fallback = line_start + word.start..offset;
    let mut found = Vec::new();
    for item in items {
        // srpls names its edit's place in bytes.
        let place = |key: &str| -> Option<Option<Range<usize>>> {
            let range = item.get("textEdit")?.get(key)?;
            let position = |end: &str| -> Option<SrPosition> {
                serde_json::from_value(range.get(end)?.clone()).ok()
            };
            let (start, end) = (position("start")?, position("end")?);
            let on_line = start.line as usize == cursor.row && end.line == start.line;
            Some(on_line.then(|| offset_at(text, start)..offset_at(text, end)))
        };
        let range = match place("range").or_else(|| place("insert")) {
            Some(Some(range)) => range.start.min(offset)..range.end.max(offset),
            Some(None) => continue,
            None => fallback.clone(),
        };
        let string = |key: &str| item.get(key).and_then(Value::as_str).map(str::to_string);
        let Some(label) = string("label") else {
            continue;
        };
        let documentation = item.get("documentation").and_then(|told| match told {
            Value::String(text) => Some(text.clone()),
            other => other
                .get("value")
                .and_then(Value::as_str)
                .map(str::to_string),
        });
        let insert_text = item
            .get("textEdit")
            .and_then(|edit| edit.get("newText"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| string("insertText"))
            .unwrap_or_else(|| label.clone());
        found.push(SuggestItem {
            kind: suggest::kind_of_lsp(item.get("kind").and_then(Value::as_u64)),
            detail: string("detail").filter(|detail| !detail.is_empty()),
            documentation: documentation.filter(|told| !told.is_empty()),
            sort_text: string("sortText"),
            filter_text: string("filterText"),
            insert_text,
            snippet: item.get("insertTextFormat").and_then(Value::as_u64) == Some(2),
            keep_whitespace: false,
            range,
            next_stop: false,
            label,
        });
    }
    found
}

/// What stands at a place of a line of an SR config: text of the config, a string in
/// quotes, or a comment after a `#` (the grammar's tokens, as far as suggestions and
/// brackets ask about them).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Token {
    Code,
    String,
    Comment,
}

pub fn token_at(line: &str, column: usize) -> Token {
    let mut quoted = false;
    let mut escaped = false;
    for (at, c) in line.char_indices() {
        if at >= column {
            break;
        }
        if quoted {
            match c {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => quoted = false,
                _ => {}
            }
            // The closing quote is the string's too.
            if !quoted && at + 1 >= column {
                return Token::String;
            }
        } else if c == '"' {
            quoted = true;
        } else if c == '#' {
            return Token::Comment;
        }
    }
    if quoted { Token::String } else { Token::Code }
}

/// Whether a change asks for the suggestions by hand (`opensSuggestions`): text put in
/// that is one line break with nothing but blanks around it, as Enter in a block leaves
/// it, where the next keyword goes.
pub fn opens_suggestions(inserted: &str) -> bool {
    let text = inserted.replace("\r\n", "\n");
    !text.is_empty()
        && !text.contains('\r')
        && text.matches('\n').count() == 1
        && text.chars().all(|c| matches!(c, '\n' | ' ' | '\t'))
}

/// The description srpls gave for a place, for the editor's hover; none when it is empty.
pub fn hover_of(answer: Value, text: &Rope) -> Option<Hover> {
    let part = |content: &Value| -> Option<String> {
        let value = match content {
            Value::String(value) => value.clone(),
            other => other.get("value")?.as_str()?.to_string(),
        };
        (!value.is_empty()).then_some(value)
    };
    let contents = answer.get("contents")?;
    let parts: Vec<String> = match contents {
        Value::Array(list) => list.iter().filter_map(part).collect(),
        one => part(one).into_iter().collect(),
    };
    if parts.is_empty() {
        return None;
    }
    let range = answer.get("range").and_then(|range| {
        let position = |end: &str| serde_json::from_value(range.get(end)?.clone()).ok();
        Some(lsp_types::Range {
            start: text.offset_to_position(offset_at(text, position("start")?)),
            end: text.offset_to_position(offset_at(text, position("end")?)),
        })
    });
    Some(Hover {
        contents: HoverContents::Markup(MarkupContent {
            kind: MarkupKind::Markdown,
            value: parts.join("\n\n"),
        }),
        range,
    })
}

/// The text after the edits of an answer (Format Document); none when there is nothing to
/// change or the answer is no list of edits.
pub fn apply_edits(text: &Rope, answer: &Value) -> Option<String> {
    let mut edits: Vec<(Range<usize>, &str)> = answer
        .as_array()?
        .iter()
        .filter_map(|edit| {
            let range = edit.get("range")?;
            let position = |end: &str| serde_json::from_value(range.get(end)?.clone()).ok();
            let start = offset_at(text, position("start")?);
            let end = offset_at(text, position("end")?).max(start);
            Some((start..end, edit.get("newText")?.as_str()?))
        })
        .collect();
    if edits.is_empty() {
        return None;
    }
    // From the last to the first, so that the places of the earlier ones hold.
    edits.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
    let mut result = text.to_string();
    for (range, new_text) in edits {
        if range.end <= result.len()
            && result.is_char_boundary(range.start)
            && result.is_char_boundary(range.end)
        {
            result.replace_range(range, new_text);
        }
    }
    Some(result)
}

/// The semantic tokens of an answer: the bytes of each and the index of its type.
pub fn token_ranges(answer: &Value, text: &Rope) -> Vec<(Range<usize>, usize)> {
    let Some(data) = answer.get("data").and_then(Value::as_array) else {
        return Vec::new();
    };
    let numbers: Vec<u64> = data.iter().filter_map(Value::as_u64).collect();
    let lines = text.lines_len();
    let mut found = Vec::with_capacity(numbers.len() / 5);
    let (mut line, mut start) = (0usize, 0usize);
    // The line the last token was on: where it starts and ends.
    let mut bounds: Option<(usize, usize, usize)> = None;
    for token in numbers.as_chunks::<5>().0 {
        let delta_line = token[0] as usize;
        line += delta_line;
        start = if delta_line > 0 {
            token[1] as usize
        } else {
            start + token[1] as usize
        };
        if line >= lines {
            break;
        }
        let (_, from, to) = *bounds
            .filter(|(row, ..)| *row == line)
            .get_or_insert_with(|| {
                let from = text.line_start_offset(line);
                (line, from, from + text.slice_line(line).len())
            });
        bounds = Some((line, from, to));
        let range = (from + start).min(to)..(from + start + token[2] as usize).min(to);
        if !range.is_empty() {
            found.push((range, token[3] as usize));
        }
    }
    found
}

/// How long after a change the folds and the outline are asked for again (Monaco waits at
/// least this long before it asks a folding provider).
pub const STRUCTURE_DELAY: Duration = Duration::from_millis(200);
/// The most folds a file has (Monaco's `foldingMaximumRegions`).
const MAX_FOLDS: usize = 5_000;

/// The blocks srpls says fold (`folding`), each as its first line and the last line it
/// hides, in a text of `line_count` lines. Kept as Monaco keeps a folding provider's answer
/// (`syntaxRangeProvider.ts`): a range needs a line to hide and has to lie in the text, of
/// two that start on one line the first counts, and past the limit the deepest go.
pub fn fold_lines(answer: &Value, line_count: usize) -> Vec<(usize, usize)> {
    let line = |range: &Value, key: &str| range.get(key).and_then(Value::as_u64);
    let mut ranges: Vec<(usize, usize)> = answer
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|range| {
            let start = line(range, "startLine")? as usize;
            let end = line(range, "endLine")? as usize;
            (end > start && end < line_count).then_some((start, end))
        })
        .collect();
    ranges.sort_by_key(|(start, _)| *start);
    // The blocks around the one last kept, the innermost last.
    let mut around: Vec<(usize, usize)> = Vec::new();
    let mut top: Option<(usize, usize)> = None;
    let mut kept: Vec<((usize, usize), usize)> = Vec::new();
    for entry in ranges {
        match top {
            None => {}
            Some(block) if entry.0 <= block.0 => continue,
            Some(block) if entry.1 <= block.1 => around.push(block),
            Some(block) if entry.0 > block.1 => {
                while around.last().is_some_and(|outer| entry.0 > outer.1) {
                    around.pop();
                }
            }
            // It starts inside the block and ends after it: kept beside it.
            Some(_) => {
                kept.push((entry, around.len()));
                continue;
            }
        }
        top = Some(entry);
        kept.push((entry, around.len()));
    }
    if kept.len() > MAX_FOLDS {
        // As many whole levels as fit, and of the next the first ones.
        let mut levels: Vec<usize> = Vec::new();
        for (_, level) in &kept {
            if levels.len() <= *level {
                levels.resize(level + 1, 0);
            }
            levels[*level] += 1;
        }
        let (mut entries, mut last_level) = (0, levels.len());
        for (level, count) in levels.iter().enumerate() {
            if entries + count > MAX_FOLDS {
                last_level = level;
                break;
            }
            entries += count;
        }
        kept.retain(|(_, level)| {
            *level < last_level
                || (*level == last_level && {
                    entries += 1;
                    entries <= MAX_FOLDS
                })
        });
    }
    kept.into_iter().map(|(range, _)| range).collect()
}

/// The outline srpls gives (`symbols`), as the editor's side of srpls hands it to Monaco
/// (`symbolOf`): LSP counts the kinds from one and Monaco from zero, and an entry without
/// a range is left out.
pub fn symbols(answer: &Value) -> Vec<Symbol> {
    fn place(position: &Value) -> Option<Place> {
        Some(Place {
            line: position.get("line")?.as_u64()? as usize,
            column: position.get("character")?.as_u64()? as usize,
        })
    }
    fn range(range: &Value) -> Option<(Place, Place)> {
        Some((place(range.get("start")?)?, place(range.get("end")?)?))
    }
    fn symbol(entry: &Value) -> Option<Symbol> {
        let all = range(entry.get("range")?)?;
        Some(Symbol {
            name: entry.get("name")?.as_str()?.to_string(),
            detail: entry
                .get("detail")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            kind: entry.get("kind").and_then(Value::as_u64).map_or(0, |kind| {
                kind.saturating_sub(1).min(u64::from(u8::MAX)) as u8
            }),
            range: all,
            selection: entry.get("selectionRange").and_then(range).unwrap_or(all),
            children: entry
                .get("children")
                .and_then(Value::as_array)
                .map(|children| children.iter().filter_map(symbol).collect())
                .unwrap_or_default(),
        })
    }
    answer
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(symbol)
        .collect()
}

/// One of the two answers about a config's structure.
pub enum SrStructure {
    Folding(Option<Value>),
    Symbols(Option<Value>),
}

/// One SR config file open in an editor, mirrored to its language server.
pub struct SrDocument {
    pub doc: String,
    pub language: SrLanguageId,
    store: Entity<SrLanguageStore>,
    /// What was typed last, until the editor's suggestions read it.
    typed: RefCell<Option<String>>,
    tokens: RefCell<Option<TextDecorationCollection>>,
    /// The colors srpls last gave, and the text it gave them for.
    colored: RefCell<Option<(Rope, Vec<TextDecoration>)>>,
    token_task: RefCell<Option<Task<()>>>,
    structure_task: RefCell<Option<(Task<()>, Task<()>)>>,
}

impl SrDocument {
    /// The name of a tab's file among everything open.
    pub fn doc_id(tab_id: &str, path: &str) -> String {
        format!("{tab_id}:{path}")
    }

    /// Name the file to its language's server and hook completions and descriptions into
    /// its editor.
    pub fn open(
        doc: String,
        language: SrLanguageId,
        editor: &Entity<EditorState>,
        cx: &mut App,
    ) -> Rc<Self> {
        let store = SrLanguageStore::global(cx);
        let text = editor.read(cx).text().clone();
        store.update(cx, |store, cx| store.open(&doc, language, &text, cx));
        let this = Rc::new(Self {
            doc,
            language,
            store,
            typed: RefCell::new(None),
            tokens: RefCell::new(None),
            colored: RefCell::new(None),
            token_task: RefCell::new(None),
            structure_task: RefCell::new(None),
        });
        editor.update(cx, |state, _| {
            let lsp = state.lsp_mut();
            lsp.completion_provider = Some(this.clone());
            lsp.hover_provider = Some(this.clone());
        });
        this
    }

    /// The file left SR mode, or its tab closed.
    pub fn close(&self, editor: &Entity<EditorState>, cx: &mut App) {
        editor.update(cx, |state, _| {
            let lsp = state.lsp_mut();
            lsp.completion_provider = None;
            lsp.hover_provider = None;
        });
        self.token_task.take();
        self.structure_task.take();
        self.colored.take();
        if let Some(tokens) = self.tokens.take() {
            tokens.clear(cx);
        }
        self.forget(cx);
    }

    /// The editor is gone: only the server is told.
    pub fn forget(&self, cx: &mut App) {
        let doc = self.doc.clone();
        self.store.update(cx, |store, cx| store.close(&doc, cx));
    }

    pub fn text_changed(&self, text: &Rope, cx: &mut App) {
        let doc = self.doc.clone();
        self.store
            .update(cx, |store, cx| store.change(&doc, text, cx));
    }

    /// The text a key just typed, once: the editor's suggestions tell typing from every
    /// other change by it.
    pub fn take_typed(&self) -> Option<String> {
        self.typed.take()
    }

    /// Ask srpls what it suggests at `offset`.
    pub fn completion(&self, text: &Rope, offset: usize, cx: &mut App) -> Task<Option<Value>> {
        let position = server_position(text, offset);
        self.ask(|doc| SrLanguageCall::Completion { doc, position }, cx)
    }

    /// Ask a question about this file, of its newest text.
    pub fn ask(
        &self,
        call: impl FnOnce(String) -> SrLanguageCall,
        cx: &mut App,
    ) -> Task<Option<Value>> {
        let doc = self.doc.clone();
        self.store
            .update(cx, |store, cx| store.ask(&doc, call(doc.clone()), cx))
    }

    /// The colors srpls gave line `line` of `text`, as bytes of that line: for drawing the
    /// line somewhere else than in the editor (sticky scroll). None while the line is not
    /// the one srpls colored.
    pub fn line_colors(&self, text: &Rope, line: usize) -> Vec<(Range<usize>, HighlightStyle)> {
        let colored = self.colored.borrow();
        let Some((then, colors)) = colored.as_ref() else {
            return Vec::new();
        };
        if line >= then.lines_len() || line >= text.lines_len() {
            return Vec::new();
        }
        let content = then.slice_line(line).to_string();
        if content != text.slice_line(line) {
            return Vec::new();
        }
        let start = then.line_start_offset(line);
        let end = start + content.len();
        let first = colors.partition_point(|color| color.range.end <= start);
        colors[first..]
            .iter()
            .take_while(|color| color.range.start < end)
            .map(|color| {
                (
                    color.range.start.max(start) - start..color.range.end.min(end) - start,
                    color.style,
                )
            })
            .collect()
    }

    /// Ask what folds in the file (`folding`) and what its outline is (`symbols`), `delay`
    /// from now; a later call takes this one's place. `tell` hears each answer when it
    /// comes, as srpls gave it or none.
    pub fn structure(
        self: &Rc<Self>,
        delay: Duration,
        cx: &mut App,
        tell: impl Fn(SrStructure, &mut App) + 'static,
    ) {
        let tell = Rc::new(tell);
        let folding = cx.spawn({
            let (this, tell) = (self.clone(), tell.clone());
            async move |cx| {
                cx.background_executor().timer(delay).await;
                let ask = cx.update(|cx| this.ask(|doc| SrLanguageCall::Folding { doc }, cx));
                let answer = ask.await;
                cx.update(|cx| tell(SrStructure::Folding(answer), cx));
            }
        });
        let symbols = cx.spawn({
            let this = self.clone();
            async move |cx| {
                cx.background_executor().timer(delay).await;
                let ask = cx.update(|cx| this.ask(|doc| SrLanguageCall::Symbols { doc }, cx));
                let answer = ask.await;
                cx.update(|cx| tell(SrStructure::Symbols(answer), cx));
            }
        });
        *self.structure_task.borrow_mut() = Some((folding, symbols));
    }

    /// Ask for the highlighting only the YANG models know and lay it over the grammar's,
    /// `delay` from now; a later call takes this one's place.
    pub fn color(
        self: &Rc<Self>,
        editor: &Entity<EditorState>,
        styles: Arc<MonacoTokens>,
        delay: Duration,
        cx: &mut App,
    ) {
        let (this, editor) = (self.clone(), editor.downgrade());
        let task = cx.spawn(async move |cx| {
            cx.background_executor().timer(delay).await;
            let ask = cx.update(|cx| this.ask(|doc| SrLanguageCall::SemanticTokens { doc }, cx));
            let Some(answer) = ask.await else {
                return;
            };
            let Some(editor) = editor.upgrade() else {
                return;
            };
            cx.update(|cx| {
                let text = editor.read(cx).text().clone();
                let named = this
                    .store
                    .read(cx)
                    .server(this.language)
                    .and_then(|server| server.token_types.clone());
                let name = |index: usize| -> Option<&str> {
                    match &named {
                        Some(names) => names.get(index).map(String::as_str),
                        None => DEFAULT_TOKEN_TYPES.get(index).copied(),
                    }
                };
                let decorations: Vec<TextDecoration> = token_ranges(&answer, &text)
                    .into_iter()
                    .filter_map(|(range, kind)| {
                        Some(TextDecoration::new(range, styles.style(name(kind)?)?))
                    })
                    .collect();
                *this.colored.borrow_mut() = Some((text.clone(), decorations.clone()));
                let existing = this.tokens.borrow().clone();
                match existing {
                    Some(collection) => collection.set(decorations, cx),
                    None => {
                        let collection = editor.update(cx, |state, cx| {
                            state.create_decorations_collection(decorations, cx)
                        });
                        *this.tokens.borrow_mut() = Some(collection);
                    }
                }
            });
        });
        *self.token_task.borrow_mut() = Some(task);
    }
}

/// The editor's own completion menu is not used: the suggestions are the workspace's, which
/// lists them as Monaco does. The editor only tells what a key typed.
impl CompletionProvider for SrDocument {
    fn completions(
        &self,
        _: &Rope,
        _: usize,
        _: CompletionContext,
        _: &mut Window,
        _: &mut App,
    ) -> Task<anyhow::Result<CompletionResponse>> {
        Task::ready(Ok(CompletionResponse::Array(Vec::new())))
    }

    fn is_completion_trigger(&self, _: usize, new_text: &str, _: &mut App) -> bool {
        *self.typed.borrow_mut() = Some(new_text.to_string());
        false
    }
}

impl HoverProvider for SrDocument {
    fn hover(
        &self,
        text: &Rope,
        offset: usize,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<Option<Hover>>> {
        let position = server_position(text, offset);
        let ask = self.ask(|doc| SrLanguageCall::Hover { doc, position }, cx);
        let text = text.clone();
        cx.spawn(async move |_| Ok(ask.await.and_then(|answer| hover_of(answer, &text))))
    }
}

#[cfg(test)]
mod tests {
    use muxus_core::sr_language::SrRange;
    use serde_json::json;

    use super::*;

    const CONFIG: &str = "configure {\n    port 1/1/c1 {\n        description \"ü😀 uplink\"\n        adm\n    }\n}\n";

    fn at(line: u32, character: u32) -> SrPosition {
        SrPosition { line, character }
    }

    /// What Monaco keeps of a folding provider's answer (`sanitizeRanges`).
    #[test]
    fn folds_are_the_blocks_srpls_names() {
        let folds = |ranges: &[(i64, i64)], lines| {
            let answer: Vec<Value> = ranges
                .iter()
                .map(|(start, end)| json!({"startLine": start, "endLine": end}))
                .collect();
            fold_lines(&Value::Array(answer), lines)
        };
        // srpls 0.1.8 for a config of nine lines: the closing brace is a block's last line.
        assert_eq!(folds(&[(1, 7), (2, 6)], 9), [(1, 7), (2, 6)]);
        // In any order; one line folds nothing; a block past the text's end is not one.
        assert_eq!(
            folds(&[(4, 4), (2, 3), (0, 5), (6, 9), (7, 8)], 9),
            [(0, 5), (2, 3), (7, 8)]
        );
        // Of two that start on one line the first counts; one that ends after the block it
        // starts in is kept beside it.
        assert_eq!(folds(&[(1, 4), (1, 6), (3, 6)], 9), [(1, 4), (3, 6)]);
        assert_eq!(
            folds(&[(0, 3), (5, 8), (6, 7)], 9),
            [(0, 3), (5, 8), (6, 7)]
        );
        // No answer, no folds.
        assert_eq!(fold_lines(&Value::Null, 9), Vec::<(usize, usize)>::new());
        // Past Monaco's limit the deepest blocks go first.
        let mut many: Vec<(i64, i64)> = vec![(0, 20_001)];
        many.extend((0..5_000).map(|block| (1 + block * 4, 3 + block * 4)));
        many.extend((0..5_000).map(|block| (2 + block * 4, 3 + block * 4)));
        let kept = folds(&many, 20_003);
        assert_eq!(kept.len(), 5_000);
        assert_eq!(kept[..3], [(0, 20_001), (1, 3), (5, 7)]);
    }

    /// The outline of srpls 0.1.8 for a port in a config.
    #[test]
    fn the_outline_is_what_srpls_names() {
        let answer = json!([{
            "name": "configure", "kind": 23,
            "range": {"start": {"line": 1, "character": 0}, "end": {"line": 7, "character": 0}},
            "selectionRange": {"start": {"line": 1, "character": 0},
                               "end": {"line": 1, "character": 9}},
            "children": [{
                "name": "port 1/1/c1", "kind": 23,
                "range": {"start": {"line": 2, "character": 0},
                          "end": {"line": 6, "character": 0}},
                "selectionRange": {"start": {"line": 2, "character": 4},
                                   "end": {"line": 2, "character": 15}},
                "children": [
                    {"name": "admin-state", "detail": "enable", "kind": 7,
                     "range": {"start": {"line": 3, "character": 0},
                               "end": {"line": 3, "character": 11}},
                     "selectionRange": {"start": {"line": 3, "character": 8},
                                        "end": {"line": 3, "character": 19}}},
                    // Without a range it is no symbol.
                    {"name": "lost", "kind": 7}
                ]
            }]
        }]);
        let outline = symbols(&answer);
        assert_eq!(outline.len(), 1);
        let configure = &outline[0];
        // LSP's Struct (23) is Monaco's 22, its Property (7) Monaco's 6.
        assert_eq!((configure.name.as_str(), configure.kind), ("configure", 22));
        assert_eq!(configure.range.1, Place { line: 7, column: 0 });
        let port = &configure.children[0];
        assert_eq!(port.selection.0, Place { line: 2, column: 4 });
        assert_eq!(port.children.len(), 1);
        let leaf = &port.children[0];
        assert_eq!(
            (leaf.name.as_str(), leaf.detail.as_str(), leaf.kind),
            ("admin-state", "enable", 6)
        );
        assert!(symbols(&Value::Null).is_empty());
    }

    #[test]
    fn positions_are_bytes_of_their_line() {
        let text = Rope::from(CONFIG);
        let uplink = CONFIG.find("uplink").unwrap();
        // "ü" is two bytes and "😀" four: the column counts them all.
        assert_eq!(server_position(&text, uplink), at(2, 28));
        assert_eq!(offset_at(&text, at(2, 28)), uplink);
        // Inside a character, past the line and past the text.
        assert_eq!(offset_at(&text, at(2, 22)), CONFIG.find('ü').unwrap());
        assert_eq!(offset_at(&text, at(0, 99)), "configure {".len());
        assert_eq!(offset_at(&text, at(99, 0)), CONFIG.len());
    }

    #[test]
    fn problems_become_markers_of_srpls() {
        let text = Rope::from(CONFIG);
        let diagnostic = |severity, start, end, message: &str| SrDiagnostic {
            range: SrRange { start, end },
            severity,
            message: message.into(),
        };
        let found = markers(
            &[
                diagnostic(Some(1), at(3, 8), at(3, 11), "unknown element \"adm\""),
                diagnostic(Some(2), at(1, 9), at(1, 15), "port not on this card"),
                diagnostic(None, at(0, 0), at(0, 9), "a note"),
                diagnostic(Some(4), at(0, 0), at(0, 9), "a hint"),
            ],
            &text,
        );
        let adm = CONFIG.find("adm").unwrap();
        assert_eq!(found.len(), 4);
        assert_eq!(found[0].range, adm..adm + 3);
        assert_eq!(found[0].severity, Severity::Error);
        assert_eq!(found[0].source, Some("srpls"));
        assert_eq!(found[1].severity, Severity::Warning);
        // What is neither an error, a warning nor a hint is an info, as in the client.
        assert_eq!(found[2].severity, Severity::Info);
        assert_eq!(found[3].severity, Severity::Hint);
        assert_eq!(found[3].message.as_ref(), "a hint");
    }

    #[test]
    fn suggestions_replace_what_srpls_names_or_the_word_before_the_cursor() {
        let text = Rope::from(CONFIG);
        let offset = CONFIG.find("adm").unwrap() + 3;
        let line = offset - 11;
        let edit = json!({
            "range": {"start": {"line": 3, "character": 8}, "end": {"line": 3, "character": 11}},
            "newText": "admin-state "
        });
        let answer = json!([
            {"label": "admin-state", "kind": 10, "detail": "Administrative state of the port",
             "textEdit": edit},
            {"label": "access", "kind": 9, "insertTextFormat": 2, "textEdit": {
                "range": {"start": {"line": 3, "character": 8}, "end": {"line": 3, "character": 11}},
                "newText": "access {\n        \t$0\n        }"
            }},
            {"label": "ddm-events", "insertText": "ddm-events ", "sortText": "0",
             "filterText": "ddm", "documentation": {"kind": "markdown", "value": "**DDM**"}},
            {"label": "description", "documentation": "Text"},
            {"label": "elsewhere", "textEdit": {
                "range": {"start": {"line": 2, "character": 0}, "end": {"line": 2, "character": 4}},
                "newText": "x"}},
            {"kind": 9}
        ]);
        let items = suggest_items(Some(answer), &text, offset);
        let labels: Vec<&str> = items.iter().map(|item| item.label.as_str()).collect();
        // What names another line, or nothing, is left out.
        assert_eq!(
            labels,
            ["admin-state", "access", "ddm-events", "description"]
        );
        assert_eq!(
            items[0],
            SuggestItem {
                label: "admin-state".into(),
                kind: suggest::kind::PROPERTY,
                detail: Some("Administrative state of the port".into()),
                insert_text: "admin-state ".into(),
                range: line + 8..line + 11,
                ..SuggestItem::default()
            }
        );
        assert_eq!(items[1].kind, suggest::kind::MODULE);
        assert!(items[1].snippet);
        assert_eq!(items[1].insert_text, "access {\n        \t$0\n        }");
        // Without an edit: the word before the cursor, and the insert text or the label.
        assert_eq!(items[2].range, line + 8..line + 11);
        assert_eq!(items[2].insert_text, "ddm-events ");
        assert_eq!(items[2].sort_text.as_deref(), Some("0"));
        assert_eq!(items[2].filter_text.as_deref(), Some("ddm"));
        assert_eq!(items[2].documentation.as_deref(), Some("**DDM**"));
        assert_eq!(items[3].insert_text, "description");
        assert_eq!(items[3].documentation.as_deref(), Some("Text"));

        // The answer may be a list with its items inside; nothing is no suggestion.
        let listed = json!({"items": [{"label": "access"}]});
        assert_eq!(suggest_items(Some(listed), &text, offset).len(), 1);
        assert!(suggest_items(None, &text, offset).is_empty());
        assert!(suggest_items(Some(Value::Null), &text, offset).is_empty());
    }

    #[test]
    fn strings_and_comments_of_a_line_are_told_from_its_text() {
        let line = r#"    description "to #1 \"pe2\"" # the peer"#;
        let at = |needle: &str| token_at(line, line.find(needle).unwrap() + 1);
        assert_eq!(at("desc"), Token::Code);
        assert_eq!(at("to #1"), Token::String);
        assert_eq!(at("#1"), Token::String);
        assert_eq!(at("pe2"), Token::String);
        assert_eq!(
            token_at(line, line.find("\" #").unwrap() + 1),
            Token::String
        );
        assert_eq!(
            token_at(line, line.find(" # the").unwrap() + 1),
            Token::Code
        );
        assert_eq!(at("the peer"), Token::Comment);
        assert_eq!(token_at("# all of it", 4), Token::Comment);
        assert_eq!(token_at("", 0), Token::Code);
    }

    #[test]
    fn a_line_break_among_blanks_asks_for_the_suggestions() {
        for put_in in ["\n    ", "\r\n\t", "\n", "  \n  "] {
            assert!(opens_suggestions(put_in), "{put_in:?}");
        }
        for put_in in ["", "a", " ", "{", "\n\n", "\n  x", "\r", "}"] {
            assert!(!opens_suggestions(put_in), "{put_in:?}");
        }
    }

    #[test]
    fn descriptions_are_markdown_with_their_place() {
        let text = Rope::from(CONFIG);
        let hover = hover_of(
            json!({
                "contents": {"kind": "markdown", "value": "**description** — *leaf*"},
                "range": {"start": {"line": 2, "character": 8}, "end": {"line": 2, "character": 19}}
            }),
            &text,
        )
        .unwrap();
        let HoverContents::Markup(content) = &hover.contents else {
            panic!("markdown");
        };
        assert_eq!(content.value, "**description** — *leaf*");
        let range = hover.range.unwrap();
        assert_eq!((range.start.character, range.end.character), (8, 19));
        let several = hover_of(
            json!({"contents": ["one", {"value": ""}, {"value": "two"}]}),
            &text,
        );
        let Some(HoverContents::Markup(content)) = several.map(|hover| hover.contents) else {
            panic!("markdown");
        };
        assert_eq!(content.value, "one\n\ntwo");
        assert!(hover_of(json!({"contents": ""}), &text).is_none());
        assert!(hover_of(Value::Null, &text).is_none());
    }

    #[test]
    fn edits_are_applied_from_the_last_to_the_first() {
        let text = Rope::from("configure {\n  port 1/1/c1 {\n  }\n}\n");
        let answer = json!([
            {"range": {"start": {"line": 1, "character": 0}, "end": {"line": 1, "character": 2}}, "newText": "    "},
            {"range": {"start": {"line": 2, "character": 0}, "end": {"line": 2, "character": 2}}, "newText": "    "}
        ]);
        assert_eq!(
            apply_edits(&text, &answer).as_deref(),
            Some("configure {\n    port 1/1/c1 {\n    }\n}\n")
        );
        // One edit of the whole file, as srpls answers; a range past the text ends with it.
        let whole = json!([{"range": {"start": {"line": 0, "character": 0}, "end": {"line": 8, "character": 0}}, "newText": "x\n"}]);
        assert_eq!(apply_edits(&text, &whole).as_deref(), Some("x\n"));
        assert_eq!(apply_edits(&text, &json!([])), None);
        assert_eq!(apply_edits(&text, &Value::Null), None);
    }

    #[test]
    fn semantic_tokens_are_ranges_of_bytes() {
        let text = Rope::from(CONFIG);
        // configure (keyword), port (type) on the next line, then its key 5 bytes on.
        let answer = json!({"data": [0, 0, 9, 0, 0, 1, 4, 4, 1, 0, 0, 5, 6, 2, 0, 9, 0, 3, 6, 0]});
        let port = CONFIG.find("port").unwrap();
        assert_eq!(
            token_ranges(&answer, &text),
            [(0..9, 0), (port..port + 4, 1), (port + 5..port + 11, 2)]
        );
        assert!(token_ranges(&json!({}), &text).is_empty());
    }
}
