//! What Go to Symbol lists for what was typed (Monaco's `gotoSymbolQuickAccess.ts` with
//! `fuzzyScorer.ts`): the symbols that match, the best first, with the characters that
//! matched; after a colon they are grouped by their kind.

use std::cmp::Ordering;
use std::ops::Range;

use super::fuzzy::{FuzzyOptions, Scored, byte_ranges, create_matches, fuzzy_score};
use super::outline::{ListedSymbol, Place, SymbolKind};

/// What stands for the list when there is nothing to list.
pub const NO_SYMBOLS: &str = "No editor symbols";
pub const NO_MATCHING_SYMBOLS: &str = "No matching editor symbols";

/// A piece of what was typed, as it is scored (`prepareQuery`'s `normalized`): without
/// quotes, stars, ellipses and blanks, and without a hash at its end.
fn normalized(original: &str) -> String {
    let mut text: String = original
        .replace('\\', "/")
        .chars()
        .filter(|c| !matches!(c, '*' | '\u{2026}' | '"') && !is_js_space(*c))
        .collect();
    if text.len() > 1 && text.ends_with('#') {
        text.pop();
    }
    text
}

/// What JavaScript's `\s` matches.
fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

/// `prepareQuery`: what was typed, and its pieces when blanks part it into several.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Query {
    pub original: String,
    pub normalized: String,
    /// The pieces between single blanks that have something to match with, when the text
    /// has a blank in it.
    pub values: Option<Vec<Query>>,
}

impl Query {
    pub fn new(original: &str) -> Self {
        let pieces: Vec<&str> = original.split(' ').collect();
        let values: Vec<Query> = if pieces.len() > 1 {
            pieces
                .into_iter()
                .filter(|piece| !normalized(piece).is_empty())
                .map(|piece| Query {
                    original: piece.to_string(),
                    normalized: normalized(piece),
                    values: None,
                })
                .collect()
        } else {
            Vec::new()
        };
        Self {
            original: original.to_string(),
            normalized: normalized(original),
            values: (!values.is_empty()).then_some(values),
        }
    }

    /// `pieceToQuery` of several pieces: one query of them, blanks between.
    fn of_pieces(pieces: &[Query]) -> Self {
        let original: Vec<&str> = pieces.iter().map(|piece| piece.original.as_str()).collect();
        Self::new(&original.join(" "))
    }

    /// The query without its pieces: scored as one word.
    fn whole(&self) -> Self {
        Self {
            values: None,
            ..self.clone()
        }
    }
}

/// A score and the matched ranges (UTF-16 units of the target).
type Scoring = Option<(i32, Vec<Range<usize>>)>;

/// `scoreFuzzy2`: every piece of the query has to match, and their scores add up.
fn score_fuzzy2(
    target: &Scored,
    query: &Query,
    pattern_start: usize,
    word_start: usize,
) -> Scoring {
    let single = |piece: &Query| -> Scoring {
        let score = fuzzy_score(
            &Scored::new(&piece.normalized),
            pattern_start,
            target,
            word_start,
            FuzzyOptions::WEAK,
        )?;
        Some((score.score, create_matches(&score)))
    };
    match query.values.as_deref() {
        Some(pieces) if pieces.len() > 1 => {
            let mut total = 0;
            let mut matches: Vec<Range<usize>> = Vec::new();
            for piece in pieces {
                let (score, found) = single(piece)?;
                total += score;
                matches.extend(found);
            }
            Some((total, normalize_matches(matches)))
        }
        _ => single(query),
    }
}

/// `normalizeMatches`: in the order of the text, those that touch or overlap as one.
fn normalize_matches(mut matches: Vec<Range<usize>>) -> Vec<Range<usize>> {
    matches.sort_by_key(|range| range.start);
    let mut merged: Vec<Range<usize>> = Vec::new();
    for range in matches {
        match merged.last_mut() {
            Some(last) if last.end >= range.start && range.end >= last.start => {
                last.start = last.start.min(range.start);
                last.end = last.end.max(range.end);
            }
            _ => merged.push(range),
        }
    }
    merged
}

