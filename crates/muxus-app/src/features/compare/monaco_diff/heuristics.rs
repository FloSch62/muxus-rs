//! What Monaco does to an alignment so that it reads well (`heuristicSequenceOptimizations.ts`):
//! changes are moved to where a reader expects them, joined where little keeps them apart,
//! and widened to whole words.

use super::algorithms::Sequence;
use super::js::{pow_1_5, trim};
use super::ranges::{OffsetPair, OffsetRange, SequenceDiff};
use super::sequences::{LineSequence, LinesSliceCharSequence};

/// `optimizeSequenceDiffs`.
pub(super) fn optimize_sequence_diffs(
    sequence1: &impl Sequence,
    sequence2: &impl Sequence,
    sequence_diffs: Vec<SequenceDiff>,
) -> Vec<SequenceDiff> {
    let result = join_sequence_diffs_by_shifting(sequence1, sequence2, sequence_diffs);
    // Sometimes, calling this function twice improves the result.
    let result = join_sequence_diffs_by_shifting(sequence1, sequence2, result);
    shift_sequence_diffs(sequence1, sequence2, result)
}

/// `joinSequenceDiffsByShifting`. This function fixes issues like this:
///
/// ```text
/// import { Baz, Bar } from "foo";
/// import { Baz, Bar, Foo } from "foo";
/// ```
///
/// Computed diff: add "," after Bar, add "Foo " after the space. Improved diff: add ", Foo"
/// after Bar. An insertion or a deletion can slide over the text around it as long as that
/// text repeats what it holds, and two changes that meet that way are one.
fn join_sequence_diffs_by_shifting(
    sequence1: &impl Sequence,
    sequence2: &impl Sequence,
    sequence_diffs: Vec<SequenceDiff>,
) -> Vec<SequenceDiff> {
    let Some(first) = sequence_diffs.first() else {
        return sequence_diffs;
    };
    let mut result = vec![*first];
    // First move them all to the left as much as possible and join them if possible.
    for cur in &sequence_diffs[1..] {
        let mut cur = *cur;
        let prev_result = result[result.len() - 1];
        if cur.seq1.is_empty() || cur.seq2.is_empty() {
            let length = cur.seq1.start - prev_result.seq1.end;
            let mut d = 1;
            while d <= length {
                if sequence1.element(cur.seq1.start - d) != sequence1.element(cur.seq1.end - d)
                    || sequence2.element(cur.seq2.start - d) != sequence2.element(cur.seq2.end - d)
                {
                    break;
                }
                d += 1;
            }
            d -= 1;
            if d == length {
                // Merge previous and current diff.
                let last = result.len() - 1;
                result[last] = SequenceDiff::new(
                    OffsetRange::new(prev_result.seq1.start, cur.seq1.end - length),
                    OffsetRange::new(prev_result.seq2.start, cur.seq2.end - length),
                );
                continue;
            }
            cur = cur.delta(-d);
        }
        result.push(cur);
    }

    let mut result2 = Vec::with_capacity(result.len());
    // Then move them all to the right and join them again if possible.
    for i in 0..result.len() - 1 {
        let next_result = result[i + 1];
        let mut cur = result[i];
        if cur.seq1.is_empty() || cur.seq2.is_empty() {
            let length = next_result.seq1.start - cur.seq1.end;
            let mut d = 0;
            while d < length {
                if !sequence1.is_strongly_equal(cur.seq1.start + d, cur.seq1.end + d)
                    || !sequence2.is_strongly_equal(cur.seq2.start + d, cur.seq2.end + d)
                {
                    break;
                }
                d += 1;
            }
            if d == length {
                // Merge current and next diff: the next one grows to hold this one.
                result[i + 1] = SequenceDiff::new(
                    OffsetRange::new(cur.seq1.start + length, next_result.seq1.end),
                    OffsetRange::new(cur.seq2.start + length, next_result.seq2.end),
                );
                continue;
            }
            if d > 0 {
                cur = cur.delta(d);
            }
        }
        result2.push(cur);
    }
    result2.push(result[result.len() - 1]);
    result2
}

