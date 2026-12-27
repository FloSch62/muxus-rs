//! The port held to Monaco's own results. `hack/monaco-diff-golden.mjs` runs Monaco's diff editor
//! code in node and writes `fixtures`: cases written out with Monaco's result in full
//! (`cases.json`), and some thousand generated pairs of texts as digests (`generated.json`).
//! The generated texts are not in the file: the generator below is the script's, function for
//! function, and makes them again from the corpus the file holds.

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use serde::Deserialize;

use super::*;

/// A change as the script writes it: Monaco's line numbers of the original and the modified
/// text, and the inner changes as their eight numbers.
type Change = (usize, usize, usize, usize, Vec<[usize; 8]>);
/// A folded stretch: Monaco's two line numbers and the count.
type Region = [usize; 3];
/// The changes, the stretches folded for a minimum of 5 and a context of 3, and those for
/// Monaco's defaults of 3 and 3.
type Outcome = (Vec<Change>, Vec<Region>, Vec<Region>);

#[derive(Deserialize)]
struct Written {
    monaco: String,
    cases: Vec<WrittenCase>,
}

#[derive(Deserialize)]
struct WrittenCase {
    name: String,
    original: Vec<String>,
    modified: Vec<String>,
    /// For `ignoreTrimWhitespace` off and on.
    results: [Outcome; 2],
}

#[derive(Deserialize)]
struct Generated {
    monaco: String,
    /// The digest of `Math.log` over the whole numbers up to 200000.
    log: String,
    /// What the generator starts from.
    seed: u32,
    /// How many cases there are of each kind: edited texts, long edited texts, and letters
    /// and short lines of small alphabets.
    families: [usize; 3],
    corpus: Vec<Vec<String>>,
    /// Of each case: the digest of its texts and of its two results.
    cases: Vec<String>,
}

fn written() -> Written {
    serde_json::from_str(include_str!("fixtures/cases.json")).expect("cases.json")
}

/// The generated cases that are checked in, or those of a longer run of the script when
/// `MUXUS_MONACO_DIFF_GENERATED` names its file.
fn generated() -> Generated {
    let text = match std::env::var_os("MUXUS_MONACO_DIFF_GENERATED") {
        Some(path) => std::fs::read_to_string(path).expect("the file of generated cases"),
        None => include_str!("fixtures/generated.json").to_owned(),
    };
    serde_json::from_str(&text).expect("generated.json")
}

fn options(ignore_trim_whitespace: bool) -> DiffOptions {
    DiffOptions {
        ignore_trim_whitespace,
        max_computation_time: None,
    }
}

/// The place of one of Monaco's positions, worked out apart from the module's own way: of the
/// edges between a line's characters, the last one at or before the column for a start, the
/// first one at or after it for an end.
fn place_of(lines: &[&str], line_number: usize, column: usize, end: bool) -> Place {
    let line = lines[line_number - 1];
    let mut edges = vec![(0, 0)];
    let (mut units, mut bytes) = (0, 0);
    for character in line.chars() {
        units += character.len_utf16();
        bytes += character.len_utf8();
        edges.push((units, bytes));
    }
    let offset = column - 1;
    let edge = if end {
        edges.iter().find(|edge| edge.0 >= offset)
    } else {
        edges.iter().rev().find(|edge| edge.0 <= offset)
    };
    Place {
        line: line_number - 1,
        byte: edge.expect("a column of the line").1,
    }
}

