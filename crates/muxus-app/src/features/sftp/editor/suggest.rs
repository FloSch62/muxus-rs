//! Suggestions as Monaco lists them (`contrib/suggest/browser`): the items of an answer in
//! their first order (`suggest.ts`), narrowed and ranked by what is typed (`completionModel.ts`,
//! with Monaco's fuzzy score), nearer words first (`wordDistance.ts` over
//! `smartSelect/bracketSelections.ts`), and the line as the list reads it (`suggestModel.ts`).
//!
//! Places are UTF-8 bytes: offsets into the file, columns into a line.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::LazyLock;

use super::fuzzy::{
    FuzzyOptions, FuzzyScore, Scored, any_score, byte_ranges, create_matches, fuzzy_score,
    fuzzy_score_graceful_aggressive,
};

/// Monaco's `CompletionItemKind` numbers that are asked about by name.
pub mod kind {
    pub const MODULE: u8 = 8;
    pub const PROPERTY: u8 = 9;
    pub const VALUE: u8 = 13;
    pub const KEYWORD: u8 = 17;
    pub const TEXT: u8 = 18;
    pub const SNIPPET: u8 = 28;
}

/// The kind of an item a language server names by LSP's number (`completionKind` of
/// `editor/sr-language/providers.ts`): a property when it names none.
pub fn kind_of_lsp(lsp: Option<u64>) -> u8 {
    // Text, Method, Function, Constructor, Field, Variable, Class, Interface, Module,
    // Property, Unit, Value, Enum, Keyword, Snippet, Color, File, Reference, Folder,
    // EnumMember, Constant, Struct, Event, Operator, TypeParameter.
    const BY_LSP: [u8; 25] = [
        18, 0, 1, 2, 3, 4, 5, 7, 8, 9, 12, 13, 15, 17, 28, 19, 20, 21, 23, 16, 14, 6, 10, 11, 24,
    ];
    lsp.filter(|kind| *kind > 0)
        .and_then(|kind| BY_LSP.get(kind as usize - 1).copied())
        .unwrap_or(kind::PROPERTY)
}

/// The glyph of a kind (`CompletionItemKinds.toIcon`), as the icon of `assets/icons` that
/// holds it.
pub fn icon(kind: u8) -> &'static str {
    match kind {
        0..=2 => "CodiconSymbolMethod",
        3 => "CodiconSymbolField",
        4 => "CodiconSymbolVariable",
        5 => "CodiconSymbolClass",
        6 => "CodiconSymbolStructure",
        7 => "CodiconSymbolInterface",
        8 => "CodiconSymbolNamespace",
        10 => "CodiconSymbolEvent",
        11 => "CodiconSymbolOperator",
        12 => "CodiconSymbolRuler",
        13 | 15 => "CodiconSymbolEnum",
        14 => "CodiconSymbolConstant",
        16 => "CodiconSymbolEnumMember",
        17 => "CodiconSymbolKeyword",
        18 => "CodiconSymbolKey",
        19 | 22 => "CodiconSymbolColor",
        20 => "CodiconSymbolFile",
        21 => "CodiconReferences",
        23 => "CodiconFolder",
        24 => "CodiconSymbolParameter",
        28 => "CodiconSymbolSnippet",
        _ => "CodiconSymbolProperty",
    }
}

/// Which of the symbol colors a kind's glyph has (`symbolIcons.css`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Plain,
    /// Classes, enums and events.
    Class,
    /// Fields, variables, interfaces and enum members.
    Field,
    /// Methods, functions and constructors.
    Method,
}

pub fn tone(kind: u8) -> Tone {
    match kind {
        0..=2 => Tone::Method,
        3 | 4 | 7 | 16 => Tone::Field,
        5 | 10 | 15 => Tone::Class,
        _ => Tone::Plain,
    }
}

/// One suggestion.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SuggestItem {
    pub label: String,
    /// Monaco's `CompletionItemKind`.
    pub kind: u8,
    pub detail: Option<String>,
    /// Markdown.
    pub documentation: Option<String>,
    pub sort_text: Option<String>,
    pub filter_text: Option<String>,
    pub insert_text: String,
    /// The text is a snippet (`InsertAsSnippet`).
    pub snippet: bool,
    /// The snippet's whitespace is written as it is (`KeepWhitespace`).
    pub keep_whitespace: bool,
    /// What accepting replaces: from where the word it completes starts to where its edit
    /// ends (which is at the cursor it was asked at, or after it).
    pub range: Range<usize>,
    /// Accepting goes on to the next stop of the snippet (the options of a choice).
    pub next_stop: bool,
}

/// JavaScript's `<` on strings: by UTF-16 units.
fn compare_units(a: &str, b: &str) -> Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

/// The items of an answer in the order Monaco starts from (`defaultComparator`): by their
/// sort text (the label when they have none) in small letters, then label, then kind.
pub fn sorted(mut items: Vec<SuggestItem>) -> Vec<SuggestItem> {
    let low = |item: &SuggestItem| {
        item.sort_text
            .as_deref()
            .filter(|text| !text.is_empty())
            .unwrap_or(&item.label)
            .to_lowercase()
    };
    let mut keyed: Vec<(String, SuggestItem)> =
        items.drain(..).map(|item| (low(&item), item)).collect();
    keyed.sort_by(|(a_low, a), (b_low, b)| {
        compare_units(a_low, b_low)
            .then_with(|| compare_units(&a.label, &b.label))
            .then_with(|| a.kind.cmp(&b.kind))
    });
    keyed.into_iter().map(|(_, item)| item).collect()
}

