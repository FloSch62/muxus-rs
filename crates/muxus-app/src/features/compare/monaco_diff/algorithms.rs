//! The two alignments Monaco's diff starts from (`defaultLinesDiffComputer/algorithms`):
//! `DynamicProgrammingDiffing` for short sequences, which can weigh what it aligns, and
//! `MyersDiffAlgorithm` for long ones. Both are ported with what they do at their edges, since
//! the heuristics that follow start from exactly the alignment these two return.

use std::cell::Cell;
use std::time::{Duration, Instant};

use super::ranges::{OffsetRange, SequenceDiff};

/// `ISequence`: what the alignments and the heuristics ask of a sequence.
pub(super) trait Sequence {
    /// `length`.
    fn len(&self) -> isize;
    /// `getElement`. `None` stands for JavaScript's `undefined`, which an offset outside the
    /// sequence reads: it equals another `undefined` and no element.
    fn element(&self, offset: isize) -> Option<u32>;
    /// `isStronglyEqual`: whether two elements of this sequence are the same, also in what
    /// `getElement` leaves out of account (the whitespace at a line's ends).
    fn is_strongly_equal(&self, offset1: isize, offset2: isize) -> bool;
    /// `getBoundaryScore`: how good a place the gap before `length` is for a change to start
    /// or end at.
    fn boundary_score(&self, length: isize) -> i64;
}

/// `ITimeout`: `InfiniteTimeout` without a limit, `DateTimeout` with one.
pub(super) struct Timeout {
    limit: Option<(Instant, Duration)>,
    valid: Cell<bool>,
}

impl Timeout {
    /// The clock starts here. No limit and a limit of zero are both Monaco's
    /// `maxComputationTimeMs: 0`.
    pub fn new(limit: Option<Duration>) -> Self {
        Self {
            limit: limit
                .filter(|limit| !limit.is_zero())
                .map(|limit| (Instant::now(), limit)),
            valid: Cell::new(true),
        }
    }

    /// `isValid`: whether there is time left. Once the time is up it stays up.
    pub fn is_valid(&self) -> bool {
        let Some((start, limit)) = self.limit else {
            return true;
        };
        if self.valid.get() && start.elapsed() >= limit {
            self.valid.set(false);
        }
        self.valid.get()
    }
}

/// `DiffAlgorithmResult`.
pub(super) struct Alignment {
    pub diffs: Vec<SequenceDiff>,
    pub hit_timeout: bool,
}

impl Alignment {
    /// `trivial` and `trivialTimedOut`: all of one sequence replaced by all of the other.
    fn trivial(seq1: &impl Sequence, seq2: &impl Sequence, hit_timeout: bool) -> Self {
        Self {
            diffs: vec![SequenceDiff::new(
                OffsetRange::new(0, seq1.len()),
                OffsetRange::new(0, seq2.len()),
            )],
            hit_timeout,
        }
    }
}

/// How a cell of the table was reached.
const HORIZONTAL: u8 = 1;
const VERTICAL: u8 = 2;
const DIAGONAL: u8 = 3;