/// What the port makes of two texts, in the script's terms. On the way it checks that the
/// result the callers get says the same in theirs.
fn outcome(original: &[&str], modified: &[&str], ignore_trim_whitespace: bool) -> Outcome {
    let options = options(ignore_trim_whitespace);
    let (mappings, hit_timeout) = monaco_diff(original, modified, &options);
    assert!(!hit_timeout, "no limit, and the time ran out");
    let diff = compute_diff(original, modified, &options);
    assert!(!diff.hit_timeout);
    let expected: Vec<LineChange> = mappings
        .iter()
        .map(|mapping| LineChange {
            original: mapping.original.start - 1..mapping.original.end - 1,
            modified: mapping.modified.start - 1..mapping.modified.end - 1,
            inner: mapping
                .inner
                .iter()
                .map(|inner| {
                    let span = |lines: &[&str], range: TextRange| Span {
                        start: place_of(lines, range.start_line, range.start_column, false),
                        end: place_of(lines, range.end_line, range.end_column, true),
                    };
                    InnerChange {
                        original: span(original, inner.original),
                        modified: span(modified, inner.modified),
                    }
                })
                .collect(),
        })
        .collect();
    assert_eq!(diff.changes, expected);
    let patched = patched(original, modified, &diff);
    if !ignore_trim_whitespace {
        assert_eq!(patched, at_least_one_line(modified).join("\n"));
    }

    let changes = mappings
        .iter()
        .map(|mapping| {
            let numbers = |inner: &RangeMapping| {
                let (o, m) = (inner.original, inner.modified);
                [
                    o.start_line,
                    o.start_column,
                    o.end_line,
                    o.end_column,
                    m.start_line,
                    m.start_column,
                    m.end_line,
                    m.end_column,
                ]
            };
            (
                mapping.original.start,
                mapping.original.end,
                mapping.modified.start,
                mapping.modified.end,
                mapping.inner.iter().map(numbers).collect(),
            )
        })
        .collect();
    let regions = |minimum: usize, context: usize| {
        unchanged_regions(
            &diff.changes,
            original.len(),
            modified.len(),
            minimum,
            context,
        )
        .iter()
        .map(|region| [region.original + 1, region.modified + 1, region.count])
        .collect()
    };
    (changes, regions(5, 3), regions(3, 3))
}

/// The byte at which each line starts in the text the lines make with a line break between
/// them.
fn line_starts(lines: &[&str]) -> Vec<usize> {
    let mut start = 0;
    lines
        .iter()
        .map(|line| {
            let this = start;
            start += line.len() + 1;
            this
        })
        .collect()
}

/// The original text with every inner change's stretch replaced by what the change has for
/// it: the modified text, when whitespace counts. On the way, what every result has to be,
/// however little time it was given: the changes in rising order and inside the texts,
/// every place of theirs in a line and between two characters.
fn patched(original: &[&str], modified: &[&str], diff: &LinesDiff) -> String {
    let lines = [at_least_one_line(original), at_least_one_line(modified)];
    let texts = lines.map(|lines| lines.join("\n"));
    let starts = lines.map(line_starts);
    let offset = |side: usize, place: Place| {
        assert!(lines[side][place.line].is_char_boundary(place.byte));
        starts[side][place.line] + place.byte
    };
    let mut result = String::new();
    let mut copied = 0;
    let mut ends = [0, 0];
    for change in &diff.changes {
        for (side, range) in [&change.original, &change.modified].into_iter().enumerate() {
            assert!(ends[side] <= range.start && range.start <= range.end);
            assert!(range.end <= lines[side].len());
            ends[side] = range.end;
        }
        for inner in &change.inner {
            let from = offset(0, inner.original.start);
            let to = offset(0, inner.original.end);
            let with = offset(1, inner.modified.start)..offset(1, inner.modified.end);
            assert!(copied <= from && from <= to && with.start <= with.end);
            result.push_str(&texts[0][copied..from]);
            result.push_str(&texts[1][with]);
            copied = to;
        }
    }
    result.push_str(&texts[0][copied..]);
    result
}

fn strs(lines: &[String]) -> Vec<&str> {
    lines.iter().map(String::as_str).collect()
}

#[test]
fn the_written_cases_come_out_as_in_monaco() {
    let written = written();
    assert_eq!(written.monaco, "0.58.0");
    assert!(written.cases.len() > 100);
    let mut failures = Vec::new();
    for case in &written.cases {
        let (original, modified) = (strs(&case.original), strs(&case.modified));
        for (ignore_trim_whitespace, expected) in [false, true].into_iter().zip(&case.results) {
            let outcome = outcome(&original, &modified, ignore_trim_whitespace);
            if outcome != *expected {
                failures.push(format!(
                    "{} (ignoreTrimWhitespace {ignore_trim_whitespace}):\n    here   {}\n    Monaco {}",
                    case.name,
                    serde_json::to_string(&outcome).unwrap(),
                    serde_json::to_string(expected).unwrap(),
                ));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} cases differ:\n{}",
        failures.len(),
        written.cases.len() * 2,
        failures.join("\n")
    );
}

// ---- The script's generator ---------------------------------------------------------------

/// mulberry32.
struct Random(u32);

impl Random {
    fn next(&mut self) -> u32 {
        self.0 = self.0.wrapping_add(0x6d2b_79f5);
        let mut t = self.0;
        t = (t ^ (t >> 15)).wrapping_mul(t | 1);
        t ^= t.wrapping_add((t ^ (t >> 7)).wrapping_mul(t | 61));
        t ^ (t >> 14)
    }

    fn below(&mut self, count: usize) -> usize {
        (self.next() % count as u32) as usize
    }
}

fn corpus_line<'a>(random: &mut Random, corpus: &'a [Vec<String>]) -> &'a str {
    let text = &corpus[random.below(corpus.len())];
    &text[random.below(text.len())]
}

