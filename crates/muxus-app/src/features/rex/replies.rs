//! Which of a terminal's own answers a kept tab holds back (port of
//! `client/src/terminal/rex-replies.ts`).
//!
//! A Rex server holds the terminal the program really talks to, and answers what the program
//! asks: which terminal it is, where the cursor stands, which colors and modes are set. The
//! questions still pass through the output this window draws, and the terminal here would
//! answer each a second time, as input the program never expected. So in a kept tab the
//! questions go unanswered; what the user types and clicks is sent as ever.
//!
//! The terminal view takes this as one switch ([`mutes_replies`] for
//! `TerminalView::set_replies_muted`); the questions themselves are told apart here, sequence
//! by sequence, as the client's parser hooks do.

use muxus_core::js::js_trim_start;
use muxus_core::protocol::SessionProfile;

use super::tabs::kept_target;

/// Whether the terminal of a tab with this profile leaves what programs ask of it
/// unanswered: a server keeps its terminal, and has answered already.
pub fn mutes_replies(profile: Option<&SessionProfile>) -> bool {
    kept_target(profile).is_some()
}

/// Whether input the terminal hands over is its answer to a picture a program sent (the kitty
/// graphics protocol answers every picture, not only a question), which no key or paste
/// produces. The server has answered already.
pub fn is_graphics_reply(data: &str) -> bool {
    let mut rest = data;
    if rest.is_empty() {
        return false;
    }
    while !rest.is_empty() {
        let Some(body) = rest.strip_prefix("\x1b_G") else {
            return false;
        };
        let Some(end) = body.find('\x1b') else {
            return false;
        };
        let Some(after) = body[end..].strip_prefix("\x1b\\") else {
            return false;
        };
        rest = after;
    }
    true
}

/// Window reports (`CSI Ps t`) that answer with the window's or the screen's size, state or
/// title.
const WINDOW_REPORTS: [u32; 9] = [11, 13, 14, 15, 16, 18, 19, 20, 21];

/// What tells one control sequence from another with the same final character: the marker
/// before its parameters and the characters after them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SequenceMarks<'a> {
    pub prefix: Option<char>,
    pub intermediates: &'a str,
}

impl<'a> SequenceMarks<'a> {
    pub const NONE: SequenceMarks<'static> = SequenceMarks {
        prefix: None,
        intermediates: "",
    };

    pub fn prefix(prefix: char) -> Self {
        Self {
            prefix: Some(prefix),
            intermediates: "",
        }
    }

    pub fn intermediates(intermediates: &'a str) -> Self {
        Self {
            prefix: None,
            intermediates,
        }
    }
}

/// Whether a CSI sequence is a question the terminal would answer. `first` is its first
/// parameter where that is a plain number.
pub fn csi_asks(marks: SequenceMarks<'_>, last: char, first: Option<u32>) -> bool {
    match (marks.prefix, marks.intermediates, last) {
        // Device attributes: primary, secondary, tertiary.
        (None | Some('>' | '='), "", 'c') => true,
        // Status and cursor position reports.
        (None | Some('?'), "", 'n') => true,
        // Mode requests (DECRQM).
        (None | Some('?'), "$", 'p') => true,
        // The terminal's name and version.
        (Some('>'), "", 'q') => true,
        // The keyboard protocol's flags, and the graphics attributes.
        (Some('?'), "", 'u' | 'S') => true,
        // Window reports; the other window operations (title stack) pass.
        (None, "", 't') => first.is_some_and(|first| WINDOW_REPORTS.contains(&first)),
        _ => false,
    }
}

/// Whether a DCS sequence is a question the terminal would answer: settings (DECRQSS) and
/// terminfo capabilities (XTGETTCAP).
pub fn dcs_asks(marks: SequenceMarks<'_>, last: char) -> bool {
    marks.prefix.is_none() && matches!(marks.intermediates, "$" | "+") && last == 'q'
}

/// Whether an OSC sequence is a question the terminal would answer.
pub fn osc_asks(ident: u32, data: &str) -> bool {
    match ident {
        // Colors are asked with `?` in place of a color; setting one passes.
        4 | 10 | 11 | 12 => data.split(';').any(|field| field == "?"),
        // A program reading the clipboard asks the server's clipboard, not this window's.
        52 => data.rsplit(';').next() == Some("?"),
        // Which program states the terminal shows; the reports themselves pass.
        7501 => js_trim_start(data).starts_with('?'),
        _ => false,
    }
}