/// `DynamicProgrammingDiffing.compute`: the alignment with the highest score, in time and
/// room of the two lengths multiplied. An aligned pair scores `equality_score` (1 without
/// one), and a pair that continues a run of aligned pairs scores the run's length on top, so
/// few long runs win over many short ones.
pub(super) fn dynamic_programming(
    seq1: &impl Sequence,
    seq2: &impl Sequence,
    timeout: &Timeout,
    equality_score: Option<&dyn Fn(usize, usize) -> f64>,
) -> Alignment {
    if seq1.len() == 0 || seq2.len() == 0 {
        return Alignment::trivial(seq1, seq2, false);
    }
    let (len1, len2) = (seq1.len() as usize, seq2.len() as usize);
    let at = |s1: usize, s2: usize| s1 * len2 + s2;
    // The score of the best alignment of the two starts that end in a cell, how the cell was
    // reached, and the length of the run of aligned pairs that ends in it. Monaco's numbers
    // are doubles, and the scores of lines are not whole.
    let mut scores = vec![0.0_f64; len1 * len2];
    let mut directions = vec![0_u8; len1 * len2];
    let mut lengths = vec![0_u32; len1 * len2];

    for s1 in 0..len1 {
        for s2 in 0..len2 {
            if !timeout.is_valid() {
                return Alignment::trivial(seq1, seq2, true);
            }
            let horizontal = if s1 == 0 { 0.0 } else { scores[at(s1 - 1, s2)] };
            let vertical = if s2 == 0 { 0.0 } else { scores[at(s1, s2 - 1)] };
            let extended = if seq1.element(s1 as isize) == seq2.element(s2 as isize) {
                let mut score = if s1 == 0 || s2 == 0 {
                    0.0
                } else {
                    scores[at(s1 - 1, s2 - 1)]
                };
                if s1 > 0 && s2 > 0 && directions[at(s1 - 1, s2 - 1)] == DIAGONAL {
                    // Prefer consecutive diagonals.
                    score += f64::from(lengths[at(s1 - 1, s2 - 1)]);
                }
                score += equality_score.map_or(1.0, |score| score(s1, s2));
                score
            } else {
                -1.0
            };
            let new_value = horizontal.max(vertical).max(extended);
            if new_value == extended {
                // Prefer diagonals.
                let previous = if s1 > 0 && s2 > 0 {
                    lengths[at(s1 - 1, s2 - 1)]
                } else {
                    0
                };
                lengths[at(s1, s2)] = previous + 1;
                directions[at(s1, s2)] = DIAGONAL;
            } else if new_value == horizontal {
                lengths[at(s1, s2)] = 0;
                directions[at(s1, s2)] = HORIZONTAL;
            } else if new_value == vertical {
                lengths[at(s1, s2)] = 0;
                directions[at(s1, s2)] = VERTICAL;
            }
            scores[at(s1, s2)] = new_value;
        }
    }

    // Backtracking: from the last cell to the first, the stretches between aligned pairs.
    let mut result = Vec::new();
    let mut last_aligning1 = len1 as isize;
    let mut last_aligning2 = len2 as isize;
    let mut report = |s1: isize, s2: isize| {
        if s1 + 1 != last_aligning1 || s2 + 1 != last_aligning2 {
            result.push(SequenceDiff::new(
                OffsetRange::new(s1 + 1, last_aligning1),
                OffsetRange::new(s2 + 1, last_aligning2),
            ));
        }
        last_aligning1 = s1;
        last_aligning2 = s2;
    };
    let mut s1 = len1 as isize - 1;
    let mut s2 = len2 as isize - 1;
    while s1 >= 0 && s2 >= 0 {
        match directions[at(s1 as usize, s2 as usize)] {
            DIAGONAL => {
                report(s1, s2);
                s1 -= 1;
                s2 -= 1;
            }
            HORIZONTAL => s1 -= 1,
            _ => s2 -= 1,
        }
    }
    report(-1, -1);
    result.reverse();
    Alignment {
        diffs: result,
        hit_timeout: false,
    }
}

/// `FastInt32Array`: an `Int32Array` for each sign of the index, ten long at first. A write
/// past the end doubles the array once, and is lost if that was not enough; a read past the
/// end is `undefined`, here `None`.
struct FastInt32Array {
    positive: Vec<i32>,
    negative: Vec<i32>,
}

impl FastInt32Array {
    fn new() -> Self {
        Self {
            positive: vec![0; 10],
            negative: vec![0; 10],
        }
    }

    fn get(&self, index: isize) -> Option<i32> {
        if index < 0 {
            self.negative.get((-index - 1) as usize).copied()
        } else {
            self.positive.get(index as usize).copied()
        }
    }

    fn set(&mut self, index: isize, value: i32) {
        let (array, index) = if index < 0 {
            (&mut self.negative, (-index - 1) as usize)
        } else {
            (&mut self.positive, index as usize)
        };
        if index >= array.len() {
            array.resize(array.len() * 2, 0);
        }
        if let Some(slot) = array.get_mut(index) {
            *slot = value;
        }
    }
}

/// `FastArrayNegativeIndices` of paths: a JavaScript array for each sign of the index, which
/// grows to whatever index is written and reads `undefined` where nothing was. `None` is
/// that, and Monaco's `null` (no path yet: the start of both sequences).
#[derive(Default)]
struct PathsByDiagonal {
    positive: Vec<Option<usize>>,
    negative: Vec<Option<usize>>,
}

impl PathsByDiagonal {
    fn get(&self, index: isize) -> Option<usize> {
        if index < 0 {
            self.negative.get((-index - 1) as usize).copied().flatten()
        } else {
            self.positive.get(index as usize).copied().flatten()
        }
    }

    fn set(&mut self, index: isize, value: Option<usize>) {
        let (array, index) = if index < 0 {
            (&mut self.negative, (-index - 1) as usize)
        } else {
            (&mut self.positive, index as usize)
        };
        if index >= array.len() {
            array.resize(index + 1, None);
        }
        array[index] = value;
    }
}

/// `SnakePath`: a run of aligned pairs and the path that led to it.
struct SnakePath {
    prev: Option<usize>,
    /// Where the run starts and how long it is; `None` where Monaco's numbers are `NaN`.
    run: Option<(isize, isize, isize)>,
}