fn corpus_text(random: &mut Random, corpus: &[Vec<String>], count: usize) -> Vec<String> {
    let mut text = Vec::new();
    while text.len() < count {
        let source = &corpus[random.below(corpus.len())];
        let start = random.below(source.len());
        let take = 1 + random.below(60.min(source.len() - start));
        for line in &source[start..start + take] {
            if text.len() < count {
                text.push(line.clone());
            }
        }
    }
    text
}

const CHARACTERS: [char; 21] = [
    'a',
    'e',
    'x',
    'Z',
    '0',
    '7',
    ' ',
    '_',
    '-',
    '.',
    ',',
    ';',
    '(',
    ')',
    '\t',
    '\u{e9}',
    '\u{df}',
    '\u{65e5}',
    '\u{1f600}',
    '\u{1f601}',
    '\u{1d4b3}',
];
const WRAPS: [(&str, &str); 8] = [
    ("# ", ""),
    ("// ", ""),
    ("- ", ""),
    ("", ";"),
    ("", ","),
    ("", " {"),
    ("", " \\"),
    ("(", ")"),
];
const TRAILS: [&str; 3] = [" ", "  ", "\t"];

/// `Array.prototype.splice(at, count)`: the items taken out.
fn splice_out<T>(items: &mut Vec<T>, at: usize, count: usize) -> Vec<T> {
    let start = at.min(items.len());
    let end = (at + count).min(items.len());
    items.drain(start..end).collect()
}

fn edited(
    random: &mut Random,
    corpus: &[Vec<String>],
    original: &[String],
    edits: usize,
) -> Vec<String> {
    let mut text = original.to_vec();
    for _ in 0..edits {
        let kind = random.below(36);
        let at = random.below(text.len().max(1));
        if kind < 4 {
            let count = 1 + random.below(3);
            splice_out(&mut text, at, count);
        } else if kind < 8 {
            let count = 1 + random.below(3);
            let fresh: Vec<String> = (0..count)
                .map(|_| corpus_line(random, corpus).to_owned())
                .collect();
            text.splice(at..at, fresh);
        } else if kind < 10 {
            let line = corpus_line(random, corpus).to_owned();
            if at < text.len() {
                text[at] = line;
            }
        } else if kind < 16 {
            let others: Vec<&str> = corpus_line(random, corpus).split(' ').collect();
            let word = others[random.below(others.len())];
            if at < text.len() {
                let mut words: Vec<&str> = text[at].split(' ').collect();
                let index = random.below(words.len());
                words[index] = word;
                text[at] = words.join(" ");
            }
        } else if kind < 18 {
            let more = random.below(2) == 0;
            if at < text.len() {
                let line = &text[at];
                if more {
                    text[at] = format!("  {line}");
                } else if let Some(rest) = line
                    .strip_prefix('\t')
                    .or_else(|| line.strip_prefix("  "))
                    .or_else(|| line.strip_prefix(' '))
                {
                    text[at] = rest.to_owned();
                }
            }
        } else if kind < 20 {
            let trail = TRAILS[random.below(TRAILS.len())];
            let add = random.below(2) == 0;
            if at < text.len() {
                text[at] = if add {
                    format!("{}{trail}", text[at])
                } else {
                    text[at].trim_end_matches([' ', '\t']).to_owned()
                };
            }
        } else if kind < 22 {
            let count = 1 + random.below(3);
            let block = text[at.min(text.len())..(at + count).min(text.len())].to_vec();
            let to = random.below(text.len() + 1);
            text.splice(to..to, block);
        } else if kind < 24 {
            let count = 1 + random.below(4);
            let block = splice_out(&mut text, at, count);
            let to = random.below(text.len() + 1);
            text.splice(to..to, block);
        } else if kind < 28 {
            let character = CHARACTERS[random.below(CHARACTERS.len())];
            let what = random.below(3);
            if at < text.len() {
                let mut characters: Vec<char> = text[at].chars().collect();
                let place = random.below(characters.len() + 1);
                if what == 0 {
                    characters.insert(place, character);
                } else if place < characters.len() {
                    if what == 1 {
                        characters.remove(place);
                    } else {
                        characters[place] = character;
                    }
                }
                text[at] = characters.into_iter().collect();
            }
        } else if kind < 30 {
            let number = random.below(1000).to_string();
            if at < text.len() {
                let line = &text[at];
                text[at] = match line.find(|character: char| character.is_ascii_digit()) {
                    Some(start) => {
                        let digits = line[start..].bytes().take_while(u8::is_ascii_digit).count();
                        format!("{}{number}{}", &line[..start], &line[start + digits..])
                    }
                    None => format!("{line} {number}"),
                };
            }
        } else if kind < 32 {
            if at < text.len() && text[at].is_empty() {
                text.remove(at);
            } else {
                text.insert(at, String::new());
            }
        } else if kind < 35 {
            let (before, after) = WRAPS[random.below(WRAPS.len())];
            if at < text.len() {
                text[at] = format!("{before}{}{after}", text[at]);
            }
        } else if at < text.len() && !text[at].ends_with('\r') {
            text[at].push('\r');
        }
    }
    if text.is_empty() {
        text.push(String::new());
    }
    text
}

