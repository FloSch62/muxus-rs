//! A streaming pre-parser in front of the emulator. It finds the few sequences Muxus handles itself
//! — OSC 4, 5, 7, 10, 11, 12, 52, 104, 105, 110, 111, 112, 133, 633 and 7501, the mouse modes,
//! erase-in-display, resets and the color stack (XTPUSHCOLORS, XTPOPCOLORS, XTREPORTCOLORS) — and
//! those the engine (rio-vt) does differently from xterm.js or answers as Rio: the saved cursor,
//! ED 0 and 1, CBT, SU and DL, SGR 21, 53 and 55, the questions about the terminal's identity
//! and settings, and the end of a string that can carry an image. Everything else passes
//! through unchanged, split at the points where a handled sequence sits so the terminal state
//! is right when it is handled.
//!
//! Sequences may be split across reads; the filter keeps the partial sequence until it completes.

/// One piece of filtered output, in stream order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Segment {
    /// Bytes for the emulator.
    Bytes(Vec<u8>),
    /// A character set is designated or shifted in, in a way the engine has no call for.
    Charset(CharsetChange),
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
    CursorSaved,
    /// DECRC (`ESC 8`) or SCORC (`CSI u`) was passed on: the cursor is back where it was saved.
    CursorRestored,
    /// ED 0 (`CSI J`, erase below) or ED 1 (erase above). Never passed on: the engine does both
    /// differently from xterm.js in a corner each, so the emulator does them.
    Erase { above: bool },
    /// CBT (`CSI Ps Z`), never passed on: xterm.js leaves the cursor where it is while it waits
    /// to wrap, which only the emulator knows.
    BackTab(u16),
    /// SU (`CSI Ps S`) or DL (`CSI Ps M`), never passed on: where the engine would keep the
    /// lines that leave the top of the screen in the scrollback, the emulator drops them as
    /// xterm.js does.
    ScrollUp { count: u16, at_cursor: bool },
    /// A question the emulator answers as xterm.js does in the Electron app, never passed on.
    Query(Query),
    /// A string that can carry a picture, or a piece of one, from its introducer on: for what
    /// reads pictures as xterm.js's image addon does, never for the engine's own reading of
    /// them. What turns out to be another string goes to the engine from there.
    PictureBytes(Vec<u8>),
    /// A string that can carry a picture has ended.
    Picture(Picture),
    /// XTSMGRAPHICS (`CSI ? Pi ; Pa ; Pv S`), never passed on: its parameters, answered as
    /// the image addon answers.
    Graphics(Vec<u32>),
    /// SGR 53 (`true`) or 55 inside a `CSI … m`, never passed on: the engine keeps no
    /// overline, the emulator does. The codes before it in the same sequence were passed on
    /// before this, those after it follow.
    Overline(bool),
    /// A character without a width that has no character before it to join, taken out of the
    /// bytes: xterm.js gives it a cell of its own, where the engine would add it to whatever
    /// is before the cursor.
    Unjoined(char),
    /// REP (`CSI Ps b`) right after a character was printed, never passed on: xterm.js prints
    /// the cell before the cursor again, with all that was joined to it.
    Repeat(u16),
    /// SL (`CSI Ps SP @`, `left`) or SR (`CSI Ps SP A`), never passed on: the engine has
    /// neither.
    ShiftColumns { count: u16, left: bool },
    /// VPR (`CSI Ps e`), never passed on: the engine stops it at the end of the scroll
    /// region, xterm.js at the end of the screen.
    RowsDown(u16),
    /// A run of text that held soft hyphens and nothing else. None of them is printed, and
    /// xterm.js still does at the cursor what it does where a run starts and ends.
    Touch,
    /// A run of text ended before this, with a control character or a sequence. Only told
    /// while the filter is asked to ([`StreamFilter::mind_runs`]).
    RunEnds,
}

/// The C1 controls as one byte each in a write that was decoded. They come as two bytes of
/// UTF-8, and xterm.js acts on them in every state; the bytes used here are none that UTF-8 has.
mod c1 {
    pub const CSI: u8 = 0xf5;
    pub const DCS: u8 = 0xf6;
    pub const OSC: u8 = 0xf7;
    pub const SOS: u8 = 0xf8;
    pub const PM: u8 = 0xf9;
    pub const APC: u8 = 0xfa;
    pub const ST: u8 = 0xfb;
    pub const IND: u8 = 0xfc;
    pub const NEL: u8 = 0xfd;
    pub const HTS: u8 = 0xfe;
    /// The others end what was begun and do nothing more.
    pub const OTHER: u8 = 0xff;
    /// The first of them.
    pub const FIRST: u8 = CSI;

    /// The byte for the control U+0080 to U+009F whose second UTF-8 byte this is.
    pub fn of(second: u8) -> u8 {
        match second {
            0x9b => CSI,
            0x90 => DCS,
            0x9d => OSC,
            0x98 => SOS,
            0x9e => PM,
            0x9f => APC,
            0x9c => ST,
            0x84 => IND,
            0x85 => NEL,
            0x88 => HTS,
            _ => OTHER,
        }
    }
}

/// The strings of [`Segment::Picture`].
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
    /// `CSI ? 996 n`: whether the colors are dark or light.
    ColorScheme,
    /// DECRQM (`CSI ? Ps $ p`, or `CSI Ps $ p` for an ANSI mode): the state of a mode.
    Mode { private: bool, mode: u32 },
    /// DECRQSS (`DCS $ q Pt ST`): the setting `Pt` names.
    Status(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Ground,
    Escape,
    /// Saw ESC and an intermediate byte: the final byte follows.
    EscapeIntermediate,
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
    DcsStart,
    /// Buffering DECRQSS (`DCS $ q`) or XTGETTCAP (`DCS + q`).
    DcsQuery,
    DcsQueryEscape,
}

/// How a control sequence began, which decides one thing: whether a private marker (`?`, `>`,
/// `<`, `=`) still counts after a control character or DEL that came first. xterm.js reads
/// `ESC [` and what follows in one go where it has them and one more character in the same
/// write, and from there on it is past the place of the marker, whatever it has read; where
/// it has not (the write ends there, a control stands between the two, or the sequence
/// begins with the one byte of CSI or right after a string) it goes by its table, in which a
/// control leaves the place as it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Entry {
    /// By the table.
    Table,
    /// In one go, with nothing read after `ESC [` yet.
    Fast,
    /// In one go, and past the place of the marker.
    Past,
    /// A marker came where none counts: nothing comes of the sequence.
    Dead,
}

/// How far a string that is passed on has come. xterm.js takes a character that is not ASCII
/// for data only once the string has begun in earnest: an APC after its first byte, a DCS
/// after the byte that ends its parameters. Before that, and anywhere in SOS and PM, such a
/// character is an error that ends the string; in a DCS whose parameters are out of order
/// it is passed over as the rest of that string is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Opening {
    /// Past its start: every character is data.
    Data,
    SosPm,
    Apc,
    DcsEntry,
    DcsParam,
    DcsIntermediate,
    DcsIgnore,
}

impl Opening {
    /// Where the string stands after this byte (the states of xterm.js's parser).
    fn after(self, byte: u8) -> Self {
        match (self, byte) {
            (Self::Apc, 0x30..=0x7e) => Self::Data,
            (Self::DcsEntry | Self::DcsParam | Self::DcsIntermediate, 0x40..=0x7e) => Self::Data,
            (Self::DcsEntry | Self::DcsParam | Self::DcsIntermediate, 0x20..=0x2f) => {
                Self::DcsIntermediate
            }
            (Self::DcsEntry, 0x30..=0x3f) | (Self::DcsParam, 0x30..=0x3b) => Self::DcsParam,
            (Self::DcsParam, 0x3c..=0x3f) | (Self::DcsIntermediate, 0x30..=0x3f) => Self::DcsIgnore,
            (stands, _) => stands,
        }
    }
}

