//! Takes the window names out of what a pane prints (port of
//! `server/src/tmux/window-name.ts`).

use std::borrow::Cow;

const ESC: u8 = 0x1b;
const NAME: u8 = 0x6b;
const BACKSLASH: u8 = 0x5c;
const CANCEL: u8 = 0x18;
const SUBSTITUTE: u8 = 0x1a;

/// A name longer than this is no name: whatever started it is let go of.
const MAX_NAME_BYTES: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum State {
    #[default]
    Text,
    Escape,
    Name,
    NameEscape,
}

/// `ESC k name ESC \` is how a program names its window under screen, and tmux takes it
/// for the same. Shells do it before every command where `TERM` says screen or tmux, as
/// oh-my-zsh does. tmux reads the name and passes the bytes on as they are; a terminal that
/// is not tmux knows no such sequence and prints the name, so every command's output would
/// begin with its own name.
///
/// A pane's output arrives in pieces that may end anywhere, so what is not decided yet is
/// kept for the next piece: a lone ESC at the end of one may be the start of a name.
#[derive(Debug, Default)]
pub struct WindowNameFilter {
    state: State,
    length: usize,
}

impl WindowNameFilter {
    pub fn new() -> Self {
        Self::default()
    }

    /// The piece without the window names in it. The same bytes when there is nothing to
    /// take out.
    pub fn push<'a>(&mut self, data: &'a [u8]) -> Cow<'a, [u8]> {
        if self.state == State::Text && !data.contains(&ESC) {
            return Cow::Borrowed(data);
        }
        let mut out = Vec::with_capacity(data.len() + 1);
        for &byte in data {
            match self.state {
                State::Text => {
                    if byte == ESC {
                        self.state = State::Escape;
                    } else {
                        out.push(byte);
                    }
                }
                State::Escape => {
                    if byte == NAME {
                        self.state = State::Name;
                        self.length = 0;
                    } else {
                        // Any other sequence is the terminal's to read.
                        out.push(ESC);
                        if byte != ESC {
                            out.push(byte);
                            self.state = State::Text;
                        }
                    }
                }
                State::Name => {
                    if byte == ESC {
                        self.state = State::NameEscape;
                    } else if byte == CANCEL || byte == SUBSTITUTE {
                        self.state = State::Text;
                    } else {
                        self.length += 1;
                        if self.length > MAX_NAME_BYTES {
                            self.state = State::Text;
                        }
                    }
                }
                State::NameEscape => {
                    if byte == BACKSLASH {
                        self.state = State::Text;
                    } else if byte == NAME {
                        // Another name began before this one ended.
                        self.state = State::Name;
                        self.length = 0;
                    } else {
                        // Another sequence cut the name short, and is the terminal's to read.
                        out.push(ESC);
                        if byte == ESC {
                            self.state = State::Escape;
                        } else {
                            out.push(byte);
                            self.state = State::Text;
                        }
                    }
                }
            }
        }
        Cow::Owned(out)
    }

    /// Start over at what tmux holds of a sequence that is not complete yet, which is where
    /// a pane's screen was read: what the pane prints next carries on from there.
    pub fn resume<'a>(&mut self, pending: &'a [u8]) -> Cow<'a, [u8]> {
        self.state = State::Text;
        self.length = 0;
        self.push(pending)
    }
}

#[cfg(test)]
mod tests {
    //! Port of `tests/unit/server/tmux-window-name.test.ts`.

    use super::*;

    const ESC: &str = "\x1b";

    fn shown(filter: &mut WindowNameFilter, pieces: &[&str]) -> String {
        pieces
            .iter()
            .map(|piece| String::from_utf8_lossy(&filter.push(piece.as_bytes())).into_owned())
            .collect()
    }

    #[test]
    fn takes_out_the_name_a_shell_gives_its_window_before_a_command() {
        // What oh-my-zsh prints where TERM says tmux: the pane title, the window name, then
        // the output.
        let printed = format!("{ESC}]2;echo one{ESC}\\{ESC}kecho{ESC}\\one-2\r\n");
        assert_eq!(
            shown(&mut WindowNameFilter::new(), &[&printed]),
            format!("{ESC}]2;echo one{ESC}\\one-2\r\n")
        );
    }

    #[test]
    fn hands_on_a_piece_with_nothing_to_take_out_as_it_is() {
        let piece = b"plain text\r\n";
        let mut filter = WindowNameFilter::new();
        let pushed = filter.push(piece);
        assert!(matches!(pushed, Cow::Borrowed(same) if std::ptr::eq(same, piece.as_slice())));
    }

    #[test]
    fn leaves_every_other_sequence_to_the_terminal() {
        let printed =
            format!("{ESC}[31mred{ESC}[0m {ESC}(B {ESC}7{ESC}8 {ESC}]0;title\x07 {ESC}{ESC}[1m");
        assert_eq!(shown(&mut WindowNameFilter::new(), &[&printed]), printed);
    }

    #[test]
    fn follows_a_name_across_pieces_wherever_they_end() {
        let printed = format!("a{ESC}k..rojects/muxus{ESC}\\b{ESC}[1mc{ESC}kzsh{ESC}\\d");
        let whole = format!("ab{ESC}[1mcd");
        for cut in 1..printed.len() {
            assert_eq!(
                shown(
                    &mut WindowNameFilter::new(),
                    &[&printed[..cut], &printed[cut..]]
                ),
                whole,
                "cut at {cut}"
            );
        }
        let letters: Vec<String> = printed.chars().map(String::from).collect();
        let letters: Vec<&str> = letters.iter().map(String::as_str).collect();
        assert_eq!(shown(&mut WindowNameFilter::new(), &letters), whole);
    }

    #[test]
    fn keeps_a_lone_escape_until_it_knows_what_follows() {
        let mut filter = WindowNameFilter::new();
        assert_eq!(shown(&mut filter, &[&format!("x{ESC}")]), "x");
        assert_eq!(shown(&mut filter, &["[2J"]), format!("{ESC}[2J"));
    }

    #[test]
    fn lets_go_of_a_name_another_sequence_cuts_short_or_that_never_ends() {
        assert_eq!(
            shown(
                &mut WindowNameFilter::new(),
                &[&format!("{ESC}kna{ESC}[1mbold")]
            ),
            format!("{ESC}[1mbold")
        );
        assert_eq!(
            shown(
                &mut WindowNameFilter::new(),
                &[&format!("{ESC}kna\x18after")]
            ),
            "after"
        );
        let mut filter = WindowNameFilter::new();
        assert_eq!(
            shown(&mut filter, &[&format!("{ESC}k{}", "x".repeat(5000))]).len(),
            5000 - 4097
        );
        assert_eq!(shown(&mut filter, &["shown"]), "shown");
    }

    #[test]
    fn carries_on_from_what_tmux_held_of_an_unfinished_sequence_when_a_screen_was_read() {
        let mut filter = WindowNameFilter::new();
        shown(&mut filter, &[&format!("{ESC}kstale")]);
        // The screen was read while a name was half printed: its rest is no text.
        assert!(filter.resume(format!("{ESC}kec").as_bytes()).is_empty());
        assert_eq!(shown(&mut filter, &[&format!("ho{ESC}\\out")]), "out");
        // Nothing held: the pane starts with plain output.
        assert!(filter.resume(b"").is_empty());
        assert_eq!(shown(&mut filter, &["kept"]), "kept");
    }
}