fn edited_case(random: &mut Random, corpus: &[Vec<String>]) -> (Vec<String>, Vec<String>) {
    let kind = random.below(20);
    let count = if kind < 2 {
        1 + random.below(6)
    } else if kind < 10 {
        4 + random.below(60)
    } else if kind < 17 {
        40 + random.below(140)
    } else {
        150 + random.below(251)
    };
    let original = corpus_text(random, corpus, count);
    let edits = 1 + random.below(1 + 12.min(count >> 2));
    let modified = edited(random, corpus, &original, edits);
    (original, modified)
}

fn long_case(random: &mut Random, corpus: &[Vec<String>]) -> (Vec<String>, Vec<String>) {
    let count = 2000 + random.below(1200);
    let original = corpus_text(random, corpus, count);
    let edits = 20 + random.below(180);
    let modified = edited(random, corpus, &original, edits);
    (original, modified)
}

const ALPHABETS: [&str; 8] = [
    "ab",
    "abc",
    "ab ",
    "aAb1,; ",
    "xy\t ",
    "a\u{e9}\u{1f600}\u{1f601}",
    "a.b,c;d ",
    "01",
];
const SIZES: [usize; 23] = [
    1, 5, 9, 10, 11, 19, 20, 21, 39, 40, 41, 79, 80, 81, 159, 160, 161, 319, 320, 321, 639, 640,
    641,
];
const LETTER_SIZES: [usize; 3] = [70, 500, 1280];
const LINE_SIZES: [usize; 2] = [40, 1700];

fn small_shape(index: usize) -> (usize, usize, usize) {
    let mode = index % 4;
    let mut step = index / 4;
    let size = SIZES[step % SIZES.len()];
    step /= SIZES.len();
    let others: &[usize] = if mode < 2 { &LETTER_SIZES } else { &LINE_SIZES };
    let other = others[step % others.len()];
    step /= others.len();
    if step.is_multiple_of(2) {
        (mode, size, other)
    } else {
        (mode, other, size)
    }
}

fn letters(random: &mut Random, alphabet: &[char], count: usize) -> String {
    (0..count)
        .map(|_| alphabet[random.below(alphabet.len())])
        .collect()
}

fn changed<T: Clone>(
    random: &mut Random,
    items: &[T],
    changes: usize,
    mut fresh: impl FnMut(&mut Random) -> T,
) -> Vec<T> {
    let mut result = items.to_vec();
    for _ in 0..changes {
        let place = random.below(result.len() + 1);
        let what = random.below(3);
        let item = fresh(random);
        if what == 0 {
            result.insert(place, item);
        } else if place < result.len() {
            if what == 1 {
                result.remove(place);
            } else {
                result[place] = item;
            }
        }
    }
    result
}

