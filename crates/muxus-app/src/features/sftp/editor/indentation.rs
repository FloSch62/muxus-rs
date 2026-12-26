//! What a file is indented with, guessed from its text as Monaco does when a model is made
//! (`detectIndentation`, `vs/editor/common/model/indentationGuesser.ts`): the status bar
//! names it, Tab writes it, and formatting keeps it.

/// Monaco looks at most at the first lines of a file.
const MAX_LINES: usize = 10_000;
/// Even sizes are preferred; none above eight is guessed.
const ALLOWED_TAB_SIZE_GUESSES: [usize; 7] = [2, 4, 6, 8, 3, 5, 7];
const MAX_ALLOWED_TAB_SIZE_GUESS: usize = 8;

const SPACE: u16 = b' ' as u16;
const COMMA: u16 = b',' as u16;

/// How far two lines' indentations are apart in spaces, and whether the second only lines up
/// with the first (`const a = 1,` over `      b = 2;`).
fn spaces_diff(a: &[u16], a_length: usize, b: &[u16], b_length: usize) -> (usize, bool) {
    let mut i = 0;
    while i < a_length && i < b_length && a[i] == b[i] {
        i += 1;
    }
    let count = |line: &[u16], length: usize| {
        let spaces = line[i..length].iter().filter(|&&c| c == SPACE).count();
        (spaces, length - i - spaces)
    };
    let (a_spaces, a_tabs) = count(a, a_length);
    let (b_spaces, b_tabs) = count(b, b_length);
    if (a_spaces > 0 && a_tabs > 0) || (b_spaces > 0 && b_tabs > 0) {
        return (0, false);
    }
    let tabs_diff = a_tabs.abs_diff(b_tabs);
    let spaces_diff = a_spaces.abs_diff(b_spaces);
    if tabs_diff == 0 {
        // People line their code up, which is no hint of what they indent with.
        let aligned = spaces_diff > 0
            && b_spaces >= 1
            && b_spaces - 1 < a.len()
            && b_spaces < b.len()
            && b[b_spaces] != SPACE
            && a[b_spaces - 1] == SPACE
            && a.last() == Some(&COMMA);
        return (spaces_diff, aligned);
    }
    if spaces_diff % tabs_diff == 0 {
        return (spaces_diff / tabs_diff, false);
    }
    (0, false)
}

/// Whether the text is indented with spaces, and by how many columns: the given ones where
/// the text does not say.
pub fn guess_indentation(
    text: &str,
    default_tab_size: usize,
    default_insert_spaces: bool,
) -> (bool, usize) {
    let mut lines_with_tabs = 0usize;
    let mut lines_with_spaces = 0usize;
    // The last line that held more than white space, and where its text starts.
    let mut previous: Vec<u16> = Vec::new();
    let mut previous_indentation = 0usize;
    let mut spaces_diff_count = [0usize; MAX_ALLOWED_TAB_SIZE_GUESS + 1];
    let mut current: Vec<u16> = Vec::new();
    for line in text.split('\n').take(MAX_LINES) {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let (mut spaces, mut tabs) = (0usize, 0usize);
        let mut indentation = None;
        for (index, byte) in line.bytes().enumerate() {
            match byte {
                b'\t' => tabs += 1,
                b' ' => spaces += 1,
                _ => {
                    indentation = Some(index);
                    break;
                }
            }
        }
        // Empty lines and lines of white space say nothing.
        let Some(indentation) = indentation else {
            continue;
        };
        if tabs > 0 {
            lines_with_tabs += 1;
        } else if spaces > 1 {
            lines_with_spaces += 1;
        }
        current.clear();
        current.extend(line.encode_utf16());
        let (diff, aligned) = spaces_diff(&previous, previous_indentation, &current, indentation);
        if aligned && !(default_insert_spaces && default_tab_size == diff) {
            continue;
        }
        if diff <= MAX_ALLOWED_TAB_SIZE_GUESS {
            spaces_diff_count[diff] += 1;
        }
        std::mem::swap(&mut previous, &mut current);
        previous_indentation = indentation;
    }

    let mut insert_spaces = default_insert_spaces;
    if lines_with_tabs != lines_with_spaces {
        insert_spaces = lines_with_tabs < lines_with_spaces;
    }
    let mut tab_size = default_tab_size;
    // The size is guessed only where spaces are written.
    if insert_spaces {
        let mut score = 0;
        for possible in ALLOWED_TAB_SIZE_GUESSES {
            if spaces_diff_count[possible] > score {
                score = spaces_diff_count[possible];
                tab_size = possible;
            }
        }
        // Two wins over four with two thirds of its lines: deeper nesting of a file
        // indented by two steps by four now and then.
        if tab_size == 4
            && spaces_diff_count[4] > 0
            && spaces_diff_count[2] > 0
            && spaces_diff_count[2] * 3 >= spaces_diff_count[4] * 2
        {
            tab_size = 2;
        }
    }
    (insert_spaces, tab_size)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guess(lines: &[&str]) -> (bool, usize) {
        guess_indentation(&lines.join("\n"), 2, true)
    }

    #[test]
    fn a_text_that_says_nothing_keeps_what_is_given() {
        assert_eq!(guess(&[]), (true, 2));
        assert_eq!(guess(&["x", "y", "", "   "]), (true, 2));
        assert_eq!(guess_indentation("x\ny\n", 4, false), (false, 4));
    }

    #[test]
    fn spaces_are_counted_by_the_step_between_lines() {
        assert_eq!(guess(&["a {", "  b {", "    c", "  }", "}"]), (true, 2));
        assert_eq!(
            guess(&["a {", "    b {", "        c", "    }", "}"]),
            (true, 4)
        );
        assert_eq!(guess(&["a", "   b", "      c", "   d"]), (true, 3));
        assert_eq!(
            guess(&["a", "        b", "                c", "        d"]),
            (true, 8)
        );
        // Line endings of Windows are no part of a line.
        assert_eq!(
            guess_indentation("a {\r\n    b {\r\n        c\r\n    }\r\n}\r\n", 2, true),
            (true, 4)
        );
    }

    #[test]
    fn tabs_win_where_more_lines_start_with_them() {
        assert_eq!(guess(&["a {", "\tb {", "\t\tc", "\t}", "}"]), (false, 2));
        // As many lines of each: what is given stays.
        assert_eq!(guess(&["a", "\tb", "  c"]), (true, 2));
        assert_eq!(guess_indentation("a\n\tb\n  c", 4, false), (false, 4));
    }

    #[test]
    fn two_wins_over_four_with_two_thirds_of_its_steps() {
        // Steps of two: 2; steps of four: 3.
        assert_eq!(
            guess(&["a:", "  b:", "      c:", "  d:", "      e:", "    f"]),
            (true, 2)
        );
        // Steps of two: 1; steps of four: 3.
        assert_eq!(
            guess(&["a:", "    b:", "        c:", "    d:", "      e"]),
            (true, 4)
        );
    }

    #[test]
    fn code_lined_up_under_a_comma_is_no_indentation() {
        // The second line only lines up with the first: skipped, so the step of four counts.
        assert_eq!(
            guess(&["const a = 1,", "      b = 2;", "if (a) {", "    c();", "}"]),
            (true, 4)
        );
    }

    #[test]
    fn a_saved_router_config_is_indented_by_four() {
        let config = "configure {\n    card 1 {\n        card-type iom-1\n    }\n    port 1/1/c1 {\n        admin-state enable\n    }\n}\n";
        assert_eq!(guess_indentation(config, 2, true), (true, 4));
    }
}
