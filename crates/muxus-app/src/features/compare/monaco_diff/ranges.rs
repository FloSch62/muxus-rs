//! The ranges Monaco's diff computes with: `OffsetRange` and `SequenceDiff`
//! (`core/ranges/offsetRange.ts`, `algorithms/diffAlgorithm.ts`), `Position` and `Range`
//! (`core/position.ts`, `core/range.ts`), `LineRange` (`core/ranges/lineRange.ts`) and the
//! mappings of `diff/rangeMapping.ts`.
//!
//! Where Monaco's constructors throw on a range that ends before it starts, these do not check:
//! the diff never builds one, and a port that panics where Monaco throws would gain nothing.

/// `OffsetRange`: offsets from 0, ending before `end`. Signed as Monaco's numbers are: a range
/// may reach below zero for a moment before it is cut to the room it has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct OffsetRange {
    pub start: isize,
    pub end: isize,
}

impl OffsetRange {
    pub fn new(start: isize, end: isize) -> Self {
        Self { start, end }
    }

    pub fn is_empty(self) -> bool {
        self.start == self.end
    }

    pub fn len(self) -> isize {
        self.end - self.start
    }

    pub fn delta(self, offset: isize) -> Self {
        Self::new(self.start + offset, self.end + offset)
    }

    pub fn delta_start(self, offset: isize) -> Self {
        Self::new(self.start + offset, self.end)
    }

    pub fn delta_end(self, offset: isize) -> Self {
        Self::new(self.start, self.end + offset)
    }

    /// The smallest range that holds both.
    pub fn join(self, other: Self) -> Self {
        Self::new(self.start.min(other.start), self.end.max(other.end))
    }

    /// What both hold: empty when they only touch, nothing when they do not even touch.
    pub fn intersect(self, other: Self) -> Option<Self> {
        let start = self.start.max(other.start);
        let end = self.end.min(other.end);
        (start <= end).then_some(Self::new(start, end))
    }

    /// Whether some offset is in both; never so for an empty range.
    pub fn intersects(self, other: Self) -> bool {
        self.start.max(other.start) < self.end.min(other.end)
    }
}

/// `OffsetPair`: an offset in each of the two sequences.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct OffsetPair {
    pub offset1: isize,
    pub offset2: isize,
}

impl OffsetPair {
    pub const ZERO: Self = Self {
        offset1: 0,
        offset2: 0,
    };
    /// `OffsetPair.max`, Monaco's `Number.MAX_SAFE_INTEGER` twice.
    pub const MAX: Self = Self {
        offset1: isize::MAX,
        offset2: isize::MAX,
    };

    pub fn delta(self, offset: isize) -> Self {
        Self {
            offset1: self.offset1 + offset,
            offset2: self.offset2 + offset,
        }
    }
}

/// `SequenceDiff`: a stretch of the first sequence that the second replaces by one of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SequenceDiff {
    pub seq1: OffsetRange,
    pub seq2: OffsetRange,
}

impl SequenceDiff {
    pub fn new(seq1: OffsetRange, seq2: OffsetRange) -> Self {
        Self { seq1, seq2 }
    }

    /// `SequenceDiff.invert`: the stretches between the diffs, where the sequences agree. There
    /// is one before the first diff and one after the last, empty or not.
    pub fn invert(diffs: &[Self], doc1_length: isize) -> Vec<Self> {
        let mut result = Vec::with_capacity(diffs.len() + 1);
        for index in 0..=diffs.len() {
            let before = index.checked_sub(1).map(|index| diffs[index]);
            let after = diffs.get(index);
            let start = before.map_or(OffsetPair::ZERO, Self::end_exclusives);
            let end = after.map_or_else(
                || OffsetPair {
                    offset1: doc1_length,
                    offset2: before.map_or(0, |a| a.seq2.end - a.seq1.end) + doc1_length,
                },
                |b| b.starts(),
            );
            result.push(Self::from_offset_pairs(start, end));
        }
        result
    }

    pub fn from_offset_pairs(start: OffsetPair, end: OffsetPair) -> Self {
        Self::new(
            OffsetRange::new(start.offset1, end.offset1),
            OffsetRange::new(start.offset2, end.offset2),
        )
    }

    pub fn swap(self) -> Self {
        Self::new(self.seq2, self.seq1)
    }

    pub fn join(self, other: Self) -> Self {
        Self::new(self.seq1.join(other.seq1), self.seq2.join(other.seq2))
    }

    pub fn delta(self, offset: isize) -> Self {
        Self::new(self.seq1.delta(offset), self.seq2.delta(offset))
    }

    pub fn delta_start(self, offset: isize) -> Self {
        Self::new(self.seq1.delta_start(offset), self.seq2.delta_start(offset))
    }

    pub fn delta_end(self, offset: isize) -> Self {
        Self::new(self.seq1.delta_end(offset), self.seq2.delta_end(offset))
    }

    pub fn intersect(self, other: Self) -> Option<Self> {
        Some(Self::new(
            self.seq1.intersect(other.seq1)?,
            self.seq2.intersect(other.seq2)?,
        ))
    }

    pub fn starts(self) -> OffsetPair {
        OffsetPair {
            offset1: self.seq1.start,
            offset2: self.seq2.start,
        }
    }

    pub fn end_exclusives(self) -> OffsetPair {
        OffsetPair {
            offset1: self.seq1.end,
            offset2: self.seq2.end,
        }
    }
}

/// `Position`: a line counted from 1 and a column counted from 1 in UTF-16 code units.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Position {
    pub line: usize,
    pub column: usize,
}

impl Position {
    pub fn new(line: usize, column: usize) -> Self {
        Self { line, column }
    }
}

/// `Range`: from a position to a position, both as Monaco counts them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TextRange {
    pub start_line: usize,
    pub start_column: usize,
    pub end_line: usize,
    pub end_column: usize,
}

impl TextRange {
    /// As the constructor of `Range`: the two ends change places when they come in the wrong
    /// order.
    pub fn new(start_line: usize, start_column: usize, end_line: usize, end_column: usize) -> Self {
        if (start_line, start_column) > (end_line, end_column) {
            Self {
                start_line: end_line,
                start_column: end_column,
                end_line: start_line,
                end_column: start_column,
            }
        } else {
            Self {
                start_line,
                start_column,
                end_line,
                end_column,
            }
        }
    }

    pub fn from_positions(start: Position, end: Position) -> Self {
        Self::new(start.line, start.column, end.line, end.column)
    }
}

/// `LineRange`: lines counted from 1, ending before `end`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct LineRange {
    pub start: usize,
    pub end: usize,
}

impl LineRange {
    pub fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }

    pub fn is_empty(self) -> bool {
        self.start == self.end
    }

    pub fn join(self, other: Self) -> Self {
        Self::new(self.start.min(other.start), self.end.max(other.end))
    }

    pub fn intersects_or_touches(self, other: Self) -> bool {
        self.start <= other.end && other.start <= self.end
    }
}

/// `RangeMapping`: characters of the original and the characters of the modified text that
/// took their place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct RangeMapping {
    pub original: TextRange,
    pub modified: TextRange,
}

/// `DetailedLineRangeMapping`: changed lines of both texts with the changes inside them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct LineMapping {
    pub original: LineRange,
    pub modified: LineRange,
    pub inner: Vec<RangeMapping>,
}
