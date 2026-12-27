//! The width of a character as xterm.js counts it with the Unicode 11 tables that Muxus loads
//! (`@xterm/addon-unicode11`).
//!
//! The engine's own table follows a later Unicode version: emoji and scripts that were added
//! since are wide or combining there, and one cell each in xterm.js. [`DIFFERS`] lists every
//! character the two disagree on, and the hooks print those with xterm.js's width.
//! `hack/term-widths.mjs` writes xterm.js's whole table to `xterm_widths.txt`, which the test
//! here holds the engine's table and this list against.

use rio_vt::codepoint_width::codepoint_width;

/// First character, last character, and the width xterm.js gives them.
const DIFFERS: [(u32, u32, u8); 95] = [
    (0x0890, 0x0891, 1),
    (0x0897, 0x089F, 1),
    (0x08CA, 0x08D2, 1),
    (0x0B55, 0x0B55, 1),
    (0x0C3C, 0x0C3C, 1),
    (0x0D81, 0x0D81, 1),
    (0x0ECE, 0x0ECE, 1),
    (0x1734, 0x1734, 0),
    (0x180F, 0x180F, 1),
    (0x1ABF, 0x1ADD, 1),
    (0x1AE0, 0x1AEB, 1),
    (0x1DFA, 0x1DFA, 1),
    (0x2630, 0x2637, 1),
    (0x268A, 0x268F, 1),
    (0x2FFC, 0x2FFF, 1),
    (0x31BB, 0x31BF, 1),
    (0x31E4, 0x31E5, 1),
    (0x31EF, 0x31EF, 1),
    (0x4DC0, 0x4DFF, 1),
    (0xA82C, 0xA82C, 1),
    (0x10D69, 0x10D6D, 1),
    (0x10EAB, 0x10EAC, 1),
    (0x10EFA, 0x10EFF, 1),
    (0x10F82, 0x10F85, 1),
    (0x11070, 0x11070, 1),
    (0x11073, 0x11074, 1),
    (0x110C2, 0x110C2, 1),
    (0x111CF, 0x111CF, 1),
    (0x11241, 0x11241, 1),
    (0x113BB, 0x113C0, 1),
    (0x113CE, 0x113CE, 1),
    (0x113D0, 0x113D0, 1),
    (0x113D2, 0x113D2, 1),
    (0x113E1, 0x113E2, 1),
    (0x1171E, 0x1171E, 0),
    (0x1193B, 0x1193C, 1),
    (0x1193E, 0x1193E, 1),
    (0x11943, 0x11943, 1),
    (0x11B60, 0x11B60, 1),
    (0x11B62, 0x11B64, 1),
    (0x11B66, 0x11B66, 1),
    (0x11F00, 0x11F01, 1),
    (0x11F36, 0x11F3A, 1),
    (0x11F40, 0x11F40, 1),
    (0x11F42, 0x11F42, 1),
    (0x11F5A, 0x11F5A, 1),
    (0x13439, 0x13440, 1),
    (0x13447, 0x13455, 1),
    (0x1611E, 0x16129, 1),
    (0x1612D, 0x1612F, 1),
    (0x16FE4, 0x16FE4, 1),
    (0x16FF0, 0x16FF6, 1),
    (0x187F8, 0x187FF, 1),
    (0x18AF3, 0x18CD5, 1),
    (0x18CFF, 0x18D1E, 1),
    (0x18D80, 0x18DF2, 1),
    (0x1AFF0, 0x1AFF3, 1),
    (0x1AFF5, 0x1AFFB, 1),
    (0x1AFFD, 0x1AFFE, 1),
    (0x1B11F, 0x1B122, 1),
    (0x1B132, 0x1B132, 1),
    (0x1B155, 0x1B155, 1),
    (0x1CF00, 0x1CF2D, 1),
    (0x1CF30, 0x1CF46, 1),
    (0x1D300, 0x1D356, 1),
    (0x1D360, 0x1D376, 1),
    (0x1E08F, 0x1E08F, 1),
    (0x1E2AE, 0x1E2AE, 1),
    (0x1E4EC, 0x1E4EF, 1),
    (0x1E5EE, 0x1E5EF, 1),
    (0x1E6E3, 0x1E6E3, 1),
    (0x1E6E6, 0x1E6E6, 1),
    (0x1E6EE, 0x1E6EF, 1),
    (0x1E6F5, 0x1E6F5, 1),
    (0x1F6D6, 0x1F6D8, 1),
    (0x1F6DC, 0x1F6DF, 1),
    (0x1F6FB, 0x1F6FC, 1),
    (0x1F7F0, 0x1F7F0, 1),
    (0x1F90C, 0x1F90C, 1),
    (0x1F93B, 0x1F93B, 2),
    (0x1F946, 0x1F946, 2),
    (0x1F972, 0x1F972, 1),
    (0x1F977, 0x1F979, 1),
    (0x1F9A3, 0x1F9A4, 1),
    (0x1F9AB, 0x1F9AD, 1),
    (0x1F9CB, 0x1F9CC, 1),
    (0x1FA74, 0x1FA77, 1),
    (0x1FA7B, 0x1FA7C, 1),
    (0x1FA83, 0x1FA8A, 1),
    (0x1FA8E, 0x1FA8F, 1),
    (0x1FA96, 0x1FAC6, 1),
    (0x1FAC8, 0x1FAC8, 1),
    (0x1FACD, 0x1FADC, 1),
    (0x1FADF, 0x1FAEA, 1),
    (0x1FAEF, 0x1FAF8, 1),
];

