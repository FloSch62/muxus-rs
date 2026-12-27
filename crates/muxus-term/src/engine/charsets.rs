//! The character sets a program can put its text through, as xterm.js has them: DEC special
//! graphics and the national sets of the VT220, each of which stands in for a few ASCII
//! characters, and the four places (G0 to G3) a set is designated to, one of which is shifted
//! in.
//!
//! The engine knows two of the sets and no shift past G1, keeps the sets with the cursor where
//! xterm.js keeps a list that grows, and makes a blank of `_` in the special set, which
//! xterm.js leaves alone. So the sets are kept here, the engine's own stay ASCII, and it prints
//! what it is given. The tables are those of xterm.js's `common/data/Charsets.ts`.

/// One of the sets xterm.js knows, by the final byte that names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Set {
    /// ASCII (`B`), which changes nothing.
    #[default]
    Us,
    /// DEC special graphics and line drawing (`0`).
    Special,
    Dutch,
    British,
    Finnish,
    French,
    FrenchCanadian,
    German,
    Italian,
    NorwegianDanish,
    Spanish,
    Swedish,
    Swiss,
}

impl Set {
    /// The set a final byte names (`ESC ( <byte>`), for the bytes that name one to xterm.js.
    pub fn named(byte: u8) -> Option<Self> {
        Some(match byte {
            b'B' => Self::Us,
            b'0' => Self::Special,
            b'4' => Self::Dutch,
            b'A' => Self::British,
            b'C' | b'5' => Self::Finnish,
            b'R' => Self::French,
            b'Q' => Self::FrenchCanadian,
            b'K' => Self::German,
            b'Y' => Self::Italian,
            b'E' | b'6' => Self::NorwegianDanish,
            b'Z' => Self::Spanish,
            b'H' | b'7' => Self::Swedish,
            b'=' => Self::Swiss,
            _ => return None,
        })
    }

    fn table(self) -> &'static [(u8, char)] {
        match self {
            Self::Us => &[],
            Self::Special => SPECIAL,
            Self::Dutch => DUTCH,
            Self::British => BRITISH,
            Self::Finnish => FINNISH,
            Self::French => FRENCH,
            Self::FrenchCanadian => FRENCH_CANADIAN,
            Self::German => GERMAN,
            Self::Italian => ITALIAN,
            Self::NorwegianDanish => NORWEGIAN_DANISH,
            Self::Spanish => SPANISH,
            Self::Swedish => SWEDISH,
            Self::Swiss => SWISS,
        }
    }

    /// What this set makes of a character: only of the ASCII ones, and of those only the few
    /// it stands in for.
    pub fn map(self, c: char) -> char {
        if c >= '\x7f' {
            return c;
        }
        let byte = c as u8;
        self.table()
            .iter()
            .find(|(from, _)| *from == byte)
            .map_or(c, |(_, to)| *to)
    }
}

/// xterm.js's `CharsetService`: the sets in G0 to G3 and which of them text goes through. A
/// copy of it is what DECSC saves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Sets {
    sets: [Set; 4],
    /// How many of the four places were ever given a set, counted up to the last of them:
    /// xterm.js keeps the sets in a list that grows, and DECRC brings back as many as the
    /// list had when DECSC saved it, leaving the others as they are.
    length: u8,
    level: u8,
}

impl Sets {
    pub fn designate(&mut self, slot: usize, set: Set) {
        self.sets[slot] = set;
        self.length = self.length.max(slot as u8 + 1);
    }

    pub fn shift(&mut self, level: usize) {
        self.level = level as u8;
    }

    /// The set text goes through, unless it is ASCII.
    pub fn active(&self) -> Option<Set> {
        Some(self.sets[usize::from(self.level)]).filter(|set| *set != Set::Us)
    }

    /// DECRC: the sets that were saved, and the shift.
    pub fn restore(&mut self, saved: &Self) {
        let kept = usize::from(saved.length);
        for (slot, set) in saved.sets.iter().enumerate().take(kept) {
            self.designate(slot, *set);
        }
        self.level = saved.level;
    }

