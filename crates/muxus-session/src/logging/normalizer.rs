//! `server/src/session-logging/terminal-text-normalizer.ts`.

use std::sync::Arc;

use muxus_core::api::SessionLineTimestamp;

use super::utf8::Utf8Stream;

/// Cursor positions and counts are clamped well beyond any real screen, so a
/// corrupt or hostile sequence cannot make the reconciler allocate gigabytes.
const MAX_CURSOR: usize = 4096;

/// How much of a CSI sequence's parameters is kept. Only the first two
/// parameters are ever read, so this changes nothing for a real sequence; it
/// keeps a host that never ends one from growing the buffer without limit.
const MAX_CSI_LENGTH: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Text,
    Escape,
    EscapeIntermediate,
    Csi,
    String,
    StringEscape,
}

/// Small streaming terminal-line reconciler used only for search and
/// readable transcripts. It applies the cursor/erase operations used by
/// shells and progress displays, retaining a few editable rows so prompt
/// redraws replace their earlier state instead of becoming duplicate
/// transcript lines. The original byte events remain untouched for exact export.
#[derive(Debug, Clone)]
pub struct TerminalTextNormalizer {
    editable_rows: usize,
    decoder: Utf8Stream,
    state: State,
    csi: String,
    /// A row of cells, one character each.
    rows: Vec<Vec<char>>,
    cursor_row: usize,
    cursor_col: usize,
    saved_cursor: (usize, usize),
    committed: String,
    /// Length of `committed` in UTF-16 code units: line offsets use them.
    committed_units: usize,
    /// Shared with `current_time`: most rows of a batch carry the same time.
    row_times: Vec<Option<Arc<str>>>,
    current_time: Arc<str>,
    committed_times: Vec<SessionLineTimestamp>,
    emitted_times: Vec<SessionLineTimestamp>,
}

impl Default for TerminalTextNormalizer {
    fn default() -> Self {
        Self::new(4)
    }
}

impl TerminalTextNormalizer {
    /// `editable_rows` rows above the cursor stay editable before they are
    /// committed; input uses 0, output 4.
    pub fn new(editable_rows: usize) -> Self {
        Self {
            editable_rows,
            decoder: Utf8Stream::new(),
            state: State::Text,
            csi: String::new(),
            rows: vec![Vec::new()],
            cursor_row: 0,
            cursor_col: 0,
            saved_cursor: (0, 0),
            committed: String::new(),
            committed_units: 0,
            row_times: Vec::new(),
            current_time: Arc::from(""),
            committed_times: Vec::new(),
            emitted_times: Vec::new(),
        }
    }

    /// The UTF-16 offsets and times of the lines the last call returned.
    pub fn take_line_timestamps(&mut self) -> Vec<SessionLineTimestamp> {
        std::mem::take(&mut self.emitted_times)
    }

    /// Feed bytes received at `recorded_at` (an ISO timestamp); returns the
    /// rows that are final now.
    pub fn write(&mut self, data: &[u8], recorded_at: &str) -> String {
        // Many chunks of output arrive within one millisecond.
        if &*self.current_time != recorded_at {
            self.current_time = Arc::from(recorded_at);
        }
        let decoded = self.decoder.decode(data);
        self.process(&decoded);
        self.commit_ready_rows();
        self.take_committed()
    }

    /// Flush the currently visible rows and start a fresh transcript screen.
    pub fn drain(&mut self) -> String {
        self.commit_all_rows();
        self.reset_rows();
        self.take_committed()
    }

    /// Final decoder flush plus all still-editable rows at session end.
    pub fn finish(&mut self) -> String {
        let tail = self.decoder.finish();
        self.process(&tail);
        self.drain()
    }

