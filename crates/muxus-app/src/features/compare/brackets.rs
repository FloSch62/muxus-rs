//! Monaco's `editor.action.jumpToBracket` (Ctrl+Shift+\\) over the brackets of a text: from
//! a bracket to the one it is paired with, else to the closing bracket of the pair around
//! the cursor, else to the next bracket (`BracketMatchingController._jumpToBracket`).

/// Every bracket of `text` with its byte offset, in the order of the text: what a text
/// without a syntax tree has for brackets.
pub fn plain_brackets(text: &str) -> Vec<(usize, char)> {
    text.char_indices()
        .filter(|(_, c)| matches!(c, '(' | ')' | '[' | ']' | '{' | '}'))
        .collect()
}

/// The pairs among `brackets` as Monaco pairs them, each as the offsets of its opening
/// and its closing bracket: a closing bracket closes the last one still open when that is
/// of its kind, and is paired with nothing otherwise.
pub fn pairs(brackets: &[(usize, char)]) -> Vec<(usize, usize)> {
    let mut open: Vec<(usize, char)> = Vec::new();
    let mut found = Vec::new();
    for &(offset, bracket) in brackets {
        let wanted = match bracket {
            ')' => '(',
            ']' => '[',
            '}' => '{',
            _ => {
                open.push((offset, bracket));
                continue;
            }
        };
        if open.last().is_some_and(|&(_, kind)| kind == wanted)
            && let Some((start, _)) = open.pop()
        {
            found.push((start, offset));
        }
    }
    found.sort_unstable();
    found
}

/// Where the cursor at `offset` goes. A bracket takes one byte, and the cursor is at it
/// when it stands before or after it; of two it stands between, the later one counts.
pub fn jump(brackets: &[(usize, char)], offset: usize) -> Option<usize> {
    let at = |bracket: usize| bracket == offset || bracket + 1 == offset;
    let pairs = pairs(brackets);
    // At a bracket of a pair: to the other one (`matchBracket`).
    let touched = pairs
        .iter()
        .filter(|&&(open, close)| at(open) || at(close))
        .max_by_key(|&&(open, close)| if at(open) { open } else { close });
    if let Some(&(open, close)) = touched {
        return Some(if at(close) { open } else { close });
    }
    // Inside a pair: to the bracket that closes the innermost one (`findEnclosingBrackets`).
    let around = pairs
        .iter()
        .filter(|&&(open, close)| open < offset && offset <= close)
        .max_by_key(|&&(open, _)| open);
    if let Some(&(_, close)) = around {
        return Some(close);
    }
    // Else to the next bracket there is (`findNextBracket`).
    brackets
        .iter()
        .map(|&(bracket, _)| bracket)
        .find(|&bracket| bracket >= offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jumps(text: &str, offset: usize) -> Option<usize> {
        jump(&plain_brackets(text), offset)
    }

    #[test]
    fn a_bracket_leads_to_the_one_it_is_paired_with() {
        let text = "fn a(b: [u8; 2]) { c(d) }";
        // Before and after the opening bracket: to the closing one.
        assert_eq!(jumps(text, 4), Some(15));
        assert_eq!(jumps(text, 5), Some(15));
        // At the closing one: back to the opening one.
        assert_eq!(jumps(text, 15), Some(4));
        assert_eq!(jumps(text, 16), Some(4));
        // Between two brackets the later one counts: "]" and ")" at 14 and 15.
        assert_eq!(jumps(text, 14), Some(8));
        assert_eq!(jumps("()", 1), Some(0));
    }

    #[test]
    fn inside_a_pair_the_cursor_goes_to_its_closing_bracket() {
        let text = "fn a(b: [u8; 2]) { c(d) }";
        assert_eq!(jumps(text, 11), Some(14));
        assert_eq!(jumps(text, 7), Some(15));
        assert_eq!(jumps(text, 19), Some(24));
    }

    #[test]
    fn outside_every_pair_the_next_bracket_is_the_place() {
        assert_eq!(jumps("ab (c) d", 0), Some(3));
        assert_eq!(jumps("ab (c) d", 7), None);
        // A bracket that closes nothing is paired with nothing, and is a place all the same.
        assert_eq!(jumps("a ] (b)", 0), Some(2));
        assert_eq!(pairs(&plain_brackets("a ] (b) [")), [(4, 6)]);
    }
}