/// The name of a kind's glyph in Monaco's labels (`SymbolKinds.toIcon(kind).id`): a
/// symbol is scored as the label "$(glyph) name" from where the name starts.
fn icon_id(kind: SymbolKind) -> &'static str {
    match kind.0 {
        0 => "symbol-file",
        1 => "symbol-module",
        2 => "symbol-namespace",
        3 => "symbol-package",
        4 => "symbol-class",
        5 => "symbol-method",
        7 => "symbol-field",
        8 => "symbol-constructor",
        9 => "symbol-enum",
        10 => "symbol-interface",
        11 => "symbol-function",
        12 => "symbol-variable",
        13 => "symbol-constant",
        14 => "symbol-string",
        15 => "symbol-number",
        16 => "symbol-boolean",
        17 => "symbol-array",
        18 => "symbol-object",
        19 => "symbol-key",
        20 => "symbol-null",
        21 => "symbol-enum-member",
        22 => "symbol-struct",
        23 => "symbol-event",
        24 => "symbol-operator",
        25 => "symbol-type-parameter",
        _ => "symbol-property",
    }
}

/// One row of the list.
#[derive(Clone, Debug, PartialEq)]
pub struct SymbolPick {
    /// Which of the listed symbols it is.
    pub index: usize,
    pub kind: SymbolKind,
    pub score: Option<i32>,
    /// The symbol's name without the blanks around it.
    pub name: String,
    /// The name of what the symbol is in, shown after its name.
    pub container: String,
    /// The bytes of the name, and of the container's name, that matched what was typed.
    pub name_matches: Vec<Range<usize>>,
    pub container_matches: Vec<Range<usize>>,
    /// What the row says at its right end: the heading of the group it starts.
    pub heading: Option<String>,
    /// All of the symbol, and where the cursor goes for it.
    pub range: (Place, Place),
    pub target: Place,
}