fn small_case(random: &mut Random, index: usize) -> (Vec<String>, Vec<String>) {
    let (mode, size1, size2) = small_shape(index);
    let alphabet: Vec<char> = ALPHABETS[random.below(ALPHABETS.len())].chars().collect();
    let short_line = |random: &mut Random| {
        let count = random.below(3);
        letters(random, &alphabet, count)
    };
    if mode == 0 {
        let original = letters(random, &alphabet, size1);
        let modified = letters(random, &alphabet, size2);
        return (vec![original], vec![modified]);
    }
    if mode == 1 {
        let line = letters(random, &alphabet, size1);
        let changes = 1 + random.below(1 + (size1 >> 3));
        let characters: Vec<char> = line.chars().collect();
        let modified = changed(random, &characters, changes, |random| {
            alphabet[random.below(alphabet.len())]
        });
        return (vec![line], vec![modified.into_iter().collect()]);
    }
    let original: Vec<String> = (0..size1).map(|_| short_line(random)).collect();
    if mode == 2 {
        let modified = (0..size2).map(|_| short_line(random)).collect();
        return (original, modified);
    }
    let changes = 1 + random.below(1 + (size1 >> 3));
    let mut modified = changed(random, &original, changes, short_line);
    if modified.is_empty() {
        modified.push(String::new());
    }
    (original, modified)
}

fn generated_case(index: usize, generated: &Generated) -> (Vec<String>, Vec<String>) {
    let [edited, long, _] = generated.families;
    let mut random = Random(generated.seed ^ (index as u32 + 1).wrapping_mul(0x9e37_79b1));
    if index < edited {
        edited_case(&mut random, &generated.corpus)
    } else if index < edited + long {
        long_case(&mut random, &generated.corpus)
    } else {
        small_case(&mut random, index - edited - long)
    }
}

/// The script's digest of whole numbers.
struct Digest {
    a: u32,
    b: u32,
}

impl Digest {
    fn new() -> Self {
        Self {
            a: 0x811c_9dc5,
            b: 0x9e37_79b9,
        }
    }

    fn add(&mut self, value: usize) {
        let value = value as u32;
        self.a = (self.a ^ value).wrapping_mul(0x0100_0193);
        self.b = (self.b.rotate_left(5) ^ value).wrapping_mul(0x9e37_79b1);
    }

    fn hex(&self) -> String {
        format!("{:08x}{:08x}", self.a, self.b)
    }
}

fn text_digest(original: &[String], modified: &[String]) -> String {
    let mut digest = Digest::new();
    for text in [original, modified] {
        for line in text {
            for unit in line.encode_utf16() {
                digest.add(usize::from(unit));
            }
            digest.add(0x10000);
        }
        digest.add(0x10001);
    }
    digest.hex()
}

fn outcome_digest((changes, regions53, regions33): &Outcome) -> String {
    let mut digest = Digest::new();
    digest.add(changes.len());
    for (o1, o2, m1, m2, inner) in changes {
        for value in [*o1, *o2, *m1, *m2, inner.len()] {
            digest.add(value);
        }
        for value in inner.iter().flatten() {
            digest.add(*value);
        }
    }
    for regions in [regions53, regions33] {
        digest.add(regions.len());
        for value in regions.iter().flatten() {
            digest.add(*value);
        }
    }
    digest.hex()
}

