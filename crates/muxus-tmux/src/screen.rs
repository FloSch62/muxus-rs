//! A pane's screen as escape sequences for a window that has not seen it (port of
//! `server/src/tmux/screen.ts`).
//!
//! tmux holds the screen; a control client only hears what a pane prints from the moment it
//! attaches. So the screen is read once, as text with its colors (`capture-pane`), and
//! written out here with what tmux tells of the terminal's state: where the cursor is, and
//! which modes a program set.

use muxus_core::js;

use crate::control::{TmuxError, tmux_command};

macro_rules! pane_state {
    ($($flag:ident),* $(,)?) => {
        const FLAGS: &[&str] = &[$(stringify!($flag)),*];

        /// What tmux says of a pane's terminal.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
        pub struct PaneState {
            $(pub $flag: i64,)*
        }

        impl PaneState {
            fn from_values(values: &[i64]) -> Self {
                let mut values = values.iter().copied();
                Self {
                    $($flag: values.next().unwrap_or(0),)*
                }
            }
        }
    };
}

pane_state!(
    pane_width,
    pane_height,
    cursor_x,
    cursor_y,
    alternate_on,
    alternate_saved_x,
    alternate_saved_y,
    history_size,
    cursor_flag,
    insert_flag,
    keypad_cursor_flag,
    keypad_flag,
    wrap_flag,
    origin_flag,
    mouse_standard_flag,
    mouse_button_flag,
    mouse_all_flag,
    mouse_sgr_flag,
    mouse_utf8_flag,
    bracket_paste_flag,
    scroll_region_upper,
    scroll_region_lower,
);

/// What tmux is asked of a pane's terminal. A tmux that does not know a name leaves its
/// place empty.
fn state_format() -> String {
    FLAGS
        .iter()
        .map(|flag| format!("#{{{flag}}}"))
        .collect::<Vec<_>>()
        .join(",")
}

pub fn pane_state_command(pane: &str) -> Result<String, TmuxError> {
    tmux_command(&["display-message", "-p", "-t", pane, &state_format()])
}

pub fn parse_pane_state(lines: &[String]) -> Option<PaneState> {
    let first = lines.first().map_or("", String::as_str);
    let values: Vec<&str> = first.split(',').collect();
    if values.len() != FLAGS.len() {
        return None;
    }
    let numbers: Vec<i64> = values
        .iter()
        .map(|value| {
            let number = js::number_from_text(value);
            if number.is_finite() { number as i64 } else { 0 }
        })
        .collect();
    let mut state = PaneState::from_values(&numbers);
    let empty = |flag: &str| {
        FLAGS
            .iter()
            .position(|name| *name == flag)
            .is_some_and(|index| values[index].is_empty())
    };
    if empty("wrap_flag") {
        state.wrap_flag = 1;
    }
    if empty("cursor_flag") {
        state.cursor_flag = 1;
    }
    (state.pane_width > 0 && state.pane_height > 0).then_some(state)
}

/// The commands that read a pane's screen, to run as one line so that nothing is printed in
/// between. When a full-screen program has the screen (`alternate_on`), the shell's screen
/// beneath it is read too. Wrapped lines are joined, so the window wraps them itself and
/// knows them for one line.
pub fn capture_commands(pane: &str, state: &PaneState) -> Result<Vec<String>, TmuxError> {
    let capture = |flags: &[&str]| {
        let mut words = vec!["capture-pane", "-p", "-e"];
        words.extend_from_slice(flags);
        words.extend_from_slice(&["-t", pane]);
        tmux_command(&words)
    };
    // What arrived of an escape sequence that is not complete yet: the window needs its start.
    let pending = tmux_command(&["capture-pane", "-p", "-P", "-C", "-t", pane])?;
    if state.alternate_on == 0 {
        return Ok(vec![capture(&["-J", "-S", "-"])?, pending]);
    }
    Ok(vec![
        // The scrollback of the shell's screen. With none, tmux would answer with a line of
        // the screen.
        if state.history_size > 0 {
            capture(&["-J", "-S", "-", "-E", "-1"])?
        } else {
            tmux_command(&["display-message", "-p", ""])?
        },
        // The shell's screen, which the program covers.
        capture(&["-J", "-a", "-q"])?,
        // The program's screen, cell for cell: its background reaches the right edge.
        capture(&["-N"])?,
        pending,
    ])
}

const ESC: &str = "\x1b";
const CSI: &str = "\x1b[";
/// A full reset, then the line-drawing set where programs under tmux expect it: in G1.
const RESET: &str = "\x1bc\x1b(B\x1b)0";
/// No colors, and letters from the ordinary set again.
const PLAIN: &str = "\x1b[0m\x0f";

