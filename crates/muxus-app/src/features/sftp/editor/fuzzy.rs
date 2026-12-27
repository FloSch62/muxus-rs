//! Monaco's fuzzy scoring (`base/common/filters.ts`): how well what was typed matches a
//! word, and which of the word's characters it matched. The suggest widget ranks its
//! entries by it and Go to Symbol its symbols.
//!
//! Positions count UTF-16 units, as the editor these scores come from counts them.

use std::ops::Range;

/// Longer patterns and words are scored by their first units only (`_maxLen`).
const MAX_LEN: usize = 128;

/// `FuzzyScoreOptions`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FuzzyOptions {
    /// The first character typed may match in the middle of a word.
    pub first_match_can_be_weak: bool,
    /// A word that is matched whole comes before the others.
    pub boost_full_match: bool,
}

impl FuzzyOptions {
    /// `FuzzyScoreOptions.default`.
    pub const DEFAULT: Self = Self {
        first_match_can_be_weak: false,
        boost_full_match: true,
    };
    /// What quick picks and `anyScore` score with.
    pub const WEAK: Self = Self {
        first_match_can_be_weak: true,
        boost_full_match: true,
    };
}

/// A text as it is scored: its UTF-16 units, and those of its lowercase.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scored {
    units: Vec<u16>,
    low: Vec<u16>,
}

impl Scored {
    pub fn new(text: &str) -> Self {
        let units: Vec<u16> = text.encode_utf16().collect();
        let mut low: Vec<u16> = text.to_lowercase().encode_utf16().collect();
        if low.len() != units.len() {
            // A letter whose lowercase is longer: unit for unit, so that places agree.
            low = text
                .chars()
                .flat_map(|c| {
                    let mut lower = c.to_lowercase();
                    let folded = match (lower.next(), lower.next()) {
                        (Some(one), None) if one.len_utf16() == c.len_utf16() => one,
                        _ => c,
                    };
                    let mut buffer = [0u16; 2];
                    folded.encode_utf16(&mut buffer).to_vec()
                })
                .collect();
        }
        Self { units, low }
    }

    /// How many UTF-16 units the text has.
    pub fn len(&self) -> usize {
        self.units.len()
    }

    pub fn is_empty(&self) -> bool {
        self.units.is_empty()
    }

    fn from_units(units: Vec<u16>) -> Self {
        Self::new(&String::from_utf16_lossy(&units))
    }
}

/// `FuzzyScore`: the score, where in the word the scoring started, and the places of the
/// matched characters after that start, the last one first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FuzzyScore {
    pub score: i32,
    pub word_start: usize,
    pub positions: Vec<usize>,
}

impl FuzzyScore {
    /// `FuzzyScore.Default`: no match, and a score below any match's.
    pub fn none() -> Self {
        Self {
            score: -100,
            word_start: 0,
            positions: Vec::new(),
        }
    }
}

/// `createMatches`: the matched characters as ranges of the word, in its order.
pub fn create_matches(score: &FuzzyScore) -> Vec<Range<usize>> {
    let mut matches: Vec<Range<usize>> = Vec::new();
    for position in score.positions.iter().rev() {
        let at = position + score.word_start;
        match matches.last_mut() {
            Some(last) if last.end == at => last.end = at + 1,
            _ => matches.push(at..at + 1),
        }
    }
    matches
}

/// Ranges of UTF-16 units of `text` as ranges of its bytes.
pub fn byte_ranges(text: &str, ranges: &[Range<usize>]) -> Vec<Range<usize>> {
    let mut places = Vec::with_capacity(text.len() + 1);
    for (byte, c) in text.char_indices() {
        for _ in 0..c.len_utf16() {
            places.push(byte);
        }
    }
    places.push(text.len());
    let byte = |unit: usize| places[unit.min(places.len() - 1)];
    ranges
        .iter()
        .map(|range| byte(range.start)..byte(range.end))
        .filter(|range| !range.is_empty())
        .collect()
}

fn code_point_at(value: &[u16], index: usize) -> u32 {
    let unit = u32::from(value[index]);
    if (0xD800..0xDC00).contains(&unit)
        && let Some(low) = value.get(index + 1).map(|low| u32::from(*low))
        && (0xDC00..0xE000).contains(&low)
    {
        return 0x10000 + ((unit - 0xD800) << 10) + (low - 0xDC00);
    }
    unit
}

/// `isEmojiImprecise`.
fn is_emoji_imprecise(x: u32) -> bool {
    (0x1F1E6..=0x1F1FF).contains(&x)
        || x == 8986
        || x == 8987
        || x == 9200
        || x == 9203
        || (9728..=10175).contains(&x)
        || x == 11088
        || x == 11093
        || (127744..=128591).contains(&x)
        || (128640..=128764).contains(&x)
        || (128992..=129008).contains(&x)
        || (129280..=129535).contains(&x)
        || (129648..=129782).contains(&x)
}