/// `MyersDiffAlgorithm.compute`: an alignment with few changes, in time of the length times
/// the number of changes.
///
/// It is not quite the textbook algorithm, and the port keeps what differs, because it shows
/// in the result. The diagonals a round visits are cut to the lengths of the sequences in a
/// way that can make a round visit the diagonals of the round before, read values older
/// than it should, and so return more changes than needed. And its array of furthest
/// points is read past its end in some rounds: JavaScript reads `undefined` there, the
/// arithmetic turns that into `NaN`, and the `Int32Array` stores `NaN` as 0. Such a
/// diagonal lies outside the sequences (it would need a row above the first), so its values
/// are of no use to the result, but they are there, and later rounds read them.
pub(super) fn myers(seq_x: &impl Sequence, seq_y: &impl Sequence, timeout: &Timeout) -> Alignment {
    // These are common special cases.
    if seq_x.len() == 0 || seq_y.len() == 0 {
        return Alignment::trivial(seq_x, seq_y, false);
    }
    let (len_x, len_y) = (seq_x.len(), seq_y.len());
    // `getXAfterSnake`: as far along the diagonal as the two sequences agree. A row above
    // the first has no elements (`undefined` in Monaco), which no element of x equals.
    let x_after_snake = |mut x: isize, mut y: isize| {
        if y < 0 {
            return x;
        }
        while x < len_x && y < len_y && seq_x.element(x) == seq_y.element(y) {
            x += 1;
            y += 1;
        }
        x
    };

    let mut paths_arena: Vec<SnakePath> = Vec::new();
    let mut d: isize = 0;
    // v[k]: the x of the furthest point a path with d changes reaches on diagonal k (the
    // points with x - y = k).
    let mut v = FastInt32Array::new();
    let first = x_after_snake(0, 0);
    v.set(0, first as i32);
    let mut paths = PathsByDiagonal::default();
    paths.set(
        0,
        (first != 0).then(|| {
            paths_arena.push(SnakePath {
                prev: None,
                run: Some((0, 0, first)),
            });
            paths_arena.len() - 1
        }),
    );
    let mut k: isize;
    'rounds: loop {
        d += 1;
        if !timeout.is_valid() {
            return Alignment::trivial(seq_x, seq_y, true);
        }
        // The paper has every second diagonal from -d to d; diagonals that cannot influence
        // the result are left out.
        let lower_bound = -d.min(len_y + d % 2);
        let upper_bound = d.min(len_x + d % 2);
        k = lower_bound;
        while k <= upper_bound {
            // From the diagonal above, one step down (a symbol of y put in), or from the one
            // below, one step right (a symbol of x taken out).
            let top = if k == upper_bound {
                Some(-1)
            } else {
                v.get(k + 1).map(|x| x as isize)
            };
            let left = if k == lower_bound {
                Some(-1)
            } else {
                v.get(k - 1).map(|x| x as isize + 1)
            };
            let (Some(top), Some(left)) = (top, left) else {
                // A read past the end of the array: x and y are NaN in Monaco. No comparison
                // with NaN holds, so the diagonal is not skipped, no symbols are compared,
                // the path continues the one of the diagonal below and gets a run of NaN,
                // and the array stores 0.
                v.set(k, 0);
                let last_path = paths.get(k - 1);
                paths_arena.push(SnakePath {
                    prev: last_path,
                    run: None,
                });
                paths.set(k, Some(paths_arena.len() - 1));
                // The 0 just stored is not the length of x, which has elements.
                k += 2;
                continue;
            };
            let x = top.max(left).min(len_x);
            let y = x - k;
            if x > len_x || y > len_y {
                // This diagonal is irrelevant for the result.
                k += 2;
                continue;
            }
            let new_max_x = x_after_snake(x, y);
            v.set(k, new_max_x as i32);
            let last_path = if x == top {
                paths.get(k + 1)
            } else {
                paths.get(k - 1)
            };
            let path = if new_max_x != x {
                paths_arena.push(SnakePath {
                    prev: last_path,
                    run: Some((x, y, new_max_x - x)),
                });
                Some(paths_arena.len() - 1)
            } else {
                last_path
            };
            paths.set(k, path);
            if let Some(reached) = v.get(k).map(|x| x as isize)
                && reached == len_x
                && reached - k == len_y
            {
                break 'rounds;
            }
            k += 2;
        }
    }

    // From the end of both sequences back to their start, the stretches between the runs.
    let mut path = paths.get(k);
    let mut result = Vec::new();
    let mut last_aligning1 = len_x;
    let mut last_aligning2 = len_y;
    loop {
        let (end_x, end_y) = match path.map(|index| &paths_arena[index]) {
            Some(SnakePath {
                run: Some((x, y, length)),
                ..
            }) => (x + length, y + length),
            Some(SnakePath { run: None, .. }) => {
                // The path runs over a diagonal of NaN: Monaco's result would hold NaN for
                // offsets, and nothing after it could work with them. No input is known to
                // get here; everything from the start to the last run is one change then.
                (0, 0)
            }
            None => (0, 0),
        };
        if end_x != last_aligning1 || end_y != last_aligning2 {
            result.push(SequenceDiff::new(
                OffsetRange::new(end_x, last_aligning1),
                OffsetRange::new(end_y, last_aligning2),
            ));
        }
        let Some(SnakePath {
            prev,
            run: Some((x, y, _)),
        }) = path.map(|index| &paths_arena[index])
        else {
            break;
        };
        last_aligning1 = *x;
        last_aligning2 = *y;
        path = *prev;
    }
    result.reverse();
    Alignment {
        diffs: result,
        hit_timeout: false,
    }
}
