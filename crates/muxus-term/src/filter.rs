//! A streaming pre-parser in front of the emulator. It finds the few sequences Muxus handles itself
//! — OSC 4, 5, 7, 10, 11, 12, 52, 104, 105, 110, 111, 112, 133, 633 and 7501, the mouse modes,
//! erase-in-display, resets and the color stack (XTPUSHCOLORS, XTPOPCOLORS, XTREPORTCOLORS) — and
//! rewrites the two SGR colors the emulator cannot tell apart from the default colors (ANSI white
//! foreground and ANSI black background). Everything else passes through unchanged, split at the
//! points where a handled sequence sits so the terminal state is right when it is handled.
//!
//! Sequences may be split across reads; the filter keeps the partial sequence until it completes.

/// Truecolor stand-ins for SGR 37 and SGR 40 (and their 256-color spellings). The emulator stores
/// the default colors as ANSI white and black; these keep explicitly chosen white and black apart
/// so they follow the palette instead of the theme's default colors.
pub const ANSI_WHITE_FG_SENTINEL: (u8, u8, u8) = (1, 2, 7);
pub const ANSI_BLACK_BG_SENTINEL: (u8, u8, u8) = (1, 2, 0);
/// The emulator's default foreground: written cells carry it, blank cells carry ANSI white, which
/// is how blank cells and written spaces are told apart (xterm's "has content").
pub const DEFAULT_FG_SENTINEL: (u8, u8, u8) = (1, 2, 3);

/// One piece of filtered output, in stream order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Segment {
    /// Bytes for the emulator.
    Bytes(Vec<u8>),
    /// An OSC sequence Muxus handles: its number and payload (after `<number>;`).
    Osc { code: u32, data: String },
    /// `CSI 2 J`: clear the screen (scrolled into scrollback by the caller when it can).
    EraseDisplay,
    /// A full reset (`ESC c`) or soft reset (`CSI ! p`) was passed on; reinitialize the pen.
    Reset { hard: bool },
    /// DECSET (`set`) or DECRST of private modes, when one of them is a mode Muxus tracks
    /// ([`TRACKED_PRIVATE_MODES`]); also passed on to the emulator. Others only pass on.
    PrivateModes { modes: Vec<u16>, set: bool },
    /// DECSCUSR (`CSI Ps SP q`): the program picks a cursor shape; also passed on.
    CursorStyle(u16),
    /// XTWINOPS (`CSI Ps ; … t`): answered here, never passed on (window reports are off in
    /// xterm except the size queries).
    WindowOp(Vec<u16>),
    /// XTPUSHCOLORS (`CSI Pm # P`): its parameters, none for `CSI # P`. Handled here with the
    /// colors Muxus keeps, never passed on.
    PushColors(Vec<u16>),
    /// XTPOPCOLORS (`CSI Pm # Q`), as `PushColors`.
    PopColors(Vec<u16>),
    /// XTREPORTCOLORS (`CSI # R`), never passed on.
    ReportColors,
    /// DECSC (`ESC 7`) or SCOSC (`CSI s`) was passed on: the cursor is saved.
    #[cfg(feature = "engine-rio")]
    CursorSaved,
    /// DECRC (`ESC 8`) or SCORC (`CSI u`) was passed on: the cursor is back where it was saved.
    #[cfg(feature = "engine-rio")]
    CursorRestored,
    /// ED 0 (`CSI J`, erase below) or ED 1 (erase above). Never passed on: the engine does both
    /// differently from xterm.js in a corner each, so the emulator does them.
    #[cfg(feature = "engine-rio")]
    Erase { above: bool },
    /// CBT (`CSI Ps Z`), never passed on: xterm.js leaves the cursor where it is while it waits
    /// to wrap, which only the emulator knows.
    #[cfg(feature = "engine-rio")]
    BackTab(u16),
    /// SU (`CSI Ps S`) or DL (`CSI Ps M`), never passed on: where the engine would keep the
    /// lines that leave the top of the screen in the scrollback, the emulator drops them as
    /// xterm.js does.
    #[cfg(feature = "engine-rio")]
    ScrollUp { count: u16, at_cursor: bool },
    /// A question the emulator answers as xterm.js does in the Electron app, never passed on.
    #[cfg(feature = "engine-rio")]
    Query(Query),
    /// A string that can carry an image was passed on and has ended. The engine has placed
    /// the image and moved the cursor by then; the emulator sees to the rows the engine counts
    /// short when a cell is not whole pixels.
    #[cfg(feature = "engine-rio")]
    Picture(Picture),
    /// SGR 53 (`true`) or 55 inside a `CSI … m`, never passed on: the engine keeps no
    /// overline, the emulator does. The codes before it in the same sequence were passed on
    /// before this, those after it follow.
    #[cfg(feature = "engine-rio")]
    Overline(bool),
}

/// The strings of [`Segment::Picture`].
#[cfg(feature = "engine-rio")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Picture {
    /// A DCS string.
    Sixel,
    /// OSC 1337.
    Iterm,
    /// An APC string.
    Kitty,
}

/// The questions of [`Segment::Query`].
#[cfg(feature = "engine-rio")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Query {
    /// DA1 (`CSI c`).
    PrimaryAttributes,
    /// DA2 (`CSI > c`).
    SecondaryAttributes,
    /// XTVERSION (`CSI > q`).
    Version,
    /// DECXCPR (`CSI ? 6 n`): where the cursor is.
    CursorPosition,
    /// DECRQM (`CSI ? Ps $ p`) for a private mode xterm.js does not know.
    UnknownMode(u16),
    /// DECRQSS (`DCS $ q Pt ST`): the setting `Pt` names.
    Status(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Ground,
    Escape,
    Csi,
    /// Reading the OSC number.
    OscCode,
    /// Buffering the payload of an OSC that is handled here.
    OscPayload,
    /// Passing an OSC this filter does not handle.
    OscPass,
    /// Saw ESC inside an OSC: ST if `\` follows.
    OscEscape,
    /// DCS, APC, PM or SOS strings pass through untouched until ST.
    StringPass,
    StringEscape,
    /// Saw `ESC P`: the next byte tells a question (`$`, `+`) from data for the engine.
    #[cfg(feature = "engine-rio")]
    DcsStart,
    /// Buffering DECRQSS (`DCS $ q`) or XTGETTCAP (`DCS + q`).
    #[cfg(feature = "engine-rio")]
    DcsQuery,
    #[cfg(feature = "engine-rio")]
    DcsQueryEscape,
}