/// No character below this one is in the list, and none below it is a variation selector.
pub(super) const FIRST: char = '\u{890}';

/// Blocks of 256 characters, 64 to a word.
const BLOCKS: usize = 0x11_0000 >> 8;

/// One bit for each block that has a character of the list in it, or the variation selectors
/// (U+FE00 to U+FE0F), which the hooks join themselves.
const UNUSUAL: [u64; BLOCKS / 64] = unusual_blocks();

const fn unusual_blocks() -> [u64; BLOCKS / 64] {
    let mut bits = [0u64; BLOCKS / 64];
    bits[0xFE / 64] |= 1 << (0xFE % 64);
    let mut index = 0;
    while index < DIFFERS.len() {
        let (first, last, _) = DIFFERS[index];
        let mut block = first >> 8;
        while block <= last >> 8 {
            bits[(block / 64) as usize] |= 1 << (block % 64);
            block += 1;
        }
        index += 1;
    }
    bits
}

/// Whether a character may need more than the engine does for it by itself: a width of its
/// own in xterm.js, or a variation selector to join.
#[inline]
pub(super) fn unusual(code: u32) -> bool {
    let block = (code >> 8) as usize;
    UNUSUAL
        .get(block / 64)
        .is_some_and(|bits| bits >> (block % 64) & 1 == 1)
}

/// The width the engine prints a character with, and the one xterm.js does.
#[inline]
pub(super) fn widths(c: char) -> (usize, usize) {
    let code = c as u32;
    let engine = codepoint_width(code).map_or(0, usize::from);
    if !unusual(code) {
        return (engine, engine);
    }
    (engine, listed(code).unwrap_or(engine))
}

fn listed(code: u32) -> Option<usize> {
    let index = DIFFERS.partition_point(|(_, last, _)| *last < code);
    DIFFERS
        .get(index)
        .filter(|(first, _, _)| *first <= code)
        .map(|(_, _, width)| usize::from(*width))
}

/// Whether a character takes no cell in xterm.js and joins the character before it.
pub(crate) fn zero_width(c: char) -> bool {
    c >= '\u{300}' && widths(c).1 == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_character_has_the_width_xterm_js_gives_it() {
        let mut checked = 0;
        for line in include_str!("xterm_widths.txt").lines() {
            let mut fields = line.split(' ');
            let mut field = |radix| {
                u32::from_str_radix(fields.next().expect("three fields"), radix).expect("a number")
            };
            let (first, last, width) = (field(16), field(16), field(10));
            // The C1 controls are no characters to print, and are acted on before this.
            for c in (first.max(0xA0)..=last).filter_map(char::from_u32) {
                assert_eq!(widths(c).1, width as usize, "U+{:04X}", c as u32);
                checked += 1;
            }
        }
        assert_eq!(checked, 0x11_0000 - 0xA0 - 0x800);
    }

    #[test]
    fn the_list_is_in_order_and_names_only_what_differs() {
        for pair in DIFFERS.windows(2) {
            assert!(pair[0].1 < pair[1].0, "{pair:?}");
        }
        for (first, last, width) in DIFFERS {
            for c in (first..=last).filter_map(char::from_u32) {
                assert_ne!(widths(c).0, usize::from(width), "U+{:04X}", c as u32);
            }
        }
    }

    #[test]
    fn combining_marks_and_selectors_have_no_width() {
        assert!(zero_width('\u{301}'));
        assert!(zero_width('\u{200d}'));
        assert!(zero_width('\u{fe0f}'));
        assert!(!zero_width('a'));
        assert!(!zero_width('\u{ad}'));
        // A combining mark of a later Unicode version is one cell in xterm.js.
        assert!(!zero_width('\u{1ac0}'));
    }
}