/// What a word is in a language (its `wordPattern`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Words {
    /// Monaco's default (`DEFAULT_WORD_REGEXP`).
    Usual,
    /// The SR config languages: words run over dashes, slashes and colons.
    Sr,
}

static USUAL: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r#"(-?\d*\.\d\w*)|([^`~!@#$%^&*()\-=+\[{\]}\\|;:'",.<>/?\s]+)"#)
        .expect("the default word pattern")
});
static SR: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"[A-Za-z0-9_][A-Za-z0-9_./:@*-]*").expect("the SR word pattern")
});

impl Words {
    fn pattern(self) -> &'static regex::Regex {
        match self {
            Words::Usual => &USUAL,
            Words::Sr => &SR,
        }
    }

    /// The words of a line (`getLineWords`).
    pub fn all(self, line: &str) -> Vec<Range<usize>> {
        self.pattern()
            .find_iter(line)
            .filter(|found| !found.is_empty())
            .map(|found| found.range())
            .collect()
    }

    /// The word a column is in or at an end of (`getWordAtPosition`).
    pub fn at(self, line: &str, column: usize) -> Option<Range<usize>> {
        self.all(line)
            .into_iter()
            .find(|word| word.start <= column && column <= word.end)
    }

    /// The word before a column, as far as the column (`getWordUntilPosition`); empty at
    /// the column when there is none.
    pub fn until(self, line: &str, column: usize) -> Range<usize> {
        self.at(line, column)
            .map_or(column..column, |word| word.start..column)
    }
}

/// `Number(word)` is a number.
fn is_number(word: &str) -> bool {
    let digits =
        |text: &str, radix: u32| !text.is_empty() && text.chars().all(|c| c.is_digit(radix));
    let lower = word.to_ascii_lowercase();
    if let Some(hex) = lower.strip_prefix("0x") {
        return digits(hex, 16);
    }
    if let Some(octal) = lower.strip_prefix("0o") {
        return digits(octal, 8);
    }
    if let Some(binary) = lower.strip_prefix("0b") {
        return digits(binary, 2);
    }
    if matches!(word, "Infinity" | "+Infinity" | "-Infinity") {
        return true;
    }
    word.chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | 'e' | 'E'))
        && word.parse::<f64>().is_ok()
}

/// `LineContext.shouldAutoTrigger`: the cursor is at the end of a word that is no number, or
/// right after the first character of one.
pub fn should_auto_trigger(line: &str, column: usize, words: Words) -> bool {
    let Some(word) = words.at(line, column) else {
        return false;
    };
    if word.end != column && word.start + 1 != column {
        return false;
    }
    !is_number(&line[word])
}

/// The line as the list reads it when it is asked for and at every key after
/// (`LineContext`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineContext {
    pub line: usize,
    pub column: usize,
    /// The line up to the cursor.
    pub leading: String,
    /// Where the word before the cursor starts, and the word.
    pub word_start: usize,
    pub word: String,
    /// The column where the whole word at the cursor ends.
    pub word_end: usize,
}

impl LineContext {
    pub fn new(text: &str, line: usize, column: usize, words: Words) -> Self {
        let column = column.min(text.len());
        let word = words.until(text, column);
        Self {
            line,
            column,
            leading: text[..column].to_string(),
            word_start: word.start,
            word: text[word.clone()].to_string(),
            word_end: column,
        }
    }

    /// The blanks and tabs the line begins with, as far as the cursor.
    pub fn leading_whitespace(&self) -> &str {
        super::snippet::leading_whitespace(&self.leading)
    }
}

/// An item that what is typed keeps, with how well it fits.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// Its place among the model's items.
    pub item: usize,
    pub score: FuzzyScore,
    pub distance: u32,
    idx: usize,
}

/// `CompletionModel`: the items of one answer, and those of them that fit what is typed,
/// best first.
#[derive(Clone, Debug, Default)]
pub struct CompletionModel {
    items: Vec<SuggestItem>,
    entries: Option<Vec<Entry>>,
    /// The cursor the items were asked at, and the one the entries were made for.
    position: usize,
    cursor: usize,
}

impl CompletionModel {
    /// The model of an answer asked with the cursor at `position`; its items are put in
    /// Monaco's first order.
    pub fn new(items: Vec<SuggestItem>, position: usize) -> Self {
        Self {
            items: sorted(items),
            entries: None,
            position,
            cursor: 0,
        }
    }

    /// The cursor the items were asked at.
    pub fn position(&self) -> usize {
        self.position
    }

    /// The cursor the list was last narrowed for; none before the first time.
    pub fn cursor(&self) -> Option<usize> {
        self.entries.as_ref().map(|_| self.cursor)
    }

    pub fn items(&self) -> &[SuggestItem] {
        &self.items
    }

    pub fn entries(&self) -> &[Entry] {
        self.entries.as_deref().unwrap_or(&[])
    }

    pub fn item(&self, entry: usize) -> Option<&SuggestItem> {
        self.items.get(self.entries().get(entry)?.item)
    }

    /// The bytes of an entry's label that what is typed matched.
    pub fn matches(&self, entry: usize) -> Vec<Range<usize>> {
        let Some(found) = self.entries().get(entry) else {
            return Vec::new();
        };
        let label = &self.items[found.item].label;
        byte_ranges(label, &create_matches(&found.score))
    }