const HANDLED_OSC: [u32; 15] = [
    4, 5, 7, 10, 11, 12, 52, 104, 105, 110, 111, 112, 133, 633, 7501,
];
/// Handled OSCs that are complete without a payload (`OSC 110 BEL`); they come out with an empty
/// one.
const BARE_OSC: [u32; 5] = [104, 105, 110, 111, 112];
/// The private modes the emulator follows besides the engine: the mouse protocols and encodings,
/// and the alternate screens (which bring the viewport back to the bottom). Full-screen programs
/// toggle others (the cursor, 25) on every redraw; those stay in the byte stream.
pub const TRACKED_PRIVATE_MODES: [u16; 9] = [9, 1000, 1002, 1003, 1006, 1016, 47, 1047, 1049];
/// The private modes the emulator follows because the engine does them differently from xterm.js
/// or not at all: reverse video (5) and the saved cursor (1048). The alternate screens without a
/// saved cursor (47, 1047), which the engine lacks too, are among the tracked ones.
#[cfg(feature = "engine-rio")]
const ENGINE_PRIVATE_MODES: [u16; 2] = [5, 1048];
/// Private modes the engine has and xterm.js does not, which the engine is never told to switch
/// on and which are reported as unknown: DECLRMM (69, left and right margins: with it on,
/// `CSI s` would set margins instead of saving the cursor) and grapheme clustering (2027: a
/// character keeps the width `wcwidth` gives it, as in xterm.js with Unicode 11 widths).
#[cfg(feature = "engine-rio")]
const WITHHELD_PRIVATE_MODES: [u16; 2] = [69, 2027];
/// A DECRQSS or XTGETTCAP request longer than this is dropped.
#[cfg(feature = "engine-rio")]
const MAX_DCS_QUERY: usize = 256;
/// A CSI sequence longer than this passes through as is instead of being buffered further.
const MAX_CSI: usize = 4096;
/// OSC payloads longer than this are dropped rather than buffered without bound.
const MAX_OSC_PAYLOAD: usize = 1 << 20;

/// The streaming filter. Feed it reads in order.
#[derive(Debug)]
pub struct StreamFilter {
    state: State,
    /// The sequence being read (CSI bytes, OSC prefix) or the payload being buffered.
    pending: Vec<u8>,
    osc_code: u32,
    /// The string being passed on can carry an image.
    #[cfg(feature = "engine-rio")]
    picture: Option<Picture>,
    out: Vec<Segment>,
    bytes: Vec<u8>,
}

impl Default for StreamFilter {
    fn default() -> Self {
        Self {
            state: State::Ground,
            pending: Vec::new(),
            osc_code: 0,
            #[cfg(feature = "engine-rio")]
            picture: None,
            out: Vec::new(),
            bytes: Vec::new(),
        }
    }
}

impl StreamFilter {
    pub fn new() -> Self {
        Self::default()
    }

    fn flush_bytes(&mut self) {
        if !self.bytes.is_empty() {
            self.out
                .push(Segment::Bytes(std::mem::take(&mut self.bytes)));
        }
    }

    fn push(&mut self, segment: Segment) {
        self.flush_bytes();
        self.out.push(segment);
    }

    /// A string that was passed on is over.
    fn end_string(&mut self) {
        self.state = State::Ground;
        #[cfg(feature = "engine-rio")]
        if let Some(picture) = self.picture.take() {
            self.push(Segment::Picture(picture));
        }
    }

    /// Filter one read; returns the segments that are complete.
    pub fn feed(&mut self, input: &[u8]) -> Vec<Segment> {
        let mut index = 0;
        while index < input.len() {
            // Text and the payloads of strings passed through are copied in runs up to the next
            // byte that can change the state; only those bytes go through `step`.
            let rest = &input[index..];
            let run = match self.state {
                State::Ground => Some(memchr::memchr(0x1b, rest).unwrap_or(rest.len())),
                State::Csi => {
                    // Parameter and intermediate bytes only grow the sequence, up to its cap.
                    let room = &rest[..rest.len().min(MAX_CSI.saturating_sub(self.pending.len()))];
                    Some(
                        room.iter()
                            .position(|byte| !(0x20..=0x3f).contains(byte))
                            .unwrap_or(room.len()),
                    )
                }
                State::StringPass => {
                    Some(memchr::memchr3(0x1b, 0x18, 0x1a, rest).unwrap_or(rest.len()))
                }
                State::OscPass | State::OscPayload => Some(
                    rest.iter()
                        .position(|byte| matches!(byte, 0x07 | 0x1b | 0x18 | 0x1a))
                        .unwrap_or(rest.len()),
                ),
                _ => None,
            };
            if let Some(run) = run
                && run > 0
            {
                self.take_run(&rest[..run]);
                index += run;
                continue;
            }
            self.step(input[index]);
            index += 1;
        }
        // Bytes passed through so far go out now; a partial sequence stays pending.
        self.flush_bytes();
        std::mem::take(&mut self.out)
    }

    /// Bytes that cannot change the state (see `feed`), as `step` would take them one by one.
    fn take_run(&mut self, run: &[u8]) {
        match self.state {
            State::Ground | State::StringPass | State::OscPass => self.bytes.extend_from_slice(run),
            State::Csi => self.pending.extend_from_slice(run),
            State::OscPayload => {
                let room = MAX_OSC_PAYLOAD.saturating_sub(self.pending.len());
                self.pending.extend_from_slice(&run[..run.len().min(room)]);
            }
            _ => run.iter().for_each(|&byte| self.step(byte)),
        }
    }