/// Whether xterm.js passes over the rest of a control sequence with these parameter and
/// intermediate bytes (its state CSI_IGNORE): a private marker after the first byte, or a
/// parameter after an intermediate.
fn csi_ignored(body: &[u8]) -> bool {
    let mut intermediate = false;
    for (at, byte) in body.iter().enumerate() {
        match byte {
            0x20..=0x2f => intermediate = true,
            0x30..=0x3b if intermediate => return true,
            0x3c..=0x3f if intermediate || at > 0 => return true,
            _ => {}
        }
    }
    false
}

/// The final bytes that name a character set to xterm.js.
const CHARSET_FLAGS: &[u8] = b"04567ABCRQKYEZH=";

/// What a program does to its character sets that the engine has no call for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CharsetChange {
    /// `ESC ( A` and the like: the set `set` names is G0 to G3 (`slot`) from now on.
    Designate { slot: u8, set: u8 },
    /// LS2 and its kin: G1, G2 or G3 is the set that text goes through.
    Shift(u8),
    /// `ESC % @` and `ESC % G`: G0 is ASCII, and is the set that text goes through.
    Default,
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
/// or not at all: reverse video (5), the application keypad (66), the first focus report
/// (1004), the saved cursor (1048) and the reports of a changed color scheme (2031). The
/// alternate screens without a saved cursor (47, 1047), which the engine lacks too, are among
/// the tracked ones.
const ENGINE_PRIVATE_MODES: [u16; 5] = [5, 66, 1004, 1048, 2031];
/// Private modes the engine has and xterm.js does not, which the engine is never told to switch
/// on (the emulator answers DECRQM itself, and reports them as unknown): DECLRMM (69, left and right margins: with it on,
/// `CSI s` would set margins instead of saving the cursor) and grapheme clustering (2027: a
/// character keeps the width `wcwidth` gives it, as in xterm.js with Unicode 11 widths).
const WITHHELD_PRIVATE_MODES: [u16; 2] = [69, 2027];
/// U+00AD in UTF-8.
const SOFT_HYPHEN: [u8; 2] = [0xc2, 0xad];
/// A DECRQSS or XTGETTCAP request longer than this is dropped.
const MAX_DCS_QUERY: usize = 256;
/// A CSI sequence longer than this passes through as is instead of being buffered further.
const MAX_CSI: usize = 4096;
/// A CSI sequence with no more parameter bytes than this, and all of it in one write, is read
/// in one go.
const FAST_CSI: usize = 64;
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
    picture: Option<Picture>,
    /// The bytes being passed on are such a string's ([`Segment::PictureBytes`]).
    own: bool,
    /// The last thing the terminal did was print a character. REP (`CSI Ps b`) repeats that
    /// character only then: xterm.js forgets it with every control character and every
    /// sequence, the engine keeps it.
    printed: bool,
    /// The start of a UTF-8 sequence that the end of a write cut off.
    partial: Vec<u8>,
    /// Where a string that is passed on stands (see [`Opening`]).
    opening: Opening,
    /// How the control sequence under way began (see [`Entry`]).
    entry: Entry,
    /// Whether a character was the one printed last when the OSC under way began.
    before_osc: bool,
    /// The escape read last can begin a control sequence the short way (see [`Entry`]): it
    /// came in this write, outside an OSC, DCS or APC string, and nothing came after it.
    escaped: bool,
    /// The write being taken in is not plain ASCII: it was decoded, and its text is looked at
    /// character by character.
    decoded: bool,
    /// Say where the runs of text end ([`Segment::RunEnds`]).
    runs: bool,
    out: Vec<Segment>,
    bytes: Vec<u8>,
}

impl Default for StreamFilter {
    fn default() -> Self {
        Self {
            state: State::Ground,
            pending: Vec::new(),
            osc_code: 0,
            picture: None,
            own: false,
            printed: false,
            partial: Vec::new(),
            opening: Opening::Data,
            entry: Entry::Table,
            before_osc: false,
            escaped: false,
            decoded: false,
            runs: false,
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
            let bytes = std::mem::take(&mut self.bytes);
            self.out.push(if self.own {
                Segment::PictureBytes(bytes)
            } else {
                Segment::Bytes(bytes)
            });
        }
    }

    /// A string that can carry a picture begins: its bytes go out apart from the rest.
    fn begin_picture(&mut self, picture: Picture) {
        self.flush_bytes();
        self.own = true;
        self.picture = Some(picture);
    }

    /// The bytes after this are no such string's.
    fn end_picture(&mut self) {
        if self.own {
            self.flush_bytes();
            self.own = false;
        }
    }

    fn push(&mut self, segment: Segment) {
        self.flush_bytes();
        self.out.push(segment);
    }

    /// A string that was passed on is over.
    fn end_string(&mut self) {
        self.state = State::Ground;
        self.opening = Opening::Data;
        if let Some(picture) = self.picture.take() {
            self.push(Segment::Picture(picture));
        }
        self.end_picture();
    }

    /// Filter one read; returns the segments that are complete.
    /// Whether the next write is to come out with the ends of its runs of text marked. The
    /// emulator asks for it while autowrap may be off, where xterm.js treats the character a
    /// run starts with differently from those inside it; the filter goes on by itself from
    /// the sequence that switches autowrap off to the end of that write.
    /// Whether a character is the one printed last still: REP repeats it, and one without a
    /// width joins it.
    pub fn joins(&self) -> bool {
        self.printed
    }

    pub fn mind_runs(&mut self, on: bool) {
        self.runs = on;
    }

    /// Whether a write is text and nothing else, which the emulator can hand to the engine as
    /// it is: what `feed` would give back is these bytes in one piece. Most of what a program
    /// prints in bulk is such writes, and they are neither copied nor walked through.
    pub fn passes(&mut self, input: &[u8]) -> bool {
        let plain = self.state == State::Ground
            && !self.runs
            && self.partial.is_empty()
            && ascii(input)
            && memchr::memchr(0x1b, input).is_none();
        if plain {
            self.printed_by(input);
        }
        plain
    }

    pub fn feed(&mut self, input: &[u8]) -> Vec<Segment> {
        // What xterm.js reads in one go, it reads within one write.
        self.escaped = false;
        if self.entry == Entry::Fast {
            self.entry = Entry::Table;
        }
        let mut begun = 0;
        if !self.partial.is_empty() {
            // The character the write before ended in the middle of, with what can continue it.
            begun = input
                .iter()
                .position(|byte| !(0x80..0xc0).contains(byte))
                .unwrap_or(input.len());
            self.take_encoded(&input[..begun], begun == input.len());
        }
        self.take(&input[begun..]);
        // Bytes passed through so far go out now; a partial sequence stays pending.
        self.flush_bytes();
        std::mem::take(&mut self.out)
    }

    /// A piece of a write that is not plain ASCII, read as xterm.js reads UTF-8 (see
    /// `decode`) and then taken as any other. Only these pieces are read so: most of what a
    /// terminal is sent is ASCII, which needs no reading. A piece ends where the write does
    /// (`last`) or before an ASCII byte, so no character lies across two of them.
    fn take_encoded(&mut self, piece: &[u8], last: bool) {
        self.decoded = true;
        if self.partial.is_empty() && std::str::from_utf8(piece).is_ok() && !rewritten(piece) {
            // It is what reading it would give.
            self.take(piece);
        } else {
            let text = self.decode(piece, last);
            self.take(&text);
        }
        self.decoded = false;
    }