    /// Narrow and rank for the cursor where it is now: `typed` gives the text from an
    /// offset to the cursor, `distance` how far an item's word is. Going right narrows what
    /// was kept (and keeps its order among equals), as Monaco's incremental filter does.
    pub fn filter(
        &mut self,
        cursor: usize,
        typed: &dyn Fn(usize) -> String,
        distance: &dyn Fn(&SuggestItem) -> u32,
    ) {
        let source: Vec<usize> = match &self.entries {
            Some(entries) if cursor > self.cursor => {
                entries.iter().map(|entry| entry.item).collect()
            }
            Some(_) if cursor == self.cursor => return,
            _ => (0..self.items.len()).collect(),
        };
        self.cursor = cursor;
        // More than two thousand items are scored without the forgiving of swapped letters.
        let graceful = source.len() <= 2000;
        let mut word = String::new();
        let mut scored = Scored::new("");
        let mut word_from = usize::MAX;
        let mut target = Vec::new();
        for (idx, at) in source.into_iter().enumerate() {
            let item = &self.items[at];
            if item.range.start != word_from {
                word_from = item.range.start;
                word = if item.range.start < cursor {
                    typed(item.range.start)
                } else {
                    String::new()
                };
                scored = Scored::new(&word);
            }
            let score = if word.is_empty() {
                FuzzyScore::none()
            } else {
                // Blanks before the word are not scored, as far as the list was asked at.
                let before = self.position.saturating_sub(item.range.start);
                let skip = word
                    .bytes()
                    .take(before)
                    .take_while(|b| matches!(b, b' ' | b'\t'))
                    .count();
                let run = |text: &Scored| {
                    if graceful {
                        fuzzy_score_graceful_aggressive(
                            &scored,
                            skip,
                            text,
                            0,
                            FuzzyOptions::DEFAULT,
                        )
                    } else {
                        fuzzy_score(&scored, skip, text, 0, FuzzyOptions::DEFAULT)
                    }
                };
                if skip >= scored.len() {
                    FuzzyScore::none()
                } else if let Some(filter) = &item.filter_text {
                    // The filter text decides; the label is scored again for its marks.
                    let Some(found) = run(&Scored::new(filter)) else {
                        continue;
                    };
                    if filter.to_lowercase() == item.label.to_lowercase() {
                        found
                    } else {
                        let mut any = any_score(&scored, skip, &Scored::new(&item.label), 0);
                        any.score = found.score;
                        any
                    }
                } else {
                    let Some(found) = run(&Scored::new(&item.label)) else {
                        continue;
                    };
                    found
                }
            };
            target.push(Entry {
                item: at,
                score,
                distance: distance(item),
                idx,
            });
        }
        target.sort_by(|a, b| {
            b.score
                .score
                .cmp(&a.score.score)
                .then(a.distance.cmp(&b.distance))
                .then(a.idx.cmp(&b.idx))
        });
        self.entries = Some(target);
    }
}

/// `makesTextEdit` of the suggest controller: accepting the item changes the text. An item
/// that is no snippet and whose text is what stands there already changes nothing.
pub fn makes_text_edit(item: &SuggestItem, typed: &str) -> bool {
    item.snippet || typed != item.insert_text
}

/// A pair of brackets of a language.
pub type Brackets = &'static [(char, char)];

/// The brackets of the SR config languages.
pub const SR_BRACKETS: Brackets = &[('{', '}'), ('[', ']')];

/// Far away: the word is nowhere near (`2 << 20`).
pub const FAR: u32 = 2 << 20;

/// `WordDistance`: how many blocks away from the cursor a suggestion's word already
/// stands. It counts while the cursor is where the list was asked for.
#[derive(Clone, Debug, Default)]
pub struct WordDistance {
    position: usize,
    /// The ranges of the brackets around the cursor, inside and with the brackets, the
    /// innermost first (with those that take in the line before the bracket).
    ranges: Vec<Range<usize>>,
    words: HashMap<String, Vec<Range<usize>>>,
}

impl WordDistance {
    /// For the cursor at `position` in `text`. `code` tells whether an offset is code (no
    /// string, no comment): brackets elsewhere do not count.
    pub fn new(
        text: &str,
        position: usize,
        words: Words,
        brackets: Brackets,
        code: &dyn Fn(usize) -> bool,
    ) -> Self {
        let ranges = bracket_ranges(text, position, brackets, code);
        let Some(inner) = ranges.first() else {
            return Self::default();
        };
        // The words of the innermost block's lines but its last.
        let first = text[..inner.start].rfind('\n').map_or(0, |at| at + 1);
        let last = text[..inner.end].rfind('\n').map_or(0, |at| at + 1);
        let mut found: HashMap<String, Vec<Range<usize>>> = HashMap::new();
        let mut start = first;
        for line in text[first..last.max(first)].split_inclusive('\n') {
            let content = line.trim_end_matches(['\n', '\r']);
            for word in words.all(content) {
                let name = &content[word.clone()];
                if !is_number(name) {
                    found
                        .entry(name.to_string())
                        .or_default()
                        .push(start + word.start..start + word.end);
                }
            }
            start += line.len();
        }
        let line_start = text[..position].rfind('\n').map_or(0, |at| at + 1);
        let line = text[line_start..].split('\n').next().unwrap_or("");
        let until = words.until(line, position - line_start);
        found.remove(&line[until]);
        Self {
            position,
            ranges,
            words: found,
        }
    }