/// `shiftSequenceDiffs`: an insertion or a deletion goes to the best of the places it can
/// slide to, which aligns character changes at whitespace and line changes at lines that
/// are indented little:
///
/// ```text
/// import { IBar } from "foo";
/// import { I[Arr, I]Bar } from "foo";
/// ->
/// import { [IArr, ]IBar } from "foo";
/// ```
fn shift_sequence_diffs(
    sequence1: &impl Sequence,
    sequence2: &impl Sequence,
    mut sequence_diffs: Vec<SequenceDiff>,
) -> Vec<SequenceDiff> {
    for i in 0..sequence_diffs.len() {
        let prev_diff = i.checked_sub(1).map(|index| sequence_diffs[index]);
        let diff = sequence_diffs[i];
        let next_diff = sequence_diffs.get(i + 1).copied();
        // The room a diff may slide in: it must not touch the previous or the next one.
        let seq1_valid_range = OffsetRange::new(
            prev_diff.map_or(0, |prev| prev.seq1.end + 1),
            next_diff.map_or(sequence1.len(), |next| next.seq1.start - 1),
        );
        let seq2_valid_range = OffsetRange::new(
            prev_diff.map_or(0, |prev| prev.seq2.end + 1),
            next_diff.map_or(sequence2.len(), |next| next.seq2.start - 1),
        );
        if diff.seq1.is_empty() {
            sequence_diffs[i] = shift_diff_to_better_position(
                diff,
                sequence1,
                sequence2,
                seq1_valid_range,
                seq2_valid_range,
            );
        } else if diff.seq2.is_empty() {
            sequence_diffs[i] = shift_diff_to_better_position(
                diff.swap(),
                sequence2,
                sequence1,
                seq2_valid_range,
                seq1_valid_range,
            )
            .swap();
        }
    }
    sequence_diffs
}

/// `shiftDiffToBetterPosition`: `diff` puts a stretch of `sequence2` in at one place of
/// `sequence1`. Of the places it can slide to, the one whose three boundaries (the place in
/// `sequence1`, the stretch's start and its end in `sequence2`) score highest; the first
/// such from the left.
fn shift_diff_to_better_position(
    diff: SequenceDiff,
    sequence1: &impl Sequence,
    sequence2: &impl Sequence,
    seq1_valid_range: OffsetRange,
    seq2_valid_range: OffsetRange,
) -> SequenceDiff {
    // To prevent performance issues.
    const MAX_SHIFT_LIMIT: isize = 100;

    // Don't touch previous or next!
    let mut delta_before = 1;
    while diff.seq1.start - delta_before >= seq1_valid_range.start
        && diff.seq2.start - delta_before >= seq2_valid_range.start
        && sequence2.is_strongly_equal(diff.seq2.start - delta_before, diff.seq2.end - delta_before)
        && delta_before < MAX_SHIFT_LIMIT
    {
        delta_before += 1;
    }
    delta_before -= 1;

    let mut delta_after = 0;
    while diff.seq1.start + delta_after < seq1_valid_range.end
        && diff.seq2.end + delta_after < seq2_valid_range.end
        && sequence2.is_strongly_equal(diff.seq2.start + delta_after, diff.seq2.end + delta_after)
        && delta_after < MAX_SHIFT_LIMIT
    {
        delta_after += 1;
    }

    if delta_before == 0 && delta_after == 0 {
        return diff;
    }

    let mut best_delta = 0;
    let mut best_score = -1;
    // Find the best scored delta.
    for delta in -delta_before..=delta_after {
        let seq2_offset_start = diff.seq2.start + delta;
        let seq2_offset_end = diff.seq2.end + delta;
        let seq1_offset = diff.seq1.start + delta;
        let score = sequence1.boundary_score(seq1_offset)
            + sequence2.boundary_score(seq2_offset_start)
            + sequence2.boundary_score(seq2_offset_end);
        if score > best_score {
            best_score = score;
            best_delta = delta;
        }
    }
    diff.delta(best_delta)
}

/// `removeShortMatches`: changes that two characters or fewer keep apart in either text
/// become one.
pub(super) fn remove_short_matches(sequence_diffs: Vec<SequenceDiff>) -> Vec<SequenceDiff> {
    let mut result: Vec<SequenceDiff> = Vec::with_capacity(sequence_diffs.len());
    for s in sequence_diffs {
        match result.last_mut() {
            Some(last)
                if s.seq1.start - last.seq1.end <= 2 || s.seq2.start - last.seq2.end <= 2 =>
            {
                *last = last.join(s);
            }
            _ => result.push(s),
        }
    }
    result
}