    fn step(&mut self, byte: u8) {
        match self.state {
            State::Ground => {
                if byte == 0x1b {
                    self.state = State::Escape;
                    self.pending.clear();
                    self.pending.push(byte);
                } else {
                    self.bytes.push(byte);
                }
            }
            State::Escape => match byte {
                b'[' => {
                    self.pending.push(byte);
                    self.state = State::Csi;
                }
                b']' => {
                    self.pending.push(byte);
                    self.osc_code = 0;
                    self.state = State::OscCode;
                }
                #[cfg(feature = "engine-rio")]
                b'P' => {
                    self.pending.push(byte);
                    self.state = State::DcsStart;
                }
                #[cfg(not(feature = "engine-rio"))]
                b'P' => {
                    self.bytes.extend_from_slice(&self.pending);
                    self.bytes.push(byte);
                    self.pending.clear();
                    self.state = State::StringPass;
                }
                b'_' | b'^' | b'X' => {
                    self.bytes.extend_from_slice(&self.pending);
                    self.bytes.push(byte);
                    self.pending.clear();
                    self.state = State::StringPass;
                    #[cfg(feature = "engine-rio")]
                    if byte == b'_' {
                        self.picture = Some(Picture::Kitty);
                    }
                }
                b'c' => {
                    self.bytes.extend_from_slice(b"\x1bc");
                    self.pending.clear();
                    self.state = State::Ground;
                    self.push(Segment::Reset { hard: true });
                }
                #[cfg(feature = "engine-rio")]
                b'7' | b'8' => {
                    self.bytes.push(0x1b);
                    self.bytes.push(byte);
                    self.pending.clear();
                    self.state = State::Ground;
                    self.push(if byte == b'7' {
                        Segment::CursorSaved
                    } else {
                        Segment::CursorRestored
                    });
                }
                0x1b => {
                    // ESC ESC: the first one stands alone.
                    self.bytes.push(0x1b);
                }
                _ => {
                    self.bytes.extend_from_slice(&self.pending);
                    self.bytes.push(byte);
                    self.pending.clear();
                    // Intermediates (ESC ( B, ESC # 8, …) take one more byte, which is ordinary.
                    self.state = State::Ground;
                }
            },
            State::Csi => {
                self.pending.push(byte);
                if (0x40..=0x7e).contains(&byte) {
                    // The buffer goes back afterwards, so its capacity is reused.
                    let sequence = std::mem::take(&mut self.pending);
                    self.state = State::Ground;
                    self.finish_csi(&sequence);
                    self.pending = sequence;
                    self.pending.clear();
                } else if byte == 0x18 || byte == 0x1a || self.pending.len() > MAX_CSI {
                    // CAN/SUB abort the sequence; an absurdly long one passes through as is.
                    let sequence = std::mem::take(&mut self.pending);
                    self.bytes.extend_from_slice(&sequence);
                    self.state = State::Ground;
                } else if byte == 0x1b {
                    // A new escape starts; pass the broken sequence on.
                    self.pending.pop();
                    let sequence = std::mem::take(&mut self.pending);
                    self.bytes.extend_from_slice(&sequence);
                    self.pending.push(0x1b);
                    self.state = State::Escape;
                }
            }
            State::OscCode => {
                if byte.is_ascii_digit() && self.pending.len() < 12 {
                    self.pending.push(byte);
                    self.osc_code = self
                        .osc_code
                        .saturating_mul(10)
                        .saturating_add(u32::from(byte - b'0'));
                } else if byte == b';'
                    && HANDLED_OSC.contains(&self.osc_code)
                    && self.pending.len() > 2
                {
                    self.pending.clear();
                    self.state = State::OscPayload;
                } else if matches!(byte, 0x07 | 0x1b)
                    && BARE_OSC.contains(&self.osc_code)
                    && self.pending.len() > 2
                {
                    // The terminator right after the number: an empty payload.
                    self.pending.clear();
                    if byte == 0x07 {
                        self.finish_osc();
                    } else {
                        self.state = State::OscEscape;
                    }
                } else {
                    // Not ours: pass what was read and the rest of the sequence.
                    self.bytes.extend_from_slice(&self.pending);
                    self.pending.clear();
                    self.state = State::OscPass;
                    #[cfg(feature = "engine-rio")]
                    if self.osc_code == 1337 {
                        self.picture = Some(Picture::Iterm);
                    }
                    self.step_osc_pass(byte);
                }
            }
            State::OscPayload => match byte {
                0x07 => self.finish_osc(),
                0x1b => self.state = State::OscEscape,
                0x18 | 0x1a => {
                    self.pending.clear();
                    self.state = State::Ground;
                }
                _ => {
                    if self.pending.len() < MAX_OSC_PAYLOAD {
                        self.pending.push(byte);
                    }
                }
            },
            State::OscEscape => {
                if byte == b'\\' {
                    self.finish_osc();
                } else {
                    // ESC ends the string and starts a new sequence.
                    self.finish_osc();
                    self.state = State::Escape;
                    self.pending.clear();
                    self.pending.push(0x1b);
                    self.step(byte);
                }
            }
            State::OscPass => self.step_osc_pass(byte),
            State::StringPass => {
                self.bytes.push(byte);
                match byte {
                    0x1b => self.state = State::StringEscape,
                    0x18 | 0x1a => self.end_string(),
                    _ => {}
                }
            }
            State::StringEscape => {
                self.bytes.push(byte);
                if byte == b'\\' {
                    self.end_string();
                } else {
                    self.state = State::StringPass;
                }
            }
            #[cfg(feature = "engine-rio")]
            State::DcsStart => {
                if matches!(byte, b'$' | b'+') {
                    self.pending.clear();
                    self.pending.push(byte);
                    self.state = State::DcsQuery;
                } else {
                    // Sixel and the rest: for the engine, from the introducer on.
                    self.bytes.extend_from_slice(&self.pending);
                    self.pending.clear();
                    self.state = State::StringPass;
                    self.picture = Some(Picture::Sixel);
                    self.step(byte);
                }
            }
            #[cfg(feature = "engine-rio")]
            State::DcsQuery => match byte {
                0x1b => self.state = State::DcsQueryEscape,
                0x18 | 0x1a => {
                    self.pending.clear();
                    self.state = State::Ground;
                }
                _ if self.pending.len() == 1 && byte != b'q' => {
                    // Not a request after all: the string is the engine's.
                    self.bytes.extend_from_slice(b"\x1bP");
                    self.bytes.extend_from_slice(&self.pending);
                    self.pending.clear();
                    self.state = State::StringPass;
                    self.picture = Some(Picture::Sixel);
                    self.step(byte);
                }
                _ => {
                    if self.pending.len() <= MAX_DCS_QUERY {
                        self.pending.push(byte);
                    }
                }
            },
            #[cfg(feature = "engine-rio")]
            State::DcsQueryEscape => {
                self.finish_dcs_query();
                if byte != b'\\' {
                    // ESC ends the string and starts a new sequence.
                    self.state = State::Escape;
                    self.pending.push(0x1b);
                    self.step(byte);
                }
            }
        }
    }

    /// The end of a DECRQSS or XTGETTCAP request. xterm.js answers the first and has no
    /// answer to the second, so neither reaches the engine, which would answer as Rio.
    #[cfg(feature = "engine-rio")]
    fn finish_dcs_query(&mut self) {
        let request = std::mem::take(&mut self.pending);
        self.state = State::Ground;
        if request.len() <= MAX_DCS_QUERY
            && let Some(setting) = request.strip_prefix(b"$q")
        {
            self.push(Segment::Query(Query::Status(
                String::from_utf8_lossy(setting).into_owned(),
            )));
        }
    }

    /// An OSC passed through ends with BEL or, like a string, with ST.
    fn step_osc_pass(&mut self, byte: u8) {
        self.bytes.push(byte);
        match byte {
            0x07 | 0x18 | 0x1a => self.end_string(),
            0x1b => self.state = State::StringEscape,
            _ => {}
        }
    }

    fn finish_osc(&mut self) {
        let payload = std::mem::take(&mut self.pending);
        self.state = State::Ground;
        let data = String::from_utf8_lossy(&payload).into_owned();
        self.push(Segment::Osc {
            code: self.osc_code,
            data,
        });
    }