    fn process(&mut self, decoded: &str) {
        let bytes = decoded.as_bytes();
        let mut index = 0;
        while index < bytes.len() {
            let byte = bytes[index];
            match self.state {
                State::Text => {
                    if is_cell(byte) {
                        // Printable text is written a run at a time. A run ends at a control
                        // character, which is one byte, so both ends are character boundaries.
                        let end = bytes[index..]
                            .iter()
                            .position(|&byte| !is_cell(byte))
                            .map_or(bytes.len(), |length| index + length);
                        self.put_run(&decoded[index..end]);
                        index = end;
                        continue;
                    }
                    index += 1;
                    match byte {
                        0x1b => self.state = State::Escape,
                        b'\r' => self.cursor_col = 0,
                        b'\n' => {
                            let row = self.cursor_row;
                            if self.row_time(row).is_none() {
                                self.set_row_time(row);
                            }
                            self.cursor_row += 1;
                            self.ensure_row(self.cursor_row);
                        }
                        0x08 => self.cursor_col = self.cursor_col.saturating_sub(1),
                        b'\t' => self.put_blanks(8 - (self.cursor_col % 8)),
                        _ => {}
                    }
                    continue;
                }
                State::String => {
                    // Titles, pictures and other payloads: nothing in them is text.
                    let Some(length) = bytes[index..]
                        .iter()
                        .position(|&byte| byte == 0x07 || byte == 0x1b)
                    else {
                        return;
                    };
                    self.state = if bytes[index + length] == 0x07 {
                        State::Text
                    } else {
                        State::StringEscape
                    };
                    index += length + 1;
                    continue;
                }
                _ => {}
            }
            let Some(ch) = decoded[index..].chars().next() else {
                return;
            };
            index += ch.len_utf8();
            let code = ch as u32;
            match self.state {
                State::Escape => {
                    if ch == '[' {
                        self.csi.clear();
                        self.state = State::Csi;
                    } else if matches!(ch, ']' | 'P' | '_' | '^') {
                        self.state = State::String;
                    } else if (0x20..=0x2f).contains(&code) {
                        self.state = State::EscapeIntermediate;
                    } else {
                        self.handle_escape(ch);
                        self.state = State::Text;
                    }
                }
                State::EscapeIntermediate => {
                    if (0x30..=0x7e).contains(&code) {
                        self.state = State::Text;
                    }
                }
                State::Csi => {
                    if (0x40..=0x7e).contains(&code) {
                        self.handle_csi(ch);
                        self.csi.clear();
                        self.state = State::Text;
                    } else if self.csi.len() < MAX_CSI_LENGTH {
                        self.csi.push(ch);
                    }
                }
                State::StringEscape => {
                    self.state = match ch {
                        '\\' => State::Text,
                        '\x1b' => State::StringEscape,
                        _ => State::String,
                    };
                }
                State::Text | State::String => {}
            }
        }
    }

    fn row_time(&self, row: usize) -> Option<&Arc<str>> {
        self.row_times.get(row).and_then(Option::as_ref)
    }

    fn set_row_time(&mut self, row: usize) {
        if self.row_times.len() <= row {
            self.row_times.resize(row + 1, None);
        }
        self.row_times[row] = Some(self.current_time.clone());
    }

    /// Printable characters, a cell each, from the cursor on.
    fn put_run(&mut self, run: &str) {
        let start = self.cursor_col;
        let row_index = self.cursor_row;
        self.set_row_time(row_index);
        let row = self.ensure_row(row_index);
        if row.len() < start {
            row.resize(start, ' ');
        }
        let mut written = 0;
        let mut chars = run.chars();
        // Over the cells that are there, then past the end of the row.
        for cell in &mut row[start..] {
            let Some(ch) = chars.next() else { break };
            *cell = ch;
            written += 1;
        }
        let before = row.len();
        row.extend(chars);
        written += row.len() - before;
        self.cursor_col = start + written;
    }

    fn put_blanks(&mut self, count: usize) {
        const BLANKS: &str = "        ";
        self.put_run(&BLANKS[..count.min(BLANKS.len())]);
    }

    fn handle_escape(&mut self, final_char: char) {
        match final_char {
            '7' => self.saved_cursor = (self.cursor_row, self.cursor_col),
            '8' => {
                (self.cursor_row, self.cursor_col) = self.saved_cursor;
                self.ensure_row(self.cursor_row);
            }
            'D' => {
                self.cursor_row += 1;
                self.ensure_row(self.cursor_row);
            }
            'E' => {
                self.cursor_row += 1;
                self.cursor_col = 0;
                self.ensure_row(self.cursor_row);
            }
            'M' => {
                self.cursor_row = self.cursor_row.saturating_sub(1);
                self.ensure_row(self.cursor_row);
            }
            'c' => self.reset_rows(),
            _ => {}
        }
    }