fn is_separator_at(value: &[u16], index: Option<usize>) -> bool {
    let Some(index) = index.filter(|index| *index < value.len()) else {
        return false;
    };
    let code = code_point_at(value, index);
    match char::from_u32(code) {
        Some(
            '_' | '-' | '.' | ' ' | '/' | '\\' | '\'' | '"' | ':' | '$' | '<' | '>' | '(' | ')'
            | '[' | ']' | '{' | '}',
        ) => true,
        _ => is_emoji_imprecise(code),
    }
}

fn is_whitespace_at(value: &[u16], index: Option<usize>) -> bool {
    index
        .and_then(|index| value.get(index))
        .is_some_and(|unit| *unit == 32 || *unit == 9)
}

fn is_upper_case_at(position: usize, word: &Scored) -> bool {
    word.units[position] != word.low[position]
}

/// `isPatternInWord`: whether the pattern's characters are in the word in their order,
/// noting the first place in the word each can be at.
fn is_pattern_in_word(
    pattern: &Scored,
    mut pattern_pos: usize,
    pattern_len: usize,
    word: &Scored,
    mut word_pos: usize,
    word_len: usize,
    mut first_places: Option<&mut [usize]>,
) -> bool {
    while pattern_pos < pattern_len && word_pos < word_len {
        if pattern.low[pattern_pos] == word.low[word_pos] {
            if let Some(places) = first_places.as_deref_mut() {
                places[pattern_pos] = word_pos;
            }
            pattern_pos += 1;
        }
        word_pos += 1;
    }
    pattern_pos == pattern_len
}

/// The three tables of the scoring, row for row.
struct Table<T> {
    columns: usize,
    cells: Vec<T>,
}

impl<T: Copy + Default> Table<T> {
    fn new(rows: usize, columns: usize) -> Self {
        Self {
            columns,
            cells: vec![T::default(); rows * columns],
        }
    }

    fn get(&self, row: usize, column: usize) -> T {
        self.cells[row * self.columns + column]
    }

    fn set(&mut self, row: usize, column: usize, value: T) {
        self.cells[row * self.columns + column] = value;
    }
}

const ARROW_DIAG: u8 = 1;
const ARROW_LEFT: u8 = 2;
const ARROW_LEFT_LEFT: u8 = 3;

/// `fuzzyScore`: the pattern from `pattern_start` against the word from `word_start`.
/// None when the pattern is not in the word, or starts weakly where that does not count.
pub fn fuzzy_score(
    pattern: &Scored,
    pattern_start: usize,
    word: &Scored,
    word_start: usize,
    options: FuzzyOptions,
) -> Option<FuzzyScore> {
    let pattern_len = pattern.len().min(MAX_LEN);
    let word_len = word.len().min(MAX_LEN);
    if pattern_start >= pattern_len
        || word_start >= word_len
        || pattern_len - pattern_start > word_len - word_start
    {
        return None;
    }
    // The first and the last place in the word each character of the pattern can match at.
    let mut first_places = vec![0usize; pattern_len];
    if !is_pattern_in_word(
        pattern,
        pattern_start,
        pattern_len,
        word,
        word_start,
        word_len,
        Some(&mut first_places),
    ) {
        return None;
    }
    let mut last_places = vec![0usize; pattern_len];
    {
        let mut pattern_pos = pattern_len;
        let mut word_pos = word_len;
        while pattern_pos > pattern_start && word_pos > word_start {
            if pattern.low[pattern_pos - 1] == word.low[word_pos - 1] {
                last_places[pattern_pos - 1] = word_pos - 1;
                pattern_pos -= 1;
            }
            word_pos -= 1;
        }
    }

    let rows = pattern_len - pattern_start + 1;
    let columns = word_len - word_start + 1;
    let mut table: Table<i32> = Table::new(rows, columns);
    let mut arrows: Table<u8> = Table::new(rows, columns);
    // The length of the run of matches that ends in a cell.
    let mut diag: Table<u32> = Table::new(rows, columns);

    let mut row = 1;
    let mut column = 1;
    let mut strong_first_match = false;
    for pattern_pos in pattern_start..pattern_len {
        let first = first_places[pattern_pos];
        let last = last_places[pattern_pos];
        let next_last = if pattern_pos + 1 < pattern_len {
            last_places[pattern_pos + 1]
        } else {
            word_len
        };
        column = first - word_start + 1;
        for word_pos in first..next_last {
            let score = (word_pos <= last)
                .then(|| {
                    do_score(
                        pattern,
                        pattern_pos,
                        pattern_start,
                        word,
                        word_pos,
                        word_len,
                        word_start,
                        diag.get(row - 1, column - 1) == 0,
                        &mut strong_first_match,
                    )
                })
                .flatten();
            let diag_score = score.map(|score| score + table.get(row - 1, column - 1));
            let can_come_left = word_pos > first;
            // A gap that starts costs.
            let left_score = if can_come_left {
                table.get(row, column - 1) + if diag.get(row, column - 1) > 0 { -5 } else { 0 }
            } else {
                0
            };
            let can_come_left_left = word_pos > first + 1 && diag.get(row, column - 1) > 0;
            let left_left_score = if can_come_left_left {
                table.get(row, column - 2) + if diag.get(row, column - 2) > 0 { -5 } else { 0 }
            } else {
                0
            };
            if can_come_left_left
                && (!can_come_left || left_left_score >= left_score)
                && diag_score.is_none_or(|diag_score| left_left_score >= diag_score)
            {
                // A match earlier in the word is preferred.
                table.set(row, column, left_left_score);
                arrows.set(row, column, ARROW_LEFT_LEFT);
                diag.set(row, column, 0);
            } else if can_come_left && diag_score.is_none_or(|diag_score| left_score >= diag_score)
            {
                table.set(row, column, left_score);
                arrows.set(row, column, ARROW_LEFT);
                diag.set(row, column, 0);
            } else {
                let diag_score = diag_score?;
                table.set(row, column, diag_score);
                arrows.set(row, column, ARROW_DIAG);
                diag.set(row, column, diag.get(row - 1, column - 1) + 1);
            }
            column += 1;
        }
        row += 1;
    }
    if !strong_first_match && !options.first_match_can_be_weak {
        return None;
    }

    row -= 1;
    column -= 1;
    let mut score = table.get(row, column);
    let mut positions = Vec::with_capacity(rows - 1);
    let mut backwards_run = 0u32;
    let mut last_matched_column = 0;
    while row >= 1 {
        // The column where this row was matched.
        let mut diag_column = column;
        loop {
            match arrows.get(row, diag_column) {
                ARROW_LEFT_LEFT => diag_column = diag_column.saturating_sub(2),
                ARROW_LEFT => diag_column = diag_column.saturating_sub(1),
                _ => break,
            }
            if diag_column < 1 {
                break;
            }
        }
        // Keep to the run that is being walked back when that makes the longer match.
        if backwards_run > 1
            && pattern.low[pattern_start + row - 1] == word.low[word_start + column - 1]
            && !is_upper_case_at(diag_column + word_start - 1, word)
            && backwards_run + 1 > diag.get(row, diag_column)
        {
            diag_column = column;
        }
        if diag_column == column {
            backwards_run += 1;
        } else {
            backwards_run = 1;
        }
        if last_matched_column == 0 {
            last_matched_column = diag_column;
        }
        row -= 1;
        column = diag_column.saturating_sub(1);
        positions.push(column);
    }
    if word_len - word_start == pattern_len && options.boost_full_match {
        score += 2;
    }
    // Every character of the word that was passed over costs one.
    score -= last_matched_column as i32 - pattern_len as i32;
    Some(FuzzyScore {
        score,
        word_start,
        positions,
    })
}