    fn finish_csi(&mut self, sequence: &[u8]) {
        // sequence = ESC [ params… final
        let body = &sequence[2..sequence.len() - 1];
        let final_byte = *sequence.last().expect("final byte");
        if body.iter().any(|b| *b < 0x20) {
            // Embedded controls: leave the sequence to the emulator.
            self.bytes.extend_from_slice(sequence);
            return;
        }
        let private = body
            .first()
            .copied()
            .filter(|b| matches!(b, b'?' | b'>' | b'<' | b'='));
        let intermediates = body.iter().any(|b| (0x20..=0x2f).contains(b));
        match (private, intermediates, final_byte) {
            #[cfg(not(feature = "engine-rio"))]
            (None, false, b'm') => {
                if sgr_needs_rewrite(body) {
                    let rewritten = rewrite_sgr(body);
                    self.bytes.extend_from_slice(&rewritten);
                } else {
                    self.bytes.extend_from_slice(sequence);
                }
            }
            #[cfg(feature = "engine-rio")]
            (None, false, b'm') => {
                if sgr_needs_rewrite(body) {
                    for piece in rewrite_sgr(body) {
                        match piece {
                            SgrPiece::Codes(sequence) => self.bytes.extend_from_slice(&sequence),
                            SgrPiece::Overline(on) => self.push(Segment::Overline(on)),
                        }
                    }
                } else {
                    self.bytes.extend_from_slice(sequence);
                }
            }
            (None, false, b'J') if parse_first_param(body) == Some(2) => {
                self.push(Segment::EraseDisplay)
            }
            #[cfg(feature = "engine-rio")]
            (None, false, b'J') if matches!(parse_first_param(body), Some(0 | 1)) => {
                self.push(Segment::Erase {
                    above: parse_first_param(body) == Some(1),
                })
            }
            // DECSED 2: with `scrollOnEraseInDisplay` xterm.js scrolls the screen away for it
            // as for ED 2, protected cells and all.
            #[cfg(feature = "engine-rio")]
            (Some(b'?'), false, b'J') if parse_first_param(&body[1..]) == Some(2) => {
                self.push(Segment::EraseDisplay)
            }
            #[cfg(feature = "engine-rio")]
            (None, false, b'Z') => {
                let count = parse_first_param(body).unwrap_or(1).clamp(1, 0xffff) as u16;
                self.push(Segment::BackTab(count))
            }
            #[cfg(feature = "engine-rio")]
            (None, false, b'S' | b'M') => {
                let count = parse_first_param(body).unwrap_or(1).clamp(1, 0xffff) as u16;
                self.push(Segment::ScrollUp {
                    count,
                    at_cursor: final_byte == b'M',
                })
            }
            // What the terminal is: xterm.js answers a request without a parameter or with 0,
            // and no other.
            #[cfg(feature = "engine-rio")]
            (None, false, b'c') | (Some(b'>'), false, b'c' | b'q') => {
                let params = if private.is_some() { &body[1..] } else { body };
                if parse_first_param(params) == Some(0) {
                    self.push(Segment::Query(match (private, final_byte) {
                        (None, _) => Query::PrimaryAttributes,
                        (_, b'c') => Query::SecondaryAttributes,
                        _ => Query::Version,
                    }));
                }
            }
            #[cfg(feature = "engine-rio")]
            (Some(b'?'), false, b'n') if parse_first_param(&body[1..]) == Some(6) => {
                self.push(Segment::Query(Query::CursorPosition))
            }
            #[cfg(feature = "engine-rio")]
            (Some(b'?'), true, b'p')
                if body.last() == Some(&b'$')
                    && parse_first_param(&body[1..body.len() - 1]).is_some_and(|mode| {
                        WITHHELD_PRIVATE_MODES.iter().any(|m| u32::from(*m) == mode)
                    }) =>
            {
                let mode = parse_first_param(&body[1..body.len() - 1]).unwrap_or(0) as u16;
                self.push(Segment::Query(Query::UnknownMode(mode)))
            }
            (Some(b'?'), false, b'h' | b'l') => {
                let modes: Vec<u16> = body[1..]
                    .split(|b| *b == b';')
                    .filter_map(|p| std::str::from_utf8(p).ok()?.parse::<u16>().ok())
                    .collect();
                #[cfg(feature = "engine-rio")]
                let tracked = |mode: &u16| {
                    TRACKED_PRIVATE_MODES.contains(mode) || ENGINE_PRIVATE_MODES.contains(mode)
                };
                // This engine does not say whether a synchronized update is open.
                #[cfg(not(feature = "engine-rio"))]
                let tracked = |mode: &u16| TRACKED_PRIVATE_MODES.contains(mode) || *mode == 2026;
                #[cfg(feature = "engine-rio")]
                if final_byte == b'h' && modes.iter().any(|m| WITHHELD_PRIVATE_MODES.contains(m)) {
                    let rest: Vec<String> = modes
                        .iter()
                        .filter(|mode| !WITHHELD_PRIVATE_MODES.contains(mode))
                        .map(u16::to_string)
                        .collect();
                    if !rest.is_empty() {
                        self.bytes
                            .extend_from_slice(format!("\x1b[?{}h", rest.join(";")).as_bytes());
                    }
                } else {
                    self.bytes.extend_from_slice(sequence);
                }
                #[cfg(not(feature = "engine-rio"))]
                self.bytes.extend_from_slice(sequence);
                if modes.iter().any(tracked) {
                    self.push(Segment::PrivateModes {
                        modes,
                        set: final_byte == b'h',
                    });
                }
            }
            (None, true, b'q') if body.last() == Some(&b' ') => {
                self.bytes.extend_from_slice(sequence);
                let style = parse_first_param(&body[..body.len() - 1]).unwrap_or(0);
                self.push(Segment::CursorStyle(style.min(u32::from(u16::MAX)) as u16));
            }
            (None, false, b't') => {
                let params = body
                    .split(|b| *b == b';')
                    .map(|p| {
                        std::str::from_utf8(p)
                            .ok()
                            .and_then(|p| p.parse::<u16>().ok())
                            .unwrap_or(0)
                    })
                    .collect();
                self.push(Segment::WindowOp(params));
            }
            (None, true, b'P' | b'Q' | b'R')
                if body.last() == Some(&b'#')
                    && !body[..body.len() - 1]
                        .iter()
                        .any(|b| (0x20..=0x2f).contains(b)) =>
            {
                let params = &body[..body.len() - 1];
                let params: Vec<u16> = if params.is_empty() {
                    Vec::new()
                } else {
                    params
                        .split(|b| *b == b';')
                        .map(|p| {
                            std::str::from_utf8(p)
                                .ok()
                                .and_then(|p| p.parse::<u32>().ok())
                                .map_or(0, |p| p.min(u32::from(u16::MAX)) as u16)
                        })
                        .collect()
                };
                self.push(match final_byte {
                    b'P' => Segment::PushColors(params),
                    b'Q' => Segment::PopColors(params),
                    _ => Segment::ReportColors,
                });
            }
            #[cfg(feature = "engine-rio")]
            (None, false, b's' | b'u') => {
                self.bytes.extend_from_slice(sequence);
                self.push(if final_byte == b's' {
                    Segment::CursorSaved
                } else {
                    Segment::CursorRestored
                });
            }
            (None, true, b'p') if body == b"!" => {
                self.bytes.extend_from_slice(sequence);
                self.push(Segment::Reset { hard: false });
            }
            _ => self.bytes.extend_from_slice(sequence),
        }
    }
}