    /// Read bytes as xterm.js reads UTF-8: bytes that are no UTF-8 are left out, a sequence
    /// the write ends in the middle of (`last`: these are its last bytes) waits for the next
    /// write, and a byte order mark is no character. The C1 controls become one byte each
    /// (see [`c1`]). What comes back is UTF-8 but for those.
    fn decode(&mut self, input: &[u8], last: bool) -> Vec<u8> {
        let joined;
        let bytes = if self.partial.is_empty() {
            input
        } else {
            let mut all = std::mem::take(&mut self.partial);
            all.extend_from_slice(input);
            joined = all;
            &joined[..]
        };
        let mut text = Vec::with_capacity(bytes.len());
        let mut rest = bytes;
        loop {
            match std::str::from_utf8(rest) {
                Ok(valid) => {
                    push_decoded(&mut text, valid.as_bytes());
                    break;
                }
                Err(error) => {
                    let (valid, after) = rest.split_at(error.valid_up_to());
                    push_decoded(&mut text, valid);
                    match error.error_len() {
                        Some(length) => rest = &after[length..],
                        None => {
                            // Before a byte that does not go on with it, it is no UTF-8.
                            if last {
                                self.partial = after.to_vec();
                            }
                            break;
                        }
                    }
                }
            }
        }
        text
    }

    fn take(&mut self, input: &[u8]) {
        let mut index = 0;
        // Where the next byte is that is not ASCII. What was read as UTF-8 already is not
        // looked at again.
        let mut high = if self.decoded {
            usize::MAX
        } else {
            next_high(input, 0)
        };
        while index < input.len() {
            // Text and the payloads of strings passed through are copied in runs up to the next
            // byte that can change the state; only those bytes go through `step`.
            let rest = &input[index..];
            let run = match self.state {
                // Every control character ends a run of text, and so does DEL.
                State::Ground if self.runs => Some(
                    rest.iter()
                        .position(|byte| *byte < 0x20 || *byte == 0x7f || *byte >= c1::FIRST)
                        .unwrap_or(rest.len()),
                ),
                State::Ground if self.decoded => Some(
                    rest.iter()
                        .position(|byte| *byte == 0x1b || *byte >= c1::FIRST)
                        .unwrap_or(rest.len()),
                ),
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
                // Byte by byte until the string has begun in earnest.
                State::StringPass if self.opening != Opening::Data => None,
                State::StringPass if !self.decoded => {
                    Some(memchr::memchr3(0x1b, 0x18, 0x1a, rest).unwrap_or(rest.len()))
                }
                State::StringPass => Some(
                    rest.iter()
                        .position(|byte| matches!(byte, 0x1b | 0x18 | 0x1a | c1::FIRST..))
                        .unwrap_or(rest.len()),
                ),
                State::OscPass | State::OscPayload => Some(
                    rest.iter()
                        .position(|byte| matches!(byte, 0x07 | 0x1b | 0x18 | 0x1a | c1::FIRST..))
                        .unwrap_or(rest.len()),
                ),
                _ => None,
            };
            if let Some(run) = run
                && run > 0
            {
                index += run;
                if index <= high {
                    self.take_run(&rest[..run]);
                } else {
                    self.take_encoded(&rest[..run], index == input.len());
                    high = next_high(input, index);
                }
                continue;
            }
            // A whole control sequence, which most are: `finish_csi` without the steps to it.
            if self.state == State::Ground
                && let [0x1b, b'[', after @ ..] = rest
                && let Some(body) = after
                    .iter()
                    .take(FAST_CSI)
                    .position(|byte| !(0x20..=0x3f).contains(byte))
                && (0x40..=0x7e).contains(&after[body])
            {
                self.finish_csi(&rest[..body + 3]);
                index += body + 3;
                if self.runs {
                    self.push(Segment::RunEnds);
                }
                continue;
            }
            if index == high {
                // Outside a run: the bytes up to the next ASCII one.
                let more = rest
                    .iter()
                    .position(|byte| *byte < 0x80)
                    .unwrap_or(rest.len());
                index += more;
                self.take_encoded(&rest[..more], index == input.len());
                high = next_high(input, index);
                continue;
            }
            let byte = input[index];
            if self.decoded && (0x80..c1::FIRST).contains(&byte) {
                let length = match byte {
                    ..0xe0 => 2,
                    0xe0..0xf0 => 3,
                    _ => 4,
                };
                let end = (index + length).min(input.len());
                self.character(&input[index..end]);
                index = end;
            } else {
                self.step(byte);
                index += 1;
            }
            if self.runs && self.state == State::Ground {
                self.push(Segment::RunEnds);
            }
        }
    }

    /// Bytes that cannot change the state (see `feed`), as `step` would take them one by one.
    fn take_run(&mut self, run: &[u8]) {
        match self.state {
            State::Ground if self.decoded => self.take_text(run),
            State::Ground => {
                self.bytes.extend_from_slice(run);
                self.printed_by(run);
            }
            State::StringPass | State::OscPass => self.bytes.extend_from_slice(run),
            State::Csi if self.entry == Entry::Table && self.pending.len() > 2 => {
                self.pending.extend_from_slice(run);
            }
            State::OscPayload => {
                let room = MAX_OSC_PAYLOAD.saturating_sub(self.pending.len());
                self.pending.extend_from_slice(&run[..run.len().min(room)]);
            }
            _ => run.iter().for_each(|&byte| self.step(byte)),
        }
    }

    /// Whether the last of these bytes of text was printed: DEL is neither printed nor acted
    /// on, and after a control no character is the one before.
    fn printed_by(&mut self, text: &[u8]) {
        if let Some(&last) = text.iter().rev().find(|byte| **byte != 0x7f) {
            self.printed = last >= 0x20;
        }
    }

    /// Text of a decoded write, with no escape and no C1 control in it. A soft hyphen is no
    /// character to xterm.js, and a character without a width joins the one printed right
    /// before it or else stands alone, which the engine cannot tell: that one goes out by
    /// itself.
    fn take_text(&mut self, text: &[u8]) {
        let mut passed = 0;
        let mut index = 0;
        while index < text.len() {
            let Some(found) = text[index..].iter().position(|byte| *byte >= 0x80) else {
                self.printed_by(&text[index..]);
                break;
            };
            self.printed_by(&text[index..index + found]);
            index += found;
            let length = match text[index] {
                ..0xe0 => 2,
                0xe0..0xf0 => 3,
                _ => 4,
            };
            let end = (index + length).min(text.len());
            let character = &text[index..end];
            if character == SOFT_HYPHEN {
                self.bytes.extend_from_slice(&text[passed..index]);
                passed = end;
                // The first of a run that holds nothing else.
                let ends =
                    |byte: Option<&u8>| byte.is_none_or(|byte| *byte < 0x20 || *byte == 0x7f);
                let after = text[end..]
                    .chunks(2)
                    .position(|pair| pair != SOFT_HYPHEN)
                    .map_or(text.len(), |pairs| end + pairs * 2);
                if ends(index.checked_sub(1).and_then(|before| text.get(before)))
                    && ends(text.get(after))
                {
                    self.push(Segment::Touch);
                }
            } else if !self.printed {
                let alone = std::str::from_utf8(character)
                    .ok()
                    .and_then(|character| character.chars().next())
                    .filter(|character| crate::engine::zero_width(*character));
                match alone {
                    Some(character) => {
                        self.bytes.extend_from_slice(&text[passed..index]);
                        passed = end;
                        self.push(Segment::Unjoined(character));
                    }
                    None => self.printed = true,
                }
            }
            index = end;
        }
        self.bytes.extend_from_slice(&text[passed..]);
    }