#[test]
fn the_generated_cases_come_out_as_in_monaco() {
    let generated = generated();
    assert_eq!(generated.monaco, "0.58.0");
    assert_eq!(
        generated.cases.len(),
        generated.families.iter().sum::<usize>()
    );
    assert!(generated.cases.len() >= 3000);
    let next = AtomicUsize::new(0);
    let failures = Mutex::new(Vec::new());
    let workers = std::thread::available_parallelism().map_or(4, |count| count.get().min(8));
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(expected) = generated.cases.get(index) else {
                        break;
                    };
                    let mut expected = expected.split(' ');
                    let (original, modified) = generated_case(index, &generated);
                    if expected.next() != Some(&text_digest(&original, &modified)[..8]) {
                        failures.lock().unwrap().push((
                            index,
                            "its texts are not the script's: the generators are out of step"
                                .to_owned(),
                        ));
                        continue;
                    }
                    let (original, modified) = (strs(&original), strs(&modified));
                    for ignore_trim_whitespace in [false, true] {
                        let outcome = outcome(&original, &modified, ignore_trim_whitespace);
                        if expected.next() != Some(outcome_digest(&outcome).as_str()) {
                            failures.lock().unwrap().push((
                                index,
                                format!(
                                    "ignoreTrimWhitespace {ignore_trim_whitespace}: {}",
                                    serde_json::to_string(&outcome).unwrap()
                                ),
                            ));
                        }
                    }
                }
            });
        }
    });
    let mut failures = failures.into_inner().unwrap();
    failures.sort();
    let shown: Vec<String> = failures
        .iter()
        .take(4)
        .map(|(index, what)| {
            let what: String = what.chars().take(3000).collect();
            format!("case {index}: {what}")
        })
        .collect();
    assert!(
        failures.is_empty(),
        "{} results differ from Monaco's, in cases {:?}; the first as they came out here \
         (hack/monaco-diff-golden.mjs MONACO_EDITOR --case N prints Monaco's):\n{}",
        failures.len(),
        failures
            .iter()
            .map(|failure| failure.0)
            .take(60)
            .collect::<Vec<_>>(),
        shown.join("\n")
    );
}

#[test]
fn the_logarithm_is_v8s_to_the_last_bit() {
    let mut digest = Digest::new();
    for n in 1..=200_000 {
        let bits = js::ln(f64::from(n)).to_bits();
        digest.add(bits as u32 as usize);
        digest.add((bits >> 32) as usize);
    }
    assert_eq!(digest.hex(), generated().log);
    assert_eq!(js::ln(1.0), 0.0);
    assert_eq!(js::ln(0.0), f64::NEG_INFINITY);
    assert!(js::ln(-1.0).is_nan());
    assert_eq!(js::ln(f64::INFINITY), f64::INFINITY);
    assert!((js::ln(f64::MIN_POSITIVE / 4.0) - (f64::MIN_POSITIVE / 4.0).ln()).abs() < 1e-9);
}

// ---- What the fixtures do not say ---------------------------------------------------------

fn place(line: usize, byte: usize) -> Place {
    Place { line, byte }
}

fn span(start: (usize, usize), end: (usize, usize)) -> Span {
    Span {
        start: place(start.0, start.1),
        end: place(end.0, end.1),
    }
}

#[test]
fn a_number_with_its_unit_is_one_change() {
    let diff = compute_diff(
        &["timeout: 10s", "retries: 3"],
        &["timeout: 5s", "retries: 3"],
        &options(true),
    );
    assert_eq!(
        diff,
        LinesDiff {
            changes: vec![LineChange {
                original: 0..1,
                modified: 0..1,
                inner: vec![InnerChange {
                    original: span((0, 9), (0, 12)),
                    modified: span((0, 9), (0, 11)),
                }],
            }],
            hit_timeout: false,
        }
    );
}

#[test]
fn a_place_inside_a_character_goes_out_to_its_edge() {
    // The two differ in the second half of their surrogate pair only: Monaco's change is
    // column 2 to 3 of both lines.
    let diff = compute_diff(&["a😀b"], &["a😁b"], &options(false));
    assert_eq!(
        diff.changes[0].inner,
        vec![InnerChange {
            original: span((0, 1), (0, 5)),
            modified: span((0, 1), (0, 5)),
        }]
    );
    // Monaco's columns one by one: a start between the two halves goes down, an end goes up,
    // and so a place alone between them becomes the character.
    let text = Text::new(&["a😀b", "😀"]);
    let mut places = Places::new(&text);
    assert_eq!(
        places.span(TextRange::new(1, 1, 1, 2)),
        span((0, 0), (0, 1))
    );
    assert_eq!(
        places.span(TextRange::new(1, 2, 1, 3)),
        span((0, 1), (0, 5))
    );
    assert_eq!(
        places.span(TextRange::new(1, 3, 1, 3)),
        span((0, 1), (0, 5))
    );
    assert_eq!(
        places.span(TextRange::new(1, 3, 1, 4)),
        span((0, 1), (0, 5))
    );
    assert_eq!(
        places.span(TextRange::new(1, 4, 1, 5)),
        span((0, 5), (0, 6))
    );
    assert_eq!(
        places.span(TextRange::new(1, 5, 2, 2)),
        span((0, 6), (1, 4))
    );
    assert_eq!(
        places.span(TextRange::new(2, 2, 2, 3)),
        span((1, 0), (1, 4))
    );
    // And back to an earlier line.
    assert_eq!(
        places.span(TextRange::new(1, 3, 2, 1)),
        span((0, 1), (1, 0))
    );
    // Bytes, not UTF-16 code units, after letters that take more bytes than code units.
    let diff = compute_diff(&["ÄÖÜ: value one"], &["ÄÖÜ: value two"], &options(false));
    assert_eq!(
        diff.changes[0].inner,
        vec![InnerChange {
            original: span((0, 14), (0, 17)),
            modified: span((0, 14), (0, 17)),
        }]
    );
}