fn parse_first_param(body: &[u8]) -> Option<u32> {
    let first = body.split(|b| *b == b';').next()?;
    if first.is_empty() {
        return Some(0);
    }
    std::str::from_utf8(first).ok()?.parse().ok()
}

/// Whether `rewrite_sgr` would change an SGR body: nearly every SGR passes through unchanged.
/// rio-vt keeps ANSI white and black apart from the default colors itself; what it reads
/// differently from xterm.js is SGR 21, and it has no overline (SGR 53 and 55).
#[cfg(feature = "engine-rio")]
fn sgr_needs_rewrite(body: &[u8]) -> bool {
    if !body
        .windows(2)
        .any(|pair| matches!(pair, b"21" | b"53" | b"55"))
    {
        return false;
    }
    let mut groups = body.split(|b| *b == b';');
    while let Some(group) = groups.next() {
        match group {
            b"21" | b"53" | b"55" => return true,
            b"38" | b"48" | b"58" => {
                // `5;n` and `2;r;g;b` are arguments, not codes.
                let arguments = match groups.clone().next() {
                    Some(b"5") => 2,
                    Some(b"2") => 4,
                    _ => 0,
                };
                for _ in 0..arguments {
                    groups.next();
                }
            }
            _ => {}
        }
    }
    false
}

/// A piece of an SGR sequence as the engine gets it.
#[cfg(feature = "engine-rio")]
#[derive(Debug, PartialEq, Eq)]
enum SgrPiece {
    /// A whole `CSI … m` for the engine.
    Codes(Vec<u8>),
    /// SGR 53 or 55, for the emulator.
    Overline(bool),
}

/// An SGR sequence for the engine: SGR 21 becomes `4:2` (a double underline in xterm.js, "not
/// bold" to the engine), and the sequence is cut at SGR 53 and 55, which the emulator does.
/// Everything else is kept byte for byte.
#[cfg(feature = "engine-rio")]
fn rewrite_sgr(body: &[u8]) -> Vec<SgrPiece> {
    let mut pieces = Vec::new();
    let mut codes: Vec<&[u8]> = Vec::new();
    let pass = |codes: &mut Vec<&[u8]>, pieces: &mut Vec<SgrPiece>| {
        if !codes.is_empty() {
            let mut sequence = b"\x1b[".to_vec();
            sequence.extend(codes.join(&b';'));
            sequence.push(b'm');
            pieces.push(SgrPiece::Codes(sequence));
            codes.clear();
        }
    };
    let mut groups = body.split(|b| *b == b';');
    while let Some(group) = groups.next() {
        match group {
            b"21" => codes.push(b"4:2"),
            b"53" | b"55" => {
                pass(&mut codes, &mut pieces);
                pieces.push(SgrPiece::Overline(group == b"53"));
            }
            b"38" | b"48" | b"58" => {
                codes.push(group);
                let arguments = match groups.clone().next() {
                    Some(b"5") => 2,
                    Some(b"2") => 4,
                    _ => 0,
                };
                for _ in 0..arguments {
                    if let Some(argument) = groups.next() {
                        codes.push(argument);
                    }
                }
            }
            _ => codes.push(group),
        }
    }
    pass(&mut codes, &mut pieces);
    pieces
}

/// Whether `rewrite_sgr` would change an SGR body: the same walk over its parameters, without
/// allocating, since nearly every SGR passes through unchanged.
#[cfg(not(feature = "engine-rio"))]
fn sgr_needs_rewrite(body: &[u8]) -> bool {
    let mut groups = body.split(|b| *b == b';');
    while let Some(group) = groups.next() {
        if group.contains(&b':') {
            let mut parts = group.split(|b| *b == b':');
            let (first, mode, value, extra) =
                (parts.next(), parts.next(), parts.next(), parts.next());
            if extra.is_none()
                && mode == Some(b"5")
                && matches!(
                    (first, value),
                    (Some(b"38"), Some(b"7")) | (Some(b"48"), Some(b"0"))
                )
            {
                return true;
            }
            continue;
        }
        match group {
            b"37" | b"40" => return true,
            b"38" | b"48" | b"58" => {
                let mut ahead = groups.clone();
                let (mode, value) = (ahead.next(), ahead.next());
                // `5;n` and `2;r;g;b` are arguments, not codes; anything else is read as a code.
                let arguments = match mode {
                    Some(b"5") => 2,
                    Some(b"2") => 4,
                    _ => 0,
                };
                if arguments == 2
                    && ((group == b"38" && value == Some(b"7"))
                        || (group == b"48" && value == Some(b"0")))
                {
                    return true;
                }
                for _ in 0..arguments {
                    groups.next();
                }
            }
            _ => {}
        }
    }
    false
}