/// `extendDiffsToEntireWordIfAppropriate` with `findWordContaining`: where less than a third
/// of a word is left unchanged, counting both texts, the whole word is the change (`10s`
/// against `5s`). The diff editor never asks for the second pass over sub-words
/// (`extendToSubwords`), so that one is not here.
pub(super) fn extend_diffs_to_entire_word_if_appropriate(
    sequence1: &LinesSliceCharSequence,
    sequence2: &LinesSliceCharSequence,
    sequence_diffs: Vec<SequenceDiff>,
) -> Vec<SequenceDiff> {
    let equal_mappings = SequenceDiff::invert(&sequence_diffs, sequence1.len());
    // Monaco takes the mappings off the front of its array as it goes; this is how many are
    // gone.
    let mut taken = 0;
    let mut additional = Vec::new();
    let mut last_point = OffsetPair::ZERO;

    // `scanWord`: the word of each text at `pair`, a place inside `equal_mapping`.
    let mut scan_word = |pair: OffsetPair, equal_mapping: SequenceDiff, taken: &mut usize| {
        if pair.offset1 < last_point.offset1 || pair.offset2 < last_point.offset2 {
            return;
        }
        let (Some(w1), Some(w2)) = (
            sequence1.find_word_containing(pair.offset1),
            sequence2.find_word_containing(pair.offset2),
        ) else {
            return;
        };
        let mut w = SequenceDiff::new(w1, w2);
        let Some(equal_part) = w.intersect(equal_mapping) else {
            return;
        };
        let mut equal_chars1 = equal_part.seq1.len();
        let mut equal_chars2 = equal_part.seq2.len();
        // The words do not touch previous equal mappings, as we would have processed them
        // already. But they might touch the next ones.
        while let Some(next) = equal_mappings.get(*taken).copied() {
            let intersects = next.seq1.intersects(w.seq1) || next.seq2.intersects(w.seq2);
            if !intersects {
                break;
            }
            // Because there is an intersection, we know that the words are not empty.
            let (Some(v1), Some(v2)) = (
                sequence1.find_word_containing(next.seq1.start),
                sequence2.find_word_containing(next.seq2.start),
            ) else {
                break;
            };
            let v = SequenceDiff::new(v1, v2);
            let Some(equal_part) = v.intersect(next) else {
                break;
            };
            equal_chars1 += equal_part.seq1.len();
            equal_chars2 += equal_part.seq2.len();
            w = w.join(v);
            if w.seq1.end >= next.seq1.end {
                // The word extends beyond the next equal mapping.
                *taken += 1;
            } else {
                break;
            }
        }
        if ((equal_chars1 + equal_chars2) as f64) < (w.seq1.len() + w.seq2.len()) as f64 * 2.0 / 3.0
        {
            additional.push(w);
        }
        last_point = w.end_exclusives();
    };

    while let Some(next) = equal_mappings.get(taken).copied() {
        taken += 1;
        if next.seq1.is_empty() {
            continue;
        }
        scan_word(next.starts(), next, &mut taken);
        // The equal parts are not empty, so -1 gives us a character that is equal in both
        // parts.
        scan_word(next.end_exclusives().delta(-1), next, &mut taken);
    }

    merge_sequence_diffs(&sequence_diffs, &additional)
}

/// `mergeSequenceDiffs`: two sorted lists of diffs as one, overlapping and touching ones
/// joined.
fn merge_sequence_diffs(
    sequence_diffs1: &[SequenceDiff],
    sequence_diffs2: &[SequenceDiff],
) -> Vec<SequenceDiff> {
    let mut result: Vec<SequenceDiff> = Vec::new();
    let (mut index1, mut index2) = (0, 0);
    loop {
        let next = match (sequence_diffs1.get(index1), sequence_diffs2.get(index2)) {
            (Some(sd1), sd2) if sd2.is_none_or(|sd2| sd1.seq1.start < sd2.seq1.start) => {
                index1 += 1;
                *sd1
            }
            (_, Some(sd2)) => {
                index2 += 1;
                *sd2
            }
            _ => break,
        };
        match result.last_mut() {
            Some(last) if last.seq1.end >= next.seq1.start => *last = last.join(next),
            _ => result.push(next),
        }
    }
    result
}

/// `removeVeryShortMatchingLinesBetweenDiffs`: line changes with next to nothing unchanged
/// between them (4 characters that are not whitespace, a lone brace for example) become one
/// when either is more than a few lines.
pub(super) fn remove_very_short_matching_lines_between_diffs(
    sequence1: &LineSequence,
    sequence_diffs: Vec<SequenceDiff>,
) -> Vec<SequenceDiff> {
    let mut diffs = sequence_diffs;
    if diffs.is_empty() {
        return diffs;
    }
    let mut counter = 0;
    loop {
        let mut should_repeat = false;
        let mut result = vec![diffs[0]];
        for cur in &diffs[1..] {
            let cur = *cur;
            let last = result.len() - 1;
            let last_result = result[last];
            // `shouldJoinDiffs`.
            let unchanged_range = OffsetRange::new(last_result.seq1.end, cur.seq1.start);
            let should_join = sequence1.non_whitespace_len(unchanged_range, 5) <= 4
                && (last_result.seq1.len() + last_result.seq2.len() > 5
                    || cur.seq1.len() + cur.seq2.len() > 5);
            if should_join {
                should_repeat = true;
                result[last] = last_result.join(cur);
            } else {
                result.push(cur);
            }
        }
        diffs = result;
        let again = counter < 10 && should_repeat;
        counter += 1;
        if !again {
            break;
        }
    }
    diffs
}