#[test]
fn no_lines_are_one_empty_line() {
    let options = options(false);
    assert_eq!(compute_diff(&[], &[], &options).changes, Vec::new());
    assert_eq!(
        compute_diff(&[], &["a", "b"], &options),
        compute_diff(&[""], &["a", "b"], &options)
    );
    assert_eq!(
        compute_diff(&["a", "b"], &[], &options).changes,
        vec![LineChange {
            original: 0..2,
            modified: 0..1,
            inner: vec![InnerChange {
                original: span((0, 0), (1, 1)),
                modified: span((0, 0), (0, 0)),
            }],
        }]
    );
}

#[test]
fn a_change_of_whole_lines_ends_at_the_start_of_the_next_line() {
    // normalizeDocumentDiff: the line break after the changed line is part of the change.
    let diff = compute_diff(&["a", "b", "c"], &["a", "X", "c"], &options(false));
    assert_eq!(
        diff.changes,
        vec![LineChange {
            original: 1..2,
            modified: 1..2,
            inner: vec![InnerChange {
                original: span((1, 0), (2, 0)),
                modified: span((1, 0), (2, 0)),
            }],
        }]
    );
    // Lines put in at the end start at the end of the line before them: its line break is
    // theirs.
    let diff = compute_diff(&["a", "b"], &["a", "b", "c"], &options(false));
    assert_eq!(
        diff.changes,
        vec![LineChange {
            original: 2..2,
            modified: 2..3,
            inner: vec![InnerChange {
                original: span((1, 1), (1, 1)),
                modified: span((1, 1), (2, 1)),
            }],
        }]
    );
}

#[test]
fn a_result_of_monaco_that_does_not_add_up_is_the_result() {
    // Three lines against two, and the change is line 2 for line 2: a third line is left in
    // the original and none in the modified text. Monaco's check of its own result fails
    // here, and its editor shows it all the same.
    let diff = compute_diff(&["foo", "  ", ""], &["foo", ""], &options(false));
    assert_eq!(
        diff.changes,
        vec![LineChange {
            original: 1..2,
            modified: 1..2,
            inner: vec![
                InnerChange {
                    original: span((1, 0), (1, 2)),
                    modified: span((1, 0), (1, 0)),
                },
                InnerChange {
                    original: span((1, 2), (2, 0)),
                    modified: span((1, 0), (1, 0)),
                },
            ],
        }]
    );
    // The line left over in the original is in no unchanged stretch: nothing goes with it.
    assert_eq!(
        unchanged_regions(&diff.changes, 3, 2, 1, 0),
        vec![UnchangedRegion {
            original: 0,
            modified: 0,
            count: 1,
        }]
    );
    // With the whitespace not counted, the blank line is a line taken out.
    let diff = compute_diff(&["foo", "  ", ""], &["foo", ""], &options(true));
    assert_eq!(
        (
            diff.changes[0].original.clone(),
            diff.changes[0].modified.clone()
        ),
        (1..2, 1..1)
    );
}