/// `_doScore`: what a character of the pattern is worth at a place in the word.
#[allow(clippy::too_many_arguments)]
fn do_score(
    pattern: &Scored,
    pattern_pos: usize,
    pattern_start: usize,
    word: &Scored,
    word_pos: usize,
    word_len: usize,
    word_start: usize,
    new_match_start: bool,
    strong_first_match: &mut bool,
) -> Option<i32> {
    if pattern.low[pattern_pos] != word.low[word_pos] {
        return None;
    }
    let same_case = pattern.units[pattern_pos] == word.units[word_pos];
    let before = word_pos.checked_sub(1);
    let mut score = 1;
    let mut gap_place = false;
    if word_pos == pattern_pos - pattern_start {
        // The start they share.
        score = if same_case { 7 } else { 5 };
    } else if is_upper_case_at(word_pos, word)
        && before.is_none_or(|before| !is_upper_case_at(before, word))
    {
        // An upper-case letter.
        score = if same_case { 7 } else { 5 };
        gap_place = true;
    } else if is_separator_at(&word.low, Some(word_pos))
        && before.is_none_or(|before| !is_separator_at(&word.low, Some(before)))
    {
        // A separator.
        score = 5;
    } else if is_separator_at(&word.low, before) || is_whitespace_at(&word.low, before) {
        // Just after a separator.
        score = 5;
        gap_place = true;
    }
    if score > 1 && pattern_pos == pattern_start {
        *strong_first_match = true;
    }
    if !gap_place {
        gap_place = is_upper_case_at(word_pos, word)
            || is_separator_at(&word.low, before)
            || is_whitespace_at(&word.low, before);
    }
    if pattern_pos == pattern_start {
        if word_pos > word_start {
            // The gap before the first match.
            score -= if gap_place { 3 } else { 5 };
        }
    } else if new_match_start {
        score += if gap_place { 2 } else { 0 };
    } else {
        // Part of a run.
        score += if gap_place { 0 } else { 1 };
    }
    if word_pos + 1 == word_len {
        // The gap there would be after the word's last character.
        score -= if gap_place { 3 } else { 5 };
    }
    Some(score)
}