/// `doGetSymbolPicks`: the rows for `typed`, which is what stands after the "@".
pub fn symbol_picks(symbols: &[ListedSymbol], typed: &str) -> Vec<SymbolPick> {
    let query = Query::new(typed);
    let by_kind = query.original.starts_with(':');
    let filter_pos = usize::from(by_kind);
    // With several pieces the first is for the symbol and the others for what it is in.
    let (symbol_query, container_query) = match query.values.as_deref() {
        Some(pieces) if pieces.len() > 1 => (
            Query::new(&pieces[0].original),
            Some(Query::of_pieces(&pieces[1..])),
        ),
        _ => (query.clone(), None),
    };
    let split = container_query.is_some();
    let scores = query.original.encode_utf16().count() > filter_pos;

    let mut picks = Vec::new();
    for (index, symbol) in symbols.iter().enumerate() {
        let name = symbol.name.trim_matches(' ');
        let label = format!("$({}) {name}", icon_id(symbol.kind));
        let offset = label.encode_utf16().count() - name.encode_utf16().count();
        let label = Scored::new(&label);
        let mut scoring: Scoring = None;
        let mut container_matches = Vec::new();
        if scores {
            // All that was typed may be the symbol's name; then what holds it is not asked.
            let mut skip_container = false;
            if split {
                scoring = score_fuzzy2(&label, &query.whole(), filter_pos, offset);
                skip_container = scoring.is_some();
            }
            if scoring.is_none() {
                scoring = score_fuzzy2(&label, &symbol_query, filter_pos, offset);
                if scoring.is_none() {
                    continue;
                }
            }
            if !skip_container && let Some(container_query) = &container_query {
                let container = (!symbol.container.is_empty()
                    && !container_query.original.is_empty())
                .then(|| score_fuzzy2(&Scored::new(&symbol.container), container_query, 0, 0))
                .flatten();
                let Some((container_score, matches)) = container else {
                    continue;
                };
                if let Some((score, _)) = scoring.as_mut() {
                    *score += container_score;
                }
                container_matches = byte_ranges(&symbol.container, &matches);
            }
        }
        let (score, name_matches) = match scoring {
            Some((score, matches)) => {
                let matches: Vec<Range<usize>> = matches
                    .into_iter()
                    .map(|range| {
                        range.start.saturating_sub(offset)..range.end.saturating_sub(offset)
                    })
                    .collect();
                (Some(score), byte_ranges(name, &matches))
            }
            None => (None, Vec::new()),
        };
        picks.push(SymbolPick {
            index,
            kind: symbol.kind,
            score,
            name: name.to_string(),
            container: symbol.container.clone(),
            name_matches,
            container_matches,
            heading: None,
            range: symbol.range,
            target: symbol.selection.0,
        });
    }

    let by_score = |a: &SymbolPick, b: &SymbolPick| match (a.score, b.score) {
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(a_score), Some(b_score)) if a_score != b_score => b_score.cmp(&a_score),
        _ => a.index.cmp(&b.index),
    };
    if by_kind {
        // The headings are compared with the count's place still in them.
        let heading = |pick: &SymbolPick| pick.kind.group_label_template();
        picks.sort_by(|a, b| heading(a).cmp(&heading(b)).then_with(|| by_score(a, b)));
        let mut start = 0;
        while start < picks.len() {
            let kind = picks[start].kind;
            let count = picks[start..]
                .iter()
                .take_while(|pick| pick.kind == kind)
                .count();
            picks[start].heading = Some(kind.group_label(count));
            start += count;
        }
    } else {
        picks.sort_by(by_score);
        let count = picks.len();
        if let Some(first) = picks.first_mut() {
            first.heading = Some(format!("symbols ({count})"));
        }
    }
    picks
}

/// The row to start on while nothing is typed: the last one whose symbol the cursor is
/// in (`Range.containsPosition` of the symbol's range).
pub fn enclosing(picks: &[SymbolPick], cursor: Place) -> Option<usize> {
    picks
        .iter()
        .rposition(|pick| pick.range.0 <= cursor && cursor <= pick.range.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(table: &str) -> impl Iterator<Item = serde_json::Value> + '_ {
        table
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| serde_json::from_str(line.trim()).expect("a row of the table"))
    }

    fn ranges(value: &serde_json::Value) -> Vec<Range<usize>> {
        value
            .as_array()
            .unwrap()
            .iter()
            .map(|range| range[0].as_u64().unwrap() as usize..range[1].as_u64().unwrap() as usize)
            .collect()
    }

    /// `prepareQuery` of Monaco 0.58: what was typed, its `normalized`, and its `values`
    /// with each one's `original` and `normalized`.
    const QUERIES: &str = r##"
["","",null]
["port","port",null]
["port conf","portconf",[["port","port"],["conf","conf"]]]
["adm port","admport",[["adm","adm"],["port","port"]]]
["router base","routerbase",[["router","router"],["base","base"]]]
[":",":",null]
[":adm",":adm",null]
[":port conf",":portconf",[[":port",":port"],["conf","conf"]]]
["to pe2","tope2",[["to","to"],["pe2","pe2"]]]
["\"Base\"","Base",null]
["sys*","sys",null]
["if#","if",null]
["#","#",null]
["a b c","abc",[["a","a"],["b","b"],["c","c"]]]
[" port ","port",[["port","port"]]]
["x y","xy",[["x","x"],["y","y"]]]
"##;

    #[test]
    fn what_was_typed_is_prepared_as_monaco_prepares_it() {
        for row in rows(QUERIES) {
            let query = Query::new(row[0].as_str().unwrap());
            assert_eq!(query.normalized, row[1].as_str().unwrap(), "{row}");
            let values: Option<Vec<(String, String)>> = query.values.map(|values| {
                values
                    .into_iter()
                    .map(|value| (value.original, value.normalized))
                    .collect()
            });
            let expected: Option<Vec<(String, String)>> =
                serde_json::from_value(row[2].clone()).unwrap();
            assert_eq!(values, expected, "{row}");
        }
    }

    /// `scoreFuzzy2`: what was typed; a label, where its name starts and where the
    /// pattern does, scored as one word, with the matches; and a container's name scored
    /// with all the pieces.
    const SCORES: &str = r##"