    /// A C1 control. xterm.js acts on one in any state: what was begun is dropped, and the
    /// control starts its sequence or string, or ends one, or is IND, NEL or HTS.
    fn control(&mut self, control: u8) {
        if control == c1::ST {
            match self.state {
                // Nothing to end, and nothing changes: not even which character is the one
                // before.
                State::Ground => {}
                State::OscCode | State::OscPayload | State::OscPass => {
                    self.step(0x1b);
                    self.step(b'\\');
                }
                State::StringPass | State::DcsQuery => {
                    // Only a string that had begun says, where it ends, that no character
                    // is the one printed last.
                    let begun = match self.state {
                        State::StringPass => self.opening == Opening::Data,
                        _ => self.pending.len() > 1,
                    };
                    let printed = self.printed && !begun;
                    self.step(0x1b);
                    self.step(b'\\');
                    self.printed = printed;
                }
                State::OscEscape => self.step(b'\\'),
                // The escape has ended the string, and ST after it is passed over.
                State::StringEscape | State::DcsQueryEscape => {
                    let printed = self.printed;
                    self.step(b'\\');
                    self.printed = printed;
                }
                _ => self.abandon(),
            }
            return;
        }
        let dropped = matches!(
            self.state,
            State::OscCode | State::OscPayload | State::OscPass
        );
        self.abandon();
        if dropped {
            self.printed = self.before_osc;
        }
        let start = |filter: &mut Self, byte| {
            filter.escaped = false;
            filter.state = State::Escape;
            filter.pending.clear();
            filter.pending.push(0x1b);
            filter.step(byte);
        };
        match control {
            c1::CSI => start(self, b'['),
            c1::DCS => start(self, b'P'),
            c1::OSC => start(self, b']'),
            c1::SOS => start(self, b'X'),
            c1::PM => start(self, b'^'),
            c1::APC => start(self, b'_'),
            c1::IND | c1::NEL | c1::HTS => {
                self.printed = false;
                self.bytes.push(0x1b);
                self.bytes.push(match control {
                    c1::IND => b'D',
                    c1::NEL => b'E',
                    _ => b'H',
                });
            }
            _ => self.printed = false,
        }
    }

    /// Drop a sequence or string that was begun. What the engine was given of it already, it
    /// is told to drop as well.
    fn abandon(&mut self) {
        match self.state {
            State::Ground => return,
            State::OscPass | State::StringPass | State::StringEscape => self.bytes.push(0x18),
            _ => {}
        }
        self.pending.clear();
        self.picture = None;
        self.end_picture();
        self.state = State::Ground;
        self.opening = Opening::Data;
    }

    /// A character that is not ASCII where it is neither text nor the data of a string. To
    /// xterm.js's parser that is an error: the character is dropped, and with it the
    /// sequence or the string it came in the middle of, and nothing else changes (the
    /// character printed last is still that). In a sequence or string that is being passed
    /// over it is passed over too; in an OSC, and in a string past its start, it is data.
    fn character(&mut self, bytes: &[u8]) {
        match self.state {
            State::Ground | State::OscCode | State::OscPayload | State::OscPass => {
                bytes.iter().for_each(|&byte| self.step(byte));
            }
            State::StringPass if self.opening == Opening::Data => {
                self.bytes.extend_from_slice(bytes);
            }
            // A request past its `q`.
            State::DcsQuery if self.pending.len() > 1 => {
                bytes.iter().for_each(|&byte| self.step(byte));
            }
            State::StringPass if self.opening == Opening::DcsIgnore => {}
            State::Csi if self.entry == Entry::Dead || csi_ignored(&self.pending[2..]) => {}
            // The escape before it has ended the string.
            State::OscEscape => self.finish_osc(),
            State::DcsQueryEscape => self.finish_dcs_query(),
            State::StringEscape => {
                self.end_string();
                self.bytes.push(0x18);
            }
            _ => self.abandon(),
        }
    }