#[test]
fn unchanged_lines_fold_away_from_the_changes() {
    let change = |original: Range<usize>, modified: Range<usize>| LineChange {
        original,
        modified,
        inner: Vec::new(),
    };
    let region = |original, modified, count| UnchangedRegion {
        original,
        modified,
        count,
    };
    // Nothing changed: all of it is one stretch.
    assert_eq!(unchanged_regions(&[], 20, 20, 5, 3), vec![region(0, 0, 20)]);
    // Context on the side of the change only at the ends of the texts, on both sides
    // between changes.
    let changes = [change(10..11, 10..12), change(30..30, 31..33)];
    assert_eq!(
        unchanged_regions(&changes, 50, 53, 5, 3),
        vec![region(0, 0, 7), region(14, 15, 13), region(33, 36, 17)]
    );
    // 10 lines between two changes leave 4 after the context: fewer than 5, more than 3.
    let changes = [change(0..1, 0..1), change(11..12, 11..12)];
    assert_eq!(unchanged_regions(&changes, 12, 12, 5, 3), Vec::new());
    assert_eq!(
        unchanged_regions(&changes, 12, 12, 3, 3),
        vec![region(4, 4, 4)]
    );
}

/// Lines of a made-up configuration, each unlike the others.
fn many_lines(count: usize) -> Vec<String> {
    (0..count)
        .map(|index| {
            format!(
                "  setting-{index}: value {} of group {}",
                index * 7 % 13,
                index / 40
            )
        })
        .collect()
}

#[test]
fn a_tiny_limit_gives_up_and_still_covers_the_texts() {
    let original = many_lines(3000);
    let mut modified = many_lines(3200);
    modified.rotate_left(700);
    let (original, modified) = (strs(&original), strs(&modified));
    let diff = compute_diff(
        &original,
        &modified,
        &DiffOptions {
            ignore_trim_whitespace: false,
            max_computation_time: Some(Duration::from_nanos(1)),
        },
    );
    assert!(diff.hit_timeout);
    // Nothing was aligned: all of one text for all of the other.
    assert_eq!(
        diff.changes,
        vec![LineChange {
            original: 0..3000,
            modified: 0..3200,
            inner: vec![InnerChange {
                original: span((0, 0), (2999, original[2999].len())),
                modified: span((0, 0), (3199, modified[3199].len())),
            }],
        }]
    );
    // A limit of no time at all is no limit, as Monaco's 0.
    let unlimited = compute_diff(
        &original[..50],
        &modified[..50],
        &DiffOptions {
            ignore_trim_whitespace: false,
            max_computation_time: Some(Duration::ZERO),
        },
    );
    assert!(!unlimited.hit_timeout);
}

#[test]
fn the_changes_are_right_wherever_the_time_runs_out() {
    let generated = generated();
    let [edited, long, _] = generated.families;
    // Short texts, and long ones that take long enough for the time to run out at any stage.
    let mut timed_out = 0;
    for index in (0..40).chain(edited..edited + long.min(6)) {
        let (original, modified) = generated_case(index, &generated);
        let (original, modified) = (strs(&original), strs(&modified));
        for nanos in [1, 3_000, 40_000, 500_000, 6_000_000, 70_000_000] {
            let options = DiffOptions {
                ignore_trim_whitespace: false,
                max_computation_time: Some(Duration::from_nanos(nanos)),
            };
            let diff = compute_diff(&original, &modified, &options);
            assert_eq!(patched(&original, &modified, &diff), modified.join("\n"));
            timed_out += usize::from(diff.hit_timeout);
        }
    }
    assert!(timed_out >= 46);
}

#[test]
fn twenty_thousand_lines_with_two_hundred_scattered_changes() {
    // The work grows with the lines and the changes, not with their product: this takes
    // some hundredths of a second even unoptimized, and twice the lines take twice as long.
    let original = many_lines(20_000);
    let mut modified = original.clone();
    for index in 0..200 {
        modified[50 + index * 100] = format!("  setting-{index}: another value");
    }
    let (original, modified) = (strs(&original), strs(&modified));
    let diff = compute_diff(&original, &modified, &options(true));
    assert!(!diff.hit_timeout);
    assert_eq!(diff.changes.len(), 200);
    for (index, change) in diff.changes.iter().enumerate() {
        let line = 50 + index * 100;
        assert_eq!(
            (&change.original, &change.modified),
            (&(line..line + 1), &(line..line + 1))
        );
    }
    assert_eq!(
        unchanged_regions(&diff.changes, 20_000, 20_000, 5, 3).len(),
        201
    );
}