["","$(symbol-struct) port 1/1/c1",17,0,null,[],"configure",null,[]]
["","$(symbol-struct) router \"Base\"",17,0,null,[],"configure",null,[]]
["port","$(symbol-struct) port 1/1/c1",17,0,6,[[17,21]],"configure",null,[]]
["port","$(symbol-struct) router \"Base\"",17,0,null,[],"configure",null,[]]
["port conf","$(symbol-struct) port 1/1/c1",17,0,null,[],"configure",null,[]]
["port conf","$(symbol-struct) router \"Base\"",17,0,null,[],"configure",null,[]]
["adm port","$(symbol-struct) port 1/1/c1",17,0,null,[],"configure",null,[]]
["adm port","$(symbol-struct) router \"Base\"",17,0,null,[],"configure",null,[]]
["router base","$(symbol-struct) port 1/1/c1",17,0,null,[],"configure",null,[]]
["router base","$(symbol-struct) router \"Base\"",17,0,16,[[17,23],[25,29]],"configure",null,[]]
[":","$(symbol-struct) port 1/1/c1",17,1,null,[],"configure",null,[]]
[":","$(symbol-struct) router \"Base\"",17,1,null,[],"configure",null,[]]
[":adm","$(symbol-struct) port 1/1/c1",17,1,null,[],"configure",null,[]]
[":adm","$(symbol-struct) router \"Base\"",17,1,null,[],"configure",null,[]]
[":port conf","$(symbol-struct) port 1/1/c1",17,1,null,[],"configure",null,[]]
[":port conf","$(symbol-struct) router \"Base\"",17,1,null,[],"configure",null,[]]
["to pe2","$(symbol-struct) port 1/1/c1",17,0,null,[],"configure",null,[]]
["to pe2","$(symbol-struct) router \"Base\"",17,0,null,[],"configure",null,[]]
["\"Base\"","$(symbol-struct) port 1/1/c1",17,0,null,[],"configure",null,[]]
["\"Base\"","$(symbol-struct) router \"Base\"",17,0,-3,[[25,29]],"configure",null,[]]
["sys*","$(symbol-struct) port 1/1/c1",17,0,null,[],"configure",null,[]]
["sys*","$(symbol-struct) router \"Base\"",17,0,null,[],"configure",null,[]]
["if#","$(symbol-struct) port 1/1/c1",17,0,null,[],"configure",null,[]]
["if#","$(symbol-struct) router \"Base\"",17,0,null,[],"configure",null,[]]
["#","$(symbol-struct) port 1/1/c1",17,0,null,[],"configure",null,[]]
["#","$(symbol-struct) router \"Base\"",17,0,null,[],"configure",null,[]]
["a b c","$(symbol-struct) port 1/1/c1",17,0,null,[],"configure",null,[]]
["a b c","$(symbol-struct) router \"Base\"",17,0,null,[],"configure",null,[]]
[" port ","$(symbol-struct) port 1/1/c1",17,0,6,[[17,21]],"configure",null,[]]
[" port ","$(symbol-struct) router \"Base\"",17,0,null,[],"configure",null,[]]
["x y","$(symbol-struct) port 1/1/c1",17,0,null,[],"configure",null,[]]
["x y","$(symbol-struct) router \"Base\"",17,0,null,[],"configure",null,[]]
"##;

    #[test]
    fn labels_and_containers_are_scored_as_monaco_scores_them() {
        for row in rows(SCORES) {
            let query = Query::new(row[0].as_str().unwrap());
            let label = score_fuzzy2(
                &Scored::new(row[1].as_str().unwrap()),
                &query.whole(),
                row[3].as_u64().unwrap() as usize,
                row[2].as_u64().unwrap() as usize,
            );
            assert_eq!(
                label.as_ref().map(|(score, _)| i64::from(*score)),
                row[4].as_i64(),
                "{row}"
            );
            assert_eq!(
                label.map(|(_, m)| m).unwrap_or_default(),
                ranges(&row[5]),
                "{row}"
            );
            let container = score_fuzzy2(&Scored::new(row[6].as_str().unwrap()), &query, 0, 0);
            assert_eq!(
                container.as_ref().map(|(score, _)| i64::from(*score)),
                row[7].as_i64(),
                "{row}"
            );
            assert_eq!(
                container.map(|(_, m)| m).unwrap_or_default(),
                ranges(&row[8]),
                "{row}"
            );
        }
    }

    /// The symbols of a config: name, kind, what holds it, its first and last line.
    const SYMBOLS: &str = r##"