    /// The distance of an item for the cursor at `cursor`, asked for at `anchor`.
    pub fn distance(&self, cursor: usize, anchor: usize, item: &SuggestItem) -> u32 {
        if self.ranges.is_empty() || cursor != self.position {
            return 0;
        }
        if item.kind == kind::KEYWORD {
            return FAR;
        }
        let Some(places) = self
            .words
            .get(&item.label)
            .filter(|places| !places.is_empty())
        else {
            return FAR;
        };
        // The word's place at the anchor, or the last before it.
        let best = match places.binary_search_by(|place| place.start.cmp(&anchor)) {
            Ok(at) => &places[at],
            Err(at) => &places[at.saturating_sub(1)],
        };
        let mut distance = self.ranges.len() as u32;
        for range in &self.ranges {
            if !(range.start <= best.start && best.end <= range.end) {
                break;
            }
            distance -= 1;
        }
        distance
    }
}

/// `BracketSelectionRangeProvider`: the ranges of the bracket pairs around a place, each
/// inside its brackets and with them, innermost first; a pair over several lines also from
/// the start of its line, and from the line before when that line leads to it.
fn bracket_ranges(
    text: &str,
    position: usize,
    brackets: Brackets,
    code: &dyn Fn(usize) -> bool,
) -> Vec<Range<usize>> {
    let opening = |c: char| brackets.iter().position(|(open, _)| *open == c);
    let closing = |c: char| brackets.iter().position(|(_, close)| *close == c);
    // To the right: the closing brackets that close nothing opened after the place.
    let mut counts = vec![0usize; brackets.len()];
    let mut closers: Vec<Vec<usize>> = vec![Vec::new(); brackets.len()];
    for (at, c) in text[position..].char_indices() {
        let at = position + at;
        if let Some(kind) = opening(c).filter(|_| code(at)) {
            counts[kind] += 1;
        } else if let Some(kind) = closing(c).filter(|_| code(at)) {
            if counts[kind] == 0 {
                closers[kind].push(at);
            } else {
                counts[kind] -= 1;
            }
        }
    }
    // To the left: each opening bracket that is not closed before the place takes the
    // next of those.
    let mut counts = vec![0usize; brackets.len()];
    let mut taken = vec![0usize; brackets.len()];
    let mut ranges = Vec::new();
    let line_of = |at: usize| text[..at].rfind('\n').map_or(0, |start| start + 1);
    let first_ink = |line_start: usize| {
        let line = text[line_start..].split('\n').next().unwrap_or("");
        line.find(|c: char| !c.is_whitespace())
            .map(|column| line_start + column)
    };
    for (at, c) in text[..position].char_indices().rev() {
        if let Some(kind) = closing(c).filter(|_| code(at)) {
            counts[kind] += 1;
        } else if let Some(kind) = opening(c).filter(|_| code(at)) {
            if counts[kind] > 0 {
                counts[kind] -= 1;
                continue;
            }
            let Some(close) = closers[kind].get(taken[kind]).copied() else {
                continue;
            };
            taken[kind] += 1;
            let outer = at..close + 1;
            ranges.push(at + 1..close);
            ranges.push(outer.clone());
            // A pair over several lines.
            if !text[outer.clone()].contains('\n') {
                continue;
            }
            let start_line = line_of(at);
            if let Some(ink) = first_ink(start_line).filter(|ink| *ink != at) {
                ranges.push(ink..outer.end);
                ranges.push(start_line..outer.end);
            }
            if start_line > 0 {
                let above = line_of(start_line - 1);
                let above_text = &text[above..start_line - 1];
                let last_ink = above_text
                    .char_indices()
                    .rev()
                    .find(|(_, c)| !c.is_whitespace())
                    .map(|(column, c)| above + column + c.len_utf8());
                if let Some(ink) = first_ink(above)
                    && ink - above == at - start_line
                    && last_ink != Some(ink)
                {
                    ranges.push(ink..outer.end);
                    ranges.push(above..outer.end);
                }
            }
        }
    }
    ranges
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    /// Monaco's `CompletionModel` on these items (run under Node): the line before the
    /// word, how far before its end the items' range starts, what was typed when the list
    /// was asked for, the items, their first order, and for each text typed after that the
    /// items kept with their scores and the places matched.
    const MODELS: &str = r##"
{"line":"        ","back":0,"first":"","specs":[{"label":"access"},{"label":"admin-state"},{"label":"apply-groups"},{"label":"apply-groups-exclude"},{"label":"connector"},{"label":"ddm-events"},{"label":"description"},{"label":"dwdm"},{"label":"ethernet"},{"label":"hybrid-buffer-allocation"},{"label":"modify-buffer-allocation"},{"label":"network"},{"label":"oper-group"},{"label":"otu"},{"label":"sonet-sdh"},{"label":"tdm"},{"label":"transceiver"},{"label":"Admin"},{"label":"adminState"},{"label":"state-admin"},{"label":"ADM"},{"label":"a"},{"label":"ad"},{"label":"été"},{"label":"port 1/1/c1"},{"label":"System"},{"label":"system"},{"label":"sys_name"},{"label":"SYS"}],"order":["a","access","ad","ADM","Admin","admin-state","adminState","apply-groups","apply-groups-exclude","connector","ddm-events","description","dwdm","ethernet","hybrid-buffer-allocation","modify-buffer-allocation","network","oper-group","otu","port 1/1/c1","sonet-sdh","state-admin","SYS","sys_name","System","system","tdm","transceiver","été"],"steps":[["",[["a",-100,[]],["access",-100,[]],["ad",-100,[]],["ADM",-100,[]],["Admin",-100,[]],["admin-state",-100,[]],["adminState",-100,[]],["apply-groups",-100,[]],["apply-groups-exclude",-100,[]],["connector",-100,[]],["ddm-events",-100,[]],["description",-100,[]],["dwdm",-100,[]],["ethernet",-100,[]],["hybrid-buffer-allocation",-100,[]],["modify-buffer-allocation",-100,[]],["network",-100,[]],["oper-group",-100,[]],["otu",-100,[]],["port 1/1/c1",-100,[]],["sonet-sdh",-100,[]],["state-admin",-100,[]],["SYS",-100,[]],["sys_name",-100,[]],["System",-100,[]],["system",-100,[]],["tdm",-100,[]],["transceiver",-100,[]],["été",-100,[]]]],["a",[["a",4,[0]],["access",2,[0]],["ad",2,[0]],["admin-state",2,[0]],["adminState",2,[0]],["apply-groups",2,[0]],["apply-groups-exclude",2,[0]],["ADM",0,[0]],["Admin",0,[0]],["state-admin",-9,[6]],["hybrid-buffer-allocation",-17,[14]],["modify-buffer-allocation",-17,[14]]]],["ad",[["ad",12,[1,0]],["admin-state",10,[1,0]],["adminState",10,[1,0]],["Admin",8,[1,0]],["ADM",5,[1,0]],["state-admin",-7,[7,6]],["apply-groups-exclude",-19,[18,0]]]],["adm",[["admin-state",18,[2,1,0]],["adminState",18,[2,1,0]],["Admin",16,[2,1,0]],["ADM",14,[2,1,0]],["state-admin",-5,[8,7,6]]]],["admi",[["admin-state",26,[3,2,1,0]],["adminState",26,[3,2,1,0]],["Admin",24,[3,2,1,0]],["state-admin",-3,[9,8,7,6]]]],["ad",[["ad",12,[1,0]],["admin-state",10,[1,0]],["adminState",10,[1,0]],["Admin",8,[1,0]],["ADM",5,[1,0]],["state-admin",-7,[7,6]],["apply-groups-exclude",-19,[18,0]]]],["a",[["a",4,[0]],["access",2,[0]],["ad",2,[0]],["admin-state",2,[0]],["adminState",2,[0]],["apply-groups",2,[0]],["apply-groups-exclude",2,[0]],["ADM",0,[0]],["Admin",0,[0]],["state-admin",-9,[6]],["hybrid-buffer-allocation",-17,[14]],["modify-buffer-allocation",-17,[14]]]],["as",[["adminState",0,[5,0]],["admin-state",-1,[6,0]],["access",-5,[4,0]],["apply-groups",-12,[11,0]],["apply-groups-exclude",-12,[11,0]]]],["ast",[["adminState",2,[6,5,0]],["admin-state",1,[7,6,0]]]],["x",[]]]}
{"line":"    ","back":0,"first":"","specs":[{"label":"access","kind":8,"sortText":"zaccess"},{"label":"admin-state","kind":9},{"label":"apply-groups","kind":9},{"label":"apply-groups-exclude","kind":8},{"label":"connector","kind":9,"sortText":"zconnector"},{"label":"ddm-events","kind":9},{"label":"description","kind":8},{"label":"dwdm","kind":9},{"label":"ethernet","kind":9,"sortText":"zethernet"},{"label":"hybrid-buffer-allocation","kind":8},{"label":"modify-buffer-allocation","kind":9},{"label":"network","kind":9},{"label":"oper-group","kind":8,"sortText":"zoper-group"},{"label":"otu","kind":9},{"label":"sonet-sdh","kind":9},{"label":"tdm","kind":8},{"label":"transceiver","kind":9,"sortText":"ztransceiver"},{"label":"Admin","kind":9},{"label":"adminState","kind":8},{"label":"state-admin","kind":9},{"label":"ADM","kind":9,"sortText":"zADM"},{"label":"a","kind":8},{"label":"ad","kind":9},{"label":"été","kind":9},{"label":"port 1/1/c1","kind":8,"sortText":"zport 1/1/c1"},{"label":"System","kind":9},{"label":"system","kind":9},{"label":"sys_name","kind":8},{"label":"SYS","kind":9,"sortText":"zSYS"}],"order":["a","ad","Admin","admin-state","adminState","apply-groups","apply-groups-exclude","ddm-events","description","dwdm","hybrid-buffer-allocation","modify-buffer-allocation","network","otu","sonet-sdh","state-admin","sys_name","System","system","tdm","access","ADM","connector","ethernet","oper-group","port 1/1/c1","SYS","transceiver","été"],"steps":[["",[["a",-100,[]],["ad",-100,[]],["Admin",-100,[]],["admin-state",-100,[]],["adminState",-100,[]],["apply-groups",-100,[]],["apply-groups-exclude",-100,[]],["ddm-events",-100,[]],["description",-100,[]],["dwdm",-100,[]],["hybrid-buffer-allocation",-100,[]],["modify-buffer-allocation",-100,[]],["network",-100,[]],["otu",-100,[]],["sonet-sdh",-100,[]],["state-admin",-100,[]],["sys_name",-100,[]],["System",-100,[]],["system",-100,[]],["tdm",-100,[]],["access",-100,[]],["ADM",-100,[]],["connector",-100,[]],["ethernet",-100,[]],["oper-group",-100,[]],["port 1/1/c1",-100,[]],["SYS",-100,[]],["transceiver",-100,[]],["été",-100,[]]]],["s",[["sonet-sdh",2,[0]],["state-admin",2,[0]],["sys_name",2,[0]],["system",2,[0]],["System",0,[0]],["SYS",0,[0]],["adminState",-8,[5]],["admin-state",-9,[6]]]],["sy",[["sys_name",10,[1,0]],["system",10,[1,0]],["System",8,[1,0]],["SYS",5,[1,0]]]],["sys",[["sys_name",18,[2,1,0]],["system",18,[2,1,0]],["System",16,[2,1,0]],["SYS",14,[2,1,0]]]],["sysn",[["sys_name",19,[4,2,1,0]]]]]}
{"line":"port ","back":0,"first":"","specs":[{"label":"access","filterText":"eth-access"},{"label":"admin-state"},{"label":"apply-groups"},{"label":"apply-groups-exclude"},{"label":"connector"},{"label":"ddm-events","filterText":"eth-ddm-events"},{"label":"description"},{"label":"dwdm"},{"label":"ethernet"},{"label":"hybrid-buffer-allocation"},{"label":"modify-buffer-allocation","filterText":"eth-modify-buffer-allocation"},{"label":"network"},{"label":"oper-group"},{"label":"otu"},{"label":"sonet-sdh"},{"label":"tdm","filterText":"eth-tdm"},{"label":"transceiver"},{"label":"Admin"},{"label":"adminState"},{"label":"state-admin"},{"label":"ADM","filterText":"eth-ADM"},{"label":"a"},{"label":"ad"},{"label":"été"},{"label":"port 1/1/c1"},{"label":"System","filterText":"eth-System"},{"label":"system"},{"label":"sys_name"},{"label":"SYS"}],"order":["a","access","ad","ADM","Admin","admin-state","adminState","apply-groups","apply-groups-exclude","connector","ddm-events","description","dwdm","ethernet","hybrid-buffer-allocation","modify-buffer-allocation","network","oper-group","otu","port 1/1/c1","sonet-sdh","state-admin","SYS","sys_name","System","system","tdm","transceiver","été"],"steps":[["",[["a",-100,[]],["access",-100,[]],["ad",-100,[]],["ADM",-100,[]],["Admin",-100,[]],["admin-state",-100,[]],["adminState",-100,[]],["apply-groups",-100,[]],["apply-groups-exclude",-100,[]],["connector",-100,[]],["ddm-events",-100,[]],["description",-100,[]],["dwdm",-100,[]],["ethernet",-100,[]],["hybrid-buffer-allocation",-100,[]],["modify-buffer-allocation",-100,[]],["network",-100,[]],["oper-group",-100,[]],["otu",-100,[]],["port 1/1/c1",-100,[]],["sonet-sdh",-100,[]],["state-admin",-100,[]],["SYS",-100,[]],["sys_name",-100,[]],["System",-100,[]],["system",-100,[]],["tdm",-100,[]],["transceiver",-100,[]],["été",-100,[]]]],["e",[["access",2,[3]],["ADM",2,[]],["ddm-events",2,[4]],["ethernet",2,[0]],["modify-buffer-allocation",2,[11]],["System",2,[4]],["tdm",2,[]],["apply-groups-exclude",-16,[13]]]],["et",[["access",10,[]],["ADM",10,[]],["ddm-events",10,[8,4]],["ethernet",10,[1,0]],["modify-buffer-allocation",10,[20,11]],["System",10,[3]],["tdm",10,[0]]]],["eth",[["access",18,[]],["ADM",18,[]],["ddm-events",18,[]],["ethernet",18,[2,1,0]],["modify-buffer-allocation",18,[]],["System",18,[]],["tdm",18,[]]]],["ethx",[]]]}
{"line":"  x ","back":1,"first":" ","specs":[{"label":"access"},{"label":"admin-state"},{"label":"apply-groups"},{"label":"apply-groups-exclude"},{"label":"connector"},{"label":"ddm-events"},{"label":"description"},{"label":"dwdm"},{"label":"ethernet"},{"label":"hybrid-buffer-allocation"},{"label":"modify-buffer-allocation"},{"label":"network"},{"label":"oper-group"},{"label":"otu"},{"label":"sonet-sdh"},{"label":"tdm"},{"label":"transceiver"},{"label":"Admin"},{"label":"adminState"},{"label":"state-admin"},{"label":"ADM"},{"label":"a"},{"label":"ad"},{"label":"été"},{"label":"port 1/1/c1"},{"label":"System"},{"label":"system"},{"label":"sys_name"},{"label":"SYS"}],"order":["a","access","ad","ADM","Admin","admin-state","adminState","apply-groups","apply-groups-exclude","connector","ddm-events","description","dwdm","ethernet","hybrid-buffer-allocation","modify-buffer-allocation","network","oper-group","otu","port 1/1/c1","sonet-sdh","state-admin","SYS","sys_name","System","system","tdm","transceiver","été"],"steps":[[" ",[["a",-100,[]],["access",-100,[]],["ad",-100,[]],["ADM",-100,[]],["Admin",-100,[]],["admin-state",-100,[]],["adminState",-100,[]],["apply-groups",-100,[]],["apply-groups-exclude",-100,[]],["connector",-100,[]],["ddm-events",-100,[]],["description",-100,[]],["dwdm",-100,[]],["ethernet",-100,[]],["hybrid-buffer-allocation",-100,[]],["modify-buffer-allocation",-100,[]],["network",-100,[]],["oper-group",-100,[]],["otu",-100,[]],["port 1/1/c1",-100,[]],["sonet-sdh",-100,[]],["state-admin",-100,[]],["SYS",-100,[]],["sys_name",-100,[]],["System",-100,[]],["system",-100,[]],["tdm",-100,[]],["transceiver",-100,[]],["été",-100,[]]]],[" a",[["a",4,[0]],["access",4,[0]],["ad",4,[0]],["ADM",4,[0]],["admin-state",4,[0]],["adminState",4,[0]],["apply-groups",4,[0]],["apply-groups-exclude",4,[0]],["Admin",2,[0]],["state-admin",-7,[6]],["hybrid-buffer-allocation",-15,[14]],["modify-buffer-allocation",-15,[14]]]],[" ap",[["apply-groups",12,[1,0]],["apply-groups-exclude",12,[1,0]]]],[" apg",[["apply-groups",10,[6,1,0]],["apply-groups-exclude",10,[6,1,0]]]]]}
{"line":"","back":0,"first":"","specs":[{"label":"access","start":1},{"label":"admin-state","start":1},{"label":"apply-groups","start":1},{"label":"apply-groups-exclude","start":1},{"label":"connector","start":1},{"label":"ddm-events","start":1},{"label":"description","start":1},{"label":"dwdm","start":1},{"label":"ethernet","start":1},{"label":"hybrid-buffer-allocation","start":1},{"label":"modify-buffer-allocation","start":1},{"label":"network","start":1},{"label":"oper-group","start":1},{"label":"otu","start":1},{"label":"sonet-sdh","start":1},{"label":"tdm","start":1},{"label":"transceiver","start":1},{"label":"Admin","start":1},{"label":"adminState","start":1},{"label":"state-admin","start":1},{"label":"ADM","start":1},{"label":"a","start":1},{"label":"ad","start":1},{"label":"été","start":1},{"label":"port 1/1/c1","start":1},{"label":"System","start":1},{"label":"system","start":1},{"label":"sys_name","start":1},{"label":"SYS","start":1}],"order":["a","access","ad","ADM","Admin","admin-state","adminState","apply-groups","apply-groups-exclude","connector","ddm-events","description","dwdm","ethernet","hybrid-buffer-allocation","modify-buffer-allocation","network","oper-group","otu","port 1/1/c1","sonet-sdh","state-admin","SYS","sys_name","System","system","tdm","transceiver","été"],"steps":[["",[["a",-100,[]],["access",-100,[]],["ad",-100,[]],["ADM",-100,[]],["Admin",-100,[]],["admin-state",-100,[]],["adminState",-100,[]],["apply-groups",-100,[]],["apply-groups-exclude",-100,[]],["connector",-100,[]],["ddm-events",-100,[]],["description",-100,[]],["dwdm",-100,[]],["ethernet",-100,[]],["hybrid-buffer-allocation",-100,[]],["modify-buffer-allocation",-100,[]],["network",-100,[]],["oper-group",-100,[]],["otu",-100,[]],["port 1/1/c1",-100,[]],["sonet-sdh",-100,[]],["state-admin",-100,[]],["SYS",-100,[]],["sys_name",-100,[]],["System",-100,[]],["system",-100,[]],["tdm",-100,[]],["transceiver",-100,[]],["été",-100,[]]]],["a",[["a",4,[0]],["access",2,[0]],["ad",2,[0]],["admin-state",2,[0]],["adminState",2,[0]],["apply-groups",2,[0]],["apply-groups-exclude",2,[0]],["ADM",0,[0]],["Admin",0,[0]],["state-admin",-9,[6]],["hybrid-buffer-allocation",-17,[14]],["modify-buffer-allocation",-17,[14]]]],["ac",[["access",10,[1,0]],["apply-groups-exclude",-16,[15,0]],["hybrid-buffer-allocation",-24,[18,14]],["modify-buffer-allocation",-24,[18,14]]]],["acc",[["access",18,[2,1,0]]]],["acces",[["access",34,[4,3,2,1,0]]]],["access",[["access",44,[5,4,3,2,1,0]]]],["accesss",[]]]}
"##;

    #[test]
    fn items_are_narrowed_and_ranked_as_monaco_does() {
        let mut steps = 0;
        for line in MODELS.lines().filter(|line| !line.trim().is_empty()) {
            let run: Value = serde_json::from_str(line).unwrap();
            let before = run["line"].as_str().unwrap();
            let first = run["first"].as_str().unwrap();
            let position = before.len() + first.len();
            let items: Vec<SuggestItem> = run["specs"]
                .as_array()
                .unwrap()
                .iter()
                .map(|spec| {
                    let start = spec["start"].as_u64().map_or(
                        before.len() - run["back"].as_u64().unwrap() as usize,
                        |start| start as usize - 1,
                    );
                    SuggestItem {
                        label: spec["label"].as_str().unwrap().to_string(),
                        kind: spec["kind"].as_u64().unwrap_or(9) as u8,
                        filter_text: spec["filterText"].as_str().map(str::to_string),
                        sort_text: spec["sortText"].as_str().map(str::to_string),
                        range: start..position,
                        ..SuggestItem::default()
                    }
                })
                .collect();
            let mut model = CompletionModel::new(items, position);
            let order: Vec<&str> = model
                .items()
                .iter()
                .map(|item| item.label.as_str())
                .collect();
            assert_eq!(serde_json::json!(order), run["order"]);
            for step in run["steps"].as_array().unwrap() {
                let text = format!("{before}{}", step[0].as_str().unwrap());
                model.filter(text.len(), &|from| text[from..].to_string(), &|_| 0);
                let kept: Vec<Value> = model
                    .entries()
                    .iter()
                    .map(|entry| {
                        serde_json::json!([
                            model.items()[entry.item].label,
                            entry.score.score,
                            entry.score.positions
                        ])
                    })
                    .collect();
                assert_eq!(
                    Value::Array(kept),
                    step[1],
                    "typed {:?} after {before:?}",
                    step[0]
                );
                steps += 1;
            }
        }
        assert_eq!(steps, 31);
    }

    #[test]
    fn words_and_the_line_as_the_list_reads_it() {
        let line = "    admin-state enable 10 1/1/c1";
        assert_eq!(Words::Sr.all(line), [4..15, 16..22, 23..25, 26..32]);
        assert_eq!(
            Words::Usual.all(line),
            [4..9, 10..15, 16..22, 23..25, 26..27, 28..29, 30..32]
        );
        assert_eq!(Words::Sr.at(line, 15), Some(4..15));
        assert_eq!(Words::Sr.at(line, 3), None);
        assert_eq!(Words::Sr.until(line, 9), 4..9);
        assert_eq!(Words::Sr.until(line, 16), 16..16);
        // At the end of a word, or after its first character; not after a number.
        assert!(should_auto_trigger(line, 15, Words::Sr));
        assert!(should_auto_trigger(line, 5, Words::Sr));
        assert!(!should_auto_trigger(line, 9, Words::Sr));
        assert!(!should_auto_trigger(line, 16, Words::Sr));
        assert!(!should_auto_trigger(line, 25, Words::Sr));
        assert!(should_auto_trigger(line, 32, Words::Sr));
        let context = LineContext::new(line, 3, 9, Words::Sr);
        assert_eq!(
            (
                context.leading.as_str(),
                context.word_start,
                context.word.as_str()
            ),
            ("    admin", 4, "admin")
        );
        assert_eq!(context.leading_whitespace(), "    ");
        for (word, number) in [
            ("10", true),
            ("1.5e3", true),
            ("0x1F", true),
            ("1/1/c1", false),
            ("e", false),
            ("inf", false),
            ("-", false),
        ] {
            assert_eq!(is_number(word), number, "{word}");
        }
    }

    #[test]
    fn items_come_in_the_order_of_their_sort_text_then_label_then_kind() {
        let item = |label: &str, sort: Option<&str>, kind: u8| SuggestItem {
            label: label.to_string(),
            sort_text: sort.map(str::to_string),
            kind,
            ..SuggestItem::default()
        };
        let order: Vec<(String, u8)> = sorted(vec![
            item("b", None, 9),
            item("B", None, 9),
            item("a", Some("z"), 9),
            item("c", Some("A"), 9),
            item("b", None, 8),
            item("é", None, 9),
        ])
        .into_iter()
        .map(|item| (item.label, item.kind))
        .collect();
        let named = |label: &str, kind: u8| (label.to_string(), kind);
        assert_eq!(
            order,
            [
                named("c", 9),
                named("B", 9),
                named("b", 8),
                named("b", 9),
                named("a", 9),
                named("é", 9)
            ]
        );
        assert_eq!(kind_of_lsp(Some(9)), kind::MODULE);
        assert_eq!(kind_of_lsp(Some(10)), kind::PROPERTY);
        assert_eq!(kind_of_lsp(Some(12)), kind::VALUE);
        assert_eq!(kind_of_lsp(Some(99)), kind::PROPERTY);
        assert_eq!(kind_of_lsp(None), kind::PROPERTY);
        assert_eq!(
            (icon(kind::MODULE), tone(kind::MODULE)),
            ("CodiconSymbolNamespace", Tone::Plain)
        );
        assert_eq!((icon(5), tone(5)), ("CodiconSymbolClass", Tone::Class));
    }

    #[test]
    fn a_word_that_stands_in_the_block_around_the_cursor_is_near() {
        let text = "configure {\n    port 1/1/c1 {\n        admin-state enable\n        ethernet {\n            mode hybrid\n        }\n        # connector {\n        \n    }\n    router \"Base\" {\n    }\n}\n";
        let cursor = text.find("        \n    }").unwrap() + 8;
        let code = |at: usize| {
            let line = text[..at].rfind('\n').map_or(0, |start| start + 1);
            !text[line..at].contains('#')
        };
        let distance = WordDistance::new(text, cursor, Words::Sr, SR_BRACKETS, &code);
        let item = |label: &str, kind: u8| SuggestItem {
            label: label.to_string(),
            kind,
            ..SuggestItem::default()
        };
        // In the block of the port: its own words, and those of the blocks in it.
        assert_eq!(
            distance.distance(cursor, cursor, &item("admin-state", 9)),
            0
        );
        assert_eq!(distance.distance(cursor, cursor, &item("ethernet", 8)), 0);
        assert_eq!(distance.distance(cursor, cursor, &item("mode", 9)), 0);
        // The line that opens the block is outside its brackets.
        assert_eq!(distance.distance(cursor, cursor, &item("port", 8)), 8);
        // Not in the block, in a comment's bracket or a keyword: far.
        assert_eq!(distance.distance(cursor, cursor, &item("router", 8)), FAR);
        assert_eq!(
            distance.distance(cursor, cursor, &item("mode", kind::KEYWORD)),
            FAR
        );
        // Once the cursor is elsewhere nothing is near or far.
        assert_eq!(distance.distance(cursor + 1, cursor, &item("router", 8)), 0);
        assert!(makes_text_edit(&item("access", 8), "acc"));
        let same = SuggestItem {
            insert_text: "access".into(),
            ..item("access", 8)
        };
        assert!(!makes_text_edit(&same, "access"));
        assert!(makes_text_edit(
            &SuggestItem {
                snippet: true,
                ..same
            },
            "access"
        ));
    }
}