/// `fuzzyScoreGracefulAggressive`: the best of the pattern as typed and with two
/// neighbouring characters swapped (a slip of the fingers, which costs three).
pub fn fuzzy_score_graceful_aggressive(
    pattern: &Scored,
    pattern_pos: usize,
    word: &Scored,
    word_pos: usize,
    options: FuzzyOptions,
) -> Option<FuzzyScore> {
    let mut top = fuzzy_score(pattern, pattern_pos, word, word_pos, options);
    if pattern.len() >= 3 {
        let tries = 7.min(pattern.len() - 1);
        for moving in pattern_pos + 1..tries {
            if moving + 1 >= pattern.len() || pattern.units[moving] == pattern.units[moving + 1] {
                continue;
            }
            let mut swapped = pattern.units.clone();
            swapped.swap(moving, moving + 1);
            let swapped = Scored::from_units(swapped);
            if let Some(mut candidate) = fuzzy_score(&swapped, pattern_pos, word, word_pos, options)
            {
                candidate.score -= 3;
                if top.as_ref().is_none_or(|top| candidate.score > top.score) {
                    top = Some(candidate);
                }
            }
        }
    }
    top
}

/// `anyScore`: the first match of the pattern from any of its first places, or a score of
/// nothing: a word is kept though it does not match.
pub fn any_score(
    pattern: &Scored,
    pattern_pos: usize,
    word: &Scored,
    word_pos: usize,
) -> FuzzyScore {
    let most = 13.min(pattern.len());
    (pattern_pos..most)
        .find_map(|from| fuzzy_score(pattern, from, word, word_pos, FuzzyOptions::WEAK))
        .unwrap_or(FuzzyScore {
            score: 0,
            word_start: word_pos,
            positions: Vec::new(),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(score: Option<FuzzyScore>) -> Option<Vec<i64>> {
        score.map(|score| {
            [score.score as i64, score.word_start as i64]
                .into_iter()
                .chain(score.positions.iter().map(|position| *position as i64))
                .collect()
        })
    }

    fn rows(table: &str) -> impl Iterator<Item = serde_json::Value> + '_ {
        table
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| serde_json::from_str(line.trim()).expect("a row of the table"))
    }

    fn numbers(value: &serde_json::Value) -> Option<Vec<i64>> {
        value
            .as_array()
            .map(|numbers| numbers.iter().map(|n| n.as_i64().unwrap()).collect())
    }

    /// What Monaco 0.58's `fuzzyScore` gives, row for row: the pattern, the word, where
    /// in each the scoring starts, whether a weak first match counts, and the score with
    /// the word's start and the matched places.
    const SCORES: &str = r##"
["adm","admin-state",0,0,true,[18,0,2,1,0]]
["adm","admin-state",0,0,false,[18,0,2,1,0]]
["adm","admin-state",1,0,true,[-7,0,2,1]]
["adm","admin-state",1,0,false,null]
["adm","admin-state",0,2,true,null]
["adm","admin-state",0,2,false,null]
["as","admin-state",0,0,true,[-1,0,6,0]]
["as","admin-state",0,0,false,[-1,0,6,0]]
["as","admin-state",1,0,true,[-8,0,6]]
["as","admin-state",1,0,false,[-8,0,6]]
["as","admin-state",0,2,true,null]
["as","admin-state",0,2,false,null]
["st","admin-state",0,0,true,[-7,0,7,6]]
["st","admin-state",0,0,false,[-7,0,7,6]]
["st","admin-state",1,0,true,[-15,0,7]]
["st","admin-state",1,0,false,null]
["st","admin-state",0,2,true,[-5,2,5,4]]
["st","admin-state",0,2,false,[-5,2,5,4]]
["Base","router \"Base\"",0,0,true,[-3,0,11,10,9,8]]
["Base","router \"Base\"",0,0,false,[-3,0,11,10,9,8]]
["Base","router \"Base\"",1,0,true,[-13,0,11,10,9]]
["Base","router \"Base\"",1,0,false,null]
["Base","router \"Base\"",0,2,true,[-1,2,9,8,7,6]]
["Base","router \"Base\"",0,2,false,[-1,2,9,8,7,6]]
["rb","router \"Base\"",0,0,true,[-3,0,8,0]]
["rb","router \"Base\"",0,0,false,[-3,0,8,0]]
["rb","router \"Base\"",1,0,true,[-10,0,8]]
["rb","router \"Base\"",1,0,false,[-10,0,8]]
["rb","router \"Base\"",0,2,true,[-12,2,6,3]]
["rb","router \"Base\"",0,2,false,null]
["port","port 1/1/c1",0,0,true,[26,0,3,2,1,0]]
["port","port 1/1/c1",0,0,false,[26,0,3,2,1,0]]
["port","port 1/1/c1",1,0,true,[-5,0,3,2,1]]
["port","port 1/1/c1",1,0,false,null]
["port","port 1/1/c1",0,2,true,null]
["port","port 1/1/c1",0,2,false,null]
["p1c","port 1/1/c1",0,0,true,[-1,0,9,5,0]]
["p1c","port 1/1/c1",0,0,false,[-1,0,9,5,0]]
["p1c","port 1/1/c1",1,0,true,[-8,0,9,5]]
["p1c","port 1/1/c1",1,0,false,[-8,0,9,5]]
["p1c","port 1/1/c1",0,2,true,null]
["p1c","port 1/1/c1",0,2,false,null]
["c1","port 1/1/c1/1",0,0,true,[-10,0,12,9]]
["c1","port 1/1/c1/1",0,0,false,[-10,0,12,9]]
["c1","port 1/1/c1/1",1,0,true,[-12,0,12]]
["c1","port 1/1/c1/1",1,0,false,[-12,0,12]]
["c1","port 1/1/c1/1",0,2,true,[-8,2,10,7]]
["c1","port 1/1/c1/1",0,2,false,[-8,2,10,7]]
["conf","configure",0,0,true,[26,0,3,2,1,0]]
["conf","configure",0,0,false,[26,0,3,2,1,0]]
["conf","configure",1,0,true,[-5,0,3,2,1]]
["conf","configure",1,0,false,null]
["conf","configure",0,2,true,null]
["conf","configure",0,2,false,null]
["cfg","configure",0,0,true,[-9,0,5,3,0]]
["cfg","configure",0,0,false,[-9,0,5,3,0]]
["cfg","configure",1,0,true,[-16,0,5,3]]
["cfg","configure",1,0,false,null]
["cfg","configure",0,2,true,null]
["cfg","configure",0,2,false,null]
["configure","configure",0,0,true,[68,0,8,7,6,5,4,3,2,1,0]]
["configure","configure",0,0,false,[68,0,8,7,6,5,4,3,2,1,0]]
["configure","configure",1,0,true,[7,0,8,7,6,5,4,3,2,1]]
["configure","configure",1,0,false,null]
["configure","configure",0,2,true,null]
["configure","configure",0,2,false,null]
["x","configure",0,0,true,null]
["x","configure",0,0,false,null]
["x","configure",1,0,true,null]
["x","configure",1,0,false,null]
["x","configure",0,2,true,null]
["x","configure",0,2,false,null]
["if","interface \"system\"",0,0,true,[-6,0,5,0]]
["if","interface \"system\"",0,0,false,[-6,0,5,0]]
["if","interface \"system\"",1,0,true,[-13,0,5]]
["if","interface \"system\"",1,0,false,null]
["if","interface \"system\"",0,2,true,null]
["if","interface \"system\"",0,2,false,null]
["sys","interface \"system\"",0,0,true,[-10,0,13,12,11]]
["sys","interface \"system\"",0,0,false,[-10,0,13,12,11]]
["sys","interface \"system\"",1,0,true,[-18,0,13,12]]
["sys","interface \"system\"",1,0,false,null]
["sys","interface \"system\"",0,2,true,[-8,2,11,10,9]]
["sys","interface \"system\"",0,2,false,[-8,2,11,10,9]]
["ipv","ipv4",0,0,true,[18,0,2,1,0]]
["ipv","ipv4",0,0,false,[18,0,2,1,0]]
["ipv","ipv4",1,0,true,[-7,0,2,1]]
["ipv","ipv4",1,0,false,null]
["ipv","ipv4",0,2,true,null]
["ipv","ipv4",0,2,false,null]
["bgp","bgp",0,0,true,[20,0,2,1,0]]
["bgp","bgp",0,0,false,[20,0,2,1,0]]
["bgp","bgp",1,0,true,[-5,0,2,1]]
["bgp","bgp",1,0,false,null]
["bgp","bgp",0,2,true,null]
["bgp","bgp",0,2,false,null]
["fo","forOthers",0,0,true,[10,0,1,0]]
["fo","forOthers",0,0,false,[10,0,1,0]]
["fo","forOthers",1,0,true,[-5,0,3]]
["fo","forOthers",1,0,false,[-5,0,3]]
["fo","forOthers",0,2,true,null]
["fo","forOthers",0,2,false,null]
["FO","forOthers",0,0,true,[6,0,1,0]]
["FO","forOthers",0,0,false,[6,0,1,0]]
["FO","forOthers",1,0,true,[-3,0,3]]
["FO","forOthers",1,0,false,[-3,0,3]]
["FO","forOthers",0,2,true,null]
["FO","forOthers",0,2,false,null]
["fO","forOthers",0,0,true,[8,0,1,0]]
["fO","forOthers",0,0,false,[8,0,1,0]]
["fO","forOthers",1,0,true,[-3,0,3]]
["fO","forOthers",1,0,false,[-3,0,3]]
["fO","forOthers",0,2,true,null]
["fO","forOthers",0,2,false,null]
["ob","foobar",0,0,true,[-9,0,3,2]]
["ob","foobar",0,0,false,null]
["ob","foobar",1,0,true,[-11,0,3]]
["ob","foobar",1,0,false,null]
["ob","foobar",0,2,true,[-2,2,1,0]]
["ob","foobar",0,2,false,null]
["cno","console",0,0,true,[-8,0,4,2,0]]
["cno","console",0,0,false,[-8,0,4,2,0]]
["cno","console",1,0,true,[-15,0,4,2]]
["cno","console",1,0,false,null]
["cno","console",0,2,true,null]
["cno","console",0,2,false,null]
["cnos","console",0,0,true,null]
["cnos","console",0,0,false,null]
["cnos","console",1,0,true,null]
["cnos","console",1,0,false,null]
["cnos","console",0,2,true,null]
["cnos","console",0,2,false,null]
["ab","abc_ABC aBc",0,0,true,[10,0,1,0]]
["ab","abc_ABC aBc",0,0,false,[10,0,1,0]]
["ab","abc_ABC aBc",1,0,true,[-11,0,9]]
["ab","abc_ABC aBc",1,0,false,[-11,0,9]]
["ab","abc_ABC aBc",0,2,true,[-4,2,7,6]]
["ab","abc_ABC aBc",0,2,false,[-4,2,7,6]]
["abc","xxabcxx_abc",0,0,true,[-7,0,10,9,8]]
["abc","xxabcxx_abc",0,0,false,[-7,0,10,9,8]]
["abc","xxabcxx_abc",1,0,true,[-9,0,4,3]]
["abc","xxabcxx_abc",1,0,false,null]
["abc","xxabcxx_abc",0,2,true,[-5,2,8,7,6]]
["abc","xxabcxx_abc",0,2,false,[-5,2,8,7,6]]
["a","A",0,0,true,[4,0,0]]
["a","A",0,0,false,[4,0,0]]
["a","A",1,0,true,null]
["a","A",1,0,false,null]
["a","A",0,2,true,null]
["a","A",0,2,false,null]
["A","a",0,0,true,[2,0,0]]
["A","a",0,0,false,[2,0,0]]
["A","a",1,0,true,null]
["A","a",1,0,false,null]
["A","a",0,2,true,null]
["A","a",0,2,false,null]
["","abc",0,0,true,null]
["","abc",0,0,false,null]
["","abc",1,0,true,null]
["","abc",1,0,false,null]
["","abc",0,2,true,null]
["","abc",0,2,false,null]
["abcd","abc",0,0,true,null]
["abcd","abc",0,0,false,null]
["abcd","abc",1,0,true,null]
["abcd","abc",1,0,false,null]
["abcd","abc",0,2,true,null]
["abcd","abc",0,2,false,null]
["e-s","ethernet-segment",0,0,true,[0,0,9,8,0]]
["e-s","ethernet-segment",0,0,false,[0,0,9,8,0]]
["e-s","ethernet-segment",1,0,true,[-7,0,9,8]]
["e-s","ethernet-segment",1,0,false,[-7,0,9,8]]
["e-s","ethernet-segment",0,2,true,[-9,2,7,6,1]]
["e-s","ethernet-segment",0,2,false,null]
["mtu","mtu 9212",0,0,true,[18,0,2,1,0]]
["mtu","mtu 9212",0,0,false,[18,0,2,1,0]]
["mtu","mtu 9212",1,0,true,[-7,0,2,1]]
["mtu","mtu 9212",1,0,false,null]
["mtu","mtu 9212",0,2,true,null]
["mtu","mtu 9212",0,2,false,null]
["desc","description \"to pe2\"",0,0,true,[26,0,3,2,1,0]]
["desc","description \"to pe2\"",0,0,false,[26,0,3,2,1,0]]
["desc","description \"to pe2\"",1,0,true,[-5,0,3,2,1]]
["desc","description \"to pe2\"",1,0,false,null]
["desc","description \"to pe2\"",0,2,true,null]
["desc","description \"to pe2\"",0,2,false,null]
["pe","description \"to pe2\"",0,0,true,[-17,0,17,16]]
["pe","description \"to pe2\"",0,0,false,[-17,0,17,16]]
["pe","description \"to pe2\"",1,0,true,[-9,0,1]]
["pe","description \"to pe2\"",1,0,false,null]
["pe","description \"to pe2\"",0,2,true,[-15,2,15,14]]
["pe","description \"to pe2\"",0,2,false,[-15,2,15,14]]
["au","autonomous-system",0,0,true,[10,0,1,0]]
["au","autonomous-system",0,0,false,[10,0,1,0]]
["au","autonomous-system",1,0,true,[-9,0,1]]
["au","autonomous-system",1,0,false,null]
["au","autonomous-system",0,2,true,null]
["au","autonomous-system",0,2,false,null]
["asys","autonomous-system",0,0,true,[-2,0,13,12,11,0]]
["asys","autonomous-system",0,0,false,[-2,0,13,12,11,0]]
["asys","autonomous-system",1,0,true,[-9,0,13,12,11]]
["asys","autonomous-system",1,0,false,[-9,0,13,12,11]]
["asys","autonomous-system",0,2,true,null]
["asys","autonomous-system",0,2,false,null]
["acc","access",0,0,true,[18,0,2,1,0]]
["acc","access",0,0,false,[18,0,2,1,0]]
["acc","access",1,0,true,[-7,0,2,1]]
["acc","access",1,0,false,null]
["acc","access",0,2,true,null]
["acc","access",0,2,false,null]
["ne","network",0,0,true,[10,0,1,0]]
["ne","network",0,0,false,[10,0,1,0]]
["ne","network",1,0,true,[-9,0,1]]
["ne","network",1,0,false,null]
["ne","network",0,2,true,null]
["ne","network",0,2,false,null]
["nw","network",0,0,true,[-4,0,3,0]]
["nw","network",0,0,false,[-4,0,3,0]]
["nw","network",1,0,true,[-11,0,3]]
["nw","network",1,0,false,null]
["nw","network",0,2,true,null]
["nw","network",0,2,false,null]
["ény","Énergie y",0,0,true,[6,0,8,1,0]]
["ény","Énergie y",0,0,false,[6,0,8,1,0]]
["ény","Énergie y",1,0,true,[-11,0,8,1]]
["ény","Énergie y",1,0,false,null]
["ény","Énergie y",0,2,true,null]
["ény","Énergie y",0,2,false,null]
["hello","HelloWorld",0,0,true,[32,0,4,3,2,1,0]]
["hello","HelloWorld",0,0,false,[32,0,4,3,2,1,0]]
["hello","HelloWorld",1,0,true,[-3,0,4,3,2,1]]
["hello","HelloWorld",1,0,false,null]
["hello","HelloWorld",0,2,true,null]
["hello","HelloWorld",0,2,false,null]
["hw","HelloWorld",0,0,true,[-2,0,5,0]]
["hw","HelloWorld",0,0,false,[-2,0,5,0]]
["hw","HelloWorld",1,0,true,[-7,0,5]]
["hw","HelloWorld",1,0,false,[-7,0,5]]
["hw","HelloWorld",0,2,true,null]
["hw","HelloWorld",0,2,false,null]
["hW","helloWorld",0,0,true,[2,0,5,0]]
["hW","helloWorld",0,0,false,[2,0,5,0]]
["hW","helloWorld",1,0,true,[-5,0,5]]
["hW","helloWorld",1,0,false,[-5,0,5]]
["hW","helloWorld",0,2,true,null]
["hW","helloWorld",0,2,false,null]
"##;

    #[test]
    fn scores_are_monacos() {
        let mut count = 0;
        for row in rows(SCORES) {
            let (pattern, word) = (row[0].as_str().unwrap(), row[1].as_str().unwrap());
            let options = FuzzyOptions {
                first_match_can_be_weak: row[4].as_bool().unwrap(),
                boost_full_match: true,
            };
            let score = fuzzy_score(
                &Scored::new(pattern),
                row[2].as_u64().unwrap() as usize,
                &Scored::new(word),
                row[3].as_u64().unwrap() as usize,
                options,
            );
            assert_eq!(flat(score), numbers(&row[5]), "{row}");
            count += 1;
        }
        assert_eq!(count, 246);
    }

    /// `fuzzyScoreGracefulAggressive` with the default options.
    const GRACEFUL: &str = r##"
["adm","admin-state",[18,0,2,1,0]]
["as","admin-state",[-1,0,6,0]]
["st","admin-state",[-7,0,7,6]]
["Base","router \"Base\"",[-3,0,11,10,9,8]]
["rb","router \"Base\"",[-3,0,8,0]]
["port","port 1/1/c1",[26,0,3,2,1,0]]
["p1c","port 1/1/c1",[-1,0,9,5,0]]
["c1","port 1/1/c1/1",[-10,0,12,9]]
["conf","configure",[26,0,3,2,1,0]]
["cfg","configure",[-9,0,5,3,0]]
["configure","configure",[68,0,8,7,6,5,4,3,2,1,0]]
["x","configure",null]
["if","interface \"system\"",[-6,0,5,0]]
["sys","interface \"system\"",[-10,0,13,12,11]]
["ipv","ipv4",[18,0,2,1,0]]
["bgp","bgp",[20,0,2,1,0]]
["fo","forOthers",[10,0,1,0]]
["FO","forOthers",[6,0,1,0]]
["fO","forOthers",[8,0,1,0]]
["ob","foobar",null]
["cno","console",[15,0,2,1,0]]
["cnos","console",[23,0,3,2,1,0]]
["ab","abc_ABC aBc",[10,0,1,0]]
["abc","xxabcxx_abc",[-7,0,10,9,8]]
["a","A",[4,0,0]]
["A","a",[2,0,0]]
["","abc",null]
["abcd","abc",null]
["e-s","ethernet-segment",[0,0,9,8,0]]
["mtu","mtu 9212",[18,0,2,1,0]]
["desc","description \"to pe2\"",[26,0,3,2,1,0]]
["pe","description \"to pe2\"",[-17,0,17,16]]
["au","autonomous-system",[10,0,1,0]]
["asys","autonomous-system",[-2,0,13,12,11,0]]
["acc","access",[18,0,2,1,0]]
["ne","network",[10,0,1,0]]
["nw","network",[-4,0,3,0]]
["ény","Énergie y",[6,0,8,1,0]]
["hello","HelloWorld",[32,0,4,3,2,1,0]]
["hw","HelloWorld",[-2,0,5,0]]
["hW","helloWorld",[2,0,5,0]]
"##;

    #[test]
    fn a_slip_of_the_fingers_is_forgiven_as_monaco_forgives_it() {
        for row in rows(GRACEFUL) {
            let score = fuzzy_score_graceful_aggressive(
                &Scored::new(row[0].as_str().unwrap()),
                0,
                &Scored::new(row[1].as_str().unwrap()),
                0,
                FuzzyOptions::DEFAULT,
            );
            assert_eq!(flat(score), numbers(&row[2]), "{row}");
        }
    }

    /// `anyScore`.
    const ANY: &str = r##"
["adm","admin-state",[18,0,2,1,0]]
["as","admin-state",[-1,0,6,0]]
["st","admin-state",[-7,0,7,6]]
["Base","router \"Base\"",[-3,0,11,10,9,8]]
["rb","router \"Base\"",[-3,0,8,0]]
["port","port 1/1/c1",[26,0,3,2,1,0]]
["p1c","port 1/1/c1",[-1,0,9,5,0]]
["c1","port 1/1/c1/1",[-10,0,12,9]]
["conf","configure",[26,0,3,2,1,0]]
["cfg","configure",[-9,0,5,3,0]]
["configure","configure",[68,0,8,7,6,5,4,3,2,1,0]]
["x","configure",[0,0]]
["if","interface \"system\"",[-6,0,5,0]]
["sys","interface \"system\"",[-10,0,13,12,11]]
["ipv","ipv4",[18,0,2,1,0]]
["bgp","bgp",[20,0,2,1,0]]
["fo","forOthers",[10,0,1,0]]
["FO","forOthers",[6,0,1,0]]
["fO","forOthers",[8,0,1,0]]
["ob","foobar",[-9,0,3,2]]
["cno","console",[-8,0,4,2,0]]
["cnos","console",[-13,0,3,1]]
["ab","abc_ABC aBc",[10,0,1,0]]
["abc","xxabcxx_abc",[-7,0,10,9,8]]
["a","A",[4,0,0]]
["A","a",[2,0,0]]
["","abc",[0,0]]
["abcd","abc",[0,0]]
["e-s","ethernet-segment",[0,0,9,8,0]]
["mtu","mtu 9212",[18,0,2,1,0]]
["desc","description \"to pe2\"",[26,0,3,2,1,0]]
["pe","description \"to pe2\"",[-17,0,17,16]]
["au","autonomous-system",[10,0,1,0]]
["asys","autonomous-system",[-2,0,13,12,11,0]]
["acc","access",[18,0,2,1,0]]
["ne","network",[10,0,1,0]]
["nw","network",[-4,0,3,0]]
["ény","Énergie y",[6,0,8,1,0]]
["hello","HelloWorld",[32,0,4,3,2,1,0]]
["hw","HelloWorld",[-2,0,5,0]]
["hW","helloWorld",[2,0,5,0]]
"##;

    #[test]
    fn any_score_keeps_what_does_not_match() {
        for row in rows(ANY) {
            let score = any_score(
                &Scored::new(row[0].as_str().unwrap()),
                0,
                &Scored::new(row[1].as_str().unwrap()),
                0,
            );
            assert_eq!(flat(Some(score)), numbers(&row[2]), "{row}");
        }
    }

    /// `createMatches` of a weak score from the pattern's start: the pattern, the word,
    /// where in the word the scoring starts, and the ranges.
    const MATCHES: &str = r##"
["adm","admin-state",0,[[0,3]]]
["st","admin-state",2,[[6,8]]]
["rb","router \"Base\"",0,[[0,1],[8,9]]]
["p1c","port 1/1/c1",0,[[0,1],[5,6],[9,10]]]
["conf","configure",0,[[0,4]]]
["if","interface \"system\"",0,[[0,1],[5,6]]]
["ipv","ipv4",0,[[0,3]]]
["FO","forOthers",0,[[0,2]]]
["ob","foobar",2,[[2,4]]]
["ab","abc_ABC aBc",2,[[8,10]]]
["a","A",0,[[0,1]]]
["e-s","ethernet-segment",2,[[3,4],[8,10]]]
["pe","description \"to pe2\"",0,[[16,18]]]
["asys","autonomous-system",0,[[0,1],[11,14]]]
["nw","network",0,[[0,1],[3,4]]]
["hw","HelloWorld",0,[[0,1],[5,6]]]
"##;

    #[test]
    fn matches_are_the_runs_of_matched_places() {
        for row in rows(MATCHES) {
            let score = fuzzy_score(
                &Scored::new(row[0].as_str().unwrap()),
                0,
                &Scored::new(row[1].as_str().unwrap()),
                row[2].as_u64().unwrap() as usize,
                FuzzyOptions::WEAK,
            )
            .expect("a match");
            let matches: Vec<Vec<u64>> = create_matches(&score)
                .into_iter()
                .map(|range| vec![range.start as u64, range.end as u64])
                .collect();
            let expected: Vec<Vec<u64>> = serde_json::from_value(row[3].clone()).unwrap();
            assert_eq!(matches, expected, "{row}");
        }
    }

    #[test]
    fn units_become_bytes() {
        // "é" is one unit and two bytes, the emoji two units and four bytes.
        let text = "é😀a";
        assert_eq!(byte_ranges(text, &[0..1, 1..3, 3..4]), [0..2, 2..6, 6..7]);
        let past_the_end = vec![4..9, 9..12];
        assert_eq!(byte_ranges(text, &past_the_end), Vec::<Range<usize>>::new());
    }
}