const BACKSLASH: u8 = 0x5c;

/// `capture-pane -C` writes what is not printable as `\ooo`.
fn unescape_captured(lines: &[String]) -> Vec<u8> {
    let joined = lines.join("\n");
    let text = joined.as_bytes();
    let mut out = Vec::with_capacity(text.len());
    let mut index = 0;
    while index < text.len() {
        let digits = text.get(index + 1..index + 4);
        let octal =
            digits.filter(|digits| digits.iter().all(|digit| (b'0'..=b'7').contains(digit)));
        match octal {
            Some(digits) if text[index] == BACKSLASH => {
                let value = digits
                    .iter()
                    .fold(0u16, |value, digit| (value << 3) | u16::from(digit - b'0'));
                out.push((value & 0xff) as u8);
                index += 4;
            }
            _ if text[index] == BACKSLASH && text.get(index + 1) == Some(&BACKSLASH) => {
                out.push(BACKSLASH);
                index += 2;
            }
            _ => {
                out.push(text[index]);
                index += 1;
            }
        }
    }
    out
}

fn modes(state: &PaneState) -> String {
    let rows = state.pane_height;
    let top = state.scroll_region_upper;
    let bottom = if state.scroll_region_lower > 0 {
        state.scroll_region_lower
    } else {
        rows - 1
    };
    let mut out = String::new();
    if top > 0 || bottom < rows - 1 {
        out += &format!("{CSI}{};{}r", top + 1, bottom + 1);
    }
    if state.wrap_flag == 0 {
        out += &format!("{CSI}?7l");
    }
    if state.insert_flag != 0 {
        out += &format!("{CSI}4h");
    }
    if state.keypad_cursor_flag != 0 {
        out += &format!("{CSI}?1h");
    }
    if state.keypad_flag != 0 {
        out += &format!("{ESC}=");
    }
    if state.mouse_standard_flag != 0 {
        out += &format!("{CSI}?1000h");
    }
    if state.mouse_button_flag != 0 {
        out += &format!("{CSI}?1002h");
    }
    if state.mouse_all_flag != 0 {
        out += &format!("{CSI}?1003h");
    }
    if state.mouse_utf8_flag != 0 {
        out += &format!("{CSI}?1005h");
    }
    if state.mouse_sgr_flag != 0 {
        out += &format!("{CSI}?1006h");
    }
    if state.bracket_paste_flag != 0 {
        out += &format!("{CSI}?2004h");
    }
    let column = state.pane_width.min(state.cursor_x + 1);
    if state.origin_flag != 0 {
        // With origin mode the cursor is counted from the top of the scrolling region.
        out += &format!(
            "{CSI}?6h{CSI}{};{column}H",
            (state.cursor_y - top + 1).max(1)
        );
    } else {
        out += &format!("{CSI}{};{column}H", rows.min(state.cursor_y + 1));
    }
    if state.cursor_flag == 0 {
        out += &format!("{CSI}?25l");
    }
    out
}

/// Everything a window needs to show a pane as it is: a reset, the scrollback and the
/// screen, the modes and the cursor. `captured` are the answers to [`capture_commands`], in
/// their order. `held` is given what tmux holds of a sequence that is not complete yet, and
/// returns what of it to show.
pub fn draw_pane(
    state: &PaneState,
    captured: &[Vec<String>],
    held: impl FnOnce(Vec<u8>) -> Vec<u8>,
) -> Vec<u8> {
    let lines = |block: Option<&Vec<String>>| block.map_or_else(String::new, |b| b.join("\r\n"));
    let (screen, pending) = if state.alternate_on == 0 {
        (
            format!("{}{PLAIN}", lines(captured.first())),
            captured.get(1),
        )
    } else {
        let history = if state.history_size > 0 {
            format!("{}\r\n", lines(captured.first()))
        } else {
            String::new()
        };
        let saved = format!(
            "{CSI}{};{}H",
            state.alternate_saved_y + 1,
            state.alternate_saved_x + 1
        );
        // The shell's screen first, then the program's over it, as it happened.
        let screen = format!(
            "{history}{}{PLAIN}{saved}{CSI}?1049h{CSI}H{}{PLAIN}",
            lines(captured.get(1)),
            lines(captured.get(2))
        );
        (screen, captured.get(3))
    };
    let tail = held(match pending {
        Some(pending) if pending.iter().any(|line| !line.is_empty()) => unescape_captured(pending),
        _ => Vec::new(),
    });
    let mut out = format!("{RESET}{screen}{}", modes(state)).into_bytes();
    out.extend_from_slice(&tail);
    out
}