/// `removeVeryShortMatchingTextBetweenLongDiffs`: two character changes become one when
/// what is unchanged between them is short and on one line and the changes themselves are
/// long; and a long change that leaves only a scrap of its line unchanged before or after
/// it takes the scrap along.
pub(super) fn remove_very_short_matching_text_between_long_diffs(
    sequence1: &LinesSliceCharSequence,
    sequence2: &LinesSliceCharSequence,
    sequence_diffs: Vec<SequenceDiff>,
) -> Vec<SequenceDiff> {
    let mut diffs = sequence_diffs;
    if diffs.is_empty() {
        return diffs;
    }
    let mut counter = 0;
    loop {
        let mut should_repeat = false;
        let mut result = vec![diffs[0]];
        for cur in &diffs[1..] {
            let cur = *cur;
            let last = result.len() - 1;
            let last_result = result[last];
            if should_join_long_diffs(sequence1, sequence2, last_result, cur) {
                should_repeat = true;
                result[last] = last_result.join(cur);
            } else {
                result.push(cur);
            }
        }
        diffs = result;
        let again = counter < 10 && should_repeat;
        counter += 1;
        if !again {
            break;
        }
    }

    let mut new_diffs: Vec<SequenceDiff> = Vec::with_capacity(diffs.len());
    // Remove short suffixes/prefixes.
    for (index, cur) in diffs.iter().copied().enumerate() {
        let prev = index.checked_sub(1).map(|index| diffs[index]);
        let next = diffs.get(index + 1).copied();
        let mut new_diff = cur;
        // `shouldMarkAsChanged`.
        let should_mark_as_changed = |text: &[u16]| {
            !text.is_empty() && trim(text).len() <= 3 && cur.seq1.len() + cur.seq2.len() > 100
        };
        let full_range1 = sequence1.extend_to_full_lines(cur.seq1);
        let prefix = sequence1.text(OffsetRange::new(full_range1.start, cur.seq1.start));
        if should_mark_as_changed(prefix) {
            new_diff = new_diff.delta_start(-(prefix.len() as isize));
        }
        let suffix = sequence1.text(OffsetRange::new(cur.seq1.end, full_range1.end));
        if should_mark_as_changed(suffix) {
            new_diff = new_diff.delta_end(suffix.len() as isize);
        }
        // Not into the neighbours.
        let available_space = SequenceDiff::from_offset_pairs(
            prev.map_or(OffsetPair::ZERO, SequenceDiff::end_exclusives),
            next.map_or(OffsetPair::MAX, SequenceDiff::starts),
        );
        let result = new_diff.intersect(available_space).unwrap_or(cur);
        match new_diffs.last_mut() {
            Some(last) if result.starts() == last.end_exclusives() => *last = last.join(result),
            _ => new_diffs.push(result),
        }
    }
    new_diffs
}

/// `shouldJoinDiffs` of `removeVeryShortMatchingTextBetweenLongDiffs`.
fn should_join_long_diffs(
    sequence1: &LinesSliceCharSequence,
    sequence2: &LinesSliceCharSequence,
    before: SequenceDiff,
    after: SequenceDiff,
) -> bool {
    let unchanged_range = OffsetRange::new(before.seq1.end, after.seq1.start);
    let unchanged_line_count = sequence1.count_lines_in(unchanged_range);
    if unchanged_line_count > 5 || unchanged_range.len() > 500 {
        return false;
    }
    if sequence1.trimmed_is_longer_or_broken(unchanged_range, 20) {
        return false;
    }
    // A change weighs its characters and 40 for each line break, up to 130; the two texts'
    // weights of each change are added in a way that lets the larger one count more.
    const MAX: f64 = 2.0 * 40.0 + 50.0;
    let weight = |sequence: &LinesSliceCharSequence, range: OffsetRange| {
        pow_1_5(((sequence.count_lines_in(range) * 40 + range.len()) as f64).min(MAX))
    };
    let both =
        |diff: SequenceDiff| pow_1_5(weight(sequence1, diff.seq1) + weight(sequence2, diff.seq2));
    both(before) + both(after) > pow_1_5(pow_1_5(MAX)) * 1.3
}