    fn step(&mut self, byte: u8) {
        if byte >= c1::FIRST {
            // Only a decoded write has such bytes.
            return self.control(byte);
        }
        if byte == 0x1b {
            self.escaped = match self.state {
                State::Ground | State::Escape | State::EscapeIntermediate | State::Csi => true,
                State::StringPass => self.opening == Opening::SosPm,
                _ => false,
            };
        } else if self.state == State::Escape && byte != b'[' {
            self.escaped = false;
        }
        if self.state == State::Csi && self.entry == Entry::Fast {
            // Whatever this byte is, xterm.js has read past the place of the marker with it;
            // the marker itself is read below as the first byte it is.
            self.entry = Entry::Past;
            if matches!(byte, 0x3c..=0x3f) && self.pending.len() == 2 {
                self.pending.push(byte);
                return;
            }
        }
        match self.state {
            State::Ground => {
                if byte == 0x1b {
                    self.state = State::Escape;
                    self.pending.clear();
                    self.pending.push(byte);
                } else {
                    self.bytes.push(byte);
                    if byte != 0x7f {
                        self.printed = byte >= 0x20;
                    }
                }
            }
            State::Escape => match byte {
                // DEL is passed over, and the escape goes on.
                0x7f => {}
                // A control acts at once, and the escape goes on; CAN and SUB end it.
                0x00..=0x1a | 0x1c..=0x1f => {
                    self.printed = false;
                    self.bytes.push(byte);
                    if matches!(byte, 0x18 | 0x1a) {
                        self.pending.clear();
                        self.state = State::Ground;
                    }
                }
                // ESC ESC: the escape starts again.
                0x1b => {}
                b'[' => {
                    self.pending.push(byte);
                    self.state = State::Csi;
                    self.entry = if self.escaped {
                        Entry::Fast
                    } else {
                        Entry::Table
                    };
                }
                b']' => {
                    // Where the string ends, no character is the last one printed any more.
                    // It need not end: the one byte of CSI and its like drop it as it is.
                    self.before_osc = self.printed;
                    self.printed = false;
                    self.pending.push(byte);
                    self.osc_code = 0;
                    self.state = State::OscCode;
                }
                b'P' => {
                    self.pending.push(byte);
                    self.state = State::DcsStart;
                }
                b'_' | b'^' | b'X' => {
                    // Nothing comes of an SOS or PM string in xterm.js, whatever is in it,
                    // and it ends where an escape or CAN or SUB does: so it stops here, and
                    // the engine, to which BEL ends one, is given none of it.
                    self.opening = Opening::SosPm;
                    if byte == b'_' {
                        self.opening = Opening::Apc;
                        self.begin_picture(Picture::Kitty);
                        self.bytes.extend_from_slice(&self.pending);
                        self.bytes.push(byte);
                    }
                    self.pending.clear();
                    self.state = State::StringPass;
                }
                // Intermediates (ESC ( B, ESC # 8, …) take a final byte.
                0x20..=0x2f => {
                    self.pending.push(byte);
                    self.state = State::EscapeIntermediate;
                }
                _ => {
                    // After any sequence no character is the last one printed.
                    self.printed = false;
                    self.pending.clear();
                    self.state = State::Ground;
                    match byte {
                        b'c' => {
                            self.bytes.extend_from_slice(b"\x1bc");
                            self.push(Segment::Reset { hard: true });
                        }
                        b'7' | b'8' => {
                            self.bytes.push(0x1b);
                            self.bytes.push(byte);
                            self.push(if byte == b'7' {
                                Segment::CursorSaved
                            } else {
                                Segment::CursorRestored
                            });
                        }
                        // IND, NEL, HTS, RI and the keypad's two modes are the engine's.
                        b'D' | b'E' | b'H' | b'M' | b'=' | b'>' => {
                            self.bytes.push(0x1b);
                            self.bytes.push(byte);
                        }
                        // LS2, LS3 and the three that shift a set in on the right, which
                        // xterm.js takes for the same.
                        b'n' | b'}' => self.push(Segment::Charset(CharsetChange::Shift(2))),
                        b'o' | b'|' => self.push(Segment::Charset(CharsetChange::Shift(3))),
                        b'~' => self.push(Segment::Charset(CharsetChange::Shift(1))),
                        // xterm.js has no other, whatever the engine would do with one
                        // (DECBI, DECFI, SPA, EPA, DECID).
                        _ => {}
                    }
                }
            },
            State::EscapeIntermediate => match byte {
                0x7f => {}
                0x1b => {
                    self.state = State::Escape;
                    self.pending.clear();
                    self.pending.push(byte);
                }
                // Controls act at once and leave the sequence open; CAN and SUB end it.
                0x00..=0x1f => {
                    self.printed = false;
                    self.bytes.push(byte);
                    if matches!(byte, 0x18 | 0x1a) {
                        self.pending.clear();
                        self.state = State::Ground;
                    }
                }
                // More intermediates: no sequence xterm.js knows has two, so the third byte
                // is as good as any number of them.
                0x20..=0x2f => {
                    if self.pending.len() < 3 {
                        self.pending.push(byte);
                    }
                }
                _ => {
                    self.printed = false;
                    let intermediate = (self.pending.len() == 2).then(|| self.pending[1]);
                    self.pending.clear();
                    self.state = State::Ground;
                    match (intermediate, byte) {
                        // DECALN, and the two sets the engine knows in the four places it
                        // knows.
                        (Some(b'#'), b'8') | (Some(b'(' | b')' | b'*' | b'+'), b'B' | b'0') => {
                            self.bytes.extend_from_slice(&[
                                0x1b,
                                intermediate.unwrap_or(b'('),
                                byte,
                            ]);
                        }
                        (Some(b'%'), b'@' | b'G') => {
                            self.push(Segment::Charset(CharsetChange::Default));
                        }
                        (Some(place @ (b'(' | b')' | b'*' | b'+' | b'-' | b'.')), set)
                            if CHARSET_FLAGS.contains(&set) =>
                        {
                            let slot = match place {
                                b'(' => 0,
                                b')' | b'-' => 1,
                                b'*' | b'.' => 2,
                                _ => 3,
                            };
                            self.push(Segment::Charset(CharsetChange::Designate { slot, set }));
                        }
                        _ => {}
                    }
                }
            },
            State::Csi => match byte {
                0x40..=0x7e => {
                    self.state = State::Ground;
                    if self.entry == Entry::Dead {
                        // And the character printed last is still that.
                        self.pending.clear();
                        return;
                    }
                    self.pending.push(byte);
                    // The buffer goes back afterwards, so its capacity is reused.
                    let sequence = std::mem::take(&mut self.pending);
                    self.finish_csi(&sequence);
                    self.pending = sequence;
                    self.pending.clear();
                }
                // A new escape starts, and nothing comes of this sequence.
                0x1b => {
                    self.pending.clear();
                    self.pending.push(0x1b);
                    self.state = State::Escape;
                }
                // A private marker has its place right after `ESC [`. After a control or
                // DEL it still has it where xterm.js goes by its table (see `Entry`).
                0x3c..=0x3f if self.pending.len() == 2 && self.entry == Entry::Past => {
                    self.entry = Entry::Dead;
                }
                // A control acts at once, and the sequence goes on; CAN and SUB end it.
                0x00..=0x1f => {
                    self.printed = false;
                    self.bytes.push(byte);
                    if matches!(byte, 0x18 | 0x1a) {
                        self.pending.clear();
                        self.state = State::Ground;
                    }
                }
                0x7f => {}
                _ => {
                    self.pending.push(byte);
                    if self.pending.len() > MAX_CSI {
                        // An absurdly long one passes through as is.
                        self.printed = false;
                        let sequence = std::mem::take(&mut self.pending);
                        self.bytes.extend_from_slice(&sequence);
                        self.state = State::Ground;
                    }
                }
            },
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
                    if self.osc_code == 1337 {
                        self.begin_picture(Picture::Iterm);
                    }
                    self.bytes.extend_from_slice(&self.pending);
                    self.pending.clear();
                    self.state = State::OscPass;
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
                if self.opening != Opening::SosPm {
                    self.bytes.push(byte);
                }
                if self.opening != Opening::Data {
                    self.opening = self.opening.after(byte);
                }
                match byte {
                    0x1b => {
                        // The end of a string that had begun; of one that had not, or of
                        // SOS and PM, nothing comes but the escape.
                        if self.opening == Opening::Data {
                            self.printed = false;
                        }
                        self.state = State::StringEscape;
                    }
                    0x18 | 0x1a => {
                        self.printed = false;
                        self.end_string();
                    }
                    _ => {}
                }
            }
            State::StringEscape => {
                let passed = self.opening != Opening::SosPm;
                if byte == b'\\' {
                    self.printed = false;
                    if passed {
                        self.bytes.push(byte);
                    }
                    self.end_string();
                } else {
                    // ESC ends the string and starts a new sequence, which the engine is
                    // given whole or not at all: so it is told to drop the escape it has.
                    if passed {
                        self.bytes.push(0x18);
                    }
                    self.end_string();
                    self.state = State::Escape;
                    self.pending.clear();
                    self.pending.push(0x1b);
                    self.step(byte);
                }
            }
            State::DcsStart => {
                if matches!(byte, b'$' | b'+') {
                    self.pending.clear();
                    self.pending.push(byte);
                    self.state = State::DcsQuery;
                } else {
                    // Sixel and the rest: for the engine, from the introducer on.
                    self.begin_picture(Picture::Sixel);
                    self.bytes.extend_from_slice(&self.pending);
                    self.pending.clear();
                    self.state = State::StringPass;
                    self.opening = Opening::DcsEntry;
                    self.step(byte);
                }
            }
            State::DcsQuery => match byte {
                0x1b => {
                    if self.pending.len() > 1 {
                        self.printed = false;
                    }
                    self.state = State::DcsQueryEscape;
                }
                0x18 | 0x1a => {
                    self.printed = false;
                    self.pending.clear();
                    self.state = State::Ground;
                }
                _ if self.pending.len() == 1 && byte != b'q' => {
                    // Not a request after all: the string is the engine's.
                    self.begin_picture(Picture::Sixel);
                    self.bytes.extend_from_slice(b"\x1bP");
                    self.bytes.extend_from_slice(&self.pending);
                    self.pending.clear();
                    self.state = State::StringPass;
                    // After the `$` or `+`.
                    self.opening = Opening::DcsIntermediate;
                    self.step(byte);
                }
                _ => {
                    if self.pending.len() <= MAX_DCS_QUERY {
                        self.pending.push(byte);
                    }
                }
            },
            State::DcsQueryEscape => {
                self.finish_dcs_query();
                if byte == b'\\' {
                    self.printed = false;
                } else {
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
        if csi_ignored(body) {
            // Nothing comes of it, and the character printed last is still that.
            return;
        }
        let printed = std::mem::take(&mut self.printed);
        let private = body
            .first()
            .copied()
            .filter(|b| matches!(b, b'?' | b'>' | b'<' | b'='));
        let intermediates = body.iter().any(|b| (0x20..=0x2f).contains(b));
        match (private, intermediates, final_byte) {
            // REP with no character printed right before it repeats nothing.
            (None, false, b'b') => {
                if printed {
                    let count = parse_first_param(body).unwrap_or(1).clamp(1, 0xffff) as u16;
                    self.push(Segment::Repeat(count));
                }
            }
            (None, true, b'@' | b'A')
                if body.last() == Some(&b' ')
                    && !body[..body.len() - 1]
                        .iter()
                        .any(|b| (0x20..=0x2f).contains(b)) =>
            {
                let count = parse_first_param(&body[..body.len() - 1])
                    .unwrap_or(1)
                    .clamp(1, 0xffff) as u16;
                self.push(Segment::ShiftColumns {
                    count,
                    left: final_byte == b'@',
                });
            }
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
            (None, false, b'J') if matches!(parse_first_param(body), Some(0 | 1)) => {
                self.push(Segment::Erase {
                    above: parse_first_param(body) == Some(1),
                })
            }
            // DECSED 2: with `scrollOnEraseInDisplay` xterm.js scrolls the screen away for it
            // as for ED 2, protected cells and all.
            (Some(b'?'), false, b'J') if parse_first_param(&body[1..]) == Some(2) => {
                self.push(Segment::EraseDisplay)
            }
            (None, false, b'Z') => {
                let count = parse_first_param(body).unwrap_or(1).clamp(1, 0xffff) as u16;
                self.push(Segment::BackTab(count))
            }
            (None, false, b'e') => {
                let count = parse_first_param(body).unwrap_or(1).clamp(1, 0xffff) as u16;
                self.push(Segment::RowsDown(count))
            }
            (None, false, b'S' | b'M') => {
                let count = parse_first_param(body).unwrap_or(1).clamp(1, 0xffff) as u16;
                self.push(Segment::ScrollUp {
                    count,
                    at_cursor: final_byte == b'M',
                })
            }
            // What the terminal is: xterm.js answers a request without a parameter or with 0,
            // and no other.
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
            (Some(b'?'), false, b'n') if parse_first_param(&body[1..]) == Some(6) => {
                self.push(Segment::Query(Query::CursorPosition))
            }
            (Some(b'?'), false, b'n') if parse_first_param(&body[1..]) == Some(996) => {
                self.push(Segment::Query(Query::ColorScheme))
            }
            (Some(b'?'), true, b'p') if body.last() == Some(&b'$') => {
                let mode = parse_first_param(&body[1..body.len() - 1]).unwrap_or(0);
                self.push(Segment::Query(Query::Mode {
                    private: true,
                    mode,
                }))
            }
            (None, true, b'p') if body.last() == Some(&b'$') => {
                let mode = parse_first_param(&body[..body.len() - 1]).unwrap_or(0);
                self.push(Segment::Query(Query::Mode {
                    private: false,
                    mode,
                }))
            }
            (Some(b'?'), false, b'h' | b'l') => {
                let modes: Vec<u16> = body[1..]
                    .split(|b| *b == b';')
                    .filter_map(|p| std::str::from_utf8(p).ok()?.parse::<u16>().ok())
                    .collect();
                let tracked = |mode: &u16| {
                    TRACKED_PRIVATE_MODES.contains(mode) || ENGINE_PRIVATE_MODES.contains(mode)
                };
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
                if final_byte == b'l' && modes.contains(&7) {
                    // Without autowrap the runs of text matter (see `mind_runs`).
                    self.runs = true;
                }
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
            (Some(b'?'), false, b'S') => {
                let params = body[1..]
                    .split(|b| *b == b';')
                    .map(|param| {
                        param.iter().take_while(|b| b.is_ascii_digit()).fold(
                            0u32,
                            |value, digit| {
                                value
                                    .saturating_mul(10)
                                    .saturating_add(u32::from(digit - b'0'))
                            },
                        )
                    })
                    .collect();
                self.push(Segment::Graphics(params));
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
            (None, false, b's' | b'u') => {
                self.bytes.extend_from_slice(sequence);
                self.push(if final_byte == b's' {
                    Segment::CursorSaved
                } else {
                    Segment::CursorRestored
                });
            }
            // DECSTR, which the engine does not have.
            (None, true, b'p')
                if body.last() == Some(&b'!')
                    && !body[..body.len() - 1]
                        .iter()
                        .any(|b| (0x20..=0x2f).contains(b)) =>
            {
                self.push(Segment::Reset { hard: false });
            }
            // SD by its other name, which the engine does not know.
            (None, false, b'^') => {
                self.bytes
                    .extend_from_slice(&sequence[..sequence.len() - 1]);
                self.bytes.push(b'T');
            }
            _ => {
                // The engine knows sequences xterm.js has no handler for; nothing comes of
                // those.
                if csi_known(private, intermediates, body, final_byte) {
                    self.bytes.extend_from_slice(sequence);
                }
            }
        }
    }
}

/// Whether xterm.js has a handler for a control sequence with this private marker, these
/// intermediate bytes and this final byte (the handlers `InputHandler` registers, and the
/// color stack this terminal has besides).
fn csi_known(private: Option<u8>, intermediates: bool, body: &[u8], final_byte: u8) -> bool {
    if !intermediates {
        return match private {
            None => matches!(
                final_byte,
                b'@'..=b'M'
                    | b'P'
                    | b'S'
                    | b'T'
                    | b'X'
                    | b'Z'
                    | b'`'..=b'h'
                    | b'l'
                    | b'm'
                    | b'n'
                    | b'r'..=b'u'
            ),
            Some(b'?') => matches!(final_byte, b'J' | b'K' | b'S' | b'h' | b'l' | b'n' | b'u'),
            Some(b'>') => matches!(final_byte, b'c' | b'q' | b'u'),
            Some(_) => final_byte == b'u',
        };
    }
    let from = body
        .iter()
        .position(|byte| (0x20..=0x2f).contains(byte))
        .unwrap_or(body.len());
    matches!(
        (private, &body[from..], final_byte),
        (None, b" ", b'@' | b'A' | b'q')
            | (None, b"!", b'p')
            | (None, b"'", b'}' | b'~')
            | (None, b"\"", b'q')
            | (None | Some(b'?'), b"$", b'p')
            | (None, b"#", b'P' | b'Q' | b'R')
    )
}

/// Copy decoded text, with each C1 control as its one byte and without byte order marks.
/// Where the first byte from `from` on is that is not ASCII, or the length where none is.
fn next_high(input: &[u8], from: usize) -> usize {
    let rest = &input[from..];
    if rest.is_ascii() {
        return input.len();
    }
    let mut at = 0;
    while rest.len() - at >= 32 && rest[at..at + 32].is_ascii() {
        at += 32;
    }
    let within = rest[at..].iter().position(|byte| *byte >= 0x80);
    from + at + within.unwrap_or(rest.len() - at)
}

/// Whether `push_decoded` changes this text: it holds a C1 control or a byte order mark.
fn rewritten(text: &[u8]) -> bool {
    let mut index = 0;
    while let Some(found) = memchr::memchr2(0xc2, 0xef, &text[index..]) {
        let at = index + found;
        if matches!(text[at..], [0xc2, 0x80..=0x9f, ..] | [0xef, 0xbb, 0xbf, ..]) {
            return true;
        }
        index = at + 1;
    }
    false
}

/// Whether all of these bytes are ASCII. Every write is asked, so it is asked in the fewest
/// steps: eight words at a time, with no way out before the end, which a write that is not
/// ASCII does not need to be fast.
fn ascii(bytes: &[u8]) -> bool {
    let (blocks, rest) = bytes.as_chunks::<64>();
    let mut high = [0u64; 8];
    for block in blocks {
        let (words, _) = block.as_chunks::<8>();
        for (high, word) in high.iter_mut().zip(words) {
            *high |= u64::from_ne_bytes(*word);
        }
    }
    let rest = rest.iter().fold(0u8, |all, byte| all | byte);
    let high = high.iter().fold(0, |all, word| all | word);
    high & 0x8080_8080_8080_8080 == 0 && rest < 0x80
}

fn push_decoded(out: &mut Vec<u8>, text: &[u8]) {
    let mut passed = 0;
    let mut index = 0;
    // Both are first bytes only: no second or later byte of a character is that high.
    while let Some(found) = memchr::memchr2(0xc2, 0xef, &text[index..]) {
        let at = index + found;
        match text[at..] {
            [0xc2, second @ 0x80..=0x9f, ..] => {
                out.extend_from_slice(&text[passed..at]);
                out.push(c1::of(second));
                passed = at + 2;
                index = passed;
            }
            [0xef, 0xbb, 0xbf, ..] => {
                out.extend_from_slice(&text[passed..at]);
                passed = at + 3;
                index = passed;
            }
            _ => index = at + 1,
        }
    }
    out.extend_from_slice(&text[passed..]);
}

fn parse_first_param(body: &[u8]) -> Option<u32> {
    // What follows a colon belongs to the parameter without being its value.
    let first = body.split(|b| matches!(b, b';' | b':')).next()?;
    if first.is_empty() {
        return Some(0);
    }
    std::str::from_utf8(first).ok()?.parse().ok()
}

/// Whether `rewrite_sgr` would change an SGR body: nearly every SGR passes through unchanged.
/// What the engine reads differently from xterm.js is SGR 21, and it has no overline (SGR 53
/// and 55).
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

#[cfg(test)]
mod tests {
    use super::*;

    /// An SGR code the filter spells differently for the engine, and what it becomes.
    const REWRITTEN: (&str, &str) = ("21", "4:2");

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
                (Some(Segment::PictureBytes(previous)), Segment::PictureBytes(next)) => {
                    previous.extend(next);
                }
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
    /// is told where the string ends.
    fn string_then(string: &str, picture: Picture, rest: &str) -> Vec<Segment> {
        let mut segments = vec![
            Segment::PictureBytes(string.as_bytes().to_vec()),
            Segment::Picture(picture),
        ];
        if !rest.is_empty() {
            segments.push(bytes(rest));
        }
        segments
    }

    #[test]
    fn passes_other_osc_and_string_sequences_untouched() {
        let title = "\x1b]0;my title\x07x";
        assert_eq!(run(&[title.as_bytes()]), [bytes(title)]);
        let kitty = "\x1b_Ga=T,f=100;iVBORw0KGgo=\x1b\\";
        let sent = format!("{kitty}y");
        assert_eq!(
            run(&[&sent.as_bytes()[..10], &sent.as_bytes()[10..]]),
            string_then(kitty, Picture::Kitty, "y")
        );
        for file in [
            "\x1b]1337;File=inline=1:iVBORw0KGgo=\x07",
            "\x1b]1337;File=inline=1:iVBORw0KGgo=\x1b\\",
        ] {
            let sent = format!("{file}y");
            assert_eq!(
                run(&[sent.as_bytes()]),
                string_then(file, Picture::Iterm, "y")
            );
            let (head, tail) = sent.as_bytes().split_at(file.len() - 1);
            assert_eq!(run(&[head, tail]), string_then(file, Picture::Iterm, "y"));
        }
        // Nothing comes of a privacy message or a start of string, and BEL does not end one.
        let other = "\x1b^note\x1b\\\x1bXno\x07te\x1b\\y";
        assert_eq!(run(&[other.as_bytes()]), [bytes("y")]);
        let hyperlink = "\x1b]8;;https://example.com\x1b\\link\x1b]8;;\x1b\\";
        assert_eq!(run(&[hyperlink.as_bytes()]), [bytes(hyperlink)]);
    }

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
        for kept in ["\x1b[1;37;40m", "\x1b[38;5;7m\x1b[48:5:0m", "\x1b[38:5:21m"] {
            assert_eq!(run(&[kept.as_bytes()]), [bytes(kept)]);
        }
        // XTMODKEYS is no SGR, and xterm.js has no handler for it: nothing comes of it.
        assert_eq!(run(&[b"\x1b[>4;1m"]), []);
    }

    #[test]
    fn reports_erase_display_resets_and_private_modes() {
        assert_eq!(
            run(&[b"x\x1b[2Jy"]),
            [bytes("x"), Segment::EraseDisplay, bytes("y")]
        );
        assert_eq!(
            run(&[b"\x1b[J\x1b[3J"]),
            [Segment::Erase { above: false }, bytes("\x1b[3J")]
        );
        assert_eq!(
            run(&[b"\x1bc"]),
            [bytes("\x1bc"), Segment::Reset { hard: true }]
        );
        // DECSTR is the emulator's to do: the engine does not have it.
        assert_eq!(run(&[b"\x1b[!p"]), [Segment::Reset { hard: false }]);
        assert_eq!(
            run(&[b"\x1b[5 q"]),
            [bytes("\x1b[5 q"), Segment::CursorStyle(5)]
        );
        assert_eq!(
            run(&[b"\x1b[14t\x1b[21t"]),
            [Segment::WindowOp(vec![14]), Segment::WindowOp(vec![21])]
        );
        // The color stack is handled here and never reaches the engine; `CSI P` (DCH)
        // passes on, and nothing comes of other `#` sequences (XTPUSHSGR), which xterm.js
        // does not have.
        assert_eq!(
            run(&[b"\x1b[#P\x1b[2;3#Q\x1b[#R\x1b[2P\x1b[#{"]),
            [
                Segment::PushColors(vec![]),
                Segment::PopColors(vec![2, 3]),
                Segment::ReportColors,
                bytes("\x1b[2P"),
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
        assert_eq!(run(&[head, tail]), string_then(&sixel, Picture::Sixel, "z"));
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
                (Some(Segment::PictureBytes(previous)), Segment::PictureBytes(next)) => {
                    previous.extend(next);
                }
                (_, segment) => merged.push(segment),
            }
        }
        merged
    }

    #[test]
    fn bulk_runs_match_stepping_byte_by_byte() {
        const ALPHABET: &[u8] =
            b"\x1b\x1b\x1b[[]]??;;:0123457mhlJqtp!c P_X^\\\x07\x18\x1a\r\nab\x7f";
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
                bytes("\x1b[T\x1b[L"),
                Segment::Graphics(vec![1, 1, 0]),
            ]
        );
        // XTSMGRAPHICS with what parameters it has, a missing one being 0.
        assert_eq!(
            run(&[b"\x1b[?S\x1b[?2;1S\x1b[?1;;7S"]),
            [
                Segment::Graphics(vec![0]),
                Segment::Graphics(vec![2, 1]),
                Segment::Graphics(vec![1, 0, 7]),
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
            ]
        );
        // A request with another parameter has no answer in xterm.js, and none from the engine.
        assert_eq!(run(&[b"\x1b[1c\x1b[>1c\x1b[>2q"]), []);
        assert_eq!(
            run(&[b"\x1b[?6n\x1b[6n\x1b[?2027$p\x1b[?69$p\x1b[?25$p\x1b[4$p"]),
            [
                query(Query::CursorPosition),
                bytes("\x1b[6n"),
                query(Query::Mode {
                    private: true,
                    mode: 2027,
                }),
                query(Query::Mode {
                    private: true,
                    mode: 69,
                }),
                query(Query::Mode {
                    private: true,
                    mode: 25,
                }),
                query(Query::Mode {
                    private: false,
                    mode: 4,
                }),
            ]
        );
        // DECSTR and DECSCL end in `p` as well and are not questions; xterm.js does not have
        // the second.
        assert_eq!(
            run(&[b"\x1b[62;1\"p\x1b[!p"]),
            [Segment::Reset { hard: false }]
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
            let segments = string_then(string, Picture::Sixel, "");
            assert_eq!(run(&[string.as_bytes()]), segments);
            let (first, rest) = string.as_bytes().split_at(3);
            assert_eq!(run(&[first, rest]), segments);
        }
    }

    #[test]
    fn a_write_cut_anywhere_reads_the_same() {
        // Text of more than one byte, C1 controls, bytes that are no UTF-8, and sequences:
        // whatever a write is cut into, plain ASCII pieces included, the same comes out.
        const ALPHABET: &[&[u8]] = &[
            b"\x1b",
            b"\x1b",
            b"[",
            b"]",
            b"?",
            b";",
            b"0",
            b"1",
            b"3",
            b"7",
            b"m",
            b"h",
            b"l",
            b"J",
            b"b",
            b"e",
            b" ",
            b"@",
            b"P",
            b"X",
            b"\\",
            b"\x07",
            b"\x18",
            b"\r",
            b"\n",
            b"a",
            b"\x7f",
            "\u{e9}".as_bytes(),
            "\u{4e2d}".as_bytes(),
            "\u{1f600}".as_bytes(),
            "\u{301}".as_bytes(),
            "\u{9b}".as_bytes(),
            "\u{9c}".as_bytes(),
            "\u{9d}".as_bytes(),
            "\u{84}".as_bytes(),
            "\u{feff}".as_bytes(),
            b"\xff",
            b"\xc3",
            b"\xe4\xb8",
        ];
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = |bound: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % bound as u64) as usize
        };
        for _ in 0..3000 {
            let input: Vec<u8> = (0..next(60))
                .flat_map(|_| ALPHABET[next(ALPHABET.len())].iter().copied())
                .collect();
            let cut = next(input.len() + 1);
            let (head, tail) = input.split_at(cut);
            assert_eq!(
                run(&[head, tail]),
                run(&[&input]),
                "{:?} cut at {cut}",
                String::from_utf8_lossy(&input)
            );
        }
    }

    #[test]
    fn reads_utf8_as_xterm_js_does() {
        // Bytes that are no UTF-8 are left out, and so is a byte order mark.
        assert_eq!(run(&[b"a\xffb\xc0\x80c"]), [bytes("abc")]);
        assert_eq!(run(&["\u{feff}x\u{feff}".as_bytes()]), [bytes("x")]);
        // A character cut by the end of a write waits for the rest of it, and is left out
        // when what follows is no rest of it.
        assert_eq!(run(&[b"a\xc3", b"\xa9b"]), [bytes("a\u{e9}b")]);
        assert_eq!(run(&[b"\xe4\xb8", b"x"]), [bytes("x")]);
        assert_eq!(run(&[b"\xf0\x9f", b"\x98", b"\x80"]), [bytes("\u{1f600}")]);
    }

    #[test]
    fn takes_c1_controls_sent_as_utf8() {
        assert_eq!(run(&["a\u{9b}31mb".as_bytes()]), [bytes("a\x1b[31mb")]);
        assert_eq!(
            run(&["\u{84}\u{85}\u{88}\u{81}".as_bytes()]),
            [bytes("\x1bD\x1bE\x1bH")]
        );
        // ST ends a string, and is nothing where none is open.
        assert_eq!(
            run(&["\u{9d}0;t\u{9c}x\u{9c}y".as_bytes()]),
            [bytes("\x1b]0;t\x1b\\xy")]
        );
        assert_eq!(
            run(&["\u{9d}7;file://h/d\u{9c}".as_bytes()]),
            [Segment::Osc {
                code: 7,
                data: "file://h/d".to_string()
            }]
        );
        // One in the middle of a sequence drops what was begun.
        assert_eq!(run(&["\x1b[3\u{9b}2Cx".as_bytes()]), [bytes("\x1b[2Cx")]);
        // The questions are told apart as with ESC.
        assert_eq!(
            run(&["\u{9b}?6n".as_bytes()]),
            [Segment::Query(Query::CursorPosition)]
        );
    }

    #[test]
    fn tells_characters_without_a_width_that_stand_alone() {
        let mark = '\u{301}';
        assert_eq!(run(&["\u{301}".as_bytes()]), [Segment::Unjoined(mark)]);
        assert_eq!(
            run(&["e\u{301}\u{301}".as_bytes()]),
            [bytes("e\u{301}\u{301}")]
        );
        // After a control character or a sequence no character is the one before, and a
        // second one that stands alone has none either.
        assert_eq!(
            run(&["e\r\u{301}\u{301}x\x1b[m\u{200d}".as_bytes()]),
            [
                bytes("e\r"),
                Segment::Unjoined(mark),
                Segment::Unjoined(mark),
                bytes("x\x1b[m"),
                Segment::Unjoined('\u{200d}'),
            ]
        );
        // DEL is no character and ends nothing.
        assert_eq!(run(&["e\x7f\u{301}".as_bytes()]), [bytes("e\x7f\u{301}")]);
        // The next write goes on where the last one stopped.
        assert_eq!(run(&[b"e", "\u{301}".as_bytes()]), [bytes("e\u{301}")]);
        assert_eq!(
            run(&[b"e\n", "\u{301}".as_bytes()]),
            [bytes("e\n"), Segment::Unjoined(mark)]
        );
    }

    #[test]
    fn leaves_soft_hyphens_out_and_tells_a_run_of_them_alone() {
        assert_eq!(run(&["a\u{ad}b\u{ad}".as_bytes()]), [bytes("ab")]);
        assert_eq!(run(&["\u{ad}a".as_bytes()]), [bytes("a")]);
        assert_eq!(run(&["\u{ad}".as_bytes()]), [Segment::Touch]);
        assert_eq!(
            run(&["a\r\u{ad}\u{ad}\nb\x1b[m\u{ad}".as_bytes()]),
            [
                bytes("a\r"),
                Segment::Touch,
                bytes("\nb\x1b[m"),
                Segment::Touch
            ]
        );
        // It is no character for what joins the one before it either.
        assert_eq!(run(&["e\u{ad}\u{301}".as_bytes()]), [bytes("e\u{301}")]);
    }

    #[test]
    fn takes_what_the_engine_does_differently_or_not_at_all() {
        // REP only right after a character.
        assert_eq!(run(&[b"a\x1b[3b"]), [bytes("a"), Segment::Repeat(3)]);
        assert_eq!(run(&[b"a\x7f\x1b[b"]), [bytes("a\x7f"), Segment::Repeat(1)]);
        assert_eq!(run(&[b"\x1b[3b"]), []);
        assert_eq!(run(&[b"a\n\x1b[3b"]), [bytes("a\n")]);
        assert_eq!(run(&[b"a\x1b[m\x1b[3b"]), [bytes("a\x1b[m")]);
        assert_eq!(run(&[b"a\x1b[2b\x1b[2b"]), [bytes("a"), Segment::Repeat(2)]);
        // SL and SR.
        assert_eq!(
            run(&[b"\x1b[2 @\x1b[ A"]),
            [
                Segment::ShiftColumns {
                    count: 2,
                    left: true
                },
                Segment::ShiftColumns {
                    count: 1,
                    left: false
                },
            ]
        );
        // VPR.
        assert_eq!(
            run(&[b"\x1b[3e\x1b[e\x1b[0e"]),
            [
                Segment::RowsDown(3),
                Segment::RowsDown(1),
                Segment::RowsDown(1)
            ]
        );
    }

    #[test]
    fn says_where_runs_of_text_end_when_asked() {
        let mut filter = StreamFilter::new();
        assert_eq!(filter.feed(b"ab\0c\x1b[md"), [bytes("ab\0c\x1b[md")]);
        filter.mind_runs(true);
        assert_eq!(
            filter.feed(b"ab\0c\x1b[md\x7fe"),
            [
                bytes("ab\0"),
                Segment::RunEnds,
                bytes("c\x1b[m"),
                Segment::RunEnds,
                bytes("d\x7f"),
                Segment::RunEnds,
                bytes("e"),
            ]
        );
        // From the sequence that switches autowrap off, to the end of that write.
        filter.mind_runs(false);
        assert_eq!(
            filter.feed(b"a\rb\x1b[?7lc\rd"),
            [
                bytes("a\rb\x1b[?7l"),
                Segment::RunEnds,
                bytes("c\r"),
                Segment::RunEnds,
                bytes("d"),
            ]
        );
    }

    #[test]
    fn passes_over_what_xterm_js_passes_over_inside_an_escape() {
        // DEL is not there, a control character is acted on and the sequence goes on.
        assert_eq!(run(&[b"\x1b\x7f[C"]), [bytes("\x1b[C")]);
        assert_eq!(run(&[b"\x1b\r[D"]), [bytes("\r\x1b[D")]);
        // The escape that ends an SOS or PM string is a sequence as any other: no character
        // is the one before after it.
        assert_eq!(run(&[b"a\x1bXxy\x1b\\\x1b[2b"]), [bytes("a")]);
    }
}