/// Rewrite SGR 37, 40, 38;5;7 and 48;5;0 (in either the `;` or `:` form) to their truecolor
/// stand-ins; everything else is kept byte for byte.
#[cfg(not(feature = "engine-rio"))]
fn rewrite_sgr(body: &[u8]) -> Vec<u8> {
    let text = String::from_utf8_lossy(body);
    let groups: Vec<&str> = text.split(';').collect();
    let mut out: Vec<String> = Vec::with_capacity(groups.len());
    let white = format!(
        "38;2;{};{};{}",
        ANSI_WHITE_FG_SENTINEL.0, ANSI_WHITE_FG_SENTINEL.1, ANSI_WHITE_FG_SENTINEL.2
    );
    let black = format!(
        "48;2;{};{};{}",
        ANSI_BLACK_BG_SENTINEL.0, ANSI_BLACK_BG_SENTINEL.1, ANSI_BLACK_BG_SENTINEL.2
    );
    let mut index = 0;
    let mut changed = false;
    while index < groups.len() {
        let group = groups[index];
        if group.contains(':') {
            // Colon sub-parameters carry their own arguments.
            let parts: Vec<&str> = group.split(':').collect();
            match (parts[0], parts.get(1).copied(), parts.get(2).copied()) {
                ("38", Some("5"), Some("7")) if parts.len() == 3 => {
                    out.push(white.clone());
                    changed = true;
                }
                ("48", Some("5"), Some("0")) if parts.len() == 3 => {
                    out.push(black.clone());
                    changed = true;
                }
                _ => out.push(group.to_string()),
            }
            index += 1;
            continue;
        }
        match group {
            "37" => {
                out.push(white.clone());
                changed = true;
                index += 1;
            }
            "40" => {
                out.push(black.clone());
                changed = true;
                index += 1;
            }
            "38" | "48" | "58" => {
                let mode = groups.get(index + 1).copied();
                let take = match mode {
                    Some("5") => 3,
                    Some("2") => 5,
                    _ => 1,
                };
                if take == 3 && groups.get(index + 2).is_some() {
                    let value = groups[index + 2];
                    if group == "38" && value == "7" {
                        out.push(white.clone());
                        changed = true;
                        index += 3;
                        continue;
                    }
                    if group == "48" && value == "0" {
                        out.push(black.clone());
                        changed = true;
                        index += 3;
                        continue;
                    }
                }
                let end = (index + take).min(groups.len());
                out.extend(groups[index..end].iter().map(|g| g.to_string()));
                index = end;
            }
            _ => {
                out.push(group.to_string());
                index += 1;
            }
        }
    }
    let mut sequence = b"\x1b[".to_vec();
    if changed {
        sequence.extend_from_slice(out.join(";").as_bytes());
    } else {
        sequence.extend_from_slice(body);
    }
    sequence.push(b'm');
    sequence
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An SGR code the filter spells differently for the engine, and what it becomes.
    #[cfg(feature = "engine-rio")]
    const REWRITTEN: (&str, &str) = ("21", "4:2");
    #[cfg(not(feature = "engine-rio"))]
    const REWRITTEN: (&str, &str) = ("37", "38;2;1;2;7");

    fn run(chunks: &[&[u8]]) -> Vec<Segment> {
        let mut filter = StreamFilter::new();
        let mut segments = Vec::new();
        for chunk in chunks {
            segments.extend(filter.feed(chunk));
        }
        // Merge adjacent byte segments for easier assertions.
        let mut merged: Vec<Segment> = Vec::new();
        for segment in segments {
            match (merged.last_mut(), segment) {
                (Some(Segment::Bytes(previous)), Segment::Bytes(next)) => previous.extend(next),
                (_, segment) => merged.push(segment),
            }
        }
        merged
    }

    fn bytes(text: &str) -> Segment {
        Segment::Bytes(text.as_bytes().to_vec())
    }

    #[test]
    fn passes_ordinary_output_through() {
        assert_eq!(
            run(&[b"hello \x1b[1;32mworld\x1b[0m\r\n"]),
            [bytes("hello \x1b[1;32mworld\x1b[0m\r\n")]
        );
    }

    #[test]
    fn extracts_handled_osc_sequences_across_reads() {
        assert_eq!(
            run(&[b"a\x1b]133;D", b";1\x07b\x1b]7;file:///tmp\x1b\\c"]),
            [
                bytes("a"),
                Segment::Osc {
                    code: 133,
                    data: "D;1".into()
                },
                bytes("b"),
                Segment::Osc {
                    code: 7,
                    data: "file:///tmp".into()
                },
                bytes("c"),
            ]
        );
    }

    #[test]
    fn extracts_color_resets_with_and_without_a_payload() {
        let reset = |code: u32| Segment::Osc {
            code,
            data: String::new(),
        };
        assert_eq!(
            run(&[b"a\x1b]110\x07b\x1b]111\x1b", b"\\c\x1b]112;\x07d"]),
            [
                bytes("a"),
                reset(110),
                bytes("b"),
                reset(111),
                bytes("c"),
                reset(112),
                bytes("d"),
            ]
        );
        // ESC ends the string and starts the next sequence.
        assert_eq!(run(&[b"\x1b]110\x1b[1m"]), [reset(110), bytes("\x1b[1m")]);
        // The palette reset, and palette changes with their payload.
        assert_eq!(
            run(&[b"\x1b]104\x07\x1b]4;1;?\x07"]),
            [
                reset(104),
                Segment::Osc {
                    code: 4,
                    data: "1;?".into()
                }
            ]
        );
        // The special colors' reset and changes.
        assert_eq!(
            run(&[b"]105]5;0;?"]),
            [
                reset(105),
                Segment::Osc {
                    code: 5,
                    data: "0;?".into()
                }
            ]
        );
    }

    /// A string that can carry an image and what follows it, as they come out: the emulator
    /// on rio-vt is told where the string ends.
    fn string_then(string: &str, kind: &str, rest: &str) -> Vec<Segment> {
        #[cfg(feature = "engine-rio")]
        {
            let picture = match kind {
                "sixel" => Picture::Sixel,
                "kitty" => Picture::Kitty,
                _ => Picture::Iterm,
            };
            let mut segments = vec![bytes(string), Segment::Picture(picture)];
            if !rest.is_empty() {
                segments.push(bytes(rest));
            }
            segments
        }
        #[cfg(not(feature = "engine-rio"))]
        {
            let _ = kind;
            vec![bytes(&format!("{string}{rest}"))]
        }
    }

    #[test]
    fn passes_other_osc_and_string_sequences_untouched() {
        let title = "\x1b]0;my title\x07x";
        assert_eq!(run(&[title.as_bytes()]), [bytes(title)]);
        let kitty = "\x1b_Ga=T,f=100;iVBORw0KGgo=\x1b\\";
        let sent = format!("{kitty}y");
        assert_eq!(
            run(&[&sent.as_bytes()[..10], &sent.as_bytes()[10..]]),
            string_then(kitty, "kitty", "y")
        );
        for file in [
            "\x1b]1337;File=inline=1:iVBORw0KGgo=\x07",
            "\x1b]1337;File=inline=1:iVBORw0KGgo=\x1b\\",
        ] {
            let sent = format!("{file}y");
            assert_eq!(run(&[sent.as_bytes()]), string_then(file, "iterm", "y"));
            let (head, tail) = sent.as_bytes().split_at(file.len() - 1);
            assert_eq!(run(&[head, tail]), string_then(file, "iterm", "y"));
        }
        // A privacy message and a start of string carry none.
        let other = "\x1b^note\x1b\\\x1bXnote\x1b\\y";
        assert_eq!(run(&[other.as_bytes()]), [bytes(other)]);
        let hyperlink = "\x1b]8;;https://example.com\x1b\\link\x1b]8;;\x1b\\";
        assert_eq!(run(&[hyperlink.as_bytes()]), [bytes(hyperlink)]);
    }

    #[cfg(feature = "engine-rio")]
    #[test]
    fn spells_the_double_underline_for_the_engine_and_keeps_the_colors() {
        assert_eq!(run(&[b"\x1b[21m"]), [bytes("\x1b[4:2m")]);
        // An overline is the emulator's: the codes around it reach the engine in their order.
        assert_eq!(run(&[b"\x1b[53m"]), [Segment::Overline(true)]);
        assert_eq!(
            run(&[b"a\x1b[1;53;31mb\x1b[55;0mc\x1b[53;m"]),
            [
                bytes("a\x1b[1m"),
                Segment::Overline(true),
                bytes("\x1b[31mb"),
                Segment::Overline(false),
                bytes("\x1b[0mc"),
                Segment::Overline(true),
                bytes("\x1b[m"),
            ]
        );
        assert_eq!(
            run(&[b"\x1b[38;5;53;48;2;53;55;53m"]),
            [bytes("\x1b[38;5;53;48;2;53;55;53m")]
        );
        assert_eq!(
            run(&[b"\x1b[1;21;38;5;21;48;2;21;21;21;58;5;21;21m"]),
            [bytes("\x1b[1;4:2;38;5;21;48;2;21;21;21;58;5;21;4:2m")]
        );
        // ANSI white and black are the engine's own colors 7 and 0.
        for kept in [
            "\x1b[1;37;40m",
            "\x1b[38;5;7m\x1b[48:5:0m",
            "\x1b[38:5:21m",
            "\x1b[>4;1m",
        ] {
            assert_eq!(run(&[kept.as_bytes()]), [bytes(kept)]);
        }
    }

    #[cfg(not(feature = "engine-rio"))]
    #[test]
    fn rewrites_explicit_white_and_black() {
        assert_eq!(
            run(&[b"\x1b[1;37;40m"]),
            [bytes("\x1b[1;38;2;1;2;7;48;2;1;2;0m")]
        );
        assert_eq!(
            run(&[b"\x1b[38;5;7m\x1b[48:5:0m"]),
            [bytes("\x1b[38;2;1;2;7m\x1b[48;2;1;2;0m")]
        );
        // Values inside extended colors are not SGR codes.
        assert_eq!(
            run(&[b"\x1b[38;2;37;40;37m\x1b[38;5;40m"]),
            [bytes("\x1b[38;2;37;40;37m\x1b[38;5;40m")]
        );
        assert_eq!(run(&[b"\x1b[>4;1m"]), [bytes("\x1b[>4;1m")]);
    }

    #[test]
    fn reports_erase_display_resets_and_private_modes() {
        assert_eq!(
            run(&[b"x\x1b[2Jy"]),
            [bytes("x"), Segment::EraseDisplay, bytes("y")]
        );
        #[cfg(not(feature = "engine-rio"))]
        assert_eq!(run(&[b"\x1b[J\x1b[3J"]), [bytes("\x1b[J\x1b[3J")]);
        #[cfg(feature = "engine-rio")]
        assert_eq!(
            run(&[b"\x1b[J\x1b[3J"]),
            [Segment::Erase { above: false }, bytes("\x1b[3J")]
        );
        assert_eq!(
            run(&[b"\x1bc"]),
            [bytes("\x1bc"), Segment::Reset { hard: true }]
        );
        assert_eq!(
            run(&[b"\x1b[!p"]),
            [bytes("\x1b[!p"), Segment::Reset { hard: false }]
        );
        assert_eq!(
            run(&[b"\x1b[5 q"]),
            [bytes("\x1b[5 q"), Segment::CursorStyle(5)]
        );
        assert_eq!(
            run(&[b"\x1b[14t\x1b[21t"]),
            [Segment::WindowOp(vec![14]), Segment::WindowOp(vec![21])]
        );
        // The color stack is handled here and never reaches the engine; `CSI P` (DCH) and
        // other `#` sequences (XTPUSHSGR) pass on.
        assert_eq!(
            run(&[b"\x1b[#P\x1b[2;3#Q\x1b[#R\x1b[2P\x1b[#{"]),
            [
                Segment::PushColors(vec![]),
                Segment::PopColors(vec![2, 3]),
                Segment::ReportColors,
                bytes("\x1b[2P\x1b[#{"),
            ]
        );
        assert_eq!(
            run(&[b"\x1b[?1000;1006h"]),
            [
                bytes("\x1b[?1000;1006h"),
                Segment::PrivateModes {
                    modes: vec![1000, 1006],
                    set: true
                }
            ]
        );
    }

    #[test]
    fn the_rewrite_check_agrees_with_the_rewrite() {
        for body in [
            "",
            "0",
            "1;37",
            "40",
            "37;40",
            "1;32",
            "38;2;37;40;37",
            "38;5;40",
            "38;5;7",
            "48;5;0",
            "48;5;7",
            "58;5;7",
            "38;5",
            "38",
            "38:5:7",
            "48:5:0",
            "48:5:0:1",
            "38:2:1:2:3",
            "4:3",
            "37:1",
            "2;38;2;255;95;95;4;24",
            "0;38;5;244;48;5;0",
            "x;37",
            "21",
            "1;21;4",
            "38;5;21",
            "38;2;21;21;21;21",
            "21:1",
            "121;210",
            "53",
            "1;55;4",
            "38;5;53",
            "48;2;53;55;53;53",
            "153;550",
        ] {
            let unchanged = [b"\x1b[", body.as_bytes(), b"m"].concat();
            #[cfg(feature = "engine-rio")]
            let unchanged = vec![SgrPiece::Codes(unchanged)];
            assert_eq!(
                sgr_needs_rewrite(body.as_bytes()),
                rewrite_sgr(body.as_bytes()) != unchanged,
                "`{body}`"
            );
        }
        // And on random parameter lists made of the codes that matter.
        const TOKENS: [&str; 16] = [
            "0", "1", "2", "5", "7", "37", "38", "40", "48", "58", "255", "", "21", "4", "53", "55",
        ];
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = |bound: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % bound as u64) as usize
        };
        for _ in 0..5000 {
            let count = 1 + next(8);
            let mut body = String::new();
            for index in 0..count {
                if index > 0 {
                    body.push(if next(6) == 0 { ':' } else { ';' });
                }
                body.push_str(TOKENS[next(TOKENS.len())]);
            }
            let unchanged = [b"\x1b[", body.as_bytes(), b"m"].concat();
            #[cfg(feature = "engine-rio")]
            let unchanged = vec![SgrPiece::Codes(unchanged)];
            assert_eq!(
                sgr_needs_rewrite(body.as_bytes()),
                rewrite_sgr(body.as_bytes()) != unchanged,
                "`{body}`"
            );
        }
    }

    #[test]
    fn passes_long_strings_through_across_reads() {
        let payload = "A".repeat(10_000);
        let sixel = format!("\x1bPq#0;2;0;0;0{payload}\x1b\\");
        let sent = format!("{sixel}z");
        let (head, tail) = sent.as_bytes().split_at(4_000);
        assert_eq!(run(&[head, tail]), string_then(&sixel, "sixel", "z"));
        let osc = format!("\x1b]7;file://host/{payload}\x07z");
        let (head, tail) = osc.as_bytes().split_at(4_000);
        assert_eq!(
            run(&[head, tail]),
            [
                Segment::Osc {
                    code: 7,
                    data: format!("file://host/{payload}")
                },
                bytes("z")
            ]
        );
    }

    /// The filter as it was before runs were copied in bulk: one `step` per byte.
    fn run_bytewise(chunks: &[&[u8]]) -> Vec<Segment> {
        let mut filter = StreamFilter::new();
        let mut segments = Vec::new();
        for chunk in chunks {
            for &byte in *chunk {
                filter.step(byte);
            }
            filter.flush_bytes();
            segments.extend(std::mem::take(&mut filter.out));
        }
        let mut merged: Vec<Segment> = Vec::new();
        for segment in segments {
            match (merged.last_mut(), segment) {
                (Some(Segment::Bytes(previous)), Segment::Bytes(next)) => previous.extend(next),
                (_, segment) => merged.push(segment),
            }
        }
        merged
    }

    #[test]
    fn bulk_runs_match_stepping_byte_by_byte() {
        const ALPHABET: &[u8] =
            b"\x1b\x1b\x1b[[]]??;;:0123457mhlJqtp!c P_X^\\\x07\x18\x1a\r\nab\xe3\x81\x82";
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = |bound: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % bound as u64) as usize
        };
        for _ in 0..3000 {
            let len = next(200);
            let input: Vec<u8> = (0..len).map(|_| ALPHABET[next(ALPHABET.len())]).collect();
            let cut = next(len + 1);
            let (head, tail) = input.split_at(cut);
            assert_eq!(
                run(&[head, tail]),
                run_bytewise(&[head, tail]),
                "{:?}",
                String::from_utf8_lossy(&input)
            );
        }
    }

    #[test]
    fn caps_csi_sequences_split_anywhere() {
        let long = format!("\x1b[{}mx", "1;".repeat(3000));
        for cut in [1, 2, 3, 100, 4095, 4096, 4097, 5000] {
            let (head, tail) = long.as_bytes().split_at(cut);
            assert_eq!(run(&[head, tail]), [bytes(&long)], "cut at {cut}");
        }
        let sgr = format!("\x1b[1;{};4mx", REWRITTEN.0);
        for cut in 1..sgr.len() {
            let (head, tail) = sgr.as_bytes().split_at(cut);
            assert_eq!(
                run(&[head, tail]),
                [bytes(&format!("\x1b[1;{};4mx", REWRITTEN.1))],
                "cut at {cut}"
            );
        }
    }

    #[test]
    fn only_tracked_private_modes_split_the_output() {
        assert_eq!(
            run(&[b"a\x1b[?25lb\x1b[?2004hc\x1b[?1049;25hd"]),
            [
                bytes("a\x1b[?25lb\x1b[?2004hc\x1b[?1049;25h"),
                Segment::PrivateModes {
                    modes: vec![1049, 25],
                    set: true
                },
                bytes("d"),
            ]
        );
    }

    #[test]
    fn keeps_a_split_csi_until_it_completes() {
        let (head, tail) = REWRITTEN.0.split_at(1);
        assert_eq!(
            run(&[
                format!("\x1b[{head}").as_bytes(),
                format!("{tail}mA").as_bytes()
            ]),
            [bytes(&format!("\x1b[{}mA", REWRITTEN.1))]
        );
    }

    #[cfg(feature = "engine-rio")]
    #[test]
    fn keeps_from_the_engine_what_the_emulator_does_in_its_place() {
        assert_eq!(
            run(&[b"a\x1b[0Jb\x1b[1J\x1b[?2J\x1b[?J"]),
            [
                bytes("a"),
                Segment::Erase { above: false },
                bytes("b"),
                Segment::Erase { above: true },
                Segment::EraseDisplay,
                bytes("\x1b[?J"),
            ]
        );
        assert_eq!(
            run(&[b"\x1b[Z\x1b[3Z\x1b[2I"]),
            [Segment::BackTab(1), Segment::BackTab(3), bytes("\x1b[2I")]
        );
        let scroll = |count, at_cursor| Segment::ScrollUp { count, at_cursor };
        assert_eq!(
            run(&[b"\x1b[S\x1b[2M\x1b[T\x1b[L\x1b[?1;1;0S"]),
            [
                scroll(1, false),
                scroll(2, true),
                bytes("\x1b[T\x1b[L\x1b[?1;1;0S")
            ]
        );
        // The engine is told of a saved and a restored cursor, and so is the emulator.
        assert_eq!(
            run(&[b"\x1b7\x1b8\x1b[s\x1b[u"]),
            [
                bytes("\x1b7"),
                Segment::CursorSaved,
                bytes("\x1b8"),
                Segment::CursorRestored,
                bytes("\x1b[s"),
                Segment::CursorSaved,
                bytes("\x1b[u"),
                Segment::CursorRestored,
            ]
        );
        // Modes xterm.js does not have are never switched on.
        assert_eq!(
            run(&[b"\x1b[?2027h\x1b[?25;69h\x1b[?69l"]),
            [bytes("\x1b[?25h\x1b[?69l")]
        );
    }

    #[cfg(feature = "engine-rio")]
    #[test]
    fn takes_the_questions_the_emulator_answers_as_xterm_js() {
        let query = Segment::Query;
        assert_eq!(
            run(&[b"\x1b[c\x1b[0c\x1b[>c\x1b[>0q\x1b[=c"]),
            [
                query(Query::PrimaryAttributes),
                query(Query::PrimaryAttributes),
                query(Query::SecondaryAttributes),
                query(Query::Version),
                bytes("\x1b[=c"),
            ]
        );
        // A request with another parameter has no answer in xterm.js, and none from the engine.
        assert_eq!(run(&[b"\x1b[1c\x1b[>1c\x1b[>2q"]), []);
        assert_eq!(
            run(&[b"\x1b[?6n\x1b[6n\x1b[?2027$p\x1b[?69$p\x1b[?25$p\x1b[4$p"]),
            [
                query(Query::CursorPosition),
                bytes("\x1b[6n"),
                query(Query::UnknownMode(2027)),
                query(Query::UnknownMode(69)),
                bytes("\x1b[?25$p\x1b[4$p"),
            ]
        );
        // DECRQSS is answered, XTGETTCAP is not; both end at ST, in one read or several.
        assert_eq!(
            run(&[b"\x1bP$q q\x1b\\x\x1bP+q544e\x1b\\y"]),
            [query(Query::Status(" q".to_string())), bytes("xy")]
        );
        assert_eq!(
            run(&[b"\x1bP", b"$", b"qr\x1b", b"\\"]),
            [query(Query::Status("r".to_string()))]
        );
        // Sixel and every other device control string is the engine's.
        for string in ["\x1bPq#0~\x1b\\", "\x1bP0;1;0q~-\x1b\\", "\x1bP$x\x1b\\"] {
            let segments = string_then(string, "sixel", "");
            assert_eq!(run(&[string.as_bytes()]), segments);
            let (first, rest) = string.as_bytes().split_at(3);
            assert_eq!(run(&[first, rest]), segments);
        }
    }
}