    fn handle_csi(&mut self, final_char: char) {
        // SGR and the other sequences that move nothing skip parameter parsing.
        if !matches!(
            final_char,
            'A' | 'B'
                | 'C'
                | 'D'
                | 'E'
                | 'F'
                | 'G'
                | '`'
                | 'H'
                | 'f'
                | 'd'
                | 'J'
                | 'K'
                | 'P'
                | '@'
                | 'X'
                | 's'
                | 'u'
        ) {
            return;
        }
        let raw = self.csi.strip_prefix(['?', '>']).unwrap_or(&self.csi);
        let mut params = raw.split(';').map(js_parse_int);
        let first_param = params.next().unwrap_or(0);
        let second_param = params.next().unwrap_or(0);
        let first = first_param.min(MAX_CURSOR as i64);
        let amount = first.max(1) as usize;
        match final_char {
            'A' => self.cursor_row = self.cursor_row.saturating_sub(amount),
            'B' => self.cursor_row = move_forward(self.cursor_row, amount),
            'C' => self.cursor_col = move_forward(self.cursor_col, amount),
            'D' => self.cursor_col = self.cursor_col.saturating_sub(amount),
            'E' => {
                self.cursor_row = move_forward(self.cursor_row, amount);
                self.cursor_col = 0;
            }
            'F' => {
                self.cursor_row = self.cursor_row.saturating_sub(amount);
                self.cursor_col = 0;
            }
            'G' | '`' => self.cursor_col = amount - 1,
            'H' | 'f' => {
                self.cursor_row = position(first_param);
                self.cursor_col = position(second_param);
            }
            'd' => self.cursor_row = amount - 1,
            'J' => self.erase_display(first),
            'K' => self.erase_line(first),
            'P' => {
                self.set_row_time(self.cursor_row);
                let col = self.cursor_col;
                let row = self.ensure_row(self.cursor_row);
                if col < row.len() {
                    let end = (col + amount).min(row.len());
                    row.drain(col..end);
                }
            }
            '@' => {
                self.set_row_time(self.cursor_row);
                let col = self.cursor_col;
                let row = self.ensure_row(self.cursor_row);
                let length = row.len();
                let at = col.min(length);
                row.splice(at..at, std::iter::repeat_n(' ', amount));
                // Cells pushed past the right margin fall off, as on a screen.
                if row.len() > MAX_CURSOR {
                    row.truncate(MAX_CURSOR.max(length));
                }
            }
            'X' => {
                self.set_row_time(self.cursor_row);
                let col = self.cursor_col;
                let row = self.ensure_row(self.cursor_row);
                let end = col.saturating_add(amount).min(row.len());
                if col < end {
                    row[col..end].fill(' ');
                }
            }
            's' => self.saved_cursor = (self.cursor_row, self.cursor_col),
            'u' => (self.cursor_row, self.cursor_col) = self.saved_cursor,
            _ => {}
        }
        self.ensure_row(self.cursor_row);
    }

    fn erase_display(&mut self, mode: i64) {
        match mode {
            2 | 3 => {
                // A deliberate clear still belongs to searchable history, while
                // the following screen starts without stale editable prompt fragments.
                self.commit_all_rows();
                self.reset_rows();
            }
            0 => {
                self.erase_line(0);
                self.rows.truncate(self.cursor_row + 1);
                self.row_times.truncate(self.cursor_row + 1);
            }
            1 => {
                for row in 0..self.cursor_row {
                    if let Some(cells) = self.rows.get_mut(row) {
                        cells.clear();
                    }
                    self.set_row_time(row);
                }
                self.erase_line(1);
            }
            _ => {}
        }
    }

    fn erase_line(&mut self, mode: i64) {
        self.set_row_time(self.cursor_row);
        let col = self.cursor_col;
        let row = self.ensure_row(self.cursor_row);
        match mode {
            2 => row.clear(),
            1 => {
                if !row.is_empty() {
                    let end = col.min(row.len() - 1);
                    row[..=end].fill(' ');
                }
            }
            _ => row.truncate(col),
        }
    }