    /// Whether SO and SI change nothing about how text is printed: G0 and G1 are ASCII.
    pub fn plain(&self) -> bool {
        self.sets[0] == Set::Us && self.sets[1] == Set::Us
    }
}

const SPECIAL: &[(u8, char)] = &[
    (b'`', '\u{25c6}'),
    (b'a', '\u{2592}'),
    (b'b', '\u{2409}'),
    (b'c', '\u{240c}'),
    (b'd', '\u{240d}'),
    (b'e', '\u{240a}'),
    (b'f', '\u{b0}'),
    (b'g', '\u{b1}'),
    (b'h', '\u{2424}'),
    (b'i', '\u{240b}'),
    (b'j', '\u{2518}'),
    (b'k', '\u{2510}'),
    (b'l', '\u{250c}'),
    (b'm', '\u{2514}'),
    (b'n', '\u{253c}'),
    (b'o', '\u{23ba}'),
    (b'p', '\u{23bb}'),
    (b'q', '\u{2500}'),
    (b'r', '\u{23bc}'),
    (b's', '\u{23bd}'),
    (b't', '\u{251c}'),
    (b'u', '\u{2524}'),
    (b'v', '\u{2534}'),
    (b'w', '\u{252c}'),
    (b'x', '\u{2502}'),
    (b'y', '\u{2264}'),
    (b'z', '\u{2265}'),
    (b'{', '\u{3c0}'),
    (b'|', '\u{2260}'),
    (b'}', '\u{a3}'),
    (b'~', '\u{b7}'),
];
const DUTCH: &[(u8, char)] = &[
    (b'#', '\u{a3}'),
    (b'@', '\u{be}'),
    (b'[', 'i'),
    (b'\\', '\u{bd}'),
    (b']', '|'),
    (b'{', '\u{a8}'),
    (b'|', 'f'),
    (b'}', '\u{bc}'),
    (b'~', '\u{b4}'),
];
const BRITISH: &[(u8, char)] = &[(b'#', '\u{a3}')];
const FINNISH: &[(u8, char)] = &[
    (b'[', '\u{c4}'),
    (b'\\', '\u{d6}'),
    (b']', '\u{c5}'),
    (b'^', '\u{dc}'),
    (b'`', '\u{e9}'),
    (b'{', '\u{e4}'),
    (b'|', '\u{f6}'),
    (b'}', '\u{e5}'),
    (b'~', '\u{fc}'),
];
const FRENCH: &[(u8, char)] = &[
    (b'#', '\u{a3}'),
    (b'@', '\u{e0}'),
    (b'[', '\u{b0}'),
    (b'\\', '\u{e7}'),
    (b']', '\u{a7}'),
    (b'{', '\u{e9}'),
    (b'|', '\u{f9}'),
    (b'}', '\u{e8}'),
    (b'~', '\u{a8}'),
];
const FRENCH_CANADIAN: &[(u8, char)] = &[
    (b'@', '\u{e0}'),
    (b'[', '\u{e2}'),
    (b'\\', '\u{e7}'),
    (b']', '\u{ea}'),
    (b'^', '\u{ee}'),
    (b'`', '\u{f4}'),
    (b'{', '\u{e9}'),
    (b'|', '\u{f9}'),
    (b'}', '\u{e8}'),
    (b'~', '\u{fb}'),
];
const GERMAN: &[(u8, char)] = &[
    (b'@', '\u{a7}'),
    (b'[', '\u{c4}'),
    (b'\\', '\u{d6}'),
    (b']', '\u{dc}'),
    (b'{', '\u{e4}'),
    (b'|', '\u{f6}'),
    (b'}', '\u{fc}'),
    (b'~', '\u{df}'),
];
const ITALIAN: &[(u8, char)] = &[
    (b'#', '\u{a3}'),
    (b'@', '\u{a7}'),
    (b'[', '\u{b0}'),
    (b'\\', '\u{e7}'),
    (b']', '\u{e9}'),
    (b'`', '\u{f9}'),
    (b'{', '\u{e0}'),
    (b'|', '\u{f2}'),
    (b'}', '\u{e8}'),
    (b'~', '\u{ec}'),
];
const NORWEGIAN_DANISH: &[(u8, char)] = &[
    (b'@', '\u{c4}'),
    (b'[', '\u{c6}'),
    (b'\\', '\u{d8}'),
    (b']', '\u{c5}'),
    (b'^', '\u{dc}'),
    (b'`', '\u{e4}'),
    (b'{', '\u{e6}'),
    (b'|', '\u{f8}'),
    (b'}', '\u{e5}'),
    (b'~', '\u{fc}'),
];
const SPANISH: &[(u8, char)] = &[
    (b'#', '\u{a3}'),
    (b'@', '\u{a7}'),
    (b'[', '\u{a1}'),
    (b'\\', '\u{d1}'),
    (b']', '\u{bf}'),
    (b'{', '\u{b0}'),
    (b'|', '\u{f1}'),
    (b'}', '\u{e7}'),
];
const SWEDISH: &[(u8, char)] = &[
    (b'@', '\u{c9}'),
    (b'[', '\u{c4}'),
    (b'\\', '\u{d6}'),
    (b']', '\u{c5}'),
    (b'^', '\u{dc}'),
    (b'`', '\u{e9}'),
    (b'{', '\u{e4}'),
    (b'|', '\u{f6}'),
    (b'}', '\u{e5}'),
    (b'~', '\u{fc}'),
];
const SWISS: &[(u8, char)] = &[
    (b'#', '\u{f9}'),
    (b'@', '\u{e0}'),
    (b'[', '\u{e9}'),
    (b'\\', '\u{e7}'),
    (b']', '\u{ea}'),
    (b'^', '\u{ee}'),
    (b'_', '\u{e8}'),
    (b'`', '\u{f4}'),
    (b'{', '\u{e4}'),
    (b'|', '\u{f6}'),
    (b'}', '\u{fc}'),
    (b'~', '\u{fb}'),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_set_stands_in_for_a_few_ascii_characters_and_leaves_the_rest() {
        assert_eq!(Set::Special.map('q'), '\u{2500}');
        // xterm.js has no blank for the underscore, where the engine's own table has one.
        assert_eq!(Set::Special.map('_'), '_');
        assert_eq!(Set::British.map('#'), '\u{a3}');
        assert_eq!(Set::British.map('a'), 'a');
        // The Dutch set names two letters for the bracket, and xterm.js prints the first.
        assert_eq!(Set::Dutch.map('['), 'i');
        assert_eq!(Set::German.map('\u{e9}'), '\u{e9}');
        assert_eq!(Set::Us.map('#'), '#');
    }

    #[test]
    fn the_final_bytes_name_the_sets_xterm_js_knows() {
        assert_eq!(Set::named(b'0'), Some(Set::Special));
        assert_eq!(Set::named(b'B'), Some(Set::Us));
        assert_eq!(Set::named(b'5'), Set::named(b'C'));
        assert_eq!(Set::named(b'6'), Set::named(b'E'));
        assert_eq!(Set::named(b'7'), Set::named(b'H'));
        assert_eq!(Set::named(b'='), Some(Set::Swiss));
        assert_eq!(Set::named(b'1'), None);
    }

    #[test]
    fn a_restore_brings_back_as_many_sets_as_were_ever_given_when_they_were_saved() {
        let mut sets = Sets::default();
        sets.designate(1, Set::Special);
        let saved = sets;
        sets.designate(0, Set::British);
        sets.designate(1, Set::Us);
        sets.designate(3, Set::German);
        sets.shift(3);
        assert_eq!(sets.active(), Some(Set::German));
        sets.restore(&saved);
        // G0 and G1 come back, G3 was not in the list yet and stays.
        assert_eq!(sets.active(), None);
        sets.shift(1);
        assert_eq!(sets.active(), Some(Set::Special));
        sets.shift(3);
        assert_eq!(sets.active(), Some(Set::German));
        assert!(!sets.plain());
        assert!(Sets::default().plain());
    }
}