["configure",22,"",0,29]
["port 1/1/c1",22,"configure",1,7]
["admin-state",6,"port 1/1/c1",2,2]
["connector",22,"port 1/1/c1",3,5]
["breakout",6,"connector",4,4]
["port 1/1/c1/1",22,"configure",8,15]
["admin-state",6,"port 1/1/c1/1",9,9]
["description",6,"port 1/1/c1/1",10,10]
["ethernet",22,"port 1/1/c1/1",11,14]
["mode",6,"ethernet",12,12]
["mtu",6,"ethernet",13,13]
["router \"Base\"",22,"configure",16,28]
["autonomous-system",6,"router \"Base\"",17,17]
["interface \"system\"",22,"router \"Base\"",18,23]
["ipv4",22,"interface \"system\"",19,22]
[" padded ",12,"configure",24,24]
"##;

    /// `doGetSymbolPicks` of Monaco 0.58 for those symbols: what was typed, and the rows
    /// with each one's symbol, score, heading, and the matches in its name and in its
    /// container's.
    const PICKS: &str = r##"
["",[[0,null,"symbols (16)",[],[]],[1,null,null,[],[]],[2,null,null,[],[]],[3,null,null,[],[]],[4,null,null,[],[]],[5,null,null,[],[]],[6,null,null,[],[]],[7,null,null,[],[]],[8,null,null,[],[]],[9,null,null,[],[]],[10,null,null,[],[]],[11,null,null,[],[]],[12,null,null,[],[]],[13,null,null,[],[]],[14,null,null,[],[]],[15,null,null,[],[]]]]
["port",[[1,6,"symbols (2)",[[0,4]],[]],[5,6,null,[[0,4]],[]]]]
["adm",[[2,4,"symbols (2)",[[0,3]],[]],[6,4,null,[[0,3]],[]]]]
["port conf",[[1,32,"symbols (2)",[[0,4]],[[0,4]]],[5,32,null,[[0,4]],[[0,4]]]]]
["adm c1/1",[[6,7,"symbols (1)",[[0,3]],[[9,13]]]]]
["router base",[[11,16,"symbols (1)",[[0,6],[8,12]],[]]]]
["sys",[[12,-10,"symbols (2)",[[11,14]],[]],[13,-10,null,[[11,14]],[]]]]
[":",[[2,null,"properties (7)",[],[]],[4,null,null,[],[]],[6,null,null,[],[]],[7,null,null,[],[]],[9,null,null,[],[]],[10,null,null,[],[]],[12,null,null,[],[]],[0,null,"structs (8)",[],[]],[1,null,null,[],[]],[3,null,null,[],[]],[5,null,null,[],[]],[8,null,null,[],[]],[11,null,null,[],[]],[13,null,null,[],[]],[14,null,null,[],[]],[15,null,"variables (1)",[],[]]]]
[":adm",[[2,5,"properties (2)",[[0,3]],[]],[6,5,null,[[0,3]],[]]]]
[":port conf",[[1,33,"structs (2)",[[0,4]],[[0,4]]],[5,33,null,[[0,4]],[[0,4]]]]]
["mt eth",[[10,20,"symbols (1)",[[0,2]],[[0,3]]]]]
["zzz",[]]
["ip sys base",[]]
["\"Base\"",[[11,-3,"symbols (1)",[[8,12]],[]]]]
["a",[[2,0,"symbols (7)",[[0,1]],[]],[6,0,null,[[0,1]],[]],[12,0,null,[[0,1]],[]],[15,-10,null,[[1,2]],[]],[4,-12,null,[[3,4]],[]],[13,-15,null,[[6,7]],[]],[11,-18,null,[[9,10]],[]]]]
["pad",[[15,4,"symbols (1)",[[0,3]],[]]]]
["e",[[8,0,"symbols (12)",[[0,1]],[]],[7,-10,null,[[1,2]],[]],[4,-11,null,[[2,3]],[]],[9,-12,null,[[3,4]],[]],[13,-12,null,[[3,4]],[]],[3,-13,null,[[4,5]],[]],[11,-13,null,[[4,5]],[]],[15,-13,null,[[4,5]],[]],[0,-17,null,[[8,9]],[]],[2,-19,null,[[10,11]],[]],[6,-19,null,[[10,11]],[]],[12,-24,null,[[15,16]],[]]]]
"##;

    fn symbols() -> Vec<ListedSymbol> {
        rows(SYMBOLS)
            .map(|row| {
                let place = |line: &serde_json::Value, column: usize| Place {
                    line: line.as_u64().unwrap() as usize,
                    column,
                };
                ListedSymbol {
                    name: row[0].as_str().unwrap().to_string(),
                    detail: String::new(),
                    kind: SymbolKind(row[1].as_u64().unwrap() as u8),
                    container: row[2].as_str().unwrap().to_string(),
                    range: (place(&row[3], 0), place(&row[4], 0)),
                    selection: (place(&row[3], 4), place(&row[3], 8)),
                }
            })
            .collect()
    }

    #[test]
    fn the_rows_are_monacos() {
        let symbols = symbols();
        let mut count = 0;
        for row in rows(PICKS) {
            let typed = row[0].as_str().unwrap();
            let picks = symbol_picks(&symbols, typed.trim());
            let expected = row[1].as_array().unwrap();
            assert_eq!(picks.len(), expected.len(), "{typed}");
            for (pick, expected) in picks.iter().zip(expected) {
                assert_eq!(pick.index as u64, expected[0].as_u64().unwrap(), "{typed}");
                assert_eq!(pick.score.map(i64::from), expected[1].as_i64(), "{typed}");
                assert_eq!(pick.heading.as_deref(), expected[2].as_str(), "{typed}");
                assert_eq!(pick.name_matches, ranges(&expected[3]), "{typed}");
                assert_eq!(pick.container_matches, ranges(&expected[4]), "{typed}");
            }
            count += 1;
        }
        assert_eq!(count, 17);
    }

    #[test]
    fn the_list_starts_on_the_symbol_the_cursor_is_in() {
        let picks = symbol_picks(&symbols(), "");
        // Line 13 is in configure, in the second port and in its ethernet: the mtu on it
        // is the last of them.
        let at = |line, column| Place { line, column };
        assert_eq!(enclosing(&picks, at(13, 0)), Some(10));
        assert_eq!(enclosing(&picks, at(15, 0)), Some(5));
        assert_eq!(enclosing(&picks, at(40, 0)), None);
    }
}