    fn ensure_row(&mut self, index: usize) -> &mut Vec<char> {
        if self.rows.len() <= index {
            self.rows.resize_with(index + 1, Vec::new);
        }
        &mut self.rows[index]
    }

    fn commit_ready_rows(&mut self) {
        let count = self.cursor_row.saturating_sub(self.editable_rows);
        if count == 0 {
            return;
        }
        for index in 0..count {
            self.record_line_time(index);
            self.push_line(index);
            self.push_newline();
        }
        self.rows.drain(..count.min(self.rows.len()));
        self.row_times.drain(..count.min(self.row_times.len()));
        self.cursor_row -= count;
        self.saved_cursor = (
            self.saved_cursor.0.saturating_sub(count),
            self.saved_cursor.1,
        );
    }

    fn commit_all_rows(&mut self) {
        let Some(last) = self.rows.iter().rposition(|row| line_end(row) > 0) else {
            return;
        };
        let total = self.rows.len();
        for index in 0..=last {
            self.record_line_time(index);
            self.push_line(index);
            if index < last || last < total - 1 {
                self.push_newline();
            }
        }
    }

    /// Append a row's text, without the blanks at its end.
    fn push_line(&mut self, index: usize) {
        let row = &self.rows[index];
        let cells = &row[..line_end(row)];
        self.committed.reserve(cells.len());
        for &ch in cells {
            self.committed.push(ch);
            self.committed_units += ch.len_utf16();
        }
    }

    fn push_newline(&mut self) {
        self.committed.push('\n');
        self.committed_units += 1;
    }

    fn record_line_time(&mut self, index: usize) {
        let recorded_at = self
            .row_time(index)
            .unwrap_or(&self.current_time)
            .to_string();
        self.committed_times.push(SessionLineTimestamp {
            offset: self.committed_units as u64,
            recorded_at,
        });
    }

    fn reset_rows(&mut self) {
        self.row_times.clear();
        self.rows = vec![Vec::new()];
        self.cursor_row = 0;
        self.cursor_col = 0;
        self.saved_cursor = (0, 0);
    }

    fn take_committed(&mut self) -> String {
        self.committed_units = 0;
        self.emitted_times = std::mem::take(&mut self.committed_times);
        std::mem::take(&mut self.committed)
    }
}

/// A byte of printable text: everything but the C0 controls and DEL. The bytes
/// of a character outside ASCII all count, so a run never ends inside one.
fn is_cell(byte: u8) -> bool {
    byte >= 0x20 && byte != 0x7f
}

/// A cursor moved down or right by a count: never back, and by an escape
/// sequence never past `MAX_CURSOR` (text may already have taken it there).
fn move_forward(from: usize, amount: usize) -> usize {
    from.max(from.saturating_add(amount).min(MAX_CURSOR))
}

/// A 1-based row or column parameter as a 0-based position (`param || 1`).
fn position(param: i64) -> usize {
    let param = if param == 0 { 1 } else { param };
    (param.min(MAX_CURSOR as i64) - 1).max(0) as usize
}

/// Where a row's text ends: its length without the blanks at its end.
fn line_end(row: &[char]) -> usize {
    row.iter()
        .rposition(|&ch| ch != ' ')
        .map_or(0, |index| index + 1)
}

/// `Number.parseInt(value, 10)`, with an empty or unparsable value as 0. A value too
/// large for a number at all is 0 as well (JavaScript reads it as Infinity, which is not
/// finite); any other is kept up to what the cursor clamps can tell apart.
fn js_parse_int(value: &str) -> i64 {
    let trimmed = value.trim_start();
    let (negative, digits) = match trimmed.as_bytes().first() {
        Some(b'-') => (true, &trimmed[1..]),
        Some(b'+') => (false, &trimmed[1..]),
        _ => (false, trimmed),
    };
    let digits: &str = &digits[..digits.bytes().take_while(u8::is_ascii_digit).count()];
    if digits.is_empty() {
        return 0;
    }
    let magnitude = match digits.parse::<i64>() {
        Ok(magnitude) => magnitude,
        Err(_) if digits.parse::<f64>().is_ok_and(f64::is_finite) => i64::MAX,
        Err(_) => return 0,
    };
    if negative { -magnitude } else { magnitude }
}
